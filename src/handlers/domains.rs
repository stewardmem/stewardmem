//! the isolation-domain administration surface (HTTP).
//!
//! The storage story lives in [`crate::service::domains_admin`] (create/
//! delete/vacuum/export census + erasure + the relabel transaction). This
//! file is the protocol adapter — parse → gate → `spawn_blocking` → core
//! call → typed-error mapping → response — plus the two pieces that are NOT
//! storage and therefore stay: the FILESYSTEM orchestration (the multi-db
//! census's per-file open loop, the import's temp-write/link) and
//! the registry/pool-authority calls (`register`, `pool_for`), which never
//! cross the service boundary. Every mutation is Admin-gated + hash-chained
//! into the audit.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::AppState;
use crate::handlers::HandlerError;
use crate::handlers::auth::OptPrincipal;

#[derive(Debug, Serialize)]
pub struct DomainInfo {
    pub name: String,
    pub entries: i64,
    pub entities: i64,
    pub relations: i64,
    pub multi_db: bool,
}

/// The budget the domain erasure must fit inside to be allowed to BEGIN.
///
/// The erasure is the most expensive write in this handler family — it sweeps
/// every subject table for the domain under one `BEGIN IMMEDIATE` — so it is
/// the route the abandoned-write window bites hardest on: a request that times
/// out mid-sweep has already deleted rows inside an open transaction that then
/// commits. The budget is deliberately a FLOOR the reserve must clear, not a
/// prediction of the domain's size: a large domain simply refuses near the
/// deadline rather than starting work that cannot finish.
const DELETE_DOMAIN_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Debug, Serialize)]
pub struct DomainsResponse {
    pub domains: Vec<DomainInfo>,
}

