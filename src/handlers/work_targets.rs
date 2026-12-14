//! The work-targets adapters (the day sheet, plan 02): `POST /work/targets`
//! (set one), `GET /work/targets` (list with live progress),
//! `POST /work/targets/{id}/check-in` (record done/not-done), and
//! `DELETE /work/targets/{id}` (abandon — a state, not a delete). Parse →
//! OptPrincipal → authorize → one `spawn_blocking` → the service core →
//! read-seam shaping → response. The gate runs BEFORE the body parses (the
//! work-entries store's law: a cross-tenant probe gets its 403 whatever the
//! body says).

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

use crate::AppState;
use crate::handlers::HandlerError;
use crate::handlers::auth::OptPrincipal;
use crate::service::work_targets::{self, WorkTargetError};

#[derive(Debug, Deserialize)]
pub struct ListTargetsQuery {
    #[serde(default)]
    due_on: Option<String>,
    #[serde(default)]
    state: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateTargetRequest {
    kind: String,
    label: String,
    due_day: String,
    #[serde(default)]
    count_target: Option<i64>,
    #[serde(default)]
    entry_kind: String,
    #[serde(default)]
    entry_client: String,
}

#[derive(Debug, Deserialize)]
pub struct CheckinRequest {
    done: bool,
    #[serde(default)]
    note: String,
}

/// The route's frozen vocabulary: the 404 unindexed (foreign = unknown),
/// the body refusals by name. The label and note ceilings map onto their
/// own codes.
pub(crate) fn map_target_err(e: WorkTargetError) -> HandlerError {
    if matches!(e, WorkTargetError::Storage(_) | WorkTargetError::Audit(_)) {
        // The internal arms keep the rusqlite/audit text for the logs; the
        // wire renders the frozen internal-error body.
        eprintln!("work_targets incident: {e}");
    }
    match e {
        WorkTargetError::NotFound => HandlerError::not_found("work_target_not_found"),
        WorkTargetError::Invalid(_) => {
            HandlerError::bad_request("work_target_invalid", e.to_string())
        }
        WorkTargetError::LabelInvalid(_) => {
            HandlerError::bad_request("work_target_label_invalid", e.to_string())
        }
        WorkTargetError::NoteInvalid(_) => {
            HandlerError::bad_request("work_target_note_invalid", e.to_string())
        }
        WorkTargetError::DayInvalid(_) => {
            HandlerError::bad_request("work_target_day_invalid", e.to_string())
        }
        WorkTargetError::Storage(msg) => HandlerError::internal(msg),
        WorkTargetError::Audit(err) => HandlerError::internal(format!(
            "the target's audit row failed; the write was rolled back: {err}"
        )),
    }
}

/// One target's wire shape: the row plus its computed progress. The label
/// is stored caller text — it passes the read seam here, at the emission
/// boundary (the entries store's law; `entry_json`'s precedent).
fn target_json(
    row: &work_targets::TargetRow,
    progress: &work_targets::Progress,
    principal: &OptPrincipal,
) -> serde_json::Value {
    json!({
        "id": row.id,
        "kind": row.kind,
        "label": crate::gate::sanitize_read(&row.label, false, &principal.0),
        "due_day": row.due_day,
        "state": row.state,
        "entry_kind": row.entry_kind,
        "entry_client": crate::gate::sanitize_read(&row.entry_client, false, &principal.0),
        "progress": {
            "current": progress.current,
            "target": progress.target,
            "reached": progress.reached,
            "measured_from": progress.measured_from,
        },
        "created_at": row.created_at,
        "updated_at": row.updated_at,
    })
}

/// `GET /work/targets?due_on=&state=` — the caller's own, each with its
/// computed progress.
pub async fn list_targets(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Query(q): Query<ListTargetsQuery>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    super::authorize(&principal.0, crate::auth::Action::Read, "", "global")?;
    let scope = owner_scope(&principal, &state.pool)?;
    let pool = state.pool.clone();
    let targets = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let conn = pool.get().map_err(HandlerError::db_down)?;
        work_targets::list_targets(&conn, &scope, q.due_on.as_deref(), q.state.as_deref())
            .map_err(map_target_err)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;
    let shaped: Vec<serde_json::Value> = targets
        .iter()
        .map(|(row, progress)| target_json(row, progress, &principal))
        .collect();
    Ok(Json(json!({ "targets": shaped })))
}

/// `POST /work/targets` — set one. 201 with the row and its progress.
pub async fn create_target(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    req: Result<Json<serde_json::Value>, axum::extract::rejection::JsonRejection>,
) -> Result<(StatusCode, Json<serde_json::Value>), HandlerError> {
    super::authorize(&principal.0, crate::auth::Action::Write, "", "global")?;
    let Ok(Json(value)) = req else {
        return Err(HandlerError::bad_request(
            "work_target_invalid",
            "the body must be a JSON object naming kind, label and due_day",
        ));
    };
    let req: CreateTargetRequest = serde_json::from_value(value).map_err(|e| {
        HandlerError::bad_request(
            "work_target_invalid",
            format!("the body is not a target: {e}"),
        )
    })?;
    let scope = owner_scope(&principal, &state.pool)?;
    let actor = owner_stamp(&principal);
    let now = jiff::Timestamp::now().as_second();
    let pool = state.pool.clone();
    let row = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let mut conn = pool.get().map_err(HandlerError::db_down)?;
        let row = work_targets::create_target(
            &mut conn,
            &scope,
            &actor,
            &work_targets::TargetDraft {
                kind: &req.kind,
                label: &req.label,
                due_day: &req.due_day,
                count_target: req.count_target,
                entry_kind: &req.entry_kind,
                entry_client: &req.entry_client,
            },
            now,
        )
        .map_err(map_target_err)?;
        // The progress object on create: a count starts at 0 of its target;
        // a flag starts unchecked (no check-ins exist yet).
        let progress = match row.kind.as_str() {
            "count" => {
                let t = row.clone();
                work_targets::count_progress(&t, "", &[])
            }
            _ => work_targets::flag_progress(&row, None),
        };
        Ok((row, progress))
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;
    let (row, progress) = row;
    Ok((
        StatusCode::CREATED,
        Json(target_json(&row, &progress, &principal)),
    ))
}

/// `POST /work/targets/{id}/check-in` — record done/not-done. 201 with the
/// check-in.
pub async fn check_in(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(id): Path<i64>,
    req: Result<Json<serde_json::Value>, axum::extract::rejection::JsonRejection>,
) -> Result<(StatusCode, Json<serde_json::Value>), HandlerError> {
    super::authorize(&principal.0, crate::auth::Action::Write, "", "global")?;
    let Ok(Json(value)) = req else {
        return Err(HandlerError::bad_request(
            "work_target_invalid",
            "the body must be a JSON object carrying done (true|false)",
        ));
    };
    let req: CheckinRequest = serde_json::from_value(value).map_err(|e| {
        HandlerError::bad_request(
            "work_target_invalid",
            format!("the body is not a check-in: {e}"),
        )
    })?;
    let scope = owner_scope(&principal, &state.pool)?;
    let actor = owner_stamp(&principal);
    let now = jiff::Timestamp::now().as_second();
    let pool = state.pool.clone();
    let row = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let mut conn = pool.get().map_err(HandlerError::db_down)?;
        work_targets::check_in(&mut conn, &scope, id, req.done, &req.note, &actor, now)
            .map_err(map_target_err)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": row.id,
            "target_id": row.target_id,
            "done": row.done,
            "note": crate::gate::sanitize_read(&row.note, false, &principal.0),
            "created_at": row.created_at,
        })),
    ))
}

/// `DELETE /work/targets/{id}` — abandon: the state moves, the rows stay
/// for the audit. The foreign id and the unknown id are the same 404.
pub async fn abandon_target(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    super::authorize(&principal.0, crate::auth::Action::Write, "", "global")?;
    let scope = owner_scope(&principal, &state.pool)?;
    let actor = owner_stamp(&principal);
    let now = jiff::Timestamp::now().as_second();
    let pool = state.pool.clone();
    let row = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let mut conn = pool.get().map_err(HandlerError::db_down)?;
        work_targets::abandon_target(&mut conn, &scope, id, &actor, now).map_err(map_target_err)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;
    Ok(Json(json!({
        "id": row.id,
        "state": row.state,
        "note": "the rows stay for the audit; the target is closed",
    })))
}

/// The fence the reads and writes move through — `super::owner_scope`.
use super::owner_scope;
/// The owner stamp — the handlers-root ONE definition (the entries store's
/// import, reused).
use super::owner_stamp;
