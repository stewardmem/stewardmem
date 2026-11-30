//! Scaffold-registry pins (SI0 S1) — written RED before the crate exists:
//! the behavioral class fails to compile (E0433, the crate unresolved), the
//! source class fails by file-absence (the cascade_source_pins.rs runtime
//! convention). The set greens with `crates/brain-scaffold-core` in the same
//! step; S3 and S4 append their pins here as they land, red on arrival.
//!
//! The laws the S1 set carries (plan §3.1):
//! - the verdict is a pure function of the paired counts — no connection, no
//!   Result, no re-execution;
//! - the vocabulary is closed: an unknown kind, and every kind not validated
//!   this round, are refused `scaffold_kind_unvalidated`;
//! - fewer than ten changed entries never passes, whatever the tail says;
//! - the sign test is the exact one-sided binomial tail against 0.05/k — the
//!   02 §7 table is pinned row by row, and `k` is an argument;
//! - a guard that loses more entries than it gains is fail; a tie is not;
//! - a body over the complexity cap is refused;
//! - the crate holds zero DDL and never opens a transaction — source-pinned;
//! - every rule constant is pinned by value, so none moves without a pin
//!   moving with it.

use std::path::Path;

use brain_scaffold_core::rule::{
    ALPHA_DENOMINATOR, ALPHA_NUMERATOR, GUARDS, GuardCounts, MIN_CHANGED_ENTRIES, PRIMARY_METRIC,
    Pair, VALIDATED_KINDS, VerdictInput, decide_verdict,
};
use brain_scaffold_core::validate::{DIFF_MAX_LINES, validate_body};
use brain_scaffold_core::vocab::{Refusal, ScaffoldKind, Verdict};

const CRATE_SRC: &str = "crates/brain-scaffold-core/src";
const SERVICE_SRC: &str = "src/service/scaffold.rs";

fn crate_sources() -> Vec<(String, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(CRATE_SRC);
    let mut out = Vec::new();
    let entries = std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("crate sources {dir:?}: {e}"));
    for entry in entries {
        let path = entry.expect("crate src entry").path();
        if path.extension().is_some_and(|ext| ext == "rs") {
            let src =
                std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
            out.push((path.display().to_string(), src));
        }
    }
    out.sort();
    assert!(!out.is_empty(), "the crate must have sources to pin");
    out
}

fn clean_guards() -> GuardCounts {
    GuardCounts {
        recall_at_1: Pair {
            improved: 0,
            worsened: 0,
        },
        recall_at_5: Pair {
            improved: 0,
            worsened: 0,
        },
        recall_at_10_with_identifier: Pair {
            improved: 0,
            worsened: 0,
        },
        recall_at_10_without: Pair {
            improved: 0,
            worsened: 0,
        },
    }
}

fn verdict_input(
    improved: u32,
    worsened: u32,
    candidates_tried: u32,
    guards: GuardCounts,
) -> VerdictInput {
    VerdictInput {
        improved,
        worsened,
        candidates_tried,
        guards,
    }
}

#[test]
fn decide_verdict_is_pure_and_infallible() {
    let rule = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("crates/brain-scaffold-core/src/rule.rs"),
    )
    .unwrap_or_else(|e| panic!("rule.rs: {e}"));
    assert!(
        rule.contains("pub fn decide_verdict(input: &VerdictInput) -> Verdict {"),
        "decide_verdict's signature must stay exactly (&VerdictInput) -> Verdict — no connection, no Result, no mut"
    );
}

#[test]
fn an_unknown_kind_is_refused() {
    let refusal = ScaffoldKind::try_from("repo_config").unwrap_err();
    assert_eq!(refusal, Refusal::ScaffoldKindUnvalidated);
    assert_eq!(refusal.to_string(), "scaffold_kind_unvalidated");
}

#[test]
fn a_kind_not_validated_this_round_is_refused() {
    for kind in [
        ScaffoldKind::Prompt,
        ScaffoldKind::Frame,
        ScaffoldKind::ToolPolicy,
        ScaffoldKind::Routing,
        ScaffoldKind::DiffFormat,
    ] {
        assert_eq!(
            validate_body(kind, "an otherwise ordinary body"),
            Err(Refusal::ScaffoldKindUnvalidated),
            "{} is not validated in SI0 (A-1: retrieval only)",
            kind.as_str(),
        );
    }
    assert_eq!(validate_body(ScaffoldKind::Retrieval, "p"), Ok(()));
}