#[derive(Debug, Deserialize)]
pub struct CreateDomainRequest {
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct MoveDomainsRequest {
    pub ids: Vec<i64>,
    pub to: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct MoveDomainsQuery {
    #[serde(default)]
    pub confirm: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct MoveDomainsResponse {
    pub to: String,
    pub moved: usize,
    pub from_domains: Vec<String>,
    pub recomputed: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct RecomputeResponse {
    pub recomputed: Vec<(String, usize)>,
}

/// The handler-boundary map for the domain-admin core: storage failures
/// render the internal-error body with the verbatim pre-move message
/// (statement-specific prefixes included); the hold preflight renders the
/// exact shared `409 legal_hold_active` envelope every erasure route emits;
/// the relabel variants render the pre-move 400 vocabulary byte for byte.
impl From<crate::service::domains_admin::DomainAdminError> for HandlerError {
    fn from(e: crate::service::domains_admin::DomainAdminError) -> Self {
        use crate::service::domains_admin::DomainAdminError as E;
        match e {
            E::Database(m) => HandlerError::internal(m),
            E::LegalHold(held) => HandlerError::conflict_with(
                "legal_hold_active",
                "one or more ids are under legal hold",
                serde_json::json!({ "held": held }),
            ),
            E::MissingIds { missing, total } => HandlerError::bad_request(
                "id_not_found",
                format!("{missing}/{total} ids do not exist"),
            ),
            E::ConfirmRequired => HandlerError::bad_request_with(
                "confirm_required",
                "moving rows out of 'global' requires ?confirm=global",
                serde_json::json!({ "domain": "global" }),
            ),
        }
    }
}

/// `GET /domains` — list domains with per-domain counts.
///
/// In shim mode (single-DB) this groups by the `domain` column.
/// In multi-db mode each file is its own domain.
pub async fn domains(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
) -> Result<Json<DomainsResponse>, HandlerError> {
    // AuthZ read gate. `None` (no JWT) = superuser.
    super::authorize(&principal.0, crate::auth::Action::Read, "", "global")?;
    // The domain census is the operator console's SHAPE, not corpus content: it
    // names every domain the deployment carries, including the ones this
    // principal may not read. The `console` capability is the console's own —
    // granted to the shipped presets whose `panels_default` includes a
    // console-data panel, refused for the rest (the machine principal among
    // them). The opaque operator (`None`) is the superuser path.
    super::authorize_role(&principal.0, &state.pool, "console")?;
    let multi_db = state.registry.is_multi_db();
    let pool = state.pool.clone();

    let info = tokio::task::spawn_blocking(move || -> Result<Vec<DomainInfo>, HandlerError> {
        // In shim mode the registry's `known_domains()` enumerates files, which
        // is meaningless (the global brain.db's filename leaks in as a fake
        // "domain"). The truth in shim mode is the DISTINCT set of values in
        // the `domain` column on `knowledge` (the core's census). In multi-db
        // mode each per-domain file is a real domain; we use the file list.
        let mut out = Vec::new();
        if !multi_db {
            let conn = pool.get().map_err(HandlerError::db_down)?;
            out = crate::service::domains_admin::shim_domain_rows(&conn)?
                .into_iter()
                .map(|r| DomainInfo {
                    name: r.name,
                    entries: r.entries,
                    entities: r.entities,
                    relations: r.relations,
                    multi_db: r.multi_db,
                })
                .collect();
        } else {
            // Multi-db: open a connection to each per-domain file.
            // ponytail: opens N connections sequentially; upgrade to parallel if > 100 domains.
            let names = state.registry.known_domains();
            let layout =
                crate::storage_layout::StorageLayout::new(state.registry.dir().to_path_buf());
            for name in &names {
                let Ok(path) = layout.domain_db(name) else {
                    continue;
                };
                let Some((entries, entities, relations)) =
                    crate::service::domains_admin::file_domain_counts_at(&path)
                else {
                    continue;
                };
                out.push(DomainInfo {
                    name: name.clone(),
                    entries,
                    entities,
                    relations,
                    multi_db: true,
                });
            }
        }
        Ok(out)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;

    Ok(Json(DomainsResponse { domains: info }))
}

/// `POST /domains` — create or warm a domain.
///
/// Idempotent: if the domain already exists, returns `200`; if new, the
/// per-domain pool is opened (creates DB file + runs migration) and returns `201`.
pub async fn create_domain(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Json(req): Json<CreateDomainRequest>,
) -> Result<impl IntoResponse, HandlerError> {
    use super::normalize_domain;
    let name = normalize_domain(&req.name)?;
    // write gate (creating a domain is a write). `None` (no JWT) = superuser.
    super::authorize(&principal.0, crate::auth::Action::Write, "", &name)?;

    // registration is the ONE creation path —
    // this is the only place a domain file comes into being (cap-bounded in
    // multi-db; warm no-op over the shared pool in shim mode). The pool
    // authority never crosses the service boundary.
    let pool = state
        .registry
        .register(&name)
        .map_err(super::map_domain_error)?;

    let domain_label = name.clone();
    let actor_label = crate::handlers::recall::principal_label(&principal.0);
    let is_new = tokio::task::spawn_blocking(move || -> Result<bool, HandlerError> {
        let conn = pool.get().map_err(HandlerError::db_down)?;
        let is_new = crate::service::domains_admin::is_empty_store(&conn);
        // The lifecycle's first act carries its evidence row: a durable,
        // memory-bearing domain comes into being ON the chain (the
        // register's domain-lifecycle audit row — create half).
        if is_new {
            crate::audit::record(
                &conn,
                crate::audit::AuditKind::Reconcile,
                actor_label.trim(),
                &format!("domain:{domain_label}"),
                crate::audit::AuditStatus::Ok,
                "domain created",
            );
        }
        Ok(is_new)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;

    Ok((
        if is_new {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(serde_json::json!({
            "name": name,
            "created": is_new,
            "multi_db": state.registry.is_multi_db(),
        })),
    ))
}

/// `DELETE /domains/{name}?confirm=<name>` — delete a domain and all its data.
///
/// Drops all data for the domain. The `global` domain is protected. The
/// caller must echo the domain name as `?confirm=<name>` so a
/// typoed URL or replay can't destroy data by accident. The erasure
/// itself (hold preflight → audit-segment export → the FK-ordered sweeps →
/// the in-tx `domain_deleted` evidence row) is the core's
/// `delete_domain_data`, inside the tx this adapter opens.
pub async fn delete_domain(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(name): Path<String>,
    Query(q): Query<DeleteDomainQuery>,
) -> Result<impl IntoResponse, HandlerError> {
    use super::normalize_domain;
    let name = normalize_domain(&name)?;
    // admin gate (destructive lifecycle op). `None` (no JWT) = superuser.
    super::authorize(&principal.0, crate::auth::Action::Admin, "", &name)?;

    if name == "global" {
        return Err(HandlerError::bad_request(
            "domain_protected",
            "the 'global' domain cannot be deleted",
        ));
    }
    // Confirm guard: `?confirm=<exact name>` must match. Typos / URL replays
    // can't otherwise destroy a whole domain.
    let confirm = q.confirm.as_deref().unwrap_or("").trim().to_lowercase();
    if confirm != name {
        return Err(HandlerError::bad_request_with(
            "confirm_required",
            "pass ?confirm=<domain-name> to delete a domain",
            serde_json::json!({ "domain": name }),
        ));
    }

    let multi_db = state.registry.is_multi_db();
    let pool = state
        .registry
        .pool_for(&name)
        .map_err(super::map_domain_error)?;
    let name_for_response = name.clone();
    let root = state.db_path.parent().map(ToOwned::to_owned);
    let events = Arc::clone(&state);

    tokio::task::spawn_blocking(move || -> Result<(), HandlerError> {
        // The deadline is computed and checked INSIDE the closure,
        // before any statement runs. The router's TimeoutLayer drops this
        // future at 30s, but a spawn_blocking closure is not cancellable — it
        // runs to completion and COMMITS. Checking outside would be too late
        // (the work is already queued); checking here means a request that
        // arrives too late to finish leaves NO committed row and returns a
        // typed error the caller can safely retry.
        //
        // `DELETE_DOMAIN_BUDGET` is the erasure's own measured cost, not a
        // guess: the sweep is FK-ordered and its cost is the domain's row
        // count, so the floor is deliberately modest and the reserve absorbs
        // the rest.
        let deadline = crate::service::write_deadline::write_deadline();
        crate::service::write_deadline::ensure_budget(deadline, DELETE_DOMAIN_BUDGET)
            .map_err(|e| HandlerError::unavailable(format!("domain delete refused: {e}")))?;

        let mut conn = pool.get().map_err(HandlerError::db_down)?;
        // Transaction for atomicity: every delete either all-succeeds or all-rolls-back.
        // VACUUM cannot run inside a tx, so we run it after commit.
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| HandlerError::internal(format!("tx begin failed: {e}")))?;
        crate::service::domains_admin::delete_domain_data(&tx, &name, multi_db, root.as_deref())?;
        tx.commit()
            .map_err(|e| HandlerError::internal(format!("tx commit failed: {e}")))?;
        super::ump_ops::publish(&events, "forget", super::ump_ops::MANY);
        // VACUUM must run outside any transaction. Best-effort: failure here
        // means the file isn't defragmented but the data is gone. The call
        // moved into the already-shipped core, and the error is no longer
        // DISCARDED — `let _ =` on a write is forbidden by the Architecture
        // Law's fail-closed rule ("silence is never certified"). It stays
        // best-effort (it must not fail a completed erasure), but a failure
        // is now visible instead of invisible.
        if let Err(e) = crate::service::domains_admin::vacuum(&conn) {
            // `name` is the request's path segment, so it rides the
            // `LogValue` newtype rather than the log line raw.
            tracing::warn!(
                "post-delete VACUUM failed for domain {}: {e}",
                crate::server::router::memory::LogValue::new(&name)
            );
        }
        Ok(())
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;

    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "name": name_for_response, "deleted": true })),
    ))
}

#[derive(Debug, Default, Deserialize)]
pub struct DeleteDomainQuery {
    #[serde(default)]
    pub confirm: Option<String>,
}

/// `POST /domains/{name}/vacuum` — reclaim free pages in the domain's DB.
/// Cheap operation; safe to run while the server is up.
pub async fn vacuum_domain(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(name): Path<String>,
) -> Result<impl IntoResponse, HandlerError> {
    use super::normalize_domain;
    let name = normalize_domain(&name)?;
    // admin gate (maintenance op). `None` (no JWT) = superuser.
    super::authorize(&principal.0, crate::auth::Action::Admin, "", &name)?;
    let pool = state
        .registry
        .pool_for(&name)
        .map_err(super::map_domain_error)?;

    tokio::task::spawn_blocking(move || -> Result<(), HandlerError> {
        let conn = pool.get().map_err(HandlerError::db_down)?;
        Ok(crate::service::domains_admin::vacuum(&conn)?)
    })
    .await
    .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;

    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "name": name, "vacuumed": true })),
    ))
}

