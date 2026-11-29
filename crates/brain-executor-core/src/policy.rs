//! The executor acceptance verdict (RP0) — the half of this crate that
//! disposes. A model proposes, only the gate disposes: the executor's
//! `Completed` is a claim (`brain-engine-sdk::executor`), and THIS module is
//! the only thing that can turn a claim, an evidence verdict, and the gate
//! results into an acceptance.
//!
//! The function is total: it decides for every input, panics for none. The
//! gate refusals have a pinned deterministic order (compile → test → lsp) so
//! two runs over the same inputs report the same refusal.

use brain_engine_sdk::executor::ExecutorOutcome;

/// The acceptance verdict — the only type that may mark a run accepted.
/// `Accepted` requires the full justification (claims that carry citations,
/// evidence resolved, every gate passed, budget within); anything less is a
/// `Refused`, and a run that never reached the acceptance question is an
/// `Abstained`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Verdict {
    Accepted,
    Refused(Refusal),
    Abstained,
}

/// Why the gate said no. [`Refusal::PolicyDenied`] is reserved vocabulary —
/// it is produced by the policy layer that runs before this verdict, never
/// by [`decide_verdict`], whose rules are the seven pinned below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// no claim carried a citation
    NoEvidence,
    /// brain-evidence-core refused a range or digest
    EvidenceUnresolved,
    CompileFailed,
    TestFailed,
    LspDiagnosticsFailed,
    PolicyDenied,
    BudgetExceeded,
}

/// The resolver's verdict over the citations a `Completed` offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceVerdict {
    /// every citation resolved (hash(range) == hash(quote))
    AllResolved,
    /// some citation unresolved
    SomeUnresolved,
    /// nothing resolved
    None,
}

/// One verification gate's outcome. Measured, never defaulted — there is no
/// `Default` here on purpose: a gate that has not run has no verdict, and a
/// default that says "passed" would accept a run nobody verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateVerdict {
    Passed,
    Refused,
}

/// The run's budget state. Same discipline as [`GateVerdict`]: stated by the
/// runner, never defaulted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetVerdict {
    Within,
    Exceeded,
}

/// The gate results a verdict is computed from. Constructed explicitly —
/// there is no `Default`, so a caller cannot forget to state a gate and
/// silently inherit "passed".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GateResults {
    pub compile: GateVerdict,
    pub test: GateVerdict,
    pub lsp: GateVerdict,
    pub budget: BudgetVerdict,
}