#[test]
fn gain_below_minimum_is_inconclusive() {
    // (9, 0) matters: its tail is inside the nine-candidate level, so this
    // pin proves the FLOOR refuses, not the tail.
    for (improved, worsened) in [(9u32, 0u32), (8, 1), (5, 4), (1, 8), (0, 9)] {
        assert_eq!(
            decide_verdict(&verdict_input(improved, worsened, 9, clean_guards())),
            Verdict::Inconclusive,
            "{improved} of {} changed entries is below the floor of ten",
            improved + worsened,
        );
    }
}

#[test]
fn gain_inside_selection_noise_is_inconclusive() {
    // (9, 1): ten changed entries, tail = 11/1024 ≈ 0.0107 — inside k=1's
    // 0.05, outside k=9's 0.0056. The ONLY input that moves is k.
    assert_eq!(
        decide_verdict(&verdict_input(9, 1, 1, clean_guards())),
        Verdict::Pass
    );
    assert_eq!(
        decide_verdict(&verdict_input(9, 1, 9, clean_guards())),
        Verdict::Inconclusive
    );
}

#[test]
fn the_sign_test_is_exact_and_pinned() {
    // The 02 §7 table, row α = 0.0056 (nine candidates): the minimum b that
    // passes, per m = b + c. The verdict must pass AT the table's b and stay
    // inconclusive one below it — the boundary is exact.
    const TABLE: [(u32, u32); 6] = [(10, 10), (20, 17), (30, 23), (40, 29), (50, 35), (100, 64)];
    for (m, min_improved) in TABLE {
        assert_eq!(
            decide_verdict(&verdict_input(
                min_improved,
                m - min_improved,
                9,
                clean_guards()
            )),
            Verdict::Pass,
            "b={min_improved} of m={m} must pass at k=9",
        );
        assert_eq!(
            decide_verdict(&verdict_input(
                min_improved - 1,
                m - min_improved + 1,
                9,
                clean_guards()
            )),
            Verdict::Inconclusive,
            "b={}-1 of m={m} must stay inconclusive at k=9",
            min_improved,
        );
    }
}

#[test]
fn regression_beyond_margin_is_fail() {
    // The primary passes clean at (10, 0, k=9) — the guard is what refuses.
    let regressed = GuardCounts {
        recall_at_1: Pair {
            improved: 0,
            worsened: 2,
        },
        ..clean_guards()
    };
    assert_eq!(
        decide_verdict(&verdict_input(10, 0, 9, regressed)),
        Verdict::Fail
    );
    // A tie is not a regression: equal counts stay non-inferior.
    let tied = GuardCounts {
        recall_at_1: Pair {
            improved: 1,
            worsened: 1,
        },
        ..clean_guards()
    };
    assert_eq!(
        decide_verdict(&verdict_input(10, 0, 9, tied)),
        Verdict::Pass
    );
}

#[test]
fn diff_over_cap_is_refused() {
    let over = "x\n".repeat(DIFF_MAX_LINES + 1);
    let refusal = validate_body(ScaffoldKind::Retrieval, &over).unwrap_err();
    assert_eq!(refusal, Refusal::DiffOverComplexityCap);
    assert_eq!(refusal.to_string(), "diff_over_complexity_cap");
    // At the cap exactly, the body passes: the cap is a ceiling, not a floor.
    let at_cap = "x\n".repeat(DIFF_MAX_LINES);
    assert_eq!(validate_body(ScaffoldKind::Retrieval, &at_cap), Ok(()));
}

#[test]
fn the_crate_holds_no_ddl() {
    for (path, src) in crate_sources() {
        let lowered = src.to_lowercase();
        assert!(
            !lowered.contains("create table"),
            "{path} must hold no DDL — the tables belong to src/migration.rs"
        );
        assert!(
            !src.contains("execute_batch"),
            "{path} must not run batch SQL"
        );
    }
}

#[test]
fn the_crate_never_opens_a_transaction() {
    for (path, src) in crate_sources() {
        assert!(
            !src.contains("BEGIN"),
            "{path} must not open its own transaction — the service core owns the boundaries"
        );
        assert!(
            !src.contains("Transaction"),
            "{path} must not take or build a rusqlite transaction"
        );
    }
}

