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

use serde_json::Value;

use crate::events::StopReason;
use crate::protocol::Usage;
use crate::stream::{AssistantMessageEvent, ByteSource, StreamError};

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
        tool_blocks_open: std::collections::BTreeSet::new(),
        output_tokens: 0,
        pending_stop_reason: None,
        envelope_error_reported: false,
        done: false,
    }
}

struct AnthropicStream<S: ByteSource> {
    parser: super::SseParser,
    source: S,
    pending_frames: std::collections::VecDeque<super::SseFrame>,
    pending_events: std::collections::VecDeque<AssistantMessageEvent>,
    saw_message_start: bool,
    saw_message_stop: bool,
    tool_blocks_open: std::collections::BTreeSet<u32>,
    output_tokens: u64,
    /// The stop_reason seen on message_delta — Done waits for message_stop,
    /// so a later cumulative-total delta still lands in the final usage.
    pending_stop_reason: Option<StopReason>,
    envelope_error_reported: bool,
    done: bool,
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
                if block.and_then(|b| b.get("type")).and_then(|t| t.as_str()) == Some("tool_use") {
                    let id = block
                        .and_then(|b| b.get("id"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("");
                    let name = block
                        .and_then(|b| b.get("name"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("");
                    self.tool_blocks_open.insert(index);
                    self.pending_events
                        .push_back(AssistantMessageEvent::ToolCallStart {
                            index,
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
                    Some("input_json_delta") => {
                        let fragment = delta
                            .get("partial_json")
                            .and_then(|x| x.as_str())
                            .unwrap_or("");
                        if !fragment.is_empty() {
                            self.pending_events.push_back(
                                AssistantMessageEvent::ToolCallArgsDelta {
                                    index,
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
                if self.tool_blocks_open.remove(&index) {
                    self.pending_events
                        .push_back(AssistantMessageEvent::ToolCallEnd { index });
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
