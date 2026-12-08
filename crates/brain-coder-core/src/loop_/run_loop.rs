//! The turn loop (RP5) — the port of gjc's `runLoopBody` (:1237): the
//! two-level loop (outer follow-up turns × inner tool rounds), the staged
//! attempts, the breakers, the steer/follow-up queues, and the event
//! emission, all SYNC — a pull state machine over the [`StreamFn`] port.
//! No tokio, no `async` (compile-level: the crate carries no tokio
//! dependency; the seam owns it at RP6).
//!
//! Standing laws this file enforces: the loop never marks itself accepted
//! (the verdict is `brain-executor-core`'s); steering lands at the next
//! boundary, never mid-stream; cancel ends `Cancelled`, never `Completed`
//! (A4 rehearsal — the real seam enforces it at RP6); every provider
//! invocation is a staged attempt, so a retryable failure leaves no
//! partial events behind.

use std::collections::VecDeque;
use std::sync::Mutex;

use brain_engine_sdk::env::{Concurrency, ExecutionEnv};

use crate::context::AppendOnlyContext;
use crate::events::{AgentEvent, StopReason};
use crate::loop_::accounting::UsageTotal;
use crate::loop_::attempts::ManagedAttempt;
use crate::loop_::breakers::{InvalidPromptBreaker, MalformedBreaker, MalformedDecision};
use crate::loop_::compact::{CompactOutcome, CompactionArms, CompactionState, maybe_compact};
use crate::protocol::{ContentBlock, Message, Role};
use crate::stream::{
    AssistantMessageEvent, StreamError, StreamFn, StreamRequest, ToolArgsAssembler, ToolSpec,
};
use crate::tools::ToolRegistry;

/// The loop's budget: the maximum PROVIDER TURNS per run (gjc's
/// max_turns).
#[derive(Debug, Clone)]
pub struct LoopConfig {
    pub max_turns: usize,
    /// The harmony-leak circuits arm ONLY for harmony-token providers.
    pub harmony_guard: bool,
    /// The model id the provider port receives.
    pub model: String,
    /// The output-token ceiling the provider port receives.
    pub max_output_tokens: u32,
    /// The caller's retry policy: how many retryable provider failures
    /// may discard their attempt and retry before the run pauses (gjc's
    /// ManagedAttemptDecision::Retry, bounded).
    pub max_retries: usize,
    /// Mid-run compaction (RP7, maintainContext's shape): `None` keeps
    /// the RP5 posture — an overflow ends the run `Maintenance` and the
    /// owner resumes. `Some(arms)` arms the admission-gated compact: at
    /// an overflow the loop consults the SDK's admission, and a refusal
    /// from admission is the only thing that still ends `Maintenance`.
    pub compaction: Option<CompactionArms>,
    /// Tell the model its remaining turns when 5 and 1 remain (rp8-replan
    /// P2.2): a short note rides the tool results, after the stable
    /// prefix. Off in `Default`, on in `LoopConfig::coding`, whose system
    /// prompt promises it.
    pub budget_nudges: bool,
    /// The repeat detector (rp8-replan P4.1): the same call (tool and
    /// arguments) since the last successful edit is warned the 3rd time
    /// and ends the run `stalled` the 4th time, without running.
    pub stall_detector: bool,
    /// One nudge after this turn's results when no edit or write has
    /// succeeded yet (rp8-replan P4.2); `None` is off.
    pub no_edit_nudge_at: Option<usize>,
    /// Calls to tools that are not offered end the run at this many
    /// (rp8-replan P4.3, D4); each is refused with the offered list.
    /// `None` keeps only the malformed breaker.
    pub unoffered_strikes: Option<usize>,
    /// Output-cap recovery: a turn the wire cut off at the output cap
    /// runs no tool; the model is told and tries again. A cut-off text
    /// reply is kept and continued. This many cut-off turns in a row end
    /// the run (`output_cap`). `None` ends the run on the first, as the
    /// wire stop it is.
    pub output_cap_strikes: Option<usize>,
    /// The completion gate: a reply with no tool call does not end the
    /// run. One harness note is appended at the end of the context (what
    /// was changed is re-read against the brief; with no edit, the edit
    /// is asked for), the model's next turn proceeds, and its next final
    /// reply ends the run. The gate fires once and its turn counts
    /// against the budget and the wall cap.
    pub completion_gate: bool,
    /// Proactive tool-result clearing (rp8-replan P3.1): past the
    /// threshold, old results become one-line stubs in one batch.
    pub clear_tool_results: Option<ClearPolicy>,
    /// The per-run wall cap, checked at each turn start: past it the run
    /// ends `wall_cap` (paused) before the next request. A turn already
    /// in flight finishes, so a run can overrun by at most one turn.
    /// `None` is no cap.
    pub max_wall: Option<std::time::Duration>,
    /// The wait before a retry of a retryable provider fault: this base,
    /// doubled per retry already spent this run, capped at
    /// [`RETRY_BACKOFF_CAP`]. The wait checks the cancel closure every
    /// [`RETRY_BACKOFF_SLICE`]. Overflow compaction and the invalid-prompt
    /// resend never wait. `None` retries at once (the RP5 posture).
    pub retry_backoff: Option<std::time::Duration>,
}

/// The longest single retry wait.
pub const RETRY_BACKOFF_CAP: std::time::Duration = std::time::Duration::from_secs(30);
/// How often a retry wait checks for cancellation.
pub const RETRY_BACKOFF_SLICE: std::time::Duration = std::time::Duration::from_millis(50);
/// The coding preset's retry base: 2 s, then 4 s, then 8 s.
pub const CODING_RETRY_BACKOFF: std::time::Duration = std::time::Duration::from_secs(2);
/// The coding preset's retry budget.
pub const CODING_MAX_RETRIES: usize = 3;

/// The wait before retry number `spent + 1`: `base * 2^spent`, capped.
pub fn retry_delay(base: std::time::Duration, spent: usize) -> std::time::Duration {
    let factor = 1u32 << spent.min(16);
    base.saturating_mul(factor).min(RETRY_BACKOFF_CAP)
}