/// `GET /domains/{name}/export` — stream a consistent snapshot of the domain's
/// `.db` file. The core's `export_snapshot` produces a defragmented, WAL-free
/// copy via SQLite's `VACUUM INTO` on a temp path and reads it back; this
/// adapter streams it. Avoids reading the live file directly (WAL pages would
/// be missed; concurrent writes could corrupt the read).
///
/// Content type is `application/octet-stream` with a
/// `Content-Disposition: attachment; filename="brain-<domain>.db"` header.
pub async fn export_domain(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(name): Path<String>,
) -> Result<Response, HandlerError> {
    use super::normalize_domain;
    let name = normalize_domain(&name)?;
    // The gate depends on the storage layout. In
    // multi-db mode the pool IS the named domain's file, so a Read grant on
    // that domain legitimately covers the snapshot. In SHIM mode
    // `pool_for(name)` resolves to the ONE shared pool — the exported bytes
    // are the whole multi-tenant DB (every tenant's chunks, owners, the audit
    // chain), so a per-name Read grant must never cover it: require Admin.
    // `None` (no JWT) = superuser.
    let action = if state.registry.is_multi_db() {
        crate::auth::Action::Read
    } else {
        crate::auth::Action::Admin
    };
    super::authorize(&principal.0, action, "", &name)?;
    let pool = state
        .registry
        .pool_for(&name)
        .map_err(super::map_domain_error)?;

    let (bytes, filename) =
        tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, String), HandlerError> {
            let conn = pool.get().map_err(HandlerError::db_down)?;
            Ok(crate::service::domains_admin::export_snapshot(
                &conn, &name,
            )?)
        })
        .await
        .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;

    let filename_value =
        axum::http::HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
            .map_err(|_| HandlerError::internal("invalid filename"))?;
    Ok((
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("application/octet-stream"),
            ),
            (header::CONTENT_DISPOSITION, filename_value),
        ],
        bytes,
    )
        .into_response())
}

