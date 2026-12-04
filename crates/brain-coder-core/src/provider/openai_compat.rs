//! The OpenAI-compatible chat-completions adapter (RP1): SSE frames in,
//! provider-neutral events out. The semantics are ported from gjc's
//! `openai-completions.ts` — the usage math is `parseChunkUsage`
//! (:1407-1444) verbatim in intent, the `stream_options.include_usage`
//! assumption (:1208) is the fixture's shape, and tool-call fragments ride
//! the wire's `index` slots into the crate's assembler.
//!
//! The usage law, restated because it is easy to get wrong (three of its
//! four clauses are provider quirks):
//! - `cached_tokens` (top-level, or `prompt_tokens_details`, or DeepSeek's
//!   `prompt_cache_hit_tokens`) is the cache READ;
//! - `prompt_tokens_details.cache_write_tokens` (OpenRouter's shape) is
//!   INCLUDED in `prompt_tokens` — subtract it, or cache writes leak into
//!   input;
//! - `input = max(0, deepseek_cache_miss ?? prompt - cached - cache_write)`;
//! - `completion_tokens` is the total billed output and `reasoning_tokens`
//!   is a SUBSET of it — never added.
//!
//! rp8-replan W4 (the completion stage) adds the request half
//! ([`encode_request`], [`OpenAiCompat`]) and three stream fixes the local
//! engines need, each pinned by a fixture:
//! - reasoning rides the FIRST non-empty of `reasoning_content`,
//!   `reasoning`, `reasoning_text` (gjc :1317-1333; chutes.ai sends two
//!   with the same text, so never both);
//! - a frame carrying `usage` is still read for its choice (llama-server
//!   sends usage, the last delta and `finish_reason` in ONE chunk) and a
//!   frame's delta is read before its `finish_reason`;
//! - the message ends with ONE `Done`: the first `finish_reason` decides
//!   it, and `[DONE]` adds a `Done` only when none came (a `length` stop is
//!   no longer overwritten to `Completed` by the terminator).

use serde_json::{Value, json};

use crate::events::StopReason;
use crate::protocol::{ContentBlock, Message, Role, Usage};
use crate::stream::{AssistantMessageEvent, ByteSource, StreamError, StreamRequest};

/// Translate an OpenAI-compatible byte stream into neutral events.
pub fn openai_stream(
    source: impl ByteSource,
) -> impl Iterator<Item = Result<AssistantMessageEvent, StreamError>> {
    OpenAiStream {
        parser: super::SseParser::new(),
        source,
        pending_frames: std::collections::VecDeque::new(),
        pending_events: std::collections::VecDeque::new(),
        done: false,
        tool_slots_open: std::collections::BTreeSet::new(),
        finished: false,
    }
}

struct OpenAiStream<S: ByteSource> {
    parser: super::SseParser,
    source: S,
    pending_frames: std::collections::VecDeque<super::SseFrame>,
    pending_events: std::collections::VecDeque<AssistantMessageEvent>,
    done: bool,
    tool_slots_open: std::collections::BTreeSet<u32>,
    /// A `Done` has been queued (from the first `finish_reason`); the
    /// terminator then adds none.
    finished: bool,
}

impl<S: ByteSource> Iterator for OpenAiStream<S> {
    type Item = Result<AssistantMessageEvent, StreamError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            // Events already translated come out first, in order.
            if let Some(event) = self.pending_events.pop_front() {
                return Some(Ok(event));
            }
            if self.done {
                return None;
            }
            // Draw one frame: buffered first, then refill from the source.
            let frame = loop {
                if let Some(f) = self.pending_frames.pop_front() {
                    break f;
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
                        return None;
                    }
                }
            };
            // The terminator: every still-open tool slot closes, then the
            // stream ends — the assembler's bytes stay for the loop.
            if frame.data.trim() == "[DONE]" {
                self.done = true;
                let ends: std::collections::BTreeSet<u32> =
                    std::mem::take(&mut self.tool_slots_open);
                for index in ends {
                    self.pending_events
                        .push_back(AssistantMessageEvent::ToolCallEnd { index });
                }
                if !self.finished {
                    self.finished = true;
                    self.pending_events.push_back(AssistantMessageEvent::Done {
                        stop_reason: StopReason::Completed,
                    });
                }
                continue;
            }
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

