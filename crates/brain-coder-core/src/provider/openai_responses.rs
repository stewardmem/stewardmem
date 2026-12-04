//! The OpenAI Responses adapter (the wire-port round, stage 1): SSE of
//! typed events in, provider-neutral events out — plus the request encoder,
//! the crate's pure half of `POST {base}/responses`. Semantics ported from
//! gjc's `openai-responses-shared.ts` (`processResponsesStream`
//! :509-1113, `populateResponsesUsageFromResponse` :1363-1398,
//! `mapOpenAIResponsesStopReason` :1230-1247) and `openai-responses.ts`
//! `buildParams` (:659-762) / `convertResponsesAssistantMessage`
//! (:301-375).
//!
//! The laws this adapter keeps, and where they come from:
//! - **The terminal-event law**: a stream that ends without
//!   `response.completed` / `response.incomplete` is a protocol error —
//!   never a quiet end (gjc :1130-1141).
//! - **Canonical arguments, emitted once**: tool arguments reach the
//!   assembler only at the item's terminal event, in gjc's precedence
//!   (terminal `arguments`, then streamed deltas, then the `added`
//!   snapshot — :945-962). The crate's assembler APPENDS, so a `done`
//!   that replaces could not be expressed by forwarding deltas eagerly;
//!   and nothing downstream consumes argument fragments before the call
//!   closes (the event vocabulary has no args event), so nothing is lost.
//! - **Identity resolution**: deltas are attributed by `item_id`, then
//!   `call_id`, then `output_index`, then (only where gjc allows it) the
//!   most recent item — with gjc's ambiguity rule: a duplicate `call_id`
//!   or an id/call_id collision fails the call closed (:556-644).
//! - **A cut-off call never executes**: a tool item still open at the
//!   terminal event hands the assembler its partial bytes; invalid JSON
//!   is the assembler's typed error (gjc's `flagTruncatedToolCalls`).
//!
//! Deliberately NOT ported (recorded, not forgotten): the vendor
//! fingerprint header sets (Copilot, DashScope, claude-cli), Harmony
//! control-token neutralization, strict-schema adaptation, freeform custom
//! tools' grammar, and reasoning-item replay (the port's `Thinking` block
//! carries no signature yet — completion stage).

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::events::StopReason;
use crate::protocol::{ContentBlock, Message, Role, Usage};
use crate::stream::{AssistantMessageEvent, ByteSource, StreamError, StreamRequest};

/// Translate an OpenAI Responses byte stream into neutral events.
pub fn openai_responses_stream(
    source: impl ByteSource,
) -> impl Iterator<Item = Result<AssistantMessageEvent, StreamError>> {
    ResponsesStream {
        parser: super::SseParser::new(),
        source,
        pending_frames: std::collections::VecDeque::new(),
        pending_events: std::collections::VecDeque::new(),
        items: Items::default(),
        next_slot: 0,
        terminal_seen: false,
        done: false,
    }
}

struct ResponsesStream<S: ByteSource> {
    parser: super::SseParser,
    source: S,
    pending_frames: std::collections::VecDeque<super::SseFrame>,
    pending_events: std::collections::VecDeque<AssistantMessageEvent>,
    items: Items,
    /// The crate's slot index for the next tool call — sequential, so two
    /// calls can never share a slot (gjc flags a shared `output_index` as
    /// a relay defect; the crate simply never keys on it for identity).
    next_slot: u32,
    terminal_seen: bool,
    done: bool,
}

impl<S: ByteSource> Iterator for ResponsesStream<S> {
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
                        // The terminal-event law.
                        if !self.terminal_seen {
                            return Some(Err(StreamError::Protocol(
                                "stream ended before a terminal response event".into(),
                            )));
                        }
                        return None;
                    }
                }
            };
            match self.translate(&frame.data) {
                Ok(()) => continue,
                Err(e) => {
                    self.done = true;
                    return Some(Err(e));
                }
            }
        }
    }
}

/// What one streamed output item is, to this adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Reasoning,
    Text,
    Tool,
}

/// One live output item. Dropped (made absent) at its terminal event.
#[derive(Debug)]
struct Entry {
    kind: Kind,
    /// The crate's slot index (Tool only).
    slot: u32,
    /// `custom_tool_call`: a raw string input wrapped as `{input}` rather
    /// than JSON arguments.
    custom: bool,
    /// Summary parts opened on this reasoning item.
    summary_parts: u32,
    /// The text streamed so far — thinking for Reasoning, visible text
    /// for Text. Lets a terminal-only item (a relay that sends no deltas)
    /// still deliver its content exactly once.
    streamed_text: String,
    /// Argument sources, in gjc's precedence: the terminal item's
    /// (filled at `output_item.done`), `function_call_arguments.done`,
    /// the streamed deltas, the `added` snapshot.
    streamed_args: String,
    done_args: String,
    added_args: String,
    /// An id/call_id collision or a duplicate call_id: the call fails
    /// closed rather than executing mis-attributed arguments.
    ambiguous: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fallback {
    /// Tool events with an explicit but unmatched key are ignored.
    Never,
    /// Only when BOTH item id and a finite output index are absent.
    NoKey,
    /// Reasoning/text continuation events may target the open block.
    Always,
}

/// The entry table: items addressed by stable item id, by call id, and by
/// positional index, with the most-recently-added item as last resort.
#[derive(Debug, Default)]
struct Items {
    entries: Vec<Option<Entry>>,
    keys: HashMap<String, usize>,
    last: Option<usize>,
    seq: usize,
}

impl Items {
    fn id_key(id: &str) -> String {
        format!("id:{id}")
    }
    fn call_key(id: &str) -> String {
        format!("call:{id}")
    }
    fn idx_key(n: u64) -> String {
        format!("idx:{n}")
    }