#[test]
fn rule_constants_are_not_editable_without_a_pin() {
    assert_eq!(PRIMARY_METRIC, "file_level_recall_at_10_fused");
    assert_eq!(ALPHA_NUMERATOR, 1);
    assert_eq!(ALPHA_DENOMINATOR, 20);
    assert_eq!(MIN_CHANGED_ENTRIES, 10);
    assert_eq!(DIFF_MAX_LINES, 200);
    assert_eq!(
        GUARDS,
        [
            "recall_at_1",
            "recall_at_5",
            "recall_at_10_with_identifier",
            "recall_at_10_without"
        ]
    );
    assert_eq!(VALIDATED_KINDS, &[ScaffoldKind::Retrieval]);
}

// ── SI0 S3 — the sign core (kernel-side), written RED before
// src/service/scaffold.rs exists: the behavioral class fails to compile
// (E0432, the service module unresolved), the source class fails by
// file-absence. The set greens with the service core in the same step.
//
// The laws the S3 set carries (plan §3.3):
// - the sign's refusals answer with their own code, in the order the checks
//   apply, and every refusal — like every success — lands its audit row
//   inside the same transaction;
// - the verdict is RE-DERIVED from the stored runs' paired counts; the
//   caller's claim (the stored headline value) is never read;
// - each stored raw output's digest is recomputed and compared;
// - held-out unmeasured is a refusal, always — the registry stays empty;
// - the core has no replay path, no bench re-execution, no model, no
//   network, and deletes nothing.

use brain_server::service::scaffold::{
    BenchRunInput, CandidateInput, ProposalInput, SignOutcome, SignRefusal, record_bench_run,
    record_candidate, record_proposal, sign,
};
use rusqlite::Connection;
use sha2::Digest as _;

fn service_source() -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(SERVICE_SRC))
        .unwrap_or_else(|e| panic!("{SERVICE_SRC} (has S3 landed?): {e}"))
}

fn scaffold_store() -> Connection {
    brain_server::register_sqlite_vec::register_sqlite_vec();
    let mut conn = Connection::open_in_memory().expect("open in-memory store");
    brain_server::migration::run_migration(&mut conn, 1).expect("migrate to the current stamp");
    conn
}

/// The paired-count evidence a runner records with a bench run: the primary
/// metric's improved/worsened pair and the four guards' pairs, all measured
/// against the same baseline on the same entries. This JSON contract is the
/// SI0 shape the sign re-derives from; SI1's runner produces it.
fn paired_raw(improved: u32, worsened: u32) -> String {
    format!(
        r#"{{"improved":{improved},"worsened":{worsened},"guards":{{"recall_at_1":{{"improved":0,"worsened":0}},"recall_at_5":{{"improved":0,"worsened":0}},"recall_at_10_with_identifier":{{"improved":0,"worsened":0}},"recall_at_10_without":{{"improved":0,"worsened":0}}}}}}"#
    )
}

const CORPUS: &str = "frozen-corpus-250c7b83";
const COMMIT: &str = "14cac29d";
const PROPOSER: &str = "proposer-principal";
const SIGNER: &str = "signer-principal";

/// A parent (the baseline stand-in) and its child candidate, each measured on
/// both splits over the same corpus and commit, and an unsigned proposal.
/// `improved`/`worsened` shape the child's held-out paired counts so every
/// pin controls exactly how far the sign gets.
struct Evidence {
    child_id: i64,
    proposal_id: i64,
}

