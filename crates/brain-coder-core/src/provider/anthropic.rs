//! The Anthropic-messages adapter (RP1): raw stream events in, neutral
//! events out. Semantics ported from gjc's `anthropic.ts`:
//! - the ENVELOPE LAW (:1073-1085): `message_start` must be followed by
//!   `message_stop` — a stream that ends between them is a typed error,
//!   never an invented completion;
//! - the cumulative-output law (:1210-1212): `message_delta`'s
//!   `usage.output_tokens` is a RUNNING TOTAL — take the maximum, never
//!   sum;
//! - `input_json_delta.partial_json` fragments reassemble byte-level into
//!   the tool-call's arguments (the assembler's job);
//! - the stop-reason mapping onto RP0's closed vocabulary: `end_turn`,
//!   `stop_sequence` and `tool_use` complete the message (the loop
//!   continues on tool calls); `max_tokens` pauses; `refusal` lands in
//!   Maintenance. `Cancelled` never comes from a wire.
//!
//! rp8-replan W4 (the completion stage) adds:
//! - `signature_delta` (gjc :2900-2911): accumulated per thinking block;
//!   every thinking block's `content_block_stop` emits `ThinkingBlockEnd`
//!   with its signature (or none), which closes the block in the loop, so
//!   blocks stay separate and an unsigned one never takes a later
//!   signature;
//! - `redacted_thinking` blocks (gjc :2794-2801) as `RedactedThinking`;
//! - the request half: [`encode_request`] under [`AnthropicCompat`]
//!   (`cache_control`, tool-choice variants).

use serde_json::{Value, json};

use crate::events::StopReason;
use crate::protocol::{ContentBlock, Message, Role, Usage};
use crate::stream::{AssistantMessageEvent, ByteSource, StreamError, StreamRequest};

/// Translate an Anthropic byte stream into neutral events.
pub fn anthropic_stream(
    source: impl ByteSource,
) -> impl Iterator<Item = Result<AssistantMessageEvent, StreamError>> {
    AnthropicStream {
        parser: super::SseParser::new(),
        source,
        pending_frames: std::collections::VecDeque::new(),
        pending_events: std::collections::VecDeque::new(),
        saw_message_start: false,
        saw_message_stop: false,
        tool_blocks_open: std::collections::BTreeMap::new(),
        next_tool_slot: 0,
        output_tokens: 0,
        pending_stop_reason: None,
        envelope_error_reported: false,
        done: false,
        thinking_blocks: std::collections::BTreeMap::new(),
    }
}

struct AnthropicStream<S: ByteSource> {
    parser: super::SseParser,
    source: S,
    pending_frames: std::collections::VecDeque<super::SseFrame>,
    pending_events: std::collections::VecDeque<AssistantMessageEvent>,
    saw_message_start: bool,
    saw_message_stop: bool,
    /// Open tool_use blocks: wire `content_block` index → the crate's
    /// dense call slot. The wire index counts every block (thinking, text,
    /// tool_use), so a call after reasoning sits at 2 or 3; the loop pads
    /// its call vector up to the slot it is given, so emitting the wire
    /// index would commit empty ghost calls. Slots go 0, 1, 2… in arrival
    /// order; the wire index is only the lookup key.
    tool_blocks_open: std::collections::BTreeMap<u32, u32>,
    /// The next dense call slot.
    next_tool_slot: u32,
    output_tokens: u64,
    /// The stop_reason seen on message_delta — Done waits for message_stop,
    /// so a later cumulative-total delta still lands in the final usage.
    pending_stop_reason: Option<StopReason>,
    envelope_error_reported: bool,
    done: bool,
    /// Open thinking blocks by wire index, each with its signature so far.
    thinking_blocks: std::collections::BTreeMap<u32, String>,
}

impl<S: ByteSource> Iterator for AnthropicStream<S> {
    type Item = Result<AssistantMessageEvent, StreamError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(event) = self.pending_events.pop_front() {
                return Some(Ok(event));
            }
            if self.done {
                // The envelope law, checked at stream end and reported
                // ONCE — answering it on every poll would never end.
                if self.saw_message_start && !self.saw_message_stop {
                    if self.envelope_error_reported {
                        return None;
                    }
                    self.envelope_error_reported = true;
                    return Some(Err(StreamError::Protocol(
                        "stream ended before message_stop".into(),
                    )));
                }
                return None;
            }
            let frame = 'draw: loop {
                if let Some(f) = self.pending_frames.pop_front() {
                    break 'draw Some(f);
                }
                match self.source.next_chunk() {
                    Some(Ok(bytes)) => {
                        self.pending_frames.extend(self.parser.feed(&bytes));
                    }
                    Some(Err(e)) => {
                        self.done = true;
                        return Some(Err(e));
                    }
                    None => {
                        self.done = true;
                        if !self.parser.buf.is_empty() {
                            return Some(Err(StreamError::Protocol(
                                "stream ended mid-frame".into(),
                            )));
                        }
                        // No frame: hand control back to the OUTER loop,
                        // whose done-check runs the envelope law
                        // (message_start without message_stop). A bare
                        // `continue` here would spin on the dead source.
                        break 'draw None;
                    }
                }
            };
            let Some(frame) = frame else { continue };
            match self.translate(&frame) {
                Ok(()) => continue,
                Err(e) => {
                    self.done = true;
                    return Some(Err(e));
                }
            }
        }
    }
}

