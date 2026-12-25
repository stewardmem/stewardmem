//! The §3 drills, driven through the composed app against a scratch store
//! (invented people only). NOT part of the suite — each drill is
//! `#[ignore]`d and run explicitly:
//!
//! ```sh
//! cargo test --test work_drills -- --ignored --nocapture
//! ```
//!
//! The drills prove the PRODUCT; the pins prove the code. Drill 6 (the
//! watched use) is a human with the Today page — it can never run here.
//! Drill 2's "missed" arm and the targets drills need plan 02's routes
//! (landed); drill 4 needs plan 03's share (landed).
//!
//! Plan: `brain-steward-ip plans/day-sheet/EXECUTION_PROMPT_DAY_SHEET_2026-12-12.md` §3.

use axum::{body::Body, http::Request, http::StatusCode};
use brain_server::pool::SqliteConnectionManager;
use brain_server::server::router::app;
use brain_server::server::router::auth::JwtMiddlewareState;
use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};
use std::sync::Arc;
use tower::ServiceExt;

const ISSUER: &str = "https://brain.matrix/";
const AUDIENCE: &str = "brain-server";

struct DrillServer {
    dir: tempfile::TempDir,
    state: Arc<brain_server::AppState>,
    priv_key: rsa::PrivateKey,
}

fn build_server() -> DrillServer {
    // The wildcard GRANT arm (appeal_pins' precedent): the admin:*/* scope
    // must satisfy an Admin-on-global gate in the test app.
    static ADMIT_WILDCARD: std::sync::Once = std::sync::Once::new();
    ADMIT_WILDCARD.call_once(|| unsafe { std::env::set_var("BRAIN_ALLOW_WILDCARD_GRANT", "1") });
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
    DrillServer {
        dir,
        state,
        priv_key,
    }
}