/// The wait before a retry after a provider fault (gjc port 10): the
/// longer of the configured backoff and the server's `Retry-After`,
/// capped at [`RETRY_BACKOFF_CAP`]. A server hint is honored even when
/// the config has no backoff: retrying sooner than the server asked only
/// spends a retry on another refusal. `None` means retry at once.
pub fn fault_wait(
    base: Option<std::time::Duration>,
    spent: usize,
    hint: Option<std::time::Duration>,
) -> Option<std::time::Duration> {
    let own = base.map(|b| retry_delay(b, spent));
    match (own, hint) {
        (None, None) => None,
        (own, hint) => Some(
            own.unwrap_or_default()
                .max(hint.unwrap_or_default())
                .min(RETRY_BACKOFF_CAP),
        ),
    }
}

/// Sleep `delay` in slices, returning early once `cancel` answers true.
fn backoff_wait(delay: std::time::Duration, cancel: &dyn Fn() -> bool) {
    let until = std::time::Instant::now() + delay;
    loop {
        if cancel() {
            return;
        }
        let now = std::time::Instant::now();
        if now >= until {
            return;
        }
        std::thread::sleep(RETRY_BACKOFF_SLICE.min(until - now));
    }
}

/// When and how much to clear (P3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClearPolicy {
    /// The context estimate (bytes/4) past which a batch fires.
    pub threshold_tokens: usize,
    /// The most recent results always kept whole.
    pub keep_last: usize,
    /// After a batch, the next one waits until the estimate has grown
    /// this much past the size the batch left; until then the prompt
    /// stays stable, even above the threshold.
    pub rearm_growth_tokens: usize,
}

/// The coding preset's clearing policy: 52k tokens (on a 64k window,
/// leaving room for one full reply and one capped tool result), the
/// last 4 results kept, the next batch only after 8k of growth.
/// Engines serving hybrid models (linear attention or a sliding window)
/// re-read from an earlier prompt end after any batch, so batches are
/// kept rare.
pub const DEFAULT_CLEAR_POLICY: ClearPolicy = ClearPolicy {
    threshold_tokens: 52_000,
    keep_last: 4,
    rearm_growth_tokens: 8_000,
};

impl LoopConfig {
    /// The coding preset the bench and `brain coder print` share
    /// (rp8-replan P2-P4): the budget nudges, the repeat detector, and
    /// compaction armed.
    pub fn coding(max_turns: usize) -> Self {
        Self {
            max_turns,
            compaction: Some(CompactionArms::default()),
            budget_nudges: true,
            stall_detector: true,
            no_edit_nudge_at: Some(NO_EDIT_NUDGE_TURN),
            unoffered_strikes: Some(UNOFFERED_STRIKES),
            output_cap_strikes: Some(OUTPUT_CAP_STRIKES),
            completion_gate: true,
            clear_tool_results: Some(DEFAULT_CLEAR_POLICY),
            max_retries: CODING_MAX_RETRIES,
            retry_backoff: Some(CODING_RETRY_BACKOFF),
            ..Self::default()
        }
    }
}

/// Why a run ended, finer than [`StopReason`] (which stays the closed,
/// ported vocabulary): the bench records it as its own categorical field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndDetail {
    /// The model replied with no tool call.
    Completed,
    /// The turn budget ran out.
    TurnBudget,
    /// Retryable provider faults outlasted the retry budget.
    RetriesExhausted,
    /// A second invalid-prompt refusal.
    InvalidPrompt,
    /// An overflow compaction could not rescue.
    Overflow,
    /// The wire itself ended the turn paused or in maintenance.
    WireStopped,
    /// A stream ended without its terminal event.
    NoTerminalEvent,
    /// Five consecutive all-malformed turns.
    MalformedTerminal,
    /// The repeat detector ended the run.
    Stalled,
    /// Too many calls to tools that are not offered (D4).
    UnofferedTools,
    /// The per-run wall cap passed (checked at a turn start).
    WallCap,
    /// Too many turns in a row cut off at the output cap.
    OutputCap,
    /// Cancelled.
    Cancelled,
}

impl Default for LoopConfig {
    fn default() -> Self {
        Self {
            max_turns: 16,
            harmony_guard: false,
            model: "coder".into(),
            max_output_tokens: 8192,
            max_retries: 2,
            compaction: None,
            budget_nudges: false,
            stall_detector: false,
            no_edit_nudge_at: None,
            unoffered_strikes: None,
            output_cap_strikes: None,
            completion_gate: false,
            clear_tool_results: None,
            max_wall: None,
            retry_backoff: None,
        }
    }
}

/// The steer/follow-up queues (gjc agent.ts:334-335). Shared behind a
/// mutex so a TOOL RUNNER (and the seam, at RP6) can push mid-turn; the
/// loop drains at boundaries only — steering never lands mid-stream.
///
/// Steer (agent.ts:945): delivered after the CURRENT tool execution,
/// skipping the batch's remaining tools. Follow-up (agent.ts:960):
/// delivered only when the agent has no more tool calls.
#[derive(Default)]
pub struct LoopQueues {
    steering: Mutex<VecDeque<Message>>,
    follow_up: Mutex<VecDeque<Message>>,
}

impl LoopQueues {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn steer(&self, message: Message) {
        self.steering
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(message);
    }

    pub fn follow_up(&self, message: Message) {
        self.follow_up
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(message);
    }

    fn drain_steering(&self) -> Vec<Message> {
        // A poisoned queue degrades to empty: steering is advisory, and
        // the loop must not wedge on it.
        self.steering
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }

    fn pending_steering(&self) -> bool {
        self.steering.lock().map(|q| !q.is_empty()).unwrap_or(false)
    }

    fn drain_follow_up(&self) -> Vec<Message> {
        self.follow_up
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }
}

/// One tool call the assistant emitted, assembled from the stream.
#[derive(Debug, Clone)]
struct PendingCall {
    id: String,
    name: String,
    arguments_json: String,
    /// The arguments assembled as JSON at the call's end. A call that
    /// never ended, or whose bytes are not JSON, is replayed as `{}` and
    /// refused without running (rp8-replan S6 prep, S2 §4c).
    args_ok: bool,
}

