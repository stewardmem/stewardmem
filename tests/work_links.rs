//! DS-05 pins (plan 05 §7): capture links, written against the wire the
//! handlers already serve. Every fixture is an invented person (`alice`,
//! `bob`) and an invented label (`acme`); no real person, no client name.
//!
//! The contract each pin states is plan 05's
//! (`brain-steward-ip plans/day-sheet/05_CAPTURE_LINKS_2026-12-12.md` §7):
//!
//! - `an_unknown_link_key_is_refused_by_name` — the closed link schema
//! - `a_link_to_another_owners_chat_is_refused` — the owner fence at filing
//! - `a_link_to_an_unknown_chat_is_refused` — the existence arm
//! - `a_link_to_an_unreadable_case_is_refused` — case links wait for the
//!   connector (the decision record's default); the refusal is BY NAME
//! - `a_linked_entry_reads_back_with_its_title_and_resolved_true` — the
//!   read resolution (entries page AND the sheet)
//! - `an_erased_link_target_reads_as_removed` — the §4 erasure interaction
//! - `a_session_key_carries_no_subject_text` — the stored link_json is the
//!   random identifier only, after a subject erasure
//! - `the_kernel_never_creates_an_entry_on_its_own` — the structural scan
//!   (falsifier §4.11's red: a second production caller reds this)
//! - `the_source_is_linked_when_a_link_is_present` — the CHECK's vocabulary
//! - `a_patch_can_clear_the_link` — the correction surface

use axum::{body::Body, http::Request, http::StatusCode};
use brain_server::pool::SqliteConnectionManager;
use brain_server::server::router::app;
use brain_server::server::router::auth::JwtMiddlewareState;
use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};
use std::sync::Arc;
use tower::ServiceExt;

const ISSUER: &str = "https://brain.matrix/";
const AUDIENCE: &str = "brain-server";
const DAY: &str = "2026-12-14";

struct TestServer {
    dir: tempfile::TempDir,
    state: Arc<brain_server::AppState>,
    priv_key: rsa::PrivateKey,
}

fn build_server() -> TestServer {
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
    TestServer {
        dir,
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

fn rt<T>(fut: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(fut)
}

/// One chat turn as alice, so a real session row exists to link to (the
/// lazy law: a turn names the key; the store's row is the link's target).
async fn have_chat_session(srv: &TestServer, owner: &str, key: &str, first_message: &str) {
    // The drill needs a REAL session row, so the store's own lazy create
    // runs the way the kernel runs it: `persist_turn_pair` on the test's
    // pool connection (the handler path would need the AFM bridge).
    let conn = srv.state.pool.get().expect("conn");
    let mut conn = conn;
    brain_server::service::chat_sessions::persist_turn_pair(
        &mut conn,
        key,
        owner,
        first_message,
        "the stored answer of record",
        None,
        None,
        None,
        1_766_000_000,
    )
    .expect("seed the session pair");
}

/// File one entry as `token`; returns (status, body, id-when-201).
async fn file_entry(
    srv: &TestServer,
    token: &str,
    body: serde_json::Value,
) -> (StatusCode, String, Option<i64>) {
    let (status, body) = send(srv, Some(token), "POST", "/work/entries", &body.to_string()).await;
    let id = if status == StatusCode::CREATED {
        serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v["id"].as_i64())
    } else {
        None
    };
    (status, body, id)
}

fn entry_body(link: Option<serde_json::Value>) -> serde_json::Value {
    let mut v = serde_json::json!({
        "day": DAY,
        "kind": "chat",
        "text": "Answered the support channel",
        "client": "acme",
    });
    if let Some(link) = link {
        v["link"] = link;
    }
    v
}

/// The closed link schema: an unknown key is refused BY NAME
/// (`work_entry_link_invalid`), before the store opens.
#[test]
fn an_unknown_link_key_is_refused_by_name() {
    let srv = build_server();
    let alice = mint(
        &srv,
        "wl-a",
        "alice",
        &["read:global/*", "write:global/*"],
        &[],
    );
    let link = serde_json::json!({ "type": "chat", "session_key": "s-abc12345", "extra": 1 });
    let (status, body, _) = rt(file_entry(&srv, &alice, entry_body(Some(link))));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("work_entry_link_invalid"), "{body}");
}

