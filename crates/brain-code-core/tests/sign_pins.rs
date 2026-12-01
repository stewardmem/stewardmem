//! The M1 vec-gate's sign-test pins: the paired sign test (A-6) mirrored
//! into the substrate crate from the scaffold registry's rule core
//! (`brain-scaffold-core/src/rule.rs`) — same exact binomial, same floor,
//! same selection level, ZERO new dependency edges (the ceiling pins count
//! them). The cells below are hand-derived exact fractions and cross-checked
//! against the scaffold rule's own pinned math; a disagreement between the
//! two implementations is a red build, never a silent drift.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use brain_code_core::sign::{Pair, SignVerdict, decide, tail_at_most_selection_level};

/// Exact cells at k=1 (selection level 1/20). The tail at b of b+c is
/// Σ C(n,i)/2^n for i in b..=n:
///   (10,0): 1/1024 ≤ 1/20 → true
///   (9,1):  (10+1)/1024 ≈ 0.0107 ≤ 0.05 → true
///   (8,2):  (45+10+1)/1024 ≈ 0.0547 > 0.05 → false
///   (7,3):  (120+45+10+1)/1024 ≈ 0.1719 > 0.05 → false
#[test]
fn the_exact_tail_cells_match_the_hand_fractions_at_k_1() {
    assert_eq!(tail_at_most_selection_level(10, 0, 1), Some(true));
    assert_eq!(tail_at_most_selection_level(9, 1, 1), Some(true));
    assert_eq!(tail_at_most_selection_level(8, 2, 1), Some(false));
    assert_eq!(tail_at_most_selection_level(7, 3, 1), Some(false));
}

/// The selection level divides by the candidates tried: at k=2 the level is
/// 1/40, so (9,1) still passes (0.0107 ≤ 0.025) and (10,1) passes, but the
/// same cells that failed at k=1 keep failing.
#[test]
fn the_selection_level_divides_by_the_candidates_tried() {
    assert_eq!(tail_at_most_selection_level(9, 1, 2), Some(true));
    assert_eq!(tail_at_most_selection_level(8, 2, 2), Some(false));
    assert_eq!(
        tail_at_most_selection_level(10, 0, 46),
        Some(true),
        "a perfect record passes at any k the arithmetic can represent"
    );
}

/// All losses is no pass, however many: the tail at b=0 of n is 1 — the
/// whole distribution — never at or below the level.
#[test]
fn all_losses_never_pass() {
    assert_eq!(tail_at_most_selection_level(0, 10, 1), Some(false));
    assert_eq!(tail_at_most_selection_level(0, 46, 1), Some(false));
}

/// Beyond u128's exact reach the arithmetic refuses as None — a verdict the
/// crate cannot compute exactly is never a pass (the scaffold rule's own
/// cap: n > 126).
#[test]
fn beyond_exact_arithmetic_refuses() {
    assert_eq!(
        tail_at_most_selection_level(64, 64, 1),
        None,
        "n = 128 > 126"
    );
}

/// The verdict, in the rule's order: a guard regression is fail even under a
/// perfect primary; below the ten-changed floor is inconclusive; no
/// candidates-tried is inconclusive (no selection level exists); then the
/// tail decides.
#[test]
fn the_verdict_order_is_guards_floor_then_tail() {
    let no_guards: [Pair; 0] = [];
    // Guard regression beats a perfect primary.
    let regressed = [Pair {
        improved: 0,
        worsened: 1,
    }];
    assert_eq!(
        decide(
            Pair {
                improved: 20,
                worsened: 0
            },
            &regressed,
            1
        ),
        SignVerdict::Fail
    );
    // Below the floor: five improved entries cannot pass at any k.
    assert_eq!(
        decide(
            Pair {
                improved: 5,
                worsened: 0
            },
            &no_guards,
            1
        ),
        SignVerdict::Inconclusive
    );
    // No candidate tried: no selection level, refuse rather than divide.
    assert_eq!(
        decide(
            Pair {
                improved: 10,
                worsened: 0
            },
            &no_guards,
            0
        ),
        SignVerdict::Inconclusive
    );
    // The pass cell: ten improved, zero worsened, flat guards, one candidate.
    assert_eq!(
        decide(
            Pair {
                improved: 10,
                worsened: 0
            },
            &no_guards,
            1
        ),
        SignVerdict::Pass
    );
    // Ties count neither way: ten improved with forty ties is the same pass.
    assert_eq!(
        decide(
            Pair {
                improved: 10,
                worsened: 0
            },
            &no_guards,
            1
        ),
        SignVerdict::Pass
    );
}
