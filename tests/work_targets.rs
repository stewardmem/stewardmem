//! Plan 02's pins (the day sheet's targets), written RED first — the
//! compile failure against a nonexistent `work_targets` service IS the red
//! the kernel law asks for; then the service lands and these go green.
//!
//! A target is the person's own statement of what a good day looks like: a
//! count to reach, or a done/not-done flag, with a due day. Nothing is
//! scored. Progress is computed at read from the person's own entries — no
//! cached value survives a correction.
//!
//! The plan: `brain-steward-ip plans/day-sheet/02_TARGETS_2026-12-12.md` §8.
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

/// The UTC calendar day `offset` days from the day this run started. A count
/// target's window opens on the day it is created, so a typed-in date
/// expires. Today is read once, and entries use offset 1 or later, so a run
/// that crosses UTC midnight still holds.
fn day(offset: i64) -> String {
    static TODAY: std::sync::LazyLock<jiff::civil::Date> = std::sync::LazyLock::new(|| {
        jiff::Timestamp::now()
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .date()
    });
    TODAY
        .saturating_add(jiff::Span::new().days(offset))
        .to_string()
}

/// File one entry as `token`; returns the id.
async fn file_entry(srv: &TestServer, token: &str, day: &str, kind: &str, client: &str) -> i64 {
    let body = serde_json::json!({
        "day": day, "kind": kind, "text": "the work itself",
        "client": client, "ref": "INC-4821", "minutes": 30,
    })
    .to_string();
    let (status, body) = send(srv, Some(token), "POST", "/work/entries", &body).await;
    assert_eq!(status, StatusCode::CREATED, "entry files: {body}");
    serde_json::from_str::<serde_json::Value>(&body).expect("row json")["id"]
        .as_i64()
        .expect("id")
}

/// Set one target; returns the id.
async fn set_target(
    srv: &TestServer,
    token: &str,
    kind: &str,
    count_target: Option<i64>,
    entry_kind: &str,
    entry_client: &str,
    due_day: &str,
) -> (StatusCode, String, Option<i64>) {
    let mut body = serde_json::json!({
        "kind": kind,
        "label": "Handle 20 tickets",
        "due_day": due_day,
        "entry_kind": entry_kind,
        "entry_client": entry_client,
    });
    if let Some(c) = count_target {
        body["count_target"] = serde_json::json!(c);
    }
    let (status, body) = send(srv, Some(token), "POST", "/work/targets", &body.to_string()).await;
    let id = if status == StatusCode::CREATED {
        serde_json::from_str::<serde_json::Value>(&body).expect("row json")["id"].as_i64()
    } else {
        None
    };
    (status, body, id)
}

fn futures_now<T>(fut: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(fut)
}

/// A count target counts only the window and the filters: entries before
/// the start day, after the due day, of another kind or another client do
/// not count; matching ones do. `current` caps at the target for display.
#[test]
fn a_count_target_counts_only_the_window_and_the_filters() {
    let srv = build_server();
    let alice = person_token(&srv, "alice");
    let (_, body, _) = futures_now(set_target(
        &srv,
        &alice,
        "count",
        Some(3),
        "ticket",
        "acme",
        &day(4),
    ));
    assert!(body.contains("\"id\""), "set must succeed: {body}");
    // Two matching entries (inside the window, right kind, right client).
    futures_now(file_entry(&srv, &alice, &day(1), "ticket", "acme"));
    futures_now(file_entry(&srv, &alice, &day(2), "ticket", "acme"));
    // Four non-matching: wrong kind, wrong client, after the due day and
    // before the start day.
    futures_now(file_entry(&srv, &alice, &day(1), "call", "acme"));
    futures_now(file_entry(&srv, &alice, &day(1), "ticket", "other-client"));
    futures_now(file_entry(&srv, &alice, &day(6), "ticket", "acme"));
    futures_now(file_entry(&srv, &alice, &day(-2), "ticket", "acme"));

    let (status, body) = futures_now(send(
        &srv,
        Some(&alice),
        "GET",
        &format!("/work/targets?due_on={}", day(4)),
        "",
    ));
    assert_eq!(status, StatusCode::OK, "list: {body}");
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("list json");
    let progress = &v["targets"][0]["progress"];
    assert_eq!(
        progress["current"], 2,
        "only the matching entries count: {v}"
    );
    assert_eq!(progress["target"], 3);
    assert_eq!(progress["reached"], false);
    assert_eq!(progress["measured_from"], "entries");
}

