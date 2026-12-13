//! The work-entry store's four adapters (the day sheet, plan 01):
//! `POST /work/entries`, `GET /work/entries`, `PATCH /work/entries/{id}`,
//! `DELETE /work/entries/{id}`. Parse → OptPrincipal → authorize → one
//! `spawn_blocking` → the service core → read-seam shaping → response. No
//! SQL, no caps, no FK ordering here — the core holds the laws; this module
//! holds the wire.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

use crate::handlers::auth::OptPrincipal;
use crate::handlers::HandlerError;
use crate::service::work_entries::{self, EntryDraft, EntryPatch, WorkEntryError};
use crate::AppState;

/// The wire's bounded query (the bounds law: every input bounded, the
/// Rust-side arbiter decides — never SQL). `day` is optional; without it
/// the recent history reads newest first.
#[derive(Debug, Deserialize)]
pub struct ListQuery {
    day: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct CreateEntryRequest {
    day: String,
    kind: String,
    text: String,
    #[serde(default)]
    client: String,
    #[serde(default)]
    r#ref: String,
    #[serde(default)]
    minutes: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct PatchEntryRequest {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    client: Option<String>,
    #[serde(default)]
    r#ref: Option<String>,
    #[serde(default)]
    minutes: Option<i64>,
    #[serde(default)]
    kind: Option<String>,
}

/// The owner stamp every entry write carries: the principal's `sub`, or the
/// loopback operator's label — `super::owner_stamp` (ONE definition, the
/// chat store's derivation, hoisted to the handlers root when the work
/// store needed the same stamp).
use super::owner_stamp;
/// The fence the reads and writes move through — `super::owner_scope`, the
/// same one definition (the record gate's resolved owner set, re-resolved
/// per request).
use super::owner_scope;

/// The route's frozen vocabulary: one refusal code per arbiter, the 404
/// unindexed (foreign = unknown). Statuses follow the house shape — a
/// by-name arbiter refusal is a 400 naming the cap.
pub(crate) fn map_entry_err(e: WorkEntryError) -> HandlerError {
    match e {
        WorkEntryError::NotFound => HandlerError::not_found("work_entry_not_found"),
        WorkEntryError::TextInvalid(_) => {
            HandlerError::bad_request("work_entry_text_invalid", e.to_string())
        }
        WorkEntryError::ClientInvalid(_) => {
            HandlerError::bad_request("work_entry_client_invalid", e.to_string())
        }
        WorkEntryError::RefInvalid(_) => {
            HandlerError::bad_request("work_entry_ref_invalid", e.to_string())
        }
        WorkEntryError::MinutesInvalid(_) => {
            HandlerError::bad_request("work_entry_minutes_invalid", e.to_string())
        }
        WorkEntryError::DayInvalid(_) => {
            HandlerError::bad_request("work_entry_day_invalid", e.to_string())
        }
        WorkEntryError::PageInvalid => {
            HandlerError::bad_request("work_entry_invalid", e.to_string())
        }
        WorkEntryError::KindInvalid(_) => {
            HandlerError::bad_request("work_entry_kind_invalid", e.to_string())
        }
        // The link's refusal carries its reason (the closed shape, the
        // owner fence, the connector posture) — one code, the plan's own.
        WorkEntryError::LinkInvalid(_) => {
            HandlerError::bad_request("work_entry_link_invalid", e.to_string())
        }
        WorkEntryError::Storage(msg) => HandlerError::internal(msg),
        WorkEntryError::Audit(err) => HandlerError::internal(format!(
            "the entry's audit row failed; the write was rolled back: {err}"
        )),
    }
}

/// The kind's wire fence IS the storage arbiter (`valid_entry_kind`) — the
/// wire and the store name one vocabulary; refused here first so the wire
/// names the refusal before the store is opened.
use crate::service::work_entries::valid_entry_kind as valid_kind;

/// One row's wire shape. The text is the caller-typed stored text: it passes
/// the read seam HERE, at the emission boundary (the chat store's law —
/// stored text never emits raw, even though the write already screened it;
/// the seam is idempotent and the boundary is where the law lives).
fn entry_json(row: &work_entries::EntryRow, principal: &OptPrincipal) -> serde_json::Value {
    json!({
        "id": row.id,
        "day": row.day,
        "kind": row.kind,
        "text": crate::gate::sanitize_read(&row.text, false, &principal.0),
        "client": crate::gate::sanitize_read(&row.client, false, &principal.0),
        "ref": crate::gate::sanitize_read(&row.ref_, false, &principal.0),
        "minutes": row.minutes,
        "source": row.source,
        "seq": row.seq,
        "created_at": row.created_at,
        "updated_at": row.updated_at,
    })
}

/// `POST /work/entries` — file one entry. 201 with the row. The gate runs
/// BEFORE the body parses (the authz matrix's law: a cross-tenant probe
/// gets its 403 whatever the body says; a malformed body after the gate is
/// a 400, never a 422 the extractor would answer before the gate).
pub async fn create_entry(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    req: Result<Json<serde_json::Value>, axum::extract::rejection::JsonRejection>,
) -> Result<(StatusCode, Json<serde_json::Value>), HandlerError> {
    super::authorize(&principal.0, crate::auth::Action::Write, "", "global")?;
    let Ok(Json(value)) = req else {
        return Err(HandlerError::bad_request(
            "work_entry_invalid",
            "the body must be a JSON object naming day, kind and text",
        ));
    };
    let req: CreateEntryRequest = serde_json::from_value(value).map_err(|e| {
        HandlerError::bad_request("work_entry_invalid", format!("the body is not an entry: {e}"))
    })?;
    if !valid_kind(&req.kind) {
        return Err(HandlerError::bad_request(
            "work_entry_kind_invalid",
            format!(
                "the kind is {:?}; the closed list is {:?}",
                req.kind,
                work_entries::ENTRY_KINDS
            ),
        ));
    }
    let scope = owner_scope(&principal, &state.pool)?;
    let actor = owner_stamp(&principal);
    let now = jiff::Timestamp::now().as_second();
    let pool = state.pool.clone();
    // The service takes &str fields, so the request moves into the blocking
    // task and the draft borrows inside it.
    let row = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let mut conn = pool.get().map_err(HandlerError::db_down)?;
        let draft = EntryDraft {
            day: &req.day,
            kind: &req.kind,
            text: &req.text,
            client: &req.client,
            ref_: &req.r#ref,
            minutes: req.minutes,
            // The link rides commit 3 (the wire's parse + acceptance); the
            // service core's fence and storage land first.
            link: None,
        };
        work_entries::insert_entry(&mut conn, &scope, &actor, &draft, now)
            .map_err(map_entry_err)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;
    Ok((StatusCode::CREATED, Json(entry_json(&row, &principal))))
}

/// `GET /work/entries?day=YYYY-MM-DD&limit&offset` — the caller's own page.
pub async fn list_entries(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Query(q): Query<ListQuery>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    super::authorize(&principal.0, crate::auth::Action::Read, "", "global")?;
    let scope = owner_scope(&principal, &state.pool)?;
    let pool = state.pool.clone();
    let (rows, total) = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let conn = pool.get().map_err(HandlerError::db_down)?;
        work_entries::list_entries(
            &conn,
            &scope,
            q.day.as_deref(),
            q.limit.unwrap_or(0),
            q.offset.unwrap_or(0),
        )
        .map_err(map_entry_err)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;
    let shaped: Vec<serde_json::Value> = rows
        .iter()
        .map(|row| entry_json(row, &principal))
        .collect();
    Ok(Json(json!({ "entries": shaped, "total": total })))
}

/// `PATCH /work/entries/{id}` — correct text, client, ref, minutes, kind.
/// The gate runs BEFORE the body parses (the create route's law). The
/// foreign id and the unknown id are the same 404.
pub async fn update_entry(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(id): Path<i64>,
    req: Result<Json<serde_json::Value>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    super::authorize(&principal.0, crate::auth::Action::Write, "", "global")?;
    let Ok(Json(value)) = req else {
        return Err(HandlerError::bad_request(
            "work_entry_invalid",
            "the body must be a JSON object of the fields to correct",
        ));
    };
    let req: PatchEntryRequest = serde_json::from_value(value).map_err(|e| {
        HandlerError::bad_request("work_entry_invalid", format!("the body is not a patch: {e}"))
    })?;
    if let Some(kind) = &req.kind
        && !valid_kind(kind)
    {
        return Err(HandlerError::bad_request(
            "work_entry_kind_invalid",
            format!("the kind is {kind:?}; the closed list is {:?}", work_entries::ENTRY_KINDS),
        ));
    }
    let scope = owner_scope(&principal, &state.pool)?;
    let actor = owner_stamp(&principal);
    let now = jiff::Timestamp::now().as_second();
    let pool = state.pool.clone();
    let row = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let mut conn = pool.get().map_err(HandlerError::db_down)?;
        let patch = EntryPatch {
            text: req.text.as_deref(),
            client: req.client.as_deref(),
            ref_: req.r#ref.as_deref(),
            minutes: req.minutes,
            kind: req.kind.as_deref(),
            // The link rides commit 3 (the wire's parse + acceptance).
            link: None,
        };
        work_entries::update_entry(&mut conn, &scope, id, &patch, &actor, now)
            .map_err(map_entry_err)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;
    Ok(Json(entry_json(&row, &principal)))
}

/// `DELETE /work/entries/{id}` — remove one. Hard delete, one `Work` audit
/// row in the same tx (the core's law). The foreign id and the unknown id
/// are the same 404.
pub async fn delete_entry(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    super::authorize(&principal.0, crate::auth::Action::Write, "", "global")?;
    let scope = owner_scope(&principal, &state.pool)?;
    let actor = owner_stamp(&principal);
    let pool = state.pool.clone();
    tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let mut conn = pool.get().map_err(HandlerError::db_down)?;
        work_entries::delete_entry(&mut conn, &scope, id, &actor).map_err(map_entry_err)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;
    Ok(Json(json!({ "deleted": true, "id": id })))
}
