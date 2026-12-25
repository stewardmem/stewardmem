//! DS-01 preregistrations (day 1): the work-entries pins, written RED.
//!
//! Every pin below is plan 01 §6's law, written before the feature exists.
//! On day 1 they were run UN-ignored and each failed for the right reason —
//! `POST /work/entries` is not a route yet, so creation never returns 201
//! and every downstream assertion breaks at its first step. They are
//! committed `#[ignore]`d so the gate suite stays green; plan 01's first
//! commit un-ignores them, watches them stay red, then builds. A pin that
//! passes before the code exists is broken: fix the pin, not the law.
//!
//! The contract each pin states is plan 01's (`brain-steward-ip
//! plans/day-sheet/01_ENTRIES_STORE_2026-12-12.md` §6):
//!
//! - `an_entry_is_owned_by_the_filer` — the owner fence
//! - `a_foreign_entry_is_404_shaped_like_an_unknown_one` — the 404 shape
//! - `every_write_audits_inside_its_own_tx` — one audit row per write, in tx
//! - `an_oversized_entry_is_refused_by_name` — caps counted in BYTES
//! - `a_bad_day_is_refused_by_name` — day validation
//! - `a_none_principal_sees_every_entry` — the operator path
//! - `an_entry_is_screened_and_emitted_through_the_seam` — the read seam
//! - `erasure_reaches_every_entry_that_names_the_subject` — the §9 drill
//!
//! Fixtures are invented people (`alice`, `bob`, `Ada Example`) and an
//! invented label (`acme`). No real person, no client name.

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
    priv_key: Option<rsa::PrivateKey>,
}

/// The JWT-mode server: two minted principals are two filers.
fn jwt_server() -> TestServer {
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
    // The RSA keypair the middleware verifies against.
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
    // The key store refuses a group/world-readable secret file.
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
        priv_key: Some(priv_key),
    }
}

/// The opaque-mode operator token: the file token that authenticates to the
/// `None` (loopback superuser) principal — the operator path the
/// None-principal pin and the DSAR erasure ride.
const OP_TOKEN: &str = "ds-prereg-op-token";

/// The opaque-mode server: the token file authenticates to the `None`
/// (loopback superuser) principal — the operator path the None-principal
/// pin and the DSAR erasure ride.
fn opaque_server() -> TestServer {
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
    TestServer {
        _dir: dir,
        state,
        priv_key: None,
    }
}

/// Mint a correctly-signed token for `sub` with the given scopes/roles.
fn mint(srv: &TestServer, jti: &str, sub: &str, scopes: &[&str], roles: &[&str]) -> String {
    use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
    let priv_key = srv.priv_key.as_ref().expect("jwt server");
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
    let pem = priv_key.to_pkcs8_pem(LineEnding::LF).unwrap();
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

/// File one entry as `token`; returns (status, body, id-when-201).
async fn file_entry(
    srv: &TestServer,
    token: &str,
    day: &str,
    kind: &str,
    text: &str,
) -> (StatusCode, String, Option<i64>) {
    let body = serde_json::json!({
        "day": day,
        "kind": kind,
        "text": text,
        "client": "acme",
        "ref": "INC-4821",
        "minutes": 12,
    })
    .to_string();
    let (status, body) = send(srv, Some(token), "POST", "/work/entries", &body).await;
    let id = if status == StatusCode::CREATED {
        serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v["id"].as_i64())
    } else {
        None
    };
    (status, body, id)
}

fn person_token(srv: &TestServer, sub: &str) -> String {
    mint(
        srv,
        &format!("{sub}-jti-1"),
        sub,
        &["read:global/*", "write:global/*"],
        &[],
    )
}

/// THE OWNER FENCE. Alice files; Bob's list is empty and Bob's read of
/// Alice's entry is the unknown-shaped 404. (Plan 01 §6; execution prompt
/// §4 falsifier 1.)
#[test]

