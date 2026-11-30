//! The scaffold registry's kernel-side service core (SI0 S3): the act
//! boundary over `brain-scaffold-core`'s pure DML. It opens ONE
//! `BEGIN IMMEDIATE` transaction per act (the `policy_anchor` shape), calls
//! the crate, and lands each act's evidence row through
//! `record_tenant_checked` INSIDE the same transaction — a transition and
//! its evidence commit or roll back together, and an audit failure fails
//! the act.
//!
//! The sign is the law: nine checks in a pinned order, the first refusal
//! naming its code, the verdict RE-DERIVED from the stored paired counts —
//! never from the caller's headline claim — and the partial unique index as
//! the last line of defence. A refusal is an ACT, not an error: its
//! `scaffold.refuse` row commits, so every refusal is evidence. Only a
//! storage or audit failure is `Err` and rolls back.
//!
//! What is deliberately absent: no model call, no network path, no bench
//! re-execution, no replay classification, no delete — retire is the only
//! exit, and nothing promotes in SI0 (a held-out pair cannot legitimately
//! exist yet, so every sign is refused `held_out_not_measured`).

use rusqlite::Connection;
use sha2::{Digest, Sha256};

use crate::audit::{AuditKind, AuditStatus, DEFAULT_TENANT, record_tenant_checked};
use brain_scaffold_core::rule::{
    GUARDS, GuardCounts, PRIMARY_METRIC, Pair, VALIDATED_KINDS, VerdictInput, decide_verdict,
};
use brain_scaffold_core::store::{
    self, BenchRunInput as StoreBenchRun, BenchRunRow, ProposalRow, ScaffoldError,
};
use brain_scaffold_core::validate::{DIFF_MAX_LINES, validate_body};
use brain_scaffold_core::vocab::{Refusal, ScaffoldKind, ScaffoldStatus, Split, Warrant};

/// The one typed error of this core (the service-layer convention): an
/// `Input` the handler maps onto its 400 vocabulary, a `Database` failure
/// carried verbatim, or an `Audit` failure — which fails the act that owed
/// the row.
#[derive(Debug)]
pub enum ScaffoldActError {
    Input(String),
    Database(rusqlite::Error),
    Audit(crate::audit::AuditWriteError),
}

impl std::fmt::Display for ScaffoldActError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScaffoldActError::Input(detail) => write!(f, "scaffold act input: {detail}"),
            ScaffoldActError::Database(e) => write!(f, "scaffold act storage: {e}"),
            ScaffoldActError::Audit(e) => {
                write!(f, "scaffold act audit row failed (the act refuses): {e}")
            }
        }
    }
}

impl std::error::Error for ScaffoldActError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ScaffoldActError::Database(e) => Some(e),
            ScaffoldActError::Audit(e) => Some(e),
            ScaffoldActError::Input(_) => None,
        }
    }
}

impl From<rusqlite::Error> for ScaffoldActError {
    fn from(e: rusqlite::Error) -> Self {
        ScaffoldActError::Database(e)
    }
}

impl From<ScaffoldError> for ScaffoldActError {
    fn from(e: ScaffoldError) -> Self {
        match e {
            ScaffoldError::Database(db) => ScaffoldActError::Database(db),
            ScaffoldError::Vocabulary(value) => ScaffoldActError::Input(format!(
                "a closed vocabulary failed to parse back from its own CHECK list: {value}"
            )),
        }
    }
}

// ── the transaction discipline (the policy_anchor shape) ─────────────────

/// ONE `BEGIN IMMEDIATE` around an act: commits on any `Ok` outcome —
/// including a REFUSAL, whose `scaffold.refuse` row is the act's evidence —
/// and rolls back on any `Err` (including a failed audit write).
fn scaffold_act_tx<T>(
    conn: &Connection,
    what: &'static str,
    body: impl FnOnce(&Connection) -> Result<T, ScaffoldActError>,
) -> Result<T, ScaffoldActError> {
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| ScaffoldActError::Input(format!("{what} begin: {e}")))?;
    match body(conn) {
        Ok(v) => conn
            .execute_batch("COMMIT")
            .map_err(ScaffoldActError::Database)
            .map(|_| v),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// The sha256 content digest the store verifies raw outputs against, and the
/// candidate body carries.
fn sha256_hex(content: &str) -> String {
    hex::encode(Sha256::digest(content.as_bytes()))
}

/// One refuse row, inside the caller's transaction: the refusal is the act,
/// its evidence commits. An audit failure here fails the refusal act itself.
fn refuse_audit(
    conn: &Connection,
    actor: &str,
    code: Refusal,
    detail: String,
) -> Result<i64, ScaffoldActError> {
    record_tenant_checked(
        conn,
        AuditKind::Workflow,
        actor,
        "scaffold.refuse",
        AuditStatus::Denied,
        &format!("code={code} {detail}"),
        DEFAULT_TENANT,
    )
    .map_err(ScaffoldActError::Audit)
}

// ── record_candidate ─────────────────────────────────────────────────────

/// A candidate to record: the kind, the body, an optional parent (the
/// baseline a sign walks to), and the principal recording it.
pub struct CandidateInput<'a> {
    pub kind: &'a str,
    pub body: &'a str,
    pub parent_id: Option<i64>,
    pub created_by: &'a str,
}

