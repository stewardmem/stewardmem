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

use serde_json::Value;

use crate::events::StopReason;
use crate::protocol::Usage;
use crate::stream::{AssistantMessageEvent, ByteSource, StreamError};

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
    }
}

struct OpenAiStream<S: ByteSource> {
    parser: super::SseParser,
    source: S,
    pending_frames: std::collections::VecDeque<super::SseFrame>,
    pending_events: std::collections::VecDeque<AssistantMessageEvent>,
    done: bool,
    tool_slots_open: std::collections::BTreeSet<u32>,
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
                self.pending_events.push_back(AssistantMessageEvent::Done {
                    stop_reason: StopReason::Completed,
                });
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

        // The usage chunk (stream_options.include_usage): choices is empty
        // and `usage` carries the totals.
        if let Some(usage) = v.get("usage").filter(|u| !u.is_null()) {
            self.pending_events.push_back(AssistantMessageEvent::Usage {
                usage: parse_chunk_usage(usage),
            });
            return Ok(());
        }

        let Some(choice) = v
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|c| c.first())
        else {
            return Ok(());
        };

        if let Some(reason) = choice.get("finish_reason").and_then(|r| r.as_str()) {
            // The message's finish reason: every open tool slot closes
            // first, then the Done rides the pending queue in order.
            let ends: std::collections::BTreeSet<u32> = std::mem::take(&mut self.tool_slots_open);
            for index in ends {
                self.pending_events
                    .push_back(AssistantMessageEvent::ToolCallEnd { index });
            }
            self.pending_events.push_back(AssistantMessageEvent::Done {
                stop_reason: openai_stop_reason(reason),
            });
            return Ok(());
        }

        let Some(delta) = choice.get("delta") else {
            return Ok(());
        };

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

        // Reasoning text (the wire's `reasoning_content` family).
        if let Some(text) = delta
            .get("reasoning_content")
            .and_then(|c| c.as_str())
            .filter(|t| !t.is_empty())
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
                if let Some((id, name)) = identity {
                    self.tool_slots_open.insert(index);
                    self.pending_events
                        .push_back(AssistantMessageEvent::ToolCallStart {
                            index,
                            id: id.to_string(),
                            name: name.to_string(),
                        });
                    continue;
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

        Ok(())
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
