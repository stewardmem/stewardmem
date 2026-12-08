//! Mid-run compaction (RP7, the loop-completeness addendum's first item —
//! gjc `maintainContext` :1318-1340's shape): when the assembled context
//! nears the overflow marker, the loop calls the SDK's compaction
//! ADMISSION (pure, fail-closed); if admitted, the dropped prefix is
//! summarized through the SAME provider port and the context is rebuilt
//! as [summary, verbatim tail] — the run CONTINUES. Admission refused is
//! the RP5 posture: the run ends `Maintenance` and the owner resumes.
//!
//! The token estimate is bytes/4 — the pricing heuristic, documented, and
//! the only estimator the crate carries (no tokenizer dependency; the
//! provider's own usage feedback is the true count and it arrives too
//! late to gate a request).

use brain_engine_sdk::harness::compaction::{
    CompactionAdmissionSignals, CompactionAdmissionState, CompactionPreparation, CompactionQuota,
    ResolvedCompactionSettings, admission_decision,
};

use crate::context::AppendOnlyContext;
use crate::events::StopReason;
use crate::loop_::accounting::UsageTotal;
use crate::protocol::{ContentBlock, Message, Role};
use crate::stream::{AssistantMessageEvent, StreamFn, StreamRequest};

/// The loop's compaction arms: the SDK's resolved settings plus its
/// quota. `None` in [`crate::loop_::run_loop::LoopConfig`] keeps the RP5
/// posture (an overflow ends the run `Maintenance`).
#[derive(Debug, Clone)]
pub struct CompactionArms {
    pub settings: ResolvedCompactionSettings,
    pub quota: CompactionQuota,
}

impl Default for CompactionArms {
    fn default() -> Self {
        Self {
            settings: ResolvedCompactionSettings::new(),
            quota: CompactionQuota::default(),
        }
    }
}

/// The executor-side admission state, loop-owned: one compaction at a
/// time (the loop is sync — `pending` is always false between rounds),
/// attempts counted, cooldown executor-counted (the loop never waits —
/// an in-run cooldown IS the refusal, checked, not slept).
#[derive(Debug, Default, Clone, Copy)]
pub struct CompactionState {
    pub attempt_count: u32,
}

/// bytes/4 — the documented estimate.
pub fn tokens_estimate(bytes: usize) -> u64 {
    (bytes / 4) as u64
}

/// Whether one character is in a token-dense script block (gjc port 4,
/// from gjc `packages/agent/src/compaction/compaction.ts:509-549`, MIT,
/// Yeachan-Heo and Gajae Code Contributors). gjc measured these blocks
/// under an o200k-class vocabulary at 0.60 to 0.96 tokens per character
/// (Hangul prose 0.604, spaceless Hangul 0.964, Han 0.793, Kana 0.740)
/// and charges each one token, an upper bound. The set is gjc's, kept
/// to the measured blocks: rarer CJK blocks (Bopomofo, Hangul Jamo
/// Extended, enclosed and compatibility forms) are not measured there
/// and are not added here.
pub fn dense_char(c: char) -> bool {
    matches!(
        c as u32,
        0x1100..=0x11FF // Hangul Jamo
            | 0x3000..=0x303F // CJK symbols and punctuation
            | 0x3040..=0x30FF // Hiragana and Katakana
            | 0x3130..=0x318F // Hangul compatibility Jamo
            | 0x3400..=0x4DBF // CJK ideographs extension A
            | 0x4E00..=0x9FFF // CJK unified ideographs
            | 0xAC00..=0xD7AF // Hangul syllables
            | 0xF900..=0xFAFF // CJK compatibility ideographs
            | 0xFF00..=0xFFEF // half-width and full-width forms
    )
}

/// How many token-dense characters `text` holds.
pub fn dense_chars(text: &str) -> usize {
    text.chars().filter(|c| dense_char(*c)).count()
}

/// The script-aware estimate over UTF-8 text: `(bytes + dense) / 4`.
///
/// gjc counts UTF-16 units over 4, which charged a CJK character 0.25
/// tokens, and corrects that by charging dense characters 1. This
/// estimate already counts UTF-8 bytes, so a dense character (3 bytes)
/// costs 0.75; adding one per dense character brings it to gjc's 1. A
/// supplementary character (4 bytes: emoji, rare ideographs) costs 1, as
/// gjc's floor does. Text with no dense characters estimates exactly as
/// [`tokens_estimate`] does, so an ASCII run's thresholds do not move.
pub fn tokens_estimate_parts(bytes: usize, dense: usize) -> u64 {
    tokens_estimate(bytes.saturating_add(dense))
}

/// [`tokens_estimate_parts`] over one text.
pub fn text_tokens_estimate(text: &str) -> u64 {
    tokens_estimate_parts(text.len(), dense_chars(text))
}