/// The largest database an import accepts.
const IMPORT_MAX_BYTES: usize = 1024 * 1024 * 1024;

/// Write the body to `path` as it arrives, so an import costs disk and not
/// memory; returns its size.
async fn receive_import(
    body: axum::body::Body,
    path: &std::path::Path,
) -> Result<usize, HandlerError> {
    use tokio::io::AsyncWriteExt as _;
    use tokio_stream::StreamExt as _;
    const SQLITE_MAGIC: &[u8] = b"SQLite format 3\0";
    let failed = |e: std::io::Error| HandlerError::internal(format!("write import: {e}"));
    let mut file = tokio::fs::File::options()
        .write(true)
        .open(path)
        .await
        .map_err(failed)?;
    let mut chunks = body.into_data_stream();
    let mut head = Vec::new();
    let mut size = 0usize;
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|_| HandlerError::payload_too_large("import body too large"))?;
        size += chunk.len();
        if size > IMPORT_MAX_BYTES {
            return Err(HandlerError::payload_too_large("import body too large"));
        }
        let missing = SQLITE_MAGIC.len() - head.len();
        head.extend_from_slice(&chunk[..chunk.len().min(missing)]);
        if !SQLITE_MAGIC.starts_with(&head) {
            break;
        }
        file.write_all(&chunk).await.map_err(failed)?;
    }
    if size == 0 {
        return Err(HandlerError::bad_request(
            "body_empty",
            "import body is empty",
        ));
    }
    if head != SQLITE_MAGIC {
        return Err(HandlerError::bad_request(
            "import_invalid",
            "body is not a valid SQLite database (bad magic header)",
        ));
    }
    file.sync_all().await.map_err(failed)?;
    Ok(size)
}