/// The run's outcome: the terminal reason, the aggregated usage, the
/// turns spent, and the final context (the caller persists it via the
/// roll).
#[derive(Debug)]
pub struct RunOutput {
    pub stop_reason: StopReason,
    pub usage: UsageTotal,
    pub turns: usize,
    /// The categorical end reason (rp8-replan P4.1, D5).
    pub end: EndDetail,
}

/// The most tool-call slots one message may open. The slot index is the
/// wire's, and it sizes the loop's call table, so it is bounded here.
pub const MAX_TOOL_CALL_SLOTS: u32 = 64;

fn tool_slot_out_of_range(event: &AssistantMessageEvent) -> bool {
    let index = match event {
        AssistantMessageEvent::ToolCallStart { index, .. }
        | AssistantMessageEvent::ToolCallArgsDelta { index, .. }
        | AssistantMessageEvent::ToolCallEnd { index } => *index,
        _ => return false,
    };
    index >= MAX_TOOL_CALL_SLOTS
}

/// The most of one tool result the model sees, in bytes (rp8-replan
/// pre-S7, operator: "Raise to 16 KiB"; it was 200 since RP5). A longer
/// result is cut on a char boundary and ends in a marker the model sees.
pub const MODEL_RESULT_CAP: usize = 16 * 1024;

/// The display preview the update event carries, in bytes (unchanged).
pub const DISPLAY_PREVIEW_CAP: usize = 200;

/// The longest prefix of `text` within `max` bytes that ends on a char
/// boundary: a byte cut inside `→` panicked the loop (rp8-replan S6).
fn cut_on_char(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The two-level loop. Emits [`AgentEvent`]s through `emit` in the order
/// the plan pins (turn_start / deltas / tool_execution_* / turn_end /
/// agent_end), folds usage, and honors the breaker budgets.
pub struct LoopDeps<'a> {
    pub stream_fn: &'a dyn StreamFn,
    pub registry: &'a ToolRegistry<'a>,
    pub env: &'a ExecutionEnv,
    pub queues: &'a LoopQueues,
    pub cancel: &'a dyn Fn() -> bool,
    pub config: &'a LoopConfig,
    pub emit: &'a mut dyn FnMut(&AgentEvent),
}