/// The acceptance verdict, total over `(outcome, evidence, gates)`.
///
/// The rules, in the pinned order (each a pin below):
/// 1. `Completed` with zero claims or no resolving citation → `NoEvidence`.
/// 2. `Completed` with citations but unresolved evidence → `EvidenceUnresolved`.
/// 3. Evidence resolved, any gate refused → that gate's Refusal, in the
///    deterministic order compile → test → lsp.
/// 4. Budget exceeded → `BudgetExceeded`, regardless of the gates.
/// 5. `Failed` → `Abstained` — a FAILED RUN IS NOT A REFUSAL OF THE WORK:
///    the run never reached the acceptance question, so the gate refuses
///    nothing; it declines to judge. The vocabulary distinction is the
///    point — a refusal means "the evidence says no", an abstention means
///    "there is nothing to judge".
/// 6. `Canceled` → `Abstained` — the run ended from outside; no claim to judge.
/// 7. `Incomplete` → `Abstained` — the run paused on a human question.
pub fn decide_verdict(
    outcome: &ExecutorOutcome,
    evidence: EvidenceVerdict,
    gates: GateResults,
) -> Verdict {
    match outcome {
        ExecutorOutcome::Completed { claims, .. } => {
            let has_citation = claims.iter().any(|claim| claim.citation.is_some());
            if claims.is_empty() || !has_citation {
                return Verdict::Refused(Refusal::NoEvidence);
            }
            if evidence != EvidenceVerdict::AllResolved {
                return Verdict::Refused(Refusal::EvidenceUnresolved);
            }
            if gates.budget == BudgetVerdict::Exceeded {
                return Verdict::Refused(Refusal::BudgetExceeded);
            }
            if gates.compile == GateVerdict::Refused {
                return Verdict::Refused(Refusal::CompileFailed);
            }
            if gates.test == GateVerdict::Refused {
                return Verdict::Refused(Refusal::TestFailed);
            }
            if gates.lsp == GateVerdict::Refused {
                return Verdict::Refused(Refusal::LspDiagnosticsFailed);
            }
            Verdict::Accepted
        }
        // Rules 5–7, and the #[non_exhaustive] catch-all: `Failed` is
        // ABSTAINED, not refused — a failed run is not a refusal of the
        // work; it never reached the acceptance question ("the evidence
        // says no" vs "there is nothing to judge"). So do `Canceled`
        // (ended from outside) and `Incomplete` (paused on a human
        // question). A future outcome variant is abstained too, never
        // accepted, until a rule names it — fail-closed at the boundary.
        _ => Verdict::Abstained,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use brain_engine_sdk::executor::{
        Claim, EvidenceRef, ExecutorFailure, ExecutorOutcome, Question, QuestionKind,
    };

    /// One cited claim: the minimal evidence a `Completed` can offer.
    fn cited_claim() -> Claim {
        Claim {
            text: "the gate passes".into(),
            citation: Some(EvidenceRef {
                path: "src/x.rs".into(),
                start: 0,
                end: 10,
                digest: [3u8; 32],
            }),
        }
    }

    fn gates(
        compile: GateVerdict,
        test: GateVerdict,
        lsp: GateVerdict,
        budget: BudgetVerdict,
    ) -> GateResults {
        GateResults {
            compile,
            test,
            lsp,
            budget,
        }
    }

    /// Rule 1: `Completed` with zero claims or no resolving citation is
    /// refused `NoEvidence` — never accepted on the summary string (A1).
    #[test]
    fn pinned_completed_without_evidence_is_refused_no_evidence() {
        let zero = ExecutorOutcome::Completed {
            summary: "done".into(),
            claims: vec![],
        };
        assert_eq!(
            decide_verdict(
                &zero,
                EvidenceVerdict::AllResolved,
                gates(
                    GateVerdict::Passed,
                    GateVerdict::Passed,
                    GateVerdict::Passed,
                    BudgetVerdict::Within
                )
            ),
            Verdict::Refused(Refusal::NoEvidence),
            "zero claims: the summary string is not evidence"
        );

        let uncited = ExecutorOutcome::Completed {
            summary: "done".into(),
            claims: vec![Claim {
                text: "done".into(),
                citation: None,
            }],
        };
        assert_eq!(
            decide_verdict(
                &uncited,
                EvidenceVerdict::AllResolved,
                gates(
                    GateVerdict::Passed,
                    GateVerdict::Passed,
                    GateVerdict::Passed,
                    BudgetVerdict::Within
                )
            ),
            Verdict::Refused(Refusal::NoEvidence),
            "claims that cite nothing resolve nothing"
        );
    }

    /// Rule 2: `Completed` with citations but unresolved evidence is refused
    /// `EvidenceUnresolved` — a citation the resolver cannot verify is worth
    /// exactly as much as no citation.
    #[test]
    fn pinned_unresolved_evidence_is_refused_evidence_unresolved() {
        let cited = ExecutorOutcome::Completed {
            summary: "done".into(),
            claims: vec![cited_claim()],
        };
        for evidence in [EvidenceVerdict::SomeUnresolved, EvidenceVerdict::None] {
            assert_eq!(
                decide_verdict(
                    &cited,
                    evidence,
                    gates(
                        GateVerdict::Passed,
                        GateVerdict::Passed,
                        GateVerdict::Passed,
                        BudgetVerdict::Within
                    )
                ),
                Verdict::Refused(Refusal::EvidenceUnresolved),
                "evidence {evidence:?} does not resolve the citation"
            );
        }
    }

    /// Rule 3: evidence resolved, any gate refused → that gate's Refusal, in
    /// the pinned deterministic order compile → test → lsp.
    #[test]
    fn pinned_gate_refusal_order_is_compile_before_test_before_lsp() {
        let cited = ExecutorOutcome::Completed {
            summary: "done".into(),
            claims: vec![cited_claim()],
        };
        let all_refused = gates(
            GateVerdict::Refused,
            GateVerdict::Refused,
            GateVerdict::Refused,
            BudgetVerdict::Within,
        );
        assert_eq!(
            decide_verdict(&cited, EvidenceVerdict::AllResolved, all_refused),
            Verdict::Refused(Refusal::CompileFailed),
            "compile is the first refusal the deterministic order reports"
        );

        let compile_ok = gates(
            GateVerdict::Passed,
            GateVerdict::Refused,
            GateVerdict::Refused,
            BudgetVerdict::Within,
        );
        assert_eq!(
            decide_verdict(&cited, EvidenceVerdict::AllResolved, compile_ok),
            Verdict::Refused(Refusal::TestFailed),
            "with compile passed, test is the next refusal reported"
        );

        let compile_test_ok = gates(
            GateVerdict::Passed,
            GateVerdict::Passed,
            GateVerdict::Refused,
            BudgetVerdict::Within,
        );
        assert_eq!(
            decide_verdict(&cited, EvidenceVerdict::AllResolved, compile_test_ok),
            Verdict::Refused(Refusal::LspDiagnosticsFailed),
            "with compile and test passed, lsp is the last refusal reported"
        );
    }

    /// Rule 4: budget exceeded → `BudgetExceeded` regardless of the gates.
    #[test]
    fn pinned_budget_exceeded_refuses_regardless_of_gates() {
        let cited = ExecutorOutcome::Completed {
            summary: "done".into(),
            claims: vec![cited_claim()],
        };
        let every_gate_refused = gates(
            GateVerdict::Refused,
            GateVerdict::Refused,
            GateVerdict::Refused,
            BudgetVerdict::Exceeded,
        );
        assert_eq!(
            decide_verdict(&cited, EvidenceVerdict::AllResolved, every_gate_refused),
            Verdict::Refused(Refusal::BudgetExceeded),
            "the budget outranks every gate refusal"
        );
        let every_gate_passed = gates(
            GateVerdict::Passed,
            GateVerdict::Passed,
            GateVerdict::Passed,
            BudgetVerdict::Exceeded,
        );
        assert_eq!(
            decide_verdict(&cited, EvidenceVerdict::AllResolved, every_gate_passed),
            Verdict::Refused(Refusal::BudgetExceeded),
            "a run past its budget is never accepted, whatever the gates say"
        );
    }

    /// Rule 5: `Failed` → `Abstained`. A FAILED RUN IS NOT A REFUSAL OF THE
    /// WORK — the run did not reach the acceptance question, so the gate
    /// refuses nothing; it declines to judge. The vocabulary distinction is
    /// the point: a refusal means "the evidence says no"; an abstention
    /// means "there is nothing to judge".
    #[test]
    fn pinned_failed_is_abstained_not_a_refusal() {
        for failure in [
            ExecutorFailure::Upstream("u".into()),
            ExecutorFailure::Protocol("p".into()),
            ExecutorFailure::Refused("r".into()),
            ExecutorFailure::Timeout,
        ] {
            let outcome = ExecutorOutcome::Failed { failure };
            assert_eq!(
                decide_verdict(
                    &outcome,
                    EvidenceVerdict::None,
                    gates(
                        GateVerdict::Refused,
                        GateVerdict::Refused,
                        GateVerdict::Refused,
                        BudgetVerdict::Exceeded
                    )
                ),
                Verdict::Abstained,
                "every failure shape abstains, whatever the evidence and gates say"
            );
        }
    }

    /// Rule 6: `Canceled` → `Abstained` — the run ended from outside; there
    /// is no completion claim to judge.
    #[test]
    fn pinned_canceled_is_abstained() {
        assert_eq!(
            decide_verdict(
                &ExecutorOutcome::Canceled,
                EvidenceVerdict::AllResolved,
                gates(
                    GateVerdict::Passed,
                    GateVerdict::Passed,
                    GateVerdict::Passed,
                    BudgetVerdict::Within
                )
            ),
            Verdict::Abstained
        );
    }

    /// Rule 7: `Incomplete` → `Abstained` — the run paused on a Question for
    /// a human; the acceptance question is simply not reached.
    #[test]
    fn pinned_incomplete_is_abstained() {
        let outcome = ExecutorOutcome::Incomplete {
            question: Question {
                prompt: "which database?".into(),
                kind: QuestionKind::Choice,
            },
        };
        assert_eq!(
            decide_verdict(
                &outcome,
                EvidenceVerdict::SomeUnresolved,
                gates(
                    GateVerdict::Refused,
                    GateVerdict::Passed,
                    GateVerdict::Passed,
                    BudgetVerdict::Within
                )
            ),
            Verdict::Abstained
        );
    }

    /// Totality: `decide_verdict` decides for EVERY input — the full
    /// cross-product of the closed input sets runs without a panic, and the
    /// positive space is pinned exactly: `Accepted` requires a `Completed`
    /// outcome whose claims carry citations, `AllResolved` evidence, every
    /// gate passed, and budget within.
    #[test]
    fn pinned_decide_verdict_is_total_over_the_input_cross_product() {
        let completed = [
            vec![], // zero claims
            vec![Claim {
                text: "bare".into(),
                citation: None,
            }],
            vec![cited_claim()],
        ];
        let evidence = [
            EvidenceVerdict::AllResolved,
            EvidenceVerdict::SomeUnresolved,
            EvidenceVerdict::None,
        ];
        let mut accepted_seen = 0;
        for claims in &completed {
            let outcome = ExecutorOutcome::Completed {
                summary: "s".into(),
                claims: claims.clone(),
            };
            for evidence in evidence {
                for compile in [GateVerdict::Passed, GateVerdict::Refused] {
                    for test in [GateVerdict::Passed, GateVerdict::Refused] {
                        for lsp in [GateVerdict::Passed, GateVerdict::Refused] {
                            for budget in [BudgetVerdict::Within, BudgetVerdict::Exceeded] {
                                let gate_set = gates(compile, test, lsp, budget);
                                let verdict = decide_verdict(&outcome, evidence, gate_set);
                                // The positive space, pinned from the rules:
                                // accepted ⟺ citations + AllResolved +
                                // all gates + within budget.
                                let justified = !claims.is_empty()
                                    && claims.iter().any(|c| c.citation.is_some())
                                    && evidence == EvidenceVerdict::AllResolved
                                    && compile == GateVerdict::Passed
                                    && test == GateVerdict::Passed
                                    && lsp == GateVerdict::Passed
                                    && budget == BudgetVerdict::Within;
                                match &verdict {
                                    Verdict::Accepted => {
                                        accepted_seen += 1;
                                        assert!(
                                            justified,
                                            "Accepted without its full justification: \
                                             claims={claims:?} evidence={evidence:?} gates={gate_set:?}"
                                        );
                                    }
                                    Verdict::Refused(_) => assert!(
                                        !justified,
                                        "a cell that satisfies the full justification \
                                         must never be refused: claims={claims:?} \
                                         evidence={evidence:?} gates={gate_set:?}"
                                    ),
                                    Verdict::Abstained => panic!(
                                        "a Completed outcome is never an abstention: \
                                         claims={claims:?} evidence={evidence:?} gates={gate_set:?}"
                                    ),
                                }
                            }
                        }
                    }
                }
            }
        }
        // Exactly one input combination justifies acceptance.
        assert_eq!(
            accepted_seen, 1,
            "exactly one cross-product cell is Accepted"
        );
        // The non-Completed outcomes never reach the evidence ladder.
        let others = [
            ExecutorOutcome::Failed {
                failure: ExecutorFailure::Timeout,
            },
            ExecutorOutcome::Incomplete {
                question: Question {
                    prompt: "p".into(),
                    kind: QuestionKind::Confirmation,
                },
            },
            ExecutorOutcome::Canceled,
        ];
        for outcome in &others {
            for evidence in evidence {
                for compile in [GateVerdict::Passed, GateVerdict::Refused] {
                    for budget in [BudgetVerdict::Within, BudgetVerdict::Exceeded] {
                        let verdict = decide_verdict(
                            outcome,
                            evidence,
                            gates(compile, GateVerdict::Passed, GateVerdict::Passed, budget),
                        );
                        assert_eq!(
                            verdict,
                            Verdict::Abstained,
                            "a non-Completed outcome abstains for every input: {outcome:?} {evidence:?}"
                        );
                    }
                }
            }
        }
    }
}
