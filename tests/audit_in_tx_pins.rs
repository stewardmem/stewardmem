//! DS day 1 (P4): the audited writes move inside their transactions.
//!
//! The legal-hold place and release used to commit their rows first and
//! append a best-effort `audit::record` on a fresh connection afterwards,
//! actor `"api"` — an audit failure certified a hold whose registry row was
//! missing, and no principal ever appeared in the chain. The rows and their
//! audit entries now commit in ONE transaction through `record_tenant_
//! checked`, and the actor is the principal (the loopback stamp when there
//! is none) — the same stamp the hold rows themselves carry. These pins are
//! wire-level: they drive the composed `app(state)` in opaque mode, where
//! the unauthenticated token authenticates to the `None` (loopback
//! superuser) principal.

use axum::{body::Body, http::Request, http::StatusCode};
use brain_server::pool::SqliteConnectionManager;
use brain_server::server::router::app;
use brain_server::server::router::auth::JwtMiddlewareState;
use std::sync::Arc;
use tower::ServiceExt;

const OP_TOKEN: &str = "ds-p4-op-token";

struct TestServer {
    _dir: tempfile::TempDir,
    state: Arc<brain_server::AppState>,
}

fn build_server() -> TestServer {
    brain_server::register_sqlite_vec::register_sqlite_vec();
    let dir = tempfile::TempDir::new().expect("temp dir");
    let db_path = dir.path().join("brain.db");
    let mgr = SqliteConnectionManager::file(&db_path);
    let pool: brain_server::Pool = r2d2::Pool::builder().max_size(4).build(mgr).expect("pool");
    brain_server::migration::run_migration(
        &mut pool.get().expect("conn"),
        brain_server::config::DB_MMAP_SIZE_MIB,
    )
    .expect("migration");
    let model: Arc<dyn brain_server::embed::Embedder> = Arc::new(
        brain_server::embed::StaticEmbedder::new(brain_server::config::MODEL_ID).expect("model"),
    );
    let tok_file = dir.path().join("tokens");
    std::fs::write(&tok_file, format!("{OP_TOKEN}\n")).expect("token file");
    let token_store = brain_server::auth::TokenStore::from_file(Some(tok_file));
    token_store.reload_parts_from(vec![OP_TOKEN.to_string()], None);
    let state = Arc::new(brain_server::AppState {
        token_store,
        jwt_middleware_state: Arc::new(JwtMiddlewareState::opaque_for_tests(
            pool.clone(),
            db_path.clone(),
        )),
        cors: tower_http::cors::CorsLayer::new(),
        chat_answer_cache: Arc::new(
            brain_server::service::chat_answer_cache::ChatAnswerCache::new(),
        ),
        durability: Default::default(),
        loom: Default::default(),
        model,
        registry: brain_server::domain_registry::DomainRegistry::new(pool.clone(), &db_path, false),
        pool: pool.clone(),
        db_path,
        connection_tracker: Arc::new(brain_server::http_limit::ConnectionTracker::new()),
        rate_limiter: Arc::new(brain_server::http_limit::RateLimiter::new()),
        snapshot: brain_server::integrity::SnapshotState::default(),
        audit_chain_cache: Arc::new(std::sync::Mutex::new(None)),
        auth_mode: brain_server::auth::AuthMode::Opaque,
        key_store: brain_server::auth::jwks::KeyStore::default(),
        revocation_cache: Arc::new(brain_server::auth::revocation::RevocationCache::new()),
        jwt_issuer: String::new(),
        jwt_audience: String::new(),
        oidc_config: brain_server::handlers::well_known::OidcConfig::unconfigured(),
        ump_events: tokio::sync::broadcast::channel(brain_server::config::UMP_EVENT_BUFFER).0,
        alert_events: tokio::sync::broadcast::channel(brain_server::config::ALERT_EVENT_BUFFER).0,
        job_events: tokio::sync::broadcast::channel(brain_server::config::JOB_EVENT_BUFFER).0,
        alert_seq: std::sync::atomic::AtomicU64::new(0),
        chain_watch: brain_server::alert::ChainWatchState::default(),
        concurrency: &brain_server::concurrency::CONCURRENCY,
    });
    TestServer { _dir: dir, state }
}