/// Translate one frame: every event it carries lands on the pending
/// queue in wire order (a frame may batch several tool-call slots —
/// emitting only the first would drop the rest).
impl<S: ByteSource> OpenAiStream<S> {
    /// Translate one frame: every event it carries lands on the pending
    /// queue in wire order (a frame may batch several tool-call slots —
    /// emitting only the first would drop the rest).
    fn translate(&mut self, frame: &super::SseFrame) -> Result<(), StreamError> {
        let v: Value = serde_json::from_str(&frame.data)
            .map_err(|_| StreamError::Protocol("truncated or unparseable frame".into()))?;

        // An error object mid-stream: the upstream refused. The wire's
        // `code` names the failure class for logs; Display stays clean.
        if let Some(err) = v.get("error") {
            let code = err
                .get("code")
                .and_then(|c| c.as_str())
                .unwrap_or("unknown")
                .to_string();
            return Err(StreamError::Upstream(code));
        }

        // The usage (stream_options.include_usage): usually its own chunk
        // with empty choices, but llama-server sends it beside the final
        // delta and finish_reason — so the choice below is still read.
        if let Some(usage) = v.get("usage").filter(|u| !u.is_null()) {
            self.pending_events.push_back(AssistantMessageEvent::Usage {
                usage: parse_chunk_usage(usage),
            });
        }

        let Some(choice) = v
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|c| c.first())
        else {
            return Ok(());
        };

        if let Some(delta) = choice.get("delta") {
            self.translate_delta(delta);
        }

        if let Some(reason) = choice.get("finish_reason").and_then(|r| r.as_str()) {
            // The message's finish reason: every open tool slot closes
            // first, then the ONE Done rides the pending queue in order.
            let ends: std::collections::BTreeSet<u32> = std::mem::take(&mut self.tool_slots_open);
            for index in ends {
                self.pending_events
                    .push_back(AssistantMessageEvent::ToolCallEnd { index });
            }
            if !self.finished {
                self.finished = true;
                self.pending_events.push_back(AssistantMessageEvent::Done {
                    stop_reason: openai_stop_reason(reason),
                });
            }
        }
        Ok(())
    }

    /// One delta's text, reasoning and tool-call fragments, in that order.
    fn translate_delta(&mut self, delta: &Value) {
        // Visible text.
        if let Some(text) = delta
            .get("content")
            .and_then(|c| c.as_str())
            .filter(|t| !t.is_empty())
        {
            self.pending_events
                .push_back(AssistantMessageEvent::TextDelta {
                    text: text.to_string(),
                });
        }

        // Reasoning text: the FIRST non-empty of the three field spellings
        // (llama.cpp `reasoning_content`, others `reasoning` /
        // `reasoning_text`); a server sending two copies is read once.
        if let Some(text) = ["reasoning_content", "reasoning", "reasoning_text"]
            .iter()
            .find_map(|field| {
                delta
                    .get(*field)
                    .and_then(|c| c.as_str())
                    .filter(|t| !t.is_empty())
            })
        {
            self.pending_events
                .push_back(AssistantMessageEvent::ThinkingDelta {
                    text: text.to_string(),
                });
        }

        // Tool-call fragments, per index slot; a frame may batch several.
        if let Some(calls) = delta.get("tool_calls").and_then(|t| t.as_array()) {
            for call in calls {
                let index = call.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as u32;
                let identity = match (
                    call.get("id").and_then(|i| i.as_str()),
                    call.get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(|n| n.as_str()),
                ) {
                    (Some(id), Some(name)) if !id.is_empty() && !name.is_empty() => {
                        Some((id, name))
                    }
                    _ => None,
                };
                // One start per slot per message: a server that repeats the
                // id and name on every chunk opens the call once, and its
                // argument bytes still append below.
                if let Some((id, name)) = identity
                    && self.tool_slots_open.insert(index)
                {
                    self.pending_events
                        .push_back(AssistantMessageEvent::ToolCallStart {
                            index,
                            id: id.to_string(),
                            name: name.to_string(),
                        });
                    // No `continue`: the start frame may carry the first
                    // argument bytes too (llama-server b314 sends `{` there;
                    // rp8-replan S2's recorded streams pin it).
                }
                if let Some(args) = call
                    .get("function")
                    .and_then(|f| f.get("arguments"))
                    .and_then(|a| a.as_str())
                    .filter(|a| !a.is_empty())
                {
                    self.pending_events
                        .push_back(AssistantMessageEvent::ToolCallArgsDelta {
                            index,
                            args_fragment: args.to_string(),
                        });
                }
            }
        }
    }
}

