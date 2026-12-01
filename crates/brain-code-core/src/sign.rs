//! The paired sign test (A-6) for the vec gate (M1) — mirrored from the
//! scaffold registry's rule core (`brain-scaffold-core/src/rule.rs`): the
//! same exact binomial tail, the same ten-changed-entries floor, the same
//! selection level 0.05 divided by the candidates tried, the same
//! guards-before-tail verdict order. The mirror is deliberate: the
//! substrate crate gains NO dependency edge (the dependency-ceiling pins
//! count them), and the two implementations' agreement is pinned from both
//! sides (`tests/sign_pins.rs` here, the scaffold's own table there) — a
//! drift between them is a red build, never a silent divergence.
//!
//! Everything here is exact integer arithmetic or a named refusal: a
//! verdict the crate cannot compute exactly is never a pass.

/// The metric the sign test scores for the M1 gate: file-level recall@5 on
/// the fused+vec arm, paired per entry against the frozen `fused` arm.
pub const PRIMARY_METRIC: &str = "file_level_recall_at_5_fused_vec";

/// The selection level, as an exact fraction: 0.05 = 1/20 (the scaffold
/// rule's own constants; a float literal would let the level drift).
pub const ALPHA_NUMERATOR: u64 = 1;
pub const ALPHA_DENOMINATOR: u64 = 20;

/// A-6's floor: a change that moves fewer than ten entries is noise on a
/// set this size; it cannot pass at any k.
pub const MIN_CHANGED_ENTRIES: u32 = 10;

/// One guard metric's paired entry counts: how many entries the candidate
/// improved, how many it worsened. Ties count neither way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Pair {
    pub improved: u32,
    pub worsened: u32,
}

impl Pair {
    /// A guard regression: the guard loses more entries than it gains.
    /// A tie is not a regression (the scaffold rule's own reading).
    pub fn is_regression(self) -> bool {
        self.worsened > self.improved
    }
}

/// The three-valued verdict: pass, fail (a guard regression), or
/// inconclusive (below the floor, no selection level, or the arithmetic
/// refused). Inconclusive NEVER reads as pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum SignVerdict {
    Pass,
    Fail,
    Inconclusive,
}

/// Count one paired metric over per-entry scores: candidate strictly above
/// baseline improves the entry, strictly below worsens it, equal ties.
/// The slices are the same entries in the same order — a length mismatch
/// is a named refusal, never a truncated count.
pub fn count_pairs(
    baseline: &[f64],
    candidate: &[f64],
) -> Result<Pair, crate::error::CodeIndexError> {
    if baseline.len() != candidate.len() {
        return Err(crate::error::CodeIndexError::Refusal(format!(
            "the paired slices disagree in length: {} vs {} — counting refused",
            baseline.len(),
            candidate.len()
        )));
    }
    let mut pair = Pair {
        improved: 0,
        worsened: 0,
    };
    for (b, c) in baseline.iter().zip(candidate.iter()) {
        match c.partial_cmp(b) {
            Some(std::cmp::Ordering::Greater) => pair.improved += 1,
            Some(std::cmp::Ordering::Less) => pair.worsened += 1,
            _ => {}
        }
    }
    Ok(pair)
}

/// The verdict, in the rule's order: a guard regression is fail; below the
/// floor is inconclusive; no candidates-tried is inconclusive (no selection
/// level exists); then the exact one-sided tail decides.
pub fn decide(primary: Pair, guards: &[Pair], candidates_tried: u32) -> SignVerdict {
    if guards.iter().copied().any(Pair::is_regression) {
        return SignVerdict::Fail;
    }
    let changed = primary.improved.saturating_add(primary.worsened);
    if changed < MIN_CHANGED_ENTRIES {
        return SignVerdict::Inconclusive;
    }
    if candidates_tried == 0 {
        return SignVerdict::Inconclusive;
    }
    match tail_at_most_selection_level(primary.improved, primary.worsened, candidates_tried) {
        Some(true) => SignVerdict::Pass,
        _ => SignVerdict::Inconclusive,
    }
}

/// `Some(true)` when the one-sided exact binomial tail at `b` of `b + c` is
/// at or below the selection level 0.05/k; `Some(false)` when it is above;
/// `None` when the exact arithmetic cannot be represented — which refuses.
///
/// Kept in integers, exactly as the scaffold rule keeps it: the tail
/// Σ C(n, i) for i in b..=n has denominator 2^n and the level is 1/(20k),
/// so the test is `20·k·Σ ≤ 2^n`; n is capped at 126 because 2^n must fit
/// u128 exactly (the frozen set is 46 entries — a larger set is refused,
/// never approximated).
pub fn tail_at_most_selection_level(b: u32, c: u32, k: u32) -> Option<bool> {
    let n = u64::from(b) + u64::from(c);
    if n == 0 {
        return None;
    }
    if n > 126 {
        return None;
    }
    let tail_sum = binomial_tail_sum(n, u64::from(b))?;
    let two_pow_n = 1u128.checked_shl(n as u32)?;
    let levelled = tail_sum
        .checked_mul(u128::from(ALPHA_DENOMINATOR))
        .and_then(|v| v.checked_mul(u128::from(k)));
    // overflow ⇒ the product exceeds any representable bound, so it exceeds 2^n
    Some(levelled.is_some_and(|product| product <= two_pow_n))
}

/// Σ C(n, i) for i in b..=n, exact in u128: C(n, b) by the multiplicative
/// formula, then the exact upward step C(n, i + 1) = C(n, i)·(n − i)/(i + 1).
/// `None` on any overflow — refuse rather than guess.
fn binomial_tail_sum(n: u64, b: u64) -> Option<u128> {
    if b > n {
        return None;
    }
    let mut coef = binomial(n, b)?;
    let mut sum = coef;
    let mut i = b;
    while i < n {
        coef = coef
            .checked_mul(u128::from(n - i))
            .and_then(|v| v.checked_div(u128::from(i + 1)))?;
        i += 1;
        sum = sum.checked_add(coef)?;
    }
    Some(sum)
}

/// C(n, k) exact by the multiplicative formula: after step j the running
/// product is C(n − k + j, j), so every division is exact. `None` on
/// overflow.
fn binomial(n: u64, k: u64) -> Option<u128> {
    if k > n {
        return None;
    }
    let k = k.min(n - k);
    let mut result = 1u128;
    let mut j = 1u64;
    while j <= k {
        result = result
            .checked_mul(u128::from(n - k + j))
            .and_then(|v| v.checked_div(u128::from(j)))?;
        j += 1;
    }
    Some(result)
}