fn an_entry_is_owned_by_the_filer() {
    let srv = jwt_server();
    let alice = person_token(&srv, "alice");
    let bob = person_token(&srv, "bob");
    let (status, body, id) = futures_now(file_entry(
        &srv,
        &alice,
        "2026-12-14",
        "ticket",
        "Password reset for a locked account",
    ));
    assert_eq!(status, StatusCode::CREATED, "alice files: {body}");
    let id = id.expect("201 carries the id");

    let (status, body) = futures_now(send(
        &srv,
        Some(&bob),
        "GET",
        "/work/entries?day=2026-12-14",
        "",
    ));
    assert_eq!(status, StatusCode::OK, "bob lists: {body}");
    let list = serde_json::from_str::<serde_json::Value>(&body).expect("list json");
    assert_eq!(
        list["entries"].as_array().map(Vec::len),
        Some(0),
        "bob sees none of alice's entries: {list}"
    );

    let (status, body) = futures_now(send(
        &srv,
        Some(&bob),
        "PATCH",
        &format!("/work/entries/{id}"),
        r#"{"text":"probe"}"#,
    ));
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a foreign id is a 404: {body}"
    );
    assert!(
        body.contains("work_entry_not_found"),
        "the 404 names the entry shape, not a bare router miss: {body}"
    );
}

/// The foreign 404 and the unknown 404 are BYTE-IDENTICAL, and both name the
/// entry shape — a bare router 404 for both would satisfy the byte-equality
/// half while leaking nothing about the shape, so the pin demands the name
/// too. (Plan 01 §6; the chat-sessions precedent.)
#[test]

fn a_foreign_entry_is_404_shaped_like_an_unknown_one() {
    let srv = jwt_server();
    let alice = person_token(&srv, "alice");
    let bob = person_token(&srv, "bob");
    let (status, body, id) = futures_now(file_entry(
        &srv,
        &alice,
        "2026-12-14",
        "ticket",
        "Password reset for a locked account",
    ));
    assert_eq!(status, StatusCode::CREATED, "alice files: {body}");
    let id = id.expect("201 carries the id");

    let (s1, b1) = futures_now(send(
        &srv,
        Some(&bob),
        "PATCH",
        &format!("/work/entries/{id}"),
        r#"{"text":"probe"}"#,
    ));
    let (s2, b2) = futures_now(send(
        &srv,
        Some(&bob),
        "PATCH",
        "/work/entries/999999999",
        r#"{"text":"probe"}"#,
    ));
    assert_eq!(s1, StatusCode::NOT_FOUND);
    assert_eq!(s2, StatusCode::NOT_FOUND);
    assert_eq!(
        b1, b2,
        "byte-identical: foreign and unknown are the same answer"
    );
    assert!(
        b1.contains("work_entry_not_found"),
        "both name the entry shape: {b1}"
    );
}

/// Create, update and delete each leave exactly ONE audit row keyed to the
/// entry, and the three details are create, update, delete. The audit row is
/// keyed by hash — the chain stores target_hash/detail_hash, never the text.
/// (Plan 01 §6; the in-tx fault-injection arm is day 2's mutation drill.)
#[test]

fn every_write_audits_inside_its_own_tx() {
    let srv = jwt_server();
    let alice = person_token(&srv, "alice");
    let (status, body, id) = futures_now(file_entry(
        &srv,
        &alice,
        "2026-12-14",
        "ticket",
        "Password reset for a locked account",
    ));
    assert_eq!(status, StatusCode::CREATED, "alice files: {body}");
    let id = id.expect("201 carries the id");

    let (status, body) = futures_now(send(
        &srv,
        Some(&alice),
        "PATCH",
        &format!("/work/entries/{id}"),
        r#"{"text":"Password reset, account unlocked"}"#,
    ));
    assert_eq!(status, StatusCode::OK, "alice corrects: {body}");
    let (status, body) = futures_now(send(
        &srv,
        Some(&alice),
        "DELETE",
        &format!("/work/entries/{id}"),
        "",
    ));
    assert_eq!(status, StatusCode::OK, "alice removes: {body}");

    let conn = srv.state.pool.get().expect("conn");
    let target = brain_server::audit::hash(&format!("work_entry:{id}"));
    let mut stmt = conn
        .prepare("SELECT detail_hash FROM audit_events WHERE target_hash = ?1 ORDER BY id")
        .expect("prepare");
    let details: Vec<String> = stmt
        .query_map([&target], |r| r.get::<_, String>(0))
        .expect("query")
        .flatten()
        .collect();
    assert_eq!(
        details.len(),
        3,
        "exactly one audit row per write: {details:?}"
    );
    for action in [
        "work_entry_create",
        "work_entry_update",
        "work_entry_delete",
    ] {
        let h = brain_server::audit::hash(action);
        assert_eq!(
            details.iter().filter(|d| **d == h).count(),
            1,
            "exactly one {action} row: {details:?}"
        );
    }
}