/// The finish_reason → stop-vocabulary mapping, pinned. `Cancelled` never
/// comes from a wire — cancellation is the caller's act (the seam's law).
pub fn openai_stop_reason(finish_reason: &str) -> StopReason {
    match finish_reason {
        "length" => StopReason::Paused,
        "content_filter" => StopReason::Maintenance,
        // "stop" and "tool_calls" both mean the message completed; the
        // loop continues on tool calls, but the MESSAGE ended whole.
        _ => StopReason::Completed,
    }
}

/// `parseChunkUsage` ported (gjc openai-completions.ts:1407-1444): the
/// clauses documented at the module head, in the same precedence.
pub(crate) fn parse_chunk_usage(raw: &Value) -> Usage {
    fn num(v: &Value, key: &str) -> Option<u64> {
        v.get(key).and_then(|x| x.as_u64())
    }
    fn details<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
        v.get(key).filter(|x| !x.is_null())
    }

    let prompt_details = details(raw, "prompt_tokens_details");
    let completion_details = details(raw, "completion_tokens_details");

    let deepseek_hit = num(raw, "prompt_cache_hit_tokens").unwrap_or(0);
    let deepseek_miss = num(raw, "prompt_cache_miss_tokens");

    let cached = num(raw, "cached_tokens")
        .or_else(|| prompt_details.and_then(|d| num(d, "cached_tokens")))
        .unwrap_or(deepseek_hit);

    let cache_write = prompt_details
        .and_then(|d| num(d, "cache_write_tokens"))
        .unwrap_or(0);

    let reasoning = completion_details
        .and_then(|d| num(d, "reasoning_tokens"))
        .unwrap_or(0);

    let prompt = num(raw, "prompt_tokens").unwrap_or(0);
    // DeepSeek's miss counter IS the non-cached input; otherwise subtract
    // the cached and cache-write splits (they ride inside prompt_tokens).
    let input =
        deepseek_miss.unwrap_or_else(|| prompt.saturating_sub(cached).saturating_sub(cache_write));
    let output = num(raw, "completion_tokens").unwrap_or(0);

    Usage {
        input,
        output,
        cache_read: cached,
        cache_write,
        reasoning_output: reasoning,
    }
}

/// Which field carries the output-token cap (gjc `maxTokensField`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaxTokensField {
    /// `max_tokens`: llama-server, vLLM, Ollama's OpenAI layer, mlx-serve,
    /// Mistral, DeepSeek — every local engine.
    MaxTokens,
    /// `max_completion_tokens`: OpenAI's current spelling.
    MaxCompletionTokens,
}

/// The per-endpoint wire quirks the encoder honors (gjc `OpenAICompat`,
/// the subset a local engine needs). The defaults are the local profile:
/// gjc's own default for a host outside its allowlists, except
/// `max_tokens` (every local engine reads it; gjc's unknown-host default
/// `max_completion_tokens` is OpenAI's newer spelling, which older
/// llama-server builds ignore).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenAiCompat {
    pub max_tokens_field: MaxTokensField,
    /// Send system prompts as `developer` (gjc sends it only for reasoning
    /// models on hosts that accept the role).
    pub developer_role: bool,
    /// One message per system prompt (KV-cache friendly) instead of one
    /// joined by a blank line. Strict chat templates (Qwen via vLLM,
    /// MiniMax) reject a second system message, so the default collapses.
    pub multiple_system_messages: bool,
    /// `stream_options.include_usage` (Cerebras rejects it).
    pub usage_in_streaming: bool,
}

impl Default for OpenAiCompat {
    fn default() -> Self {
        Self {
            max_tokens_field: MaxTokensField::MaxTokens,
            developer_role: false,
            multiple_system_messages: false,
            usage_in_streaming: true,
        }
    }
}

/// The wire's tool-call id (gjc `normalizeToolCallId`): a Responses-shaped
/// `call_id|item_id` keeps its call half, sanitized to `[A-Za-z0-9_-]` and
/// at most 40 bytes (OpenAI's limit); any other id passes through.
fn wire_tool_call_id(id: &str) -> String {
    match id.split_once('|') {
        Some((call, _)) => call
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .take(40)
            .collect(),
        None => id.to_string(),
    }
}