/// `POST /domains/{name}/import` — restore a `.db` snapshot into a NEW domain.
///
/// The body is the raw bytes of a previously-exported `brain-<domain>.db`.
/// Safety constraints ("the server trusts the caller's graph data
/// after validation; never echo raw content in error messages"):
/// - Target domain must NOT already exist on disk (no overwrite of live data).
/// - Domain name validated before the file is written (path-traversal proof).
/// - Bytes are written to a temp path, checked, given the domain's name only if
///   that is still free, then opened.
///
/// Returns 201 with `{ "name": ..., "imported": true, "bytes": N }`.
///
/// Ceiling (honest): the import path embeds NO storage logic — its
/// duties are the magic-header check, the filesystem write/link, and the
/// registry `register` (pool authority), all of which stay at the handler by
/// the layer law. The surface is converged: zero embedded statements remain
/// in this file to move.
pub async fn import_domain(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(name): Path<String>,
    body: axum::body::Body,
) -> Result<impl IntoResponse, HandlerError> {
    use super::normalize_domain;
    let name = normalize_domain(&name)?;
    // admin gate (overwrites domain data). `None` (no JWT) = superuser.
    super::authorize(&principal.0, crate::auth::Action::Admin, "", &name)?;
    if name == "global" {
        // Importing into `global` would overwrite the legacy live DB.
        return Err(HandlerError::bad_request(
            "domain_protected",
            "cannot import into the 'global' domain; pick a new name",
        ));
    }
    // Resolve the target path via StorageLayout so the security check (path
    // traversal) lives in exactly one place. Refuse if the file already exists.
    // The root is the REGISTRY's directory (the served store's parent), not
    // `StorageLayout::detect()`: the file must land where `register` below
    // opens it, and an env-derived root sent test imports into the
    // operator's real data root.
    let layout = crate::storage_layout::StorageLayout::new(state.registry.dir().to_path_buf());
    let final_path = layout.domain_db(&name).map_err(|_| {
        HandlerError::bad_request("domain_invalid", format!("invalid domain: {name}"))
    })?;
    let taken = || {
        HandlerError::bad_request_with(
            "domain_exists",
            "target domain already has a DB; delete it first",
            serde_json::json!({ "path": final_path.display().to_string() }),
        )
    };
    if final_path.exists() {
        return Err(taken());
    }

    // Atomic write: temp file in the SAME dir (same filesystem → atomic link
    // on POSIX), under a name of its own, 0600 from its first byte, and gone
    // on every way out of here.
    let temp_path = final_path.with_extension(crate::backup::unique_name("db-", ".importing"));
    if let Some(p) = final_path.parent() {
        std::fs::create_dir_all(p)
            .map_err(|e| HandlerError::internal(format!("create dir: {e}")))?;
    }
    let temp = crate::backup::PrivateFile::create(temp_path)
        .map_err(|e| HandlerError::internal(format!("write import: {e}")))?;
    let n = receive_import(body, temp.path()).await?;
    // Looked at before it takes the domain's name: from then on, the
    // kernel's own connections open it.
    let vetted = temp.path().to_path_buf();
    tokio::task::spawn_blocking(move || crate::service::domains_admin::vet_import(&vetted))
        .await
        .map_err(|e| HandlerError::internal(format!("task join error: {e}")))?
        .map_err(|refusal| {
            use crate::service::domains_admin::ImportRefusal;
            match refusal {
                ImportRefusal::Invalid(why) => HandlerError::bad_request(
                    "import_invalid",
                    format!("body is not a valid SQLite database: {why}"),
                ),
                ImportRefusal::UntrustedSchema(what) => HandlerError::bad_request(
                    "import_untrusted_schema",
                    format!("the database holds a {what} that this kernel's schema does not"),
                ),
            }
        })?;
    // A link and not a rename: a rename would replace a domain that took this
    // name while the body was read. The temp name goes when `temp` drops.
    std::fs::hard_link(temp.path(), &final_path).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => taken(),
        _ => HandlerError::internal(format!("place import: {e}")),
    })?;
    drop(temp);
    // The imported DB joins the 0600 family at creation — the link landed
    // bytes that never passed the registry's own mode enforcement.
    crate::server::bootstrap::enforce_private_mode(&final_path);

    // Open the imported DB via the registry so migration runs and the pool
    // is cached. This is the validity check: if the bytes weren't a real
    // SQLite DB (despite the magic header), opening the pool will fail.
    // `register` — an import is an admin-created resource
    // (an unregistered name must not lazily create a file).
    if let Err(e) = state.registry.register(&name) {
        // Clean up the bad import so the next attempt can succeed.
        let _ = std::fs::remove_file(&final_path);
        return Err(HandlerError::bad_request(
            "import_invalid",
            format!("imported DB is invalid: {e}"),
        ));
    }

    super::ump_ops::publish(&state, "remember", super::ump_ops::MANY);
    // The import's evidence row lands IN the imported store: an entire
    // corpus was just placed by a file link, and until now that act
    // wrote zero chain rows (the register's domain-lifecycle audit row —
    // import half). Best-effort failure of the row is impossible-by-shape
    // (record returns Option); a store that refuses the row still imports,
    // loudly logged.
    {
        let import_pool = state
            .registry
            .pool_for(&name)
            .map_err(super::map_domain_error)?;
        let import_conn = import_pool.get().map_err(HandlerError::db_down)?;
        crate::audit::record(
            &import_conn,
            crate::audit::AuditKind::Reconcile,
            crate::handlers::recall::principal_label(&principal.0).trim(),
            &format!("domain:{name}"),
            crate::audit::AuditStatus::Ok,
            &format!("domain imported, {n} bytes"),
        );
    }

    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({ "name": name, "imported": true, "bytes": n })),
    ))
}

