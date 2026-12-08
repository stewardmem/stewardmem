//! The provider port's crate-side half (RP1): the byte-level SSE frame
//! parser, the protocol adapters (OpenAI-completions, Anthropic-messages,
//! and — since the wire-port round — OpenAI-responses; since rp8-replan W4
//! also Ollama chat over the NDJSON line parser and the pi-native
//! model-proxy wire in both directions; semantics ported
//! from gjc's providers), and the retry classification. The adapters read a
//! [`ByteSource`](crate::stream::ByteSource) the CALLER owns; the crate
//! holds no HTTP stack — the kernel's locked reqwest fills the port (one
//! HTTP stack, per the standing law). Which adapter translates a stream is
//! the crate's own table: [`Protocol`](crate::stream::Protocol).
//!
//! Parse discipline (note 06 §5, fail-closed): a malformed frame is a
//! typed [`StreamError`](crate::stream::StreamError), never a skip; a
//! truncated tail is retained only until the source ends, then it is an
//! error; Display everywhere carries labels only.

mod anthropic;
mod ndjson;
mod ollama_chat;
mod openai_compat;
mod openai_responses;
mod pi_native;
mod retry_after;

pub use anthropic::anthropic_stream;
/// The request-side half of the Messages wire (rp8-replan W4).
pub use anthropic::{
    AnthropicCompat, AnthropicToolChoice, encode_request as encode_anthropic_messages_request,
};
/// The NDJSON frame layer (rp8-replan W4): bounded line reassembly.
pub use ndjson::{MAX_NDJSON_LINE_BYTES, NdjsonParser};
/// The Ollama chat wire (rp8-replan W4): `POST {base}/api/chat`, NDJSON.
pub use ollama_chat::{
    OllamaCompat, OllamaThink, OllamaToolChoice, encode_request as encode_ollama_chat_request,
    ollama_chat_stream, ollama_stop_reason,
};
pub use openai_compat::openai_stop_reason;
pub use openai_compat::openai_stream;
/// The request-side half of the chat-completions wire (rp8-replan W4): the
/// body for `POST {base}/chat/completions` under an endpoint's quirks.
pub use openai_compat::{
    MaxTokensField, OpenAiCompat, encode_request as encode_openai_completions_request,
};
/// The request-side half of the Responses wire: the body for
/// `POST {base}/responses`, pure over the port's own words.
pub use openai_responses::encode_request as encode_openai_responses_request;
pub use openai_responses::openai_responses_stream;
pub use pi_native::{
    PI_NATIVE_PATH, PiEventEncoder, PiNativeRequest, decode_request as decode_pi_native_request,
    encode_request as encode_pi_native_request, pi_native_stream,
};
/// The pi-native wire (rp8-replan W4): gjc's model-proxy transport, both
/// halves — the client (encoder + stream) and the server (request decode +
/// event encoder). No tool execution on this wire.
pub use retry_after::{http_date, retry_after_hint};

/// The one replay rule for a tool call's arguments, shared by every
/// encoder (rp8-replan S6 prep, S2 §4c). Empty arguments replay as an
/// empty object: llama-server answers `"arguments": ""` with HTTP 500 on
/// every later turn. Arguments that are not a JSON object are still the
/// typed refusal; the loop never stores them (it degrades a call that
/// failed to assemble to `{}`).
pub(crate) fn replay_arguments(
    arguments_json: &str,
) -> Result<serde_json::Value, crate::stream::StreamError> {
    if arguments_json.trim().is_empty() {
        return Ok(serde_json::json!({}));
    }
    let arguments: serde_json::Value = serde_json::from_str(arguments_json).map_err(|_| {
        crate::stream::StreamError::Protocol("tool call arguments are not JSON".into())
    })?;
    if !arguments.is_object() {
        return Err(crate::stream::StreamError::Protocol(
            "tool call arguments are not a JSON object".into(),
        ));
    }
    Ok(arguments)
}

/// The string-wire form of [`replay_arguments`] (completions, responses):
/// the ORIGINAL bytes once they pass the rule (byte-identical replay is the
/// pin), and `"{}"` for empty arguments.
pub(crate) fn replay_arguments_text(
    arguments_json: &str,
) -> Result<String, crate::stream::StreamError> {
    replay_arguments(arguments_json)?;
    if arguments_json.trim().is_empty() {
        return Ok("{}".to_string());
    }
    Ok(arguments_json.to_string())
}

