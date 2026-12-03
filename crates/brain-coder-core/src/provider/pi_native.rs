//! The pi-native wire (rp8-replan W4): gjc's own transport, both halves,
//! ported in behaviour from gjc's `pi-native-client.ts` and
//! `pi-native-server.ts` (and their tests).
//!
//! The wire is a MODEL PROXY. The request is a canonical `Context`
//! (`systemPrompt`, `messages`, `tools`) plus an options bag, posted to
//! `{base}/v1/pi/stream`; the response is SSE whose every `data:` payload
//! is one canonical `AssistantMessageEvent` (`start`, `text_*`,
//! `thinking_*`, `toolcall_*`, `done`, `error`), ending `data: [DONE]`.
//! Tools travel as DEFINITIONS only: the model's calls come back as events
//! and the caller runs its own tools. Nothing on this wire executes a tool,
//! and nothing here adds a way to.
//!
//! The two directions:
//! - **client** ([`encode_request`], [`pi_native_stream`]): the port's
//!   words → the canonical body; the canonical event stream → neutral
//!   events. Text and thinking stream from their deltas; a tool call is
//!   taken whole from its `toolcall_end` (the `toolCall` there is the
//!   parsed call; the deltas are the server's raw fragments), and a call
//!   that appears only in the terminal `done.message` is taken from there.
//! - **server** ([`decode_request`], [`PiEventEncoder`]): the canonical
//!   body → the port's words; neutral events → canonical event frames,
//!   each carrying the rolling `partial` message gjc's consumers read.
//!   The HTTP route that will use them (`POST /v1/pi/stream`) is the next
//!   stage's (W5); nothing here opens a socket.
//!
//! Recorded decisions (the TS leaves these open or does them differently):
//! - a terminal `error` event, with or without its `error` message (gjc's
//!   server sends `{"type":"error","reason":"error","errorMessage":…}`
//!   when its source throws, and gjc's client then resolves to
//!   `undefined`), is a typed upstream error here; its prose stays out;
//! - `[DONE]` or the end of the body without a `done`/`error` event is a
//!   protocol error (gjc: a 502 "closed without terminal event");
//! - a frame that is not a JSON object with a string `type` is a protocol
//!   error; an unknown `type` (`toolChoiceIncapability`, a future event)
//!   is skipped, as gjc's client passes it through without reading it;
//! - a call flagged `incompleteArguments`, or a `done` with reason
//!   `length`, pauses the message (the call never runs), as on the
//!   Ollama wire; a `done` whose message carries
//!   `errorKind: "provider_safety_stop"` lands in Maintenance. A wire
//!   value is never more than data: it can stop a run, never widen one;
//! - the server encoder ends a failed source with a full `error` event
//!   (an `error` message with `stopReason: "error"`), not gjc's bare
//!   envelope, so a gjc client resolves to a message;
//! - an image becomes a text marker on decode (the port's protocol has
//!   no image block; gjc's own non-vision path does the same); unsigned
//!   thinking is not replayed by the client encoder (the
//!   other encoders' law), signed thinking and redacted blocks are.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use crate::events::StopReason;
use crate::protocol::{ContentBlock, Message, Role, Usage};
use crate::stream::{AssistantMessageEvent, ByteSource, StreamError, StreamRequest, ToolSpec};

/// The wire's route under the server root.
pub const PI_NATIVE_PATH: &str = "/v1/pi/stream";

// ───────────────────────────── client: the stream ─────────────────────────

/// Translate a pi-native SSE byte stream into neutral events.
pub fn pi_native_stream(
    source: impl ByteSource,
) -> impl Iterator<Item = Result<AssistantMessageEvent, StreamError>> {
    PiStream {
        parser: super::SseParser::new(),
        source,
        pending_frames: std::collections::VecDeque::new(),
        pending_events: std::collections::VecDeque::new(),
        source_ended: false,
        done: false,
        calls_emitted: BTreeSet::new(),
        next_slot: 0,
        incomplete_call: false,
    }
}

struct PiStream<S: ByteSource> {
    parser: super::SseParser,
    source: S,
    pending_frames: std::collections::VecDeque<super::SseFrame>,
    pending_events: std::collections::VecDeque<AssistantMessageEvent>,
    source_ended: bool,
    /// A terminal event was translated, or the stream failed.
    done: bool,
    /// The ids of calls already emitted (a call's position may shift
    /// between its `toolcall_end` and the sanitized final message).
    calls_emitted: BTreeSet<String>,
    /// The next tool slot: calls get dense slots 0, 1, 2… in arrival order
    /// (the loop sizes its call list by slot, so a content index — which
    /// counts text and thinking blocks too — would leave empty calls).
    next_slot: u32,
    /// A call arrived flagged `incompleteArguments`.
    incomplete_call: bool,
}

impl<S: ByteSource> Iterator for PiStream<S> {
    type Item = Result<AssistantMessageEvent, StreamError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(event) = self.pending_events.pop_front() {
                return Some(Ok(event));
            }
            if self.done {
                return None;
            }
            let frame = loop {
                if let Some(frame) = self.pending_frames.pop_front() {
                    break frame;
                }
                if self.source_ended {
                    self.done = true;
                    return Some(Err(StreamError::Protocol(
                        "stream closed without a terminal event".into(),
                    )));
                }
                match self.source.next_chunk() {
                    Some(Ok(bytes)) => self.pending_frames.extend(self.parser.feed(&bytes)),
                    Some(Err(e)) => {
                        self.done = true;
                        return Some(Err(e));
                    }
                    None => {
                        self.source_ended = true;
                        // gjc's reader dispatches a pending event at EOF:
                        // close the last line and the last frame.
                        self.pending_frames.extend(self.parser.feed(b"\n\n"));
                    }
                }
            };
            if frame.data.is_empty() {
                continue;
            }
            if frame.data.trim() == "[DONE]" {
                self.done = true;
                return Some(Err(StreamError::Protocol(
                    "[DONE] arrived without a terminal event".into(),
                )));
            }
            if let Err(e) = self.translate(&frame.data) {
                self.done = true;
                self.pending_events.clear();
                return Some(Err(e));
            }
        }
    }
}