/// The owner fence AT FILING: bob's session key in alice's entry is refused
/// — a link is a shortcut for filing ONE'S OWN work, never a way to reach
/// another person's transcript.
#[test]
fn a_link_to_another_owners_chat_is_refused() {
    let srv = build_server();
    let alice = mint(
        &srv,
        "wl-a2",
        "alice",
        &["read:global/*", "write:global/*"],
        &[],
    );
    rt(have_chat_session(
        &srv,
        "bob",
        "s-bobsession01",
        "Bob's own question",
    ));
    let link = serde_json::json!({ "type": "chat", "session_key": "s-bobsession01" });
    let (status, body, _) = rt(file_entry(&srv, &alice, entry_body(Some(link))));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("work_entry_link_invalid"), "{body}");
}

/// The existence arm: an unknown session key is the same refusal by name.
#[test]
fn a_link_to_an_unknown_chat_is_refused() {
    let srv = build_server();
    let alice = mint(
        &srv,
        "wl-a3",
        "alice",
        &["read:global/*", "write:global/*"],
        &[],
    );
    let link = serde_json::json!({ "type": "chat", "session_key": "s-nothere999" });
    let (status, body, _) = rt(file_entry(&srv, &alice, entry_body(Some(link))));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("work_entry_link_invalid"), "{body}");
}

/// Case links wait for the connector work (the decision record's default):
/// the refusal is BY NAME and names the posture, for every filer.
#[test]
fn a_link_to_an_unreadable_case_is_refused() {
    let srv = build_server();
    let alice = mint(
        &srv,
        "wl-a4",
        "alice",
        &["read:global/*", "write:global/*"],
        &[],
    );
    let link = serde_json::json!({ "type": "case", "run_id": 1837 });
    let (status, body, _) = rt(file_entry(&srv, &alice, entry_body(Some(link))));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("work_entry_link_invalid"), "{body}");
}