/// What one record-candidate act did. A refusal carries the law's code — the
/// refusal row committed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CandidateOutcome {
    Recorded { scaffold_id: i64, audit_row_id: i64 },
    Refused { code: Refusal, audit_row_id: i64 },
}

/// Validate and record one candidate. The kind gate and the body cap apply
/// here (the crate's `validate_body`); an unknown or unvalidated kind is a
/// refusal naming `scaffold_kind_unvalidated`, audited and committed.
pub fn record_candidate(
    conn: &Connection,
    input: &CandidateInput<'_>,
) -> Result<CandidateOutcome, ScaffoldActError> {
    scaffold_act_tx(conn, "record_candidate", |tx| {
        let kind = match ScaffoldKind::try_from(input.kind) {
            Ok(kind) => kind,
            Err(code) => {
                let detail = format!(
                    "kind '{}' is not a scaffold this round validates",
                    input.kind
                );
                let audit_row_id = refuse_audit(tx, input.created_by, code, detail)?;
                return Ok(CandidateOutcome::Refused { code, audit_row_id });
            }
        };
        if let Err(code) = validate_body(kind, input.body) {
            let detail = format!(
                "kind '{}' refused by the body gate (validated this round: {:?})",
                input.kind,
                VALIDATED_KINDS
                    .iter()
                    .map(|k| k.as_str())
                    .collect::<Vec<_>>(),
            );
            let audit_row_id = refuse_audit(tx, input.created_by, code, detail)?;
            return Ok(CandidateOutcome::Refused { code, audit_row_id });
        }
        let body_hash = sha256_hex(input.body);
        let scaffold_id = store::insert_candidate(
            tx,
            kind,
            input.body,
            &body_hash,
            input.parent_id,
            input.created_by,
        )?;
        let audit_row_id = record_tenant_checked(
            tx,
            AuditKind::Workflow,
            input.created_by,
            "scaffold.propose",
            AuditStatus::Ok,
            &format!(
                "candidate scaffold_id={scaffold_id} kind={} body_sha256={body_hash}",
                kind.as_str()
            ),
            DEFAULT_TENANT,
        )
        .map_err(ScaffoldActError::Audit)?;
        Ok(CandidateOutcome::Recorded {
            scaffold_id,
            audit_row_id,
        })
    })
}

// ── record_bench_run ─────────────────────────────────────────────────────

/// One bench run to store. `raw_sha256` is computed HERE, in Rust, over the
/// raw bytes — the sign re-verifies it against the stored output.
pub struct BenchRunInput<'a> {
    pub scaffold_id: i64,
    pub split: &'a str,
    pub corpus_hash: &'a str,
    pub commit: &'a str,
    pub metric: &'a str,
    pub value: f64,
    pub raw_output: &'a str,
    /// The recording principal (A-3: the CLI computes, the route
    /// records — the route's caller is the audit row's actor).
    pub recorded_by: &'a str,
}

/// What one record-bench-run act did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BenchRunRecorded {
    pub run_id: i64,
    pub audit_row_id: i64,
}