impl<S: ByteSource> AnthropicStream<S> {
    fn translate(&mut self, frame: &super::SseFrame) -> Result<(), StreamError> {
        let v: Value = serde_json::from_str(&frame.data)
            .map_err(|_| StreamError::Protocol("truncated or unparseable frame".into()))?;
        // The event name: the `event:` line, else the payload's own type.
        let event = frame
            .event
            .clone()
            .or_else(|| v.get("type").and_then(|t| t.as_str()).map(String::from))
            .unwrap_or_default();

        match event.as_str() {
            "message_start" => {
                self.saw_message_start = true;
                if let Some(usage) = v.pointer("/message/usage") {
                    let input = usage
                        .get("input_tokens")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(0);
                    let cache_read = usage
                        .get("cache_read_input_tokens")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(0);
                    let cache_write = usage
                        .get("cache_creation_input_tokens")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(0);
                    self.pending_events.push_back(AssistantMessageEvent::Usage {
                        usage: Usage {
                            input,
                            output: 0,
                            cache_read,
                            cache_write,
                            reasoning_output: 0,
                        },
                    });
                }
                Ok(())
            }
            "content_block_start" => {
                let index = v.get("index").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
                let block = v.get("content_block");
                let block_type = block.and_then(|b| b.get("type")).and_then(|t| t.as_str());
                if block_type == Some("thinking") {
                    self.thinking_blocks.insert(index, String::new());
                }
                if block_type == Some("redacted_thinking") {
                    let data = block
                        .and_then(|b| b.get("data"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("");
                    if !data.is_empty() {
                        self.pending_events
                            .push_back(AssistantMessageEvent::RedactedThinking {
                                data: data.to_string(),
                            });
                    }
                }
                if block_type == Some("tool_use") {
                    let id = block
                        .and_then(|b| b.get("id"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("");
                    let name = block
                        .and_then(|b| b.get("name"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("");
                    let slot = self.next_tool_slot;
                    self.next_tool_slot += 1;
                    self.tool_blocks_open.insert(index, slot);
                    self.pending_events
                        .push_back(AssistantMessageEvent::ToolCallStart {
                            index: slot,
                            id: id.to_string(),
                            name: name.to_string(),
                        });
                }
                Ok(())
            }
            "content_block_delta" => {
                let index = v.get("index").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
                let Some(delta) = v.get("delta") else {
                    return Ok(());
                };
                match delta.get("type").and_then(|t| t.as_str()) {
                    Some("text_delta") => {
                        let text = delta.get("text").and_then(|x| x.as_str()).unwrap_or("");
                        if !text.is_empty() {
                            self.pending_events
                                .push_back(AssistantMessageEvent::TextDelta {
                                    text: text.to_string(),
                                });
                        }
                    }
                    Some("thinking_delta") => {
                        let text = delta.get("thinking").and_then(|x| x.as_str()).unwrap_or("");
                        if !text.is_empty() {
                            self.pending_events
                                .push_back(AssistantMessageEvent::ThinkingDelta {
                                    text: text.to_string(),
                                });
                        }
                    }
                    // A signature fragment for a thinking block; one for any
                    // other block is ignored (gjc :2901).
                    Some("signature_delta") => {
                        if let (Some(buf), Some(part)) = (
                            self.thinking_blocks.get_mut(&index),
                            delta.get("signature").and_then(|x| x.as_str()),
                        ) {
                            buf.push_str(part);
                        }
                    }
                    Some("input_json_delta") => {
                        let fragment = delta
                            .get("partial_json")
                            .and_then(|x| x.as_str())
                            .unwrap_or("");
                        // Routed by wire index to the open call's slot; a
                        // fragment for no open tool_use block is dropped.
                        if let (false, Some(&slot)) =
                            (fragment.is_empty(), self.tool_blocks_open.get(&index))
                        {
                            self.pending_events.push_back(
                                AssistantMessageEvent::ToolCallArgsDelta {
                                    index: slot,
                                    args_fragment: fragment.to_string(),
                                },
                            );
                        }
                    }
                    _ => {}
                }
                Ok(())
            }
            "content_block_stop" => {
                let index = v.get("index").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
                // Every thinking block closes, signed or not — an unsigned
                // block must not merge into a later signed one.
                if let Some(signature) = self.thinking_blocks.remove(&index) {
                    self.pending_events
                        .push_back(AssistantMessageEvent::ThinkingBlockEnd {
                            signature: (!signature.is_empty()).then_some(signature),
                        });
                }
                if let Some(slot) = self.tool_blocks_open.remove(&index) {
                    self.pending_events
                        .push_back(AssistantMessageEvent::ToolCallEnd { index: slot });
                }
                Ok(())
            }
            "message_delta" => {
                // The cumulative-output law: a RUNNING total — take the max.
                // No event yet: Done waits for message_stop, so a later
                // cumulative-total delta still lands in the final usage.
                if let Some(usage) = v.get("usage") {
                    let output = usage
                        .get("output_tokens")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(0);
                    if output > self.output_tokens {
                        self.output_tokens = output;
                    }
                }
                if let Some(reason) = v.pointer("/delta/stop_reason").and_then(|x| x.as_str()) {
                    self.pending_stop_reason = Some(anthropic_stop_reason(reason));
                }
                Ok(())
            }
            "message_stop" => {
                self.saw_message_stop = true;
                self.done = true;
                // The message's end, in order: the final usage (the
                // cumulative max), then Done with the remembered reason.
                self.pending_events.push_back(AssistantMessageEvent::Usage {
                    usage: Usage {
                        input: 0,
                        output: self.output_tokens,
                        cache_read: 0,
                        cache_write: 0,
                        reasoning_output: 0,
                    },
                });
                if let Some(reason) = self.pending_stop_reason.take() {
                    self.pending_events.push_back(AssistantMessageEvent::Done {
                        stop_reason: reason,
                    });
                }
                Ok(())
            }
            // ping and any future event type: ignored, never guessed at.
            _ => Ok(()),
        }
    }
}

/// The stop_reason mapping, pinned by the fixtures. `refusal` lands in
/// Maintenance (the provider declined; the run did not fail transport).
pub(crate) fn anthropic_stop_reason(reason: &str) -> StopReason {
    match reason {
        "max_tokens" => StopReason::Paused,
        "refusal" => StopReason::Maintenance,
        // end_turn, stop_sequence, tool_use: the message completed whole.
        _ => StopReason::Completed,
    }
}

/// The tool-choice variants the Messages wire takes (gjc
/// `mapAnthropicToolChoice`, :3896-3915).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnthropicToolChoice {
    Auto,
    /// Some tool must be called (OpenAI's `required`).
    Any,
    None,
    /// This named tool must be called.
    Tool(String),
}

impl AnthropicToolChoice {
    fn to_wire(&self) -> Value {
        match self {
            AnthropicToolChoice::Auto => json!({ "type": "auto" }),
            AnthropicToolChoice::Any => json!({ "type": "any" }),
            AnthropicToolChoice::None => json!({ "type": "none" }),
            AnthropicToolChoice::Tool(name) => json!({ "type": "tool", "name": name }),
        }
    }
}

/// The per-endpoint options the Messages encoder honors. The default is
/// the local profile: no `cache_control` (gjc's cache mode for an endpoint
/// that is neither the canonical API nor serving a Claude model is
/// `none`, :944-990) and no `tool_choice` (the wire's default, `auto`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnthropicCompat {
    /// gjc's `automatic` cache mode: a top-level `cache_control` plus one
    /// breakpoint on the LAST system block (breakpoints are cumulative
    /// prefix cuts — one trailing mark covers every block before it).
    pub cache_control: bool,
    pub tool_choice: Option<AnthropicToolChoice>,
}

/// A tool id in the wire's alphabet (`^[a-zA-Z0-9_-]+$`): a
/// Responses-shaped `call|item` keeps its call half; anything else is
/// sanitized, never dropped. Applied to `tool_use.id` and
/// `tool_result.tool_use_id` alike, so a pair still matches.
fn wire_tool_id(id: &str) -> String {
    let call = id.split_once('|').map_or(id, |(call, _)| call);
    call.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect()
}

/// Encode the request body for `POST {base}/messages` from the port's own
/// words. Pure and total: a shape this encoder cannot serialize is a typed
/// refusal.
///
/// Ported from gjc's `buildParams` / `convertAnthropicMessages`
/// (:4139-4300, :4434-4560). Recorded differences:
/// - thinking WITHOUT a signature is dropped, as the other two encoders
///   drop it; gjc replays it as visible text (or as an unsigned block for
///   a short list of non-signing hosts), which would put a local model's
///   reasoning into its own visible history;
/// - signed thinking and redacted blocks replay verbatim, FIRST in the
///   message (the loop commits text before thinking; the wire wants the
///   reasoning that produced a turn ahead of it), and a run of adjacent
///   ones collapses to the first (gjc #4416, `collapseAdjacentThinking`);
/// - tool schemas are sent as the registry holds them (no keyword
///   whitelist, gjc :4600ff — the registry's schemas are plain objects);
/// - an unanswered `tool_use` is paired with an error `tool_result` note,
///   as the other encoders pair it.
pub fn encode_request(
    request: &StreamRequest<'_>,
    compat: &AnthropicCompat,
) -> Result<Value, StreamError> {
    let mut system: Vec<Value> = Vec::new();
    let mut messages: Vec<Value> = Vec::new();
    for message in request.messages {
        match message.role {
            Role::System => {
                for block in &message.content {
                    if let ContentBlock::Text { text } = block
                        && !text.trim().is_empty()
                    {
                        system.push(json!({ "type": "text", "text": text }));
                    }
                }
            }
            Role::User => encode_user(message, &mut messages)?,
            Role::Assistant => encode_assistant(message, &mut messages)?,
        }
    }
    pair_orphan_tool_uses(&mut messages);
    demote_orphan_tool_results(&mut messages);
    // gjc's send-time invariant: the wire continues FROM a user turn.
    if messages
        .last()
        .and_then(|m| m.get("role"))
        .and_then(Value::as_str)
        == Some("assistant")
    {
        messages.push(json!({ "role": "user", "content": "Continue." }));
    }

    let tools: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            let schema: Value = serde_json::from_str(&tool.parameters_json)
                .map_err(|_| StreamError::Protocol("tool parameters schema is not JSON".into()))?;
            if !schema.is_object() {
                return Err(StreamError::Protocol(
                    "tool parameters schema is not a JSON object".into(),
                ));
            }
            Ok(json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": schema,
            }))
        })
        .collect::<Result<Vec<Value>, StreamError>>()?;