/// The read resolution: a linked entry reads back with its title and
/// `resolved: true` — on the entries page AND folded into the sheet.
#[test]
fn a_linked_entry_reads_back_with_its_title_and_resolved_true() {
    let srv = build_server();
    let alice = mint(
        &srv,
        "wl-a5",
        "alice",
        &["read:global/*", "write:global/*"],
        &[],
    );
    rt(have_chat_session(
        &srv,
        "alice",
        "s-alicesess001",
        "What is the gate law?",
    ));
    let link = serde_json::json!({ "type": "chat", "session_key": "s-alicesess001" });
    let (status, body, id) = rt(file_entry(&srv, &alice, entry_body(Some(link))));
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let row = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    // The create response carries the link resolved.
    assert_eq!(row["link"]["type"], "chat");
    assert_eq!(row["link"]["resolved"], true);
    assert_eq!(row["source"], "linked", "the CHECK's second vocabulary");
    // The entries page resolves it.
    let (_, body) = rt(send(&srv, Some(&alice), "GET", "/work/entries", ""));
    let page = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    let entry = page["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .find(|e| e["id"].as_i64() == id)
        .expect("the filed entry");
    assert_eq!(entry["link"]["resolved"], true);
    assert_eq!(entry["link"]["title"], "What is the gate law?");
    // And the sheet folds it.
    let (_, body) = rt(send(
        &srv,
        Some(&alice),
        "GET",
        &format!("/work/day-sheet?day={DAY}"),
        "",
    ));
    let sheet = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    assert_eq!(sheet["entries"][0]["link"]["resolved"], true);
    assert_eq!(
        sheet["entries"][0]["link"]["title"],
        "What is the gate law?"
    );
}

/// The §4 erasure interaction: erasing the linked session does NOT erase
/// the entry; the sheet renders with the link `resolved: false` — the
/// entry is still the person's true statement that they handled something.
#[test]
fn an_erased_link_target_reads_as_removed() {
    let srv = build_server();
    let alice = mint(
        &srv,
        "wl-a6",
        "alice",
        &["read:global/*", "write:global/*"],
        &[],
    );
    rt(have_chat_session(
        &srv,
        "alice",
        "s-doomedsess01",
        "The doomed question",
    ));
    let link = serde_json::json!({ "type": "chat", "session_key": "s-doomedsess01" });
    let (status, _, id) = rt(file_entry(&srv, &alice, entry_body(Some(link))));
    assert_eq!(status, StatusCode::CREATED);
    // Erase the session (the owner-scoped delete, the chat store's own act).
    let (status, body) = rt(send(
        &srv,
        Some(&alice),
        "DELETE",
        "/chat/sessions/s-doomedsess01",
        "",
    ));
    assert!(status.is_success(), "{body}");
    // The entry SURVIVES and the sheet renders with resolved: false.
    let (_, body) = rt(send(
        &srv,
        Some(&alice),
        "GET",
        &format!("/work/day-sheet?day={DAY}"),
        "",
    ));
    let sheet = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    assert_eq!(
        sheet["entries"].as_array().map(Vec::len),
        Some(1),
        "the entry survives its target: {sheet}"
    );
    assert_eq!(sheet["entries"][0]["id"].as_i64(), id);
    assert_eq!(sheet["entries"][0]["link"]["resolved"], false, "{sheet}");
    assert!(
        sheet["entries"][0]["link"]["title"].is_null(),
        "an unresolved link carries no title: {sheet}"
    );
}

/// The §4 privacy arm: after the session's erasure, the stored `link_json`
/// is the random identifier only — no subject canary in the raw bytes.
#[test]
fn a_session_key_carries_no_subject_text() {
    let srv = build_server();
    // Byte absence needs the strict posture (drill 3's law: secure_delete +
    // the checkpoint are what make the raw-byte grep mean something).
    {
        let conn = srv.state.pool.get().expect("conn");
        let strict = brain_server::profile::presets()
            .into_iter()
            .find(|pr| pr.pii_strict())
            .expect("a strict preset exists");
        brain_server::profile::upsert(&conn, &strict).expect("upsert");
        brain_server::profile::bind(&conn, "global", Some(&strict.name)).expect("bind");
    }
    let alice = mint(
        &srv,
        "wl-a7",
        "alice",
        &["read:global/*", "write:global/*"],
        &[],
    );
    let canary = "wl-canary-9541";
    let subject = "Ada Example <ada@example.invalid>";
    rt(have_chat_session(
        &srv,
        "alice",
        "s-canarysess001",
        &format!("{subject} asked {canary}"),
    ));
    let link = serde_json::json!({ "type": "chat", "session_key": "s-canarysess001" });
    let mut body = entry_body(Some(link));
    // The entry text itself names the subject, so the subject sweep takes
    // the ENTRY too — this pin is about the LINK specifically. Keep the
    // entry text clean so ONLY the session erasure runs.
    body["text"] = serde_json::json!("Answered the support channel");
    let (status, _, _) = rt(file_entry(&srv, &alice, body));
    assert_eq!(status, StatusCode::CREATED);
    // The subject erasure takes the session (its first turn names her).
    let admin = mint(
        &srv,
        "wl-admin",
        "dpo-links",
        &["admin:*/*"],
        &["admin", "dpo"],
    );
    let (status, body) = rt(send(
        &srv,
        Some(&admin),
        "POST",
        "/dsar",
        &format!(r#"{{"subject":"{subject}","action":"purge"}}"#),
    ));
    assert!(status.is_success(), "{body}");
    // The stored link_json is the identifier only: the raw DB bytes carry
    // neither the subject nor the canary — the session key is random hex.
    let conn = srv.state.pool.get().expect("conn");
    let stored: Option<String> = conn
        .query_row(
            "SELECT link_json FROM work_entries WHERE day = ?1",
            rusqlite::params![DAY],
            |r| r.get(0),
        )
        .expect("the entry's link_json");
    let stored = stored.expect("the entry kept its link");
    assert!(stored.contains("s-canarysess001"), "{stored}");
    assert!(
        !stored.contains(canary),
        "the canary rode the link: {stored}"
    );
    assert!(
        !stored.contains(subject),
        "the subject rode the link: {stored}"
    );
    // And the whole-store byte check: the session erasure swept the turns,
    // and the strict posture's secure_delete + checkpoint make the raw
    // bytes honest (the DSAR route's own strict arm ran with the purge).
    let conn = srv.state.pool.get().expect("conn");
    let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    let db_bytes = std::fs::read(srv.dir.path().join("brain.db")).expect("db bytes");
    assert!(
        !db_bytes
            .windows(canary.len())
            .any(|w| w == canary.as_bytes()),
        "the canary survived the session erasure somewhere in the db"
    );
}

/// THE STRUCTURAL PIN (falsifier §4.11): `insert_entry` has EXACTLY ONE
/// production caller — the create handler. A second caller (an automatic
/// capture path) reds this by name: the kernel never creates an entry on
/// its own; the person files every entry, and a link is a shortcut for
/// filing one, not a substitute for the act.
#[test]
fn the_kernel_never_creates_an_entry_on_its_own() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut callers: Vec<String> = Vec::new();
    let mut stack = vec![manifest.join("src")];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("read_dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let name = path.to_string_lossy().to_string();
            if !name.ends_with(".rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("read");
            for (line_no, line) in source.lines().enumerate() {
                if line.contains("insert_entry") && !line.contains("pub fn insert_entry") {
                    callers.push(format!(
                        "{}:{}",
                        name.replace(manifest.to_str().unwrap(), ""),
                        line_no + 1
                    ));
                }
            }
        }
    }
    // The definition line's doc mentions and the handler's one call are the
    // ONLY production hits; the caller list is exactly the handler's.
    assert_eq!(
        callers.len(),
        1,
        "insert_entry has {} production call sites — the kernel never creates an entry on its own; a second caller is an automatic-capture path and is refused by this pin: {:?}",
        callers.len(),
        callers
    );
    assert!(
        callers[0].contains("handlers/work_entries.rs"),
        "the ONE caller is the create handler: {:?}",
        callers
    );
}

/// `source` becomes `linked` when a link is present, and reverts to
/// `manual` when the link is cleared — the CHECK's closed vocabulary, kept
/// honest across the entry's whole life.
#[test]
fn the_source_is_linked_when_a_link_is_present() {
    let srv = build_server();
    let alice = mint(
        &srv,
        "wl-a8",
        "alice",
        &["read:global/*", "write:global/*"],
        &[],
    );
    rt(have_chat_session(
        &srv,
        "alice",
        "s-sourcecheck1",
        "The source question",
    ));
    let link = serde_json::json!({ "type": "chat", "session_key": "s-sourcecheck1" });
    let (status, body, id) = rt(file_entry(&srv, &alice, entry_body(Some(link))));
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let row = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    assert_eq!(row["source"], "linked");
    // Clearing the link reverts the source.
    let path = format!("/work/entries/{}", id.expect("201 carried the id"));
    let (status, body) = rt(send(
        &srv,
        Some(&alice),
        "PATCH",
        &path,
        r#"{"link": null}"#,
    ));
    assert_eq!(status, StatusCode::OK, "{body}");
    let row = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    assert!(
        row["link"].is_null(),
        "the cleared link reads as absent: {row}"
    );
    assert_eq!(
        row["source"], "manual",
        "the entry is unlinked again: {row}"
    );
}

/// The correction surface: PATCH can SET a link on an unlinked entry.
#[test]
fn a_patch_can_clear_the_link() {
    let srv = build_server();
    let alice = mint(
        &srv,
        "wl-a9",
        "alice",
        &["read:global/*", "write:global/*"],
        &[],
    );
    rt(have_chat_session(
        &srv,
        "alice",
        "s-patchlink01",
        "The patch question",
    ));
    let (status, body, id) = rt(file_entry(&srv, &alice, entry_body(None)));
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let row = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    assert!(row["link"].is_null(), "an unlinked entry reads null: {row}");
    let path = format!("/work/entries/{}", id.expect("201 carried the id"));
    let link = serde_json::json!({ "link": { "type": "chat", "session_key": "s-patchlink01" } });
    let (status, body) = rt(send(&srv, Some(&alice), "PATCH", &path, &link.to_string()));
    assert_eq!(status, StatusCode::OK, "{body}");
    let row = serde_json::from_str::<serde_json::Value>(&body).expect("json");
    assert_eq!(row["link"]["type"], "chat");
    assert_eq!(row["link"]["resolved"], true);
    assert_eq!(row["source"], "linked");
}
