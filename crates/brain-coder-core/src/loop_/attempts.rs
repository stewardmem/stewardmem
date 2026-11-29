//! The managed attempt transaction (RP5) — the port of gjc's
//! `ManagedAttemptTransaction` (:709): one upstream invocation's events
//! are STAGED until the attempt is known good. A retryable failure
//! discards the staged batch (the caller never sees the provider's
//! partial garbage); a successful attempt flushes in order and commits.
//! `is_current` (types.ts:47) is the committed flag: after it, pushes go
//! straight through.

/// One staged or committed attempt.
#[derive(Debug)]
pub struct ManagedAttempt<E> {
    batch: Vec<E>,
    committed: bool,
    discarded: bool,
}

impl<E> Default for ManagedAttempt<E> {
    fn default() -> Self {
        Self {
            batch: Vec::new(),
            committed: false,
            discarded: false,
        }
    }
}

/// The outcome taxonomy (types.ts:66-76): a retryable failure discards;
/// context overflow discards into maintenance; anything terminal ends the
/// run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptOutcome {
    RetryableDiscarded,
    ContextOverflowDiscarded,
    RunTerminal(TerminalReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalReason {
    Cancelled,
    Error,
    Exhausted,
}

impl<E> ManagedAttempt<E> {
    pub fn new() -> Self {
        Self::default()
    }

    /// The attempt is still open (nothing flushed, nothing discarded).
    pub fn is_current(&self) -> bool {
        !self.committed && !self.discarded
    }

    /// Stage an event. After the attempt committed, the event goes
    /// straight through the caller's emitter instead.
    pub fn stage(&mut self, event: E) {
        if !self.is_current() {
            return; // a discarded attempt accepts nothing further
        }
        if self.committed {
            // The caller handles committed pushes by emitting directly —
            // staged() after flush() is the caller's bug; keep the batch
            // honest by refusing the double-life.
            return;
        }
        self.batch.push(event);
    }

    /// Drain the staged batch (flush): returns it in order and commits.
    /// A discarded attempt flushes nothing.
    pub fn flush(&mut self) -> Option<Vec<E>> {
        if self.discarded || self.committed {
            return None;
        }
        self.committed = true;
        Some(std::mem::take(&mut self.batch))
    }

    /// Discard: the staged batch is dropped; nothing was ever emitted.
    pub fn discard(&mut self) {
        self.discarded = true;
        self.batch = Vec::new();
    }

    pub fn staged_len(&self) -> usize {
        self.batch.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The transaction law: stage → flush delivers in order and commits;
    /// stage → discard delivers NOTHING; a committed attempt no longer
    /// stages.
    #[test]
    fn pinned_attempt_stage_flush_discard() {
        let mut a = ManagedAttempt::new();
        assert!(a.is_current());
        a.stage("one");
        a.stage("two");
        assert_eq!(a.staged_len(), 2);
        let flushed = a.flush().expect("flush");
        assert_eq!(flushed, vec!["one", "two"]);
        assert!(!a.is_current(), "committed");
        a.stage("three"); // post-commit staging is refused
        assert_eq!(a.staged_len(), 0);

        let mut b = ManagedAttempt::new();
        b.stage("doomed");
        b.discard();
        assert!(b.flush().is_none(), "a discarded attempt flushes nothing");
        assert!(!b.is_current());
    }
}