/// Store one immutable run. There is no route and no production path that
/// reaches this in SI0 (plan law 3) — rows exist under test and in the drill
/// only; SI1's runner is the caller that makes this a live act.
pub fn record_bench_run(
    conn: &Connection,
    input: &BenchRunInput<'_>,
) -> Result<BenchRunRecorded, ScaffoldActError> {
    scaffold_act_tx(conn, "record_bench_run", |tx| {
        let split = match input.split {
            "dev" => Split::Dev,
            "held_out" => Split::HeldOut,
            other => {
                return Err(ScaffoldActError::Input(format!(
                    "split '{other}' is not one of dev/held_out"
                )));
            }
        };
        let raw_sha256 = sha256_hex(input.raw_output);
        let run_id = store::insert_bench_run(
            tx,
            &StoreBenchRun {
                scaffold_id: input.scaffold_id,
                split,
                corpus_hash: input.corpus_hash,
                commit: input.commit,
                metric: input.metric,
                value: input.value,
                raw_output: input.raw_output,
                raw_sha256: &raw_sha256,
            },
        )?;
        let audit_row_id = record_tenant_checked(
            tx,
            AuditKind::Workflow,
            input.recorded_by,
            "scaffold.bench_run",
            AuditStatus::Ok,
            &format!(
                "run run_id={run_id} scaffold_id={} split={} metric={} raw_sha256={raw_sha256}",
                input.scaffold_id, input.split, input.metric,
            ),
            DEFAULT_TENANT,
        )
        .map_err(ScaffoldActError::Audit)?;
        Ok(BenchRunRecorded {
            run_id,
            audit_row_id,
        })
    })
}

// ── record_proposal ──────────────────────────────────────────────────────

/// A proposal against one candidate: the diff (the artifact a sign binds its
/// digest to), the rationale, the warrant (a cited trace or the explicit
/// statement that none applies), and the principal recording it.
pub struct ProposalInput<'a> {
    pub scaffold_id: i64,
    pub diff: &'a str,
    pub rationale: &'a str,
    pub cites_trace: Option<&'a str>,
    pub warrant: &'a str,
    pub recorded_by: &'a str,
}

/// What one record-proposal act did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalRecorded {
    pub proposal_id: i64,
    pub audit_row_id: i64,
}

/// Record one proposal. The warrant's truth is the SIGN's business (step 5) —
/// a `cited` warrant with no trace lands here and is refused at sign.
pub fn record_proposal(
    conn: &Connection,
    input: &ProposalInput<'_>,
) -> Result<ProposalRecorded, ScaffoldActError> {
    scaffold_act_tx(conn, "record_proposal", |tx| {
        let warrant = match input.warrant {
            "cited" => Warrant::Cited,
            "not_applicable" => Warrant::NotApplicable,
            other => {
                return Err(ScaffoldActError::Input(format!(
                    "warrant '{other}' is not one of cited/not_applicable"
                )));
            }
        };
        let proposal_id = store::insert_proposal(
            tx,
            input.scaffold_id,
            input.diff,
            input.rationale,
            input.cites_trace,
            warrant,
            input.recorded_by,
        )?;
        let audit_row_id = record_tenant_checked(
            tx,
            AuditKind::Workflow,
            input.recorded_by,
            "scaffold.propose",
            AuditStatus::Ok,
            &format!(
                "proposal proposal_id={proposal_id} scaffold_id={} warrant={}",
                input.scaffold_id, input.warrant,
            ),
            DEFAULT_TENANT,
        )
        .map_err(ScaffoldActError::Audit)?;
        Ok(ProposalRecorded {
            proposal_id,
            audit_row_id,
        })
    })
}

// ── the sign ─────────────────────────────────────────────────────────────

/// A refusal the sign answered with: the law's code, the detail that names
/// what the check saw (the verdict, the k, the run), and the refusal row
/// that committed as evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignRefusal {
    pub code: Refusal,
    pub detail: String,
    pub audit_row_id: i64,
}

/// What one sign act did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignOutcome {
    Signed {
        proposal_id: i64,
        scaffold_id: i64,
        audit_row_id: i64,
    },
    Refused(SignRefusal),
}

/// The paired counts a held-out run's raw output carries: the primary
/// metric's improved/worsened pair and the four guards' pairs, all measured
/// against the same baseline on the same entries. SI1's runner produces this
/// JSON; the sign re-derives the verdict from it, never from the headline
/// `value` column.
#[derive(Debug, Clone, PartialEq)]
struct PairedCounts {
    improved: u32,
    worsened: u32,
    guards: GuardCounts,
}

