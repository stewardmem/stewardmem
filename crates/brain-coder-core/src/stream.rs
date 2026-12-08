//! The `StreamFn` port and the provider-neutral assistant-message event
//! vocabulary (RP1) — the ONE model-egress seam the loop knows. The crate
//! defines the port; the kernel fills it at RP6 with an adapter over its
//! locked reqwest (one HTTP stack), and tests + the scripted-model loop
//! (RP5) fill it with fixtures. No tokio, no I/O: the body is a pull
//! state machine over a [`ByteSource`].
//!
//! The tool-arguments assembler is the port's `partial-json` replacement:
//! a hand-rolled accumulator that joins `arguments` fragments byte-level
//! and validates the whole at finish — no dependency, no partial-JSON
//! guessing (a truncated call is a typed error, never a guessed object).

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::error::CoderError;
use crate::events::StopReason;
use crate::protocol::{Message, Usage};

/// The model-egress request, in the port's own words: which model, which
/// packed messages, and the ceiling. The loop assembles the messages
/// (append-only context, RP2); the port never mutates them.
#[derive(Debug, Clone)]
pub struct StreamRequest<'a> {
    pub model: &'a str,
    pub messages: &'a [Message],
    pub max_output_tokens: u32,
    /// The tools the model may call this turn, in registry order. The
    /// definitions only — a runner never crosses the port. An encoder that
    /// cannot serialize one refuses the request (typed), never drops it.
    pub tools: &'a [ToolSpec],
}

/// One tool as the model sees it: name, description, and the parameters
/// JSON schema exactly as the registry holds it (a JSON string — the
/// encoder parses and validates it at the boundary, fail-closed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters_json: String,
}

impl ToolSpec {
    /// The registry-definition projection: everything the model may see,
    /// nothing of the runner.
    pub fn from_def(def: &brain_engine_sdk::env::ToolDef) -> Self {
        Self {
            name: def.name.to_string(),
            description: def.description.to_string(),
            parameters_json: def.schema_json.to_string(),
        }
    }
}

/// The transport seam under every adapter: the next chunk of response
/// bytes, or a typed stream error, or the end. Chunk boundaries carry NO
/// semantics — frames may split across chunks (the SSE parser reassembles).
pub trait ByteSource {
    fn next_chunk(&mut self) -> Option<Result<Vec<u8>, StreamError>>;
}

/// Every byte iterator IS a byte source — the fixture driver and the
/// kernel adapter (RP6, whose reqwest body iterator lands here unchanged)
/// both ride this blanket impl.
impl<I> ByteSource for I
where
    I: Iterator<Item = Result<Vec<u8>, StreamError>>,
{
    fn next_chunk(&mut self) -> Option<Result<Vec<u8>, StreamError>> {
        self.next()
    }
}

/// The typed stream failure. Display carries labels only — no raw payload,
/// no provider prose (the crate's Display law reaches every surface).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum StreamError {
    /// The provider reported a failure upstream. The detail string is for
    /// logs (Debug), never Display.
    Upstream(String),
    /// A protocol violation: a truncated frame, an unparseable line, an
    /// envelope law broken.
    Protocol(String),
    /// The transport died mid-stream.
    Transport(String),
    /// The provider asked the client to slow down (HTTP 429, or 503 with
    /// a hint): retryable, with the server's `Retry-After` when it sent
    /// one (gjc port 10, [`crate::provider::retry_after_hint`]).
    Throttled {
        /// The failure label, for logs.
        code: String,
        /// How long the server asked the client to wait.
        retry_after: Option<std::time::Duration>,
    },
}

impl std::fmt::Display for StreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StreamError::Upstream(_) => write!(f, "provider upstream error"),
            StreamError::Protocol(_) => write!(f, "provider protocol error"),
            StreamError::Transport(_) => write!(f, "provider transport error"),
            StreamError::Throttled { .. } => write!(f, "provider rate limited"),
        }
    }
}

impl From<StreamError> for CoderError {
    fn from(e: StreamError) -> Self {
        match e {
            StreamError::Upstream(d) => CoderError::Provider(d),
            StreamError::Protocol(d) => CoderError::Protocol(d),
            StreamError::Transport(d) => CoderError::Provider(d),
            StreamError::Throttled { code, .. } => CoderError::Provider(code),
        }
    }
}

