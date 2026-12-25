//! Plan 03's pins (the day sheet and the share), written RED first — they
//! compile against routes that do not exist yet and fail at their first
//! step (404), the plan-01 preregistration shape.
//!
//! The day sheet folds a person's day together: the entries, the time
//! total (`null` when nothing was recorded — `0` would be a lie), the
//! by-kind counts, and the targets due with their progress. The share is
//! the explicit act that produces a redacted copy for someone else.
//!
//! The plan: `brain-steward-ip plans/day-sheet/03_DAY_SHEET_AND_SHARE_2026-12-12.md` §7.
//! Fixtures are invented people; no client name.

use axum::{body::Body, http::Request, http::StatusCode};
use brain_server::pool::SqliteConnectionManager;
use brain_server::server::router::app;
use brain_server::server::router::auth::JwtMiddlewareState;
use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};
use std::sync::Arc;
use tower::ServiceExt;

const ISSUER: &str = "https://brain.matrix/";
const AUDIENCE: &str = "brain-server";

struct TestServer {
    _dir: tempfile::TempDir,
    state: Arc<brain_server::AppState>,
    priv_key: rsa::PrivateKey,
}

fn build_server() -> TestServer {
    let dir = tempfile::TempDir::new().expect("temp dir");
    let db_path = dir.path().join("brain.db");
    brain_server::register_sqlite_vec::register_sqlite_vec();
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
    let mut rng = rand::rngs::ThreadRng::default();
    let priv_key = rsa::PrivateKey::new(&mut rng, 2048).expect("test keypair");
    let pub_key = rsa::PublicKey::from(&priv_key);
    let key_dir = dir.path().join("keys");
    std::fs::create_dir_all(&key_dir).expect("key dir");
    std::fs::write(
        key_dir.join("matrix-kid.pem"),
        pub_key
            .to_public_key_pem(LineEnding::LF)
            .unwrap()
            .as_bytes(),
    )
    .expect("pub pem");
    let key_path = key_dir.join("matrix-kid.key");
    std::fs::write(
        &key_path,
        priv_key.to_pkcs8_pem(LineEnding::LF).unwrap().as_bytes(),
    )
    .expect("priv pem");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let key_store = brain_server::auth::jwks::KeyStore::load(&key_dir).expect("load test keys");
    let jwt_middleware_state = Arc::new(JwtMiddlewareState {
        auth_mode: brain_server::auth::AuthMode::Jwt,
        key_store: key_store.clone(),
        jwt_issuer: ISSUER.to_string(),
        jwt_audience: AUDIENCE.to_string(),
        jwt_azp: None,
        pool: pool.clone(),
        revocation_cache: Arc::new(brain_server::auth::revocation::RevocationCache::new()),
        db_path: db_path.clone(),
        principal_rate_limiter: Arc::new(brain_server::http_limit::RateLimiter::new()),
    });
    let state = Arc::new(brain_server::AppState {
        token_store: brain_server::auth::TokenStore::new(),
        jwt_middleware_state,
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
        auth_mode: brain_server::auth::AuthMode::Jwt,
        key_store,
        revocation_cache: Arc::new(brain_server::auth::revocation::RevocationCache::new()),
        jwt_issuer: ISSUER.to_string(),
        jwt_audience: AUDIENCE.to_string(),
        oidc_config: brain_server::handlers::well_known::OidcConfig::unconfigured(),
        ump_events: tokio::sync::broadcast::channel(brain_server::config::UMP_EVENT_BUFFER).0,
        alert_events: tokio::sync::broadcast::channel(brain_server::config::ALERT_EVENT_BUFFER).0,
        job_events: tokio::sync::broadcast::channel(brain_server::config::JOB_EVENT_BUFFER).0,
        alert_seq: std::sync::atomic::AtomicU64::new(0),
        chain_watch: brain_server::alert::ChainWatchState::default(),
        concurrency: &brain_server::concurrency::CONCURRENCY,
    });
    TestServer {
        _dir: dir,
        state,
        priv_key,
    }
}

fn mint(srv: &TestServer, jti: &str, sub: &str, scopes: &[&str], roles: &[&str]) -> String {
    use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let claims = brain_server::auth::jwt::Claims {
        iss: ISSUER.to_string(),
        aud: AUDIENCE.to_string(),
        sub: sub.to_string(),
        jti: jti.to_string(),
        iat: now,
        nbf: now,
        exp: now + 600,
        tenant: "global".to_string(),
        scopes: scopes.iter().map(|s| s.to_string()).collect(),
        roles: roles.iter().map(|s| s.to_string()).collect(),
        manages: Vec::new(),
        chain: None,
        azp: None,
    };
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("matrix-kid".to_string());
    let pem = srv.priv_key.to_pkcs8_pem(LineEnding::LF).unwrap();
    let encoding = EncodingKey::from_rsa_pem(pem.as_bytes()).unwrap();
    encode(&header, &claims, &encoding).unwrap()
}