/// Caps are counted in BYTES, not characters: 481 ASCII bytes refuse; a
/// 240-character CJK entry (720 bytes) refuses; a 240-character ASCII entry
/// (240 bytes) passes. The refusal NAMES the cap. (Plan 01 §6; execution
/// prompt §4 falsifier 3.)
#[test]

fn an_oversized_entry_is_refused_by_name() {
    let srv = jwt_server();
    let alice = person_token(&srv, "alice");

    let (status, body, _) = futures_now(file_entry(
        &srv,
        &alice,
        "2026-12-14",
        "ticket",
        &"a".repeat(481),
    ));
    assert!(
        status.is_client_error(),
        "481 bytes refuse: {status} {body}"
    );
    assert!(
        body.contains("work_entry_text_invalid"),
        "the refusal names the cap: {body}"
    );

    let cjk: String = std::iter::repeat_n('会', 240).collect();
    let (status, body, _) = futures_now(file_entry(&srv, &alice, "2026-12-14", "ticket", &cjk));
    assert!(
        status.is_client_error(),
        "240 CJK chars are 720 bytes and refuse: {status} {body}"
    );
    assert!(
        body.contains("work_entry_text_invalid"),
        "the byte cap names itself: {body}"
    );

    let ascii = "a".repeat(240);
    let (status, body, _) = futures_now(file_entry(&srv, &alice, "2026-12-14", "ticket", &ascii));
    assert_eq!(status, StatusCode::CREATED, "240 ASCII bytes pass: {body}");
}

/// The day is `YYYY-MM-DD` or the entry is refused BY NAME: `2026-13-01`
/// (no such month), `20261214` (no dashes), `2026-12-14 ` (trailing space),
/// `0000-01-01` (year zero) all refuse; `2026-12-14` passes. (Plan 01 §6.)
#[test]

fn a_bad_day_is_refused_by_name() {
    let srv = jwt_server();
    let alice = person_token(&srv, "alice");
    for day in ["2026-13-01", "20261214", "2026-12-14 ", "0000-01-01"] {
        let (status, body, _) = futures_now(file_entry(&srv, &alice, day, "ticket", "fine"));
        assert!(status.is_client_error(), "{day:?} refuses: {status} {body}");
        assert!(
            body.contains("work_entry_day_invalid"),
            "{day:?} is refused by name: {body}"
        );
    }
    let (status, body, _) = futures_now(file_entry(&srv, &alice, "2026-12-14", "ticket", "fine"));
    assert_eq!(status, StatusCode::CREATED, "a real day passes: {body}");
}

/// The operator path: the `None` principal is unrestricted, as in chat
/// sessions — one loopback operator sees entries filed under any owner
/// stamp. Rides the opaque server (in JWT mode a tokenless request 401s at
/// the door, which is a different fact than this pin's law).
/// (Plan 01 §6.)
#[test]