/// The provider-neutral assistant-message event, in stream order. The
/// vocabulary the loop (RP5) and every surface consume; the two adapters
/// translate their wire shapes onto exactly these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum AssistantMessageEvent {
    TextDelta {
        text: String,
    },
    ThinkingDelta {
        text: String,
    },
    /// A thinking block closed on the wire (rp8-replan W4, Anthropic's
    /// `content_block_stop` for a thinking block): it closes the thinking
    /// streamed since the last close into ONE block, with the block's
    /// `signature_delta` when it had one. Emitted for every thinking block,
    /// signed or not, so an unsigned block never merges into a later
    /// signed one. Wires without block boundaries never emit it.
    ThinkingBlockEnd {
        signature: Option<String>,
    },
    /// An encrypted reasoning block (Anthropic's `redacted_thinking`):
    /// opaque, never shown, kept for replay.
    RedactedThinking {
        data: String,
    },
    /// A tool call opened: its index (the wire's own slot number), id, name.
    ToolCallStart {
        index: u32,
        id: String,
        name: String,
    },
    /// A fragment of that call's `arguments` JSON — bytes to append.
    ToolCallArgsDelta {
        index: u32,
        args_fragment: String,
    },
    /// The tool call's slot closed on the wire.
    ToolCallEnd {
        index: u32,
    },
    /// A usage observation (the adapter's math already applied).
    Usage {
        usage: Usage,
    },
    /// The message ended. Exactly one per successful stream.
    Done {
        stop_reason: StopReason,
    },
}

/// The incremental tool-arguments assembler — one slot per wire index,
/// fragments appended byte-level, the whole validated only at finish.
#[derive(Debug, Default, Clone)]
pub struct ToolArgsAssembler {
    slots: std::collections::BTreeMap<u32, Slot>,
}

#[derive(Debug, Default, Clone)]
struct Slot {
    opened: bool,
    id: String,
    name: String,
    args: String,
}

impl ToolArgsAssembler {
    /// Open a slot (the wire's ToolCallStart). Re-opening the same index
    /// replaces the identity but keeps accumulated fragments (some wires
    /// re-announce the slot on every chunk).
    pub fn start(&mut self, index: u32, id: &str, name: &str) {
        let slot = self.slots.entry(index).or_default();
        slot.opened = true;
        slot.id = id.to_string();
        slot.name = name.to_string();
    }

    /// Append one fragment of arguments JSON to a slot. A fragment for a
    /// slot that never opened is retained (defensive: the wire may
    /// fragment before the start frame arrives in the same flush window).
    pub fn push(&mut self, index: u32, fragment: &str) {
        self.slots.entry(index).or_default().args.push_str(fragment);
    }

    /// Close a slot on the wire's end signal (state only; the bytes stay
    /// until [`finish`]).
    pub fn end(&mut self, index: u32) {
        if let Some(slot) = self.slots.get_mut(&index) {
            slot.opened = false;
        }
    }

    /// The slot's identity, if it opened.
    pub fn identity(&self, index: u32) -> Option<(&str, &str)> {
        self.slots
            .get(&index)
            .filter(|s| !s.id.is_empty())
            .map(|s| (s.id.as_str(), s.name.as_str()))
    }

    /// Validate and take the slot's assembled arguments. An empty slot is
    /// `{}` — a zero-argument call is valid, not missing. A slot that
    /// never opened is a typed protocol error, never a silent `{}`.
    pub fn finish(&self, index: u32) -> Result<String, StreamError> {
        match self.slots.get(&index) {
            None => Err(StreamError::Protocol(format!(
                "tool call slot {index} never opened"
            ))),
            Some(slot) => {
                let args = slot.args.as_str();
                if args.is_empty() {
                    return Ok("{}".to_string());
                }
                let parsed: serde_json::Value = serde_json::from_str(args).map_err(|_| {
                    StreamError::Protocol(format!("tool call slot {index} assembled invalid JSON"))
                })?;
                // Emit the ORIGINAL bytes on success — byte-identical
                // reassembly is the pin, not re-serialization.
                let _ = parsed;
                Ok(args.to_string())
            }
        }
    }
}

/// The port the loop knows (RP5) and the kernel fills (RP6). Pull-based:
/// the caller draws events until `Done` or an error.
pub trait StreamFn {
    fn stream(
        &self,
        request: &StreamRequest<'_>,
    ) -> Result<
        Box<dyn Iterator<Item = Result<AssistantMessageEvent, StreamError>> + '_>,
        StreamError,
    >;
}

/// The in-crate [`StreamFn`] over fixed bytes — the tests' driver, RP5's
/// scripted-model mechanism, and the proof the port has a day-one
/// consumer (the no-dead-code law).
pub struct FixtureStreamFn {
    scripts: Mutex<Vec<(Vec<u8>, Protocol)>>,
}