impl<S: ByteSource> PiStream<S> {
    fn translate(&mut self, data: &str) -> Result<(), StreamError> {
        let event: Value = serde_json::from_str(data)
            .map_err(|_| StreamError::Protocol("truncated or unparseable frame".into()))?;
        let Some(fields) = event.as_object() else {
            return Err(StreamError::Protocol(
                "an event is not a JSON object".into(),
            ));
        };
        let Some(kind) = fields.get("type").and_then(Value::as_str) else {
            return Err(StreamError::Protocol("an event names no type".into()));
        };
        match kind {
            "text_delta" => {
                let delta = delta_of(fields)?;
                if !delta.is_empty() {
                    self.pending_events
                        .push_back(AssistantMessageEvent::TextDelta { text: delta });
                }
            }
            "thinking_delta" | "reasoning_summary_delta" => {
                let delta = delta_of(fields)?;
                if !delta.is_empty() {
                    self.pending_events
                        .push_back(AssistantMessageEvent::ThinkingDelta { text: delta });
                }
            }
            "thinking_end" => {
                // The block's signature rides the partial message.
                // Only from a THINKING block there: a sanitized partial may
                // have shifted positions, and another block's field is no
                // signature of this one.
                let index = content_index(fields)?;
                let signature = fields
                    .get("partial")
                    .and_then(|p| p.get("content"))
                    .and_then(|c| c.get(index as usize))
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some("thinking"))
                    .and_then(|b| b.get("thinkingSignature"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                self.pending_events
                    .push_back(AssistantMessageEvent::ThinkingBlockEnd { signature });
            }
            "reasoning_summary_end" => {
                content_index(fields)?;
                self.pending_events
                    .push_back(AssistantMessageEvent::ThinkingBlockEnd { signature: None });
            }
            "toolcall_end" => {
                content_index(fields)?;
                let call = fields
                    .get("toolCall")
                    .ok_or_else(|| StreamError::Protocol("toolcall_end carries no call".into()))?;
                self.emit_call(call)?;
            }
            "done" => self.on_done(fields)?,
            "error" => {
                // A safety stop rides an error event on gjc's wire (its
                // client test 16): it stops the run (Maintenance), it is
                // not a failure to retry.
                if fields
                    .get("error")
                    .and_then(|e| e.get("errorKind"))
                    .and_then(Value::as_str)
                    == Some("provider_safety_stop")
                {
                    self.pending_events.push_back(AssistantMessageEvent::Done {
                        stop_reason: StopReason::Maintenance,
                    });
                    self.done = true;
                    return Ok(());
                }
                // A label only: the reason, never the message's prose.
                let label = match fields.get("reason").and_then(Value::as_str) {
                    Some("aborted") => "pi_native_aborted",
                    _ => "pi_native_error",
                };
                return Err(StreamError::Upstream(label.into()));
            }
            // Read for their shape only: the deltas' text arrives in the
            // `*_delta` events and a call arrives whole at its end.
            "start" => {}
            "text_start"
            | "text_end"
            | "thinking_start"
            | "reasoning_summary_start"
            | "toolcall_start"
            | "toolcall_delta" => {
                content_index(fields)?;
            }
            // gjc's client passes any other type through unread.
            _ => {}
        }
        Ok(())
    }

    /// One whole call (a canonical `toolCall` block), on the next slot.
    fn emit_call(&mut self, call: &Value) -> Result<(), StreamError> {
        let id = call
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| StreamError::Protocol("a tool call names no id".into()))?;
        if !self.calls_emitted.insert(id.to_string()) {
            return Err(StreamError::Protocol("a tool call ended twice".into()));
        }
        let index = self.next_slot;
        self.next_slot = self
            .next_slot
            .checked_add(1)
            .ok_or_else(|| StreamError::Protocol("too many tool calls".into()))?;
        let name = call
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| StreamError::Protocol("a tool call names no function".into()))?;
        let arguments = match call.get("arguments") {
            None | Some(Value::Null) => String::new(),
            Some(args @ Value::Object(_)) => serde_json::to_string(args).map_err(|_| {
                StreamError::Protocol("tool call arguments did not serialize".into())
            })?,
            Some(_) => {
                return Err(StreamError::Protocol(
                    "tool call arguments are not a JSON object".into(),
                ));
            }
        };
        if call.get("incompleteArguments").and_then(Value::as_bool) == Some(true) {
            self.incomplete_call = true;
        }
        self.pending_events
            .push_back(AssistantMessageEvent::ToolCallStart {
                index,
                id: id.to_string(),
                name: name.to_string(),
            });
        if !arguments.is_empty() {
            self.pending_events
                .push_back(AssistantMessageEvent::ToolCallArgsDelta {
                    index,
                    args_fragment: arguments,
                });
        }
        self.pending_events
            .push_back(AssistantMessageEvent::ToolCallEnd { index });
        Ok(())
    }

    fn on_done(&mut self, fields: &Map<String, Value>) -> Result<(), StreamError> {
        let message = fields
            .get("message")
            .filter(|m| m.is_object())
            .ok_or_else(|| StreamError::Protocol("done carries no message".into()))?;
        let content = match message.get("content") {
            Some(Value::Array(blocks)) => blocks.as_slice(),
            None | Some(Value::Null) => &[],
            Some(_) => {
                return Err(StreamError::Protocol(
                    "the final message's content is not an array".into(),
                ));
            }
        };
        // A call the stream never ended is taken from the final message
        // (matched by id: positions shift when gjc's server sanitizes
        // thinking out of it). Redacted reasoning has no stream event on
        // this wire, so it is read from here too, for replay.
        for block in content {
            match block.get("type").and_then(Value::as_str) {
                Some("toolCall") => {
                    if block.get("incompleteArguments").and_then(Value::as_bool) == Some(true) {
                        self.incomplete_call = true;
                    }
                    let seen = block
                        .get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| self.calls_emitted.contains(id));
                    if !seen {
                        self.emit_call(block)?;
                    }
                }
                Some("redactedThinking") => {
                    let data = block
                        .get("data")
                        .and_then(Value::as_str)
                        .filter(|d| !d.is_empty())
                        .ok_or_else(|| {
                            StreamError::Protocol("redacted thinking carries no data".into())
                        })?;
                    self.pending_events
                        .push_back(AssistantMessageEvent::RedactedThinking {
                            data: data.to_string(),
                        });
                }
                _ => {}
            }
        }
        let usage = match message.get("usage") {
            None | Some(Value::Null) => Usage::default(),
            Some(u) if u.is_object() => {
                let count = |key: &str| -> Result<u64, StreamError> {
                    match u.get(key) {
                        None | Some(Value::Null) => Ok(0),
                        Some(v) => v.as_u64().ok_or_else(|| {
                            StreamError::Protocol("a usage count is not a count".into())
                        }),
                    }
                };
                Usage {
                    input: count("input")?,
                    output: count("output")?,
                    cache_read: count("cacheRead")?,
                    cache_write: count("cacheWrite")?,
                    reasoning_output: count("reasoningTokens")?,
                }
            }
            Some(_) => return Err(StreamError::Protocol("usage is not an object".into())),
        };
        let mut stop_reason = match fields.get("reason").and_then(Value::as_str) {
            Some("stop") | Some("toolUse") => StopReason::Completed,
            Some("length") => StopReason::Paused,
            _ => {
                return Err(StreamError::Protocol(
                    "done carries no known stop reason".into(),
                ));
            }
        };
        if message.get("errorKind").and_then(Value::as_str) == Some("provider_safety_stop") {
            stop_reason = StopReason::Maintenance;
        } else if self.incomplete_call {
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

fn delta_of(fields: &Map<String, Value>) -> Result<String, StreamError> {
    content_index(fields)?;
    match fields.get("delta") {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(StreamError::Protocol("a delta is not a string".into())),
    }
}

fn content_index(fields: &Map<String, Value>) -> Result<u32, StreamError> {
    fields
        .get("contentIndex")
        .and_then(Value::as_u64)
        .and_then(|i| u32::try_from(i).ok())
        .ok_or_else(|| StreamError::Protocol("an event names no content index".into()))
}

// ───────────────────────────── client: the request ────────────────────────

/// Encode the request body for `POST {base}/v1/pi/stream`: the canonical
/// `Context` and the options the port can state. Pure and total: a shape
/// this encoder cannot serialize is a typed refusal.
///
/// Canonical messages carry fields the port does not hold; they are filled
/// with fixed values so a seed run repeats byte for byte: every
/// `timestamp` is 0, and an assistant message names `api: "pi-native"`,
/// `provider: "brain-server"`, the request's model, zero usage, and
/// `stopReason` `toolUse` when it calls a tool, else `stop`. A call with
/// no result is answered by an error `toolResult` note and a result whose
/// call is gone becomes user text (the other encoders' repair).
pub fn encode_request(request: &StreamRequest<'_>) -> Result<Value, StreamError> {
    let mut system_prompt: Vec<Value> = Vec::new();
    let mut messages: Vec<Value> = Vec::new();
    // Each call's name, from the assistant message right before.
    let mut open_calls: Vec<(String, String)> = Vec::new();
    for message in request.messages {
        match message.role {
            Role::System => {
                for block in &message.content {
                    if let ContentBlock::Text { text } = block
                        && !text.trim().is_empty()
                    {
                        system_prompt.push(json!(text));
                    }
                }
            }
            Role::User => {
                let mut answered: Vec<String> = Vec::new();
                // Results whose call is gone become user text AFTER the
                // paired results and their notes: nothing may come between
                // a call and its result.
                let mut demoted: Vec<Value> = Vec::new();
                for block in &message.content {
                    if let ContentBlock::ToolResult {
                        call_id,
                        ok,
                        preview,
                        ..
                    } = block
                    {
                        if call_id.trim().is_empty() {
                            return Err(StreamError::Protocol(
                                "a tool result names no call id".into(),
                            ));
                        }
                        match open_calls.iter().find(|(id, _)| id == call_id) {
                            Some((_, name)) if !answered.contains(call_id) => {
                                answered.push(call_id.clone());
                                messages.push(tool_result(call_id, name, preview, !ok));
                            }
                            _ => demoted.push(user_text(&format!(
                                "(the result of an earlier tool call whose request is no longer in context)\n{preview}"
                            ))),
                        }
                    }
                }
                answer_missing(&open_calls, &answered, &mut messages);
                open_calls.clear();
                messages.extend(demoted);
                let text: Vec<Value> = message
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text } if !text.trim().is_empty() => {
                            Some(json!({ "type": "text", "text": text }))
                        }
                        _ => None,
                    })
                    .collect();
                if !text.is_empty() {
                    messages.push(json!({ "role": "user", "content": text, "timestamp": 0 }));
                }
            }
            Role::Assistant => {
                answer_missing(&open_calls, &[], &mut messages);
                open_calls.clear();
                let mut content: Vec<Value> = Vec::new();
                for block in &message.content {
                    match block {
                        ContentBlock::Text { text } if !text.trim().is_empty() => {
                            content.push(json!({ "type": "text", "text": text }));
                        }
                        ContentBlock::Thinking {
                            text,
                            signature: Some(signature),
                        } if !signature.trim().is_empty() => {
                            content.push(json!({
                                "type": "thinking",
                                "thinking": text,
                                "thinkingSignature": signature,
                            }));
                        }
                        ContentBlock::RedactedThinking { data } if !data.trim().is_empty() => {
                            content.push(json!({ "type": "redactedThinking", "data": data }));
                        }
                        ContentBlock::Text { .. }
                        | ContentBlock::Thinking { .. }
                        | ContentBlock::RedactedThinking { .. } => {}
                        ContentBlock::ToolUse {
                            id,
                            name,
                            arguments_json,
                        } => {
                            if id.trim().is_empty() {
                                return Err(StreamError::Protocol(
                                    "a tool call names no id".into(),
                                ));
                            }
                            let arguments = arguments_object(arguments_json)?;
                            open_calls.push((id.clone(), name.clone()));
                            content.push(json!({
                                "type": "toolCall",
                                "id": id,
                                "name": name,
                                "arguments": arguments,
                            }));
                        }
                        ContentBlock::ToolResult { .. } => {
                            return Err(StreamError::Protocol(
                                "a tool result cannot ride an assistant message".into(),
                            ));
                        }
                    }
                }
                if content.is_empty() {
                    continue;
                }
                let stop = if open_calls.is_empty() {
                    "stop"
                } else {
                    "toolUse"
                };
                messages.push(json!({
                    "role": "assistant",
                    "content": content,
                    "api": "pi-native",
                    "provider": "brain-server",
                    "model": request.model,
                    "usage": usage_json(&Usage::default()),
                    "stopReason": stop,
                    "timestamp": 0,
                }));
            }
        }
    }
    answer_missing(&open_calls, &[], &mut messages);

    let tools: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            let parameters: Value = serde_json::from_str(&tool.parameters_json)
                .map_err(|_| StreamError::Protocol("tool parameters schema is not JSON".into()))?;
            if !parameters.is_object() {
                return Err(StreamError::Protocol(
                    "tool parameters schema is not a JSON object".into(),
                ));
            }
            Ok(json!({
                "name": tool.name,
                "description": tool.description,
                "parameters": parameters,
            }))
        })
        .collect::<Result<Vec<Value>, StreamError>>()?;

    let mut context = json!({ "messages": messages });
    if !system_prompt.is_empty() {
        context["systemPrompt"] = Value::Array(system_prompt);
    }
    if !tools.is_empty() {
        context["tools"] = Value::Array(tools);
    }
    Ok(json!({
        "modelId": request.model,
        "context": context,
        "options": { "maxTokens": request.max_output_tokens },
        "stream": true,
    }))
}

