//! Protocol adapters for the scaffold registry's four surfaces (SI0 S4):
//! two reads over the registry's rows, and the two writes — the propose act
//! and the sign act. The handler parses and authorizes only: the refusal
//! law, the nine-step sign, the audit rows, and the transactions all live in
//! `crate::service::scaffold`, and the refusal codes ride its outcome enums.
//!
//! The gate order follows the delivery family's, and is not an accident:
//! `refuse_agent` (the agent class, before any read — the refusal cannot be
//! turned into an existence oracle) → `authorize` (Read/Write on `global` —
//! the registry is one global surface, not a per-domain one) → pool → the
//! core in ONE `spawn_blocking`. The ROLE gate rides the SIGN alone (A-4's
//! signed table: the reads are Read, the propose is Write, and only the
//! sign's capability work — `scaffold_sign` as the role capability, a
//! role-less JWT refused through APPROVAL_CAPABILITIES, the agent preset
//! through its own `can` list, a principal-less caller refused outright,
//! because proposer ≠ signer needs a subject to name). The registry's
//! government lives in its writes; its reads and its inert proposals are
//! cheap by design.
//!
//! The read seam runs once on each assembled response, at the emission
//! boundary. Nothing here holds SQL.

use std::collections::HashMap;
use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde::Deserialize;

use crate::AppState;
use crate::handlers::HandlerError;
use crate::handlers::auth::OptPrincipal;
use crate::service::scaffold as core;

fn scaffold_error(error: core::ScaffoldActError) -> HandlerError {
    match error {
        // The caller's malformed closed-vocabulary word or id shape: the
        // route's 400.
        core::ScaffoldActError::Input(detail) => {
            HandlerError::bad_request("scaffold_invalid_input", detail)
        }
        // Probe-blind: a storage failure is a 500 that says the act failed
        // and nothing else.
        core::ScaffoldActError::Database(_) => HandlerError::internal("scaffold act failed"),
        // An audit failure failed the act loudly in the core; the surface
        // says the same without the audit chain's internals.
        core::ScaffoldActError::Audit(_) => HandlerError::internal("scaffold act failed"),
    }
}

/// A refusal outcome onto the route's conflict vocabulary: 409 with the
/// law's code as the error code and the detail as the message.
fn refusal_error(code: brain_scaffold_core::vocab::Refusal, detail: &str) -> HandlerError {
    HandlerError::conflict_with(
        code.as_str(),
        detail.to_string(),
        serde_json::json!({ "refusal": code.as_str() }),
    )
}

/// `GET /workflow/scaffolds` — the registry's rows for review, optionally
/// narrowed by `kind` and `status`. Probe-blind list: an empty registry reads
/// the same as a filtered-out one.
pub async fn get_workflow_scaffolds(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    let principal = principal.0;
    // A-4's gate for this surface is `Read`, and ONLY Read: the registry's
    // rows are cheap to look at, and the registry's government lives in its
    // writes (the sign's capability, the nine-step law). No role gate here —
    // the workflow family's role shape would smuggle a capability past the
    // signed table, and the authz matrix pins the difference.
    super::authorize(&principal, crate::auth::Action::Read, "", "global")?;
    let pool = super::resolve_domain_pool(&state.registry, None)?;

    let kind = params.get("kind").map(String::as_str).map(str::to_owned);
    let status = params.get("status").map(String::as_str).map(str::to_owned);
    let rows = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let conn = pool.get().map_err(HandlerError::db_down)?;
        core::list_scaffolds(&conn, kind.as_deref(), status.as_deref()).map_err(scaffold_error)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("{e}")))??;

    let mut response = serde_json::json!({
        "scaffolds": rows.iter().map(|r| serde_json::json!({
            "id": r.id,
            "kind": r.kind.as_str(),
            "status": r.status.as_str(),
            "parent_id": r.parent_id,
            "created_by": r.created_by,
            "created_at": r.created_at,
        })).collect::<Vec<_>>(),
    });
    super::sanitize_value_strings(&mut response);
    Ok(Json(response))
}