/// Parse the paired counts. Anything malformed refuses as
/// `raw_output_mismatch` — evidence that does not say what it must is no
/// evidence.
fn parse_paired(raw: &str) -> Option<PairedCounts> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    let improved = value.get("improved")?.as_u64()?;
    let worsened = value.get("worsened")?.as_u64()?;
    let guards_obj = value.get("guards")?.as_object()?;
    let pair = |idx: usize| -> Option<Pair> {
        let entry = guards_obj.get(GUARDS[idx])?.as_object()?;
        Some(Pair {
            improved: u32::try_from(entry.get("improved")?.as_u64()?).ok()?,
            worsened: u32::try_from(entry.get("worsened")?.as_u64()?).ok()?,
        })
    };
    Some(PairedCounts {
        improved: u32::try_from(improved).ok()?,
        worsened: u32::try_from(worsened).ok()?,
        guards: GuardCounts::from_pairs([pair(0)?, pair(1)?, pair(2)?, pair(3)?]),
    })
}

/// The candidates tried against this baseline, read from the registry: one
/// plus every OTHER proposal recorded against a scaffold of this kind. The
/// first candidate tried reads k=1.
fn candidates_tried(
    conn: &Connection,
    kind: &str,
    proposal_id: i64,
) -> Result<u32, ScaffoldActError> {
    let prior: i64 = conn.query_row(
        "SELECT COUNT(*) FROM scaffold_proposal p JOIN scaffold s ON s.id = p.scaffold_id \
         WHERE s.kind = ?1 AND p.id != ?2",
        rusqlite::params![kind, proposal_id],
        |r| r.get(0),
    )?;
    let k = 1i64.saturating_add(prior);
    u32::try_from(k).map_err(|_| {
        ScaffoldActError::Input(format!(
            "registry candidate count {k} exceeds the rule's range"
        ))
    })
}

/// The run of one split, on the primary metric, for pairing.
fn primary_run(runs: &[BenchRunRow], split: Split) -> Option<&BenchRunRow> {
    runs.iter()
        .find(|r| r.metric == PRIMARY_METRIC && r.split == split)
}

