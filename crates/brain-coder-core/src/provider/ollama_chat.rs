//! The Ollama chat adapter (rp8-replan W4): `POST {base}/api/chat`, NDJSON
//! in, provider-neutral events out — plus the request encoder. Semantics
//! ported from gjc's `ollama.ts` (`streamOllama`, `createChatBody`,
//! `convertMessage`, `mapDoneReason`) and its truncated-toolcall tests.
//!
//! The stream, one JSON object per line ([`NdjsonParser`]):
//! - `message.thinking` streams as thinking, `message.content` as text;
//!   the wire has no reasoning block boundaries and no signatures, so no
//!   `ThinkingBlockEnd` is emitted;
//! - `message.tool_calls` arrive whole (Ollama parses the model's call
//!   before it sends it), each with `function.arguments` as a JSON OBJECT,
//!   or, from some compatible servers, as a JSON STRING. Each call opens,
//!   carries its arguments in one fragment and closes on arrival;
//! - the terminal line carries `done: true`, `done_reason` and the counts
//!   (`prompt_eval_count` → input, `eval_count` → output). A stream that
//!   ends without it is a protocol error (gjc: "Ollama stream ended before
//!   terminal done chunk"); nothing after it is read;
//! - an `{"error": …}` line is an upstream error (the prose stays out of
//!   the error, which carries a label only).
//!
//! The truncated-call flag (gjc `flagTruncatedToolCalls` and the
//! `ollama-truncated-toolcall` tests): a call the model may not have
//! finished never runs. On a `length` stop every call is suspect (object
//! arguments carry no raw evidence of completion, so gjc fails them closed
//! too) and the stop is `Paused`, which ends the run before any tool round.
//! A call whose STRING arguments are not complete JSON pauses the message
//! whatever `done_reason` says. That is stricter than gjc, which trusts an
//! explicit `tool_calls`/`stop` reason (fixture `truncated_tool_call`):
//! here an incomplete call would otherwise reach the tool round with
//! degraded arguments. The call itself is still emitted with its raw
//! bytes, so the record shows it; it is flagged, not dropped.
//!
//! Tool-call ids: Ollama's `id` when the server sends one and it is new in
//! this message; otherwise a deterministic `ollama_{slot}_{xxh32}` over the
//! response bytes up to the call (a seed run repeats byte for byte). The
//! id is unique within the message. It is unique across turns only as far
//! as the response bytes differ (Ollama stamps every line `created_at`, so
//! in practice they do; a server that does not may repeat an id across
//! turns). Nothing on this wire depends on that: the encoder pairs a
//! result with the call of the assistant message right before it, never
//! through an id seen elsewhere in the history.

use serde_json::{Map, Value, json};

use super::ndjson::NdjsonParser;
use crate::events::StopReason;
use crate::protocol::{ContentBlock, Message, Role, Usage};
use crate::stream::{AssistantMessageEvent, ByteSource, StreamError, StreamRequest};

/// Translate an Ollama `/api/chat` byte stream into neutral events.
pub fn ollama_chat_stream(
    source: impl ByteSource,
) -> impl Iterator<Item = Result<AssistantMessageEvent, StreamError>> {
    OllamaStream {
        parser: NdjsonParser::new(),
        source,
        pending_lines: std::collections::VecDeque::new(),
        pending_events: std::collections::VecDeque::new(),
        source_ended: false,
        done: false,
        next_slot: 0,
        incomplete_call: false,
        digest: xxhash_rust::xxh32::Xxh32::new(0),
        ids: std::collections::HashSet::new(),
    }
}

struct OllamaStream<S: ByteSource> {
    parser: NdjsonParser,
    source: S,
    pending_lines: std::collections::VecDeque<String>,
    pending_events: std::collections::VecDeque<AssistantMessageEvent>,
    source_ended: bool,
    /// The terminal line was translated, or the stream failed: nothing
    /// more is read.
    done: bool,
    next_slot: u32,
    /// A call's string arguments were not complete JSON.
    incomplete_call: bool,
    /// Running digest of every line read: the generated call ids' input.
    digest: xxhash_rust::xxh32::Xxh32,
    /// The ids given out in this message (a repeated server id is replaced).
    ids: std::collections::HashSet<String>,
}

impl<S: ByteSource> Iterator for OllamaStream<S> {
    type Item = Result<AssistantMessageEvent, StreamError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(event) = self.pending_events.pop_front() {
                return Some(Ok(event));
            }
            if self.done {
                return None;
            }
            let line = loop {
                if let Some(line) = self.pending_lines.pop_front() {
                    break line;
                }
                if self.source_ended {
                    self.done = true;
                    return Some(Err(StreamError::Protocol(
                        "stream ended before the terminal done line".into(),
                    )));
                }
                match self.source.next_chunk() {
                    Some(Ok(bytes)) => match self.parser.feed(&bytes) {
                        Ok(lines) => self.pending_lines.extend(lines),
                        Err(e) => {
                            self.done = true;
                            return Some(Err(e));
                        }
                    },
                    Some(Err(e)) => {
                        self.done = true;
                        return Some(Err(e));
                    }
                    None => {
                        self.source_ended = true;
                        match self.parser.finish() {
                            Ok(Some(line)) => self.pending_lines.push_back(line),
                            Ok(None) => {}
                            Err(e) => {
                                self.done = true;
                                return Some(Err(e));
                            }
                        }
                    }
                }
            };
            if let Err(e) = self.translate(&line) {
                self.done = true;
                self.pending_events.clear();
                return Some(Err(e));
            }
        }
    }
}