fn a_none_principal_sees_every_entry() {
    let srv = opaque_server();
    // Two entries filed under different owner stamps, by SQL — the writers'
    // auth shape is the JWT pins' business; this pin is about the READER.
    {
        let conn = srv.state.pool.get().expect("conn");
        for (owner, text) in [("alice", "alice's entry"), ("bob", "bob's entry")] {
            conn.execute(
                "INSERT INTO work_entries(owner, day, kind, text, client, ref, created_at, updated_at, seq)
                 VALUES (?1, '2026-12-14', 'ticket', ?2, 'acme', 'INC-4821', 1, 1, 1)",
                rusqlite::params![owner, text],
            )
            .expect("seed entry");
        }
    }
    // The operator path: the file token authenticates to the None (loopback
    // superuser) principal — unrestricted, as in chat sessions. Two entries
    // seeded under different owner stamps by SQL; the writers' auth shape is
    // the JWT pins' business — this pin is about the READER.
    let (status, body) = futures_now(send(
        &srv,
        Some(OP_TOKEN),
        "GET",
        "/work/entries?day=2026-12-14",
        "",
    ));
    assert_eq!(status, StatusCode::OK, "the operator lists: {body}");
    let list = serde_json::from_str::<serde_json::Value>(&body).expect("list json");
    assert_eq!(
        list["entries"].as_array().map(Vec::len),
        Some(2),
        "None sees every entry: {list}"
    );
}

/// Stored text passes the read seam on the way out: hostile elements and
/// invisible characters a row was stored with never come back raw.
/// (Plan 01 §6; the handler also joins the stored_text_fields_pass_the_read_
/// seam source-scan table when it lands.)
#[test]

fn an_entry_is_screened_and_emitted_through_the_seam() {
    let srv = jwt_server();
    let alice = person_token(&srv, "alice");
    let (status, body, id) = futures_now(file_entry(
        &srv,
        &alice,
        "2026-12-14",
        "email",
        "see <script>alert(1)</script> and alice\u{200b}@example.invalid",
    ));
    assert_eq!(status, StatusCode::CREATED, "files: {body}");
    let id = id.expect("201 carries the id");
    // The listing is the read shape (the wire has no GET-by-id): the entry
    // comes back through the same emission boundary either way.
    let (status, body) = futures_now(send(
        &srv,
        Some(&alice),
        "GET",
        "/work/entries?day=2026-12-14",
        "",
    ));
    assert_eq!(status, StatusCode::OK, "reads back: {body}");
    assert!(!body.contains("<script"), "no live element: {body}");
    assert!(!body.contains('\u{200b}'), "no invisible character: {body}");
    let _ = id;
}

/// The §9 erasure drill, wire arm: entries naming the subject are gone after
/// `POST /dsar` for that subject. (Plan 01 §6 + §7; the DB/WAL/backup byte
/// drill is the sweep pin that already landed on day 1 for chat and lands
/// for entries with plan 01's sweep arm.)
#[test]

fn erasure_reaches_every_entry_that_names_the_subject() {
    let srv = opaque_server();
    {
        let conn = srv.state.pool.get().expect("conn");
        for (i, text) in [
            "Ada Example sent the invoice",
            "Called Ada Example back",
            "Unrelated note",
        ]
        .into_iter()
        .enumerate()
        {
            conn.execute(
                "INSERT INTO work_entries(owner, day, kind, text, client, ref, created_at, updated_at, seq)
                 VALUES ('loopback', '2026-12-14', 'ticket', ?1, 'acme', 'INC-4821', 1, 1, ?2)",
                rusqlite::params![text, (i + 1) as i64],
            )
            .expect("seed entry");
        }
    }
    let (status, body) = futures_now(send(
        &srv,
        Some(OP_TOKEN),
        "POST",
        "/dsar",
        r#"{"subject":"Ada Example","action":"purge"}"#,
    ));
    assert!(status.is_success(), "the DSAR completes: {status} {body}");
    let conn = srv.state.pool.get().expect("conn");
    let left: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM work_entries WHERE text LIKE '%Ada Example%'",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(left, 0, "no entry naming the subject survives");
    let total: i64 = conn
        .query_row("SELECT COUNT(*) FROM work_entries", [], |r| r.get(0))
        .expect("count");
    assert_eq!(total, 1, "the unrelated entry survives");
}

/// Tiny await-less wrapper so the pins stay `#[test]` (not `#[tokio::test]`):
/// the router calls are driven through one shared single-thread runtime.
fn futures_now<T>(fut: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(fut)
}