/// The ISO-8601 stamp a sign writes. Time enters as unix seconds so a test
/// pins it (the service-layer convention).
fn iso_stamp(now_unix: i64) -> String {
    chrono::DateTime::from_timestamp(now_unix, 0)
        .unwrap_or(chrono::DateTime::UNIX_EPOCH)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Sign one proposal — the registry's only promotion path, in nine checks
/// whose first refusal wins and names its code:
///
/// 1. the proposal exists and is unsigned, else `proposal_not_found`;
/// 2. the signer is not the principal that recorded it, else
///    `proposer_cannot_sign`;
/// 3. the caller's digest binds the proposal's diff (the human gate's
///    fingerprint function), else `digest_required` / `digest_mismatch`;
/// 4. the kind is validated this round and the diff is under the cap, else
///    `scaffold_kind_unvalidated` / `diff_over_complexity_cap`;
/// 5. the warrant is `not_applicable`, or `cited` with a trace behind it,
///    else `warrant_unverified`;
/// 6. the candidate's AND its parent's runs exist on BOTH splits over ONE
///    corpus and commit, else `held_out_not_measured`;
/// 7. every stored raw output's digest is recomputed and matches, else
///    `raw_output_mismatch`;
/// 8. the verdict is re-derived from the held-out paired counts and the k
///    read from the registry — `inconclusive` and `fail` refuse
///    `gain_inside_noise`, the detail naming the verdict and the k;
/// 9. the parent retires, the candidate goes `active` (the partial unique
///    index is the last line of defence), the proposal is signed, audited,
///    committed.
///
/// A refusal is an `Ok` outcome: its `scaffold.refuse` row commits. Nothing
/// promotes in SI0 — a held-out pair cannot legitimately exist yet.
pub fn sign(
    conn: &Connection,
    proposal_id: i64,
    signer: &str,
    digest: Option<&str>,
    now_unix: i64,
) -> Result<SignOutcome, ScaffoldActError> {
    scaffold_act_tx(conn, "sign", |tx| {
        // 1. The proposal exists and is unsigned.
        let proposal: ProposalRow = match store::proposal_by_id(tx, proposal_id)? {
            Some(p) if p.signed_by.is_none() => p,
            Some(_) => {
                let detail = format!("proposal {proposal_id} is already signed");
                let audit_row_id = refuse_audit(tx, signer, Refusal::ProposalNotFound, detail)?;
                return Ok(SignOutcome::Refused(SignRefusal {
                    code: Refusal::ProposalNotFound,
                    detail: format!("proposal {proposal_id} already signed"),
                    audit_row_id,
                }));
            }
            None => {
                let detail = format!("proposal {proposal_id} not found");
                let audit_row_id =
                    refuse_audit(tx, signer, Refusal::ProposalNotFound, detail.clone())?;
                return Ok(SignOutcome::Refused(SignRefusal {
                    code: Refusal::ProposalNotFound,
                    detail,
                    audit_row_id,
                }));
            }
        };

        // 2. Proposer ≠ signer.
        if proposal.recorded_by == signer {
            let detail = format!(
                "proposal {} was recorded by the same principal that offered the sign",
                proposal.id
            );
            let audit_row_id = refuse_audit(tx, signer, Refusal::ProposerCannotSign, detail)?;
            return Ok(SignOutcome::Refused(SignRefusal {
                code: Refusal::ProposerCannotSign,
                detail: "the proposer cannot sign their own proposal".into(),
                audit_row_id,
            }));
        }

        // 3. The digest binds the proposal's diff — no digest, no sign.
        let Some(want) = digest else {
            let audit_row_id = refuse_audit(
                tx,
                signer,
                Refusal::DigestRequired,
                "no digest was passed with the sign".into(),
            )?;
            return Ok(SignOutcome::Refused(SignRefusal {
                code: Refusal::DigestRequired,
                detail: "the sign requires the proposal digest".into(),
                audit_row_id,
            }));
        };
        let bound = crate::workflow::channels::review_digest(&proposal.diff);
        if bound != want {
            let audit_row_id = refuse_audit(
                tx,
                signer,
                Refusal::DigestMismatch,
                format!("digest {want} does not match the proposal's bound {bound}"),
            )?;
            return Ok(SignOutcome::Refused(SignRefusal {
                code: Refusal::DigestMismatch,
                detail: "the digest does not match the proposal's diff".into(),
                audit_row_id,
            }));
        }

        // 4. The kind is validated this round; the diff is under the cap.
        let scaffold = store::scaffold_by_id(tx, proposal.scaffold_id)?.ok_or_else(|| {
            ScaffoldActError::Input(format!(
                "proposal {} points at scaffold {} which does not exist",
                proposal.id, proposal.scaffold_id
            ))
        })?;
        if !VALIDATED_KINDS.contains(&scaffold.kind) {
            let detail = format!(
                "kind '{}' is not validated this round (validated: {:?})",
                scaffold.kind.as_str(),
                VALIDATED_KINDS
                    .iter()
                    .map(|k| k.as_str())
                    .collect::<Vec<_>>(),
            );
            let audit_row_id = refuse_audit(tx, signer, Refusal::ScaffoldKindUnvalidated, detail)?;
            return Ok(SignOutcome::Refused(SignRefusal {
                code: Refusal::ScaffoldKindUnvalidated,
                detail: format!(
                    "kind '{}' is not validated this round",
                    scaffold.kind.as_str()
                ),
                audit_row_id,
            }));
        }
        if proposal.diff.lines().count() > DIFF_MAX_LINES {
            let detail = format!(
                "diff is {} lines, over the cap of {DIFF_MAX_LINES}",
                proposal.diff.lines().count()
            );
            let audit_row_id = refuse_audit(tx, signer, Refusal::DiffOverComplexityCap, detail)?;
            return Ok(SignOutcome::Refused(SignRefusal {
                code: Refusal::DiffOverComplexityCap,
                detail: "the diff is over the complexity cap".into(),
                audit_row_id,
            }));
        }

        // 5. The warrant: not_applicable, or cited with a trace behind it
        //    (presence only — the trace's content is a later stage's check).
        match proposal.warrant {
            Warrant::NotApplicable => {}
            Warrant::Cited => {
                if proposal.cites_trace.as_deref().is_none_or(str::is_empty) {
                    let audit_row_id = refuse_audit(
                        tx,
                        signer,
                        Refusal::WarrantUnverified,
                        "warrant is cited but no trace is behind it".into(),
                    )?;
                    return Ok(SignOutcome::Refused(SignRefusal {
                        code: Refusal::WarrantUnverified,
                        detail: "a cited warrant needs its trace".into(),
                        audit_row_id,
                    }));
                }
            }
        }

        // 6. Both runs, both splits, one corpus, one commit.
        let child_runs = store::bench_runs_for(tx, scaffold.id)?;
        let Some(parent_id) = scaffold.parent_id else {
            let audit_row_id = refuse_audit(
                tx,
                signer,
                Refusal::HeldOutNotMeasured,
                format!(
                    "scaffold {} has no parent baseline to pair against",
                    scaffold.id
                ),
            )?;
            return Ok(SignOutcome::Refused(SignRefusal {
                code: Refusal::HeldOutNotMeasured,
                detail: "no parent baseline exists".into(),
                audit_row_id,
            }));
        };
        let parent = store::scaffold_by_id(tx, parent_id)?.ok_or_else(|| {
            ScaffoldActError::Input(format!("parent scaffold {parent_id} does not exist"))
        })?;
        let parent_runs = store::bench_runs_for(tx, parent.id)?;
        let child_dev = primary_run(&child_runs, Split::Dev);
        let child_held = primary_run(&child_runs, Split::HeldOut);
        let parent_dev = primary_run(&parent_runs, Split::Dev);
        let parent_held = primary_run(&parent_runs, Split::HeldOut);
        let (child_dev, child_held, parent_dev, parent_held) =
            match (child_dev, child_held, parent_dev, parent_held) {
                (Some(a), Some(b), Some(c), Some(d)) => (a, b, c, d),
                _ => {
                    let audit_row_id = refuse_audit(
                        tx,
                        signer,
                        Refusal::HeldOutNotMeasured,
                        format!(
                            "the paired evidence is incomplete: child dev={}, child held_out={}, \
                             parent dev={}, parent held_out={}",
                            child_dev.is_some(),
                            child_held.is_some(),
                            parent_dev.is_some(),
                            parent_held.is_some(),
                        ),
                    )?;
                    return Ok(SignOutcome::Refused(SignRefusal {
                        code: Refusal::HeldOutNotMeasured,
                        detail: "the pair is not measured on both splits".into(),
                        audit_row_id,
                    }));
                }
            };
        let same_corpus = [child_dev, child_held, parent_dev, parent_held]
            .iter()
            .all(|r| r.corpus_hash == child_dev.corpus_hash);
        let same_commit = [child_dev, child_held, parent_dev, parent_held]
            .iter()
            .all(|r| r.commit == child_dev.commit);
        if !same_corpus || !same_commit {
            let audit_row_id = refuse_audit(
                tx,
                signer,
                Refusal::HeldOutNotMeasured,
                format!(
                    "the four runs do not share one corpus and commit (same_corpus={same_corpus} same_commit={same_commit})"
                ),
            )?;
            return Ok(SignOutcome::Refused(SignRefusal {
                code: Refusal::HeldOutNotMeasured,
                detail: "the pair is not over one corpus and commit".into(),
                audit_row_id,
            }));
        }

        // 7. Every stored raw output's digest is recomputed and compared.
        for run in [child_dev, child_held, parent_dev, parent_held] {
            if sha256_hex(&run.raw_output) != run.raw_sha256 {
                let audit_row_id = refuse_audit(
                    tx,
                    signer,
                    Refusal::RawOutputMismatch,
                    format!("run {} raw output does not match its stored digest", run.id),
                )?;
                return Ok(SignOutcome::Refused(SignRefusal {
                    code: Refusal::RawOutputMismatch,
                    detail: format!("run {} raw output does not match its stored digest", run.id),
                    audit_row_id,
                }));
            }
        }

        // 8. The verdict, re-derived: the held-out paired counts and the k
        //    read from the registry. The headline `value` column is never
        //    read — the caller's claim is not evidence.
        let Some(counts) = parse_paired(&child_held.raw_output) else {
            let audit_row_id = refuse_audit(
                tx,
                signer,
                Refusal::RawOutputMismatch,
                format!(
                    "run {} raw output does not carry the paired counts the verdict reads",
                    child_held.id
                ),
            )?;
            return Ok(SignOutcome::Refused(SignRefusal {
                code: Refusal::RawOutputMismatch,
                detail: "the held-out raw output does not carry the paired counts".into(),
                audit_row_id,
            }));
        };
        let k = candidates_tried(tx, scaffold.kind.as_str(), proposal.id)?;
        let verdict = decide_verdict(&VerdictInput {
            improved: counts.improved,
            worsened: counts.worsened,
            candidates_tried: k,
            guards: counts.guards,
        });
        if verdict != brain_scaffold_core::vocab::Verdict::Pass {
            let detail = format!(
                "verdict={verdict:?} k={k} improved={} worsened={}",
                counts.improved, counts.worsened
            );
            let audit_row_id = refuse_audit(tx, signer, Refusal::GainInsideNoise, detail.clone())?;
            return Ok(SignOutcome::Refused(SignRefusal {
                code: Refusal::GainInsideNoise,
                detail,
                audit_row_id,
            }));
        }

        // 9. Promote: retire the parent, activate the candidate, sign the
        //    proposal, audit, commit. The partial unique index is the last
        //    line of defence — a second active row cannot exist.
        store::retire_scaffold(tx, parent.id)?;
        store::activate_scaffold(tx, scaffold.id)?;
        let signed_at = iso_stamp(now_unix);
        store::mark_proposal_signed(tx, proposal.id, signer, &signed_at)?;
        let audit_row_id = record_tenant_checked(
            tx,
            AuditKind::Workflow,
            signer,
            "scaffold.sign",
            AuditStatus::Ok,
            &format!(
                "sign proposal_id={} scaffold_id={} parent_id={} k={k} verdict=pass",
                proposal.id, scaffold.id, parent.id
            ),
            DEFAULT_TENANT,
        )
        .map_err(ScaffoldActError::Audit)?;
        Ok(SignOutcome::Signed {
            proposal_id: proposal.id,
            scaffold_id: scaffold.id,
            audit_row_id,
        })
    })
}

// ── the reads ────────────────────────────────────────────────────────────

/// One scaffold row for the list surface.
#[derive(Debug, Clone, PartialEq)]
pub struct ListedScaffold {
    pub id: i64,
    pub kind: ScaffoldKind,
    pub status: ScaffoldStatus,
    pub parent_id: Option<i64>,
    pub created_by: String,
    pub created_at: String,
}

/// The registry's rows for review, optionally narrowed by kind and status.
pub fn list_scaffolds(
    conn: &Connection,
    kind: Option<&str>,
    status: Option<&str>,
) -> Result<Vec<ListedScaffold>, ScaffoldActError> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, status, parent_id, created_by, created_at \
         FROM scaffold WHERE (?1 IS NULL OR kind = ?1) AND (?2 IS NULL OR status = ?2) \
         ORDER BY id",
    )?;
    let mut rows = stmt.query(rusqlite::params![kind, status])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let kind_text: String = row.get("kind")?;
        let status_text: String = row.get("status")?;
        out.push(ListedScaffold {
            id: row.get("id")?,
            kind: ScaffoldKind::try_from(kind_text.as_str()).map_err(|code| {
                ScaffoldActError::Input(format!("stored kind {kind_text}: {code}"))
            })?,
            status: match status_text.as_str() {
                "candidate" => ScaffoldStatus::Candidate,
                "active" => ScaffoldStatus::Active,
                "retired" => ScaffoldStatus::Retired,
                other => {
                    return Err(ScaffoldActError::Input(format!(
                        "stored status {other} is outside the closed vocabulary"
                    )));
                }
            },
            parent_id: row.get("parent_id")?,
            created_by: row.get("created_by")?,
            created_at: row.get("created_at")?,
        });
    }
    Ok(out)
}