/// Which adapter translates the fixture's bytes — the wire formats the
/// crate speaks. This is the crate's ONE table of them: the kernel selects
/// by name ([`Protocol::from_name`]) and dispatches through
/// [`Protocol::stream`], never through a match of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    OpenAiCompat,
    Anthropic,
    /// The OpenAI Responses API (`POST /responses`, SSE of typed events).
    OpenAiResponses,
    /// Ollama's native chat (`POST /api/chat`, NDJSON) — rp8-replan W4.
    OllamaChat,
    /// gjc's pi-native model proxy (`POST /v1/pi/stream`, SSE of canonical
    /// assistant-message events) — rp8-replan W4.
    PiNative,
}

impl Protocol {
    /// The wire's name as an operator types it (`--wire openai-responses`).
    /// An unknown name is `None` — a typed refusal at the caller, never a
    /// default.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "openai-completions" | "openai-compat" | "openai" => Some(Protocol::OpenAiCompat),
            "anthropic-messages" | "anthropic" => Some(Protocol::Anthropic),
            "openai-responses" | "responses" => Some(Protocol::OpenAiResponses),
            "ollama-chat" | "ollama" => Some(Protocol::OllamaChat),
            "pi-native" | "pi" => Some(Protocol::PiNative),
            _ => None,
        }
    }

    /// The canonical wire name (the [`Self::from_name`] spellings' head).
    pub fn name(self) -> &'static str {
        match self {
            Protocol::OpenAiCompat => "openai-completions",
            Protocol::Anthropic => "anthropic-messages",
            Protocol::OpenAiResponses => "openai-responses",
            Protocol::OllamaChat => "ollama-chat",
            Protocol::PiNative => "pi-native",
        }
    }

    /// The route under the operator's base URL (`--base-url …/v1` +
    /// this). The wire's own path, as the local engines serve it
    /// (llama-server's native `/v1/chat/completions`, `/v1/responses`,
    /// `/v1/messages`). Ollama's native route sits at the server root, so
    /// its base URL carries no `/v1` (`http://127.0.0.1:11434` +
    /// `/api/chat`).
    pub fn request_path(self) -> &'static str {
        match self {
            Protocol::OpenAiCompat => "/chat/completions",
            Protocol::Anthropic => "/messages",
            Protocol::OpenAiResponses => "/responses",
            Protocol::OllamaChat => "/api/chat",
            Protocol::PiNative => crate::provider::PI_NATIVE_PATH,
        }
    }

    /// The media type the wire's response body streams in — the `accept`
    /// header the transport sends.
    pub fn response_media_type(self) -> &'static str {
        match self {
            Protocol::OllamaChat => "application/x-ndjson",
            Protocol::OpenAiCompat
            | Protocol::Anthropic
            | Protocol::OpenAiResponses
            | Protocol::PiNative => "text/event-stream",
        }
    }

    /// Stamp the caller's sampling temperature where this wire reads it:
    /// the top-level `temperature` on every wire (the kernel's send seam
    /// checks it there), and also `options.temperature` on Ollama and
    /// pi-native, which read sampling from `options` only. A body that is not an object,
    /// or whose `options` is not one, is a typed refusal.
    pub fn stamp_temperature(
        self,
        body: &mut serde_json::Value,
        temperature: f64,
    ) -> Result<(), StreamError> {
        let Some(fields) = body.as_object_mut() else {
            return Err(StreamError::Protocol(
                "the encoded body is not an object".into(),
            ));
        };
        fields.insert("temperature".to_string(), serde_json::json!(temperature));
        if matches!(self, Protocol::OllamaChat | Protocol::PiNative) {
            let options = fields
                .entry("options")
                .or_insert_with(|| serde_json::json!({}));
            let Some(options) = options.as_object_mut() else {
                return Err(StreamError::Protocol(
                    "the encoded options are not an object".into(),
                ));
            };
            options.insert("temperature".to_string(), serde_json::json!(temperature));
        }
        Ok(())
    }

    /// The wire's own request headers beyond the content negotiation the
    /// transport sets: the version pin Anthropic requires, and the auth
    /// header in this wire's spelling when an API key rides. Names are
    /// lowercase literals; values are the caller's to validate as header
    /// values (a key with a line break is refused there, never here).
    pub fn request_headers(self, api_key: Option<&str>) -> Vec<(&'static str, String)> {
        let mut headers = Vec::new();
        match self {
            Protocol::Anthropic => {
                headers.push(("anthropic-version", "2023-06-01".to_string()));
                if let Some(key) = api_key {
                    headers.push(("x-api-key", key.to_string()));
                }
            }
            Protocol::OpenAiCompat
            | Protocol::OpenAiResponses
            | Protocol::OllamaChat
            | Protocol::PiNative => {
                if let Some(key) = api_key {
                    headers.push(("authorization", format!("Bearer {key}")));
                }
            }
        }
        headers
    }

    /// The request body for this wire, pure over the port's own words,
    /// under each wire's local-profile defaults (rp8-replan W4: every wire
    /// encodes; the match is exhaustive, so a new wire without an encoder
    /// does not compile). A caller with another endpoint's quirks calls the
    /// wire's encoder directly.
    pub fn encode_request(
        self,
        request: &StreamRequest<'_>,
    ) -> Result<serde_json::Value, StreamError> {
        match self {
            Protocol::OpenAiResponses => crate::provider::encode_openai_responses_request(request),
            // The local profile's quirks (OpenAiCompat::default); a caller
            // with another endpoint's calls the encoder directly.
            Protocol::OpenAiCompat => crate::provider::encode_openai_completions_request(
                request,
                &crate::provider::OpenAiCompat::default(),
            ),
            Protocol::Anthropic => crate::provider::encode_anthropic_messages_request(
                request,
                &crate::provider::AnthropicCompat::default(),
            ),
            Protocol::OllamaChat => crate::provider::encode_ollama_chat_request(
                request,
                &crate::provider::OllamaCompat::default(),
            ),
            Protocol::PiNative => crate::provider::encode_pi_native_request(request),
        }
    }

    /// Translate a byte stream under this wire into neutral events.
    pub fn stream(
        self,
        source: impl ByteSource + 'static,
    ) -> Box<dyn Iterator<Item = Result<AssistantMessageEvent, StreamError>>> {
        match self {
            Protocol::OpenAiCompat => Box::new(crate::provider::openai_stream(source)),
            Protocol::Anthropic => Box::new(crate::provider::anthropic_stream(source)),
            Protocol::OpenAiResponses => Box::new(crate::provider::openai_responses_stream(source)),
            Protocol::OllamaChat => Box::new(crate::provider::ollama_chat_stream(source)),
            Protocol::PiNative => Box::new(crate::provider::pi_native_stream(source)),
        }
    }
}