impl<S: ByteSource> OllamaStream<S> {
    fn translate(&mut self, line: &str) -> Result<(), StreamError> {
        self.digest.update(line.as_bytes());
        self.digest.update(b"\n");
        let v: Value = serde_json::from_str(line)
            .map_err(|_| StreamError::Protocol("truncated or unparseable ndjson line".into()))?;
        let Some(chunk) = v.as_object() else {
            return Err(StreamError::Protocol(
                "an ndjson line is not a JSON object".into(),
            ));
        };
        if let Some(error) = chunk.get("error").filter(|e| !e.is_null()) {
            // A label only: Ollama's error is prose, which stays out. A
            // context overflow is named so the loop compacts instead of
            // retrying the same prompt.
            let prose = error.as_str().unwrap_or_default().to_ascii_lowercase();
            let label = if prose.contains("context length") || prose.contains("context window") {
                "context_overflow"
            } else {
                "ollama_error"
            };
            return Err(StreamError::Upstream(label.into()));
        }
        if let Some(message) = chunk.get("message").filter(|m| !m.is_null()) {
            if !message.is_object() {
                return Err(StreamError::Protocol("message is not an object".into()));
            }
            if let Some(text) = non_empty_str(message, "thinking")? {
                self.pending_events
                    .push_back(AssistantMessageEvent::ThinkingDelta { text });
            }
            if let Some(text) = non_empty_str(message, "content")? {
                self.pending_events
                    .push_back(AssistantMessageEvent::TextDelta { text });
            }
            match message.get("tool_calls") {
                None | Some(Value::Null) => {}
                Some(Value::Array(calls)) => {
                    for call in calls {
                        self.translate_call(call)?;
                    }
                }
                Some(_) => {
                    return Err(StreamError::Protocol("tool_calls is not an array".into()));
                }
            }
        }
        match chunk.get("done") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(()),
            Some(Value::Bool(true)) => self.on_done(chunk),
            Some(_) => Err(StreamError::Protocol("done is not a boolean".into())),
        }
    }

    /// One whole call: open, its arguments in one fragment, close.
    fn translate_call(&mut self, call: &Value) -> Result<(), StreamError> {
        let function = call
            .get("function")
            .filter(|f| f.is_object())
            .ok_or_else(|| StreamError::Protocol("a tool call has no function".into()))?;
        let name = function
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.trim().is_empty())
            .ok_or_else(|| StreamError::Protocol("a tool call names no function".into()))?;
        let args = match function.get("arguments") {
            // Absent or null: no evidence either way; a zero-argument call
            // on a clean stop, suspect on a length stop.
            None | Some(Value::Null) => String::new(),
            Some(Value::Object(_)) => {
                serde_json::to_string(&function["arguments"]).map_err(|_| {
                    StreamError::Protocol("tool call arguments did not serialize".into())
                })?
            }
            Some(Value::String(raw)) => {
                if !raw.trim().is_empty() {
                    match serde_json::from_str::<Value>(raw) {
                        Ok(decoded) if !decoded.is_object() => {
                            return Err(StreamError::Protocol(
                                "tool call arguments are not a JSON object".into(),
                            ));
                        }
                        Ok(_) => {}
                        // Not complete JSON: the call is flagged (the
                        // message pauses); the raw bytes still reach the
                        // assembler, which refuses them typed.
                        Err(_) => self.incomplete_call = true,
                    }
                }
                raw.clone()
            }
            Some(_) => {
                return Err(StreamError::Protocol(
                    "tool call arguments are not a JSON object".into(),
                ));
            }
        };
        let slot = self.next_slot;
        self.next_slot = self
            .next_slot
            .checked_add(1)
            .ok_or_else(|| StreamError::Protocol("too many tool calls".into()))?;
        let id = match call.get("id").and_then(Value::as_str) {
            Some(id) if !id.trim().is_empty() && !self.ids.contains(id) => id.to_string(),
            _ => format!("ollama_{slot}_{:08x}", self.digest.digest()),
        };
        self.ids.insert(id.clone());
        self.pending_events
            .push_back(AssistantMessageEvent::ToolCallStart {
                index: slot,
                id,
                name: name.to_string(),
            });
        if !args.is_empty() {
            self.pending_events
                .push_back(AssistantMessageEvent::ToolCallArgsDelta {
                    index: slot,
                    args_fragment: args,
                });
        }
        self.pending_events
            .push_back(AssistantMessageEvent::ToolCallEnd { index: slot });
        Ok(())
    }

    fn on_done(&mut self, chunk: &Map<String, Value>) -> Result<(), StreamError> {
        let count = |key: &str| -> Result<u64, StreamError> {
            match chunk.get(key) {
                None | Some(Value::Null) => Ok(0),
                Some(v) => v
                    .as_u64()
                    .ok_or_else(|| StreamError::Protocol("a usage count is not a count".into())),
            }
        };
        let usage = Usage {
            input: count("prompt_eval_count")?,
            output: count("eval_count")?,
            ..Usage::default()
        };
        let reason = match chunk.get("done_reason") {
            None | Some(Value::Null) => None,
            Some(Value::String(r)) => Some(r.as_str()),
            Some(_) => {
                return Err(StreamError::Protocol("done_reason is not a string".into()));
            }
        };
        let mut stop_reason = ollama_stop_reason(reason);
        if self.incomplete_call {
            stop_reason = StopReason::Paused;
        }
        self.pending_events
            .push_back(AssistantMessageEvent::Usage { usage });
        self.pending_events
            .push_back(AssistantMessageEvent::Done { stop_reason });
        self.done = true;
        Ok(())
    }
}

