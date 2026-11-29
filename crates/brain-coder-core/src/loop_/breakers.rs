//! The three recovery circuits (RP5) — the port of gjc's agent-loop
//! breakers, constants pinned verbatim:
//! - harmony-leak (:1385-1457): truncate-and-resume ≤ 2, then
//!   abort-and-retry ≤ 2, then escalate. ARMED ONLY for harmony-token
//!   providers — the breaker's config carries the arm, the scripted
//!   suite runs with it off.
//! - invalid_prompt (:1459-1481): a poisoned-history rejection is a
//!   content fault; ONE repaired resend per run — re-sending unchanged
//!   history would re-poison it, so the budget is one.
//! - malformed-tool-call (:1591-1665, MAX_CONSECUTIVE_MALFORMED_TURNS = 5
//!   at :115): synthetic recovery once per run, then the deterministic
//!   terminal circuit at the fifth consecutive malformed turn — counted
//!   per TURN, not per signature, so a model rotating invalid shapes is
//!   bounded too.

/// The deterministic backstop: five consecutive all-malformed tool turns
/// end the run (:115, verbatim).
pub const MAX_CONSECUTIVE_MALFORMED_TURNS: usize = 5;
/// Truncate-and-resume recoveries before escalation (harmony only).
pub const HARMONY_TRUNCATE_RESUME_LIMIT: usize = 2;
/// Abort-and-retry attempts before escalation (harmony only).
pub const HARMONY_ABORT_RETRY_LIMIT: usize = 2;

/// The malformed-tool-call circuit. `on_malformed_turn` advances the
/// consecutive counter and returns the decision: one synthetic recovery
/// turn (the model sees a tool_result error and can correct), then the
/// terminal stop at the fifth consecutive turn. `on_clean_turn` resets —
/// one well-formed turn clears the streak.
#[derive(Debug, Default)]
pub struct MalformedBreaker {
    consecutive: usize,
    synthetic_recovery_used: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MalformedDecision {
    /// Synthesize a tool_result error and give the model one corrective
    /// turn (once per run).
    SyntheticRecovery,
    /// The streak continues past recovery; the run keeps going but is on
    /// notice (the counter is the terminal tripwire).
    Counted,
    /// The fifth consecutive malformed turn: the run stops (Paused — the
    /// owner resumes with better instructions).
    Terminal,
}

impl MalformedBreaker {
    pub fn on_malformed_turn(&mut self) -> MalformedDecision {
        self.consecutive += 1;
        if self.consecutive >= MAX_CONSECUTIVE_MALFORMED_TURNS {
            return MalformedDecision::Terminal;
        }
        if !self.synthetic_recovery_used {
            self.synthetic_recovery_used = true;
            return MalformedDecision::SyntheticRecovery;
        }
        MalformedDecision::Counted
    }

    pub fn on_clean_turn(&mut self) {
        self.consecutive = 0;
    }

    pub fn consecutive(&self) -> usize {
        self.consecutive
    }
}

/// The harmony-leak circuit, armed only for harmony-token providers.
#[derive(Debug)]
pub struct HarmonyBreaker {
    pub armed: bool,
    truncate_resumes: usize,
    abort_retries: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarmonyDecision {
    /// Disarmed: no harmony handling at all (the leak is just text).
    Disarmed,
    /// Replace the contaminated committed message with the truncated
    /// recovered one and resume.
    TruncateResume,
    /// Drop the contaminated message and retry the invocation.
    AbortRetry,
    /// Both budgets spent: the leak is escalated to the caller.
    Escalate,
}

impl HarmonyBreaker {
    pub fn new(armed: bool) -> Self {
        Self {
            armed,
            truncate_resumes: 0,
            abort_retries: 0,
        }
    }

    /// A leak was detected. The budgets run in the upstream order:
    /// truncate-resume first (≤2), then abort-retry (≤2), then escalate.
    pub fn on_leak(&mut self, recovered: bool) -> HarmonyDecision {
        if !self.armed {
            return HarmonyDecision::Disarmed;
        }
        if recovered && self.truncate_resumes < HARMONY_TRUNCATE_RESUME_LIMIT {
            self.truncate_resumes += 1;
            return HarmonyDecision::TruncateResume;
        }
        if self.abort_retries < HARMONY_ABORT_RETRY_LIMIT {
            self.abort_retries += 1;
            return HarmonyDecision::AbortRetry;
        }
        HarmonyDecision::Escalate
    }
}

/// The invalid-prompt circuit: ONE repaired resend per run. The caller
/// repairs the history (its content fault); if the repair changed nothing,
/// the run fails fast.
#[derive(Debug, Default)]
pub struct InvalidPromptBreaker {
    attempted: bool,
}

impl InvalidPromptBreaker {
    /// Returns true when the resend is allowed (the first attempt); false
    /// means the budget is spent — fail fast.
    pub fn allow_repaired_resend(&mut self) -> bool {
        if self.attempted {
            return false;
        }
        self.attempted = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The malformed circuit's law (:115): synthetic recovery once, then
    /// the terminal at the FIFTH consecutive turn; one clean turn resets.
    #[test]
    fn pinned_malformed_breaker_recovery_then_terminal() {
        let mut b = MalformedBreaker::default();
        assert_eq!(b.on_malformed_turn(), MalformedDecision::SyntheticRecovery);
        assert_eq!(b.on_malformed_turn(), MalformedDecision::Counted);
        assert_eq!(b.on_malformed_turn(), MalformedDecision::Counted);
        assert_eq!(b.on_malformed_turn(), MalformedDecision::Counted);
        assert_eq!(b.on_malformed_turn(), MalformedDecision::Terminal);
        // The constant is the law: exactly five.
        assert_eq!(MAX_CONSECUTIVE_MALFORMED_TURNS, 5);
        // A clean turn resets the STREAK; the synthetic budget stays
        // spent — one recovery turn per run, not per streak.
        let mut c = MalformedBreaker::default();
        c.on_malformed_turn();
        c.on_clean_turn();
        assert_eq!(c.consecutive(), 0);
        assert_eq!(
            c.on_malformed_turn(),
            MalformedDecision::Counted,
            "the synthetic budget is once per run"
        );
    }

    /// The harmony budgets run truncate-resume (≤2) then abort-retry (≤2)
    /// then escalate — and only when armed.
    #[test]
    fn pinned_harmony_budgets_and_arm() {
        let mut armed = HarmonyBreaker::new(true);
        assert_eq!(armed.on_leak(true), HarmonyDecision::TruncateResume);
        assert_eq!(armed.on_leak(true), HarmonyDecision::TruncateResume);
        assert_eq!(
            armed.on_leak(true),
            HarmonyDecision::AbortRetry,
            "recovered leaks beyond the resume budget fall to abort-retry"
        );
        assert_eq!(armed.on_leak(false), HarmonyDecision::AbortRetry);
        assert_eq!(armed.on_leak(false), HarmonyDecision::Escalate);
        assert_eq!(armed.on_leak(true), HarmonyDecision::Escalate);

        let mut disarmed = HarmonyBreaker::new(false);
        assert_eq!(disarmed.on_leak(true), HarmonyDecision::Disarmed);
        assert_eq!(HARMONY_TRUNCATE_RESUME_LIMIT, 2);
        assert_eq!(HARMONY_ABORT_RETRY_LIMIT, 2);
    }

    /// The invalid-prompt budget: exactly one repaired resend per run.
    #[test]
    fn pinned_invalid_prompt_one_resend() {
        let mut b = InvalidPromptBreaker::default();
        assert!(b.allow_repaired_resend());
        assert!(!b.allow_repaired_resend());
    }
}