/// Progress follows a corrected entry: file three, correct one to another
/// kind, re-read — `current` is 2. No cached value survives. (Execution
/// prompt §4 falsifier 6: cache the progress and this pin reds.)
#[test]
fn progress_follows_a_corrected_entry() {
    let srv = build_server();
    let alice = person_token(&srv, "alice");
    let (_, _, id) = futures_now(set_target(
        &srv,
        &alice,
        "count",
        Some(5),
        "ticket",
        "acme",
        &day(4),
    ));
    let id = id.expect("created");
    for _ in 0..3 {
        futures_now(file_entry(&srv, &alice, &day(1), "ticket", "acme"));
    }
    let (_, body) = futures_now(send(&srv, Some(&alice), "GET", "/work/targets", ""));
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("list json");
    assert_eq!(v["targets"][0]["progress"]["current"], 3, "{v}");

    // Correct one entry to another kind: the count drops to 2 on the NEXT
    // read, with nothing cached in between.
    let (_, entry_body) = futures_now(send(
        &srv,
        Some(&alice),
        "GET",
        &format!("/work/entries?day={}", day(1)),
        "",
    ));
    let entries = serde_json::from_str::<serde_json::Value>(&entry_body).expect("entries");
    let entry_id = entries["entries"][0]["id"].as_i64().expect("entry id");
    let (status, body) = futures_now(send(
        &srv,
        Some(&alice),
        "PATCH",
        &format!("/work/entries/{entry_id}"),
        r#"{"kind":"call"}"#,
    ));
    assert_eq!(status, StatusCode::OK, "correct: {body}");

    let (_, body) = futures_now(send(&srv, Some(&alice), "GET", "/work/targets", ""));
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("list json");
    assert_eq!(
        v["targets"][0]["progress"]["current"], 2,
        "the correction is live on the next read: {v}"
    );
    let _ = id;
}

/// A flag target reads the LATEST check-in: done, then not done — `reached`
/// is false. The latest wins, not the first.
#[test]
fn a_flag_target_reads_the_latest_checkin() {
    let srv = build_server();
    let alice = person_token(&srv, "alice");
    let (_, body, id) = futures_now(set_target(&srv, &alice, "flag", None, "", "", &day(4)));
    assert!(body.contains("\"id\""), "flag target set: {body}");
    let id = id.expect("created");

    let (status, body) = futures_now(send(
        &srv,
        Some(&alice),
        "POST",
        &format!("/work/targets/{id}/check-in"),
        r#"{"done":true,"note":"cleared"}"#,
    ));
    assert_eq!(status, StatusCode::CREATED, "check-in: {body}");
    let (_, body) = futures_now(send(&srv, Some(&alice), "GET", "/work/targets", ""));
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    assert_eq!(v["targets"][0]["progress"]["reached"], true, "{v}");
    assert_eq!(v["targets"][0]["progress"]["measured_from"], "checkin");

    futures_now(send(
        &srv,
        Some(&alice),
        "POST",
        &format!("/work/targets/{id}/check-in"),
        r#"{"done":false}"#,
    ));
    let (_, body) = futures_now(send(&srv, Some(&alice), "GET", "/work/targets", ""));
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    assert_eq!(
        v["targets"][0]["progress"]["reached"], false,
        "the LATEST check-in decides: {v}"
    );
}

/// `measured_from` names where the progress came from — entries for count,
/// checkin for flag, always present.
#[test]
fn progress_names_where_it_came_from() {
    let srv = build_server();
    let alice = person_token(&srv, "alice");
    futures_now(set_target(
        &srv,
        &alice,
        "count",
        Some(5),
        "ticket",
        "",
        &day(4),
    ));
    futures_now(set_target(&srv, &alice, "flag", None, "", "", &day(4)));
    let (_, body) = futures_now(send(&srv, Some(&alice), "GET", "/work/targets", ""));
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    let targets = v["targets"].as_array().expect("targets");
    assert_eq!(targets.len(), 2, "{v}");
    for t in targets {
        assert!(
            t["progress"]["measured_from"] == "entries"
                || t["progress"]["measured_from"] == "checkin",
            "measured_from is always present and honest: {t}"
        );
    }
}

/// A target is owned by the filer: a second owner sees nothing, and a
/// foreign id is the unknown-shaped 404. (The PATCH/DELETE probes, the
/// entries precedent.)
#[test]
fn a_target_is_owned_by_the_filer() {
    let srv = build_server();
    let alice = person_token(&srv, "alice");
    let bob = person_token(&srv, "bob");
    let (_, body, id) = futures_now(set_target(
        &srv,
        &alice,
        "count",
        Some(5),
        "ticket",
        "",
        &day(4),
    ));
    assert!(body.contains("\"id\""), "set: {body}");
    let id = id.expect("created");

    let (_, body) = futures_now(send(&srv, Some(&bob), "GET", "/work/targets", ""));
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    assert_eq!(
        v["targets"].as_array().map(Vec::len),
        Some(0),
        "bob sees none: {v}"
    );

    let (s1, b1) = futures_now(send(
        &srv,
        Some(&bob),
        "DELETE",
        &format!("/work/targets/{id}"),
        "",
    ));
    let (s2, b2) = futures_now(send(
        &srv,
        Some(&bob),
        "DELETE",
        "/work/targets/999999999",
        "",
    ));
    assert_eq!(s1, StatusCode::NOT_FOUND, "{b1}");
    assert_eq!(s2, StatusCode::NOT_FOUND, "{b2}");
    assert_eq!(b1, b2, "foreign and unknown: byte-identical");
    assert!(b1.contains("work_target_not_found"), "{b1}");
}