/// A string field, `None` when absent, null or empty; any other type is a
/// typed error.
fn non_empty_str(v: &Value, key: &str) -> Result<Option<String>, StreamError> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.is_empty() => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(StreamError::Protocol(format!("{key} is not a string"))),
    }
}

/// `done_reason` → the stop vocabulary (gjc `mapDoneReason`): `length`
/// pauses; `stop`, `tool_calls`, `load`, an absent reason and any other
/// spelling complete the message (the loop continues on tool calls).
pub fn ollama_stop_reason(done_reason: Option<&str>) -> StopReason {
    match done_reason {
        Some("length") => StopReason::Paused,
        _ => StopReason::Completed,
    }
}

/// Ollama's `think` request field: a switch, or an effort level for the
/// models that take one (gjc `mapReasoning`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OllamaThink {
    Off,
    On,
    Low,
    Medium,
    High,
}

impl OllamaThink {
    fn to_wire(self) -> Value {
        match self {
            OllamaThink::Off => json!(false),
            OllamaThink::On => json!(true),
            OllamaThink::Low => json!("low"),
            OllamaThink::Medium => json!("medium"),
            OllamaThink::High => json!("high"),
        }
    }
}

/// The caller's tool choice. Ollama's `/api/chat` has no `tool_choice`
/// field, so the encoder narrows the tool list instead and never sends one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OllamaToolChoice {
    /// The wire's only behaviour: the model decides.
    Auto,
    /// No tool may be called: the tools are not sent.
    None,
    /// Some tool must be called. The wire cannot force it, so the encoder
    /// REFUSES (typed) rather than send a request that may not honour it.
    Required,
    /// Only this tool may be called: the list narrows to it. The wire still
    /// cannot force the call; a name not in the list is refused.
    Tool(String),
}

/// The per-endpoint options the Ollama encoder honors. The default is the
/// local profile: `think` unset (the model's own default) and no narrowing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OllamaCompat {
    pub think: Option<OllamaThink>,
    pub tool_choice: Option<OllamaToolChoice>,
}

/// Encode the request body for `POST {base}/api/chat` from the port's own
/// words. Pure and total: a shape this encoder cannot serialize is a typed
/// refusal.
///
/// Ported from gjc's `createChatBody` / `convertMessages`. Recorded
/// differences:
/// - thinking is not replayed (gjc sends `thinking` on assistant history;
///   the completions encoder's law holds here: a local model's reasoning
///   does not go back into its own history, and Anthropic's redacted
///   blocks belong to the wire that produced them);
/// - `tool_choice` is never sent (gjc sends `"required"` and retries
///   without it when refused); `Required` is refused typed instead;
/// - a call with no result gets an explicit note and a result whose call
///   is gone becomes user text, as on the completions wire (the shared
///   repair in `openai_compat`).
pub fn encode_request(
    request: &StreamRequest<'_>,
    compat: &OllamaCompat,
) -> Result<Value, StreamError> {
    let mut systems: Vec<Value> = Vec::new();
    // The completions wire's shape first (ids on calls, `tool_call_id` on
    // results) so the shared orphan repair applies; ids never reach this
    // wire, which pairs a result to its call by position and `tool_name`.
    let mut messages: Vec<Value> = Vec::new();
    for message in request.messages {
        match message.role {
            Role::System => {
                for block in &message.content {
                    if let ContentBlock::Text { text } = block
                        && !text.trim().is_empty()
                    {
                        // One message per prompt (gjc: a stable prefix
                        // keeps the KV cache when only the last changes).
                        systems.push(json!({ "role": "system", "content": text }));
                    }
                }
            }
            Role::User => encode_user(message, &mut messages)?,
            Role::Assistant => encode_assistant(message, &mut messages)?,
        }
    }
    super::openai_compat::pair_orphan_calls(&mut messages);
    super::openai_compat::demote_orphan_tool_messages(&mut messages);
    let messages = to_ollama_messages(messages)?;

    let tools: Vec<&crate::stream::ToolSpec> = match &compat.tool_choice {
        None | Some(OllamaToolChoice::Auto) => request.tools.iter().collect(),
        Some(OllamaToolChoice::None) => Vec::new(),
        Some(OllamaToolChoice::Required) => {
            return Err(StreamError::Protocol(
                "the ollama chat wire cannot require a tool call".into(),
            ));
        }
        Some(OllamaToolChoice::Tool(name)) => {
            let named: Vec<_> = request.tools.iter().filter(|t| &t.name == name).collect();
            if named.is_empty() {
                return Err(StreamError::Protocol(
                    "the named tool choice is not among the tools".into(),
                ));
            }
            named
        }
    };
    let tools: Vec<Value> = tools
        .into_iter()
        .map(|tool| {
            let parameters: Value = serde_json::from_str(&tool.parameters_json)
                .map_err(|_| StreamError::Protocol("tool parameters schema is not JSON".into()))?;
            if !parameters.is_object() {
                return Err(StreamError::Protocol(
                    "tool parameters schema is not a JSON object".into(),
                ));
            }
            Ok(json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": parameters,
                },
            }))
        })
        .collect::<Result<Vec<Value>, StreamError>>()?;

    let mut all = systems;
    all.extend(messages);
    let mut body = json!({
        "model": request.model,
        "messages": all,
        "stream": true,
        "options": { "num_predict": request.max_output_tokens },
    });
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    if let Some(think) = compat.think {
        body["think"] = think.to_wire();
    }
    Ok(body)
}

