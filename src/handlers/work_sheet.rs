//! The day sheet's two adapters (plan 03): `GET /work/day-sheet?day=` (the
//! read) and `POST /work/day-sheet/share` (the explicit act). Parse →
//! OptPrincipal → authorize → one `spawn_blocking` → the stores' reads +
//! the sheet composition → the seam → response. The share audits in its
//! own tx through the CHECKED form — one `Work` row naming the day,
//! `work_sheet_share`, and the chain hashes target and detail, so the
//! sheet text never rides the chain.

use axum::extract::{Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

use crate::handlers::auth::OptPrincipal;
use crate::handlers::HandlerError;
use crate::service::chat_sessions::OwnerScope;
use crate::service::{work_entries, work_sheet};
use crate::AppState;

#[derive(Debug, Deserialize)]
pub struct SheetQuery {
    day: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ShareRequest {
    day: String,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    include_refs: bool,
}

/// The read's day fence: the sheet answers `work_day_invalid` for an absent
/// or malformed day (the plan's own code — distinct from the entry store's
/// `work_entry_day_invalid` because this gate guards a read, not a write).
fn valid_sheet_day(day: &str) -> bool {
    work_entries::valid_day(day)
}

/// `GET /work/day-sheet?day=YYYY-MM-DD` — the folded read.
pub async fn get_day_sheet(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Query(q): Query<SheetQuery>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    super::authorize(&principal.0, crate::auth::Action::Read, "", "global")?;
    let Some(day) = q.day.clone() else {
        return Err(HandlerError::bad_request(
            "work_day_invalid",
            "the day query parameter is required (YYYY-MM-DD)",
        ));
    };
    if !valid_sheet_day(&day) {
        return Err(HandlerError::bad_request(
            "work_day_invalid",
            format!("the day is {day:?}; the shape is YYYY-MM-DD, a real calendar day"),
        ));
    }
    let scope: OwnerScope = owner_scope(&principal, &state.pool)?;
    let pool = state.pool.clone();
    let sheet = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let conn = pool.get().map_err(HandlerError::db_down)?;
        // The two existing reads, composed: the day's entries (oldest seq
        // first — a sheet reads top to bottom, not newest first) and the
        // open targets due on or after the day.
        let (mut entries, _total) =
            work_entries::list_entries(&conn, &scope, Some(&day), 50, 0)
                .map_err(crate::handlers::work_entries::map_entry_err)?;
        entries.reverse();
        let targets = crate::service::work_targets::list_targets(&conn, &scope, Some(&day), Some("open"))
            .map_err(crate::handlers::work_targets::map_target_err)?;
        Ok(work_sheet::day_sheet(entries, targets, &day))
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;
    Ok(Json(sheet.to_json(&principal.0)))
}

/// `POST /work/day-sheet/share` — the explicit act. 200 with the redacted
/// copy; one audited write that writes nothing else.
pub async fn share_day_sheet(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    req: Result<Json<serde_json::Value>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    super::authorize(&principal.0, crate::auth::Action::Write, "", "global")?;
    let Ok(Json(value)) = req else {
        return Err(HandlerError::bad_request(
            "work_share_invalid",
            "the body must be a JSON object naming day (and optionally format)",
        ));
    };
    let req: ShareRequest = serde_json::from_value(value).map_err(|e| {
        HandlerError::bad_request("work_share_invalid", format!("the body is not a share: {e}"))
    })?;
    if !valid_sheet_day(&req.day) {
        return Err(HandlerError::bad_request(
            "work_day_invalid",
            format!("the day is {:?}; the shape is YYYY-MM-DD, a real calendar day", req.day),
        ));
    }
    let format = req.format.as_deref().unwrap_or("markdown");
    if format != "markdown" && format != "json" {
        return Err(HandlerError::bad_request(
            "work_share_invalid",
            format!("the format is {format:?}; the closed list is [markdown, json]"),
        ));
    }
    let scope = owner_scope(&principal, &state.pool)?;
    let actor = owner_stamp(&principal);
    let pool = state.pool.clone();
    let day = req.day.clone();
    let day_for_closure = day.clone();
    let include_refs = req.include_refs;
    let fmt = format.to_owned();
    let out = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let day = day_for_closure;
        let mut conn = pool.get().map_err(HandlerError::db_down)?;
        // The compose + the audit are ONE tx (BEGIN IMMEDIATE — the
        // single-writer law the write-discipline pin enforces; the entries
        // store's shape verbatim): a share whose audit row fails never
        // returns a copy, and the sheet text never rides the chain — the
        // chain hashes target and detail.
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| HandlerError::internal(format!("transaction failed: {e}")))?;
        let (mut entries, _total) =
            work_entries::list_entries(&tx, &scope, Some(&day), 50, 0)
                .map_err(crate::handlers::work_entries::map_entry_err)?;
        entries.reverse();
        let targets =
            crate::service::work_targets::list_targets(&tx, &scope, Some(&day), Some("open"))
                .map_err(crate::handlers::work_targets::map_target_err)?;
        let sheet = work_sheet::day_sheet(entries, targets, &day);
        let text = match fmt.as_str() {
            "json" => {
                let mut v = sheet.to_json(&principal.0);
                // The json share is the read model AFTER the same
                // redaction: every text leaf re-passes the unconditional
                // pass (the markdown renderer's law, applied to the tree).
                crate::handlers::sanitize_value_strings(&mut v);
                serde_json::to_string(&v)
                    .map_err(|e| HandlerError::internal(format!("share render failed: {e}")))?
            }
            _ => work_sheet::render_markdown(&sheet, include_refs),
        };
        crate::audit::record_tenant_checked(
            &tx,
            crate::audit::AuditKind::Work,
            &actor,
            &format!("work_sheet:{day}"),
            crate::audit::AuditStatus::Ok,
            "work_sheet_share",
            crate::audit::DEFAULT_TENANT,
        )
        .map_err(|e| {
            HandlerError::internal(format!(
                "the share's audit row failed; no copy was produced: {e}"
            ))
        })?;
        tx.commit()
            .map_err(|e| HandlerError::internal(format!("commit failed: {e}")))?;
        Ok(text)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;
    Ok(Json(json!({
        "day": day,
        "format": format,
        "text": out,
    })))
}

use super::{owner_scope, owner_stamp};