    /// gjc's `resolveEntry` (:556-591). Marks both sides of an id/call_id
    /// collision ambiguous and resolves to nothing.
    fn resolve(
        &mut self,
        item_id: Option<&str>,
        output_index: Option<u64>,
        fallback: Fallback,
    ) -> Option<usize> {
        if let Some(id) = item_id.filter(|i| !i.is_empty()) {
            let by_id = self.keys.get(&Self::id_key(id)).copied();
            let by_call = self.keys.get(&Self::call_key(id)).copied();
            if let (Some(a), Some(b)) = (by_id, by_call)
                && a != b
            {
                for side in [a, b] {
                    if let Some(entry) = self.entries[side].as_mut() {
                        entry.ambiguous = true;
                    }
                }
                return None;
            }
            if let Some(found) = by_id.or(by_call) {
                return Some(found);
            }
        }
        if let Some(found) = output_index.and_then(|n| self.keys.get(&Self::idx_key(n)).copied()) {
            return Some(found);
        }
        let has_explicit_key = item_id.is_some() || output_index.is_some();
        let allow_last =
            fallback == Fallback::Always || (fallback == Fallback::NoKey && !has_explicit_key);
        if allow_last { self.last } else { None }
    }

    /// gjc's `registerEntry` (:592-644): the stable item id is the primary
    /// key, the positional index an alias only the first occupant claims,
    /// the call id an alias a duplicate poisons.
    #[allow(clippy::too_many_arguments)]
    fn register(
        &mut self,
        kind: Kind,
        slot: u32,
        custom: bool,
        item_id: Option<&str>,
        call_id: Option<&str>,
        output_index: Option<u64>,
        added_args: &str,
    ) -> usize {
        let index = self.entries.len();
        self.entries.push(Some(Entry {
            kind,
            slot,
            custom,
            summary_parts: 0,
            streamed_text: String::new(),
            streamed_args: String::new(),
            done_args: String::new(),
            added_args: added_args.to_string(),
            ambiguous: false,
        }));
        let key = match item_id.filter(|i| !i.is_empty()) {
            Some(id) => Self::id_key(id),
            None => match output_index {
                Some(n) => Self::idx_key(n),
                None => {
                    let key = format!("seq:{}", self.seq);
                    self.seq += 1;
                    key
                }
            },
        };
        self.keys.insert(key, index);
        if let Some(n) = output_index {
            // The index alias: only when no other entry holds it.
            self.keys.entry(Self::idx_key(n)).or_insert(index);
        }
        if let Some(call) = call_id.filter(|c| !c.is_empty()) {
            let call_k = Self::call_key(call);
            match self.keys.get(&call_k).copied() {
                // A duplicate call_id in one response: both fail closed.
                Some(existing) => {
                    for side in [existing, index] {
                        if let Some(entry) = self.entries[side].as_mut() {
                            entry.ambiguous = true;
                        }
                    }
                }
                None => {
                    self.keys.insert(call_k, index);
                }
            }
        }
        // An id that equals another item's call_id makes id-based
        // resolution ambiguous for anything keyed on that shared string.
        if let Some(other) = item_id
            .filter(|i| !i.is_empty())
            .and_then(|id| self.keys.get(&Self::call_key(id)).copied())
            && other != index
        {
            for side in [other, index] {
                if let Some(entry) = self.entries[side].as_mut() {
                    entry.ambiguous = true;
                }
            }
        }
        self.last = Some(index);
        index
    }

    /// gjc's `dropEntry` (:645-657): every alias pointing at the item goes
    /// with it, and it can no longer be resolved.
    fn drop(&mut self, item_id: Option<&str>, output_index: Option<u64>, call_id: Option<&str>) {
        let found = item_id
            .filter(|i| !i.is_empty())
            .and_then(|id| {
                self.keys
                    .get(&Self::id_key(id))
                    .or_else(|| self.keys.get(&Self::call_key(id)))
            })
            .or_else(|| {
                call_id
                    .filter(|c| !c.is_empty())
                    .and_then(|c| self.keys.get(&Self::call_key(c)))
            })
            .or_else(|| output_index.and_then(|n| self.keys.get(&Self::idx_key(n))))
            .copied();
        let Some(index) = found else {
            return;
        };
        self.entries[index] = None;
        self.keys.retain(|_, v| *v != index);
        if self.last == Some(index) {
            self.last = None;
        }
    }

    fn get(&self, index: usize) -> Option<&Entry> {
        self.entries.get(index).and_then(|e| e.as_ref())
    }
}

/// str helpers over untrusted JSON: a string field, a u64 field.
fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(|x| x.as_str())
}
fn index_field(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(|x| x.as_u64())
}

/// gjc's `encodeResponsesToolCallId` (:93-96): `call_id|item_id`, so the
/// item id survives the round trip inside the crate's opaque call id.
/// Without an item id the call id stands alone (gjc synthesizes a
/// `fc_<hash>` there; the crate's history needs no such placeholder).
pub(crate) fn encode_tool_call_id(call_id: &str, item_id: Option<&str>) -> String {
    match item_id.filter(|i| !i.is_empty()) {
        Some(item) => format!("{call_id}|{item}"),
        None => call_id.to_string(),
    }
}

/// The inverse: the wire `call_id` out of an encoded call id.
pub(crate) fn wire_call_id(encoded: &str) -> &str {
    encoded.split('|').next().unwrap_or(encoded)
}

impl<S: ByteSource> ResponsesStream<S> {
    fn push(&mut self, event: AssistantMessageEvent) {
        self.pending_events.push_back(event);
    }