/// A user message: its tool results first (each a `tool` message), then
/// its non-blank text joined by a newline (gjc `toPlainContent`).
fn encode_user(message: &Message, out: &mut Vec<Value>) -> Result<(), StreamError> {
    for block in &message.content {
        if let ContentBlock::ToolResult {
            call_id, preview, ..
        } = block
        {
            if call_id.trim().is_empty() {
                return Err(StreamError::Protocol(
                    "a tool result names no call id".into(),
                ));
            }
            out.push(json!({ "role": "tool", "tool_call_id": call_id, "content": preview }));
        }
    }
    let text: Vec<&str> = message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
        .collect();
    if !text.is_empty() {
        out.push(json!({ "role": "user", "content": text.join("\n") }));
    }
    Ok(())
}

/// An assistant message: non-blank text joined by a newline, tool calls
/// with their arguments as a JSON object (the wire's shape); skipped when
/// it carries neither.
fn encode_assistant(message: &Message, out: &mut Vec<Value>) -> Result<(), StreamError> {
    let mut text: Vec<&str> = Vec::new();
    let mut calls: Vec<Value> = Vec::new();
    for block in &message.content {
        match block {
            ContentBlock::Text { text: t } if !t.trim().is_empty() => text.push(t),
            ContentBlock::Text { .. }
            | ContentBlock::Thinking { .. }
            | ContentBlock::RedactedThinking { .. } => {}
            ContentBlock::ToolUse {
                id,
                name,
                arguments_json,
            } => {
                if id.trim().is_empty() {
                    return Err(StreamError::Protocol("a tool call names no id".into()));
                }
                let arguments: Value = if arguments_json.trim().is_empty() {
                    json!({})
                } else {
                    serde_json::from_str(arguments_json).map_err(|_| {
                        StreamError::Protocol("tool call arguments are not JSON".into())
                    })?
                };
                if !arguments.is_object() {
                    return Err(StreamError::Protocol(
                        "tool call arguments are not a JSON object".into(),
                    ));
                }
                calls.push(json!({
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": arguments },
                }));
            }
            ContentBlock::ToolResult { .. } => {
                return Err(StreamError::Protocol(
                    "a tool result cannot ride an assistant message".into(),
                ));
            }
        }
    }
    if text.is_empty() && calls.is_empty() {
        return Ok(());
    }
    let mut msg = json!({ "role": "assistant", "content": text.join("\n") });
    if !calls.is_empty() {
        msg["tool_calls"] = Value::Array(calls);
    }
    out.push(msg);
    Ok(())
}