pub fn run_loop(deps: LoopDeps<'_>, context: &mut AppendOnlyContext) -> RunOutput {
    let LoopDeps {
        stream_fn,
        registry,
        env,
        queues,
        cancel,
        config,
        emit,
    } = deps;
    let mut usage = UsageTotal::default();
    let mut turns = 0usize;
    let started = std::time::Instant::now();
    // The context estimate the last clearing batch left (None: none yet).
    let mut clear_floor: Option<u64> = None;
    // Turns in a row the wire cut off at the output cap.
    let mut capped_in_row = 0usize;
    // The engine's own prompt count at the last request, and the message
    // count it covered: the clearing estimate's calibration.
    let mut engine_base: Option<(u64, usize)> = None;
    let mut malformed = MalformedBreaker::default();
    let mut invalid_prompt = InvalidPromptBreaker::default();
    let mut retries_left = config.max_retries;
    let mut harmony = crate::loop_::breakers::HarmonyBreaker::new(config.harmony_guard);
    let mut compaction_state = CompactionState::default();
    // Set on every exit path — the initial value is never read.
    #[allow(unused_assignments)]
    let mut stop_reason = StopReason::Completed;
    #[allow(unused_assignments)]
    let mut end = EndDetail::Completed;
    // The repeat detector's counts, keyed by (tool, canonical arguments),
    // since the last successful edit or write.
    let mut repeats: std::collections::HashMap<(String, String), usize> =
        std::collections::HashMap::new();
    // Whether any edit or write has succeeded this run (P4.2).
    let mut edited = false;
    // Calls to tools that are not offered, this run (P4.3).
    let mut unoffered = 0usize;
    // Whether the completion gate has fired (once per run).
    let mut gated = false;

    'outer: loop {
        // The boundary cancel check (A4 rehearsal): the real seam drops
        // the receiver; the rehearsal uses the token.
        if cancel() {
            stop_reason = StopReason::Cancelled;
            end = EndDetail::Cancelled;
            break 'outer;
        }
        if let Some(cap) = config.max_wall
            && started.elapsed() >= cap
        {
            // The wall cap: the owner resumes — Paused, the workspace as
            // the last turn left it.
            stop_reason = StopReason::Paused;
            end = EndDetail::WallCap;
            break 'outer;
        }
        if turns >= config.max_turns {
            // Budget exhaustion (max_turns): the owner resumes — Paused.
            // The counter stays at the turns actually SERVED.
            stop_reason = StopReason::Paused;
            end = EndDetail::TurnBudget;
            break 'outer;
        }
        turns += 1;
        emit(&AgentEvent::TurnStart);

        // Proactive clearing, before the request is built: one batch when
        // the estimate passes the threshold. After a batch, the next waits
        // until the context has grown by the re-arm margin past what the
        // batch left; when the kept results alone stay above the
        // threshold, the prompt stays stable instead of sliding the stub
        // forward every turn (which defeats the engine's prefix cache).
        if let Some(policy) = config.clear_tool_results {
            let estimate = context_estimate(context, engine_base);
            // A context that shrank (a compaction) lowers the floor.
            if let Some(floor) = clear_floor
                && estimate < floor
            {
                clear_floor = Some(estimate);
            }
            let armed = clear_floor
                .is_none_or(|floor| estimate > floor + policy.rearm_growth_tokens as u64);
            if armed && estimate > policy.threshold_tokens as u64 {
                let calls = call_index(context.messages());
                let stub = |id: &str| cleared_stub(calls.get(id));
                let prefix_before = engine_base
                    .map(|(_, at)| context.sent_bytes_from(0) - context.sent_bytes_from(at));
                let stale = crate::loop_::stale::stale_call_ids(context.messages(), &env.root);
                if context.clear_tool_results(policy.keep_last, &stale, &stub) > 0 {
                    // What the batch removed before the calibration point
                    // comes off the engine's count too.
                    if let (Some((tokens, at)), Some(before)) = (engine_base, prefix_before) {
                        let after = context.sent_bytes_from(0) - context.sent_bytes_from(at);
                        let removed =
                            crate::loop_::compact::tokens_estimate(before.saturating_sub(after));
                        engine_base = Some((tokens.saturating_sub(removed), at));
                    }
                    // A cleared result may be asked for again: that is
                    // not a repeat.
                    repeats.clear();
                    clear_floor = Some(context_estimate(context, engine_base));
                }
            }
        }

        // ── the inner turn: one staged provider invocation ──────────
        let tool_specs: Vec<ToolSpec> = registry.defs().iter().map(ToolSpec::from_def).collect();
        let request = StreamRequest {
            model: &config.model,
            messages: context.messages(),
            max_output_tokens: config.max_output_tokens,
            tools: &tool_specs,
        };
        let mut attempt = ManagedAttempt::new();
        let mut text = String::new();
        let mut thinking = String::new();
        // Reasoning blocks the wire closed (rp8-replan W4: thinking, signed
        // or not, and redacted), in WIRE order — the replay needs it;
        // `thinking` holds the still-open tail.
        let mut reasoning: Vec<ContentBlock> = Vec::new();
        let mut calls: Vec<PendingCall> = Vec::new();
        let mut assembler = ToolArgsAssembler::default();
        let mut wire_stop: Option<StopReason> = None;
        // The engine's prompt count for this request (its usage report).
        let sent_at = context.messages().len();
        let mut engine_prompt = 0u64;

        let stream_result = stream_fn.stream(&request);
        match stream_result {
            Err(e) => {
                attempt.discard();
                match on_failure(
                    &e,
                    stream_fn,
                    config,
                    context,
                    &mut usage,
                    &mut compaction_state,
                    &mut invalid_prompt,
                    &mut retries_left,
                ) {
                    step @ (FailureStep::Retry | FailureStep::RetryAfterFault { .. }) => {
                        // A retry may follow a compaction: the old
                        // calibration point no longer holds.
                        if let FailureStep::RetryAfterFault { spent, hint } = step
                            && let Some(wait) = fault_wait(config.retry_backoff, spent, hint)
                        {
                            backoff_wait(wait, cancel);
                        }
                        engine_base = None;
                        turns -= 1;
                        continue 'outer;
                    }
                    FailureStep::Stop(reason, detail) => {
                        stop_reason = reason;
                        end = detail;
                        break 'outer;
                    }
                }
            }
            Ok(events) => {
                for event in events {
                    // The slot index comes off the wire and sizes the call
                    // table: past the cap it is a protocol fault, never an
                    // allocation the engine chooses.
                    let event = match event {
                        Ok(e) if tool_slot_out_of_range(&e) => Err(StreamError::Protocol(format!(
                            "a tool call slot index past {MAX_TOOL_CALL_SLOTS}"
                        ))),
                        other => other,
                    };
                    let event = match event {
                        Ok(e) => e,
                        Err(e) => {
                            // A mid-stream failure: retryable provider
                            // faults discard the attempt (gjc's
                            // retryable_discarded shape — the caller's
                            // policy retries the RUN).
                            attempt.discard();
                            match on_failure(
                                &e,
                                stream_fn,
                                config,
                                context,
                                &mut usage,
                                &mut compaction_state,
                                &mut invalid_prompt,
                                &mut retries_left,
                            ) {
                                step @ (FailureStep::Retry
                                | FailureStep::RetryAfterFault { .. }) => {
                                    if let FailureStep::RetryAfterFault { spent, hint } = step
                                        && let Some(wait) =
                                            fault_wait(config.retry_backoff, spent, hint)
                                    {
                                        backoff_wait(wait, cancel);
                                    }
                                    engine_base = None;
                                    turns -= 1;
                                    continue 'outer;
                                }
                                FailureStep::Stop(reason, detail) => {
                                    stop_reason = reason;
                                    end = detail;
                                    break 'outer;
                                }
                            }
                        }
                    };
                    match event {
                        AssistantMessageEvent::TextDelta { text: t } => {
                            text.push_str(&t);
                            attempt.stage(AgentEvent::TextDelta { text: t });
                        }
                        AssistantMessageEvent::ThinkingDelta { text: t } => {
                            thinking.push_str(&t);
                            attempt.stage(AgentEvent::ThinkingDelta { text: t });
                        }
                        // Not shown: kept for the wire's replay only.
                        AssistantMessageEvent::ThinkingBlockEnd { signature } => {
                            let text = std::mem::take(&mut thinking);
                            let signature = signature.filter(|s| !s.is_empty());
                            if !text.is_empty() || signature.is_some() {
                                reasoning.push(ContentBlock::Thinking { text, signature });
                            }
                        }
                        AssistantMessageEvent::RedactedThinking { data } => {
                            // An open thinking tail precedes it on the wire.
                            if !thinking.is_empty() {
                                reasoning.push(ContentBlock::Thinking {
                                    text: std::mem::take(&mut thinking),
                                    signature: None,
                                });
                            }
                            reasoning.push(ContentBlock::RedactedThinking { data });
                        }
                        AssistantMessageEvent::ToolCallStart { index, id, name } => {
                            assembler.start(index, &id, &name);
                            while calls.len() <= index as usize {
                                calls.push(PendingCall {
                                    id: String::new(),
                                    name: String::new(),
                                    arguments_json: String::new(),
                                    args_ok: false,
                                });
                            }
                            calls[index as usize] = PendingCall {
                                id,
                                name,
                                arguments_json: String::new(),
                                args_ok: false,
                            };
                        }
                        AssistantMessageEvent::ToolCallArgsDelta {
                            index,
                            args_fragment,
                        } => {
                            assembler.push(index, &args_fragment);
                        }
                        AssistantMessageEvent::ToolCallEnd { index } => {
                            assembler.end(index);
                            // Malformed arguments degrade the slot to an
                            // empty object, D-7's shape: never "" (a wire
                            // that parses it answers 500 on every later
                            // turn). The call is refused, not run.
                            let finished = assembler.finish(index);
                            if let Some(call) = calls.get_mut(index as usize) {
                                call.args_ok = finished.is_ok();
                                call.arguments_json = finished.unwrap_or_else(|_| "{}".to_string());
                            }
                        }
                        AssistantMessageEvent::Usage { usage: u } => {
                            engine_prompt += u.input + u.cache_read + u.cache_write;
                            usage.add(&u);
                        }
                        AssistantMessageEvent::Done { stop_reason: r } => wire_stop = Some(r),
                    }
                }
            }
        }

        // The attempt survived: its usage is the new calibration point.
        if engine_prompt > 0 {
            engine_base = Some((engine_prompt, sent_at));
        }
        // Flush the staged events in order.
        if let Some(staged) = attempt.flush() {
            for e in staged.iter() {
                emit(e);
            }
        }

        // Harmony-leak check (armed only for harmony providers): the
        // text carries the leak markers the caller's detector names —
        // the loop consults the breaker with the recovered flag the
        // caller would compute. In the crate the arm is the config.
        if let Some(decision) = harmony_leak_check(&mut harmony, &text) {
            match decision {
                crate::loop_::breakers::HarmonyDecision::TruncateResume => {
                    // Replace the contaminated text with the truncated
                    // recovered form and continue.
                    text.truncate(text.find("<|").unwrap_or(text.len()));
                    continue 'outer;
                }
                crate::loop_::breakers::HarmonyDecision::AbortRetry => {
                    // Drop the contaminated message: nothing was appended
                    // yet (the flush above emitted events, but the CONTEXT
                    // append happens below) — retry the invocation.
                    turns -= 1;
                    continue 'outer;
                }
                crate::loop_::breakers::HarmonyDecision::Escalate
                | crate::loop_::breakers::HarmonyDecision::Disarmed => {}
            }
        }

        // Output-cap recovery: every provider maps its length stop to
        // Paused. Such a turn runs no tool and keeps no half-written call;
        // a cut-off text reply is kept. The model is told in one note at
        // the end of the context, so the prompt only grows and the
        // engine's cache resumes where the last prompt ended.
        if let Some(limit) = config.output_cap_strikes {
            if wire_stop == Some(StopReason::Paused) {
                capped_in_row += 1;
                let text_only = calls.is_empty() && !text.is_empty();
                if text_only {
                    let mut blocks = vec![ContentBlock::Text { text: text.clone() }];
                    blocks.extend(reasoning.iter().cloned());
                    if !thinking.is_empty() {
                        blocks.push(ContentBlock::Thinking {
                            text: thinking.clone(),
                            signature: None,
                        });
                    }
                    context.append(Message {
                        role: Role::Assistant,
                        content: blocks,
                    });
                }
                emit(&AgentEvent::TurnEnd);
                if capped_in_row >= limit {
                    stop_reason = StopReason::Paused;
                    end = EndDetail::OutputCap;
                    break 'outer;
                }
                let cap = config.max_output_tokens;
                let note = if text_only {
                    format!(
                        "[harness] Your last reply reached the output limit ({cap} tokens). \
                         Continue from where it stopped."
                    )
                } else {
                    format!(
                        "[harness] Your last reply reached the output limit ({cap} tokens) \
                         before it finished, so no tool ran. Do the next step in a smaller \
                         piece: one short edit or write per call."
                    )
                };
                context.append(Message {
                    role: Role::User,
                    content: vec![ContentBlock::Text { text: note }],
                });
                continue 'outer;
            }
            capped_in_row = 0;
        }

        // Commit the assistant reply to the context.
        let mut blocks: Vec<ContentBlock> = Vec::new();
        if !text.is_empty() {
            blocks.push(ContentBlock::Text { text: text.clone() });
        }
        blocks.extend(reasoning.iter().cloned());
        if !thinking.is_empty() {
            blocks.push(ContentBlock::Thinking {
                text: thinking.clone(),
                signature: None,
            });
        }
        // A slot no call opened (a gap below a higher index) is not a call:
        // it never runs and never replays.
        calls.retain(|c| !(c.id.is_empty() && c.name.is_empty()));
        let mut malformed_count = 0usize;
        // A call that never reached its end replays as an empty object too.
        for call in calls.iter_mut().filter(|c| !c.args_ok) {
            call.arguments_json = "{}".to_string();
        }
        for call in &calls {
            let known = registry.defs().iter().any(|d| d.name == call.name);
            if !known {
                malformed_count += 1;
            }
            blocks.push(ContentBlock::ToolUse {
                id: call.id.clone(),
                name: call.name.clone(),
                arguments_json: call.arguments_json.clone(),
            });
        }
        context.append(Message {
            role: Role::Assistant,
            content: blocks,
        });

        emit(&AgentEvent::TurnEnd);

        // ── the wire's own stop reason ──────────────────────────────
        match wire_stop {
            Some(StopReason::Paused) | Some(StopReason::Maintenance) => {
                stop_reason = wire_stop.unwrap_or(StopReason::Paused);
                end = EndDetail::WireStopped;
                break 'outer;
            }
            Some(StopReason::Cancelled) => {
                stop_reason = StopReason::Cancelled;
                end = EndDetail::Cancelled;
                break 'outer;
            }
            Some(StopReason::Completed) => {}
            None => {
                // A stream that ended without Done is a protocol fault —
                // the run pauses rather than inventing completion.
                stop_reason = StopReason::Paused;
                end = EndDetail::NoTerminalEvent;
                break 'outer;
            }
        }

        // ── the tool round ──────────────────────────────────────────
        if calls.is_empty() {
            // No tool calls: the model finished. Steering first (it
            // lands at the boundary as the next user message), then one
            // follow-up (only when the agent has no more tool calls).
            if queues.pending_steering() {
                for m in queues.drain_steering() {
                    context.append(m);
                }
                continue 'outer;
            }
            let follow = queues.drain_follow_up();
            if let Some(m) = follow.into_iter().next() {
                context.append(m);
                continue 'outer;
            }
            // The completion gate: once per run, a final reply gets one
            // harness note at the end of the context before the run may
            // end. The prompt only grows, so the engine's cache resumes
            // where the previous prompt ended. The next turn goes through
            // the budget and wall-cap checks like any other; with no turn
            // left the run ends `turn_budget` instead of `completed`.
            if config.completion_gate && !gated {
                gated = true;
                context.append(Message {
                    role: Role::User,
                    content: vec![ContentBlock::Text {
                        text: completion_gate_note(
                            edited,
                            registry.defs().iter().any(|d| d.name == EXEC_TOOL),
                        ),
                    }],
                });
                continue 'outer;
            }
            stop_reason = StopReason::Completed;
            end = EndDetail::Completed;
            break 'outer;
        }

        // The tool batch: the TWO-PHASE schedule (RP7, types.ts:531's
        // vocabulary, now implemented). Phase 1 runs the batch's SHARED
        // tools in call order; phase 2 runs each EXCLUSIVE tool alone —
        // an exclusive's window holds no other effect. Results keep the
        // calls' ORIGINAL order (indexed slots, assembled below);
        // steering still lands after the CURRENT tool and skips the rest
        // (agent.ts:945), checked before every dispatch.
        let mut slots: Vec<Option<(bool, String, bool)>> = vec![None; calls.len()];
        let all_malformed = malformed_count == calls.len();
        let mut skipped_from: Option<usize> = None;
        let mut cancelled_from: Option<usize> = None;
        let mut stalled = false;
        for phase in [Concurrency::Shared, Concurrency::Exclusive] {
            for (k, call) in calls.iter().enumerate() {
                if slots[k].is_some() {
                    continue;
                }
                let class = registry
                    .defs()
                    .iter()
                    .find(|d| d.name == call.name)
                    .map(|d| d.concurrency)
                    // An unknown tool dispatches in the exclusive phase:
                    // its refusal is the only effect, and the window law
                    // holds trivially.
                    .unwrap_or(Concurrency::Exclusive);
                if class != phase {
                    continue;
                }
                // A cancel raised during the batch (the kernel raises it
                // when a tool effect's audit row fails) stops the next
                // dispatch; the rest are skipped, by name.
                if cancel() {
                    cancelled_from = Some(k);
                    break;
                }
                // The steer boundary: before THIS tool, skip the rest.
                if queues.pending_steering() {
                    skipped_from = Some(k);
                    break;
                }
                emit(&AgentEvent::ToolExecutionStart {
                    call_id: call.id.clone(),
                    name: call.name.clone(),
                    arguments: call.arguments_json.clone(),
                });
                let known = registry.defs().iter().any(|d| d.name == call.name);
                // The repeat detector (rp8-replan P4.1).
                let seen = if config.stall_detector && known && call.args_ok {
                    let n = repeats
                        .entry((call.name.clone(), canonical_args(&call.arguments_json)))
                        .or_insert(0);
                    *n += 1;
                    *n
                } else {
                    0
                };
                let outcome = if seen >= STALL_END_AT {
                    stalled = true;
                    (
                        false,
                        format!(
                            "[harness] run ended: this exact call was made {seen} times; \
                             the result would not change"
                        ),
                        false,
                    )
                } else if known && !call.args_ok {
                    (
                        false,
                        "refused: the call's arguments were not valid JSON; resend the call \
                         with a JSON object"
                            .to_string(),
                        false,
                    )
                } else if known {
                    match registry.dispatch(env, &call.name, &call.arguments_json) {
                        Ok(result_json) => {
                            let truncated = result_json.len() > MODEL_RESULT_CAP;
                            let content = if truncated {
                                let kept = cut_on_char(&result_json, MODEL_RESULT_CAP);
                                format!(
                                    "{kept}\n[truncated by the harness: {} of {} bytes shown]",
                                    kept.len(),
                                    result_json.len()
                                )
                            } else {
                                result_json
                            };
                            (true, content, truncated)
                        }
                        Err(e) => (false, format!("refused: {}", e.refusal_text()), false),
                    }
                } else if let Some(limit) = config.unoffered_strikes {
                    unoffered += 1;
                    let offered: Vec<&str> =
                        registry.defs().iter().map(|d| d.name.as_str()).collect();
                    let mut text = format!(
                        "refused: {} is not offered; the tools are: {}",
                        call.name,
                        offered.join(", ")
                    );
                    if unoffered >= limit {
                        text.push_str(&format!(
                            " [harness] run ended: {unoffered} calls to tools that are not offered"
                        ));
                    }
                    (false, text, false)
                } else {
                    (false, format!("unknown tool {}", call.name), false)
                };
                let mut outcome = outcome;
                if seen == STALL_WARN_AT {
                    outcome.1.push_str(&format!(
                        "\n[harness] you have made this exact call {STALL_WARN_AT} times; the \
                         result will not change. A {STALL_END_AT}th identical call ends the run."
                    ));
                }
                if outcome.0 && MUTATING_TOOLS.contains(&call.name.as_str()) {
                    // The workspace changed: repeated reads may now differ.
                    repeats.clear();
                    edited = true;
                }
                emit(&AgentEvent::ToolExecutionUpdate {
                    call_id: call.id.clone(),
                    // A tool's result is cut for display; a refusal never was.
                    preview: if outcome.0 {
                        cut_on_char(&outcome.1, DISPLAY_PREVIEW_CAP).to_string()
                    } else {
                        outcome.1.clone()
                    },
                });
                emit(&AgentEvent::ToolExecutionEnd {
                    call_id: call.id.clone(),
                    ok: outcome.0,
                });
                slots[k] = Some(outcome);
            }
            if skipped_from.is_some() || cancelled_from.is_some() {
                break;
            }
        }
        let mut result_blocks: Vec<ContentBlock> = Vec::new();
        for (k, call) in calls.iter().enumerate() {
            let (ok, preview, truncated) = match slots[k].take() {
                Some(outcome) => outcome,
                None if cancelled_from.is_some_and(|from| k >= from) => {
                    (false, "skipped: the run was cancelled".to_string(), false)
                }
                None if skipped_from.is_some_and(|from| k >= from) => {
                    (false, "skipped: steering arrived".to_string(), false)
                }
                // A slot no phase reached is a schedule fault, refused
                // loudly — never a silent hole.
                None => (
                    false,
                    "skipped: the batch schedule did not reach this call".to_string(),
                    false,
                ),
            };
            result_blocks.push(ContentBlock::ToolResult {
                call_id: call.id.clone(),
                ok,
                preview: preview.clone(),
                truncated,
            });
        }

        // The malformed circuit: ALL calls malformed counts the TURN.
        if all_malformed {
            match malformed.on_malformed_turn() {
                // With the strike counter on, the refusal already names the
                // offered tools; the generic synthetic text would hide it.
                MalformedDecision::SyntheticRecovery if config.unoffered_strikes.is_some() => {}
                MalformedDecision::SyntheticRecovery => {
                    // The synthetic tool_result error rides the batch's
                    // results; the model's next turn sees the refusal.
                    result_blocks[0] = ContentBlock::ToolResult {
                        call_id: calls[0].id.clone(),
                        ok: false,
                        preview: "synthetic recovery: that tool does not exist; use a known tool"
                            .into(),
                        truncated: false,
                    };
                }
                MalformedDecision::Terminal => {
                    // The fifth consecutive malformed turn: deterministic
                    // terminal stop (Paused — the owner resumes).
                    context.append(Message {
                        role: Role::User,
                        content: result_blocks,
                    });
                    stop_reason = StopReason::Paused;
                    end = EndDetail::MalformedTerminal;
                    break 'outer;
                }
                MalformedDecision::Counted => {}
            }
        } else {
            malformed.on_clean_turn();
        }

        // The budget nudge (rp8-replan P2.2): the turns left after this
        // one, told when 5 and when 1 remain.
        if config.budget_nudges
            && let Some(note) = budget_note(config.max_turns.saturating_sub(turns))
        {
            result_blocks.push(ContentBlock::Text { text: note });
        }
        // The no-edit nudge (rp8-replan P4.2), once, at its turn.
        if !edited && config.no_edit_nudge_at == Some(turns) {
            result_blocks.push(ContentBlock::Text {
                text: format!(
                    "[harness] {turns} turns used and no file has been changed yet. Make your \
                     edit now: a run that ends without one counts for nothing."
                ),
            });
        }
        context.append(Message {
            role: Role::User,
            content: result_blocks,
        });

        if stalled {
            stop_reason = StopReason::Paused;
            end = EndDetail::Stalled;
            break 'outer;
        }
        if config
            .unoffered_strikes
            .is_some_and(|limit| unoffered >= limit)
        {
            stop_reason = StopReason::Paused;
            end = EndDetail::UnofferedTools;
            break 'outer;
        }

        // The steer boundary after the batch: any pending steering lands
        // as the next user message before the model's next turn.
        for m in queues.drain_steering() {
            context.append(m);
        }

        // The inner loop continues: the model sees the tool results.
    }

    emit(&AgentEvent::AgentEnd { stop_reason });
    RunOutput {
        stop_reason,
        usage,
        turns,
        end,
    }
}