/// `GET /workflow/scaffolds/bench-runs` — the stored paired evidence,
/// optionally narrowed to one scaffold. The raw outputs are the runs' own
/// bytes; the read seam covers them like any stored text.
pub async fn get_workflow_scaffold_bench_runs(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    let principal = principal.0;
    // Same as the list read: A-4's gate is `Read` and only Read — the
    // stored evidence is review material; the three refusal arms are the sign's.
    super::authorize(&principal, crate::auth::Action::Read, "", "global")?;
    let pool = super::resolve_domain_pool(&state.registry, None)?;

    let scaffold_id = params
        .get("scaffold_id")
        .map(String::as_str)
        .map(|raw| raw.parse::<i64>())
        .transpose()
        .map_err(|_| {
            HandlerError::bad_request("scaffold_invalid_input", "scaffold_id must be an integer")
        })?;
    let rows = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let conn = pool.get().map_err(HandlerError::db_down)?;
        core::list_bench_runs(&conn, scaffold_id).map_err(scaffold_error)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("{e}")))??;

    let mut response = serde_json::json!({
        "bench_runs": rows.iter().map(|r| serde_json::json!({
            "id": r.id,
            "scaffold_id": r.scaffold_id,
            "split": r.split.as_str(),
            "corpus_hash": r.corpus_hash,
            "commit": r.commit,
            "metric": r.metric,
            "value": r.value,
            "raw_sha256": r.raw_sha256,
        })).collect::<Vec<_>>(),
    });
    super::sanitize_value_strings(&mut response);
    Ok(Json(response))
}

/// The propose act's body: a NEW candidate's kind/body plus its proposal, or
/// `scaffold_id` alone to propose against a candidate that already exists.
/// One act, one response carrying both ids — the registry's write surface is
/// the proposal, and a proposal needs something to propose about.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScaffoldProposalBody {
    #[serde(default)]
    pub scaffold_id: Option<i64>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub parent_id: Option<i64>,
    pub diff: String,
    pub rationale: String,
    #[serde(default)]
    pub cites_trace: Option<String>,
    pub warrant: String,
}

/// `POST /workflow/scaffolds/proposals` — record a candidate and its
/// proposal in one act, or attach a proposal to an existing candidate. The
/// candidate half may refuse (`scaffold_kind_unvalidated` for a kind this
/// round does not validate); the refusal is a 409 naming its code, and its
/// `scaffold.refuse` audit row has already committed inside the core.
pub async fn post_workflow_scaffold_proposal(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Json(body): Json<ScaffoldProposalBody>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    let principal = principal.0;
    // The propose act carries NO agent-class refusal, and A-4's gate is bare
    // `Write` — no role gate: a proposal is inert until a human signs it,
    // and the proposer's subject is recorded (the agent loopback has one —
    // the SIGN's proposer ≠ signer check is what makes that meaningful; the
    // review queue's own precedent lets the class propose and never
    // dispose). The three refusal arms are the sign's.
    super::authorize(&principal, crate::auth::Action::Write, "", "global")?;
    let pool = super::resolve_domain_pool(&state.registry, None)?;

    let who = super::recall::principal_label(&principal);
    let outcome = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let conn = pool.get().map_err(HandlerError::db_down)?;
        // The candidate half: only when the body brings one. A proposal
        // against an existing candidate skips it.
        let scaffold_id = match body.scaffold_id {
            Some(id) => id,
            None => {
                let kind = body.kind.as_deref().ok_or_else(|| {
                    HandlerError::bad_request(
                        "scaffold_invalid_input",
                        "a new candidate needs its kind (or scaffold_id to propose against)",
                    )
                })?;
                let raw_body = body.body.as_deref().ok_or_else(|| {
                    HandlerError::bad_request(
                        "scaffold_invalid_input",
                        "a new candidate needs its body (or scaffold_id to propose against)",
                    )
                })?;
                match core::record_candidate(
                    &conn,
                    &core::CandidateInput {
                        kind,
                        body: raw_body,
                        parent_id: body.parent_id,
                        created_by: &who,
                    },
                )
                .map_err(scaffold_error)?
                {
                    core::CandidateOutcome::Recorded { scaffold_id, .. } => scaffold_id,
                    core::CandidateOutcome::Refused { code, .. } => {
                        return Err(refusal_error(
                            code,
                            "the candidate was refused; nothing was proposed",
                        ));
                    }
                }
            }
        };
        let recorded = core::record_proposal(
            &conn,
            &core::ProposalInput {
                scaffold_id,
                diff: &body.diff,
                rationale: &body.rationale,
                cites_trace: body.cites_trace.as_deref(),
                warrant: &body.warrant,
                recorded_by: &who,
            },
        )
        .map_err(scaffold_error)?;
        Ok((scaffold_id, recorded.proposal_id))
    })
    .await
    .map_err(|e| HandlerError::internal(format!("{e}")))??;

    let (scaffold_id, proposal_id) = outcome;
    let mut response = serde_json::json!({
        "scaffold_id": scaffold_id,
        "proposal_id": proposal_id,
        "status": "candidate",
    });
    super::sanitize_value_strings(&mut response);
    Ok(Json(response))
}