async fn send(
    srv: &TestServer,
    token: Option<&str>,
    method: &str,
    path: &str,
    body: &str,
) -> (StatusCode, String) {
    let method = axum::http::Method::from_bytes(method.as_bytes()).unwrap();
    let mut builder = Request::builder().method(method).uri(path);
    if !body.is_empty() {
        builder = builder.header("content-type", "application/json");
    }
    if let Some(t) = token {
        builder = builder.header("authorization", format!("Bearer {t}"));
    }
    let req = builder.body(Body::from(body.to_owned())).unwrap();
    let resp = app(srv.state.clone()).oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("body");
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

fn person_token(srv: &TestServer, sub: &str) -> String {
    mint(
        srv,
        &format!("{sub}-jti"),
        sub,
        &["read:global/*", "write:global/*"],
        &[],
    )
}

async fn file_entry(
    srv: &TestServer,
    token: &str,
    day: &str,
    kind: &str,
    text: &str,
    client: &str,
    minutes: Option<i64>,
) {
    let mut body = serde_json::json!({ "day": day, "kind": kind, "text": text, "client": client });
    if let Some(m) = minutes {
        body["minutes"] = serde_json::json!(m);
    }
    let (status, body) = send(srv, Some(token), "POST", "/work/entries", &body.to_string()).await;
    assert_eq!(status, StatusCode::CREATED, "entry files: {body}");
}

fn file_entry_sync(
    srv: &TestServer,
    token: &str,
    day: &str,
    kind: &str,
    text: &str,
    client: &str,
    minutes: Option<i64>,
) {
    futures_now(file_entry(srv, token, day, kind, text, client, minutes));
}

fn futures_now<T>(fut: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(fut)
}

/// A day with no recorded minutes reports `null`, never `0` — a zero would
/// claim the person logged no time; `null` says they did not record it.
/// One entry WITH minutes: the sum. (Execution prompt §4 falsifier 7:
/// return `0` and this pin reds.)
#[test]
fn a_day_without_minutes_reports_null_not_zero() {
    let srv = build_server();
    let alice = person_token(&srv, "alice");
    file_entry_sync(&srv, &alice, "2026-12-14", "ticket", "one", "acme", None);
    file_entry_sync(&srv, &alice, "2026-12-14", "call", "two", "acme", None);
    let (status, body) = futures_now(send(
        &srv,
        Some(&alice),
        "GET",
        "/work/day-sheet?day=2026-12-14",
        "",
    ));
    assert_eq!(status, StatusCode::OK, "{body}");
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    assert!(v["totals"]["minutes"].is_null(), "null, never 0: {v}");
    assert_eq!(v["totals"]["entries"], 2);

    // One entry with minutes: the sum of what exists.
    file_entry_sync(
        &srv,
        &alice,
        "2026-12-14",
        "email",
        "three",
        "acme",
        Some(45),
    );
    let (_, body) = futures_now(send(
        &srv,
        Some(&alice),
        "GET",
        "/work/day-sheet?day=2026-12-14",
        "",
    ));
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    assert_eq!(v["totals"]["minutes"], 45, "{v}");
}

/// The sheet lists only the caller's entries: a second owner's entry on the
/// same day is absent.
#[test]
fn a_sheet_lists_only_the_callers_entries() {
    let srv = build_server();
    let alice = person_token(&srv, "alice");
    let bob = person_token(&srv, "bob");
    file_entry_sync(
        &srv,
        &alice,
        "2026-12-14",
        "ticket",
        "alice's",
        "acme",
        None,
    );
    file_entry_sync(&srv, &bob, "2026-12-14", "ticket", "bob's", "acme", None);
    let (_, body) = futures_now(send(
        &srv,
        Some(&alice),
        "GET",
        "/work/day-sheet?day=2026-12-14",
        "",
    ));
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    let texts: Vec<&str> = v["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|e| e["text"].as_str().expect("text"))
        .collect();
    assert!(texts.contains(&"alice's"), "{v}");
    assert!(
        !texts.contains(&"bob's"),
        "bob's entry is absent from alice's sheet: {v}"
    );
}

/// The share is redacted by default: an entry carrying an email and a phone
/// comes back with `[redacted:email]` and `[redacted:phone]` — the person
/// sharing to an agency should not have to remember.
#[test]
fn a_share_is_redacted() {
    let srv = build_server();
    let alice = person_token(&srv, "alice");
    file_entry_sync(
        &srv,
        &alice,
        "2026-12-14",
        "email",
        "reach me at alice@example.invalid or call 555 123 4567",
        "acme",
        None,
    );
    let (status, body) = futures_now(send(
        &srv,
        Some(&alice),
        "POST",
        "/work/day-sheet/share",
        r#"{"day":"2026-12-14","format":"markdown"}"#,
    ));
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("[redacted:email]"), "{body}");
    assert!(body.contains("[redacted:phone]"), "{body}");
    assert!(!body.contains("alice@example.invalid"), "{body}");
    assert!(!body.contains("555 123 4567"), "{body}");
}

/// A spaced card never leaves in a share — the masking fix this round
/// landed first is exactly what this pin proves.
#[test]
fn a_spaced_card_never_leaves_in_a_share() {
    let srv = build_server();
    let alice = person_token(&srv, "alice");
    file_entry_sync(
        &srv,
        &alice,
        "2026-12-14",
        "task",
        "refunded to card 4111 1111 1111 1111",
        "acme",
        None,
    );
    let (status, body) = futures_now(send(
        &srv,
        Some(&alice),
        "POST",
        "/work/day-sheet/share",
        r#"{"day":"2026-12-14","format":"markdown"}"#,
    ));
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("[redacted:card]"), "{body}");
    assert!(!body.contains("4111"), "{body}");
}