/// The clearing estimate, in tokens: the script-aware estimate (bytes/4,
/// with a CJK or Hangul character charged one token; gjc port 4) of the
/// context as the engine reads it (stored reasoning left out), or the
/// engine's own prompt count at the last request plus the estimate of
/// what came after,
/// whichever is larger. The engine's count makes the threshold mean
/// what it says; the byte estimate covers an engine that reports only
/// the tokens it had to evaluate.
fn context_estimate(context: &AppendOnlyContext, engine_base: Option<(u64, usize)>) -> u64 {
    let whole = context.sent_tokens_from(0);
    match engine_base {
        Some((tokens, at)) if at <= context.messages().len() => {
            whole.max(tokens + context.sent_tokens_from(at))
        }
        _ => whole,
    }
}

/// Each tool call's (name, arguments) by call id.
fn call_index(messages: &[Message]) -> std::collections::HashMap<String, (String, String)> {
    let mut out = std::collections::HashMap::new();
    for m in messages {
        for b in &m.content {
            if let ContentBlock::ToolUse {
                id,
                name,
                arguments_json,
            } = b
            {
                out.insert(id.clone(), (name.clone(), arguments_json.clone()));
            }
        }
    }
    out
}

/// The one-line stub for a cleared result: the tool and what it was
/// asked for (a path with its window, a pattern, or the arguments cut).
fn cleared_stub(call: Option<&(String, String)>) -> String {
    let Some((name, args)) = call else {
        return format!(
            "{}a tool call cleared to save context]",
            crate::context::CLEARED_PREFIX
        );
    };
    let v: serde_json::Value = serde_json::from_str(args).unwrap_or(serde_json::Value::Null);
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    let n = |k: &str| v.get(k).and_then(|x| x.as_u64());
    let what = if let Some(path) = s("path") {
        let window = match (n("offset"), n("limit")) {
            (Some(o), Some(l)) => format!("{path}:{o}-{}", o + l.saturating_sub(1)),
            (Some(o), None) => format!("{path}:{o}-"),
            _ => path,
        };
        let pattern = s("pattern")
            .map(|p| format!(" for {p:?}"))
            .unwrap_or_default();
        window + &pattern
    } else if let Some(p) = s("pattern").or_else(|| s("name")) {
        format!("{p:?}")
    } else {
        args.chars().take(80).collect()
    };
    format!(
        "{}{name} {what} cleared to save context; call it again if you need it]",
        crate::context::CLEARED_PREFIX
    )
}