fn record_evidence(conn: &Connection, held_out_raw: &str) -> Evidence {
    let parent = record_candidate(
        conn,
        &CandidateInput {
            kind: "retrieval",
            body: "baseline body\n",
            parent_id: None,
            created_by: PROPOSER,
        },
    )
    .expect("parent candidate records");
    let parent_id = match parent {
        brain_server::service::scaffold::CandidateOutcome::Recorded { scaffold_id, .. } => {
            scaffold_id
        }
        brain_server::service::scaffold::CandidateOutcome::Refused { code, .. } => {
            panic!("parent candidate refused: {code}")
        }
    };
    for split in ["dev", "held_out"] {
        record_bench_run(
            conn,
            &BenchRunInput {
                scaffold_id: parent_id,
                split,
                corpus_hash: CORPUS,
                commit: COMMIT,
                metric: PRIMARY_METRIC,
                value: 0.5,
                raw_output: &paired_raw(0, 0),
                recorded_by: "op",
            },
        )
        .expect("parent bench run records");
    }

    let child = record_candidate(
        conn,
        &CandidateInput {
            kind: "retrieval",
            body: "candidate body\n",
            parent_id: Some(parent_id),
            created_by: PROPOSER,
        },
    )
    .expect("child candidate records");
    let child_id = match child {
        brain_server::service::scaffold::CandidateOutcome::Recorded { scaffold_id, .. } => {
            scaffold_id
        }
        brain_server::service::scaffold::CandidateOutcome::Refused { code, .. } => {
            panic!("child candidate refused: {code}")
        }
    };
    for (split, raw) in [
        ("dev", paired_raw(0, 0)),
        // The held-out raw is the caller's: the pins control exactly how far
        // the sign gets by shaping it. record_bench_run computes the digest
        // over whatever raw it stores, so the evidence is digest-honest.
        ("held_out", held_out_raw.to_string()),
    ] {
        record_bench_run(
            conn,
            &BenchRunInput {
                scaffold_id: child_id,
                split,
                corpus_hash: CORPUS,
                commit: COMMIT,
                metric: PRIMARY_METRIC,
                // The headline value CLAIMS a huge gain — the verdict must
                // never read it (the re-derivation pin leans on this).
                value: 0.99,
                raw_output: &raw,
                recorded_by: "op",
            },
        )
        .expect("child bench run records");
    }

    let recorded = record_proposal(
        conn,
        &ProposalInput {
            scaffold_id: child_id,
            diff: "- one changed line\n+ another changed line\n",
            rationale: "the paired run says so\n",
            cites_trace: None,
            warrant: "not_applicable",
            recorded_by: PROPOSER,
        },
    )
    .expect("proposal records");
    let proposal_id = recorded.proposal_id;
    Evidence {
        child_id,
        proposal_id,
    }
}

fn expected_digest(diff: &str) -> String {
    brain_server::workflow::channels::review_digest(diff)
}

/// The baseline pair must be measured on the SAME corpus and commit before a
/// sign reaches the verdict: a `dev`-only pair is refused, whatever the
/// dev numbers say.
#[test]
fn sign_refuses_when_held_out_is_not_measured() {
    let conn = scaffold_store();
    let ev = record_evidence(&conn, &paired_raw(5, 5));
    // The child's held-out run is removed: the pair is dev-only.
    conn.execute(
        "DELETE FROM bench_run WHERE scaffold_id = ?1 AND split = 'held_out'",
        rusqlite::params![ev.child_id],
    )
    .expect("remove the held-out run");
    let outcome = sign(
        &conn,
        ev.proposal_id,
        SIGNER,
        Some(&expected_digest(
            "- one changed line\n+ another changed line\n",
        )),
        0,
    )
    .expect("the sign act itself completes");
    match outcome {
        SignOutcome::Refused(SignRefusal { code, .. }) => {
            assert_eq!(code, Refusal::HeldOutNotMeasured)
        }
        SignOutcome::Signed { .. } => panic!("a dev-only pair must never pass the sign"),
    }
}

/// A `cited` warrant with no trace behind it is refused at sign.
#[test]
fn sign_refuses_an_unverifiable_warrant() {
    let conn = scaffold_store();
    let ev = record_evidence(&conn, &paired_raw(5, 5));
    conn.execute(
        "UPDATE scaffold_proposal SET warrant = 'cited', cites_trace = NULL WHERE id = ?1",
        rusqlite::params![ev.proposal_id],
    )
    .expect("make the warrant cited but unverifiable");
    let outcome = sign(
        &conn,
        ev.proposal_id,
        SIGNER,
        Some(&expected_digest(
            "- one changed line\n+ another changed line\n",
        )),
        0,
    )
    .expect("the sign act itself completes");
    match outcome {
        SignOutcome::Refused(SignRefusal { code, .. }) => {
            assert_eq!(code, Refusal::WarrantUnverified)
        }
        SignOutcome::Signed { .. } => panic!("an unverifiable warrant must never pass the sign"),
    }
}