impl FixtureStreamFn {
    pub fn openai(bytes: Vec<u8>) -> Self {
        Self::scripts(vec![(bytes, Protocol::OpenAiCompat)])
    }

    pub fn anthropic(bytes: Vec<u8>) -> Self {
        Self::scripts(vec![(bytes, Protocol::Anthropic)])
    }

    pub fn openai_responses(bytes: Vec<u8>) -> Self {
        Self::scripts(vec![(bytes, Protocol::OpenAiResponses)])
    }

    pub fn ollama_chat(bytes: Vec<u8>) -> Self {
        Self::scripts(vec![(bytes, Protocol::OllamaChat)])
    }

    pub fn pi_native(bytes: Vec<u8>) -> Self {
        Self::scripts(vec![(bytes, Protocol::PiNative)])
    }

    /// The multi-script form: one script per invocation, popped in order;
    /// exhaustion is a typed error at the next call.
    pub fn scripts(scripts: Vec<(Vec<u8>, Protocol)>) -> Self {
        Self {
            scripts: Mutex::new(scripts),
        }
    }
}

impl StreamFn for FixtureStreamFn {
    fn stream(
        &self,
        _request: &StreamRequest<'_>,
    ) -> Result<
        Box<dyn Iterator<Item = Result<AssistantMessageEvent, StreamError>> + '_>,
        StreamError,
    > {
        let mut scripts = self.scripts.lock().unwrap_or_else(|p| p.into_inner());
        let Some((bytes, protocol)) = scripts.first_mut().map(|(b, p)| (b.clone(), *p)) else {
            return Err(StreamError::Protocol(
                "the scripted provider ran out of scripts".into(),
            ));
        };
        if scripts.len() > 1 {
            scripts.remove(0);
        }
        drop(scripts);
        let iter: Box<dyn Iterator<Item = Result<Vec<u8>, StreamError>>> =
            Box::new(std::iter::once(Ok(bytes)));
        Ok(protocol.stream(iter))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::StopReason;
    use crate::protocol::Usage;
    use crate::provider::{RetryVerdict, anthropic_stream, classify_http_failure, openai_stream};

    /// A byte source over an in-memory fixture: the transport seam the
    /// adapters read. No test in this crate opens a socket.
    struct Bytes(Vec<Result<Vec<u8>, StreamError>>);
    impl ByteSource for Bytes {
        fn next_chunk(&mut self) -> Option<Result<Vec<u8>, StreamError>> {
            if self.0.is_empty() {
                None
            } else {
                Some(self.0.remove(0))
            }
        }
    }

    fn drain(
        events: &mut impl Iterator<Item = Result<AssistantMessageEvent, StreamError>>,
    ) -> Vec<AssistantMessageEvent> {
        let mut out = Vec::new();
        for e in events {
            out.push(e.expect("fixture stream must not error"));
        }
        out
    }

    /// The usage pin: the fixture's usage chunk maps EXACTLY per the ported
    /// parseChunkUsage semantics — cached → cache_read; cache_write
    /// SUBTRACTED from input (OpenRouter's inclusion law); reasoning a
    /// subset of output, never added.
    #[test]
    fn pinned_openai_usage_parity_on_the_golden_fixture() {
        let bytes = include_str!("../tests/fixtures/openai/plain_text_with_usage.sse");
        let mut ev = openai_stream(Bytes(vec![Ok(bytes.as_bytes().into())]));
        let events = drain(&mut ev);
        let usage = events
            .iter()
            .find_map(|e| match e {
                AssistantMessageEvent::Usage { usage } => Some(*usage),
                _ => None,
            })
            .expect("the fixture carries a usage chunk");
        assert_eq!(
            usage,
            Usage {
                input: 60, // 100 - 40 cached (no cache_write in this fixture)
                output: 7,
                cache_read: 40,
                cache_write: 0,
                reasoning_output: 2, // a subset of output — never added
            }
        );
    }

    /// The tool-args pin: fragments arriving in arbitrary chunk splits
    /// reassemble BYTE-IDENTICAL through the assembler.
    #[test]
    fn pinned_openai_tool_call_fragments_reassemble_byte_identical() {
        let bytes = include_str!("../tests/fixtures/openai/tool_call_fragments.sse");
        let ev = openai_stream(Bytes(vec![Ok(bytes.as_bytes().into())]));
        let mut assembler = ToolArgsAssembler::default();
        let mut stops = Vec::new();
        for e in ev {
            match e.expect("fixture must not error") {
                AssistantMessageEvent::ToolCallStart { index, id, name } => {
                    assembler.start(index, &id, &name);
                }
                AssistantMessageEvent::ToolCallArgsDelta {
                    index,
                    args_fragment,
                } => {
                    assembler.push(index, &args_fragment);
                }
                AssistantMessageEvent::ToolCallEnd { index } => stops.push(index),
                AssistantMessageEvent::Usage { usage } => {
                    // cache_write SUBTRACTED: 55 - 5 - 10 = 40
                    assert_eq!(usage.input, 40);
                    assert_eq!(usage.cache_write, 10);
                }
                AssistantMessageEvent::Done { stop_reason } => {
                    assert_eq!(stop_reason, StopReason::Completed);
                }
                _ => {}
            }
        }
        assert_eq!(stops, vec![0, 1], "both tool calls end");
        assert_eq!(
            assembler.finish(0).expect("valid json"),
            r#"{"path":"src/x.rs"}"#,
            "the assembled arguments are byte-identical to the original"
        );
        assert_eq!(
            assembler.finish(1).expect("valid json"),
            r#"{"pattern":"*.rs"}"#
        );
    }

    /// The wire's closed vocabulary: [DONE] terminates; finish_reason maps
    /// onto RP0's stop vocabulary (stop|tool_calls → Completed, length →
    /// Paused, content_filter → Maintenance; Cancelled never comes from a
    /// wire).
    #[test]
    fn pinned_finish_reason_mapping_is_closed() {
        assert_eq!(
            crate::provider::openai_stop_reason("stop"),
            StopReason::Completed
        );
        assert_eq!(
            crate::provider::openai_stop_reason("tool_calls"),
            StopReason::Completed
        );
        assert_eq!(
            crate::provider::openai_stop_reason("length"),
            StopReason::Paused
        );
        assert_eq!(
            crate::provider::openai_stop_reason("content_filter"),
            StopReason::Maintenance
        );
    }

    /// A final chunk truncated mid-JSON is a TYPED protocol error, never a
    /// panic and never a silently-dropped frame.
    #[test]
    fn pinned_truncated_final_chunk_is_a_typed_error() {
        let truncated = br#"data: {"id":"x","choices":[{"index":0,"delta":{"content":"cu"#;
        let ev = openai_stream(Bytes(vec![Ok(truncated.to_vec())]));
        let mut err = None;
        for e in ev {
            if let Err(e) = e {
                err = Some(e);
            }
        }
        assert!(
            matches!(err, Some(StreamError::Protocol(_))),
            "a truncated frame is a typed protocol error: {err:?}"
        );
    }

    /// An error frame mid-stream is an Upstream error whose Display carries
    /// no raw payload (the crate's Display law, pinned at the provider
    /// boundary too).
    #[test]
    fn pinned_error_frame_mid_stream_is_upstream() {
        let bytes = include_str!("../tests/fixtures/openai/error_mid_stream.sse");
        let ev = openai_stream(Bytes(vec![Ok(bytes.as_bytes().into())]));
        let mut first = Vec::new();
        let mut err = None;
        for e in ev {
            if let Ok(event) = e {
                first.push(event);
            } else if err.is_none() {
                err = Some(e.expect_err("checked the Err arm above"));
            }
        }
        assert!(!first.is_empty(), "text before the error still streams");
        let e = err.expect("the error frame is an error");
        assert!(matches!(e, StreamError::Upstream(_)), "got {e:?}");
        let rendered = e.to_string();
        assert!(
            !rendered.contains("overloaded"),
            "no raw payload in Display: {rendered}"
        );
        assert!(!rendered.contains('\n'), "single-line Display: {rendered}");
    }

    /// The Anthropic envelope law: a stream that ends before message_stop
    /// is a typed protocol error — the truncated_no_stop fixture never
    /// panics and never invents a completion.
    #[test]
    fn pinned_anthropic_envelope_requires_message_stop() {
        let bytes = include_str!("../tests/fixtures/anthropic/truncated_no_stop.sse");
        let ev = anthropic_stream(Bytes(vec![Ok(bytes.as_bytes().into())]));
        let mut events = Vec::new();
        let mut err = None;
        for e in ev {
            if let Ok(event) = e {
                events.push(event);
            } else if err.is_none() {
                err = Some(e.expect_err("checked the Err arm above"));
            }
        }
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AssistantMessageEvent::Done { .. })),
            "no Done is invented for a stream that never stopped"
        );
        assert!(matches!(err, Some(StreamError::Protocol(_))), "got {err:?}");
    }

    /// The Anthropic happy path: thinking/text deltas stream; message_start's
    /// usage carries input + cache splits; message_delta's stop_reason maps
    /// onto RP0's vocabulary.
    #[test]
    fn pinned_anthropic_happy_path_streams_and_stops() {
        let bytes = include_str!("../tests/fixtures/anthropic/happy_path_thinking_text.sse");
        let mut ev = anthropic_stream(Bytes(vec![Ok(bytes.as_bytes().into())]));
        let events = drain(&mut ev);
        assert!(
            events.iter().any(|e| matches!(e, AssistantMessageEvent::ThinkingDelta { text } if text == " pondering")),
            "thinking deltas stream"
        );
        assert!(
            events.iter().any(
                |e| matches!(e, AssistantMessageEvent::TextDelta { text } if text == "Answer")
            ),
            "text deltas stream"
        );
        let usage = events
            .iter()
            .find_map(|e| match e {
                AssistantMessageEvent::Usage { usage } => Some(*usage),
                _ => None,
            })
            .expect("message_start's usage maps");
        assert_eq!(usage.input, 80);
        assert_eq!(usage.cache_read, 20);
        assert_eq!(usage.cache_write, 6);
        assert!(
            events.iter().any(|e| matches!(
                e,
                AssistantMessageEvent::Done {
                    stop_reason: StopReason::Completed
                }
            )),
            "end_turn maps to Completed"
        );
    }

    /// The cumulative-output law: message_delta's output_tokens is a running
    /// total — the adapter takes the MAXIMUM (gjc :1211), never sums.
    #[test]
    fn pinned_anthropic_output_tokens_take_the_maximum() {
        let bytes = include_str!("../tests/fixtures/anthropic/tool_input_fragments.sse");
        let mut ev = anthropic_stream(Bytes(vec![Ok(bytes.as_bytes().into())]));
        let events = drain(&mut ev);
        let usage = *events
            .iter()
            .filter_map(|e| match e {
                AssistantMessageEvent::Usage { usage } => Some(usage),
                _ => None,
            })
            .next_back()
            .expect("usage maps");
        assert_eq!(usage.output, 6, "the maximum of the cumulative deltas");
        // The tool_use fragments reassemble byte-identically.
        let mut assembler = ToolArgsAssembler::default();
        for e in &events {
            match e {
                AssistantMessageEvent::ToolCallStart { index, id, name } => {
                    assembler.start(*index, id, name)
                }
                AssistantMessageEvent::ToolCallArgsDelta {
                    index,
                    args_fragment,
                } => assembler.push(*index, args_fragment),
                _ => {}
            }
        }
        assert_eq!(
            assembler.finish(0).expect("valid json"),
            r#"{"path":"a.rs", "body": "x"}"#
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                AssistantMessageEvent::Done {
                    stop_reason: StopReason::Completed
                }
            )),
            "tool_use maps to Completed — the message ended; the loop continues"
        );
    }

    /// The assembler never panics on arbitrary bytes — a seeded, bounded
    /// fuzz loop (hand-rolled: proptest lives in the ROOT workspace only;
    /// a crates-node registry dep would be a named act the plan does not
    /// carry. The discrepancy from note 06 §6.5 is recorded in the commit).
    #[test]
    fn pinned_assembler_never_panics_on_arbitrary_bytes() {
        let mut state = 0x2545F4914F6CDD1Du64; // xorshift64*, fixed seed: deterministic
        let mut next = move || {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            state.wrapping_mul(0x2545F4914F6CDD1D)
        };
        let alphabet: Vec<char> = "{}[]\":,abc \\\n\t0".chars().collect();
        for _ in 0..20_000 {
            let len = (next() % 24) as usize;
            let fragment: String = (0..len)
                .map(|_| alphabet[(next() as usize) % alphabet.len()])
                .collect();
            let mut a = ToolArgsAssembler::default();
            a.start(0, "id", "name");
            a.push(0, &fragment);
            // finish() may Err; it must never panic.
            let _ = a.finish(0);
        }
    }

    /// The assembler's structural honesty: an empty argument slot is "{}" —
    /// a zero-argument tool call is valid, not missing.
    #[test]
    fn pinned_assembler_empty_arguments_are_an_empty_object() {
        let mut a = ToolArgsAssembler::default();
        a.start(3, "id", "no_args");
        assert_eq!(a.finish(3).expect("empty is valid"), "{}");
        assert!(
            a.finish(9).is_err(),
            "an unknown slot is a typed error, not {{}}"
        );
    }

    /// The retry classification, pinned both ways: the retryable statuses
    /// (408/429/5xx) honor retry-after; the client-failure statuses are
    /// fatal.
    #[test]
    fn pinned_retry_classification() {
        for status in [408u16, 429, 500, 502, 503, 504] {
            assert!(
                matches!(
                    classify_http_failure(status, Some(7)),
                    RetryVerdict::Retryable {
                        retry_after_secs: Some(7)
                    }
                ),
                "{status} is retryable with its retry-after"
            );
        }
        for status in [400u16, 401, 403, 404, 422] {
            assert!(
                matches!(classify_http_failure(status, Some(7)), RetryVerdict::Fatal),
                "{status} is fatal — retrying cannot fix an unauthorized request"
            );
        }
    }

    /// StreamFn has a consumer on day one (the no-dead-code law): the
    /// fixture StreamFn drives a full stream through the SAME trait the
    /// loop (RP5) and the kernel fill (RP6) will.
    #[test]
    fn pinned_streamfn_has_a_day_one_consumer() {
        let bytes = include_str!("../tests/fixtures/openai/plain_text_with_usage.sse").to_string();
        let f = FixtureStreamFn::openai(bytes.into_bytes());
        let mut ev = f
            .stream(&StreamRequest {
                model: "fixture",
                messages: &[],
                max_output_tokens: 64,
                tools: &[],
            })
            .expect("the fixture stream opens");
        let events = drain(&mut ev);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AssistantMessageEvent::TextDelta { text } if text == "Hello"))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AssistantMessageEvent::Done { .. }))
        );
    }

    /// The wire table's request half (rp8-replan W2): every wire has a
    /// route and a header spelling; only the Responses wire encodes yet,
    /// and the others refuse typed rather than guessing a body.
    #[test]
    fn pinned_wire_routes_headers_and_encoder_presence() {
        assert_eq!(Protocol::OpenAiResponses.request_path(), "/responses");
        assert_eq!(Protocol::OpenAiCompat.request_path(), "/chat/completions");
        assert_eq!(Protocol::Anthropic.request_path(), "/messages");

        assert!(Protocol::OpenAiResponses.request_headers(None).is_empty());
        assert_eq!(
            Protocol::OpenAiResponses.request_headers(Some("k")),
            vec![("authorization", "Bearer k".to_string())]
        );
        assert_eq!(
            Protocol::OpenAiCompat.request_headers(Some("k")),
            vec![("authorization", "Bearer k".to_string())]
        );
        assert_eq!(
            Protocol::Anthropic.request_headers(Some("k")),
            vec![
                ("anthropic-version", "2023-06-01".to_string()),
                ("x-api-key", "k".to_string())
            ]
        );
        assert_eq!(
            Protocol::Anthropic.request_headers(None),
            vec![("anthropic-version", "2023-06-01".to_string())]
        );

        let request = StreamRequest {
            model: "m",
            messages: &[],
            max_output_tokens: 7,
            tools: &[],
        };
        let body = Protocol::OpenAiResponses
            .encode_request(&request)
            .expect("the responses wire encodes");
        assert_eq!(body["model"], "m");
        assert_eq!(body["stream"], true);
        assert_eq!(body["max_output_tokens"], 7);
        let body = Protocol::OpenAiCompat
            .encode_request(&request)
            .expect("the completions wire encodes (W4)");
        assert_eq!(body["model"], "m");
        assert_eq!(body["stream"], true);
        assert_eq!(body["max_tokens"], 7, "the local profile's cap field");
        assert_eq!(body["stream_options"]["include_usage"], true);
        let body = Protocol::Anthropic
            .encode_request(&request)
            .expect("the messages wire encodes (W4)");
        assert_eq!(body["model"], "m");
        assert_eq!(body["max_tokens"], 7);
        assert!(
            body.get("cache_control").is_none(),
            "the local profile caches nothing"
        );
        let body = Protocol::OllamaChat
            .encode_request(&request)
            .expect("the ollama chat wire encodes (W4)");
        assert_eq!(body["model"], "m");
        assert_eq!(body["stream"], true);
        assert_eq!(body["options"]["num_predict"], 7);
        assert_eq!(Protocol::OllamaChat.request_path(), "/api/chat");
        assert_eq!(
            Protocol::OllamaChat.request_headers(Some("k")),
            vec![("authorization", "Bearer k".to_string())]
        );
        assert!(Protocol::OllamaChat.request_headers(None).is_empty());
        let body = Protocol::PiNative
            .encode_request(&request)
            .expect("the pi-native wire encodes (W4)");
        assert_eq!(body["modelId"], "m");
        assert_eq!(body["stream"], true);
        assert_eq!(body["options"]["maxTokens"], 7);
        assert_eq!(Protocol::PiNative.request_path(), "/v1/pi/stream");
        assert_eq!(
            Protocol::PiNative.request_headers(Some("k")),
            vec![("authorization", "Bearer k".to_string())]
        );
        assert_eq!(
            Protocol::PiNative.response_media_type(),
            "text/event-stream"
        );
        let mut body = serde_json::json!({ "options": { "maxTokens": 7 } });
        Protocol::PiNative
            .stamp_temperature(&mut body, 0.0)
            .expect("stamps");
        assert_eq!(body["options"]["temperature"], 0.0);
    }

    /// The response media type per wire, and the temperature stamp: the
    /// top level on every wire, and `options.temperature` on Ollama too.
    #[test]
    fn pinned_media_types_and_the_temperature_stamp() {
        assert_eq!(
            Protocol::OllamaChat.response_media_type(),
            "application/x-ndjson"
        );
        for wire in [
            Protocol::OpenAiCompat,
            Protocol::Anthropic,
            Protocol::OpenAiResponses,
        ] {
            assert_eq!(wire.response_media_type(), "text/event-stream");
            let mut body = serde_json::json!({ "model": "m" });
            wire.stamp_temperature(&mut body, 0.0).expect("stamps");
            assert_eq!(
                body,
                serde_json::json!({ "model": "m", "temperature": 0.0 })
            );
        }
        let mut body = serde_json::json!({ "options": { "num_predict": 7 } });
        Protocol::OllamaChat
            .stamp_temperature(&mut body, 0.0)
            .expect("stamps");
        assert_eq!(
            body,
            serde_json::json!({
                "temperature": 0.0,
                "options": { "num_predict": 7, "temperature": 0.0 }
            })
        );
        let mut bad = serde_json::json!({ "options": 1 });
        assert!(
            Protocol::OllamaChat
                .stamp_temperature(&mut bad, 0.0)
                .is_err()
        );
        let mut bad = serde_json::json!([]);
        assert!(
            Protocol::OpenAiCompat
                .stamp_temperature(&mut bad, 0.0)
                .is_err()
        );
    }
}