/// The repaired completions-shaped list → the wire's: a tool message names
/// its call's function (`tool_name`) instead of an id, calls lose their id,
/// and a demoted result's text parts join into one string. A result's name
/// comes from the assistant message right before its run (the repair has
/// already put every result there), so an id repeated in an earlier turn
/// cannot lend a result the wrong name.
fn to_ollama_messages(messages: Vec<Value>) -> Result<Vec<Value>, StreamError> {
    let mut names: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut out = Vec::with_capacity(messages.len());
    for mut message in messages {
        match message.get("role").and_then(Value::as_str) {
            Some("assistant") => {
                names.clear();
                if let Some(calls) = message.get_mut("tool_calls").and_then(Value::as_array_mut) {
                    for call in calls {
                        let Some(fields) = call.as_object_mut() else {
                            continue;
                        };
                        let id = fields.remove("id");
                        let name = fields
                            .get("function")
                            .and_then(|f| f.get("name"))
                            .and_then(Value::as_str);
                        if let (Some(Value::String(id)), Some(name)) = (id, name)
                            && names.insert(id, name.to_string()).is_some()
                        {
                            return Err(StreamError::Protocol(
                                "two tool calls in one message share an id".into(),
                            ));
                        }
                    }
                }
                out.push(message);
            }
            Some("tool") => {
                let id = message
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let name = names.get(id).cloned().ok_or_else(|| {
                    StreamError::Protocol("a tool result's call names no function".into())
                })?;
                let content = message.get("content").cloned().unwrap_or(json!(""));
                out.push(json!({ "role": "tool", "content": content, "tool_name": name }));
            }
            _ => {
                if let Some(parts) = message.get("content").and_then(Value::as_array) {
                    let text: Vec<&str> = parts
                        .iter()
                        .filter_map(|p| p.get("text").and_then(Value::as_str))
                        .collect();
                    message["content"] = json!(text.join("\n"));
                }
                out.push(message);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::{ToolArgsAssembler, ToolSpec};

    struct Bytes(std::vec::IntoIter<Result<Vec<u8>, StreamError>>);
    impl ByteSource for Bytes {
        fn next_chunk(&mut self) -> Option<Result<Vec<u8>, StreamError>> {
            self.0.next()
        }
    }
    fn events(bytes: &[u8]) -> Vec<Result<AssistantMessageEvent, StreamError>> {
        ollama_chat_stream(Bytes(vec![Ok(bytes.to_vec())].into_iter())).collect()
    }
    fn ok(events: Vec<Result<AssistantMessageEvent, StreamError>>) -> Vec<AssistantMessageEvent> {
        events
            .into_iter()
            .map(|e| e.expect("no stream error"))
            .collect()
    }
    fn fixture(name: &str) -> &'static [u8] {
        match name {
            "plain_text_with_usage" => {
                include_bytes!("../../tests/fixtures/ollama-chat/plain_text_with_usage.ndjson")
            }
            "tool_call_object_args" => {
                include_bytes!("../../tests/fixtures/ollama-chat/tool_call_object_args.ndjson")
            }
            "tool_call_string_args" => {
                include_bytes!("../../tests/fixtures/ollama-chat/tool_call_string_args.ndjson")
            }
            "truncated_tool_call" => {
                include_bytes!("../../tests/fixtures/ollama-chat/truncated_tool_call.ndjson")
            }
            "length_stop_object_args" => {
                include_bytes!("../../tests/fixtures/ollama-chat/length_stop_object_args.ndjson")
            }
            "error_line" => include_bytes!("../../tests/fixtures/ollama-chat/error_line.ndjson"),
            "no_done" => include_bytes!("../../tests/fixtures/ollama-chat/no_done.ndjson"),
            "crlf_unterminated_done" => {
                include_bytes!("../../tests/fixtures/ollama-chat/crlf_unterminated_done.ndjson")
            }
            _ => b"",
        }
    }

    /// The plain stream, pinned event for event: thinking, then text, then
    /// the counts as usage, then ONE Done.
    #[test]
    fn pinned_plain_stream_maps_exactly() {
        let ev = ok(events(fixture("plain_text_with_usage")));
        assert_eq!(
            ev,
            vec![
                AssistantMessageEvent::ThinkingDelta {
                    text: "The user".into()
                },
                AssistantMessageEvent::ThinkingDelta {
                    text: " wants a greeting.".into()
                },
                AssistantMessageEvent::TextDelta {
                    text: "Hello".into()
                },
                AssistantMessageEvent::TextDelta {
                    text: " there.".into()
                },
                AssistantMessageEvent::Usage {
                    usage: Usage {
                        input: 26,
                        output: 9,
                        ..Usage::default()
                    }
                },
                AssistantMessageEvent::Done {
                    stop_reason: StopReason::Completed
                },
            ]
        );
    }

    /// CRLF line endings and a terminal line without its newline: the same
    /// events as LF, and the unterminated `done` line still ends the
    /// message.
    #[test]
    fn pinned_crlf_and_an_unterminated_done_line() {
        let ev = ok(events(fixture("crlf_unterminated_done")));
        assert_eq!(
            ev,
            vec![
                AssistantMessageEvent::TextDelta { text: "Hi".into() },
                AssistantMessageEvent::Usage {
                    usage: Usage {
                        input: 3,
                        output: 1,
                        ..Usage::default()
                    }
                },
                AssistantMessageEvent::Done {
                    stop_reason: StopReason::Paused
                },
            ]
        );
    }

    fn assemble(ev: &[AssistantMessageEvent]) -> (Vec<(u32, String, String)>, ToolArgsAssembler) {
        let mut assembler = ToolArgsAssembler::default();
        let mut calls = Vec::new();
        for e in ev {
            match e {
                AssistantMessageEvent::ToolCallStart { index, id, name } => {
                    assembler.start(*index, id, name);
                    calls.push((*index, id.clone(), name.clone()));
                }
                AssistantMessageEvent::ToolCallArgsDelta {
                    index,
                    args_fragment,
                } => assembler.push(*index, args_fragment),
                AssistantMessageEvent::ToolCallEnd { index } => assembler.end(*index),
                _ => {}
            }
        }
        (calls, assembler)
    }

    /// Object arguments: two calls in one line, the wire's id kept on the
    /// first, a deterministic id generated for the second, each call
    /// opened, filled and closed on arrival; the arguments reach the
    /// assembler as the object's JSON.
    #[test]
    fn pinned_object_arguments_and_ids() {
        let ev = ok(events(fixture("tool_call_object_args")));
        let (calls, assembler) = assemble(&ev);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0], (0, "call_7".to_string(), "read".to_string()));
        assert_eq!(calls[1].0, 1);
        assert_eq!(calls[1].2, "list");
        assert!(
            calls[1].1.starts_with("ollama_1_") && calls[1].1.len() == "ollama_1_".len() + 8,
            "{:?}",
            calls[1].1
        );
        let again = ok(events(fixture("tool_call_object_args")));
        assert_eq!(assemble(&again).0, calls, "generated ids are deterministic");
        assert_eq!(
            assembler.finish(0).expect("valid"),
            r#"{"path":"src/a.rs"}"#
        );
        assert_eq!(assembler.finish(1).expect("absent args"), "{}");
        assert_eq!(
            ev.last(),
            Some(&AssistantMessageEvent::Done {
                stop_reason: StopReason::Completed
            })
        );
    }

    /// A server id repeated within one message is replaced by a generated
    /// one: ids stay unique in the message (two results can never pair to
    /// one call).
    #[test]
    fn pinned_a_repeated_server_id_is_replaced() {
        let ev = ok(events(
            b"{\"message\":{\"tool_calls\":[{\"id\":\"c\",\"function\":{\"name\":\"read\",\"arguments\":{}}},{\"id\":\"c\",\"function\":{\"name\":\"list\",\"arguments\":{}}}]}}\n{\"done\":true}\n",
        ));
        let (calls, _) = assemble(&ev);
        assert_eq!(calls[0].1, "c");
        assert!(calls[1].1.starts_with("ollama_1_"), "{calls:?}");
    }

    /// String arguments (a compatible server's shape) reach the assembler
    /// byte-identical.
    #[test]
    fn pinned_string_arguments_are_byte_identical() {
        let ev = ok(events(fixture("tool_call_string_args")));
        let (calls, assembler) = assemble(&ev);
        assert_eq!(calls.len(), 1);
        assert_eq!(
            assembler.finish(0).expect("valid"),
            r#"{"pattern": "*.rs" }"#
        );
        assert!(matches!(
            ev.last(),
            Some(AssistantMessageEvent::Done {
                stop_reason: StopReason::Completed
            })
        ));
    }

    /// The truncated-call flag: string arguments cut mid-JSON under an
    /// explicit `tool_calls` reason still pause the message (stricter than
    /// gjc, which trusts the reason); the call is emitted, not dropped, and
    /// its bytes are refused by the assembler.
    #[test]
    fn pinned_truncated_string_arguments_pause_and_are_kept() {
        let ev = ok(events(fixture("truncated_tool_call")));
        let (calls, assembler) = assemble(&ev);
        assert_eq!(calls.len(), 1, "the call is flagged, not dropped");
        assert!(assembler.finish(0).is_err(), "the bytes never parse");
        assert_eq!(
            ev.last(),
            Some(&AssistantMessageEvent::Done {
                stop_reason: StopReason::Paused
            })
        );
    }

    /// A length stop pauses even when the object arguments look whole: an
    /// object carries no evidence it was finished (gjc fails it closed).
    #[test]
    fn pinned_length_stop_pauses_object_arguments() {
        let ev = ok(events(fixture("length_stop_object_args")));
        assert_eq!(assemble(&ev).0.len(), 1);
        assert_eq!(
            ev.last(),
            Some(&AssistantMessageEvent::Done {
                stop_reason: StopReason::Paused
            })
        );
    }

    /// Refusals: an error line is upstream (no prose in it), a stream
    /// without its done line is a protocol error, and so are malformed
    /// lines and shapes.
    #[test]
    fn pinned_stream_refusals_are_typed() {
        let ev = events(fixture("error_line"));
        assert!(
            matches!(
                ev.first(),
                Some(Ok(AssistantMessageEvent::TextDelta { .. }))
            ),
            "{ev:?}"
        );
        match ev.last() {
            Some(Err(StreamError::Upstream(label))) => assert_eq!(label, "ollama_error"),
            other => panic!("an upstream error: {other:?}"),
        }
        let ev = events(b"{\"error\":\"the input length exceeds the context length\"}\n");
        assert!(
            matches!(ev.last(), Some(Err(StreamError::Upstream(l))) if l == "context_overflow"),
            "{ev:?}"
        );
        let ev = events(fixture("no_done"));
        assert!(
            matches!(ev.last(), Some(Err(StreamError::Protocol(_)))),
            "{ev:?}"
        );
        assert!(
            !ev.iter()
                .any(|e| matches!(e, Ok(AssistantMessageEvent::Done { .. }))),
            "no Done is invented"
        );
        for bad in [
            &b"{\"message\":{\"content\":\"x\"}"[..],
            b"[1]\n",
            b"{\"message\":\"x\",\"done\":true}\n",
            b"{\"message\":{\"content\":7},\"done\":true}\n",
            b"{\"message\":{\"tool_calls\":{}},\"done\":true}\n",
            b"{\"message\":{\"tool_calls\":[{\"function\":{\"arguments\":{}}}]},\"done\":true}\n",
            b"{\"message\":{\"tool_calls\":[{\"function\":{\"name\":\"a\",\"arguments\":[1]}}]},\"done\":true}\n",
            b"{\"message\":{\"tool_calls\":[{\"function\":{\"name\":\"a\",\"arguments\":\"[1]\"}}]},\"done\":true}\n",
            b"{\"done\":\"yes\"}\n",
            b"{\"done\":true,\"done_reason\":1}\n",
            b"{\"done\":true,\"eval_count\":-1}\n",
            b"",
        ] {
            let ev = events(bad);
            assert!(
                matches!(ev.last(), Some(Err(StreamError::Protocol(_)))),
                "{:?} → {ev:?}",
                String::from_utf8_lossy(bad)
            );
            assert_eq!(
                ev.iter().filter(|e| e.is_err()).count(),
                1,
                "one error, then the stream ends"
            );
        }
        // Nothing after the done line is read.
        let ev = ok(events(b"{\"done\":true}\nnot json\n"));
        assert_eq!(
            ev,
            vec![
                AssistantMessageEvent::Usage {
                    usage: Usage::default()
                },
                AssistantMessageEvent::Done {
                    stop_reason: StopReason::Completed
                }
            ]
        );
        // A transport failure passes through as itself.
        let ev: Vec<_> = ollama_chat_stream(Bytes(
            vec![
                Ok(b"{\"message\":{\"content\":\"a\"}}\n".to_vec()),
                Err(StreamError::Transport("reset".into())),
            ]
            .into_iter(),
        ))
        .collect();
        assert!(matches!(ev.last(), Some(Err(StreamError::Transport(_)))));
    }

    /// The done-reason mapping is closed: only `length` pauses.
    #[test]
    fn pinned_done_reason_mapping() {
        assert_eq!(ollama_stop_reason(Some("length")), StopReason::Paused);
        for reason in [Some("stop"), Some("tool_calls"), Some("load"), None] {
            assert_eq!(ollama_stop_reason(reason), StopReason::Completed);
        }
    }

    /// Seeded fuzz (xorshift64*): lines drawn from valid and broken shapes,
    /// joined, then split at random points. The parser never panics,
    /// yields at most one error, and nothing follows an error or a Done.
    #[test]
    fn pinned_ollama_parser_never_panics_on_arbitrary_lines() {
        let mut state = 0xA0761D6478BD642Fu64;
        let mut next = move || {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            state.wrapping_mul(0x2545F4914F6CDD1D)
        };
        let lines = [
            "{\"message\":{\"role\":\"assistant\",\"content\":\"a\"},\"done\":false}",
            "{\"message\":{\"thinking\":\"t\"},\"done\":false}",
            "{\"message\":{\"tool_calls\":[{\"function\":{\"name\":\"r\",\"arguments\":{\"p\":1}}}]}}",
            "{\"message\":{\"tool_calls\":[{\"function\":{\"name\":\"r\",\"arguments\":\"{\\\"p\\\"\"}}]}}",
            "{\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":3,\"eval_count\":2}",
            "{\"done\":true,\"done_reason\":\"length\"}",
            "{\"error\":\"boom\"}",
            "{\"message\":",
            "null",
            "",
            "\r",
            "{}",
        ];
        for _ in 0..5_000 {
            let n = (next() % 8) as usize;
            let mut body = String::new();
            for _ in 0..n {
                body.push_str(lines[(next() as usize) % lines.len()]);
                if next() % 5 != 0 {
                    body.push('\n');
                }
            }
            let bytes = body.into_bytes();
            let mut chunks = Vec::new();
            let mut rest: &[u8] = &bytes;
            while !rest.is_empty() {
                let cut = 1 + (next() as usize) % rest.len();
                let (a, b) = rest.split_at(cut);
                chunks.push(Ok(a.to_vec()));
                rest = b;
            }
            let ev: Vec<_> = ollama_chat_stream(Bytes(chunks.into_iter()))
                .take(10_000)
                .collect();
            let errors = ev.iter().filter(|e| e.is_err()).count();
            assert!(errors <= 1, "{ev:?}");
            if let Some(pos) = ev
                .iter()
                .position(|e| e.is_err() || matches!(e, Ok(AssistantMessageEvent::Done { .. })))
            {
                assert_eq!(pos, ev.len() - 1, "nothing follows the end: {ev:?}");
            } else {
                panic!("every stream ends in a Done or an error: {ev:?}");
            }
        }
    }

    fn user(text: &str) -> Message {
        Message {
            role: Role::User,
            content: vec![ContentBlock::Text { text: text.into() }],
        }
    }
    fn system(text: &str) -> Message {
        Message {
            role: Role::System,
            content: vec![ContentBlock::Text { text: text.into() }],
        }
    }
    fn tool(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: format!("the {name} tool"),
            parameters_json: "{\"type\":\"object\"}".into(),
        }
    }
    fn request<'a>(messages: &'a [Message], tools: &'a [ToolSpec]) -> StreamRequest<'a> {
        StreamRequest {
            model: "qwen3:8b",
            messages,
            max_output_tokens: 512,
            tools,
        }
    }

    /// The whole body, pinned exactly, for one tool round trip under the
    /// local defaults: one system message per prompt, the cap as
    /// `options.num_predict`, the call's arguments as an object, the
    /// result as a `tool` message naming its function, thinking dropped,
    /// no `think` and no `tool_choice`.
    #[test]
    fn pinned_ollama_body_for_a_tool_round_trip() {
        let messages = vec![
            system("You are a coder."),
            system("Be brief."),
            user("read a.rs"),
            Message {
                role: Role::Assistant,
                content: vec![
                    ContentBlock::Thinking {
                        text: "need the file".into(),
                        signature: None,
                    },
                    ContentBlock::RedactedThinking {
                        data: "opaque".into(),
                    },
                    ContentBlock::Text {
                        text: "Reading.".into(),
                    },
                    ContentBlock::ToolUse {
                        id: "ollama_0_0badf00d".into(),
                        name: "read".into(),
                        arguments_json: "{\"path\":\"a.rs\"}".into(),
                    },
                ],
            },
            Message {
                role: Role::User,
                content: vec![
                    ContentBlock::ToolResult {
                        call_id: "ollama_0_0badf00d".into(),
                        ok: true,
                        preview: "fn main() {}".into(),
                        truncated: false,
                    },
                    ContentBlock::Text {
                        text: "and then?".into(),
                    },
                ],
            },
        ];
        let tools = vec![tool("read")];
        let body =
            encode_request(&request(&messages, &tools), &OllamaCompat::default()).expect("encodes");
        assert_eq!(
            body,
            json!({
                "model": "qwen3:8b",
                "stream": true,
                "options": { "num_predict": 512 },
                "messages": [
                    { "role": "system", "content": "You are a coder." },
                    { "role": "system", "content": "Be brief." },
                    { "role": "user", "content": "read a.rs" },
                    {
                        "role": "assistant",
                        "content": "Reading.",
                        "tool_calls": [{
                            "type": "function",
                            "function": { "name": "read", "arguments": { "path": "a.rs" } }
                        }]
                    },
                    { "role": "tool", "content": "fn main() {}", "tool_name": "read" },
                    { "role": "user", "content": "and then?" }
                ],
                "tools": [{
                    "type": "function",
                    "function": {
                        "name": "read",
                        "description": "the read tool",
                        "parameters": { "type": "object" }
                    }
                }]
            })
        );
    }

    /// `think` and the tool-choice narrowing: `None` drops the tools, a
    /// named tool narrows the list to it, `Auto` keeps them all, and no
    /// `tool_choice` field is ever sent.
    #[test]
    fn pinned_think_and_tool_choice_narrowing() {
        let messages = vec![user("hi")];
        let tools = vec![tool("read"), tool("grep")];
        let names = |body: &Value| -> Vec<String> {
            body["tools"]
                .as_array()
                .map(|t| {
                    t.iter()
                        .map(|t| t["function"]["name"].as_str().unwrap_or("").to_string())
                        .collect()
                })
                .unwrap_or_default()
        };
        for (think, wire) in [
            (OllamaThink::Off, json!(false)),
            (OllamaThink::On, json!(true)),
            (OllamaThink::Low, json!("low")),
            (OllamaThink::Medium, json!("medium")),
            (OllamaThink::High, json!("high")),
        ] {
            let body = encode_request(
                &request(&messages, &tools),
                &OllamaCompat {
                    think: Some(think),
                    tool_choice: None,
                },
            )
            .expect("encodes");
            assert_eq!(body["think"], wire);
        }
        let with = |choice: OllamaToolChoice| {
            encode_request(
                &request(&messages, &tools),
                &OllamaCompat {
                    think: None,
                    tool_choice: Some(choice),
                },
            )
        };
        let auto = with(OllamaToolChoice::Auto).expect("auto");
        assert_eq!(names(&auto), vec!["read", "grep"]);
        let none = with(OllamaToolChoice::None).expect("none");
        assert!(none.get("tools").is_none(), "none sends no tools");
        let named = with(OllamaToolChoice::Tool("grep".into())).expect("named");
        assert_eq!(names(&named), vec!["grep"]);
        for body in [&auto, &none, &named] {
            assert!(body.get("tool_choice").is_none());
            assert!(body.get("think").is_none());
        }
        assert!(matches!(
            with(OllamaToolChoice::Required),
            Err(StreamError::Protocol(_))
        ));
        assert!(matches!(
            with(OllamaToolChoice::Tool("edit".into())),
            Err(StreamError::Protocol(_))
        ));
    }

    /// The shared orphan repair, on this wire's shape: an unanswered call
    /// gets a note naming its function, a result whose call is gone becomes
    /// user text (one string), and a zero-argument call sends `{}`.
    #[test]
    fn pinned_orphans_on_the_ollama_wire() {
        let call = |id: &str, name: &str, args: &str| ContentBlock::ToolUse {
            id: id.into(),
            name: name.into(),
            arguments_json: args.into(),
        };
        let result = |id: &str, body: &str| ContentBlock::ToolResult {
            call_id: id.into(),
            ok: true,
            preview: body.into(),
            truncated: false,
        };
        let messages = vec![
            Message {
                role: Role::User,
                content: vec![result("gone", "OLD")],
            },
            Message {
                role: Role::Assistant,
                content: vec![call("a", "read", "{}"), call("b", "list", "")],
            },
            Message {
                role: Role::User,
                content: vec![result("a", "A")],
            },
            user("next"),
        ];
        let body =
            encode_request(&request(&messages, &[]), &OllamaCompat::default()).expect("encodes");
        assert_eq!(
            body["messages"],
            json!([
                {
                    "role": "user",
                    "content": "(the result of an earlier tool call whose request is no longer in context)\nOLD"
                },
                {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [
                        { "type": "function", "function": { "name": "read", "arguments": {} } },
                        { "type": "function", "function": { "name": "list", "arguments": {} } }
                    ]
                },
                { "role": "tool", "content": "A", "tool_name": "read" },
                {
                    "role": "tool",
                    "content": "(no tool result was recorded for this call)",
                    "tool_name": "list"
                },
                { "role": "user", "content": "next" }
            ])
        );
    }

    /// An id reused in a later turn names that turn's function: a result
    /// takes its name from the assistant message right before it.
    #[test]
    fn pinned_a_reused_id_takes_its_own_turns_name() {
        let turn = |name: &str| Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "same".into(),
                name: name.into(),
                arguments_json: "{}".into(),
            }],
        };
        let result = |body: &str| Message {
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                call_id: "same".into(),
                ok: true,
                preview: body.into(),
                truncated: false,
            }],
        };
        let messages = vec![turn("read"), result("R"), turn("list"), result("L")];
        let body =
            encode_request(&request(&messages, &[]), &OllamaCompat::default()).expect("encodes");
        assert_eq!(
            body["messages"][1],
            json!({ "role": "tool", "content": "R", "tool_name": "read" })
        );
        assert_eq!(
            body["messages"][3],
            json!({ "role": "tool", "content": "L", "tool_name": "list" })
        );
    }

    /// The encoder's typed refusals.
    #[test]
    fn pinned_ollama_encoder_refuses_typed() {
        let assistant = |block: ContentBlock| {
            vec![Message {
                role: Role::Assistant,
                content: vec![block],
            }]
        };
        let cases = [
            assistant(ContentBlock::ToolUse {
                id: " ".into(),
                name: "read".into(),
                arguments_json: "{}".into(),
            }),
            assistant(ContentBlock::ToolUse {
                id: "a".into(),
                name: "read".into(),
                arguments_json: "{\"p\"".into(),
            }),
            assistant(ContentBlock::ToolUse {
                id: "a".into(),
                name: "read".into(),
                arguments_json: "[1]".into(),
            }),
            assistant(ContentBlock::ToolResult {
                call_id: "a".into(),
                ok: true,
                preview: String::new(),
                truncated: false,
            }),
            vec![Message {
                role: Role::Assistant,
                content: vec![
                    ContentBlock::ToolUse {
                        id: "a".into(),
                        name: "read".into(),
                        arguments_json: "{}".into(),
                    },
                    ContentBlock::ToolUse {
                        id: "a".into(),
                        name: "list".into(),
                        arguments_json: "{}".into(),
                    },
                ],
            }],
            vec![Message {
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    call_id: String::new(),
                    ok: true,
                    preview: String::new(),
                    truncated: false,
                }],
            }],
        ];
        for messages in &cases {
            assert!(
                matches!(
                    encode_request(&request(messages, &[]), &OllamaCompat::default()),
                    Err(StreamError::Protocol(_))
                ),
                "{messages:?}"
            );
        }
        for schema in ["not json", "[1]"] {
            let tools = vec![ToolSpec {
                name: "t".into(),
                description: String::new(),
                parameters_json: schema.into(),
            }];
            assert!(matches!(
                encode_request(&request(&[], &tools), &OllamaCompat::default()),
                Err(StreamError::Protocol(_))
            ));
        }
    }
}