fn arguments_object(arguments_json: &str) -> Result<Value, StreamError> {
    let arguments: Value = if arguments_json.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(arguments_json)
            .map_err(|_| StreamError::Protocol("tool call arguments are not JSON".into()))?
    };
    if !arguments.is_object() {
        return Err(StreamError::Protocol(
            "tool call arguments are not a JSON object".into(),
        ));
    }
    Ok(arguments)
}

fn tool_result(call_id: &str, name: &str, text: &str, is_error: bool) -> Value {
    json!({
        "role": "toolResult",
        "toolCallId": call_id,
        "toolName": name,
        "content": [{ "type": "text", "text": text }],
        "isError": is_error,
        "timestamp": 0,
    })
}

fn user_text(text: &str) -> Value {
    json!({ "role": "user", "content": [{ "type": "text", "text": text }], "timestamp": 0 })
}

/// Every call of the last assistant message not answered gets a note.
fn answer_missing(open: &[(String, String)], answered: &[String], out: &mut Vec<Value>) {
    for (id, name) in open {
        if !answered.contains(id) {
            out.push(tool_result(
                id,
                name,
                "(no tool result was recorded for this call)",
                true,
            ));
        }
    }
}

fn usage_json(usage: &Usage) -> Value {
    let mut out = json!({
        "input": usage.input,
        "output": usage.output,
        "cacheRead": usage.cache_read,
        "cacheWrite": usage.cache_write,
        "totalTokens": usage
            .input
            .saturating_add(usage.output)
            .saturating_add(usage.cache_read)
            .saturating_add(usage.cache_write),
        "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 },
    });
    if usage.reasoning_output > 0 {
        out["reasoningTokens"] = json!(usage.reasoning_output);
    }
    out
}

// ───────────────────────────── server: the request ────────────────────────

/// One decoded pi-native request, in the port's own words (owned, so the
/// route can build a [`StreamRequest`] over it with [`Self::as_request`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiNativeRequest {
    pub model_id: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    /// `options.maxTokens`, when the client stated one.
    pub max_output_tokens: Option<u32>,
    /// `stream` (gjc's server: the boolean when boolean, else true).
    pub stream: bool,
}

impl PiNativeRequest {
    /// The port's request over this decode, with the caller's cap when the
    /// client stated none.
    pub fn as_request(&self, default_max_output_tokens: u32) -> StreamRequest<'_> {
        StreamRequest {
            model: &self.model_id,
            messages: &self.messages,
            max_output_tokens: self.max_output_tokens.unwrap_or(default_max_output_tokens),
            tools: &self.tools,
        }
    }
}

/// Decode a pi-native request body (gjc `parseRequest`), the server half's
/// first step. Every option but `maxTokens` is dropped (gjc's allow-list
/// drops unknown keys silently; the kernel owns sampling, so a client's
/// `temperature` is not honoured either). Stricter than gjc, which checks
/// only the top-level shapes: every message and block is decoded here,
/// and a shape the port cannot hold (an unknown role or block)
/// is a typed refusal, never a silent drop.
pub fn decode_request(body: &Value) -> Result<PiNativeRequest, StreamError> {
    let refuse = |why: &str| StreamError::Protocol(why.to_string());
    let Some(fields) = body.as_object() else {
        return Err(refuse("the request body is not a JSON object"));
    };
    let model_id = [
        fields.get("modelId").and_then(Value::as_str),
        fields.get("model").and_then(Value::as_str),
        fields
            .get("model")
            .and_then(|m| m.get("id"))
            .and_then(Value::as_str),
    ]
    .into_iter()
    .flatten()
    .find(|id| !id.trim().is_empty())
    .ok_or_else(|| refuse("the request names no model"))?
    .to_string();
    let context = fields
        .get("context")
        .and_then(Value::as_object)
        .ok_or_else(|| refuse("the request carries no context object"))?;
    let raw_messages = context
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| refuse("context.messages is not an array"))?;

    let mut messages: Vec<Message> = Vec::new();
    match context.get("systemPrompt") {
        None | Some(Value::Null) => {}
        Some(Value::Array(prompts)) => {
            let mut content = Vec::new();
            for prompt in prompts {
                let text = prompt
                    .as_str()
                    .ok_or_else(|| refuse("context.systemPrompt holds a non-string"))?;
                content.push(ContentBlock::Text {
                    text: text.to_string(),
                });
            }
            if !content.is_empty() {
                messages.push(Message {
                    role: Role::System,
                    content,
                });
            }
        }
        Some(_) => return Err(refuse("context.systemPrompt is not an array")),
    }
    for raw in raw_messages {
        decode_message(raw, &mut messages)?;
    }

    let tools = match context.get("tools") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(tools)) => tools
            .iter()
            .map(|tool| {
                let name = tool
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|n| !n.trim().is_empty())
                    .ok_or_else(|| refuse("a tool names no function"))?;
                let description = match tool.get("description") {
                    None | Some(Value::Null) => "",
                    Some(Value::String(d)) => d.as_str(),
                    Some(_) => return Err(refuse("a tool description is not a string")),
                };
                let parameters = tool
                    .get("parameters")
                    .filter(|p| p.is_object())
                    .ok_or_else(|| refuse("a tool's parameters are not a JSON object"))?;
                Ok(ToolSpec {
                    name: name.to_string(),
                    description: description.to_string(),
                    parameters_json: serde_json::to_string(parameters)
                        .map_err(|_| refuse("a tool's parameters did not serialize"))?,
                })
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err(refuse("context.tools is not an array")),
    };

    let max_output_tokens = match fields.get("options").and_then(|o| o.get("maxTokens")) {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n > 0)
                .ok_or_else(|| refuse("options.maxTokens is not a positive count"))?,
        ),
    };
    let stream = fields
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    Ok(PiNativeRequest {
        model_id,
        messages,
        tools,
        max_output_tokens,
        stream,
    })
}

/// One canonical message → the port's. Consecutive tool results join one
/// user message (the Messages wire pairs results with the assistant
/// message right before them).
fn decode_message(raw: &Value, out: &mut Vec<Message>) -> Result<(), StreamError> {
    let refuse = |why: &str| StreamError::Protocol(why.to_string());
    let role = raw
        .get("role")
        .and_then(Value::as_str)
        .ok_or_else(|| refuse("a message names no role"))?;
    match role {
        "user" | "developer" => {
            let content = decode_user_content(raw.get("content"))?;
            if !content.is_empty() {
                out.push(Message {
                    role: if role == "user" {
                        Role::User
                    } else {
                        Role::System
                    },
                    content,
                });
            }
        }
        "toolResult" => {
            let call_id = raw
                .get("toolCallId")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| refuse("a tool result names no call id"))?;
            let text: Vec<ContentBlock> = decode_user_content(raw.get("content"))?;
            let preview: Vec<&str> = text
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            let is_error = match raw.get("isError") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err(refuse("isError is not a boolean")),
            };
            let block = ContentBlock::ToolResult {
                call_id: call_id.to_string(),
                ok: !is_error,
                preview: preview.join("\n"),
                truncated: false,
            };
            match out.last_mut() {
                Some(last)
                    if last.role == Role::User
                        && last
                            .content
                            .iter()
                            .all(|b| matches!(b, ContentBlock::ToolResult { .. })) =>
                {
                    last.content.push(block);
                }
                _ => out.push(Message {
                    role: Role::User,
                    content: vec![block],
                }),
            }
        }
        "assistant" => {
            let blocks = raw
                .get("content")
                .and_then(Value::as_array)
                .ok_or_else(|| refuse("an assistant message's content is not an array"))?;
            let mut content = Vec::new();
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => content.push(ContentBlock::Text {
                        text: str_field(block, "text")?,
                    }),
                    Some("thinking") => content.push(ContentBlock::Thinking {
                        text: str_field(block, "thinking")?,
                        signature: block
                            .get("thinkingSignature")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string),
                    }),
                    Some("redactedThinking") => content.push(ContentBlock::RedactedThinking {
                        data: str_field(block, "data")?,
                    }),
                    Some("toolCall") => {
                        let arguments = match block.get("arguments") {
                            None | Some(Value::Null) => "{}".to_string(),
                            Some(a @ Value::Object(_)) => serde_json::to_string(a)
                                .map_err(|_| refuse("tool call arguments did not serialize"))?,
                            Some(_) => return Err(refuse("tool call arguments are not an object")),
                        };
                        content.push(ContentBlock::ToolUse {
                            id: str_field(block, "id")?,
                            name: str_field(block, "name")?,
                            arguments_json: arguments,
                        });
                    }
                    _ => return Err(refuse("an assistant block of an unknown type")),
                }
            }
            if !content.is_empty() {
                out.push(Message {
                    role: Role::Assistant,
                    content,
                });
            }
        }
        _ => return Err(refuse("a message of an unknown role")),
    }
    Ok(())
}