/// The repeat detector's thresholds (rp8-replan P4.1).
pub const STALL_WARN_AT: usize = 3;
pub const STALL_END_AT: usize = 4;
/// Un-offered tool calls that end a run (D4).
pub const UNOFFERED_STRIKES: usize = 3;
/// Cut-off turns in a row that end the run under output-cap recovery.
pub const OUTPUT_CAP_STRIKES: usize = 3;
/// The name of the mediated command tool a caller may add to the
/// registry. The loop never runs it itself; it only words its notes by
/// whether it is offered.
pub const EXEC_TOOL: &str = "exec";

/// The completion gate's note. Small models stop after one or two edits
/// and call the task done without checking (`RP8_S6P_PILOT_2026-12-05.md`,
/// the 64k-window runs). Without a command tool, reading is the only
/// check they have; with one, the note asks for the project's checks.
fn completion_gate_note(edited: bool, can_run: bool) -> String {
    if edited && can_run {
        "[harness] Before you finish: run the project's build and tests with the exec \
         tool and read the output. Re-read each file you changed against the brief, \
         including the test you were asked to add. Fix what fails, then finish."
            .to_string()
    } else if edited {
        "[harness] Before you finish: re-read each file you changed and check it against \
         the brief. Look for missing types and imports, and for the test you were asked \
         to add. You cannot run anything here, so reading is your check. Fix what is \
         wrong, then finish."
            .to_string()
    } else {
        "[harness] You are finishing and no file has been changed. A run that ends \
         without one counts for nothing. Make your edit now, then check it against \
         the brief."
            .to_string()
    }
}

