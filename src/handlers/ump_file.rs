use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::gate::{RecordReadGate, principal_to_owner, record_read_gate, should_redact};
use super::jobs::{blocking, now};
use super::ump::{UmpMeta, emit_record, mask_personal_data};
use super::ump_ops::sanitize_ump_row_for_read;
use super::{
    HandlerError, authorize, authorize_tool, bounded_limit, can_read_domain, cap_gate,
    resolve_domain_pool,
};
use crate::auth::{Action, Principal};
use crate::handlers::auth::{OptCapability, OptPrincipal};
use crate::service::lifecycle::fetch::load_flagged_row;
use crate::service::ump_file::{self, CurrentRecord};
use crate::{AppState, Pool};

const DEFAULT_PAGE: usize = 500;
const MAX_PAGE: usize = 1_000;

#[derive(Debug, Deserialize)]
pub struct ManifestQuery {
    #[serde(default)]
    cursor: i64,
    limit: Option<usize>,
    #[serde(default)]
    expiry: bool,
}

struct Reader {
    principal: Option<Principal>,
    owner: Option<String>,
    gate: RecordReadGate,
    pool: Pool,
}

impl Reader {
    fn new(state: &AppState, principal: Option<Principal>) -> Result<Self, HandlerError> {
        Ok(Reader {
            owner: principal_to_owner(&principal),
            gate: record_read_gate(&principal, &state.pool),
            pool: resolve_domain_pool(&state.registry, Some("global"))?,
            principal,
        })
    }

    fn may_hold(&self, record: &CurrentRecord) -> bool {
        record.exportable
            && !should_redact(record.owner.as_deref(), self.owner.as_deref())
            && can_read_domain(&self.principal, &record.domain)
            && self.gate.admits(&record.owner, &record.access_scope)
    }
}

pub async fn list_manifest(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    cap: OptCapability,
    Query(query): Query<ManifestQuery>,
) -> Result<Json<Value>, HandlerError> {
    authorize(&principal.0, Action::Read, "", "global")?;
    cap_gate(&cap.0, "export")?;
    let reader = Reader::new(&state, principal.0)?;
    let limit = bounded_limit(
        query.limit,
        DEFAULT_PAGE,
        MAX_PAGE,
        "manifest_limit_invalid",
    )?;
    let manifest = blocking(move || {
        let conn = reader.pool.get().map_err(HandlerError::db_down)?;
        let page = ump_file::current_records(&conn, query.cursor, limit, now().as_second())
            .map_err(|e| HandlerError::internal(e.to_string()))?;
        let next_cursor = page
            .last()
            .filter(|_| page.len() == limit)
            .map(|last| last.id);
        let held = || page.iter().filter(|record| reader.may_hold(record));
        let ids: Vec<Value> = held()
            .map(|record| json!({ "id": record.id, "updated": record.stamp }))
            .collect();
        let mut manifest = json!({
            "withheld": page.len() - ids.len(),
            "ids": ids,
            "next_cursor": next_cursor,
        });
        if query.expiry {
            manifest["next_expiry"] = json!(held().filter_map(|record| record.expires_at).min());
        }
        Ok(manifest)
    })
    .await?;
    Ok(Json(manifest))
}

pub async fn read_file(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    cap: OptCapability,
    Path(id): Path<i64>,
) -> Result<Json<Value>, HandlerError> {
    authorize(&principal.0, Action::Read, "", "global")?;
    cap_gate(&cap.0, "export")?;
    let reader = Reader::new(&state, principal.0)?;
    authorize_tool(&reader.principal, &state.pool, "ump.get")?;
    let file = blocking(move || {
        let conn = reader.pool.get().map_err(HandlerError::db_down)?;
        let failed = |e: rusqlite::Error| HandlerError::internal(e.to_string());
        let unknown = || HandlerError::not_found("record_not_found");
        let held = ump_file::current_record(&conn, id, now().as_second()).map_err(failed)?;
        if !reader.may_hold(&held.ok_or_else(unknown)?) {
            return Err(HandlerError::internal_with(
                "record_withheld",
                "this record is held back from you",
                StatusCode::FORBIDDEN,
            ));
        }
        let row = load_flagged_row(&conn, id).map_err(failed)?;
        file_json(row.ok_or_else(unknown)?, id, &reader.principal)
    })
    .await?;
    Ok(Json(file))
}

fn file_json(
    (row, pii): (Value, bool),
    id: i64,
    reader: &Option<Principal>,
) -> Result<Value, HandlerError> {
    let none = json!([]);
    let mut record = emit_record(
        &sanitize_ump_row_for_read(row),
        "global",
        &none,
        &none,
        &UmpMeta::default(),
        false,
        &[],
        None,
    );
    if pii {
        record = mask_personal_data(record, reader, None);
    }
    Ok(json!({
        "id": id,
        "name": ump_file::file_name(&record, id),
        "content": ump_file::file_body(&record).map_err(HandlerError::internal)?,
    }))
}
