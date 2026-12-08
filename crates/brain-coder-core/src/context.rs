//! The append-only context manager (RP2) and its converted-context cache —
//! the prefix-cache law's enforcer (standing law RP-12): nothing the loop
//! assembles may mutate earlier request bytes, so a no-change turn is
//! byte-identical and the provider's prompt cache keeps its hit.
//!
//! Ported from gjc's `append-only-context.ts` (482 LOC) in intent: the
//! loop APPENDS; appends extend; conversion is keyed by content hash so
//! the same content is converted once (hit) and one different byte
//! converts again (miss) — the counts are pinned by the tests.

use std::collections::HashMap;

use crate::protocol::Message;

/// The append-only context: an ordered message list whose assembled
/// request bytes are stable under no-op turns and prefix-stable under
/// appends.
#[derive(Debug, Clone, Default)]
pub struct AppendOnlyContext {
    messages: Vec<Message>,
    /// Conversion cache keyed by the message's content hash (FNV-1a over
    /// its JSON form — a KEY only, deterministic and dependency-free; no
    /// security claim rides on it). Same content → the cached bytes; one
    /// byte off → a fresh conversion.
    converted: HashMap<String, String>,
    hits: u64,
    misses: u64,
}

impl AppendOnlyContext {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append one message. The list only grows — no pop, no truncate, no
    /// edit; a changed conversation branches (the roll's job), it never
    /// rewrites the prefix.
    pub fn append(&mut self, message: Message) {
        self.messages.push(message);
    }

    /// The context as it stands.
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// The assembled request bytes: every message's converted form,
    /// newline-framed, in order. Byte-identical for identical contexts;
    /// an append extends, never mutates.
    pub fn assemble_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for m in &self.messages {
            let converted = self.converted_of(m);
            out.extend_from_slice(converted.as_bytes());
            out.push(b'\n');
        }
        out
    }

    /// The converted JSON form of one message, through the cache. Returns
    /// `(bytes, this_call_hit, this_call_miss)` — per-call, so a caller
    /// reads the outcome directly: `(b, 1, 0)` hit, `(b, 0, 1)` miss.
    pub fn convert(&mut self, message: &Message) -> (String, u64, u64) {
        let key = content_hash(message);
        if let Some(bytes) = self.converted.get(&key) {
            self.hits += 1;
            return (bytes.clone(), 1, 0);
        }
        let bytes = serde_json::to_string(message).unwrap_or_else(|_| "{}".to_string());
        self.converted.insert(key, bytes.clone());
        self.misses += 1;
        (bytes, 0, 1)
    }

    /// The cached conversion for one message — an infallible read (an
    /// unseen message converts on the spot, without counting: only
    /// [`convert`](Self::convert) moves the counters).
    pub(crate) fn converted_of(&self, message: &Message) -> String {
        let key = content_hash(message);
        if let Some(bytes) = self.converted.get(&key) {
            return bytes.clone();
        }
        serde_json::to_string(message).unwrap_or_else(|_| "{}".to_string())
    }

    /// Compaction (RP7, maintainContext :1318-1340's shape): replace the
    /// backing store with `summary` followed by the verbatim tail. The
    /// append-only law governs ASSEMBLY within a turn — the loop never
    /// mutates emitted request bytes mid-conversation; a compaction is a
    /// NEW conversation prefix (the provider's cache legitimately misses
    /// once, which is the point), never an in-place edit of a live turn.
    /// The dropped prefix is gone; the caller summarized it FIRST. The
    /// leading system messages stay verbatim ahead of the summary
    /// (rp8-replan P2.1): the system prompt is the stable prefix and is
    /// never summarized.
    pub fn compact(&mut self, summary: Message, keep_verbatim: Vec<Message>) {
        let lead = self.system_lead();
        let mut next = Vec::with_capacity(lead + 1 + keep_verbatim.len());
        next.extend(self.messages[..lead].iter().cloned());
        next.push(summary);
        next.extend(keep_verbatim);
        self.messages = next;
    }
}

impl AppendOnlyContext {
    /// Tool-result clearing (rp8-replan P3.1, the kernel loop's
    /// pre-overflow policy), in ONE batch: every result in `stale` (call
    /// ids a later result superseded; gjc port 5, see
    /// [`crate::loop_::stale`]) and every other result except the last
    /// `keep_last` live ones has its body replaced by `stub(call_id)`.
    /// Like a compaction it is a new conversation prefix (the engine's
    /// cache misses once per batch); the call/result pairing is kept, only
    /// the result text changes. Results already stubbed are left alone and
    /// do not count toward `keep_last`. Returns how many were cleared.
    pub fn clear_tool_results(
        &mut self,
        keep_last: usize,
        stale: &std::collections::HashSet<String>,
        stub: &dyn Fn(&str) -> String,
    ) -> usize {
        // Which results stay whole: the last `keep_last` that are neither
        // stale nor already cleared.
        let mut keep = std::collections::HashSet::new();
        for b in self
            .messages
            .iter()
            .rev()
            .flat_map(|m| m.content.iter().rev())
        {
            if keep.len() == keep_last {
                break;
            }
            if let crate::protocol::ContentBlock::ToolResult {
                call_id, preview, ..
            } = b
                && !stale.contains(call_id)
                && !preview.starts_with(CLEARED_PREFIX)
            {
                keep.insert(call_id.clone());
            }
        }
        let mut cleared = 0usize;
        for m in &mut self.messages {
            for b in &mut m.content {
                if let crate::protocol::ContentBlock::ToolResult {
                    call_id,
                    preview,
                    truncated,
                    ..
                } = b
                    && !keep.contains(call_id)
                    && !preview.starts_with(CLEARED_PREFIX)
                {
                    *preview = stub(call_id);
                    *truncated = false;
                    cleared += 1;
                }
            }
        }
        cleared
    }

