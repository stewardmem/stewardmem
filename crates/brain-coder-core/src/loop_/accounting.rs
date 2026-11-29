//! The per-run usage accounting (RP5) — the slim run-collector port
//! (gjc's run-collector.ts, 631 → aggregation only): every Usage event
//! the loop observes folds into one total. Cost tables stay with the
//! operator profile (the plan's own scoping).

use crate::protocol::Usage;

/// The run's usage total: sums across every provider invocation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageTotal {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub reasoning_output: u64,
}

impl UsageTotal {
    /// Fold one invocation's usage.
    pub fn add(&mut self, usage: &Usage) {
        self.input += usage.input;
        self.output += usage.output;
        self.cache_read += usage.cache_read;
        self.cache_write += usage.cache_write;
        self.reasoning_output += usage.reasoning_output;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The aggregation law: usage folds across invocations, splits
    /// included.
    #[test]
    fn pinned_usage_folds_across_invocations() {
        let mut total = UsageTotal::default();
        total.add(&Usage {
            input: 100,
            output: 10,
            cache_read: 40,
            cache_write: 5,
            reasoning_output: 2,
        });
        total.add(&Usage {
            input: 50,
            output: 20,
            cache_read: 10,
            cache_write: 0,
            reasoning_output: 4,
        });
        assert_eq!(total.input, 150);
        assert_eq!(total.output, 30);
        assert_eq!(total.cache_read, 50);
        assert_eq!(total.cache_write, 5);
        assert_eq!(total.reasoning_output, 6);
    }
}