    if compat.cache_control
        && let Some(last) = system.last_mut()
    {
        last["cache_control"] = json!({ "type": "ephemeral" });
    }
    let mut body = json!({
        "model": request.model,
        "messages": messages,
        "max_tokens": request.max_output_tokens,
        "stream": true,
    });
    if !system.is_empty() {
        body["system"] = Value::Array(system);
    }
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    if let Some(choice) = &compat.tool_choice {
        body["tool_choice"] = choice.to_wire();
    }
    if compat.cache_control {
        body["cache_control"] = json!({ "type": "ephemeral" });
    }
    Ok(body)
}

/// A user message: its tool results first (the wire requires them ahead of
/// any text in the message), then its non-blank text.
fn encode_user(message: &Message, out: &mut Vec<Value>) -> Result<(), StreamError> {
    let mut content: Vec<Value> = Vec::new();
    for block in &message.content {
        if let ContentBlock::ToolResult {
            call_id,
            ok,
            preview,
            ..
        } = block
        {
            let id = wire_tool_id(call_id);
            if id.is_empty() {
                return Err(StreamError::Protocol(
                    "a tool result names no call id".into(),
                ));
            }
            content.push(json!({
                "type": "tool_result",
                "tool_use_id": id,
                "content": preview,
                "is_error": !ok,
            }));
        }
    }
    for block in &message.content {
        if let ContentBlock::Text { text } = block
            && !text.trim().is_empty()
        {
            content.push(json!({ "type": "text", "text": text }));
        }
    }
    if !content.is_empty() {
        out.push(json!({ "role": "user", "content": content }));
    }
    Ok(())
}