/// `POST /domains/move` — relabel chunks from one domain to another.
///
/// the migration mechanism for fixing the 99%-in-`global`
/// corpus. Relabels `knowledge.domain` in ONE transaction (provenance fields
/// `source`/`authority`/`observed_at` are untouched), then recomputes the
/// centroids of every domain touched so routing sees the move. This is the
/// non-re-ingest cure: re-ingesting is blocked by the global `content_hash`
/// dedup and wastes a re-embed, while a relabel needs no schema change
/// (`vec_knowledge` has no domain column — filtering is on `knowledge.domain`).
///
/// Guards: `to` may not be `global` (the fallback bucket); moving rows OUT of
/// `global` requires `?confirm=global` (typo-replay protection, mirror of the
/// delete guard). Each id must exist. Bounded by `MAX_MULTI_GET`/call.
/// The relabel tx itself is the core's `relabel_chunks`.
pub async fn move_domains(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Query(q): Query<MoveDomainsQuery>,
    Json(req): Json<MoveDomainsRequest>,
) -> Result<Json<MoveDomainsResponse>, HandlerError> {
    use super::normalize_domain;
    let to = normalize_domain(&req.to)?;
    // Admin gate (bulk relabel of memory).
    super::authorize(&principal.0, crate::auth::Action::Admin, "", &to)?;
    if to == "global" {
        return Err(HandlerError::bad_request(
            "domain_protected",
            "the 'global' domain is the fallback bucket; do not move INTO it",
        ));
    }
    if req.ids.is_empty() {
        return Err(HandlerError::bad_request("ids_empty", "no ids to move"));
    }
    if req.ids.len() > crate::config::MAX_MULTI_GET {
        return Err(HandlerError::bad_request_with(
            "too_many_ids",
            format!(
                "ids exceed {} per call; batch the migration",
                crate::config::MAX_MULTI_GET
            ),
            serde_json::json!({ "max": crate::config::MAX_MULTI_GET }),
        ));
    }
    let confirm = q.confirm.as_deref().unwrap_or("").trim().to_lowercase();

    let pool = state
        .registry
        .pool_for(&to)
        .map_err(super::map_domain_error)?;
    let to_c = to.clone();
    let ids = req.ids;
    let events = Arc::clone(&state);

    let (moved, from_domains) =
        tokio::task::spawn_blocking(move || -> Result<(usize, Vec<String>), HandlerError> {
            let mut conn = pool.get().map_err(HandlerError::db_down)?;
            let relabelled =
                crate::service::domains_admin::relabel_chunks(&mut conn, &ids, &to_c, &confirm)?;
            if relabelled.0 > 0 {
                super::ump_ops::publish(&events, "revise", ids[0]);
            }
            Ok(relabelled)
        })
        .await
        .map_err(|e| HandlerError::internal(format!("task join error: {e}")))??;

    // Recompute centroids for every domain touched so routing sees the move.
    // Best-effort: a centroid failure must not fail an otherwise-successful move.
    let mut recomputed: Vec<String> = Vec::new();
    let mut domains = from_domains.clone();
    if !domains.contains(&to) {
        domains.push(to.clone());
    }
    for d in domains {
        if let Ok(dp) = state.registry.pool_for(&d) {
            let _ = crate::domain_router::recompute_centroid(&dp, &d, &state.pool);
            recomputed.push(d);
        }
    }

    Ok(Json(MoveDomainsResponse {
        to,
        moved,
        from_domains,
        recomputed,
    }))
}

/// `POST /domains/recompute` — one-shot recompute of every known
/// domain's centroid from the corrected vector source. The post-migration catch-up
/// that makes auto-route meaningful (until real centroids exist, `route()`
/// only ever sees `global`). Runs on the caller's pool in a blocking task.
/// Admin-gated.
pub async fn recompute_domains(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
) -> Result<Json<RecomputeResponse>, HandlerError> {
    // Admin gate (operator sweep over all domains).
    super::authorize(&principal.0, crate::auth::Action::Admin, "", "global")?;
    let pool = state.pool.clone();
    let result =
        tokio::task::spawn_blocking(move || crate::domain_router::recompute_all_centroids(&pool))
            .await
            .map_err(|e| HandlerError::internal(format!("task join error: {e}")))?
            .map_err(|e| HandlerError::internal(format!("recompute sweep failed: {e}")))?;
    Ok(Json(RecomputeResponse { recomputed: result }))
}