    /// The bytes of the messages from index `from` on as the engine reads
    /// them: reasoning blocks are left out (the completions wire never
    /// sends them back), so stored reasoning does not inflate an estimate.
    pub fn sent_bytes_from(&self, from: usize) -> usize {
        self.sent_measure_from(from).0
    }

    /// The script-aware token estimate of the messages from index `from`
    /// on, as the engine reads them (gjc port 4): see
    /// [`crate::loop_::compact::tokens_estimate_parts`].
    pub fn sent_tokens_from(&self, from: usize) -> u64 {
        let (bytes, dense) = self.sent_measure_from(from);
        crate::loop_::compact::tokens_estimate_parts(bytes, dense)
    }

    /// `(bytes, dense characters)` of the messages from `from` on.
    fn sent_measure_from(&self, from: usize) -> (usize, usize) {
        self.messages[from.min(self.messages.len())..]
            .iter()
            .map(|m| {
                let sent = Message {
                    role: m.role,
                    content: m
                        .content
                        .iter()
                        .filter(|b| {
                            !matches!(
                                b,
                                crate::protocol::ContentBlock::Thinking { .. }
                                    | crate::protocol::ContentBlock::RedactedThinking { .. }
                            )
                        })
                        .cloned()
                        .collect(),
                };
                let text = context_bytes_of(&sent);
                (text.len() + 1, crate::loop_::compact::dense_chars(&text))
            })
            .fold((0, 0), |(b, d), (mb, md)| (b + mb, d + md))
    }

    /// How many leading messages are system messages.
    pub fn system_lead(&self) -> usize {
        self.messages
            .iter()
            .take_while(|m| m.role == crate::protocol::Role::System)
            .count()
    }
}

/// Every cleared tool result's stub starts with this.
pub const CLEARED_PREFIX: &str = "[result of ";

/// The cache key: FNV-1a over the message's serialized form.
fn content_hash(message: &Message) -> String {
    let bytes = serde_json::to_string(message).unwrap_or_else(|_| "{}".to_string());
    let mut hash = 0xcbf29ce484222325u64;
    for b in bytes.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

/// A message's serialized byte weight, as the loop's estimators and the
/// compaction drop-prefix see it (the same bytes the cache keys).
pub(crate) fn context_bytes_of(message: &Message) -> String {
    serde_json::to_string(message).unwrap_or_else(|_| "{}".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ContentBlock, Message, Role};

    fn msg(role: Role, text: &str) -> Message {
        Message {
            role,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
        }
    }

    /// THE PREFIX-CACHE LAW (RP-12): a turn with no new information
    /// assembles BYTE-IDENTICAL request bytes — serialization twice is
    /// byte-equal, so the provider's prompt cache sees the same prefix.
    #[test]
    fn pinned_context_assembles_byte_identical_when_nothing_changes() {
        let mut ctx = AppendOnlyContext::new();
        ctx.append(msg(Role::System, "you are the coder"));
        ctx.append(msg(Role::User, "fix the gate"));

        let first = ctx.assemble_bytes();
        let second = ctx.assemble_bytes();
        assert_eq!(
            first, second,
            "the same context serializes to the same bytes"
        );

        // And again after a clone — the whole point of a stable prefix.
        let cloned = ctx.clone();
        assert_eq!(first, cloned.assemble_bytes());
    }

    /// Appends never mutate earlier bytes: the old request is a strict
    /// BYTE PREFIX of the new one.
    #[test]
    fn pinned_appends_are_byte_prefixes() {
        let mut ctx = AppendOnlyContext::new();
        ctx.append(msg(Role::System, "system line"));
        ctx.append(msg(Role::User, "first ask"));
        let before = ctx.assemble_bytes();

        ctx.append(msg(Role::Assistant, "first answer"));
        ctx.append(msg(Role::User, "follow-up"));
        let after = ctx.assemble_bytes();

        assert_eq!(
            &after[..before.len()],
            &before[..],
            "the earlier request bytes are untouched"
        );
        assert!(after.len() > before.len());
    }

    /// The converted-context cache: the same content converts once (hit);
    /// ONE different byte converts again (miss). The counts are the pin.
    #[test]
    fn pinned_converted_context_cache_hits_on_same_content_and_misses_on_one_byte() {
        let mut ctx = AppendOnlyContext::new();
        let m = msg(Role::User, "identical body");
        let (_, hits1, misses1) = ctx.convert(&m);
        assert_eq!((hits1, misses1), (0, 1), "the first conversion is a miss");

        let (bytes2, hits2, misses2) = ctx.convert(&m);
        assert_eq!((hits2, misses2), (1, 0), "the same content is a cache hit");
        assert_eq!(bytes2, ctx.converted_of(&m), "hits return the cached bytes");

        let mut one_byte_off = msg(Role::User, "identical bodY");
        if let ContentBlock::Text { text } = &mut one_byte_off.content[0] {
            text.push('!'); // one byte
        }
        let (_, hits3, misses3) = ctx.convert(&one_byte_off);
        assert_eq!((hits3, misses3), (0, 1), "one byte off is a miss");
    }
}