/// The turn after which a run with no edit is nudged once (P4.2).
pub const NO_EDIT_NUDGE_TURN: usize = 15;
/// The tools whose success changes the workspace.
const MUTATING_TOOLS: [&str; 2] = ["edit", "write"];

/// A call's arguments in one canonical spelling (keys sorted), so
/// `{"a":1,"b":2}` and `{"b":2,"a":1}` are the same call.
fn canonical_args(json: &str) -> String {
    serde_json::from_str::<serde_json::Value>(json)
        .map(|v| v.to_string())
        .unwrap_or_else(|_| json.to_string())
}

/// The note for `left` turns remaining, at the two points the coding
/// system prompt promises (5 and 1).
fn budget_note(left: usize) -> Option<String> {
    match left {
        5 => Some(
            "[harness] 5 turns left. If you have not made your edit yet, make it now.".to_string(),
        ),
        1 => Some(
            "[harness] 1 turn left: this is your last reply. Make your final edit now, or reply \
             with a one-line summary and no tool call if the change is complete."
                .to_string(),
        ),
        _ => None,
    }
}

/// The overflow arm (RP7, maintainContext :1318-1340's shape): consult
/// the SDK's compaction admission and, when admitted, compact — the
/// dropped prefix summarized through the SAME provider port — and report
/// "retry the invocation". `false` ends the run `Maintenance`: the RP5
/// posture when compaction is unarmed, when admission refuses, or when
/// the compact invocation itself fails. The context is rebuilt ONLY
/// after the summary is fully streamed — a half-compacted context is
/// never shipped.
fn compact_and_continue(
    stream_fn: &dyn StreamFn,
    config: &LoopConfig,
    context: &mut AppendOnlyContext,
    usage: &mut UsageTotal,
    state: &mut CompactionState,
) -> bool {
    let Some(arms) = config.compaction.clone() else {
        return false;
    };
    let outcome = maybe_compact(
        stream_fn,
        &config.model,
        config.max_output_tokens,
        context,
        &arms,
        state,
        usage,
    );
    match outcome {
        Ok(CompactOutcome {
            compacted: true, ..
        }) => true,
        Ok(CompactOutcome {
            compacted: false, ..
        })
        | Err(_) => false,
    }
}