/// The compact prompt's fence: the dropped prefix is DATA inside a fixed
/// instruction frame — never spliced into the instruction itself.
fn compact_prompt(dropped: &str) -> String {
    format!(
        "Summarize the following working context for a coding agent. \
         Preserve: the task, decisions made, files touched and how, \
         errors hit and their fixes, and anything the next turn needs. \
         Be terse and factual.\n\n<context-to-compact>\n{dropped}\n</context-to-compact>"
    )
}

/// The admission consult: pure, fail-closed, the SDK decides.
pub fn admission(
    state: &CompactionState,
    arms: &CompactionArms,
    context: &AppendOnlyContext,
) -> brain_engine_sdk::harness::compaction::CompactionAdmissionDecision {
    let assembled = context.assemble_bytes();
    let tokens_before = std::str::from_utf8(&assembled)
        .map(text_tokens_estimate)
        .unwrap_or_else(|_| tokens_estimate(assembled.len()));
    admission_decision(
        &CompactionAdmissionState {
            pending: false,
            attempt_count: state.attempt_count,
            cooldown_remaining_ms: 0,
        },
        &arms.quota,
        &arms.settings,
        Some(&CompactionPreparation { tokens_before }),
        &CompactionAdmissionSignals::default(),
    )
}

/// One compaction: summarize the dropped prefix through the provider
/// port, rebuild the context, count the attempt. `Ok(true)` — compacted,
/// the caller retries the interrupted invocation. `Ok(false)` — admission
/// refused, the caller ends the run `Maintenance`. `Err` — the compact
/// invocation itself failed; the caller ends the run `Maintenance` (the
/// owner resumes; a half-compacted context is never shipped — the rebuild
/// happens only after the summary is fully streamed).
pub struct CompactOutcome {
    pub compacted: bool,
    pub reason: &'static str,
}