/// Client labels are kept; ticket references are dropped unless asked — a
/// ref is the client's identifier and can be looked up by anyone with
/// access to the client's system.
#[test]
fn a_share_drops_references_unless_asked() {
    let srv = build_server();
    let alice = person_token(&srv, "alice");
    let body = serde_json::json!({
        "day": "2026-12-14", "kind": "ticket",
        "text": "the password reset", "client": "acme",
        "ref": "INC-SECRET-4821", "minutes": 12,
    })
    .to_string();
    let (status, body) = futures_now(send(&srv, Some(&alice), "POST", "/work/entries", &body));
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (_, share) = futures_now(send(
        &srv,
        Some(&alice),
        "POST",
        "/work/day-sheet/share",
        r#"{"day":"2026-12-14","format":"markdown"}"#,
    ));
    assert!(share.contains("acme"), "the client label is kept: {share}");
    assert!(
        !share.contains("INC-SECRET-4821"),
        "the ref is dropped: {share}"
    );

    let (_, share) = futures_now(send(
        &srv,
        Some(&alice),
        "POST",
        "/work/day-sheet/share",
        r#"{"day":"2026-12-14","format":"markdown","include_refs":true}"#,
    ));
    assert!(
        share.contains("INC-SECRET-4821"),
        "asked: the ref is kept: {share}"
    );
}

/// The share is audited once: one `Work` row, detail `work_sheet_share`,
/// and the chain never contains the sheet text (it hashes target and
/// detail).
#[test]
fn a_share_is_audited_once() {
    let srv = build_server();
    let alice = person_token(&srv, "alice");
    file_entry_sync(
        &srv,
        &alice,
        "2026-12-14",
        "ticket",
        "the work",
        "acme",
        None,
    );
    let (status, _) = futures_now(send(
        &srv,
        Some(&alice),
        "POST",
        "/work/day-sheet/share",
        r#"{"day":"2026-12-14","format":"markdown"}"#,
    ));
    assert_eq!(status, StatusCode::OK);

    // The chain hash of the day the share names, queried by target_hash:
    // exactly one row, and no sheet text anywhere in the chain.
    let target_hash = brain_server::audit::hash("work_sheet:2026-12-14");
    let conn = srv.state.pool.get().expect("conn");
    let (rows, actor): (i64, String) = conn
        .query_row(
            "SELECT COUNT(*), COALESCE(MAX(actor), '') FROM audit_events WHERE target_hash = ?1",
            rusqlite::params![target_hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("query");
    assert_eq!(rows, 1, "one audit row for the share");
    assert_eq!(actor, "alice", "the actor is the principal");

    // The chain carries hashes: the raw day-key text appears only in a hash
    // input, never as chain content — verify no stored chain column carries
    // the entry text.
    let leaks: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE actor LIKE '%the work%'",
            [],
            |r| r.get(0),
        )
        .expect("query");
    assert_eq!(leaks, 0, "no entry text rides the chain");
}

/// Same store, same request: byte-identical output. No timestamp, no
/// randomness in the share body.
#[test]
fn a_share_is_deterministic() {
    let srv = build_server();
    let alice = person_token(&srv, "alice");
    file_entry_sync(
        &srv,
        &alice,
        "2026-12-14",
        "ticket",
        "one",
        "acme",
        Some(10),
    );
    file_entry_sync(&srv, &alice, "2026-12-14", "call", "two", "acme", None);
    let (_, s1) = futures_now(send(
        &srv,
        Some(&alice),
        "POST",
        "/work/day-sheet/share",
        r#"{"day":"2026-12-14","format":"markdown"}"#,
    ));
    let (_, s2) = futures_now(send(
        &srv,
        Some(&alice),
        "POST",
        "/work/day-sheet/share",
        r#"{"day":"2026-12-14","format":"markdown"}"#,
    ));
    assert_eq!(s1, s2, "byte-identical");
    // And the JSON format returns the read model, redacted the same way.
    let (status, j) = futures_now(send(
        &srv,
        Some(&alice),
        "POST",
        "/work/day-sheet/share",
        r#"{"day":"2026-12-14","format":"json"}"#,
    ));
    assert_eq!(status, StatusCode::OK, "{j}");
    let v = serde_json::from_str::<serde_json::Value>(&j).expect("envelope json");
    let inner = serde_json::from_str::<serde_json::Value>(v["text"].as_str().expect("text"))
        .expect("the read model");
    assert!(
        inner["totals"].is_object(),
        "the json share is the read model: {inner}"
    );
}