fn mint(srv: &DrillServer, jti: &str, sub: &str, scopes: &[&str], roles: &[&str]) -> String {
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
    srv: &DrillServer,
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

fn rt<T>(fut: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(fut)
}

const DAY: &str = "2026-12-14";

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

/// Drill 1 — A real day: eight entries of mixed kinds, three with minutes
/// and five without. The sheet's totals are the sum of the three; the
/// by-kind counts are right; "no time recorded" only when NO entry has
/// minutes (the sheet's minutes field is null there).
#[test]
#[ignore = "drill: run explicitly with --ignored --nocapture"]
fn drill_1_a_real_day() {
    let srv = build_server();
    let p = mint(
        &srv,
        "d1",
        "person-one",
        &["read:global/*", "write:global/*"],
        &[],
    );
    let entries = [
        (
            "ticket",
            "Password reset for a locked account",
            "acme",
            Some(45),
        ),
        (
            "ticket",
            "Printer queue unclogged on floor 3",
            "acme",
            Some(25),
        ),
        ("ticket", "VPN certificate renewed", "acme", None),
        (
            "call",
            "Called the user back about the reset",
            "acme",
            Some(15),
        ),
        ("call", "Escalation call with the vendor", "acme", None),
        ("chat", "Answered the support channel", "acme", None),
        ("email", "Wrote the incident summary", "acme", None),
        ("meeting", "Standup", "acme", None),
    ];
    for (kind, text, client, minutes) in entries {
        let mut body =
            serde_json::json!({ "day": DAY, "kind": kind, "text": text, "client": client });
        if let Some(m) = minutes {
            body["minutes"] = serde_json::json!(m);
        }
        let (st, b) = rt(send(
            &srv,
            Some(&p),
            "POST",
            "/work/entries",
            &body.to_string(),
        ));
        assert_eq!(st, StatusCode::CREATED, "{b}");
    }
    let (_, body) = rt(send(
        &srv,
        Some(&p),
        "GET",
        &format!("/work/day-sheet?day={DAY}"),
        "",
    ));
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    println!("DRILL1 sheet: {v:#}");
    assert_eq!(v["totals"]["entries"], 8);
    assert_eq!(
        v["totals"]["minutes"], 85,
        "the sum of the three (45+25+15)"
    );
    assert_eq!(v["totals"]["by_kind"]["ticket"], 3);
    assert_eq!(v["totals"]["by_kind"]["call"], 2);
    assert_eq!(v["totals"]["by_kind"]["chat"], 1);
    assert_eq!(v["totals"]["by_kind"]["email"], 1);
    assert_eq!(v["totals"]["by_kind"]["meeting"], 1);
    // And the share line says "recorded" with the minutes.
    let (_, s) = rt(send(
        &srv,
        Some(&p),
        "POST",
        "/work/day-sheet/share",
        &r#"{"format":"markdown"}"#
            .replace(r#"{"format""#, &format!(r#"{{"day":"{DAY}","format""#)),
    ));
    println!(
        "DRILL1 share:\n{}",
        serde_json::from_str::<serde_json::Value>(&s).expect("s")["text"]
    );
    assert!(
        s.contains("1 h 25 min recorded"),
        "the renderer's h/min shape: {s}"
    );

    // The no-time day: a fresh day with entries but no minutes.
    for i in 0..2 {
        let b = serde_json::json!({"day":"2026-12-15","kind":"task","text":format!("task {i}"),"client":"acme"}).to_string();
        rt(send(&srv, Some(&p), "POST", "/work/entries", &b));
    }
    let (_, body) = rt(send(
        &srv,
        Some(&p),
        "GET",
        "/work/day-sheet?day=2026-12-15",
        "",
    ));
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    assert!(v["totals"]["minutes"].is_null(), "null, never 0: {v}");
    let (_, s) = rt(send(
        &srv,
        Some(&p),
        "POST",
        "/work/day-sheet/share",
        r#"{"day":"2026-12-15","format":"markdown"}"#,
    ));
    assert!(s.contains("no time recorded"), "{s}");
    println!("DRILL1 PASS: totals sum, by-kind counts, null-not-zero, 'no time recorded'");
}

/// Drill 2 — A target reached and one missed: a count target of 5 with six
/// matching entries (`reached: true`, `current: 5` — capped); a flag target
/// never checked in (`reached: false`).
#[test]
#[ignore = "drill: run explicitly with --ignored --nocapture"]
fn drill_2_a_target_reached_and_one_missed() {
    let srv = build_server();
    let p = mint(
        &srv,
        "d2",
        "person-two",
        &["read:global/*", "write:global/*"],
        &[],
    );
    let (_, body) = rt(send(
        &srv,
        Some(&p),
        "POST",
        "/work/targets",
        &format!(
            r#"{{"kind":"count","label":"Handle 20 tickets","due_day":"{}","count_target":5,"entry_kind":"ticket","entry_client":"acme"}}"#,
            day(4)
        ),
    ));
    assert!(body.contains("\"id\""), "{body}");
    for i in 0..6 {
        let b = serde_json::json!({"day":day(1),"kind":"ticket","text":format!("ticket {i}"),"client":"acme"}).to_string();
        rt(send(&srv, Some(&p), "POST", "/work/entries", &b));
    }
    rt(send(
        &srv,
        Some(&p),
        "POST",
        "/work/targets",
        &format!(
            r#"{{"kind":"flag","label":"Clear the escalation queue","due_day":"{}"}}"#,
            day(4)
        ),
    ));
    let (_, body) = rt(send(&srv, Some(&p), "GET", "/work/targets", ""));
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    println!("DRILL2 targets: {v:#}");
    let count = v["targets"]
        .as_array()
        .expect("t")
        .iter()
        .find(|t| t["kind"] == "count")
        .expect("count");
    let flag = v["targets"]
        .as_array()
        .expect("t")
        .iter()
        .find(|t| t["kind"] == "flag")
        .expect("flag");
    assert_eq!(count["progress"]["current"], 5, "capped at the target");
    assert_eq!(count["progress"]["reached"], true);
    assert_eq!(flag["progress"]["reached"], false);
    assert_eq!(flag["progress"]["measured_from"], "checkin");
    println!("DRILL2 PASS: reached+capped, missed-flag reads false until checked in");
}

/// Drill 3 — Erasure end to end: three entries naming an invented customer
/// (`Ada Example`, `ada@example.invalid`), one target labeled with her, run
/// `POST /dsar` for the subject, then grep the RAW BYTES of the DB, the WAL
/// and a fresh backup for the canary. Absent everywhere.
#[test]
#[ignore = "drill: run explicitly with --ignored --nocapture"]
fn drill_3_erasure_end_to_end() {
    let srv = build_server();
    let p = mint(
        &srv,
        "d3",
        "person-three",
        &["read:global/*", "write:global/*"],
        &[],
    );
    let subject = "Ada Example <ada@example.invalid>";
    let canary = "drill3-canary-4471";
    // The deployment that promises byte absence binds a strict profile —
    // the sweep pin's setup, mirrored here BEFORE anything is seeded, so
    // the DSAR route's own strict arm (secure_delete + checkpoint) runs.
    {
        let conn = srv.state.pool.get().expect("conn");
        let strict = brain_server::profile::presets()
            .into_iter()
            .find(|pr| pr.pii_strict())
            .expect("a strict preset exists");
        brain_server::profile::upsert(&conn, &strict).expect("upsert");
        brain_server::profile::bind(&conn, "global", Some(&strict.name)).expect("bind");
    }
    for i in 0..3 {
        let b = serde_json::json!({
            "day": DAY, "kind": "ticket",
            "text": format!("{subject} sent request {i}; token {canary}"),
            "client": "acme", "ref": format!("ADA-{i}"),
        })
        .to_string();
        rt(send(&srv, Some(&p), "POST", "/work/entries", &b));
    }
    rt(send(
        &srv,
        Some(&p),
        "POST",
        "/work/targets",
        &serde_json::json!({
            "kind":"flag","label":format!("Close {subject}'s escalation {canary}"),
            "due_day":day(4)
        })
        .to_string(),
    ));
    // The erasure: the real DSAR route for the subject.
    let admin = mint(
        &srv,
        "d3-admin",
        "dpo-three",
        &["admin:*/*"],
        &["admin", "dpo"],
    );
    let (st, body) = rt(send(
        &srv,
        Some(&admin),
        "POST",
        "/dsar",
        r#"{"subject":"Ada Example","action":"purge"}"#,
    ));
    assert!(st.is_success(), "the DSAR completes: {st} {body}");
    // A strict posture + checkpoint: what the certificate's physical claim
    // needs. The checkpoint the purge ran cleared the WAL; the greps below
    // run on the live store.
    let conn = srv.state.pool.get().expect("conn");
    let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    let db_bytes = std::fs::read(srv.dir.path().join("brain.db")).expect("db bytes");
    let wal_bytes = std::fs::read(srv.dir.path().join("brain.db-wal")).unwrap_or_default();
    let backup_path = srv.dir.path().join("drill3-backup.db");
    brain_server::backup::vacuum_into(&conn, &backup_path).expect("backup");
    let backup_bytes = std::fs::read(&backup_path).expect("backup bytes");
    for (what, bytes) in [
        ("the db", db_bytes),
        ("the wal", wal_bytes),
        ("the fresh backup", backup_bytes),
    ] {
        assert!(
            !bytes.windows(canary.len()).any(|w| w == canary.as_bytes()),
            "{what} carries the canary"
        );
        assert!(
            !bytes
                .windows(subject.len())
                .any(|w| w == subject.as_bytes()),
            "{what} carries the subject"
        );
    }
    println!("DRILL3 PASS: absent from the db, the wal, and the fresh backup");
}

/// Drill 4 — A share leaves nothing sensitive: an entry with an email, a
/// phone and a spaced card; the share redacts all three and carries no
/// `ref` text.
#[test]
#[ignore = "drill: run explicitly with --ignored --nocapture"]
fn drill_4_a_share_leaves_nothing_sensitive() {
    let srv = build_server();
    let p = mint(
        &srv,
        "d4",
        "person-four",
        &["read:global/*", "write:global/*"],
        &[],
    );
    let b = serde_json::json!({
        "day": DAY, "kind": "email",
        "text": "receipt sent to sam@example.invalid; charged card 4111 1111 1111 1111; call back on 555 123 4567",
        "client": "acme", "ref": "INC-INTERNAL-99",
    }).to_string();
    rt(send(&srv, Some(&p), "POST", "/work/entries", &b));
    let (st, body) = rt(send(
        &srv,
        Some(&p),
        "POST",
        "/work/day-sheet/share",
        r#"{"day":"2026-12-14","format":"markdown"}"#,
    ));
    assert_eq!(st, StatusCode::OK, "{body}");
    println!(
        "DRILL4 share:\n{}",
        serde_json::from_str::<serde_json::Value>(&body).expect("s")["text"]
    );
    for leak in [
        "sam@example.invalid",
        "4111",
        "555 123 4567",
        "INC-INTERNAL-99",
    ] {
        assert!(!body.contains(leak), "{leak} left the sheet: {body}");
    }
    for placeholder in ["[redacted:email]", "[redacted:card]", "[redacted:phone]"] {
        assert!(body.contains(placeholder), "{placeholder} missing: {body}");
    }
    assert!(body.contains("acme"), "the client label is kept: {body}");
    println!("DRILL4 PASS: all three classes redacted, the ref dropped, the label kept");
}

/// Drill 5 — The owner fence: two principals; each sees only its own
/// entries and targets; a foreign id is a 404 byte-identical to an unknown
/// one.
#[test]
#[ignore = "drill: run explicitly with --ignored --nocapture"]
fn drill_5_the_owner_fence() {
    let srv = build_server();
    let a = mint(
        &srv,
        "d5a",
        "owner-a",
        &["read:global/*", "write:global/*"],
        &[],
    );
    let b = mint(
        &srv,
        "d5b",
        "owner-b",
        &["read:global/*", "write:global/*"],
        &[],
    );
    let b1 = serde_json::json!({"day":DAY,"kind":"ticket","text":"A's entry","client":"acme"})
        .to_string();
    let (st, body) = rt(send(&srv, Some(&a), "POST", "/work/entries", &b1));
    assert_eq!(st, StatusCode::CREATED, "{body}");
    let entry_id = serde_json::from_str::<serde_json::Value>(&body).expect("j")["id"]
        .as_i64()
        .unwrap();
    let (_, body) = rt(send(
        &srv,
        Some(&a),
        "POST",
        "/work/targets",
        &format!(
            r#"{{"kind":"flag","label":"A's target","due_day":"{}"}}"#,
            day(4)
        ),
    ));
    let target_id = serde_json::from_str::<serde_json::Value>(&body).expect("j")["id"]
        .as_i64()
        .unwrap();

    // B's views are empty.
    let (_, body) = rt(send(
        &srv,
        Some(&b),
        "GET",
        &format!("/work/day-sheet?day={DAY}"),
        "",
    ));
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("j");
    assert_eq!(
        v["entries"].as_array().map(Vec::len),
        Some(0),
        "B sees no entries: {v}"
    );
    assert_eq!(
        v["targets"].as_array().map(Vec::len),
        Some(0),
        "B sees no targets: {v}"
    );
    let (_, body) = rt(send(&srv, Some(&b), "GET", "/work/targets", ""));
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("j");
    assert_eq!(v["targets"].as_array().map(Vec::len), Some(0));

    // B's mutations on A's ids are the unknown-shaped 404, byte-identical.
    let (s1, b1) = rt(send(
        &srv,
        Some(&b),
        "PATCH",
        &format!("/work/entries/{entry_id}"),
        r#"{"text":"x"}"#,
    ));
    let (s2, b2) = rt(send(
        &srv,
        Some(&b),
        "PATCH",
        "/work/entries/999999999",
        r#"{"text":"x"}"#,
    ));
    assert_eq!(s1, StatusCode::NOT_FOUND);
    assert_eq!(s2, StatusCode::NOT_FOUND);
    assert_eq!(b1, b2, "entries: foreign and unknown byte-identical");
    let (s1, b1) = rt(send(
        &srv,
        Some(&b),
        "DELETE",
        &format!("/work/targets/{target_id}"),
        "",
    ));
    let (s2, b2) = rt(send(
        &srv,
        Some(&b),
        "DELETE",
        "/work/targets/999999999",
        "",
    ));
    assert_eq!(s1, StatusCode::NOT_FOUND);
    assert_eq!(s2, StatusCode::NOT_FOUND);
    assert_eq!(b1, b2, "targets: foreign and unknown byte-identical");
    println!("DRILL5 PASS: the fence holds on the sheet, the targets, and every by-id mutation");
}

/// Falsifier §4.6, live: correct one of three matching entries to another
/// kind; `current` drops to 2 on the next read (no cached value survives).
/// (The pin `progress_follows_a_corrected_entry` holds this; the drill runs
/// it through the wire with printed observations.)
#[test]
#[ignore = "falsifier: run explicitly with --ignored --nocapture"]
fn falsifier_6_progress_follows_a_correction() {
    let srv = build_server();
    let p = mint(
        &srv,
        "f6",
        "person-six",
        &["read:global/*", "write:global/*"],
        &[],
    );
    rt(send(
        &srv,
        Some(&p),
        "POST",
        "/work/targets",
        &format!(
            r#"{{"kind":"count","label":"Three tickets","due_day":"{}","count_target":3,"entry_kind":"ticket"}}"#,
            day(4)
        ),
    ));
    for i in 0..3 {
        let b =
            serde_json::json!({"day":day(1),"kind":"ticket","text":format!("t{i}"),"client":"acme"})
                .to_string();
        rt(send(&srv, Some(&p), "POST", "/work/entries", &b));
    }
    let (_, body) = rt(send(&srv, Some(&p), "GET", "/work/targets", ""));
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("j");
    println!(
        "FALSIFIER6 before correction: current = {}",
        v["targets"][0]["progress"]["current"]
    );
    assert_eq!(v["targets"][0]["progress"]["current"], 3);
    let (_, eb) = rt(send(
        &srv,
        Some(&p),
        "GET",
        &format!("/work/entries?day={}", day(1)),
        "",
    ));
    let eid = serde_json::from_str::<serde_json::Value>(&eb).expect("j")["entries"][0]["id"]
        .as_i64()
        .unwrap();
    rt(send(
        &srv,
        Some(&p),
        "PATCH",
        &format!("/work/entries/{eid}"),
        r#"{"kind":"call"}"#,
    ));
    let (_, body) = rt(send(&srv, Some(&p), "GET", "/work/targets", ""));
    let v = serde_json::from_str::<serde_json::Value>(&body).expect("j");
    println!(
        "FALSIFIER6 after correction:  current = {}",
        v["targets"][0]["progress"]["current"]
    );
    assert_eq!(
        v["targets"][0]["progress"]["current"], 2,
        "no cache survives"
    );
    println!("FALSIFIER6 PASS: the correction is live on the next read");
}