/// Encode the request body for `POST {base}/chat/completions` from the
/// port's own words, under `compat`'s quirks. Pure and total: a shape this
/// encoder cannot serialize is a typed refusal.
///
/// Ported from gjc's `buildParams` / `convertMessages` (:1930-1990,
/// :2340-2700), scoped to the local profile. Recorded differences:
/// - thinking blocks are not replayed (the port's `Thinking` carries no
///   field-name signature to replay under — the Responses encoder's law);
/// - an empty tool-call id is refused typed, not replaced by a generated
///   one (gjc hashes one with `Bun.hash`; a generated id here would need a
///   map back to its result, and no wire this crate reads emits one);
/// - a call with no result is paired with an explicit note, right after
///   the assistant's own tool messages (the Responses encoder's repair,
///   gjc :221-264), because chat-completions refuses an orphan call.
pub fn encode_request(
    request: &StreamRequest<'_>,
    compat: &OpenAiCompat,
) -> Result<Value, StreamError> {
    let system_role = if compat.developer_role {
        "developer"
    } else {
        "system"
    };
    let mut systems: Vec<&str> = Vec::new();
    let mut messages: Vec<Value> = Vec::new();
    for message in request.messages {
        match message.role {
            Role::System => {
                for block in &message.content {
                    if let ContentBlock::Text { text } = block
                        && !text.trim().is_empty()
                    {
                        systems.push(text.as_str());
                    }
                }
            }
            Role::User => encode_user(message, &mut messages)?,
            Role::Assistant => encode_assistant(message, &mut messages)?,
        }
    }
    pair_orphan_calls(&mut messages);
    demote_orphan_tool_messages(&mut messages);

    let mut all: Vec<Value> = Vec::new();
    if !systems.is_empty() {
        if compat.multiple_system_messages {
            for system in &systems {
                all.push(json!({ "role": system_role, "content": system }));
            }
        } else {
            all.push(json!({ "role": system_role, "content": systems.join("\n\n") }));
        }
    }
    all.extend(messages);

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
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": parameters,
                },
            }))
        })
        .collect::<Result<Vec<Value>, StreamError>>()?;

    let mut body = json!({
        "model": request.model,
        "messages": all,
        "stream": true,
    });
    if compat.usage_in_streaming {
        body["stream_options"] = json!({ "include_usage": true });
    }
    let cap_field = match compat.max_tokens_field {
        MaxTokensField::MaxTokens => "max_tokens",
        MaxTokensField::MaxCompletionTokens => "max_completion_tokens",
    };
    body[cap_field] = json!(request.max_output_tokens);
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    Ok(body)
}

/// A user message: its tool results first, contiguous (each a `tool`
/// message), then its own non-blank text as content parts.
fn encode_user(message: &Message, out: &mut Vec<Value>) -> Result<(), StreamError> {
    for block in &message.content {
        if let ContentBlock::ToolResult {
            call_id, preview, ..
        } = block
        {
            let id = wire_tool_call_id(call_id);
            if id.is_empty() {
                return Err(StreamError::Protocol(
                    "a tool result names no call id".into(),
                ));
            }
            out.push(json!({ "role": "tool", "tool_call_id": id, "content": preview }));
        }
    }
    let parts: Vec<Value> = message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } if !text.trim().is_empty() => {
                Some(json!({ "type": "text", "text": text }))
            }
            _ => None,
        })
        .collect();
    if !parts.is_empty() {
        out.push(json!({ "role": "user", "content": parts }));
    }
    Ok(())
}

