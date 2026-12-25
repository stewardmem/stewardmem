use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::jobs::{blocking, now};
use super::{HandlerError, authorize, owner_scope, owner_stamp, typed_body};
use crate::AppState;
use crate::auth::{Action, Principal};
use crate::handlers::auth::OptPrincipal;
use crate::service::grants::{
    self, CodingRoot, Grant, GrantError, GrantKind, GrantVia, Light, RefusedPath, Sighting,
};
use crate::service::jobs::Caller;

#[derive(Debug, Deserialize)]
pub struct GrantQuery {
    kind: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantRequest {
    root: String,
    kind: String,
    via: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefusedFile {
    path: String,
    errno: i64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LightReport {
    light: String,
    #[serde(default)]
    errno: Option<i64>,
    #[serde(default)]
    refused: Vec<RefusedFile>,
}

impl From<GrantError> for HandlerError {
    fn from(e: GrantError) -> Self {
        let message = e.to_string();
        match e {
            GrantError::Unknown => HandlerError::not_found("grant_unknown"),
            GrantError::AlreadyHeld | GrantError::TooMany => {
                HandlerError::conflict_with(e.code(), message, json!({}))
            }
            GrantError::Storage(_) | GrantError::Audit(_) => HandlerError::internal(message),
            _ => HandlerError::bad_request(e.code(), message),
        }
    }
}

fn grant_json(grant: &Grant, principal: &Option<Principal>) -> Value {
    json!({
        "id": grant.id,
        "root": crate::gate::sanitize_read(&grant.root, false, principal),
        "kind": grant.kind.as_str(),
        "via": grant.via.as_str(),
        "light": Some(grant.light.as_str()).filter(|light| !light.is_empty()),
        "light_errno": grant.light_errno,
        "light_at": grant.light_at,
        "created_at": grant.created_at,
        "last_used_at": grant.last_used_at,
        "revoked_at": grant.revoked_at,
    })
}

fn project_json(held: &CodingRoot, shown: bool, principal: &Option<Principal>) -> Value {
    let clean = |text: &str| crate::gate::sanitize_read(text, false, principal);
    json!({
        "name": clean(&held.project.name),
        "root": shown.then(|| clean(&held.project.root)),
        "grant": held.grant.as_ref().filter(|_| shown).map(|grant| &grant.id),
    })
}

fn kind_named(raw: &str) -> Result<GrantKind, HandlerError> {
    GrantKind::parse(raw).ok_or_else(|| {
        HandlerError::bad_request(
            "grant_kind_invalid",
            "the kind is one of workspace, export, coding",
        )
    })
}

fn may_change(principal: &Option<Principal>, kind: GrantKind) -> Result<(), HandlerError> {
    let action = match kind {
        GrantKind::Coding => Action::Admin,
        GrantKind::Workspace | GrantKind::Export => Action::Write,
    };
    authorize(principal, action, "", "global")
}

async fn on_held(
    state: Arc<AppState>,
    principal: OptPrincipal,
    id: String,
    act: impl FnOnce(&rusqlite::Connection, &Caller<'_>, &str) -> Result<Grant, GrantError>
    + Send
    + 'static,
) -> Result<Json<Value>, HandlerError> {
    let scope = owner_scope(&principal, &state.pool)?;
    let actor = owner_stamp(&principal);
    blocking(move || {
        let conn = state.pool.get().map_err(HandlerError::db_down)?;
        let held = grants::find_grant(&conn, &scope, &id)?;
        may_change(&principal.0, held.kind)?;
        let by = Caller {
            scope: &scope,
            actor: &actor,
        };
        Ok(Json(grant_json(&act(&conn, &by, &id)?, &principal.0)))
    })
    .await
}

pub async fn create_grant(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    req: Result<Json<GrantRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), HandlerError> {
    authorize(&principal.0, Action::Write, "", "global")?;
    let req = typed_body(
        req,
        "grant_invalid",
        "the body must be a JSON object naming a root, a kind and a via",
        "a folder grant",
    )?;
    let kind = kind_named(&req.kind)?;
    let via = GrantVia::parse(&req.via)
        .filter(|via| *via != GrantVia::Env)
        .ok_or_else(|| {
            HandlerError::bad_request(
                "grant_via_invalid",
                "the via is one of panel, legacy_workspace",
            )
        })?;
    may_change(&principal.0, kind)?;
    let owner = owner_stamp(&principal);
    blocking(move || {
        let conn = state.pool.get().map_err(HandlerError::db_down)?;
        let grant = grants::grant_root(&conn, &req.root, kind, via, &owner, now().as_second())?;
        Ok((StatusCode::CREATED, Json(grant_json(&grant, &principal.0))))
    })
    .await
}

pub async fn list_grants(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Query(q): Query<GrantQuery>,
) -> Result<Json<Value>, HandlerError> {
    authorize(&principal.0, Action::Read, "", "global")?;
    let kind = q.kind.as_deref().map(kind_named).transpose()?;
    let scope = owner_scope(&principal, &state.pool)?;
    blocking(move || {
        let conn = state.pool.get().map_err(HandlerError::db_down)?;
        let rows: Vec<Value> = grants::live_grants(&conn, &scope, kind)
            .map_err(GrantError::from)?
            .iter()
            .map(|grant| grant_json(grant, &principal.0))
            .collect();
        Ok(Json(json!({ "grants": rows })))
    })
    .await
}

pub async fn revoke_grant(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(id): Path<String>,
) -> Result<Json<Value>, HandlerError> {
    authorize(&principal.0, Action::Write, "", "global")?;
    on_held(state, principal, id, |conn, by, id| {
        grants::revoke_root(conn, by, id, now().as_second())
    })
    .await
}

pub async fn report_grant(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(id): Path<String>,
    req: Result<Json<LightReport>, JsonRejection>,
) -> Result<Json<Value>, HandlerError> {
    authorize(&principal.0, Action::Write, "", "global")?;
    let req = typed_body(
        req,
        "grant_report_invalid",
        "the body must be a JSON object naming a light",
        "a folder report",
    )?;
    on_held(state, principal, id, move |conn, by, id| {
        let refused: Vec<RefusedPath<'_>> = req
            .refused
            .iter()
            .map(|file| RefusedPath {
                path: &file.path,
                errno: file.errno,
            })
            .collect();
        let seen = Sighting {
            light: Light::parse(&req.light).ok_or(GrantError::LightInvalid)?,
            errno: req.errno,
            refused: &refused,
        };
        grants::report_light(conn, by, id, &seen, now().as_second())
    })
    .await
}

pub async fn list_coding_projects(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
) -> Result<Json<Value>, HandlerError> {
    authorize(&principal.0, Action::Read, "", "global")?;
    let scope = owner_scope(&principal, &state.pool)?;
    blocking(move || {
        let conn = state.pool.get().map_err(HandlerError::db_down)?;
        let rows: Vec<Value> = grants::coding_roots(&conn)
            .map_err(GrantError::from)?
            .iter()
            .map(|held| {
                let shown = held
                    .grant
                    .as_ref()
                    .map_or(scope.reads_everyone(), |grant| scope.admits(&grant.owner));
                project_json(held, shown, &principal.0)
            })
            .collect();
        Ok(Json(json!({ "projects": rows })))
    })
    .await
}