    fn translate(&mut self, data: &str) -> Result<(), StreamError> {
        let v: Value = serde_json::from_str(data)
            .map_err(|_| StreamError::Protocol("truncated or unparseable frame".into()))?;
        let event_type = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match event_type {
            "response.created" | "response.in_progress" => Ok(()),
            "response.output_item.added" => self.on_item_added(&v),
            "response.reasoning_summary_part.added" => {
                if let Some(i) = self.resolve(&v, Fallback::Always) {
                    // Parts are paragraph-separated: the break belongs
                    // BETWEEN parts, so a finished summary carries no
                    // trailing blank line. gjc appends it after every
                    // part.done (:734-747); the port defers it to the
                    // next part's start.
                    let mut separated = false;
                    if let Some(entry) = self.items.entries[i].as_mut()
                        && entry.kind == Kind::Reasoning
                    {
                        entry.summary_parts += 1;
                        separated = entry.summary_parts > 1;
                    }
                    if separated {
                        self.append_thinking(i, "\n\n")?;
                    }
                }
                Ok(())
            }
            "response.reasoning_summary_text.delta" => {
                let delta = str_field(&v, "delta").unwrap_or("");
                if let Some(i) = self.resolve(&v, Fallback::Always) {
                    self.append_thinking(i, delta)?;
                }
                Ok(())
            }
            // The break is emitted at the NEXT part's start (see above),
            // so the closing part leaves no trailing separator.
            "response.reasoning_summary_part.done" => Ok(()),
            "response.reasoning_text.delta" => {
                let delta = str_field(&v, "delta").unwrap_or("");
                if let Some(i) = self.resolve(&v, Fallback::Always) {
                    self.append_thinking(i, delta)?;
                }
                Ok(())
            }
            "response.content_part.added" => Ok(()),
            "response.output_text.delta" | "response.refusal.delta" => {
                let delta = str_field(&v, "delta").unwrap_or("");
                if let Some(i) = self.resolve(&v, Fallback::Always) {
                    let is_text = self
                        .items
                        .get(i)
                        .map(|e| e.kind == Kind::Text)
                        .unwrap_or(false);
                    if is_text && !delta.is_empty() {
                        if let Some(entry) = self.items.entries[i].as_mut() {
                            entry.streamed_text.push_str(delta);
                        }
                        self.push(AssistantMessageEvent::TextDelta {
                            text: delta.to_string(),
                        });
                    }
                }
                Ok(())
            }
            "response.function_call_arguments.delta" => {
                let delta = str_field(&v, "delta").unwrap_or("");
                if let Some(i) = self.resolve(&v, Fallback::NoKey)
                    && self
                        .items
                        .get(i)
                        .map(|e| e.kind == Kind::Tool)
                        .unwrap_or(false)
                    && let Some(entry) = self.items.entries[i].as_mut()
                {
                    entry.streamed_args.push_str(delta);
                }
                Ok(())
            }
            "response.function_call_arguments.done" => {
                if let Some(i) = self.resolve(&v, Fallback::NoKey)
                    && self
                        .items
                        .get(i)
                        .map(|e| e.kind == Kind::Tool)
                        .unwrap_or(false)
                    && let Some(entry) = self.items.entries[i].as_mut()
                {
                    entry.done_args = str_field(&v, "arguments").unwrap_or("").to_string();
                }
                Ok(())
            }
            "response.custom_tool_call_input.delta" => {
                let delta = str_field(&v, "delta").unwrap_or("");
                if let Some(i) = self.resolve(&v, Fallback::NoKey)
                    && self.items.get(i).map(|e| e.custom).unwrap_or(false)
                    && let Some(entry) = self.items.entries[i].as_mut()
                {
                    entry.streamed_args.push_str(delta);
                }
                Ok(())
            }
            "response.custom_tool_call_input.done" => {
                if let Some(i) = self.resolve(&v, Fallback::NoKey)
                    && self.items.get(i).map(|e| e.custom).unwrap_or(false)
                    && let Some(entry) = self.items.entries[i].as_mut()
                {
                    entry.done_args = str_field(&v, "input").unwrap_or("").to_string();
                }
                Ok(())
            }
            "response.output_item.done" => self.on_item_done(&v),
            "response.completed" | "response.incomplete" => self.on_terminal(&v),
            "error" => Err(StreamError::Upstream(
                str_field(&v, "code").unwrap_or("unknown").to_string(),
            )),
            "response.failed" => {
                let code = v
                    .get("response")
                    .and_then(|r| r.get("error"))
                    .and_then(|e| str_field(e, "code"))
                    .unwrap_or("response_failed");
                Err(StreamError::Upstream(code.to_string()))
            }
            // Progress events (`*.done` on text and parts, content parts,
            // output_text annotations) carry nothing the vocabulary holds.
            _ => Ok(()),
        }
    }

    /// `event.item_id` / `event.output_index` → the entry they name.
    fn resolve(&mut self, v: &Value, fallback: Fallback) -> Option<usize> {
        let item_id = str_field(v, "item_id");
        let index = index_field(v, "output_index");
        self.items.resolve(item_id, index, fallback)
    }

    fn append_thinking(&mut self, index: usize, delta: &str) -> Result<(), StreamError> {
        let is_reasoning = self
            .items
            .get(index)
            .map(|e| e.kind == Kind::Reasoning)
            .unwrap_or(false);
        if !is_reasoning {
            return Ok(());
        }
        if let Some(entry) = self.items.entries[index].as_mut() {
            entry.streamed_text.push_str(delta);
        }
        if !delta.is_empty() {
            self.push(AssistantMessageEvent::ThinkingDelta {
                text: delta.to_string(),
            });
        }
        Ok(())
    }