/// An assistant message: replayable reasoning first (adjacent runs
/// collapsed to the first), then non-blank text, then tool uses.
fn encode_assistant(message: &Message, out: &mut Vec<Value>) -> Result<(), StreamError> {
    let mut reasoning: Option<Value> = None;
    let mut rest: Vec<Value> = Vec::new();
    for block in &message.content {
        match block {
            ContentBlock::Thinking {
                text,
                signature: Some(signature),
            } if !signature.trim().is_empty() => {
                reasoning.get_or_insert_with(
                    || json!({ "type": "thinking", "thinking": text, "signature": signature }),
                );
            }
            ContentBlock::RedactedThinking { data } if !data.trim().is_empty() => {
                reasoning
                    .get_or_insert_with(|| json!({ "type": "redacted_thinking", "data": data }));
            }
            ContentBlock::Thinking { .. } | ContentBlock::RedactedThinking { .. } => {}
            ContentBlock::Text { text } => {
                if !text.trim().is_empty() {
                    rest.push(json!({ "type": "text", "text": text }));
                }
            }
            ContentBlock::ToolUse {
                id,
                name,
                arguments_json,
            } => {
                let id = wire_tool_id(id);
                if id.is_empty() {
                    return Err(StreamError::Protocol("a tool call names no id".into()));
                }
                let input: Value = serde_json::from_str(arguments_json).map_err(|_| {
                    StreamError::Protocol("tool call arguments are not JSON".into())
                })?;
                if !input.is_object() {
                    return Err(StreamError::Protocol(
                        "tool call arguments are not a JSON object".into(),
                    ));
                }
                rest.push(json!({ "type": "tool_use", "id": id, "name": name, "input": input }));
            }
            ContentBlock::ToolResult { .. } => {
                return Err(StreamError::Protocol(
                    "a tool result cannot ride an assistant message".into(),
                ));
            }
        }
    }
    let content: Vec<Value> = reasoning.into_iter().chain(rest).collect();
    if !content.is_empty() {
        out.push(json!({ "role": "assistant", "content": content }));
    }
    Ok(())
}