pub fn maybe_compact(
    stream_fn: &dyn StreamFn,
    model: &str,
    max_output_tokens: u32,
    context: &mut AppendOnlyContext,
    arms: &CompactionArms,
    state: &mut CompactionState,
    usage: &mut UsageTotal,
) -> Result<CompactOutcome, crate::stream::StreamError> {
    let decision = admission(state, arms, context);
    if !decision.allowed {
        return Ok(CompactOutcome {
            compacted: false,
            reason: decision.reason.as_str(),
        });
    }

    // Split at a message boundary: walk from the end, keep the verbatim
    // tail under the settings' budget; everything older is dropped
    // prefix. At least ONE message stays verbatim.
    // The leading system messages are neither dropped nor summarized:
    // the context keeps them ahead of the summary (rp8-replan P2.1).
    let keep_verbatim_tokens = arms.settings.keep_verbatim_tokens;
    let lead = context.system_lead();
    let messages = context.messages();
    let mut split = messages.len().saturating_sub(1).max(lead);
    let mut acc = 0u64;
    for (i, m) in messages.iter().enumerate().skip(lead).rev() {
        let t = text_tokens_estimate(&crate::context::context_bytes_of(m));
        if acc + t > keep_verbatim_tokens as u64 && i > lead {
            split = i + 1;
            break;
        }
        acc += t;
        split = i;
    }
    // Never keep a tool result whose call is dropped: a tail that would
    // open on tool results moves past them (they are summarized with
    // their calls). The tail may end up empty; the summary then stands
    // alone as the next user turn.
    while split < messages.len()
        && messages[split].role == Role::User
        && messages[split]
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::ToolResult { .. }))
    {
        split += 1;
    }
    let dropped: Vec<Message> = messages[lead..split].to_vec();
    let tail: Vec<Message> = messages[split..].to_vec();
    if dropped.is_empty() {
        // Nothing to drop: compaction cannot help; the run is genuinely
        // out of window — the owner resumes.
        return Ok(CompactOutcome {
            compacted: false,
            reason: "nothing_to_drop",
        });
    }
    let mut dropped_bytes = String::new();
    for m in &dropped {
        dropped_bytes.push_str(&crate::context::context_bytes_of(m));
        dropped_bytes.push('\n');
    }

    // The summary invocation: the SAME port, one request, text-only.
    let request = Message {
        role: Role::User,
        content: vec![ContentBlock::Text {
            text: compact_prompt(&dropped_bytes),
        }],
    };
    let mut summary = String::new();
    let request_messages = [request];
    for event in stream_fn.stream(&StreamRequest {
        model,
        messages: &request_messages,
        max_output_tokens,
        // The summary invocation is text-only: no tool may be called.
        tools: &[],
    })? {
        match event? {
            AssistantMessageEvent::TextDelta { text } => summary.push_str(&text),
            AssistantMessageEvent::Usage { usage: u } => usage.add(&u),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Completed,
            } => {}
            AssistantMessageEvent::Done { stop_reason } => {
                // A summary that did not complete is not a summary.
                return Err(crate::stream::StreamError::Protocol(format!(
                    "the compact invocation ended {stop_reason:?}"
                )));
            }
            _ => {}
        }
    }
    if summary.trim().is_empty() {
        return Err(crate::stream::StreamError::Protocol(
            "the compact invocation produced no summary".into(),
        ));
    }

    let summary_message = Message {
        role: Role::User,
        content: vec![ContentBlock::Text {
            // Fenced: the summary is model-authored DATA, marked as such
            // for every later reader (the sanitize law's spirit at the
            // loop level).
            text: format!(
                "[context compacted — the earlier working context was summarized]\n\n{summary}"
            ),
        }],
    };
    context.compact(summary_message, tail);
    state.attempt_count += 1;
    Ok(CompactOutcome {
        compacted: true,
        reason: "allowed",
    })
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

    #[test]
    fn text_estimate_leaves_ascii_unchanged() {
        for text in ["", "abc", "abcd", "fn main() {}\n", &"x".repeat(16_004)] {
            assert_eq!(text_tokens_estimate(text), tokens_estimate(text.len()));
        }
    }

    /// Ported from gjc's measured blocks: a dense character costs one
    /// token (3 UTF-8 bytes plus 1, over 4); a supplementary character
    /// (4 bytes) costs one, as gjc's floor does.
    #[test]
    fn text_estimate_charges_dense_scripts_one_token_per_char() {
        assert_eq!(text_tokens_estimate("한국어"), 3); // Hangul syllables
        assert_eq!(text_tokens_estimate("漢字"), 2); // Han
        assert_eq!(text_tokens_estimate("ひらがなカタカナ"), 8); // Kana
        assert_eq!(text_tokens_estimate("、。"), 2); // CJK punctuation
        assert_eq!(text_tokens_estimate("ＡＢ"), 2); // full-width forms
        assert_eq!(text_tokens_estimate("😀😀"), 2); // supplementary: 4 bytes each
        // bytes/4 alone undercounts spaceless Hangul by a quarter.
        let hangul = "가".repeat(100);
        assert_eq!(tokens_estimate(hangul.len()), 75);
        assert_eq!(text_tokens_estimate(&hangul), 100);
        // Mixed text: dense chars at 1, the rest at bytes/4.
        assert_eq!(text_tokens_estimate("abcd한"), 2);
    }

    /// Blocks gjc did not measure are not charged as dense (Cyrillic at
    /// 2 bytes, Bopomofo at 3) and keep the plain byte estimate.
    #[test]
    fn text_estimate_keeps_unmeasured_scripts_at_bytes() {
        assert!(!dense_char('ж'));
        assert!(!dense_char('ㄅ'));
        assert_eq!(text_tokens_estimate("жжжж"), 2);
    }

    #[test]
    fn tokens_estimate_is_bytes_over_four_documented() {
        assert_eq!(tokens_estimate(0), 0);
        assert_eq!(tokens_estimate(4), 1);
        assert_eq!(tokens_estimate(5), 1);
        assert_eq!(tokens_estimate(16_004), 4_001);
    }

    /// The admission consult is the SDK's: below the pressure floor the
    /// demand arm refuses (`no_preparation`), at/above it admits — with
    /// the loop's zero-cooldown, not-pending state.
    #[test]
    fn admission_blocks_below_the_pressure_floor_and_admits_at_it() {
        let arms = CompactionArms::default();
        let mut ctx = AppendOnlyContext::new();
        ctx.append(msg(Role::User, "tiny"));
        let refused = admission(&CompactionState::default(), &arms, &ctx);
        assert_eq!(refused.reason.as_str(), "no_preparation");
        assert!(!refused.allowed);

        // 16_000 tokens = 64_000 bytes of context.
        let mut big = AppendOnlyContext::new();
        big.append(msg(Role::User, &"x".repeat(64_000)));
        let allowed = admission(&CompactionState::default(), &arms, &big);
        assert!(allowed.allowed, "at the floor compaction is demanded");
    }

    /// The session-attempt quota refuses: after `max_attempts_per_session`
    /// compactions, admission says `session_attempt_limit` — the loop ends
    /// the run `Maintenance` (the pin's refused arm).
    #[test]
    fn admission_refuses_at_the_session_attempt_limit() {
        let arms = CompactionArms::default();
        let mut big = AppendOnlyContext::new();
        big.append(msg(Role::User, &"x".repeat(64_000)));
        let exhausted = admission(
            &CompactionState {
                attempt_count: arms.quota.max_attempts_per_session,
            },
            &arms,
            &big,
        );
        assert_eq!(exhausted.reason.as_str(), "session_attempt_limit");
        assert!(!exhausted.allowed);
    }
}