/// What a provider failure is (managedContextOverflow's shape): an
/// upstream fault whose detail names the context window is an OVERFLOW;
/// the invalid-prompt marker is a content fault; everything else is a
/// retryable fault for the caller's policy. Pure: it spends no budget
/// (rp8-replan P0.1 — the classifier used to spend the single repaired
/// resend, and the caller then found it gone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailureKind {
    Overflow,
    InvalidPrompt,
    Retryable,
}

fn classify_failure(e: &StreamError) -> FailureKind {
    let (StreamError::Upstream(detail) | StreamError::Protocol(detail)) = e else {
        return FailureKind::Retryable;
    };
    if detail.contains("context_overflow") {
        return FailureKind::Overflow;
    }
    if detail.contains("invalid_prompt") {
        return FailureKind::InvalidPrompt;
    }
    FailureKind::Retryable
}

/// The loop's next step after a failed invocation.
enum FailureStep {
    /// Re-invoke: the turn is not counted.
    Retry,
    /// Re-invoke after the backoff wait for retry number `spent + 1`: a
    /// retryable provider fault.
    RetryAfterFault {
        spent: usize,
        /// The server's own `Retry-After`, when it sent one (port 10).
        hint: Option<std::time::Duration>,
    },
    /// End the run with this reason and detail.
    Stop(StopReason, EndDetail),
}

/// One place for both failure paths (the stream refused, or failed
/// mid-stream): an overflow compacts when armed and admitted, else ends
/// `Maintenance`; an invalid prompt gets ONE resend per run, else ends
/// `Paused`; anything else spends the retry budget, else ends `Paused`.
#[allow(clippy::too_many_arguments)]
fn on_failure(
    e: &StreamError,
    stream_fn: &dyn StreamFn,
    config: &LoopConfig,
    context: &mut AppendOnlyContext,
    usage: &mut UsageTotal,
    compaction_state: &mut CompactionState,
    invalid_prompt: &mut InvalidPromptBreaker,
    retries_left: &mut usize,
) -> FailureStep {
    match classify_failure(e) {
        FailureKind::Overflow => {
            if compact_and_continue(stream_fn, config, context, usage, compaction_state) {
                FailureStep::Retry
            } else {
                FailureStep::Stop(StopReason::Maintenance, EndDetail::Overflow)
            }
        }
        FailureKind::InvalidPrompt => {
            if invalid_prompt.allow_repaired_resend() {
                FailureStep::Retry
            } else {
                FailureStep::Stop(StopReason::Paused, EndDetail::InvalidPrompt)
            }
        }
        FailureKind::Retryable => {
            if *retries_left > 0 {
                let spent = config.max_retries - *retries_left;
                *retries_left -= 1;
                let hint = match e {
                    StreamError::Throttled { retry_after, .. } => *retry_after,
                    _ => None,
                };
                FailureStep::RetryAfterFault { spent, hint }
            } else {
                FailureStep::Stop(StopReason::Paused, EndDetail::RetriesExhausted)
            }
        }
    }
}

/// The harmony-leak consult. The detector itself is the caller's (the
/// harmony-token provider knows its own markers); the loop consults the
/// breaker when the caller's config arms it. In the crate, the leak
/// marker is the documented `<|` control-token prefix — the same shape
/// upstream's detector names — and only when armed.
fn harmony_leak_check(
    harmony: &mut crate::loop_::breakers::HarmonyBreaker,
    text: &str,
) -> Option<crate::loop_::breakers::HarmonyDecision> {
    if !harmony.armed {
        return None;
    }
    if text.contains("<|") {
        // `recovered` is the caller's detector verdict: the loop treats a
        // leak that still contains the marker as unrecovered (retry), one
        // that was truncated as recovered (resume).
        let recovered = !text.ends_with("<|");
        Some(harmony.on_leak(recovered))
    } else {
        None
    }
}