/// A `tool_result` must answer a `tool_use` of the assistant message right
/// before it; one whose call is gone (compaction keeps a tail that can
/// start mid-pair) is refused by the wire, so it becomes plain text after
/// the results that do match — its content kept, never dropped.
fn demote_orphan_tool_results(messages: &mut [Value]) {
    for i in 0..messages.len() {
        if messages[i]["role"] != "user" {
            continue;
        }
        let uses: Vec<String> = i
            .checked_sub(1)
            .map(|p| &messages[p])
            .filter(|m| m["role"] == "assistant")
            .and_then(|m| m["content"].as_array())
            .map(|blocks| {
                blocks
                    .iter()
                    .filter(|b| b["type"] == "tool_use")
                    .filter_map(|b| b["id"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let Some(content) = messages[i]["content"].as_array_mut() else {
            continue;
        };
        let (mut results, mut demoted, mut others) = (Vec::new(), Vec::new(), Vec::new());
        for block in content.drain(..) {
            if block["type"] != "tool_result" {
                others.push(block);
            } else if block["tool_use_id"]
                .as_str()
                .is_some_and(|id| uses.iter().any(|u| u == id))
            {
                results.push(block);
            } else {
                let body = block["content"].as_str().unwrap_or_default();
                demoted.push(json!({
                    "type": "text",
                    "text": format!("(the result of an earlier tool call whose request is no longer in context)\n{body}"),
                }));
            }
        }
        content.extend(results);
        content.extend(demoted);
        content.extend(others);
    }
}

/// Every `tool_use` must be answered by a `tool_result` in the NEXT user
/// message; a missing answer is added there (or as a new user message).
fn pair_orphan_tool_uses(messages: &mut Vec<Value>) {
    let mut i = 0;
    while i < messages.len() {
        let uses: Vec<String> = if messages[i]["role"] == "assistant" {
            messages[i]["content"]
                .as_array()
                .map(|blocks| {
                    blocks
                        .iter()
                        .filter(|b| b["type"] == "tool_use")
                        .filter_map(|b| b["id"].as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        i += 1;
        if uses.is_empty() {
            continue;
        }
        let answered: Vec<String> = messages
            .get(i)
            .filter(|m| m["role"] == "user")
            .and_then(|m| m["content"].as_array())
            .map(|blocks| {
                blocks
                    .iter()
                    .filter(|b| b["type"] == "tool_result")
                    .filter_map(|b| b["tool_use_id"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let missing: Vec<Value> = uses
            .iter()
            .filter(|id| !answered.contains(id))
            .map(|id| {
                json!({
                    "type": "tool_result",
                    "tool_use_id": id,
                    "content": "(no tool result was recorded for this call)",
                    "is_error": true,
                })
            })
            .collect();
        if missing.is_empty() {
            continue;
        }
        let next_is_user = messages.get(i).is_some_and(|m| m["role"] == "user");
        if next_is_user && let Some(content) = messages[i]["content"].as_array_mut() {
            // Results lead the message: insert after the existing ones.
            let at = content
                .iter()
                .take_while(|b| b["type"] == "tool_result")
                .count();
            for (k, block) in missing.into_iter().enumerate() {
                content.insert(at + k, block);
            }
        } else {
            messages.insert(i, json!({ "role": "user", "content": missing }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::ToolSpec;

    struct Bytes(std::vec::IntoIter<Result<Vec<u8>, StreamError>>);
    impl ByteSource for Bytes {
        fn next_chunk(&mut self) -> Option<Result<Vec<u8>, StreamError>> {
            self.0.next()
        }
    }
    fn events(bytes: &[u8]) -> Vec<Result<AssistantMessageEvent, StreamError>> {
        anthropic_stream(Bytes(vec![Ok(bytes.to_vec())].into_iter())).collect()
    }

    /// signature_delta fragments join per thinking block and surface ONCE
    /// at its stop, after its text; a redacted block surfaces with its data;
    /// a signature on a non-thinking block is ignored (gjc :2901).
    #[test]
    fn pinned_signed_thinking_and_redacted_blocks_surface_in_order() {
        let ev = events(include_bytes!(
            "../../tests/fixtures/anthropic/signed_thinking_redacted.sse"
        ));
        let ev: Vec<AssistantMessageEvent> = ev
            .into_iter()
            .map(|e| e.expect("no error"))
            .filter(|e| !matches!(e, AssistantMessageEvent::Usage { .. }))
            .collect();
        assert_eq!(
            ev,
            vec![
                AssistantMessageEvent::ThinkingDelta {
                    text: "Read the file first.".into()
                },
                AssistantMessageEvent::ThinkingBlockEnd {
                    signature: Some("EqQBCkYIBxgCKkAzZmY=".into())
                },
                AssistantMessageEvent::RedactedThinking {
                    data: "EmwKAhgBEgy3va3pzix/LafPsn4aDFIT".into()
                },
                AssistantMessageEvent::TextDelta {
                    text: "Reading.".into()
                },
                AssistantMessageEvent::ToolCallStart {
                    index: 0,
                    id: "toolu_01".into(),
                    name: "read".into()
                },
                AssistantMessageEvent::ToolCallArgsDelta {
                    index: 0,
                    args_fragment: "{\"path\":\"a.rs\"}".into()
                },
                AssistantMessageEvent::ToolCallEnd { index: 0 },
                AssistantMessageEvent::Done {
                    stop_reason: StopReason::Completed
                },
            ]
        );
    }

    /// Calls take dense slots in arrival order whatever their wire
    /// `content_block` index (text at 0, calls at 1 and 2 → slots 0 and 1),
    /// and an `input_json_delta` on a block that is no open tool_use is
    /// dropped — never a call of its own.
    #[test]
    fn pinned_tool_calls_take_dense_slots_after_text() {
        let sse = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_a\",\"name\":\"read\",\"input\":{}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_b\",\"name\":\"list\",\"input\":{}}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let calls: Vec<AssistantMessageEvent> = events(sse.as_bytes())
            .into_iter()
            .map(|e| e.expect("no error"))
            .filter(|e| {
                matches!(
                    e,
                    AssistantMessageEvent::ToolCallStart { .. }
                        | AssistantMessageEvent::ToolCallArgsDelta { .. }
                        | AssistantMessageEvent::ToolCallEnd { .. }
                )
            })
            .collect();
        assert_eq!(
            calls,
            vec![
                AssistantMessageEvent::ToolCallStart {
                    index: 0,
                    id: "toolu_a".into(),
                    name: "read".into()
                },
                AssistantMessageEvent::ToolCallArgsDelta {
                    index: 0,
                    args_fragment: "{}".into()
                },
                AssistantMessageEvent::ToolCallEnd { index: 0 },
                AssistantMessageEvent::ToolCallStart {
                    index: 1,
                    id: "toolu_b".into(),
                    name: "list".into()
                },
                AssistantMessageEvent::ToolCallEnd { index: 1 },
            ]
        );
    }

    /// An unsigned thinking block (the happy-path fixture) still closes —
    /// with no signature — so it can never take a later block's.
    #[test]
    fn pinned_unsigned_thinking_closes_without_a_signature() {
        let ev = events(include_bytes!(
            "../../tests/fixtures/anthropic/happy_path_thinking_text.sse"
        ));
        let ends: Vec<&Option<String>> = ev
            .iter()
            .filter_map(|e| match e {
                Ok(AssistantMessageEvent::ThinkingBlockEnd { signature }) => Some(signature),
                _ => None,
            })
            .collect();
        assert_eq!(ends, vec![&None]);
    }

    /// The replay keeps the FIRST reasoning block in the context's (wire)
    /// order: a redacted block that came first is the one replayed.
    #[test]
    fn pinned_replay_keeps_the_first_reasoning_block_in_wire_order() {
        let messages = vec![
            msg(Role::User, vec![text("go")]),
            msg(
                Role::Assistant,
                vec![
                    ContentBlock::RedactedThinking {
                        data: "opaque".into(),
                    },
                    ContentBlock::Thinking {
                        text: "t".into(),
                        signature: Some("sig".into()),
                    },
                    text("ok"),
                ],
            ),
            msg(Role::User, vec![text("next")]),
        ];
        let body =
            encode_request(&request(&messages, &[]), &AnthropicCompat::default()).expect("encodes");
        assert_eq!(
            body["messages"][1]["content"],
            json!([
                { "type": "redacted_thinking", "data": "opaque" },
                { "type": "text", "text": "ok" }
            ])
        );
    }

    /// A tool_result whose tool_use is no longer in context (a compacted
    /// tail) becomes text after the matching results, its content kept.
    #[test]
    fn pinned_orphan_tool_results_become_text() {
        let result = |id: &str, body: &str| ContentBlock::ToolResult {
            call_id: id.into(),
            ok: true,
            preview: body.into(),
            truncated: false,
        };
        let messages = vec![
            msg(Role::User, vec![result("gone", "OLD"), text("hi")]),
            msg(
                Role::Assistant,
                vec![ContentBlock::ToolUse {
                    id: "a".into(),
                    name: "read".into(),
                    arguments_json: "{}".into(),
                }],
            ),
            msg(Role::User, vec![result("gone2", "OLD2"), result("a", "A")]),
        ];
        let body =
            encode_request(&request(&messages, &[]), &AnthropicCompat::default()).expect("encodes");
        let first = body["messages"][0]["content"].as_array().expect("content");
        assert_eq!(first[0]["type"], "text");
        assert!(first[0]["text"].as_str().expect("text").ends_with("\nOLD"));
        assert_eq!(first[1], json!({ "type": "text", "text": "hi" }));
        let third = body["messages"][2]["content"].as_array().expect("content");
        assert_eq!(third[0]["tool_use_id"], "a");
        assert_eq!(third[1]["type"], "text");
        assert!(third[1]["text"].as_str().expect("text").ends_with("\nOLD2"));
    }

    fn msg(role: Role, content: Vec<ContentBlock>) -> Message {
        Message { role, content }
    }
    fn text(t: &str) -> ContentBlock {
        ContentBlock::Text { text: t.into() }
    }
    fn request<'a>(messages: &'a [Message], tools: &'a [ToolSpec]) -> StreamRequest<'a> {
        StreamRequest {
            model: "local-model",
            messages,
            max_output_tokens: 1024,
            tools,
        }
    }

    /// The whole body, pinned exactly, for a replayed signed turn: system
    /// as text blocks, the signed thinking FIRST in the assistant message
    /// (the adjacent redacted block collapsed away, gjc #4416), unsigned
    /// thinking dropped, the tool_use input as an object, the result first
    /// in the next user message with is_error from `ok`.
    #[test]
    fn pinned_messages_body_for_a_signed_tool_round_trip() {
        let messages = vec![
            msg(Role::System, vec![text("You are a coder.")]),
            msg(Role::User, vec![text("read a.rs")]),
            msg(
                Role::Assistant,
                vec![
                    text("Reading."),
                    ContentBlock::Thinking {
                        text: "Read the file first.".into(),
                        signature: Some("sig".into()),
                    },
                    ContentBlock::RedactedThinking {
                        data: "opaque".into(),
                    },
                    ContentBlock::Thinking {
                        text: "unsigned tail".into(),
                        signature: None,
                    },
                    ContentBlock::ToolUse {
                        id: "toolu_01".into(),
                        name: "read".into(),
                        arguments_json: "{\"path\":\"a.rs\"}".into(),
                    },
                ],
            ),
            msg(
                Role::User,
                vec![
                    text("and?"),
                    ContentBlock::ToolResult {
                        call_id: "toolu_01".into(),
                        ok: false,
                        preview: "no such file".into(),
                        truncated: false,
                    },
                ],
            ),
        ];
        let tools = vec![ToolSpec {
            name: "read".into(),
            description: "Read a file".into(),
            parameters_json: "{\"type\":\"object\"}".into(),
        }];
        let body = encode_request(&request(&messages, &tools), &AnthropicCompat::default())
            .expect("encodes");
        assert_eq!(
            body,
            json!({
                "model": "local-model",
                "max_tokens": 1024,
                "stream": true,
                "system": [{ "type": "text", "text": "You are a coder." }],
                "messages": [
                    { "role": "user", "content": [{ "type": "text", "text": "read a.rs" }] },
                    { "role": "assistant", "content": [
                        { "type": "thinking", "thinking": "Read the file first.", "signature": "sig" },
                        { "type": "text", "text": "Reading." },
                        { "type": "tool_use", "id": "toolu_01", "name": "read", "input": { "path": "a.rs" } }
                    ] },
                    { "role": "user", "content": [
                        { "type": "tool_result", "tool_use_id": "toolu_01", "content": "no such file", "is_error": true },
                        { "type": "text", "text": "and?" }
                    ] }
                ],
                "tools": [{
                    "name": "read",
                    "description": "Read a file",
                    "input_schema": { "type": "object" }
                }]
            })
        );
    }

    /// cache_control and the four tool-choice variants, each moving only
    /// its own fields; the default sends neither.
    #[test]
    fn pinned_cache_control_and_tool_choice_variants() {
        let messages = vec![
            msg(Role::System, vec![text("a"), text("b")]),
            msg(Role::User, vec![text("hi")]),
        ];
        let base =
            encode_request(&request(&messages, &[]), &AnthropicCompat::default()).expect("encodes");
        assert!(base.get("cache_control").is_none());
        assert!(base.get("tool_choice").is_none());
        assert!(base["system"][1].get("cache_control").is_none());

        let cached = encode_request(
            &request(&messages, &[]),
            &AnthropicCompat {
                cache_control: true,
                tool_choice: None,
            },
        )
        .expect("encodes");
        assert_eq!(cached["cache_control"], json!({ "type": "ephemeral" }));
        assert!(
            cached["system"][0].get("cache_control").is_none(),
            "one trailing breakpoint only"
        );
        assert_eq!(
            cached["system"][1]["cache_control"],
            json!({ "type": "ephemeral" })
        );

        for (choice, wire) in [
            (AnthropicToolChoice::Auto, json!({ "type": "auto" })),
            (AnthropicToolChoice::Any, json!({ "type": "any" })),
            (AnthropicToolChoice::None, json!({ "type": "none" })),
            (
                AnthropicToolChoice::Tool("read".into()),
                json!({ "type": "tool", "name": "read" }),
            ),
        ] {
            let body = encode_request(
                &request(&messages, &[]),
                &AnthropicCompat {
                    cache_control: false,
                    tool_choice: Some(choice),
                },
            )
            .expect("encodes");
            assert_eq!(body["tool_choice"], wire);
        }
    }

    /// An unanswered tool_use gets an error tool_result after the answered
    /// ones in the next user message (or a new user message), and a
    /// trailing assistant turn is followed by "Continue.".
    #[test]
    fn pinned_orphan_tool_uses_and_trailing_assistant() {
        let call = |id: &str| ContentBlock::ToolUse {
            id: id.into(),
            name: "read".into(),
            arguments_json: "{}".into(),
        };
        let messages = vec![
            msg(Role::User, vec![text("go")]),
            msg(Role::Assistant, vec![call("a"), call("b")]),
            msg(
                Role::User,
                vec![
                    ContentBlock::ToolResult {
                        call_id: "a".into(),
                        ok: true,
                        preview: "A".into(),
                        truncated: false,
                    },
                    text("more"),
                ],
            ),
            msg(Role::Assistant, vec![call("c")]),
        ];
        let body =
            encode_request(&request(&messages, &[]), &AnthropicCompat::default()).expect("encodes");
        let msgs = body["messages"].as_array().expect("messages");
        assert_eq!(msgs.len(), 5, "{msgs:#?}");
        let second_user = msgs[2]["content"].as_array().expect("content");
        assert_eq!(second_user[0]["tool_use_id"], "a");
        assert_eq!(second_user[1]["tool_use_id"], "b");
        assert_eq!(second_user[1]["is_error"], true);
        assert_eq!(second_user[2]["type"], "text");
        assert_eq!(msgs[4]["role"], "user");
        assert_eq!(msgs[4]["content"][0]["tool_use_id"], "c");
        assert_eq!(
            body["messages"].as_array().expect("m").len(),
            5,
            "the orphan's note is a user turn, so no Continue. is needed"
        );
        let trailing = vec![
            msg(Role::User, vec![text("hi")]),
            msg(Role::Assistant, vec![text("ok")]),
        ];
        let body =
            encode_request(&request(&trailing, &[]), &AnthropicCompat::default()).expect("encodes");
        assert_eq!(
            body["messages"][2],
            json!({ "role": "user", "content": "Continue." })
        );
    }

    /// The typed refusals and the id law.
    #[test]
    fn pinned_messages_encoder_refuses_typed() {
        let bad_args = vec![msg(
            Role::Assistant,
            vec![ContentBlock::ToolUse {
                id: "x".into(),
                name: "read".into(),
                arguments_json: "[1]".into(),
            }],
        )];
        let no_id = vec![msg(
            Role::Assistant,
            vec![ContentBlock::ToolUse {
                id: String::new(),
                name: "read".into(),
                arguments_json: "{}".into(),
            }],
        )];
        let misplaced = vec![msg(
            Role::Assistant,
            vec![ContentBlock::ToolResult {
                call_id: "a".into(),
                ok: true,
                preview: String::new(),
                truncated: false,
            }],
        )];
        for messages in [&bad_args, &no_id, &misplaced] {
            assert!(matches!(
                encode_request(&request(messages, &[]), &AnthropicCompat::default()),
                Err(StreamError::Protocol(_))
            ));
        }
        assert_eq!(wire_tool_id("call+1|item"), "call_1");
        assert_eq!(wire_tool_id(&"x".repeat(80)).len(), 64);
    }

    /// The parser never panics on arbitrary event streams (seeded
    /// xorshift64*, the stream.rs pattern).
    #[test]
    fn pinned_messages_parser_never_panics_on_arbitrary_frames() {
        let mut state = 0xD1B54A32D192ED03u64;
        let mut next = move || {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            state.wrapping_mul(0x2545F4914F6CDD1D)
        };
        let pieces = [
            "event: ",
            "data: ",
            "message_start",
            "content_block_start",
            "content_block_delta",
            "content_block_stop",
            "message_delta",
            "message_stop",
            "{",
            "}",
            "\"type\":",
            "\"index\":",
            "\"delta\":",
            "\"signature_delta\"",
            "\"signature\":",
            "\"thinking\"",
            "\"redacted_thinking\"",
            "\"data\":",
            "\"content_block\":",
            "1",
            "\"s\"",
            ",",
            "\n",
            "\n\n",
        ];
        for _ in 0..5_000 {
            let n = (next() % 40) as usize;
            let body: String = (0..n)
                .map(|_| pieces[(next() as usize) % pieces.len()])
                .collect();
            let bytes = body.into_bytes();
            let cut = if bytes.is_empty() {
                0
            } else {
                (next() as usize) % bytes.len()
            };
            let (a, b) = bytes.split_at(cut);
            let _ = anthropic_stream(Bytes(vec![Ok(a.to_vec()), Ok(b.to_vec())].into_iter()))
                .take(10_000)
                .count();
        }
    }
}