/// The stored runs for review, optionally narrowed to one scaffold.
pub fn list_bench_runs(
    conn: &Connection,
    scaffold_id: Option<i64>,
) -> Result<Vec<BenchRunRow>, ScaffoldActError> {
    match scaffold_id {
        Some(id) => Ok(store::bench_runs_for(conn, id)?),
        None => {
            let mut stmt = conn.prepare(
                "SELECT id, scaffold_id, split, corpus_hash, [commit], metric, value, \
                 raw_output, raw_sha256 FROM bench_run ORDER BY id",
            )?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                let split_text: String = row.get("split")?;
                let split = match split_text.as_str() {
                    "dev" => Split::Dev,
                    "held_out" => Split::HeldOut,
                    other => {
                        return Err(ScaffoldActError::Input(format!(
                            "stored split {other} is outside the closed vocabulary"
                        )));
                    }
                };
                out.push(BenchRunRow {
                    id: row.get("id")?,
                    scaffold_id: row.get("scaffold_id")?,
                    split,
                    corpus_hash: row.get("corpus_hash")?,
                    commit: row.get("commit")?,
                    metric: row.get("metric")?,
                    value: row.get("value")?,
                    raw_output: row.get("raw_output")?,
                    raw_sha256: row.get("raw_sha256")?,
                });
            }
            Ok(out)
        }
    }
}
