//! The per-run usage accounting (RP5) — the slim run-collector port
//! (gjc's run-collector.ts, 631 → aggregation only): every Usage event
//! the loop observes folds into one total. Cost tables stay with the
//! operator profile (the plan's own scoping).

use crate::protocol::Usage;

/// The run's usage total: sums across every provider invocation, plus
/// each invocation's own usage in order (rp8-replan P5: the bench trace
/// logs the engine's per-request cache split).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageTotal {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub reasoning_output: u64,
    pub requests: Vec<Usage>,
}

impl UsageTotal {
    /// Fold one invocation's usage.
    pub fn add(&mut self, usage: &Usage) {
        self.input += usage.input;
        self.output += usage.output;
        self.cache_read += usage.cache_read;
        self.cache_write += usage.cache_write;
        self.reasoning_output += usage.reasoning_output;
        self.requests.push(*usage);
    }

    /// The share of prompt tokens the engine reused from its cache over
    /// the run: `cache_read / (input + cache_read)`; `None` with no prompt
    /// tokens at all.
    pub fn cache_hit_ratio(&self) -> Option<f64> {
        let prompt = self.input + self.cache_read;
        (prompt > 0).then_some(self.cache_read as f64 / prompt as f64)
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

    /// rp8-replan P5: each request's usage is kept in order, so the bench
    /// trace shows the engine's per-request split (llama-server: `input`
    /// is `prompt_n`, the tokens it processed; `cache_read` is `cache_n`,
    /// the tokens it reused from the slot's KV cache).
    #[test]
    fn each_request_is_kept_in_order() {
        let mut total = UsageTotal::default();
        let first = Usage {
            input: 700,
            cache_read: 0,
            ..Default::default()
        };
        let second = Usage {
            input: 30,
            cache_read: 690,
            ..Default::default()
        };
        total.add(&first);
        total.add(&second);
        assert_eq!(total.requests, vec![first, second]);
        assert_eq!(total.cache_hit_ratio(), Some(690.0 / 1420.0));
        assert_eq!(UsageTotal::default().cache_hit_ratio(), None);
    }
}