/// An assistant message: non-blank text joined into ONE string (gjc: an
/// array is mirrored back literally by some backends), tool calls as
/// `tool_calls`; skipped when it carries neither.
fn encode_assistant(message: &Message, out: &mut Vec<Value>) -> Result<(), StreamError> {
    let mut text = String::new();
    let mut calls: Vec<Value> = Vec::new();
    for block in &message.content {
        match block {
            ContentBlock::Text { text: t } if !t.trim().is_empty() => text.push_str(t),
            // Reasoning is not replayed on this wire; Anthropic's redacted
            // blocks belong to the wire that produced them.
            ContentBlock::Text { .. }
            | ContentBlock::Thinking { .. }
            | ContentBlock::RedactedThinking { .. } => {}
            ContentBlock::ToolUse {
                id,
                name,
                arguments_json,
            } => {
                let id = wire_tool_call_id(id);
                if id.trim().is_empty() {
                    return Err(StreamError::Protocol("a tool call names no id".into()));
                }
                let arguments = super::replay_arguments_text(arguments_json)?;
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
    let mut msg = json!({
        "role": "assistant",
        "content": if text.is_empty() { Value::Null } else { json!(text) },
    });
    if !calls.is_empty() {
        msg["tool_calls"] = Value::Array(calls);
    }
    out.push(msg);
    Ok(())
}

/// A `tool` message must answer a call of the assistant message right
/// before its run; one whose call is gone (a compacted-away request) is
/// refused by the wire, so it becomes a user text message, content kept.
pub(super) fn demote_orphan_tool_messages(messages: &mut [Value]) {
    let mut open: Vec<String> = Vec::new();
    for message in messages.iter_mut() {
        match message.get("role").and_then(Value::as_str) {
            Some("tool") => {
                let id = message
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !open.iter().any(|o| o == id) {
                    let body = message
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    *message = json!({
                        "role": "user",
                        "content": [{
                            "type": "text",
                            "text": format!("(the result of an earlier tool call whose request is no longer in context)\n{body}"),
                        }],
                    });
                    open.clear();
                }
            }
            _ => {
                open = message
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .map(|calls| {
                        calls
                            .iter()
                            .filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
            }
        }
    }
}

/// Every assistant tool call must be answered by a `tool` message before
/// the next non-tool message; a missing answer gets an explicit note,
/// placed after the answers that did arrive.
pub(super) fn pair_orphan_calls(messages: &mut Vec<Value>) {
    let mut i = 0;
    while i < messages.len() {
        let open: Vec<String> = messages[i]
            .get("tool_calls")
            .and_then(Value::as_array)
            .map(|calls| {
                calls
                    .iter()
                    .filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        i += 1;
        if open.is_empty() {
            continue;
        }
        let mut answered: Vec<String> = Vec::new();
        while i < messages.len() && messages[i].get("role").and_then(Value::as_str) == Some("tool")
        {
            if let Some(id) = messages[i].get("tool_call_id").and_then(Value::as_str) {
                answered.push(id.to_string());
            }
            i += 1;
        }
        for id in open.iter().filter(|id| !answered.contains(id)) {
            messages.insert(
                i,
                json!({
                    "role": "tool",
                    "tool_call_id": id,
                    "content": "(no tool result was recorded for this call)",
                }),
            );
            i += 1;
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
        openai_stream(Bytes(vec![Ok(bytes.to_vec())].into_iter())).collect()
    }
    fn dones(events: &[Result<AssistantMessageEvent, StreamError>]) -> Vec<StopReason> {
        events
            .iter()
            .filter_map(|e| match e {
                Ok(AssistantMessageEvent::Done { stop_reason }) => Some(*stop_reason),
                _ => None,
            })
            .collect()
    }
    fn text_of(events: &[Result<AssistantMessageEvent, StreamError>], thinking: bool) -> String {
        events
            .iter()
            .filter_map(|e| match (e, thinking) {
                (Ok(AssistantMessageEvent::TextDelta { text }), false)
                | (Ok(AssistantMessageEvent::ThinkingDelta { text }), true) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// llama-server's final chunk: the last delta, `finish_reason` and the
    /// usage in ONE frame. The delta's text survives, the usage is read,
    /// and the `length` stop is the ONE Done — the terminator does not
    /// overwrite it to Completed (the pre-W4 parser lost all three).
    #[test]
    fn pinned_llama_server_final_chunk_keeps_text_usage_and_the_length_stop() {
        let ev = events(include_bytes!(
            "../../tests/fixtures/openai/llama_server_final_chunk.sse"
        ));
        assert!(ev.iter().all(Result::is_ok), "{ev:?}");
        assert_eq!(text_of(&ev, true), "Count the words.");
        assert_eq!(text_of(&ev, false), "One two three");
        let usage: Vec<Usage> = ev
            .iter()
            .filter_map(|e| match e {
                Ok(AssistantMessageEvent::Usage { usage }) => Some(*usage),
                _ => None,
            })
            .collect();
        assert_eq!(
            usage,
            vec![Usage {
                input: 31,
                output: 12,
                cache_read: 0,
                cache_write: 0,
                reasoning_output: 0,
            }]
        );
        assert_eq!(dones(&ev), vec![StopReason::Paused]);
        assert!(
            matches!(ev.last(), Some(Ok(AssistantMessageEvent::Done { .. }))),
            "the Done is the last event"
        );
    }

    /// The reasoning field law: the first non-empty of reasoning_content,
    /// reasoning, reasoning_text — a duplicated pair is read once.
    #[test]
    fn pinned_reasoning_rides_the_first_non_empty_field_once() {
        let ev = events(include_bytes!(
            "../../tests/fixtures/openai/reasoning_field_variants.sse"
        ));
        assert!(ev.iter().all(Result::is_ok), "{ev:?}");
        assert_eq!(text_of(&ev, true), "first second third");
        assert_eq!(text_of(&ev, false), "Answer.");
        assert_eq!(dones(&ev), vec![StopReason::Completed]);
    }

    /// The pre-existing golden fixture (finish_reason, then a usage-only
    /// chunk, then [DONE]) now yields ONE Done, still Completed.
    #[test]
    fn pinned_one_done_per_message_on_the_golden_fixture() {
        let ev = events(include_bytes!(
            "../../tests/fixtures/openai/plain_text_with_usage.sse"
        ));
        assert_eq!(dones(&ev), vec![StopReason::Completed]);
        let ev =
            events(b"data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\ndata: [DONE]\n\n");
        assert_eq!(
            dones(&ev),
            vec![StopReason::Completed],
            "no finish_reason: the terminator supplies the one Done"
        );
    }

    /// Every tool call a stream yields, assembled: (name, arguments or the
    /// assembler's refusal), plus the stream's Done reasons.
    #[allow(clippy::type_complexity)]
    fn assembled_calls(bytes: &[u8]) -> (Vec<(String, Result<String, String>)>, Vec<StopReason>) {
        use crate::stream::ToolArgsAssembler;
        let ev = events(bytes);
        assert!(ev.iter().all(Result::is_ok), "{ev:?}");
        let mut assembler = ToolArgsAssembler::default();
        let mut started = Vec::new();
        for e in ev.iter().flatten() {
            match e {
                AssistantMessageEvent::ToolCallStart { index, id, name } => {
                    assembler.start(*index, id, name);
                    started.push((*index, name.clone()));
                }
                AssistantMessageEvent::ToolCallArgsDelta {
                    index,
                    args_fragment,
                } => assembler.push(*index, args_fragment),
                _ => {}
            }
        }
        let calls = started
            .into_iter()
            .map(|(index, name)| {
                let args = assembler.finish(index).map_err(|e| format!("{e:?}"));
                (name, args)
            })
            .collect();
        (calls, dones(&ev))
    }

    /// rp8-replan S2, RECORDED traffic (the fixtures' own headers name the
    /// date, the server build and the model digest): llama-server b314
    /// sends the first argument byte (`{`) on the SAME frame as the call's
    /// id and name. The parser used to stop reading that frame after the
    /// start event, so every call reached the loop without its opening
    /// brace and was refused as invalid JSON. Both recorded streams now
    /// assemble to the model's exact arguments.
    #[test]
    fn pinned_recorded_llama_server_calls_keep_the_start_frame_arguments() {
        let (calls, stops) = assembled_calls(include_bytes!(
            "../../tests/fixtures/openai/recorded/rp8_s2_qwen35_9b_read.sse"
        ));
        assert_eq!(
            calls,
            vec![(
                "read".to_string(),
                Ok(r#"{"path":"README.md"}"#.to_string())
            )]
        );
        assert_eq!(stops, vec![StopReason::Completed]);

        let (calls, stops) = assembled_calls(include_bytes!(
            "../../tests/fixtures/openai/recorded/rp8_s2_qwen35_9b_edit.sse"
        ));
        assert_eq!(
            calls,
            vec![(
                "edit".to_string(),
                Ok(r#"{"new_string":"beta","old_string":"alpha","path":"notes.txt"}"#.to_string())
            )]
        );
        assert_eq!(stops, vec![StopReason::Completed]);
    }

    /// The same law on a hand-made frame: arguments riding the start frame
    /// are kept, and later fragments append to them.
    #[test]
    fn pinned_start_frame_arguments_are_not_dropped() {
        let (calls, _) = assembled_calls(
            b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"pa\"}}]}}]}\n\n\
              data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"th\\\":\\\"a\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n\
              data: [DONE]\n\n",
        );
        assert_eq!(
            calls,
            vec![("read".to_string(), Ok(r#"{"path":"a"}"#.to_string()))]
        );
    }

    /// A server that repeats the call's id and name on EVERY chunk opens
    /// the call once: one start event, and every fragment appends.
    #[test]
    fn pinned_a_repeated_identity_opens_the_call_once() {
        let frame = |args: &str| {
            format!(
                "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"c1\",\"function\":{{\"name\":\"read\",\"arguments\":{}}}}}]}}}}]}}\n\n",
                serde_json::to_string(args).expect("a string serializes")
            )
        };
        let body = format!(
            "{}{}{}data: [DONE]\n\n",
            frame("{\"pa"),
            frame("th\":"),
            frame("\"a\"}")
        );
        let starts = events(body.as_bytes())
            .iter()
            .filter(|e| matches!(e, Ok(AssistantMessageEvent::ToolCallStart { .. })))
            .count();
        assert_eq!(starts, 1);
        let (calls, _) = assembled_calls(body.as_bytes());
        assert_eq!(
            calls,
            vec![("read".to_string(), Ok(r#"{"path":"a"}"#.to_string()))]
        );
    }

    /// The parser never panics on arbitrary frames — seeded xorshift64*
    /// over a JSON-ish alphabet, split at random points (the stream.rs
    /// assembler-fuzz pattern; no proptest in the crates workspace).
    #[test]
    fn pinned_completions_parser_never_panics_on_arbitrary_frames() {
        let mut state = 0x9E3779B97F4A7C15u64;
        let mut next = move || {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            state.wrapping_mul(0x2545F4914F6CDD1D)
        };
        let pieces = [
            "data: ",
            "{",
            "}",
            "[",
            "]",
            "\"choices\":",
            "\"delta\":",
            "\"content\":",
            "\"reasoning\":",
            "\"tool_calls\":",
            "\"index\":",
            "\"finish_reason\":",
            "\"usage\":",
            "\"length\"",
            "\"x\"",
            "0",
            "7",
            ",",
            ":",
            "\n",
            "\n\n",
            "[DONE]",
            "null",
            "\"error\":",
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
            let chunks = vec![Ok(a.to_vec()), Ok(b.to_vec())];
            let _ = openai_stream(Bytes(chunks.into_iter())).count();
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
    fn request<'a>(messages: &'a [Message], tools: &'a [ToolSpec]) -> StreamRequest<'a> {
        StreamRequest {
            model: "qwen3.5-9b",
            messages,
            max_output_tokens: 512,
            tools,
        }
    }

    /// The whole body, pinned exactly, for one tool round trip under the
    /// local defaults: one collapsed system message, the cap as max_tokens,
    /// include_usage, tools in the function shape, the assistant's text
    /// joined to a string, the Responses-shaped id cut to its call half,
    /// and the tool message before the next user text.
    #[test]
    fn pinned_completions_body_for_a_tool_round_trip() {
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
                        id: "call_1|fc_abc".into(),
                        name: "read".into(),
                        arguments_json: "{\"path\":\"a.rs\"}".into(),
                    },
                ],
            },
            Message {
                role: Role::User,
                content: vec![
                    ContentBlock::ToolResult {
                        call_id: "call_1|fc_abc".into(),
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
        let tools = vec![ToolSpec {
            name: "read".into(),
            description: "Read a file".into(),
            parameters_json: "{\"type\":\"object\"}".into(),
        }];
        let body =
            encode_request(&request(&messages, &tools), &OpenAiCompat::default()).expect("encodes");
        assert_eq!(
            body,
            json!({
                "model": "qwen3.5-9b",
                "stream": true,
                "stream_options": { "include_usage": true },
                "max_tokens": 512,
                "messages": [
                    { "role": "system", "content": "You are a coder.\n\nBe brief." },
                    { "role": "user", "content": [{ "type": "text", "text": "read a.rs" }] },
                    {
                        "role": "assistant",
                        "content": "Reading.",
                        "tool_calls": [{
                            "id": "call_1",
                            "type": "function",
                            "function": { "name": "read", "arguments": "{\"path\":\"a.rs\"}" }
                        }]
                    },
                    { "role": "tool", "tool_call_id": "call_1", "content": "fn main() {}" },
                    { "role": "user", "content": [{ "type": "text", "text": "and then?" }] }
                ],
                "tools": [{
                    "type": "function",
                    "function": {
                        "name": "read",
                        "description": "Read a file",
                        "parameters": { "type": "object" }
                    }
                }]
            })
        );
    }

    /// The compat flags each move exactly their own field.
    #[test]
    fn pinned_compat_flags_move_only_their_field() {
        let messages = vec![system("a"), system("b"), user("hi")];
        let base =
            encode_request(&request(&messages, &[]), &OpenAiCompat::default()).expect("encodes");
        let openai = encode_request(
            &request(&messages, &[]),
            &OpenAiCompat {
                max_tokens_field: MaxTokensField::MaxCompletionTokens,
                developer_role: true,
                multiple_system_messages: true,
                usage_in_streaming: false,
            },
        )
        .expect("encodes");
        assert_eq!(base["max_tokens"], 512);
        assert!(base.get("max_completion_tokens").is_none());
        assert_eq!(openai["max_completion_tokens"], 512);
        assert!(openai.get("max_tokens").is_none());
        assert!(openai.get("stream_options").is_none());
        assert_eq!(
            openai["messages"],
            json!([
                { "role": "developer", "content": "a" },
                { "role": "developer", "content": "b" },
                { "role": "user", "content": [{ "type": "text", "text": "hi" }] }
            ])
        );
        assert_eq!(
            base["messages"][0],
            json!({ "role": "system", "content": "a\n\nb" })
        );
    }

    /// An unanswered call is paired with an explicit note after the
    /// answers that did arrive; a tool-only assistant turn has null content;
    /// an empty or text-less turn is skipped.
    #[test]
    fn pinned_orphan_calls_are_paired_and_empty_turns_skipped() {
        let call = |id: &str| ContentBlock::ToolUse {
            id: id.into(),
            name: "read".into(),
            arguments_json: "{}".into(),
        };
        let messages = vec![
            user("go"),
            Message {
                role: Role::Assistant,
                content: vec![call("a"), call("b")],
            },
            Message {
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    call_id: "a".into(),
                    ok: true,
                    preview: "A".into(),
                    truncated: false,
                }],
            },
            Message {
                role: Role::Assistant,
                content: vec![ContentBlock::Text { text: "  ".into() }],
            },
            user("next"),
        ];
        let body =
            encode_request(&request(&messages, &[]), &OpenAiCompat::default()).expect("encodes");
        let msgs = body["messages"].as_array().expect("messages");
        assert_eq!(msgs.len(), 5, "{msgs:#?}");
        assert_eq!(msgs[1]["content"], Value::Null);
        assert_eq!(
            msgs[2],
            json!({ "role": "tool", "tool_call_id": "a", "content": "A" })
        );
        assert_eq!(
            msgs[3],
            json!({
                "role": "tool",
                "tool_call_id": "b",
                "content": "(no tool result was recorded for this call)"
            })
        );
        assert_eq!(msgs[4]["role"], "user");
    }

    /// A tool message whose call is no longer in context becomes user text,
    /// content kept; answered ones stay tool messages.
    #[test]
    fn pinned_orphan_tool_messages_become_user_text() {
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
                content: vec![ContentBlock::ToolUse {
                    id: "a".into(),
                    name: "read".into(),
                    arguments_json: "{}".into(),
                }],
            },
            Message {
                role: Role::User,
                content: vec![result("a", "A")],
            },
        ];
        let body =
            encode_request(&request(&messages, &[]), &OpenAiCompat::default()).expect("encodes");
        let msgs = body["messages"].as_array().expect("messages");
        assert_eq!(msgs[0]["role"], "user");
        assert!(
            msgs[0]["content"][0]["text"]
                .as_str()
                .expect("text")
                .ends_with("\nOLD")
        );
        assert_eq!(
            msgs[2],
            json!({ "role": "tool", "tool_call_id": "a", "content": "A" })
        );
    }

    /// The typed refusals: an empty call id, a tool result on an assistant
    /// message, a schema that is not a JSON object.
    #[test]
    fn pinned_completions_encoder_refuses_typed() {
        let bad_call = vec![Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: String::new(),
                name: "read".into(),
                arguments_json: "{}".into(),
            }],
        }];
        let misplaced = vec![Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolResult {
                call_id: "a".into(),
                ok: true,
                preview: String::new(),
                truncated: false,
            }],
        }];
        let empty_result = vec![Message {
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                call_id: "|x".into(),
                ok: true,
                preview: String::new(),
                truncated: false,
            }],
        }];
        for messages in [&bad_call, &misplaced, &empty_result] {
            assert!(matches!(
                encode_request(&request(messages, &[]), &OpenAiCompat::default()),
                Err(StreamError::Protocol(_))
            ));
        }
        for schema in ["not json", "[1]"] {
            let tools = vec![ToolSpec {
                name: "t".into(),
                description: String::new(),
                parameters_json: schema.into(),
            }];
            assert!(matches!(
                encode_request(&request(&[], &tools), &OpenAiCompat::default()),
                Err(StreamError::Protocol(_))
            ));
        }
        assert_eq!(wire_tool_call_id("c+1/x|item"), "c_1_x");
        assert_eq!(
            wire_tool_call_id(&format!("{}|i", "a".repeat(60))).len(),
            40
        );
        assert_eq!(wire_tool_call_id("plain+id"), "plain+id");
    }
}