/// A user/developer/toolResult `content`: a string, or text blocks. An
/// image becomes a text marker (the port has no image block).
fn decode_user_content(content: Option<&Value>) -> Result<Vec<ContentBlock>, StreamError> {
    match content {
        Some(Value::String(text)) => Ok(if text.is_empty() {
            Vec::new()
        } else {
            vec![ContentBlock::Text { text: text.clone() }]
        }),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .map(|block| match block.get("type").and_then(Value::as_str) {
                Some("text") => Ok(ContentBlock::Text {
                    text: str_field(block, "text")?,
                }),
                // gjc's own non-vision path: the image becomes a marker,
                // so a history holding one (a `read` of a picture) still
                // encodes.
                Some("image") => Ok(ContentBlock::Text {
                    text: "[image omitted: this wire carries no images]".into(),
                }),
                _ => Err(StreamError::Protocol(
                    "a content block of an unknown type".into(),
                )),
            })
            .collect(),
        _ => Err(StreamError::Protocol(
            "a message's content is neither text nor blocks".into(),
        )),
    }
}

fn str_field(v: &Value, key: &str) -> Result<String, StreamError> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| StreamError::Protocol(format!("{key} is not a string")))
}

// ───────────────────────────── server: the events ─────────────────────────

/// The server half's event encoder (gjc `encodeStream`, over the port's
/// neutral events instead of a provider's canonical ones): each neutral
/// event becomes zero or more `data: {event}\n\n` frames; the terminal
/// event is followed by `data: [DONE]\n\n` and the encoder then emits
/// nothing more.
///
/// The rolling `partial` message rides `start`, every `*_start`, every
/// `*_end` and `toolcall_end`. gjc's server also puts it on every DELTA,
/// which makes a reply's bytes grow with the square of its length (a 6 KB
/// answer in 4-byte deltas is about 5 MB, past the kernel's 4 MiB response
/// cap). That is opt-in here ([`Self::with_partial_on_deltas`]) for a
/// consumer that reads `partial` from deltas; the default stays linear in
/// the number of blocks.
///
/// The partial message names the `api`, `provider` and `model` the caller
/// gives and a fixed `timestamp` (the caller's; 0 for a seed run). Usage
/// events ADD, as the loop adds them. Pure: the route (W5) writes the
/// frames and owns `sanitize_read` on the emitted text.
#[derive(Debug, Clone)]
pub struct PiEventEncoder {
    message: Value,
    /// The content index of the open text or thinking block.
    open_block: Option<usize>,
    /// Wire tool slot → (content index, raw argument bytes so far).
    tool_slots: BTreeMap<u32, (usize, String)>,
    usage: Usage,
    started: bool,
    finished: bool,
    partial_on_deltas: bool,
}

impl PiEventEncoder {
    /// gjc's own framing: `partial` on every delta too (quadratic bytes).
    pub fn with_partial_on_deltas(mut self, on: bool) -> Self {
        self.partial_on_deltas = on;
        self
    }

    pub fn new(api: &str, provider: &str, model: &str, timestamp: u64) -> Self {
        Self {
            message: json!({
                "role": "assistant",
                "content": [],
                "api": api,
                "provider": provider,
                "model": model,
                "usage": usage_json(&Usage::default()),
                "stopReason": "stop",
                "timestamp": timestamp,
            }),
            open_block: None,
            tool_slots: BTreeMap::new(),
            usage: Usage::default(),
            started: false,
            finished: false,
            partial_on_deltas: false,
        }
    }

    /// Whether the terminal frames were emitted.
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// The frames one neutral event becomes (the `start` frame leads the
    /// first call's).
    pub fn encode(&mut self, event: &AssistantMessageEvent) -> Vec<String> {
        let mut frames = Vec::new();
        if self.finished {
            return frames;
        }
        self.lead(&mut frames);
        match event {
            AssistantMessageEvent::TextDelta { text } => {
                let index = self.open(&mut frames, "text");
                self.append(index, "text", text);
                self.frame(
                    &mut frames,
                    json!({ "type": "text_delta", "contentIndex": index, "delta": text }),
                    self.partial_on_deltas,
                );
            }
            AssistantMessageEvent::ThinkingDelta { text } => {
                let index = self.open(&mut frames, "thinking");
                self.append(index, "thinking", text);
                self.frame(
                    &mut frames,
                    json!({ "type": "thinking_delta", "contentIndex": index, "delta": text }),
                    self.partial_on_deltas,
                );
            }
            AssistantMessageEvent::ThinkingBlockEnd { signature } => {
                if self.open_kind() != Some("thinking") {
                    // A signed block with no text still opens one.
                    if signature.is_none() {
                        return frames;
                    }
                    self.open(&mut frames, "thinking");
                }
                if let (Some(index), Some(signature)) = (self.open_block, signature) {
                    self.message["content"][index]["thinkingSignature"] = json!(signature);
                }
                self.close(&mut frames);
            }
            AssistantMessageEvent::RedactedThinking { data } => {
                self.close(&mut frames);
                self.push_block(json!({ "type": "redactedThinking", "data": data }));
            }
            AssistantMessageEvent::ToolCallStart { index, id, name } => {
                self.close(&mut frames);
                let content_index = self.push_block(json!({
                    "type": "toolCall", "id": id, "name": name, "arguments": {},
                }));
                self.tool_slots
                    .insert(*index, (content_index, String::new()));
                self.frame(
                    &mut frames,
                    json!({ "type": "toolcall_start", "contentIndex": content_index }),
                    true,
                );
            }
            AssistantMessageEvent::ToolCallArgsDelta {
                index,
                args_fragment,
            } => {
                if let Some((content_index, raw)) = self.tool_slots.get_mut(index) {
                    raw.push_str(args_fragment);
                    let content_index = *content_index;
                    self.frame(
                        &mut frames,
                        json!({
                            "type": "toolcall_delta",
                            "contentIndex": content_index,
                            "delta": args_fragment,
                        }),
                        self.partial_on_deltas,
                    );
                }
            }
            AssistantMessageEvent::ToolCallEnd { index } => self.end_call(&mut frames, *index),
            AssistantMessageEvent::Usage { usage } => {
                // Saturating: a hostile count cannot overflow the sum.
                self.usage = Usage {
                    input: self.usage.input.saturating_add(usage.input),
                    output: self.usage.output.saturating_add(usage.output),
                    cache_read: self.usage.cache_read.saturating_add(usage.cache_read),
                    cache_write: self.usage.cache_write.saturating_add(usage.cache_write),
                    reasoning_output: self
                        .usage
                        .reasoning_output
                        .saturating_add(usage.reasoning_output),
                };
                self.message["usage"] = usage_json(&self.usage);
            }
            AssistantMessageEvent::Done { stop_reason } => {
                self.close(&mut frames);
                let open: Vec<u32> = self.tool_slots.keys().copied().collect();
                for slot in open {
                    self.end_call(&mut frames, slot);
                }
                let has_calls = self.message["content"]
                    .as_array()
                    .is_some_and(|c| c.iter().any(|b| b["type"] == "toolCall"));
                match stop_reason {
                    StopReason::Completed | StopReason::Paused => {
                        let reason = match (stop_reason, has_calls) {
                            (StopReason::Paused, _) => "length",
                            (_, true) => "toolUse",
                            _ => "stop",
                        };
                        self.message["stopReason"] = json!(reason);
                        let done =
                            json!({ "type": "done", "reason": reason, "message": self.message });
                        self.terminal(&mut frames, done);
                    }
                    StopReason::Maintenance => {
                        self.message["errorKind"] = json!("provider_safety_stop");
                        self.error_terminal(
                            &mut frames,
                            "error",
                            "the provider stopped the message (a refusal or a content filter)",
                        );
                    }
                    _ => self.error_terminal(&mut frames, "aborted", "the turn was cancelled"),
                }
            }
            // A neutral event this encoder does not know rides nowhere.
            #[allow(unreachable_patterns)]
            _ => {}
        }
        frames
    }

    /// The source failed: the error terminal (labels only, never the
    /// provider's prose), then `[DONE]`.
    pub fn fail(&mut self, error: &StreamError) -> Vec<String> {
        let mut frames = Vec::new();
        if self.finished {
            return frames;
        }
        self.lead(&mut frames);
        self.close(&mut frames);
        let reason = match error {
            StreamError::Transport(_) => "the provider transport failed",
            StreamError::Upstream(_) => "the provider reported an error",
            _ => "the provider stream broke the wire protocol",
        };
        self.error_terminal(&mut frames, "error", reason);
        frames
    }

