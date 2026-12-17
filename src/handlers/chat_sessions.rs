//! `GET /chat/sessions`, `GET /chat/sessions/{session}/turns`,
//! `POST /chat/sessions/{session}/branch`, `PATCH /chat/sessions/{session}`,
//! `DELETE /chat/sessions/{session}` — the chat session store's five wire
//! surfaces.
//!
//! PROTOCOL ADAPTERS ONLY (the convergence law): parse → OptPrincipal →
//! authorize → owner-fence resolution → one `spawn_blocking` → the service
//! core → read-seam shaping → response. All SQL, bounds and invariants live
//! in `service::chat_sessions`; this file holds no statement.
//!
//! The owner fence is the review-queue's shape, reached through the SAME
//! resolver rather than a second opinion about ownership: `authorize(Read)`
//! first (the gate table's row), then `record_read_gate().owner_in` decides
//! whose rows the SQL admits — `None` (loopback/opaque/Admin) is
//! unrestricted, a narrowed principal sees and moves only its own rows. A
//! foreign key answers the SAME `chat_session_not_found` as an unknown one
//! (no existence oracle).
//!
//! Read seam: every emitted text field (labels, turn content) passes
//! `sanitize_read` here — the service returns stored forms.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::Deserialize;
use serde_json::json;

use crate::AppState;
use crate::handlers::HandlerError;
use crate::handlers::auth::OptPrincipal;
use crate::service::chat_sessions::{self, ChatSessionError, SessionRow, TurnRow};

/// The wire's bounded query (the bounds law: every input bounded, the
/// Rust-side arbiter decides — never SQL).
#[derive(Debug, Deserialize)]
pub struct PageQuery {
    limit: Option<i64>,
    offset: Option<i64>,
}

/// The page the caller asked for; an absent limit is the route's documented
/// default (`DEFAULT_LIST_LIMIT` / `DEFAULT_TURNS_LIMIT`), not the floor of 1.
fn page_params(q: &PageQuery, default_limit: i64) -> (i64, i64) {
    (q.limit.unwrap_or(default_limit), q.offset.unwrap_or(0))
}

/// The owner stamp every chat write carries — `super::owner_stamp`, the
/// handlers-root ONE definition (the work-entry store stamps the same way).
use super::owner_stamp;

/// The fence the READS move through — `super::owner_scope`, the handlers-
/// root ONE definition (the record gate's resolved owner set, re-resolved
/// per request — the queue's own posture).
use super::owner_scope;

fn map_session_err(e: ChatSessionError) -> HandlerError {
    match e {
        ChatSessionError::SessionNotFound => HandlerError::not_found("chat_session_not_found"),
        ChatSessionError::InvalidKey => {
            HandlerError::bad_request("chat_session_invalid", e.to_string())
        }
        ChatSessionError::InvalidLabel(_) => {
            HandlerError::bad_request("chat_label_invalid", e.to_string())
        }
        ChatSessionError::InvalidBranchPoint => {
            HandlerError::bad_request("chat_branch_invalid", e.to_string())
        }
        ChatSessionError::SessionExists => HandlerError::conflict("chat_session_exists"),
        ChatSessionError::Storage(msg) => HandlerError::internal(msg),
    }
}

fn session_json(row: &SessionRow) -> serde_json::Value {
    json!({
        "session_key": row.session_key,
        "label": row.label,
        "turn_count": row.turn_count,
        "created_at": row.created_at,
        "last_turn_at": row.last_turn_at,
    })
}

/// `GET /chat/sessions?limit&offset` — the sidebar's list. Read-gated, then
/// owner-scoped in SQL.
pub async fn list_sessions(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Query(q): Query<PageQuery>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    super::authorize(&principal.0, crate::auth::Action::Read, "", "global")?;
    let (limit, offset) = page_params(&q, chat_sessions::DEFAULT_LIST_LIMIT);
    let scope = owner_scope(&principal, &state.pool)?;
    let rows = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let conn = state.pool.get().map_err(HandlerError::db_down)?;
        chat_sessions::list_sessions(&conn, &scope, limit, offset).map_err(map_session_err)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;
    let (sessions, total) = rows;
    let shaped: Vec<serde_json::Value> = sessions
        .iter()
        .map(|row| {
            let mut v = session_json(row);
            // Read seam: the label is stored text the caller typed.
            v["label"] = json!(crate::gate::sanitize_read(&row.label, false, &principal.0));
            v
        })
        .collect();
    Ok(Json(json!({ "sessions": shaped, "total": total })))
}

/// `GET /chat/sessions/{session}/turns?limit&offset` — one session's replay
/// page, oldest first. The same refusal for an unknown key and a foreign key.
pub async fn list_turns(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(session): Path<String>,
    Query(q): Query<PageQuery>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    super::authorize(&principal.0, crate::auth::Action::Read, "", "global")?;
    let (limit, offset) = page_params(&q, chat_sessions::DEFAULT_TURNS_LIMIT);
    let scope = owner_scope(&principal, &state.pool)?;
    let rows = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let conn = state.pool.get().map_err(HandlerError::db_down)?;
        chat_sessions::list_turns(&conn, &scope, &session, limit, offset).map_err(map_session_err)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;
    let (turns, total) = rows;
    let shaped: Vec<serde_json::Value> = turns
        .iter()
        .map(|turn: &TurnRow| {
            let content = crate::gate::sanitize_read(&turn.content, false, &principal.0);
            // The grounding event is the kernel's OWN json — re-parsed, never
            // re-shaped, so replay shows exactly what the turn was grounded on.
            let grounding = turn
                .grounding_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok());
            json!({
                "seq": turn.seq,
                "role": turn.role,
                "content": content,
                "grounding": grounding,
                "tier": turn.tier,
                // The cite-or-abstain verdict (LL-04, additive): the kernel's
                // label rides the row — an Unsupported turn is visible on
                // replay, never silently an answer.
                "support": turn.support_decision,
                "created_at": turn.created_at,
            })
        })
        .collect();
    Ok(Json(json!({ "turns": shaped, "total": total })))
}