/// A count target without a count is refused by name: `kind="count"` with
/// `count_target` missing or 0 is `work_target_invalid`.
#[test]
fn a_count_target_without_a_count_is_refused_by_name() {
    let srv = build_server();
    let alice = person_token(&srv, "alice");
    let (status, body, _) = futures_now(set_target(
        &srv,
        &alice,
        "count",
        None,
        "ticket",
        "",
        &day(4),
    ));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("work_target_invalid"), "{body}");
    let (status, body, _) = futures_now(set_target(
        &srv,
        &alice,
        "count",
        Some(0),
        "ticket",
        "",
        &day(4),
    ));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("work_target_invalid"), "{body}");
}

/// Every work write decodes its body straight into the request type and still
/// refuses in order: the gate first (403 whatever the body says), then a 400
/// under the route's own code for text that is not JSON and for JSON that
/// does not fit. The extractor's 422 never reaches the wire.
#[test]
fn a_malformed_body_is_refused_by_name_and_only_after_the_gate() {
    let srv = build_server();
    let writer = person_token(&srv, "alice");
    let reader = mint(&srv, "reader-jti", "bob", &["read:global/*"], &[]);
    for (method, path, code, what, misfit) in [
        (
            "POST",
            "/work/entries",
            "work_entry_invalid",
            "an entry",
            r#"{"day":7}"#,
        ),
        (
            "PATCH",
            "/work/entries/1",
            "work_entry_invalid",
            "a patch",
            r#"{"minutes":"ten"}"#,
        ),
        (
            "POST",
            "/work/targets",
            "work_target_invalid",
            "a target",
            r#"{"kind":"flag"}"#,
        ),
        (
            "POST",
            "/work/targets/1/check-in",
            "work_target_invalid",
            "a check-in",
            r#"{"done":"yes"}"#,
        ),
        (
            "POST",
            "/work/day-sheet/share",
            "work_share_invalid",
            "a share",
            r#"{"day":null}"#,
        ),
    ] {
        for (body, says) in [
            ("{not json", "the body must be a JSON object".to_owned()),
            (misfit, format!("the body is not {what}: ")),
        ] {
            let (status, text) = futures_now(send(&srv, Some(&writer), method, path, body));
            assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {path}: {text}");
            assert!(text.contains(code), "{method} {path}: {text}");
            assert!(text.contains(&says), "{method} {path}: {text}");
            let (status, text) = futures_now(send(&srv, Some(&reader), method, path, body));
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {text}");
        }
    }
}

/// Abandon keeps the rows and the audit: after DELETE the state is
/// `abandoned`, the row and its check-ins remain, and one audit row names
/// the abandon. (DELETE is not a delete here — it is a state.)
#[test]
fn abandon_keeps_the_rows_and_the_audit() {
    let srv = build_server();
    let alice = person_token(&srv, "alice");
    let (_, _, id) = futures_now(set_target(&srv, &alice, "flag", None, "", "", &day(4)));
    let id = id.expect("created");
    let (status, body) = futures_now(send(
        &srv,
        Some(&alice),
        "POST",
        &format!("/work/targets/{id}/check-in"),
        r#"{"done":true,"note":"one pass"}"#,
    ));
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (status, body) = futures_now(send(
        &srv,
        Some(&alice),
        "DELETE",
        &format!("/work/targets/{id}"),
        "",
    ));
    assert_eq!(status, StatusCode::OK, "abandon: {body}");

    // The row survives, abandoned; the check-in survives beside it.
    let conn = srv.state.pool.get().expect("conn");
    let (state, target_rows, checkin_rows): (String, i64, i64) = conn
        .query_row(
            "SELECT (SELECT state FROM work_targets WHERE id = ?1),
                    (SELECT COUNT(*) FROM work_targets WHERE id = ?1),
                    (SELECT COUNT(*) FROM work_target_checkins WHERE target_id = ?1)",
            rusqlite::params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("row");
    assert_eq!(state, "abandoned");
    assert_eq!(target_rows, 1, "the row stays for the audit");
    assert_eq!(checkin_rows, 1, "the check-in stays with it");

    // One audit row names the abandon (target-hash keyed, detail-hashed).
    let target_hash = brain_server::audit::hash(&format!("work_target:{id}"));
    let audits: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE target_hash = ?1",
            rusqlite::params![target_hash],
            |r| r.get(0),
        )
        .expect("count");
    assert!(audits >= 2, "set + abandon both audited: {audits}");
}