/// One parsed SSE frame: an optional `event:` name (Anthropic's vocabulary)
/// and the joined `data:` payload. Comment lines (`:` prefix) are
/// keep-alives and never become frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseFrame {
    pub event: Option<String>,
    pub data: String,
}

/// The incremental SSE parser. Feed raw bytes in whatever chunks the
/// transport yields; complete frames come out; a partial tail is retained
/// for the next feed. Handles both bare LF and CRLF line endings.
#[derive(Debug, Default)]
pub struct SseParser {
    buf: Vec<u8>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed bytes; return every complete frame. Split across the frame's
    /// inner newlines is fine — only the blank-line terminator completes.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<SseFrame> {
        self.buf.extend_from_slice(bytes);
        let mut frames = Vec::new();
        let mut event: Option<String> = None;
        let mut data_lines: Vec<String> = Vec::new();
        let mut line_start = 0usize;
        let mut i = 0usize;
        while i < self.buf.len() {
            if self.buf[i] == b'\n' {
                let mut line_end = i;
                if line_end > line_start && self.buf[line_end - 1] == b'\r' {
                    line_end -= 1;
                }
                let line = String::from_utf8_lossy(&self.buf[line_start..line_end]).into_owned();
                if line.is_empty() {
                    // Frame boundary.
                    if !data_lines.is_empty() || event.is_some() {
                        frames.push(SseFrame {
                            event: event.take(),
                            data: data_lines.join("\n"),
                        });
                    }
                    data_lines.clear();
                } else if line.starts_with(':') {
                    // A comment (keep-alive): never a frame, never an event.
                } else if let Some(rest) = line.strip_prefix("data:") {
                    data_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
                } else if let Some(rest) = line.strip_prefix("event:") {
                    event = Some(rest.strip_prefix(' ').unwrap_or(rest).to_string());
                }
                // Anything else on the wire is not SSE — ignored here, and
                // the adapters' JSON parse will refuse a frame that lacks
                // data.
                line_start = i + 1;
            }
            i += 1;
        }
        // Drop the consumed bytes; retain the partial tail.
        self.buf.drain(..line_start);
        frames
    }
}

/// The retry classification of one HTTP failure, as VALUES: the crate has
/// no HTTP stack, so the kernel adapter (RP6) extracts status and
/// retry-after from its response and asks this pure fn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryVerdict {
    /// the failure is transient — retry, honoring the server's hint
    Retryable { retry_after_secs: Option<u64> },
    /// retrying cannot fix it (a client failure)
    Fatal,
}

/// The ported classification: 408/429 and the 5xx family are transient;
/// every other status is a client failure retrying cannot fix.
pub fn classify_http_failure(status: u16, retry_after_secs: Option<u64>) -> RetryVerdict {
    match status {
        408 | 429 | 500..=599 => RetryVerdict::Retryable { retry_after_secs },
        _ => RetryVerdict::Fatal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The SSE parser's structural pins live with the parser: comment
    /// lines are keep-alives (ignored, never events); `event:`/`data:`
    /// lines pair into frames; a partial tail is retained for the next
    /// feed; CRLF tolerated like bare LF.
    #[test]
    fn pinned_sse_frames_parse_and_keepalives_are_ignored() {
        let mut p = SseParser::new();
        let frames = p.feed(b": ping\n\n");
        assert!(frames.is_empty(), "a comment-only frame yields nothing");

        let frames = p.feed(b"event: a\ndata: {\"x\":1}\n\n");
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].event.as_deref(), Some("a"));
        assert_eq!(frames[0].data, "{\"x\":1}");

        // A frame split across feeds is retained until complete.
        assert!(p.feed(b"data: {\"y\":").is_empty());
        let frames = p.feed(b"2}\n\n");
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].data, "{\"y\":2}");

        // CRLF is tolerated like bare LF.
        let frames = p.feed(b"data: {\"z\":3}\r\n\r\n");
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].data, "{\"z\":3}");
    }
}