async fn post(srv: &TestServer, path: &str, body: &str) -> (StatusCode, serde_json::Value) {
    post_with(srv, Some(OP_TOKEN), path, body).await
}

async fn post_with(
    srv: &TestServer,
    bearer: Option<&str>,
    path: &str,
    body: &str,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder()
        .method(axum::http::Method::POST)
        .uri(path)
        .header("content-type", "application/json");
    if let Some(token) = bearer {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let req = builder.body(Body::from(body.to_owned())).unwrap();
    let resp = app(srv.state.clone()).oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("body");
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

fn audit_rows(srv: &TestServer, target: &str) -> Vec<(String, String)> {
    let conn = srv.state.pool.get().expect("conn");
    let hash = brain_server::audit::hash(target);
    let mut stmt = conn
        .prepare("SELECT actor, status FROM audit_events WHERE target_hash = ?1")
        .expect("prepare");
    let rows: Vec<(String, String)> = stmt
        .query_map([&hash], |r| Ok((r.get(0)?, r.get(1)?)))
        .expect("query")
        .flatten()
        .collect();
    rows
}

/// A held chunk exists for the hold to freeze.
fn seed_chunk(srv: &TestServer, id: i64) {
    let conn = srv.state.pool.get().expect("conn");
    conn.execute(
        "INSERT INTO knowledge(id, title, content, content_hash, owner) VALUES (?1, 'held', 'body', ?2, 'loopback')",
        rusqlite::params![id, format!("h-{id}")],
    )
    .expect("seed knowledge");
}

/// DS day 1 (P4): placing a hold writes its audit row with the principal as
/// the actor — for the opaque loopback principal, the same `loopback` stamp
/// the hold row itself carries — never the literal `"api"`. Watched red
/// before the move (the post-commit append wrote `"api"`).
#[tokio::test]
async fn placing_a_hold_audits_with_the_principal_as_the_actor() {
    let srv = build_server();
    seed_chunk(&srv, 1);
    let (status, body) = post(
        &srv,
        "/legal-hold",
        r#"{"ids":[1],"reason":"case-42 litigation"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "the hold places: {body:?}");
    let rows = audit_rows(&srv, "legal_hold:1");
    assert_eq!(
        rows.len(),
        1,
        "exactly one audit row for the hold, got {rows:?}"
    );
    assert_eq!(
        rows[0].0, "loopback",
        "the actor is the principal-derived stamp, got {rows:?}"
    );
    assert_eq!(rows[0].1, "ok");
}

/// DS day 1 (P4): releasing a hold audits the same way — inside the write
/// tx, actor from the principal. Watched red before the move.
#[tokio::test]
async fn releasing_a_hold_audits_with_the_principal_as_the_actor() {
    let srv = build_server();
    seed_chunk(&srv, 1);
    let (status, body) = post(
        &srv,
        "/legal-hold",
        r#"{"ids":[1],"reason":"case-42 litigation"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "the hold places: {body:?}");
    let (status, body) = post(&srv, "/legal-hold/1/release", "{}").await;
    assert_eq!(status, StatusCode::OK, "the hold releases: {body:?}");
    let rows = audit_rows(&srv, "legal_hold_release:1");
    assert_eq!(
        rows.len(),
        1,
        "exactly one audit row for the release, got {rows:?}"
    );
    assert_eq!(
        rows[0].0, "loopback",
        "the actor is the principal-derived stamp, got {rows:?}"
    );
}

const PLUGIN_NAME: &str = "scope-plug";
const PLUGIN_TOKEN: &str = "ds-store-scope-plugin-token";

static STORE_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct DecoyStore {
    _dir: tempfile::TempDir,
    db_path: std::path::PathBuf,
    data_root: Option<std::ffi::OsString>,
    db_env: Option<std::ffi::OsString>,
}

impl DecoyStore {
    fn arm() -> Self {
        let dir = tempfile::TempDir::new().expect("decoy dir");
        let db_path = dir.path().join("brain.db");
        brain_server::migration::run_migration(
            &mut rusqlite::Connection::open(&db_path).expect("decoy db"),
            brain_server::config::DB_MMAP_SIZE_MIB,
        )
        .expect("decoy migration");
        let data_root = std::env::var_os("BRAIN_DATA_ROOT");
        let db_env = std::env::var_os("BRAIN_DB_PATH");
        unsafe {
            std::env::set_var("BRAIN_DATA_ROOT", dir.path());
            std::env::remove_var("BRAIN_DB_PATH");
        }
        Self {
            _dir: dir,
            db_path,
            data_root,
            db_env,
        }
    }

    fn audit_count(&self) -> i64 {
        rusqlite::Connection::open(&self.db_path)
            .expect("decoy db")
            .query_row("SELECT COUNT(*) FROM audit_events", [], |r| r.get(0))
            .expect("decoy audit count")
    }
}

impl Drop for DecoyStore {
    fn drop(&mut self) {
        unsafe {
            match self.data_root.take() {
                Some(v) => std::env::set_var("BRAIN_DATA_ROOT", v),
                None => std::env::remove_var("BRAIN_DATA_ROOT"),
            }
            match self.db_env.take() {
                Some(v) => std::env::set_var("BRAIN_DB_PATH", v),
                None => std::env::remove_var("BRAIN_DB_PATH"),
            }
        }
    }
}

fn denied_auth_rows(srv: &TestServer, actor: &str, target: &str, detail: &str) -> i64 {
    srv.state
        .pool
        .get()
        .expect("conn")
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE kind = 'auth' AND status = 'denied' \
             AND actor = ?1 AND target_hash = ?2 AND detail_hash = ?3",
            rusqlite::params![
                actor,
                brain_server::audit::hash(target),
                brain_server::audit::hash(detail)
            ],
            |r| r.get(0),
        )
        .expect("denied auth count")
}

#[tokio::test]
async fn an_unauthenticated_denial_is_audited_in_the_serving_store_and_nowhere_else() {
    let _env = STORE_ENV_LOCK.lock().await;
    let srv = build_server();
    let decoy = DecoyStore::arm();
    let decoy_before = decoy.audit_count();
    let (status, body) = post_with(
        &srv,
        None,
        "/legal-hold",
        r#"{"ids":[1],"reason":"case-42 litigation"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body:?}");
    assert_eq!(body["code"], "unauthorized", "{body:?}");
    assert_eq!(
        denied_auth_rows(&srv, "api", "/legal-hold", "unauthorized"),
        1,
        "the deny row lands in the store of the server that refused the request"
    );
    assert_eq!(
        decoy.audit_count(),
        decoy_before,
        "the env-derived store must receive no audit row from a request it did not serve"
    );
}

#[tokio::test]
async fn a_forbidden_scope_denial_is_audited_in_the_serving_store_and_nowhere_else() {
    let _env = STORE_ENV_LOCK.lock().await;
    let srv = build_server();
    {
        let conn = srv.state.pool.get().expect("conn");
        brain_server::auth::principals::grant(
            &conn,
            PLUGIN_NAME,
            "plugin",
            "global",
            &["ump.remember"],
            &[],
            None,
            &brain_server::auth::principals::hash_token(PLUGIN_TOKEN),
            1_000,
            None,
        )
        .expect("grant");
    }
    let decoy = DecoyStore::arm();
    let decoy_before = decoy.audit_count();
    let (status, body) = post_with(
        &srv,
        Some(PLUGIN_TOKEN),
        "/ump/remember",
        r#"{"record":{"kind":"semantic","body":{"text":"a record for someone else"},"scope":{"owner":"eve","visibility":"private"}}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body:?}");
    assert_eq!(body["error"]["code"], "forbidden_scope", "{body:?}");
    assert_eq!(
        denied_auth_rows(
            &srv,
            PLUGIN_NAME,
            "ump.remember scope.owner=eve does not match principal",
            "api"
        ),
        1,
        "the forbidden_scope row lands in the store of the server that refused the record"
    );
    assert_eq!(
        decoy.audit_count(),
        decoy_before,
        "the env-derived store must receive no audit row from a request it did not serve"
    );
}