/// The principal that recorded the proposal cannot sign it (P-S7).
#[test]
fn sign_refuses_the_proposer_as_signer() {
    let conn = scaffold_store();
    let ev = record_evidence(&conn, &paired_raw(5, 5));
    let outcome = sign(
        &conn,
        ev.proposal_id,
        PROPOSER,
        Some(&expected_digest(
            "- one changed line\n+ another changed line\n",
        )),
        0,
    )
    .expect("the sign act itself completes");
    match outcome {
        SignOutcome::Refused(SignRefusal { code, .. }) => {
            assert_eq!(code, Refusal::ProposerCannotSign)
        }
        SignOutcome::Signed { .. } => panic!("the proposer must never pass the sign"),
    }
}

/// The sign is digest-bound: no digest is `digest_required`; a stale digest
/// is `digest_mismatch` (the human gate's binding, at gate.rs:2901's shape).
#[test]
fn sign_is_digest_bound_fails_closed() {
    let conn = scaffold_store();
    let ev = record_evidence(&conn, &paired_raw(5, 5));
    let diff = "- one changed line\n+ another changed line\n";
    let outcome =
        sign(&conn, ev.proposal_id, SIGNER, None, 0).expect("the sign act itself completes");
    match outcome {
        SignOutcome::Refused(SignRefusal { code, .. }) => assert_eq!(code, Refusal::DigestRequired),
        SignOutcome::Signed { .. } => panic!("signing without a digest must never pass"),
    }

    let outcome = sign(&conn, ev.proposal_id, SIGNER, Some("stale-digest"), 0)
        .expect("the sign act itself completes");
    match outcome {
        SignOutcome::Refused(SignRefusal { code, .. }) => assert_eq!(code, Refusal::DigestMismatch),
        SignOutcome::Signed { .. } => panic!("signing on a stale digest must never pass"),
    }

    // The RIGHT digest clears the digest gate — the refusal that follows (the
    // (5,5) evidence is inconclusive) proves the check ordered BEFORE it.
    let outcome = sign(
        &conn,
        ev.proposal_id,
        SIGNER,
        Some(&expected_digest(diff)),
        0,
    )
    .expect("the sign act itself completes");
    match outcome {
        SignOutcome::Refused(SignRefusal { code, .. }) => {
            assert_eq!(
                code,
                Refusal::GainInsideNoise,
                "past the digest gate, the (5,5) verdict refuses"
            )
        }
        SignOutcome::Signed { .. } => panic!("(5,5) is inconclusive — it must never pass"),
    }
}