#[derive(Debug, Deserialize)]
pub struct RenameRequest {
    label: String,
}

/// `PATCH /chat/sessions/{session}` — rename. Write-gated (the authz table's
/// Write row); the owner fence still decides whose rows the rename reaches.
pub async fn rename_session(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(session): Path<String>,
    Json(req): Json<RenameRequest>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    super::authorize(&principal.0, crate::auth::Action::Write, "", "global")?;
    let scope = owner_scope(&principal, &state.pool)?;
    let actor = owner_stamp(&principal);
    let pool = state.pool.clone();
    let row = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let mut conn = pool.get().map_err(HandlerError::db_down)?;
        chat_sessions::rename_session(&mut conn, &scope, &session, &req.label, &actor)
            .map_err(map_session_err)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;
    let mut v = session_json(&row);
    v["label"] = json!(crate::gate::sanitize_read(&row.label, false, &principal.0));
    Ok(Json(v))
}

#[derive(Debug, Deserialize)]
pub struct BranchRequest {
    session_key: String,
    through_seq: i64,
}

/// `POST /chat/sessions/{session}/branch` — copy the conversation up to one
/// answer into a new session. Write-gated; the owner fence decides whose
/// session can be branched.
pub async fn branch_session(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(session): Path<String>,
    Json(req): Json<BranchRequest>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    super::authorize(&principal.0, crate::auth::Action::Write, "", "global")?;
    let scope = owner_scope(&principal, &state.pool)?;
    let actor = owner_stamp(&principal);
    let pool = state.pool.clone();
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let row = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let mut conn = pool.get().map_err(HandlerError::db_down)?;
        chat_sessions::branch_session(
            &mut conn,
            &scope,
            &session,
            &req.session_key,
            req.through_seq,
            &actor,
            now_unix,
        )
        .map_err(map_session_err)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;
    let mut v = session_json(&row);
    v["label"] = json!(crate::gate::sanitize_read(&row.label, false, &principal.0));
    Ok(Json(v))
}

/// `DELETE /chat/sessions/{session}` — the erasure. Read-gated by design (a
/// user may erase its own transcript without holding Write); Admin/loopback
/// reach any row, a narrowed principal only its own — the owner fence, never
/// a second gate table.
pub async fn delete_session(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(session): Path<String>,
) -> Result<Json<serde_json::Value>, HandlerError> {
    super::authorize(&principal.0, crate::auth::Action::Read, "", "global")?;
    let scope = owner_scope(&principal, &state.pool)?;
    let actor = owner_stamp(&principal);
    let pool = state.pool.clone();
    let erased = tokio::task::spawn_blocking(move || -> Result<_, HandlerError> {
        let mut conn = pool.get().map_err(HandlerError::db_down)?;
        chat_sessions::delete_session(&mut conn, &scope, &session, &actor).map_err(map_session_err)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;
    Ok(Json(json!({ "ok": true, "turns_deleted": erased })))
}

#[cfg(test)]
mod tests {
    use super::{PageQuery, page_params};
    use crate::service::chat_sessions::{DEFAULT_LIST_LIMIT, DEFAULT_TURNS_LIMIT};

    /// A read without `?limit` got one row (the clamp's floor) while the
    /// contract promises 20 chats and 50 turns. The absent limit is the
    /// route's default; a named one passes through to the service's clamp.
    #[test]
    fn an_absent_limit_is_the_documented_default() {
        let bare = PageQuery {
            limit: None,
            offset: None,
        };
        assert_eq!(page_params(&bare, DEFAULT_LIST_LIMIT), (20, 0));
        assert_eq!(page_params(&bare, DEFAULT_TURNS_LIMIT), (50, 0));
        let named = PageQuery {
            limit: Some(7),
            offset: Some(3),
        };
        assert_eq!(page_params(&named, DEFAULT_TURNS_LIMIT), (7, 3));
    }

    /// The contract states the same numbers the code uses.
    #[test]
    fn the_contract_names_the_same_defaults() {
        let spec = include_str!("../../openapi.yaml");
        let block = |path: &str| {
            let from = spec.find(&format!("  {path}:\n")).expect(path);
            let rest = &spec[from + path.len() + 4..];
            let to = rest.find("\n  /").unwrap_or(rest.len());
            &spec[from..from + path.len() + 4 + to]
        };
        assert!(
            block("/chat/sessions").contains(&format!("default {DEFAULT_LIST_LIMIT}.")),
            "the sessions list documents its default"
        );
        assert!(
            block("/chat/sessions/{session}/turns")
                .contains(&format!("default {DEFAULT_TURNS_LIMIT}.")),
            "the turns page documents its default"
        );
    }
}