    /// The source ended without a terminal event: `[DONE]` only (gjc's
    /// encoder; the client then reports the missing terminal itself).
    pub fn end_without_terminal(&mut self) -> Vec<String> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        vec!["data: [DONE]\n\n".to_string()]
    }

    fn lead(&mut self, frames: &mut Vec<String>) {
        if !self.started {
            self.started = true;
            self.frame(frames, json!({ "type": "start" }), true);
        }
    }

    fn open_kind(&self) -> Option<&str> {
        self.open_block
            .and_then(|i| self.message["content"][i]["type"].as_str())
    }

    /// The open block of `kind`, opening it (and closing another) first.
    fn open(&mut self, frames: &mut Vec<String>, kind: &str) -> usize {
        if let Some(index) = self.open_block
            && self.open_kind() == Some(kind)
        {
            return index;
        }
        self.close(frames);
        let index = self.push_block(if kind == "text" {
            json!({ "type": "text", "text": "" })
        } else {
            json!({ "type": "thinking", "thinking": "" })
        });
        self.open_block = Some(index);
        self.frame(
            frames,
            json!({ "type": format!("{kind}_start"), "contentIndex": index }),
            true,
        );
        index
    }

    fn append(&mut self, index: usize, field: &str, text: &str) {
        let current = self.message["content"][index][field]
            .as_str()
            .unwrap_or_default()
            .to_string();
        self.message["content"][index][field] = json!(current + text);
    }

    /// Close the open text or thinking block with its `*_end` frame.
    fn close(&mut self, frames: &mut Vec<String>) {
        let Some(index) = self.open_block.take() else {
            return;
        };
        let block = &self.message["content"][index];
        let (kind, field) = if block["type"] == "text" {
            ("text_end", "text")
        } else {
            ("thinking_end", "thinking")
        };
        let content = block[field].clone();
        self.frame(
            frames,
            json!({ "type": kind, "contentIndex": index, "content": content }),
            true,
        );
    }

    fn push_block(&mut self, block: Value) -> usize {
        match self.message["content"].as_array_mut() {
            Some(content) => {
                content.push(block);
                content.len() - 1
            }
            None => 0,
        }
    }

    fn end_call(&mut self, frames: &mut Vec<String>, slot: u32) {
        let Some((index, raw)) = self.tool_slots.remove(&slot) else {
            return;
        };
        let parsed = if raw.trim().is_empty() {
            Some(json!({}))
        } else {
            serde_json::from_str::<Value>(&raw)
                .ok()
                .filter(Value::is_object)
        };
        let block = &mut self.message["content"][index];
        match parsed {
            Some(arguments) => block["arguments"] = arguments,
            None => {
                block["incompleteArguments"] = json!(true);
                block["incompleteArgumentsReason"] = json!("malformed");
            }
        }
        let call = block.clone();
        self.frame(
            frames,
            json!({ "type": "toolcall_end", "contentIndex": index, "toolCall": call }),
            true,
        );
    }

    fn error_terminal(&mut self, frames: &mut Vec<String>, reason: &str, message: &str) {
        self.message["stopReason"] = json!(reason);
        self.message["errorMessage"] = json!(message);
        let error = json!({ "type": "error", "reason": reason, "error": self.message });
        self.terminal(frames, error);
    }

    fn terminal(&mut self, frames: &mut Vec<String>, event: Value) {
        self.frame(frames, event, false);
        frames.push("data: [DONE]\n\n".to_string());
        self.finished = true;
    }

    /// One frame; `with_partial` adds the rolling message as `partial`.
    fn frame(&self, frames: &mut Vec<String>, mut event: Value, with_partial: bool) {
        if with_partial {
            event["partial"] = self.message.clone();
        }
        frames.push(format!("data: {event}\n\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::ToolArgsAssembler;

    struct Bytes(std::vec::IntoIter<Result<Vec<u8>, StreamError>>);
    impl ByteSource for Bytes {
        fn next_chunk(&mut self) -> Option<Result<Vec<u8>, StreamError>> {
            self.0.next()
        }
    }
    fn events(bytes: &[u8]) -> Vec<Result<AssistantMessageEvent, StreamError>> {
        pi_native_stream(Bytes(vec![Ok(bytes.to_vec())].into_iter())).collect()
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
                include_bytes!("../../tests/fixtures/pi-native/plain_text_with_usage.sse")
            }
            "signed_thinking_tool_call" => {
                include_bytes!("../../tests/fixtures/pi-native/signed_thinking_tool_call.sse")
            }
            "truncated_tool_call" => {
                include_bytes!("../../tests/fixtures/pi-native/truncated_tool_call.sse")
            }
            "error_event" => include_bytes!("../../tests/fixtures/pi-native/error_event.sse"),
            "error_envelope" => {
                include_bytes!("../../tests/fixtures/pi-native/error_envelope.sse")
            }
            "no_terminal" => include_bytes!("../../tests/fixtures/pi-native/no_terminal.sse"),
            _ => b"",
        }
    }

    /// gjc's client test 10, as neutral events: start is read for shape,
    /// the text delta streams, the done message's usage maps, one Done.
    #[test]
    fn pinned_plain_stream_maps_exactly() {
        let ev = ok(events(fixture("plain_text_with_usage")));
        assert_eq!(
            ev,
            vec![
                AssistantMessageEvent::TextDelta { text: "hi".into() },
                AssistantMessageEvent::TextDelta {
                    text: " there".into()
                },
                AssistantMessageEvent::Usage {
                    usage: Usage {
                        input: 4,
                        output: 2,
                        cache_read: 1,
                        cache_write: 0,
                        reasoning_output: 0,
                    }
                },
                AssistantMessageEvent::Done {
                    stop_reason: StopReason::Completed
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

    /// Signed thinking closes with its signature from the partial; the
    /// tool call arrives whole at `toolcall_end` (its deltas are not
    /// re-read); a call only in the final message is taken from there;
    /// calls take dense slots whatever their content index.
    #[test]
    fn pinned_signed_thinking_and_whole_tool_calls() {
        let ev = ok(events(fixture("signed_thinking_tool_call")));
        let thinking: String = ev
            .iter()
            .filter_map(|e| match e {
                AssistantMessageEvent::ThinkingDelta { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(thinking, "Need the file.");
        assert!(ev.contains(&AssistantMessageEvent::ThinkingBlockEnd {
            signature: Some("sig-abc".into())
        }));
        let (calls, assembler) = assemble(&ev);
        assert_eq!(
            calls,
            vec![
                (0, "toolu_1".to_string(), "read".to_string()),
                (1, "toolu_2".to_string(), "list".to_string())
            ],
            "dense slots in arrival order, never content indexes"
        );
        assert_eq!(assembler.finish(0).expect("valid"), r#"{"path":"a.rs"}"#);
        assert_eq!(assembler.finish(1).expect("valid"), "{}");
        assert_eq!(
            ev.last(),
            Some(&AssistantMessageEvent::Done {
                stop_reason: StopReason::Completed
            })
        );
    }

    /// A call flagged `incompleteArguments` pauses the message, and is
    /// still emitted (flagged, not dropped).
    #[test]
    fn pinned_truncated_call_pauses() {
        let ev = ok(events(fixture("truncated_tool_call")));
        assert_eq!(assemble(&ev).0.len(), 1);
        assert_eq!(
            ev.last(),
            Some(&AssistantMessageEvent::Done {
                stop_reason: StopReason::Paused
            })
        );
    }

    /// Refusals: an error event (with or without its message) is upstream,
    /// labels only; a body without a terminal event, `[DONE]` alone, and
    /// malformed frames are protocol errors; nothing follows an error.
    #[test]
    fn pinned_stream_refusals_are_typed() {
        for (name, label) in [
            ("error_event", "pi_native_error"),
            ("error_envelope", "pi_native_error"),
        ] {
            let ev = events(fixture(name));
            match ev.last() {
                Some(Err(StreamError::Upstream(l))) => assert_eq!(l, label),
                other => panic!("{name}: an upstream error, got {other:?}"),
            }
            assert!(
                ev.iter()
                    .any(|e| matches!(e, Ok(AssistantMessageEvent::TextDelta { .. }))),
                "{name}: text before the error still streams"
            );
        }
        let ev = events(b"data: {\"type\":\"error\",\"reason\":\"aborted\"}\n\n");
        assert!(
            matches!(ev.last(), Some(Err(StreamError::Upstream(l))) if l == "pi_native_aborted")
        );
        let ev = events(fixture("no_terminal"));
        assert!(matches!(ev.last(), Some(Err(StreamError::Protocol(_)))));
        for bad in [
            &b"data: [DONE]\n\n"[..],
            b"data: 42\n\n",
            b"data: {\"delta\":\"x\"}\n\n",
            b"data: {\"type\":\"text_delta\",\"delta\":\"x\"}\n\n",
            b"data: {\"type\":\"text_delta\",\"contentIndex\":0,\"delta\":7}\n\n",
            b"data: {\"type\":\"toolcall_end\",\"contentIndex\":0}\n\n",
            b"data: {\"type\":\"toolcall_end\",\"contentIndex\":0,\"toolCall\":{\"id\":\"a\",\"name\":\"r\",\"arguments\":\"{}\"}}\n\n",
            b"data: {\"type\":\"done\",\"reason\":\"stop\"}\n\n",
            b"data: {\"type\":\"done\",\"reason\":\"maybe\",\"message\":{\"content\":[]}}\n\n",
            b"data: {\"type\":\"done\",\"reason\":\"stop\",\"message\":{\"content\":[],\"usage\":{\"input\":-1}}}\n\n",
            b"data: {\"type\":\"text_del",
            b"",
        ] {
            let ev = events(bad);
            assert!(
                matches!(ev.last(), Some(Err(StreamError::Protocol(_)))),
                "{:?} → {ev:?}",
                String::from_utf8_lossy(bad)
            );
            assert_eq!(ev.iter().filter(|e| e.is_err()).count(), 1);
        }
        // Unknown types are passed over; a final frame without its blank
        // line still dispatches (gjc's reader at EOF).
        let ev = ok(events(
            b"data: {\"type\":\"toolChoiceIncapability\",\"reason\":\"x\"}\n\n\
              data: {\"type\":\"done\",\"reason\":\"toolUse\",\"message\":{\"content\":[]}}",
        ));
        assert_eq!(
            ev.last(),
            Some(&AssistantMessageEvent::Done {
                stop_reason: StopReason::Completed
            })
        );
        // A wire safety stop is data that stops the run, never more.
        let ev = ok(events(
            b"data: {\"type\":\"done\",\"reason\":\"stop\",\"message\":{\"content\":[],\"errorKind\":\"provider_safety_stop\"}}\n\n",
        ));
        assert_eq!(
            ev.last(),
            Some(&AssistantMessageEvent::Done {
                stop_reason: StopReason::Maintenance
            })
        );
    }

    /// Seeded fuzz (xorshift64*): frames drawn from valid and broken
    /// events, split at random points. Never a panic, at most one error,
    /// nothing after the end.
    #[test]
    fn pinned_pi_native_parser_never_panics_on_arbitrary_frames() {
        let mut state = 0xE7037ED1A0B428DBu64;
        let mut next = move || {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            state.wrapping_mul(0x2545F4914F6CDD1D)
        };
        let frames = [
            "data: {\"type\":\"start\"}\n\n",
            "data: {\"type\":\"text_delta\",\"contentIndex\":0,\"delta\":\"a\"}\n\n",
            "data: {\"type\":\"thinking_delta\",\"contentIndex\":0,\"delta\":\"t\"}\n\n",
            "data: {\"type\":\"thinking_end\",\"contentIndex\":0,\"partial\":{\"content\":[{\"thinkingSignature\":\"s\"}]}}\n\n",
            "data: {\"type\":\"toolcall_end\",\"contentIndex\":1,\"toolCall\":{\"id\":\"a\",\"name\":\"r\",\"arguments\":{}}}\n\n",
            "data: {\"type\":\"done\",\"reason\":\"stop\",\"message\":{\"content\":[{\"type\":\"toolCall\",\"id\":\"b\",\"name\":\"r\"}]}}\n\n",
            "data: {\"type\":\"error\",\"reason\":\"error\"}\n\n",
            "data: [DONE]\n\n",
            ": ping\n\n",
            "data: {\"type\":",
            "\n\n",
            "event: x\n",
        ];
        for _ in 0..5_000 {
            let n = (next() % 8) as usize;
            let body: String = (0..n)
                .map(|_| frames[(next() as usize) % frames.len()])
                .collect();
            let bytes = body.into_bytes();
            let mut chunks = Vec::new();
            let mut rest: &[u8] = &bytes;
            while !rest.is_empty() {
                let cut = 1 + (next() as usize) % rest.len();
                let (a, b) = rest.split_at(cut);
                chunks.push(Ok(a.to_vec()));
                rest = b;
            }
            let ev: Vec<_> = pi_native_stream(Bytes(chunks.into_iter()))
                .take(10_000)
                .collect();
            assert!(ev.iter().filter(|e| e.is_err()).count() <= 1, "{ev:?}");
            let end = ev
                .iter()
                .position(|e| e.is_err() || matches!(e, Ok(AssistantMessageEvent::Done { .. })))
                .expect("every stream ends in a Done or an error");
            assert_eq!(end, ev.len() - 1, "nothing follows the end: {ev:?}");
        }
    }

    fn msg(role: Role, content: Vec<ContentBlock>) -> Message {
        Message { role, content }
    }
    fn text(t: &str) -> ContentBlock {
        ContentBlock::Text { text: t.into() }
    }
    fn tools() -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "read".into(),
            description: "Read a file".into(),
            parameters_json: "{\"type\":\"object\"}".into(),
        }]
    }
    fn round_trip_messages() -> Vec<Message> {
        vec![
            msg(Role::System, vec![text("you are helpful")]),
            msg(Role::User, vec![text("read a.rs")]),
            msg(
                Role::Assistant,
                vec![
                    ContentBlock::Thinking {
                        text: "unsigned".into(),
                        signature: None,
                    },
                    ContentBlock::Thinking {
                        text: "signed".into(),
                        signature: Some("sig".into()),
                    },
                    text("Reading."),
                    ContentBlock::ToolUse {
                        id: "toolu_1".into(),
                        name: "read".into(),
                        arguments_json: "{\"path\":\"a.rs\"}".into(),
                    },
                ],
            ),
            msg(
                Role::User,
                vec![
                    ContentBlock::ToolResult {
                        call_id: "toolu_1".into(),
                        ok: false,
                        preview: "no such file".into(),
                        truncated: false,
                    },
                    text("and then?"),
                ],
            ),
        ]
    }

    /// The client body, pinned exactly (gjc's client test 1's shape): the
    /// canonical context, `options.maxTokens`, `stream: true`; unsigned
    /// thinking dropped, signed thinking kept with its signature, the
    /// result as a `toolResult` naming its function.
    #[test]
    fn pinned_pi_native_request_body() {
        let messages = round_trip_messages();
        let tools = tools();
        let body = encode_request(&StreamRequest {
            model: "claude-sonnet-4-5",
            messages: &messages,
            max_output_tokens: 1024,
            tools: &tools,
        })
        .expect("encodes");
        let zero_usage = json!({
            "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 }
        });
        assert_eq!(
            body,
            json!({
                "modelId": "claude-sonnet-4-5",
                "stream": true,
                "options": { "maxTokens": 1024 },
                "context": {
                    "systemPrompt": ["you are helpful"],
                    "messages": [
                        { "role": "user", "content": [{ "type": "text", "text": "read a.rs" }], "timestamp": 0 },
                        {
                            "role": "assistant",
                            "content": [
                                { "type": "thinking", "thinking": "signed", "thinkingSignature": "sig" },
                                { "type": "text", "text": "Reading." },
                                { "type": "toolCall", "id": "toolu_1", "name": "read", "arguments": { "path": "a.rs" } }
                            ],
                            "api": "pi-native",
                            "provider": "brain-server",
                            "model": "claude-sonnet-4-5",
                            "usage": zero_usage,
                            "stopReason": "toolUse",
                            "timestamp": 0
                        },
                        {
                            "role": "toolResult",
                            "toolCallId": "toolu_1",
                            "toolName": "read",
                            "content": [{ "type": "text", "text": "no such file" }],
                            "isError": true,
                            "timestamp": 0
                        },
                        { "role": "user", "content": [{ "type": "text", "text": "and then?" }], "timestamp": 0 }
                    ],
                    "tools": [{
                        "name": "read",
                        "description": "Read a file",
                        "parameters": { "type": "object" }
                    }]
                }
            })
        );
    }

    /// The orphan repair on this wire: an unanswered call gets an error
    /// note, a result whose call is gone becomes user text.
    #[test]
    fn pinned_pi_native_orphans() {
        let call = |id: &str| ContentBlock::ToolUse {
            id: id.into(),
            name: "read".into(),
            arguments_json: String::new(),
        };
        let messages = vec![
            msg(
                Role::User,
                vec![ContentBlock::ToolResult {
                    call_id: "gone".into(),
                    ok: true,
                    preview: "OLD".into(),
                    truncated: false,
                }],
            ),
            msg(Role::Assistant, vec![call("a"), call("b")]),
            msg(
                Role::User,
                vec![ContentBlock::ToolResult {
                    call_id: "a".into(),
                    ok: true,
                    preview: "A".into(),
                    truncated: false,
                }],
            ),
            msg(Role::Assistant, vec![call("c")]),
        ];
        let body = encode_request(&StreamRequest {
            model: "m",
            messages: &messages,
            max_output_tokens: 8,
            tools: &[],
        })
        .expect("encodes");
        let m = body["context"]["messages"].as_array().expect("messages");
        let roles: Vec<&str> = m.iter().map(|x| x["role"].as_str().unwrap_or("")).collect();
        assert_eq!(
            roles,
            vec![
                "user",
                "assistant",
                "toolResult",
                "toolResult",
                "assistant",
                "toolResult"
            ]
        );
        assert!(
            m[0]["content"][0]["text"]
                .as_str()
                .is_some_and(|t| t.ends_with("\nOLD"))
        );
        assert_eq!(m[1]["content"][0]["arguments"], json!({}));
        assert_eq!(m[2]["toolCallId"], "a");
        assert_eq!(m[3]["toolCallId"], "b");
        assert_eq!(m[3]["isError"], true);
        assert_eq!(m[5]["toolCallId"], "c");
    }

    /// The server's decode is the client encoder's inverse (on what the
    /// encoder keeps): system prompts, user text, signed thinking, the
    /// call, the error result, the tools and the cap come back.
    #[test]
    fn pinned_decode_inverts_the_client_body() {
        let messages = round_trip_messages();
        let tools = tools();
        let body = encode_request(&StreamRequest {
            model: "m",
            messages: &messages,
            max_output_tokens: 99,
            tools: &tools,
        })
        .expect("encodes");
        let decoded = decode_request(&body).expect("decodes");
        assert_eq!(decoded.model_id, "m");
        assert_eq!(decoded.max_output_tokens, Some(99));
        assert!(decoded.stream);
        assert_eq!(decoded.tools, tools);
        let mut expected = round_trip_messages();
        // The unsigned thinking is not replayed by the client encoder.
        expected[2].content.remove(0);
        // The result and the user's text ride as two canonical messages.
        let user_text = expected[3].content.pop().expect("text");
        expected.push(msg(Role::User, vec![user_text]));
        assert_eq!(decoded.messages, expected);
        let request = decoded.as_request(7);
        assert_eq!(request.max_output_tokens, 99);
    }

    /// gjc's own shapes decode: a string user content, a developer
    /// message, consecutive tool results joined into one user message, the
    /// `model.id` spelling, `stream: false`.
    #[test]
    fn pinned_decode_reads_gjc_shapes() {
        let body = json!({
            "model": { "id": "qwen" },
            "stream": false,
            "context": {
                "messages": [
                    { "role": "user", "content": "hi", "timestamp": 1 },
                    { "role": "developer", "content": [{ "type": "text", "text": "dev" }], "timestamp": 2 },
                    { "role": "assistant", "content": [
                        { "type": "toolCall", "id": "a", "name": "read", "arguments": { "p": 1 } },
                        { "type": "toolCall", "id": "b", "name": "read" }
                    ], "api": "x", "provider": "y", "model": "z", "usage": {}, "stopReason": "toolUse", "timestamp": 3 },
                    { "role": "toolResult", "toolCallId": "a", "toolName": "read", "content": [{ "type": "text", "text": "A" }], "isError": false, "timestamp": 4 },
                    { "role": "toolResult", "toolCallId": "b", "toolName": "read", "content": [], "isError": true, "timestamp": 5 }
                ]
            },
            "options": { "temperature": 0.7, "apiKey": "never-read" }
        });
        let decoded = decode_request(&body).expect("decodes");
        assert_eq!(decoded.model_id, "qwen");
        assert!(!decoded.stream);
        assert_eq!(decoded.max_output_tokens, None);
        assert_eq!(
            decoded.messages,
            vec![
                msg(Role::User, vec![text("hi")]),
                msg(Role::System, vec![text("dev")]),
                msg(
                    Role::Assistant,
                    vec![
                        ContentBlock::ToolUse {
                            id: "a".into(),
                            name: "read".into(),
                            arguments_json: "{\"p\":1}".into(),
                        },
                        ContentBlock::ToolUse {
                            id: "b".into(),
                            name: "read".into(),
                            arguments_json: "{}".into(),
                        },
                    ]
                ),
                msg(
                    Role::User,
                    vec![
                        ContentBlock::ToolResult {
                            call_id: "a".into(),
                            ok: true,
                            preview: "A".into(),
                            truncated: false,
                        },
                        ContentBlock::ToolResult {
                            call_id: "b".into(),
                            ok: false,
                            preview: String::new(),
                            truncated: false,
                        },
                    ]
                ),
            ]
        );
    }

    /// The decoder's typed refusals (gjc's `parseRequest` messages, plus
    /// the shapes the port cannot hold).
    #[test]
    fn pinned_decode_refuses_typed() {
        let base = |context: Value| json!({ "modelId": "m", "context": context });
        let cases = [
            json!([]),
            json!({ "context": { "messages": [] } }),
            json!({ "modelId": " ", "context": { "messages": [] } }),
            json!({ "modelId": "m" }),
            base(json!({ "messages": {} })),
            base(json!({ "messages": [], "systemPrompt": "s" })),
            base(json!({ "messages": [], "systemPrompt": [1] })),
            base(json!({ "messages": [], "tools": {} })),
            base(json!({ "messages": [], "tools": [{ "name": "t" }] })),
            base(json!({ "messages": [{ "role": "robot", "content": "x" }] })),
            base(
                json!({ "messages": [{ "role": "assistant", "content": [{ "type": "toolCall", "id": "a", "name": "r", "arguments": "{}" }] }] }),
            ),
            base(json!({ "messages": [{ "role": "toolResult", "content": [] }] })),
            json!({ "modelId": "m", "context": { "messages": [] }, "options": { "maxTokens": 0 } }),
        ];
        for body in cases {
            assert!(
                matches!(decode_request(&body), Err(StreamError::Protocol(_))),
                "{body}"
            );
        }
    }

    fn encode_all(encoder: &mut PiEventEncoder, events: &[AssistantMessageEvent]) -> String {
        events.iter().flat_map(|e| encoder.encode(e)).collect()
    }

    /// The server encoder's frames, pinned exactly for a short turn: start,
    /// text start/delta, the block's end at the next block, the call whole
    /// at its end, the done message with usage, `[DONE]` once; every delta
    /// carries the rolling partial; nothing after the terminal.
    #[test]
    fn pinned_server_encoder_frames() {
        let mut encoder = PiEventEncoder::new("ollama-chat", "local", "qwen", 0);
        let wire = encode_all(
            &mut encoder,
            &[
                AssistantMessageEvent::TextDelta { text: "Hi".into() },
                AssistantMessageEvent::ToolCallStart {
                    index: 0,
                    id: "c1".into(),
                    name: "read".into(),
                },
                AssistantMessageEvent::ToolCallArgsDelta {
                    index: 0,
                    args_fragment: "{\"p\":1}".into(),
                },
                AssistantMessageEvent::ToolCallEnd { index: 0 },
                AssistantMessageEvent::Usage {
                    usage: Usage {
                        input: 3,
                        output: 2,
                        ..Usage::default()
                    },
                },
                AssistantMessageEvent::Done {
                    stop_reason: StopReason::Completed,
                },
                AssistantMessageEvent::TextDelta {
                    text: "after".into(),
                },
            ],
        );
        assert!(encoder.is_finished());
        let frames: Vec<Value> = wire
            .split("\n\n")
            .filter(|f| !f.is_empty())
            .map(|f| {
                let data = f.strip_prefix("data: ").expect("a data frame");
                if data == "[DONE]" {
                    json!("[DONE]")
                } else {
                    serde_json::from_str(data).expect("JSON")
                }
            })
            .collect();
        let types: Vec<&str> = frames
            .iter()
            .map(|f| f.get("type").and_then(Value::as_str).unwrap_or("[DONE]"))
            .collect();
        assert_eq!(
            types,
            vec![
                "start",
                "text_start",
                "text_delta",
                "text_end",
                "toolcall_start",
                "toolcall_delta",
                "toolcall_end",
                "done",
                "[DONE]"
            ]
        );
        assert!(
            frames[2].get("partial").is_none(),
            "no partial on a delta by default (linear bytes)"
        );
        assert_eq!(frames[1]["partial"]["content"][0]["text"], "");
        assert_eq!(frames[3]["content"], "Hi");
        assert_eq!(frames[3]["partial"]["content"][0]["text"], "Hi");
        assert!(frames[5].get("partial").is_none(), "nor on toolcall_delta");
        assert_eq!(
            frames[6]["partial"]["content"][1]["arguments"],
            json!({ "p": 1 })
        );
        assert_eq!(
            frames[6]["toolCall"],
            json!({ "type": "toolCall", "id": "c1", "name": "read", "arguments": { "p": 1 } })
        );
        assert_eq!(frames[7]["reason"], "toolUse");
        assert_eq!(frames[7]["message"]["stopReason"], "toolUse");
        assert_eq!(frames[7]["message"]["usage"]["totalTokens"], 5);
        assert_eq!(frames[7]["message"]["api"], "ollama-chat");
        assert!(frames[7].get("partial").is_none(), "no partial on done");
    }

    /// THE ROUND TRIP: neutral events → the server encoder → the client
    /// parser → the same neutral events (signed thinking, text, a call,
    /// usage, the stop).
    #[test]
    fn pinned_server_encoder_round_trips_through_the_client() {
        let source = vec![
            AssistantMessageEvent::ThinkingDelta {
                text: "Need ".into(),
            },
            AssistantMessageEvent::ThinkingDelta {
                text: "the file.".into(),
            },
            AssistantMessageEvent::ThinkingBlockEnd {
                signature: Some("sig".into()),
            },
            AssistantMessageEvent::TextDelta {
                text: "Reading.".into(),
            },
            AssistantMessageEvent::ToolCallStart {
                index: 0,
                id: "c1".into(),
                name: "read".into(),
            },
            AssistantMessageEvent::ToolCallArgsDelta {
                index: 0,
                args_fragment: "{\"path\":".into(),
            },
            AssistantMessageEvent::ToolCallArgsDelta {
                index: 0,
                args_fragment: "\"a.rs\"}".into(),
            },
            AssistantMessageEvent::ToolCallEnd { index: 0 },
            AssistantMessageEvent::Usage {
                usage: Usage {
                    input: 10,
                    output: 4,
                    cache_read: 2,
                    cache_write: 1,
                    reasoning_output: 3,
                },
            },
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Completed,
            },
        ];
        let mut encoder = PiEventEncoder::new("anthropic-messages", "local", "m", 0);
        let wire = encode_all(&mut encoder, &source);
        let back = ok(events(wire.as_bytes()));
        assert_eq!(
            back,
            vec![
                AssistantMessageEvent::ThinkingDelta {
                    text: "Need ".into()
                },
                AssistantMessageEvent::ThinkingDelta {
                    text: "the file.".into()
                },
                AssistantMessageEvent::ThinkingBlockEnd {
                    signature: Some("sig".into())
                },
                AssistantMessageEvent::TextDelta {
                    text: "Reading.".into()
                },
                AssistantMessageEvent::ToolCallStart {
                    index: 0,
                    id: "c1".into(),
                    name: "read".into()
                },
                AssistantMessageEvent::ToolCallArgsDelta {
                    index: 0,
                    args_fragment: "{\"path\":\"a.rs\"}".into()
                },
                AssistantMessageEvent::ToolCallEnd { index: 0 },
                AssistantMessageEvent::Usage {
                    usage: Usage {
                        input: 10,
                        output: 4,
                        cache_read: 2,
                        cache_write: 1,
                        reasoning_output: 3,
                    }
                },
                AssistantMessageEvent::Done {
                    stop_reason: StopReason::Completed
                },
            ]
        );
    }

    /// The encoder's other terminals: a failed source ends in a full error
    /// event with a label (never the provider's prose), a paused stop is
    /// `length`, a malformed call is flagged incomplete, a source without
    /// a terminal ends in `[DONE]` alone; each round-trips to the client
    /// as the matching typed outcome.
    #[test]
    fn pinned_server_encoder_terminals() {
        let mut encoder = PiEventEncoder::new("a", "p", "m", 0);
        let mut wire = encode_all(
            &mut encoder,
            &[AssistantMessageEvent::TextDelta { text: "x".into() }],
        );
        wire.extend(encoder.fail(&StreamError::Upstream("secret prose".into())));
        assert!(!wire.contains("secret prose"));
        assert!(wire.ends_with("data: [DONE]\n\n"));
        assert!(encoder.fail(&StreamError::Protocol("x".into())).is_empty());
        let back = events(wire.as_bytes());
        assert!(matches!(back.last(), Some(Err(StreamError::Upstream(_)))));
        let error_frame: Value = serde_json::from_str(
            wire.split("\n\n")
                .find(|f| f.contains("\"type\":\"error\""))
                .and_then(|f| f.strip_prefix("data: "))
                .expect("an error frame"),
        )
        .expect("JSON");
        assert_eq!(error_frame["error"]["stopReason"], "error");
        assert_eq!(error_frame["error"]["content"][0]["text"], "x");

        let mut encoder = PiEventEncoder::new("a", "p", "m", 0);
        let wire = encode_all(
            &mut encoder,
            &[
                AssistantMessageEvent::ToolCallStart {
                    index: 3,
                    id: "c".into(),
                    name: "write".into(),
                },
                AssistantMessageEvent::ToolCallArgsDelta {
                    index: 3,
                    args_fragment: "{\"p".into(),
                },
                AssistantMessageEvent::Done {
                    stop_reason: StopReason::Paused,
                },
            ],
        );
        assert!(wire.contains("\"reason\":\"length\""));
        assert!(wire.contains("\"incompleteArguments\":true"));
        let back = ok(events(wire.as_bytes()));
        assert_eq!(
            back.last(),
            Some(&AssistantMessageEvent::Done {
                stop_reason: StopReason::Paused
            })
        );

        let mut encoder = PiEventEncoder::new("a", "p", "m", 0);
        let mut wire = encode_all(
            &mut encoder,
            &[AssistantMessageEvent::TextDelta { text: "x".into() }],
        );
        wire.extend(encoder.end_without_terminal());
        assert!(wire.ends_with("data: [DONE]\n\n"));
        assert!(matches!(
            events(wire.as_bytes()).last(),
            Some(Err(StreamError::Protocol(_)))
        ));

        let mut encoder = PiEventEncoder::new("a", "p", "m", 0);
        let wire = encode_all(
            &mut encoder,
            &[AssistantMessageEvent::Done {
                stop_reason: StopReason::Maintenance,
            }],
        );
        assert!(wire.contains("provider_safety_stop"));
        assert_eq!(
            ok(events(wire.as_bytes())).last(),
            Some(&AssistantMessageEvent::Done {
                stop_reason: StopReason::Maintenance
            }),
            "a safety stop round-trips as Maintenance, never a retried failure"
        );
    }

    /// gjc's framing is opt-in: with it, every delta carries the partial,
    /// and the bytes grow with the square of the reply (measured here so
    /// the default's reason stays visible).
    #[test]
    fn pinned_partial_on_deltas_is_opt_in_and_quadratic() {
        let deltas: Vec<AssistantMessageEvent> = (0..1500)
            .map(|_| AssistantMessageEvent::TextDelta {
                text: "abcd".into(),
            })
            .chain(std::iter::once(AssistantMessageEvent::Done {
                stop_reason: StopReason::Completed,
            }))
            .collect();
        let linear = encode_all(&mut PiEventEncoder::new("a", "p", "m", 0), &deltas);
        let gjc = encode_all(
            &mut PiEventEncoder::new("a", "p", "m", 0).with_partial_on_deltas(true),
            &deltas,
        );
        assert!(linear.len() < 200_000, "{}", linear.len());
        assert!(gjc.len() > 4 * 1024 * 1024, "{}", gjc.len());
        assert_eq!(ok(events(linear.as_bytes())), ok(events(gjc.as_bytes())));
    }

    /// Review findings, pinned: a call whose position moved in the
    /// sanitized final message is not emitted twice (matched by id); a
    /// call only in the final message still arrives; redacted reasoning
    /// (no stream event on this wire) is read from the final message; a
    /// signature is taken only from a thinking block; a safety stop on an
    /// `error` event is Maintenance.
    #[test]
    fn pinned_final_message_reconciliation() {
        let ev = ok(events(
            b"data: {\"type\":\"thinking_end\",\"contentIndex\":0,\"partial\":{\"content\":[{\"type\":\"toolCall\",\"thinkingSignature\":\"not-mine\"}]}}\n\n\
              data: {\"type\":\"toolcall_end\",\"contentIndex\":1,\"toolCall\":{\"id\":\"c1\",\"name\":\"read\",\"arguments\":{}}}\n\n\
              data: {\"type\":\"done\",\"reason\":\"toolUse\",\"message\":{\"content\":[\
                {\"type\":\"redactedThinking\",\"data\":\"ENC\"},\
                {\"type\":\"toolCall\",\"id\":\"c1\",\"name\":\"read\",\"arguments\":{}},\
                {\"type\":\"toolCall\",\"id\":\"c2\",\"name\":\"list\",\"arguments\":{}}]}}\n\n",
        ));
        assert_eq!(
            ev[0],
            AssistantMessageEvent::ThinkingBlockEnd { signature: None }
        );
        let (calls, _) = assemble(&ev);
        assert_eq!(
            calls,
            vec![
                (0, "c1".to_string(), "read".to_string()),
                (1, "c2".to_string(), "list".to_string())
            ]
        );
        assert!(ev.contains(&AssistantMessageEvent::RedactedThinking { data: "ENC".into() }));
        let ev = ok(events(
            b"data: {\"type\":\"error\",\"reason\":\"error\",\"error\":{\"content\":[],\"stopReason\":\"error\",\"errorKind\":\"provider_safety_stop\",\"errorMessage\":\"Refusal\"}}\n\n",
        ));
        assert_eq!(
            ev,
            vec![AssistantMessageEvent::Done {
                stop_reason: StopReason::Maintenance
            }]
        );
        // The same id ending twice is refused.
        let ev = events(
            b"data: {\"type\":\"toolcall_end\",\"contentIndex\":0,\"toolCall\":{\"id\":\"c\",\"name\":\"r\"}}\n\n\
              data: {\"type\":\"toolcall_end\",\"contentIndex\":1,\"toolCall\":{\"id\":\"c\",\"name\":\"r\"}}\n\n",
        );
        assert!(matches!(ev.last(), Some(Err(StreamError::Protocol(_)))));
    }

    /// An orphan result in a message that also answers a live call goes
    /// AFTER the paired result: nothing comes between a call and its
    /// result. An image in a history becomes a marker, not a refusal.
    #[test]
    fn pinned_orphan_order_and_image_marker() {
        let messages = vec![
            msg(
                Role::Assistant,
                vec![ContentBlock::ToolUse {
                    id: "a".into(),
                    name: "read".into(),
                    arguments_json: "{}".into(),
                }],
            ),
            msg(
                Role::User,
                vec![
                    ContentBlock::ToolResult {
                        call_id: "gone".into(),
                        ok: true,
                        preview: "OLD".into(),
                        truncated: false,
                    },
                    ContentBlock::ToolResult {
                        call_id: "a".into(),
                        ok: true,
                        preview: "A".into(),
                        truncated: false,
                    },
                ],
            ),
        ];
        let body = encode_request(&StreamRequest {
            model: "m",
            messages: &messages,
            max_output_tokens: 8,
            tools: &[],
        })
        .expect("encodes");
        let m = body["context"]["messages"].as_array().expect("messages");
        let roles: Vec<&str> = m.iter().map(|x| x["role"].as_str().unwrap_or("")).collect();
        assert_eq!(roles, vec!["assistant", "toolResult", "user"]);

        let decoded = decode_request(&json!({
            "modelId": "m",
            "context": { "messages": [
                { "role": "user", "content": [
                    { "type": "text", "text": "look" },
                    { "type": "image", "data": "x", "mimeType": "image/png" }
                ] }
            ] }
        }))
        .expect("an image is a marker, not a refusal");
        assert_eq!(
            decoded.messages[0].content[1],
            text("[image omitted: this wire carries no images]")
        );
    }
}