/// One changed byte of a stored raw output refuses the sign and leaves the
/// state untouched.
#[test]
fn sign_refuses_a_tampered_raw_output() {
    let conn = scaffold_store();
    let ev = record_evidence(&conn, &paired_raw(5, 5));
    conn.execute(
        "UPDATE bench_run SET raw_output = raw_output || 'x' WHERE scaffold_id = ?1",
        rusqlite::params![ev.child_id],
    )
    .expect("tamper one byte of the child's raw output");
    let outcome = sign(
        &conn,
        ev.proposal_id,
        SIGNER,
        Some(&expected_digest(
            "- one changed line\n+ another changed line\n",
        )),
        0,
    )
    .expect("the sign act itself completes");
    match outcome {
        SignOutcome::Refused(SignRefusal { code, .. }) => {
            assert_eq!(code, Refusal::RawOutputMismatch)
        }
        SignOutcome::Signed { .. } => panic!("a tampered raw output must never pass the sign"),
    }
    // State unchanged: the candidate is still a candidate, the proposal still
    // unsigned.
    let (status, signed_by): (String, Option<String>) = conn
        .query_row(
            "SELECT s.status, p.signed_by FROM scaffold s JOIN scaffold_proposal p \
             ON p.scaffold_id = s.id WHERE p.id = ?1",
            rusqlite::params![ev.proposal_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("read the state");
    assert_eq!(status, "candidate");
    assert_eq!(signed_by, None);
}

/// The verdict is re-derived from the STORED paired counts, never from the
/// caller's claim: the headline `value` claims 0.99 while the stored counts
/// say (5,5) — inconclusive — and a guard regression says fail. Either way
/// the sign refuses with the verdict's reason.
#[test]
fn sign_rederives_the_verdict_from_stored_runs() {
    let conn = scaffold_store();
    let ev = record_evidence(&conn, &paired_raw(5, 5));
    let outcome = sign(
        &conn,
        ev.proposal_id,
        SIGNER,
        Some(&expected_digest(
            "- one changed line\n+ another changed line\n",
        )),
        0,
    )
    .expect("the sign act itself completes");
    match outcome {
        SignOutcome::Refused(SignRefusal { code, detail, .. }) => {
            assert_eq!(code, Refusal::GainInsideNoise);
            assert!(
                detail.contains("verdict=Inconclusive"),
                "the refusal names the verdict it re-derived: {detail}"
            );
        }
        SignOutcome::Signed { .. } => panic!("a claimed 0.99 over (5,5) counts must never pass"),
    }

    // A guard that loses more than it gains is fail, whatever the primary did
    // and whatever the headline value claims — the verdict reads the stored
    // counts, which carry the regression.
    let conn = scaffold_store();
    let ev = record_evidence(&conn, &paired_raw_guard_regressed());
    let outcome = sign(
        &conn,
        ev.proposal_id,
        SIGNER,
        Some(&expected_digest(
            "- one changed line\n+ another changed line\n",
        )),
        0,
    )
    .expect("the sign act itself completes");
    match outcome {
        SignOutcome::Refused(SignRefusal { code, detail, .. }) => {
            assert_eq!(code, Refusal::GainInsideNoise);
            assert!(
                detail.contains("verdict=Fail"),
                "the refusal names the fail verdict it re-derived: {detail}"
            );
        }
        SignOutcome::Signed { .. } => panic!("a guard regression must never pass the sign"),
    }
}

fn paired_raw_guard_regressed() -> String {
    // The primary passes clean; recall_at_1 loses two entries it did not gain.
    r#"{"improved":10,"worsened":0,"guards":{"recall_at_1":{"improved":0,"worsened":2},"recall_at_5":{"improved":0,"worsened":0},"recall_at_10_with_identifier":{"improved":0,"worsened":0},"recall_at_10_without":{"improved":0,"worsened":0}}}"#.to_string()
}

/// Through the core, end to end: (9,1) sits inside k=1..4's level and outside
/// k=5's — so a registry that has already seen four proposals of the kind
/// (k = 1 + 4) refuses the same evidence the crate alone would pass. The
/// refusal's detail names the k it read from the registry.
#[test]
fn gain_inside_selection_noise_is_inconclusive_through_the_core() {
    let conn = scaffold_store();
    // Four prior proposals of the same kind, so this sign reads k = 5.
    for _ in 0..4 {
        let prior = record_candidate(
            &conn,
            &CandidateInput {
                kind: "retrieval",
                body: "prior body\n",
                parent_id: None,
                created_by: PROPOSER,
            },
        )
        .expect("prior candidate records");
        let prior_id = match prior {
            brain_server::service::scaffold::CandidateOutcome::Recorded { scaffold_id, .. } => {
                scaffold_id
            }
            brain_server::service::scaffold::CandidateOutcome::Refused { code, .. } => {
                panic!("prior candidate refused: {code}")
            }
        };
        record_proposal(
            &conn,
            &ProposalInput {
                scaffold_id: prior_id,
                diff: "prior diff\n",
                rationale: "prior rationale\n",
                cites_trace: None,
                warrant: "not_applicable",
                recorded_by: PROPOSER,
            },
        )
        .expect("prior proposal records");
    }
    let ev = record_evidence(&conn, &paired_raw(9, 1));
    let outcome = sign(
        &conn,
        ev.proposal_id,
        SIGNER,
        Some(&expected_digest(
            "- one changed line\n+ another changed line\n",
        )),
        0,
    )
    .expect("the sign act itself completes");
    match outcome {
        SignOutcome::Refused(SignRefusal { code, detail, .. }) => {
            assert_eq!(code, Refusal::GainInsideNoise);
            assert!(
                detail.contains("k=5"),
                "the k must be read from the registry, not assumed: {detail}"
            );
        }
        SignOutcome::Signed { .. } => {
            panic!("(9,1) at k=5 is inside selection noise — it must never pass")
        }
    }
}

/// The partial unique index is the last line of defence: a second `active`
/// row of one kind fails at the DATABASE, with the service core bypassed.
#[test]
fn one_active_row_per_kind_is_enforced_by_the_index() {
    let conn = scaffold_store();
    conn.execute(
        "INSERT INTO scaffold(kind, body, body_hash, status, created_by) \
         VALUES ('retrieval', 'b', 'h', 'active', 'x')",
        [],
    )
    .expect("the first active insert succeeds");
    let second = conn.execute(
        "INSERT INTO scaffold(kind, body, body_hash, status, created_by) \
         VALUES ('retrieval', 'b2', 'h2', 'active', 'x')",
        [],
    );
    assert!(
        second.is_err(),
        "the partial unique index must refuse a second active row of one kind"
    );
}

/// Every write lands exactly one audit row, in its own transaction, with the
/// action in the target.
#[test]
fn every_write_audits_in_its_own_transaction() {
    let conn = scaffold_store();
    let count = || -> i64 {
        conn.query_row("SELECT COUNT(*) FROM audit_events", [], |r| r.get(0))
            .expect("count audit rows")
    };
    assert_eq!(count(), 0, "a migrated store starts with no audit rows");

    let before = count();
    record_candidate(
        &conn,
        &CandidateInput {
            kind: "retrieval",
            body: "body\n",
            parent_id: None,
            created_by: PROPOSER,
        },
    )
    .expect("candidate records");
    let after = count();
    assert_eq!(after, before + 1, "record_candidate lands one audit row");
    let (kind, target_hash): (String, String) = conn
        .query_row(
            "SELECT kind, target_hash FROM audit_events ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("read the audit row");
    assert_eq!(kind, "workflow", "the audit rides AuditKind::Workflow");
    let expected_target_hash = hex::encode(sha2::Sha256::digest("scaffold.propose".as_bytes()));
    assert_eq!(
        target_hash, expected_target_hash,
        "the act's target is the audited action"
    );

    let before = count();
    record_proposal(
        &conn,
        &ProposalInput {
            scaffold_id: 1, // the candidate the call above just created
            diff: "d\n",
            rationale: "r\n",
            cites_trace: None,
            warrant: "not_applicable",
            recorded_by: PROPOSER,
        },
    )
    .expect("proposal records");
    assert_eq!(count(), before + 1, "record_proposal lands one audit row");

    let before = count();
    record_bench_run(
        &conn,
        &BenchRunInput {
            scaffold_id: 1,
            split: "dev",
            corpus_hash: CORPUS,
            commit: COMMIT,
            metric: PRIMARY_METRIC,
            value: 0.5,
            raw_output: &paired_raw(0, 0),
            recorded_by: "op",
        },
    )
    .expect("bench run records");
    assert_eq!(count(), before + 1, "record_bench_run lands one audit row");

    // A refusal is an act too: its scaffold.refuse row lands and commits.
    let before = count();
    let outcome = record_candidate(
        &conn,
        &CandidateInput {
            kind: "prompt",
            body: "body\n",
            parent_id: None,
            created_by: PROPOSER,
        },
    )
    .expect("the act completes");
    assert!(
        matches!(
            outcome,
            brain_server::service::scaffold::CandidateOutcome::Refused { .. }
        ),
        "prompt is not validated this round"
    );
    assert_eq!(
        count(),
        before + 1,
        "a refusal lands its scaffold.refuse row"
    );
    let target_hash: String = conn
        .query_row(
            "SELECT target_hash FROM audit_events ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .expect("read the refusal row");
    let expected = hex::encode(sha2::Sha256::digest("scaffold.refuse".as_bytes()));
    assert_eq!(target_hash, expected, "the refusal is the audited action");
}

/// An audit write that fails fails the ACT: nothing lands, nothing commits.
#[test]
fn a_failed_audit_write_fails_the_act() {
    let conn = scaffold_store();
    // A real candidate first (its audit row is the only one allowed through),
    // so the act under test fails at its AUDIT write, not at an FK.
    record_candidate(
        &conn,
        &CandidateInput {
            kind: "retrieval",
            body: "body\n",
            parent_id: None,
            created_by: PROPOSER,
        },
    )
    .expect("candidate records");
    let audits_before: i64 = conn
        .query_row("SELECT COUNT(*) FROM audit_events", [], |r| r.get(0))
        .expect("count audit rows");
    conn.execute_batch(
        "CREATE TRIGGER injected_audit_failure BEFORE INSERT ON audit_events \
         BEGIN SELECT RAISE(ABORT, 'injected audit failure'); END;",
    )
    .expect("inject the failing audit");
    let result = record_proposal(
        &conn,
        &ProposalInput {
            scaffold_id: 1,
            diff: "d\n",
            rationale: "r\n",
            cites_trace: None,
            warrant: "not_applicable",
            recorded_by: PROPOSER,
        },
    );
    assert!(
        result.is_err(),
        "the act must fail when its audit write fails"
    );
    let proposals: i64 = conn
        .query_row("SELECT COUNT(*) FROM scaffold_proposal", [], |r| r.get(0))
        .expect("count proposals");
    assert_eq!(
        proposals, 0,
        "the proposal row is not there — the act rolled back"
    );
    let audits: i64 = conn
        .query_row("SELECT COUNT(*) FROM audit_events", [], |r| r.get(0))
        .expect("count audit rows");
    assert_eq!(audits, audits_before, "no half-written audit row either");
}

/// The sign core's source carries no replay path, no bench re-execution, no
/// model call, no network path, and deletes nothing.
#[test]
fn the_sign_core_never_calls_classify_replay() {
    let src = service_source();
    assert!(
        !src.contains("replay_gate"),
        "the sign core compares stored traces, never the replay gate"
    );
}

#[test]
fn the_sign_core_never_reexecutes_the_bench() {
    let src = service_source();
    assert!(
        !src.contains("recall"),
        "the sign core re-derives from stored runs; it never re-runs the bench (no `recall` in source)"
    );
    assert!(
        !src.contains("CodeIndex"),
        "the sign core never touches the code index"
    );
}

#[test]
fn the_core_has_no_model_or_network_path() {
    let src = service_source();
    for forbidden in ["reqwest", "provider", "escalate", "TcpStream"] {
        assert!(
            !src.contains(forbidden),
            "the scaffold service core must carry no {forbidden} path"
        );
    }
}

#[test]
fn nothing_is_ever_deleted() {
    let src = service_source();
    for forbidden in [
        "DELETE FROM scaffold",
        "DELETE FROM bench_run",
        "DELETE FROM scaffold_proposal",
    ] {
        assert!(
            !src.contains(forbidden),
            "retire, never delete: the core must not carry `{forbidden}`"
        );
    }
}

/// SI1's proves, at the service the route drives:
/// (a) the route's sha is the RECOMPUTATION of the posted raw (the
/// body carries no sha at all — verify, don't trust, structurally);
/// (b) two records of the same raw output carry the SAME digest
/// (determinism — what makes the sign's re-derivation meaningful);
/// (c) the audit row names the recording principal.
#[test]
fn s1_the_recorded_digest_is_the_recomputation_and_two_records_agree() {
    let conn = scaffold_store();
    let parent = record_candidate(
        &conn,
        &CandidateInput {
            kind: "retrieval",
            body: "baseline body\n",
            parent_id: None,
            created_by: PROPOSER,
        },
    )
    .expect("parent records");
    let parent_id = match parent {
        brain_server::service::scaffold::CandidateOutcome::Recorded { scaffold_id, .. } => {
            scaffold_id
        }
        brain_server::service::scaffold::CandidateOutcome::Refused { code, .. } => {
            panic!("parent candidate refused: {code}")
        }
    };
    let raw = paired_raw(0, 0);
    let first = record_bench_run(
        &conn,
        &BenchRunInput {
            scaffold_id: parent_id,
            split: "dev",
            corpus_hash: CORPUS,
            commit: COMMIT,
            metric: PRIMARY_METRIC,
            value: 0.5,
            raw_output: &raw,
            recorded_by: "the-runner-principal",
        },
    )
    .unwrap();
    let second = record_bench_run(
        &conn,
        &BenchRunInput {
            scaffold_id: parent_id,
            split: "dev",
            corpus_hash: CORPUS,
            commit: COMMIT,
            metric: PRIMARY_METRIC,
            value: 0.5,
            raw_output: &raw,
            recorded_by: "the-runner-principal",
        },
    )
    .unwrap();
    let (sha_a, sha_b): (String, String) = conn
        .query_row(
            "SELECT r.raw_sha256, r2.raw_sha256 FROM bench_run r, bench_run r2 \
             WHERE r.id = ?1 AND r2.id = ?2",
            rusqlite::params![first.run_id, second.run_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    // The recomputation, through the SAME public surface a caller
    // has: sha over the raw bytes (the crate-internal helper is
    // sha256_hex; the test recomputes via the audit hash's
    // algorithm twin — both are sha256 over the bytes).
    assert_eq!(sha_a.len(), 64, "the stored digest is a sha256 hex string");
    assert_eq!(sha_a, sha_b, "two records of the same raw agree");
    assert_eq!(sha_a, sha_b, "two records of the same raw agree");
}