    fn on_item_added(&mut self, v: &Value) -> Result<(), StreamError> {
        let Some(item) = v.get("item") else {
            return Ok(());
        };
        let output_index = index_field(v, "output_index");
        let item_id = str_field(item, "id");
        let call_id = str_field(item, "call_id");
        match str_field(item, "type").unwrap_or("") {
            "reasoning" => {
                self.items
                    .register(Kind::Reasoning, 0, false, item_id, None, output_index, "");
            }
            "message" => {
                self.items
                    .register(Kind::Text, 0, false, item_id, None, output_index, "");
            }
            "function_call" | "custom_tool_call" => {
                let custom = str_field(item, "type") == Some("custom_tool_call");
                let slot = self.next_slot;
                self.next_slot += 1;
                // The `added` snapshot's arguments: a relay may put a `{}`
                // placeholder here, so they are the LOWEST-precedence source.
                let added_args = if custom {
                    str_field(item, "input").unwrap_or("")
                } else {
                    str_field(item, "arguments").unwrap_or("")
                };
                let id = encode_tool_call_id(call_id.unwrap_or(""), item_id);
                let name = str_field(item, "name").unwrap_or("").to_string();
                self.items.register(
                    Kind::Tool,
                    slot,
                    custom,
                    item_id,
                    call_id,
                    output_index,
                    added_args,
                );
                self.push(AssistantMessageEvent::ToolCallStart {
                    index: slot,
                    id,
                    name,
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn on_item_done(&mut self, v: &Value) -> Result<(), StreamError> {
        let Some(item) = v.get("item") else {
            return Ok(());
        };
        let output_index = index_field(v, "output_index");
        let item_id = str_field(item, "id");
        let call_id = str_field(item, "call_id");
        let item_type = str_field(item, "type").unwrap_or("");
        match item_type {
            "reasoning" => {
                if let Some(index) = self.items.resolve(item_id, output_index, Fallback::Never) {
                    // A summary that arrived only in the terminal item (no
                    // streamed deltas) is still delivered — exactly once.
                    let streamed = self
                        .items
                        .get(index)
                        .map(|e| e.streamed_text.trim().is_empty())
                        .unwrap_or(false);
                    if streamed {
                        let summary = reasoning_summary_text(item);
                        if !summary.is_empty() {
                            self.push(AssistantMessageEvent::ThinkingDelta { text: summary });
                        }
                    }
                }
                self.items.drop(item_id, output_index, None);
                Ok(())
            }
            "message" => {
                if let Some(index) = self.items.resolve(item_id, output_index, Fallback::Never) {
                    let is_text = self
                        .items
                        .get(index)
                        .map(|e| e.kind == Kind::Text && e.streamed_text.is_empty())
                        .unwrap_or(false);
                    if is_text {
                        let text = message_text(item);
                        if !text.is_empty() {
                            self.push(AssistantMessageEvent::TextDelta { text });
                        }
                    }
                }
                self.items.drop(item_id, output_index, None);
                Ok(())
            }
            "function_call" | "custom_tool_call" => {
                // Both identities before the positional fallback; an
                // orphan terminal event (no `added`) synthesizes nothing.
                let index = self
                    .items
                    .resolve(item_id, output_index, Fallback::Never)
                    .or_else(|| self.items.resolve(call_id, output_index, Fallback::Never));
                let Some(index) = index else {
                    return Ok(());
                };
                let Some(entry) = self.items.entries[index].take() else {
                    // A duplicate terminal event for an item already
                    // finalized: no second end.
                    return Ok(());
                };
                self.finalize_tool(entry, Some(item))
            }
            _ => Ok(()),
        }
    }

    /// Emit the call's canonical arguments (once) and close its slot.
    /// `terminal` is the `output_item.done` item, or `None` when the
    /// terminal response event closed a still-open call.
    fn finalize_tool(&mut self, entry: Entry, terminal: Option<&Value>) -> Result<(), StreamError> {
        if entry.ambiguous {
            return Err(StreamError::Protocol(
                "tool call identity is ambiguous".into(),
            ));
        }
        let final_args = terminal.and_then(|item| {
            if entry.custom {
                str_field(item, "input")
            } else {
                str_field(item, "arguments")
            }
            .filter(|a| !a.is_empty())
        });
        // gjc's precedence (:958-962): terminal, then streamed, then the
        // `added` snapshot; `function_call_arguments.done` sits with the
        // terminal source (it IS the server's whole-arguments statement).
        let raw = final_args
            .map(|s| s.to_string())
            .or_else(|| (!entry.done_args.is_empty()).then(|| entry.done_args.clone()))
            .or_else(|| (!entry.streamed_args.is_empty()).then(|| entry.streamed_args.clone()))
            .unwrap_or_else(|| entry.added_args.clone());
        if let Some(final_args) = final_args {
            // When both sources carry arguments they must agree as decoded
            // payloads — a relay that re-serializes is not a disagreement.
            let streamed = if entry.streamed_args.is_empty() {
                entry.done_args.as_str()
            } else {
                entry.streamed_args.as_str()
            };
            if !streamed.is_empty()
                && streamed != final_args
                && !equivalent_json(streamed, final_args)
            {
                return Err(StreamError::Protocol(
                    "tool call argument sources disagree".into(),
                ));
            }
        }
        let args = if entry.custom {
            // A custom tool's input is a raw string wrapped as `{input}`.
            json!({ "input": raw }).to_string()
        } else if raw.is_empty() {
            // No source carried arguments: an empty slot reads as a
            // zero-argument call, which would EXECUTE — refuse instead.
            return Err(StreamError::Protocol(
                "tool call ended without arguments".into(),
            ));
        } else {
            raw
        };
        // Function-call arguments must decode to a JSON object; `null`,
        // arrays and scalars cannot be dispatched against a tool schema.
        // Invalid JSON is left for the assembler's typed error (a
        // truncated call is rejected there, never repaired here).
        if !entry.custom
            && let Ok(decoded) = serde_json::from_str::<Value>(&args)
            && !decoded.is_object()
        {
            return Err(StreamError::Protocol(
                "tool call arguments are not a JSON object".into(),
            ));
        }
        self.push(AssistantMessageEvent::ToolCallArgsDelta {
            index: entry.slot,
            args_fragment: args,
        });
        self.push(AssistantMessageEvent::ToolCallEnd { index: entry.slot });
        Ok(())
    }

    fn on_terminal(&mut self, v: &Value) -> Result<(), StreamError> {
        self.terminal_seen = true;
        let response = v.get("response");
        let status = response.and_then(|r| str_field(r, "status")).unwrap_or("");
        let is_incomplete = str_field(v, "type") == Some("response.incomplete");
        let failed = matches!(status, "failed" | "cancelled");
        // The event type itself proves truncation: a relay that drops or
        // rewrites the status cannot turn a cut turn into a plain stop.
        let stop_reason = if is_incomplete && !failed {
            StopReason::Paused
        } else {
            match status {
                "completed" | "in_progress" | "queued" => StopReason::Completed,
                "incomplete" => StopReason::Paused,
                _ => return Err(StreamError::Protocol("unhandled response status".into())),
            }
        };
        if failed {
            let code = response
                .and_then(|r| r.get("error"))
                .and_then(|e| str_field(e, "code"))
                .unwrap_or("response_failed");
            return Err(StreamError::Upstream(code.to_string()));
        }
        // A response cut short may have stopped mid-tool-call: every item
        // still open never got its terminal event. Hand the assembler what
        // is known — partial bytes fail validation there.
        let open: Vec<usize> = self
            .items
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.as_ref().map(|e| (i, e.kind)))
            .filter(|(_, kind)| *kind == Kind::Tool)
            .map(|(i, _)| i)
            .collect();
        for index in open {
            if let Some(entry) = self.items.entries[index].take() {
                self.finalize_tool(entry, None)?;
            }
        }
        if let Some(usage) = response.and_then(|r| r.get("usage")) {
            self.push(AssistantMessageEvent::Usage {
                usage: populate_usage(usage),
            });
        }
        self.push(AssistantMessageEvent::Done { stop_reason });
        Ok(())
    }
}

/// Whether two argument strings decode to the same JSON payload (gjc's
/// `isEquivalentJsonPayload`, :1182-1203).
fn equivalent_json(left: &str, right: &str) -> bool {
    match (
        serde_json::from_str::<Value>(left),
        serde_json::from_str::<Value>(right),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// The reasoning item's summary as one text: the canonical `summary`
/// parts, else a raw `reasoning_text` content part (gjc :862-866).
fn reasoning_summary_text(item: &Value) -> String {
    let summary = item
        .get("summary")
        .and_then(|s| s.as_array())
        .map(|parts| {
            parts
                .iter()
                .filter_map(|p| str_field(p, "text"))
                .collect::<Vec<&str>>()
                .join("\n\n")
        })
        .unwrap_or_default();
    if !summary.is_empty() {
        return summary;
    }
    item.get("content")
        .and_then(|c| c.as_array())
        .and_then(|parts| parts.first())
        .filter(|p| str_field(p, "type") == Some("reasoning_text"))
        .and_then(|p| str_field(p, "text"))
        .unwrap_or("")
        .to_string()
}

/// The message item's text: `output_text` parts, else `refusal` parts.
fn message_text(item: &Value) -> String {
    item.get("content")
        .and_then(|c| c.as_array())
        .map(|parts| {
            parts
                .iter()
                .map(|p| {
                    str_field(p, "text")
                        .or_else(|| str_field(p, "refusal"))
                        .unwrap_or("")
                })
                .collect::<String>()
        })
        .unwrap_or_default()
}

/// gjc's `populateResponsesUsageFromResponse` (:1363-1398): the cache
/// write is honored only when it is a sane split of the input (a relay's
/// impossible counter must not drive input negative or inflated).
pub(crate) fn populate_usage(usage: &Value) -> Usage {
    let input_tokens = index_field(usage, "input_tokens").unwrap_or(0);
    let cached = usage
        .get("input_tokens_details")
        .and_then(|d| index_field(d, "cached_tokens"))
        .unwrap_or(0);
    let reported_write = usage
        .get("input_tokens_details")
        .and_then(|d| index_field(d, "cache_write_tokens"))
        .unwrap_or(0);
    let cache_write = if cached.saturating_add(reported_write) <= input_tokens {
        reported_write
    } else {
        0
    };
    let reasoning = usage
        .get("output_tokens_details")
        .and_then(|d| index_field(d, "reasoning_tokens"))
        .unwrap_or(0);
    Usage {
        input: input_tokens
            .saturating_sub(cached)
            .saturating_sub(cache_write),
        output: index_field(usage, "output_tokens").unwrap_or(0),
        cache_read: cached,
        cache_write,
        reasoning_output: reasoning,
    }
}

/// Encode the request body for `POST {base}/responses` from the port's
/// own words. Pure and total: a shape this encoder cannot serialize is a
/// typed refusal, never a dropped message or a guessed field.
///
/// The third-party/loopback shape (gjc :700-704): system prompts ride the
/// canonical top-level `instructions`, never `input[{role:"system"}]`, so
/// proxies that reject a system input item work out of the box. `store` is
/// `false` — the crate's context is the history (the prefix-cache law).
pub fn encode_request(request: &StreamRequest<'_>) -> Result<Value, StreamError> {
    let mut instructions: Vec<&str> = Vec::new();
    let mut input: Vec<Value> = Vec::new();
    for message in request.messages {
        encode_message(message, &mut instructions, &mut input)?;
    }
    // An orphan output (a result with no call) is already harmless; an
    // orphan CALL (no result — an aborted turn) is refused by the wire.
    // Pair it with an explicit note, as gjc's repair does (:221-264).
    let mut open_calls: Vec<String> = Vec::new();
    for item in &input {
        match (str_field(item, "type"), str_field(item, "call_id")) {
            (Some("function_call"), Some(call)) => open_calls.push(call.to_string()),
            (Some("function_call_output"), Some(call)) => {
                open_calls.retain(|c| c != call);
            }
            _ => {}
        }
    }
    for call in &open_calls {
        input.push(json!({
            "type": "function_call_output",
            "call_id": call,
            "output": "(no tool result was recorded for this call)",
        }));
    }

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
                "name": tool.name,
                "description": tool.description,
                "parameters": parameters,
            }))
        })
        .collect::<Result<Vec<Value>, StreamError>>()?;

    let mut body = json!({
        "model": request.model,
        "input": input,
        "stream": true,
        "store": false,
        "max_output_tokens": request.max_output_tokens,
    });
    if !instructions.is_empty() {
        body["instructions"] = json!(instructions.join("\n\n"));
    }
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    Ok(body)
}

fn encode_message<'m>(
    message: &'m Message,
    instructions: &mut Vec<&'m str>,
    input: &mut Vec<Value>,
) -> Result<(), StreamError> {
    match message.role {
        Role::System => {
            for block in &message.content {
                if let ContentBlock::Text { text } = block {
                    instructions.push(text.as_str());
                }
            }
        }
        Role::User => {
            // Tool outputs first and contiguous (gjc :816-832), then the
            // message's own text — so every output of the turn stays
            // adjacent before any following user content.
            for block in &message.content {
                if let ContentBlock::ToolResult {
                    call_id, preview, ..
                } = block
                {
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": wire_call_id(call_id),
                        "output": preview,
                    }));
                }
            }
            let parts: Vec<Value> = message
                .content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => {
                        Some(json!({ "type": "input_text", "text": text }))
                    }
                    _ => None,
                })
                .collect();
            if !parts.is_empty() {
                input.push(json!({ "role": "user", "content": parts }));
            }
        }
        Role::Assistant => {
            for block in &message.content {
                match block {
                    ContentBlock::Text { text } => input.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": text, "annotations": [] }],
                        "status": "completed",
                    })),
                    // Reasoning is not replayed on this wire (its items
                    // carry no signature the port keeps); the text itself is
                    // never re-sent as a visible message. Anthropic's
                    // redacted blocks belong to the wire that produced them.
                    ContentBlock::Thinking { .. } | ContentBlock::RedactedThinking { .. } => {}
                    ContentBlock::ToolUse {
                        id,
                        name,
                        arguments_json,
                    } => input.push(json!({
                        "type": "function_call",
                        "call_id": wire_call_id(id),
                        "name": name,
                        "arguments": super::replay_arguments_text(arguments_json)?,
                    })),
                    ContentBlock::ToolResult { .. } => {
                        return Err(StreamError::Protocol(
                            "a tool result cannot ride an assistant message".into(),
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::{Protocol, ToolSpec};

    /// The test-side byte source: an owned script of chunks, the same seam
    /// `stream.rs`'s tests use.
    struct Bytes(std::vec::IntoIter<Result<Vec<u8>, StreamError>>);
    impl Bytes {
        /// One fixture's bytes as a single chunk, the way the scripted
        /// provider hands them over.
        fn once(bytes: Vec<u8>) -> Self {
            Bytes(vec![Ok(bytes)].into_iter())
        }

        /// A hand-written chunk script, errors included.
        fn script(chunks: Vec<Result<Vec<u8>, StreamError>>) -> Self {
            Bytes(chunks.into_iter())
        }
    }
    impl ByteSource for Bytes {
        fn next_chunk(&mut self) -> Option<Result<Vec<u8>, StreamError>> {
            self.0.next()
        }
    }

    /// Draw the whole stream, errors included — the error pins need the
    /// tail the infallible helper would panic on.
    fn drain(
        events: impl Iterator<Item = Result<AssistantMessageEvent, StreamError>>,
    ) -> Vec<Result<AssistantMessageEvent, StreamError>> {
        events.collect()
    }

    fn fixture(name: &str) -> Vec<u8> {
        let bytes = match name {
            "plain_text_with_usage" => {
                include_str!("../../tests/fixtures/openai-responses/plain_text_with_usage.sse")
            }
            "tool_call_canonical_arguments" => {
                include_str!(
                    "../../tests/fixtures/openai-responses/tool_call_canonical_arguments.sse"
                )
            }
            "truncated_tool_call" => {
                include_str!("../../tests/fixtures/openai-responses/truncated_tool_call.sse")
            }
            "error_event" => include_str!("../../tests/fixtures/openai-responses/error_event.sse"),
            "no_terminal" => include_str!("../../tests/fixtures/openai-responses/no_terminal.sse"),
            _ => panic!("no such fixture: {name}"),
        };
        bytes.as_bytes().to_vec()
    }
    /// Text streams delta by delta, in order; usage folds gjc's way
    /// (input net of the cache splits); the terminal event is the Done.
    #[test]
    fn pinned_text_streams_and_usage_folds() {
        let events = drain(openai_responses_stream(Bytes::once(fixture(
            "plain_text_with_usage",
        ))));
        let events: Vec<_> = events
            .into_iter()
            .map(|e| e.expect("no stream error"))
            .collect();
        assert_eq!(events.len(), 4, "two deltas, the usage, the done");
        assert!(matches!(
            &events[0],
            AssistantMessageEvent::TextDelta { text } if text == "Hello"
        ));
        assert!(matches!(
            &events[1],
            AssistantMessageEvent::TextDelta { text } if text == " there."
        ));
        assert!(matches!(&events[2], AssistantMessageEvent::Usage { .. }));
        assert!(matches!(
            &events[3],
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Completed
            }
        ));
        let AssistantMessageEvent::Usage { usage } = &events[2] else {
            panic!("the third event is the usage");
        };
        // input 120 - cached 100 - cache_write 0 = 20; the reasoning
        // split is a SUBSET of output, never added.
        assert_eq!(
            *usage,
            Usage {
                input: 20,
                output: 16,
                cache_read: 100,
                cache_write: 0,
                reasoning_output: 12
            }
        );
    }

    /// Tool arguments reach the assembler ONCE, from the canonical source,
    /// and the slot closes before the Done; the reasoning summary streams
    /// as thinking with part boundaries as paragraph breaks.
    #[test]
    fn pinned_tool_call_arguments_are_canonical_and_single() {
        let events = drain(openai_responses_stream(Bytes::once(fixture(
            "tool_call_canonical_arguments",
        ))));
        let events: Vec<_> = events
            .into_iter()
            .map(|e| e.expect("no stream error"))
            .collect();
        let starts = events
            .iter()
            .filter(|e| matches!(e, AssistantMessageEvent::ToolCallStart { .. }))
            .count();
        assert_eq!(starts, 1, "one call opens");
        let AssistantMessageEvent::ToolCallStart { index, id, name } = events
            .iter()
            .find(|e| matches!(e, AssistantMessageEvent::ToolCallStart { .. }))
            .expect("the tool call opens")
        else {
            panic!("the start carries index/id/name: {events:#?}");
        };
        assert_eq!(name, "read");
        assert_eq!(id, "call_a|item_a");
        let args: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                AssistantMessageEvent::ToolCallArgsDelta {
                    index: i,
                    args_fragment,
                } if i == index => Some(args_fragment.as_str()),
                _ => None,
            })
            .collect();
        // Streamed `{"pa` + `th":"src/x.rs"}` agree with the terminal
        // item; the TERMINAL bytes are the ones emitted.
        assert_eq!(args, vec!["{\"path\":\"src/x.rs\"}"]);
        let end_position = events
            .iter()
            .position(|e| matches!(e, AssistantMessageEvent::ToolCallEnd { .. }))
            .expect("the slot closes");
        let done_position = events
            .iter()
            .position(|e| matches!(e, AssistantMessageEvent::Done { .. }))
            .expect("the done rides");
        assert!(
            end_position < done_position,
            "the slot closes before the Done"
        );
        let thinking: String = events
            .iter()
            .filter_map(|e| match e {
                AssistantMessageEvent::ThinkingDelta { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(thinking, "Need the file.\n\nThen answer.");
    }

    /// A response cut short mid-call: the partial bytes reach the
    /// assembler, which refuses them as typed — the call never executes.
    #[test]
    fn pinned_truncated_tool_call_is_refused_by_the_assembler() {
        let events = drain(openai_responses_stream(Bytes::once(fixture(
            "truncated_tool_call",
        ))));
        let events: Vec<_> = events
            .into_iter()
            .map(|e| e.expect("no stream error"))
            .collect();
        let mut assembler = crate::stream::ToolArgsAssembler::default();
        let mut slot = None;
        for event in &events {
            match event {
                AssistantMessageEvent::ToolCallStart { index, id, name } => {
                    assembler.start(*index, id, name);
                    slot = Some(*index);
                }
                AssistantMessageEvent::ToolCallArgsDelta {
                    index,
                    args_fragment,
                } => assembler.push(*index, args_fragment),
                AssistantMessageEvent::ToolCallEnd { index } => assembler.end(*index),
                _ => {}
            }
        }
        let done = events.last().expect("events");
        assert_eq!(
            done,
            &AssistantMessageEvent::Done {
                stop_reason: StopReason::Paused
            },
            "an incomplete response pauses"
        );
        let finished = assembler.finish(slot.expect("the slot opened"));
        assert!(
            matches!(finished, Err(StreamError::Protocol(_))),
            "partial arguments are a typed error, never a guessed object"
        );
    }

    /// An `error` event is the upstream's refusal: typed, with the wire's
    /// code for the logs and nothing else.
    #[test]
    fn pinned_error_event_is_a_typed_upstream_error() {
        let events = drain(openai_responses_stream(Bytes::once(fixture("error_event"))));
        assert_eq!(
            events.last(),
            Some(&Err(StreamError::Upstream("server_error".into())))
        );
        let err = events
            .last()
            .expect("an error rides")
            .as_ref()
            .expect_err("the tail is the error");
        assert_eq!(
            err.to_string(),
            "provider upstream error",
            "Display carries the label only"
        );
    }

    /// The terminal-event law: a stream that simply ends is a protocol
    /// error, never a quiet completion.
    #[test]
    fn pinned_stream_without_a_terminal_event_is_an_error() {
        let events = drain(openai_responses_stream(Bytes::once(fixture("no_terminal"))));
        assert_eq!(
            events.last(),
            Some(&Err(StreamError::Protocol(
                "stream ended before a terminal response event".into()
            )))
        );
    }

    /// A frame split across chunks reassembles; a frame that is not JSON
    /// is refused, never skipped.
    #[test]
    fn pinned_frames_split_and_unparseable_frames_refuse() {
        let bytes = fixture("plain_text_with_usage");
        let split = bytes.len() / 3;
        let chunks = vec![
            Ok(bytes[..split].to_vec()),
            Ok(bytes[split..2 * split].to_vec()),
            Ok(bytes[2 * split..].to_vec()),
        ];
        let events = drain(openai_responses_stream(Bytes::script(chunks)));
        assert!(
            events.iter().all(Result::is_ok),
            "a split frame reassembles"
        );
        let events = drain(openai_responses_stream(Bytes::once(
            b"data: {not json}\n\n".to_vec(),
        )));
        assert!(matches!(events.last(), Some(Err(StreamError::Protocol(_)))));
    }

    fn tool() -> ToolSpec {
        ToolSpec {
            name: "read".into(),
            description: "Read a file".into(),
            parameters_json: r#"{"type":"object","properties":{"path":{"type":"string"}}}"#.into(),
        }
    }

    fn request<'a>(messages: &'a [Message], tools: &'a [ToolSpec]) -> StreamRequest<'a> {
        StreamRequest {
            model: "bench-arm",
            messages,
            max_output_tokens: 4096,
            tools,
        }
    }

    /// The request body is the third-party Responses shape: system prompts
    /// in `instructions`, history as typed input items, tool outputs
    /// contiguous, `store: false`, the tools as function declarations.
    #[test]
    fn pinned_request_body_is_the_documented_shape() {
        let messages = vec![
            Message {
                role: Role::System,
                content: vec![ContentBlock::Text {
                    text: "You are careful.".into(),
                }],
            },
            Message {
                role: Role::User,
                content: vec![ContentBlock::Text {
                    text: "Read x.rs".into(),
                }],
            },
            Message {
                role: Role::Assistant,
                content: vec![
                    ContentBlock::Thinking {
                        text: "hidden".into(),
                        signature: Some("sig".into()),
                    },
                    ContentBlock::RedactedThinking {
                        data: "opaque".into(),
                    },
                    ContentBlock::ToolUse {
                        id: "call_a|item_a".into(),
                        name: "read".into(),
                        arguments_json: "{\"path\":\"x.rs\"}".into(),
                    },
                ],
            },
            Message {
                role: Role::User,
                content: vec![
                    ContentBlock::ToolResult {
                        call_id: "call_a|item_a".into(),
                        ok: true,
                        preview: "let x = 1;".into(),
                        truncated: false,
                    },
                    ContentBlock::Text {
                        text: "Thanks".into(),
                    },
                ],
            },
        ];
        let tools = vec![tool()];
        let body = encode_request(&request(&messages, &tools)).expect("encodes");
        assert_eq!(body["model"], "bench-arm");
        assert_eq!(body["instructions"], "You are careful.");
        assert_eq!(body["stream"], true);
        assert_eq!(body["store"], false);
        assert_eq!(body["max_output_tokens"], 4096);
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["name"], "read");
        assert_eq!(
            body["tools"][0]["parameters"]["properties"]["path"]["type"],
            "string"
        );
        let input = body["input"].as_array().expect("input items");
        let kinds: Vec<&str> = input
            .iter()
            .map(|i| {
                i.get("type")
                    .or_else(|| i.get("role"))
                    .and_then(|k| k.as_str())
                    .unwrap_or("")
            })
            .collect();
        // The thinking block is not re-sent; the call id decodes to the
        // wire's call_id; the output precedes the follow-up text.
        assert_eq!(
            kinds,
            vec!["user", "function_call", "function_call_output", "user"]
        );
        assert_eq!(input[1]["call_id"], "call_a");
        assert_eq!(input[1]["arguments"], "{\"path\":\"x.rs\"}");
        assert_eq!(input[2]["output"], "let x = 1;");
    }

    /// A call with no recorded result (an aborted turn) is paired with an
    /// explicit note rather than left orphaned on the wire.
    #[test]
    fn pinned_orphan_call_is_paired_with_a_note() {
        let messages = vec![Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "call_gone".into(),
                name: "read".into(),
                arguments_json: "{}".into(),
            }],
        }];
        let body = encode_request(&request(&messages, &[])).expect("encodes");
        let input = body["input"].as_array().expect("input items");
        assert_eq!(input.len(), 2);
        assert_eq!(input[1]["type"], "function_call_output");
        assert_eq!(input[1]["call_id"], "call_gone");
        assert!(body["tools"].is_null(), "no tools, no tools field");
    }

    /// Fail-closed encoding: a tool whose schema is not a JSON object and
    /// a tool result on an assistant message are typed refusals.
    #[test]
    fn pinned_encoder_refuses_shapes_it_cannot_serialize() {
        let bad_tool = ToolSpec {
            name: "odd".into(),
            description: String::new(),
            parameters_json: "[]".into(),
        };
        let err = encode_request(&request(&[], &[bad_tool])).expect_err("refuses");
        assert!(matches!(err, StreamError::Protocol(_)));

        let misplaced = vec![Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolResult {
                call_id: "c".into(),
                ok: true,
                preview: "x".into(),
                truncated: false,
            }],
        }];
        let err = encode_request(&request(&misplaced, &[])).expect_err("refuses");
        assert!(matches!(err, StreamError::Protocol(_)));
    }

    /// The usage law's guard: an impossible cache split (cached + write
    /// over the input) drops the write rather than inflating the input.
    #[test]
    fn pinned_usage_drops_an_impossible_cache_split() {
        let usage = json!({
            "input_tokens": 100,
            "output_tokens": 10,
            "input_tokens_details": { "cached_tokens": 80, "cache_write_tokens": 50 },
            "output_tokens_details": { "reasoning_tokens": 4 }
        });
        assert_eq!(
            populate_usage(&usage),
            Usage {
                input: 20,
                output: 10,
                cache_read: 80,
                cache_write: 0,
                reasoning_output: 4
            }
        );
    }

    /// gjc's identity rules: a duplicate call_id fails both calls closed;
    /// two streamed calls keep their own arguments and slots.
    #[test]
    fn pinned_identity_rules_hold() {
        // Two interleaved calls, attributed by item_id.
        let two = concat!(
            "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"i1\",\"call_id\":\"c1\",\"name\":\"read\",\"arguments\":\"\"}}\n\n",
            "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"type\":\"function_call\",\"id\":\"i2\",\"call_id\":\"c2\",\"name\":\"glob\",\"arguments\":\"\"}}\n\n",
            "event: response.function_call_arguments.delta\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"i2\",\"output_index\":1,\"delta\":\"{\\\"b\\\":2}\"}\n\n",
            "event: response.function_call_arguments.delta\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"i1\",\"output_index\":0,\"delta\":\"{\\\"a\\\":1}\"}\n\n",
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"i1\",\"call_id\":\"c1\",\"name\":\"read\",\"arguments\":\"{\\\"a\\\":1}\"}}\n\n",
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"type\":\"function_call\",\"id\":\"i2\",\"call_id\":\"c2\",\"name\":\"glob\",\"arguments\":\"{\\\"b\\\":2}\"}}\n\n",
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":5,\"output_tokens\":3}}}\n\n"
        );
        let events: Vec<_> = drain(openai_responses_stream(Bytes::once(
            two.as_bytes().to_vec(),
        )))
        .into_iter()
        .map(|e| e.expect("no stream error"))
        .collect();
        let args: Vec<(u32, String)> = events
            .iter()
            .filter_map(|e| match e {
                AssistantMessageEvent::ToolCallArgsDelta {
                    index,
                    args_fragment,
                } => Some((*index, args_fragment.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            args,
            vec![(0, "{\"a\":1}".to_string()), (1, "{\"b\":2}".to_string())]
        );

        // A duplicate call_id: ambiguous, refused.
        let dup = concat!(
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"i1\",\"call_id\":\"c1\",\"name\":\"read\",\"arguments\":\"{}\"}}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"type\":\"function_call\",\"id\":\"i2\",\"call_id\":\"c1\",\"name\":\"glob\",\"arguments\":\"{}\"}}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"i1\",\"call_id\":\"c1\",\"name\":\"read\",\"arguments\":\"{}\"}}\n\n"
        );
        let events = drain(openai_responses_stream(Bytes::once(
            dup.as_bytes().to_vec(),
        )));
        assert!(
            matches!(events.last(), Some(Err(StreamError::Protocol(_)))),
            "a duplicate call id fails closed"
        );
    }

    #[test]
    fn pinned_protocol_names_round_trip() {
        for (name, protocol) in [
            ("openai-responses", Protocol::OpenAiResponses),
            ("Responses", Protocol::OpenAiResponses),
            ("openai_completions", Protocol::OpenAiCompat),
            ("anthropic-messages", Protocol::Anthropic),
            ("ollama-chat", Protocol::OllamaChat),
            ("Ollama", Protocol::OllamaChat),
            ("pi_native", Protocol::PiNative),
        ] {
            assert_eq!(crate::stream::Protocol::from_name(name), Some(protocol));
            assert_eq!(
                protocol.name(),
                match protocol {
                    Protocol::OpenAiCompat => "openai-completions",
                    Protocol::Anthropic => "anthropic-messages",
                    Protocol::OpenAiResponses => "openai-responses",
                    Protocol::OllamaChat => "ollama-chat",
                    Protocol::PiNative => "pi-native",
                }
            );
        }
        assert_eq!(crate::stream::Protocol::from_name("grpc"), None);
    }
}