/// The sign act's query: `?digest=` — the proposal-digest binding. Absent is
/// the core's `digest_required`; stale is `digest_mismatch`.
#[derive(Debug, Deserialize)]
pub struct ScaffoldSignQuery {
    #[serde(default)]
    pub digest: Option<String>,
}

/// `POST /workflow/scaffolds/{id}/sign` — the registry's one promotion act.
/// Write + `scaffold_sign` (A-9): the agent class and the agent preset are
/// refused by their own gates, a role-less JWT through APPROVAL_CAPABILITIES,
/// and a principal-less caller here — the sign names a subject or it names
/// nothing.
pub async fn post_workflow_scaffold_sign(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(id): Path<i64>,
    Query(query): Query<ScaffoldSignQuery>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    let principal = principal.0;
    // A principal-less caller has no subject: proposer ≠ signer cannot be
    // checked for two opaque tokens, so the act refuses before any gate.
    let Some(p) = &principal else {
        return Err(HandlerError::forbidden(
            crate::auth::Action::Write,
            "global",
            "global",
        ));
    };
    super::delivery::refuse_agent(p)?;
    super::authorize(&principal, crate::auth::Action::Write, "", "global")?;
    let pool = super::resolve_domain_pool(&state.registry, None)?;
    super::authorize_role(&principal, &pool, "scaffold_sign")?;

    let who = super::recall::principal_label(&principal);
    let now = jiff::Timestamp::now().as_second();
    let outcome = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let conn = pool.get().map_err(HandlerError::db_down)?;
        core::sign(&conn, id, &who, query.digest.as_deref(), now).map_err(scaffold_error)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("{e}")))??;

    match outcome {
        core::SignOutcome::Signed {
            proposal_id,
            scaffold_id,
            audit_row_id,
        } => {
            let mut response = serde_json::json!({
                "proposal_id": proposal_id,
                "scaffold_id": scaffold_id,
                "status": "active",
                "audit_row_id": audit_row_id,
            });
            super::sanitize_value_strings(&mut response);
            Ok(Json(response))
        }
        core::SignOutcome::Refused(refusal) => Err(refusal_error(refusal.code, &refusal.detail)),
    }
}

/// `POST /workflow/scaffolds/bench-runs` — SI1's recording route (A-3's
/// shape: the CLI COMPUTES; this route RECORDS). The route recomputes
/// `raw_sha256` over the posted raw output and refuses on mismatch — it
/// verifies, it does not trust. It runs nothing: the stored row is the
/// evidence, the audit row is the act.
/// The POST body: the CLI's computed run (A-3's shape).
#[derive(Debug, Clone, serde::Deserialize)]
pub struct ScaffoldBenchRunBody {
    pub scaffold_id: i64,
    pub split: String,
    pub corpus_hash: String,
    pub commit: String,
    pub metric: String,
    pub value: f64,
    pub raw_output: String,
}

pub async fn post_workflow_scaffold_bench_runs(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Json(body): Json<ScaffoldBenchRunBody>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    let principal = principal.0;
    // The record is an act (it feeds the sign's paired evidence), so the
    // gate is bare `Write` on global — the same posture as the proposals
    // route: inert until a human signs, and the recording principal is
    // audited.
    super::authorize(&principal, crate::auth::Action::Write, "", "global")?;
    let pool = super::resolve_domain_pool(&state.registry, None)?;

    let who = super::recall::principal_label(&principal);
    let outcome = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let conn = pool.get().map_err(HandlerError::db_down)?;
        crate::service::scaffold::record_bench_run(
            &conn,
            &crate::service::scaffold::BenchRunInput {
                scaffold_id: body.scaffold_id,
                split: &body.split,
                corpus_hash: &body.corpus_hash,
                commit: &body.commit,
                metric: &body.metric,
                value: body.value,
                raw_output: &body.raw_output,
                recorded_by: &who,
            },
        )
        .map_err(|e| HandlerError::bad_request("scaffold_invalid_input", e.to_string()))
    })
    .await
    .map_err(|e| HandlerError::internal(format!("bench-run record task: {e}")))??;

    Ok(Json(serde_json::json!({
        "run_id": outcome.run_id,
        "audit_row_id": outcome.audit_row_id,
    })))
}
