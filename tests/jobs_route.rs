use std::sync::Arc;
use std::time::Duration;

use axum::{body::Body, http::Request, http::StatusCode};
use brain_server::pool::SqliteConnectionManager;
use brain_server::server::router::app;
use brain_server::server::router::auth::JwtMiddlewareState;
use brain_server::service::jobs::{self, JobKind, JobSource};
use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};
use serde_json::{Value, json};
use tokio_stream::StreamExt;
use tower::ServiceExt;

const ISSUER: &str = "https://brain.matrix/";
const AUDIENCE: &str = "brain-server";

struct TestServer {
    _dir: tempfile::TempDir,
    state: Arc<brain_server::AppState>,
    priv_key: rsa::PrivateKey,
}

fn build_server() -> TestServer {
    serve(Arc::new(
        brain_server::embed::StaticEmbedder::new(brain_server::config::MODEL_ID).expect("model"),
    ))
}

fn serve(model: Arc<dyn brain_server::embed::Embedder>) -> TestServer {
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

async fn ask(
    srv: &TestServer,
    token: Option<&str>,
    method: &str,
    path: &str,
    body: &str,
) -> axum::response::Response {
    let method = axum::http::Method::from_bytes(method.as_bytes()).unwrap();
    let mut builder = Request::builder().method(method).uri(path);
    if !body.is_empty() {
        builder = builder.header("content-type", "application/json");
    }
    if let Some(t) = token {
        builder = builder.header("authorization", format!("Bearer {t}"));
    }
    let req = builder.body(Body::from(body.to_owned())).unwrap();
    app(srv.state.clone()).oneshot(req).await.expect("oneshot")
}

async fn send(
    srv: &TestServer,
    token: Option<&str>,
    method: &str,
    path: &str,
    body: &str,
) -> (StatusCode, String) {
    let resp = ask(srv, token, method, path, body).await;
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

fn admin_token(srv: &TestServer) -> String {
    mint(
        srv,
        "admin-jti",
        "admin",
        &["read:global/*", "write:global/*", "admin:global/*"],
        &[],
    )
}

async fn call(
    srv: &TestServer,
    token: &str,
    method: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Value) {
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let (status, text) = send(srv, Some(token), method, path, &body).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

fn code(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap_or_default()
}

async fn start(srv: &TestServer, token: &str, kind: &str) -> String {
    let (status, body) = call(srv, token, "POST", "/jobs", json!({ "kind": kind })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    body["id"].as_str().expect("id").to_owned()
}

const ROUTES: [(&str, &str, &str); 6] = [
    ("GET", "/jobs", "Read"),
    ("POST", "/jobs", "Write"),
    ("GET", "/jobs/{id}", "Read"),
    ("PATCH", "/jobs/{id}", "Write"),
    ("POST", "/jobs/{id}/cancel", "Write"),
    ("GET", "/jobs/events", "Read"),
];

#[tokio::test]
async fn every_route_is_in_the_ledger_and_refuses_a_caller_without_a_bearer() {
    use brain_server::server::router::route_guards::{AUTHZ_GATES, OPENAPI_ROUTES};
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    for (method, path, action) in ROUTES {
        assert!(AUTHZ_GATES.contains(&(path, action)), "{path} {action}");
        assert!(OPENAPI_ROUTES.contains(&path), "{path}");
        let concrete = path.replace("{id}", "x");
        let (status, _) = send(&srv, None, method, &concrete, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        let answered = ask(&srv, Some(&ada), method, &concrete, "").await;
        assert!(
            answered.headers().contains_key("content-type"),
            "{method} {path} is not routed: {}",
            answered.status()
        );
    }
}

#[tokio::test]
async fn a_caller_reports_its_own_job_from_start_to_end() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let id = start(&srv, &ada, "import").await;
    let path = format!("/jobs/{id}");
    let (status, job) = call(
        &srv,
        &ada,
        "PATCH",
        &path,
        json!({ "phase": "reading", "done": 2, "total": 9, "message": "notes" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{job}");
    assert_eq!(job["state"], "running", "{job}");
    assert_eq!(job["kind"], "import", "{job}");
    assert!(job.get("owner").is_none(), "{job}");
    let (status, job) = call(
        &srv,
        &ada,
        "PATCH",
        &path,
        json!({ "state": "failed", "phase": "reading", "done": 5, "total": 9, "error": "disk" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{job}");
    assert_eq!((&job["state"], &job["done"]), (&json!("failed"), &json!(5)));
    assert_eq!(job["error"], "disk", "{job}");
    let (_, read) = call(&srv, &ada, "GET", &path, Value::Null).await;
    assert_eq!(read, job);
    let (_, list) = call(&srv, &ada, "GET", "/jobs?limit=1", Value::Null).await;
    assert_eq!(list, json!({ "jobs": [job] }));
}

#[tokio::test]
async fn every_refusal_reaches_the_wire_by_name() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let id = start(&srv, &ada, "mirror").await;
    let path = format!("/jobs/{id}");
    for (body, name) in [
        (json!({ "done": -1 }), "job_progress_non_monotonic"),
        (json!({ "phase": "p".repeat(65) }), "job_phase_too_long"),
        (
            json!({ "message": "m".repeat(241) }),
            "job_message_too_long",
        ),
        (json!({ "owner": "bob" }), "job_report_invalid"),
    ] {
        let (status, refused) = call(&srv, &ada, "PATCH", &path, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert_eq!(code(&refused), name, "{refused}");
    }
    for kind in ["coding", "backup"] {
        let (status, refused) = call(&srv, &ada, "POST", "/jobs", json!({ "kind": kind })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert_eq!(code(&refused), "job_kind_invalid", "{refused}");
    }
    let surface = json!({ "kind": "import", "source": "surface" });
    let (status, refused) = call(&srv, &ada, "POST", "/jobs", surface).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(code(&refused), "job_source_invalid", "{refused}");
    let cancel = format!("{path}/cancel");
    let (status, job) = call(&srv, &ada, "POST", &cancel, Value::Null).await;
    assert_eq!(
        (status, &job["state"]),
        (StatusCode::OK, &json!("cancelled"))
    );
    let (status, refused) = call(&srv, &ada, "POST", &cancel, Value::Null).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(code(&refused), "job_not_cancellable", "{refused}");
    let done = json!({ "state": "completed" });
    let (status, refused) = call(&srv, &ada, "PATCH", &path, done).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(code(&refused), "job_state_invalid", "{refused}");
}

#[tokio::test]
async fn a_read_only_bearer_changes_nothing() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let reader = mint(&srv, "reader-jti", "ada", &["read:global/*"], &[]);
    let id = start(&srv, &ada, "import").await;
    for (method, path, body) in [
        ("POST", "/jobs".to_owned(), json!({ "kind": "import" })),
        ("PATCH", format!("/jobs/{id}"), json!({ "done": 1 })),
        ("POST", format!("/jobs/{id}/cancel"), Value::Null),
    ] {
        let (status, refused) = call(&srv, &reader, method, &path, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {refused}");
    }
    let (_, list) = call(&srv, &reader, "GET", "/jobs", Value::Null).await;
    assert_eq!(list["jobs"][0]["state"], "queued", "{list}");
    assert_eq!(list["jobs"].as_array().map(Vec::len), Some(1), "{list}");
}

#[tokio::test]
async fn another_owners_job_is_unknown_on_every_route() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let bob = person_token(&srv, "bob");
    let id = start(&srv, &ada, "import").await;
    for id in [id.as_str(), "no-such-job"] {
        for (method, path, body) in [
            ("GET", format!("/jobs/{id}"), Value::Null),
            (
                "PATCH",
                format!("/jobs/{id}"),
                json!({ "phase": "reading" }),
            ),
            (
                "PATCH",
                format!("/jobs/{id}"),
                json!({ "state": "completed" }),
            ),
            ("POST", format!("/jobs/{id}/cancel"), Value::Null),
        ] {
            let (status, refused) = call(&srv, &bob, method, &path, body).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}: {refused}");
            assert!(refused.to_string().contains("job_unknown"), "{refused}");
        }
    }
    let (_, list) = call(&srv, &bob, "GET", "/jobs", Value::Null).await;
    assert_eq!(list, json!({ "jobs": [] }));
    let (_, kept) = call(&srv, &ada, "GET", &format!("/jobs/{id}"), Value::Null).await;
    assert_eq!(kept["state"], "queued", "{kept}");
}

#[tokio::test]
async fn stored_text_reaches_the_wire_through_the_read_seam() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let id = start(&srv, &ada, "import").await;
    srv.state
        .pool
        .get()
        .expect("conn")
        .execute(
            "UPDATE jobs SET phase = ?2, message = ?2, error = ?2 WHERE id = ?1",
            (&id, "a\u{200b}b\u{7}c"),
        )
        .expect("plant");
    let (_, job) = call(&srv, &ada, "GET", &format!("/jobs/{id}"), Value::Null).await;
    for field in ["phase", "message", "error"] {
        assert_eq!(job[field], "abc", "{field}: {job}");
    }
}

#[tokio::test]
async fn a_reindex_is_an_admins_and_only_one_runs() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let admin = admin_token(&srv);
    let reindex = json!({ "kind": "reindex" });
    let (status, _) = call(&srv, &ada, "POST", "/jobs", reindex.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let running = jobs::create(
        &srv.state.pool.get().expect("conn"),
        JobKind::Reindex,
        JobSource::Api,
        "admin",
        1,
    )
    .expect("a running reindex");
    let (status, refused) = call(&srv, &admin, "POST", "/jobs", reindex.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(code(&refused), "reindex_already_running", "{refused}");
    let (status, refused) = call(&srv, &admin, "POST", "/reindex", json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error"], "reindex_already_running", "{refused}");
    let path = format!("/jobs/{}", running.id);
    let forged = json!({ "phase": "embedding", "done": 1 });
    let (status, refused) = call(&srv, &admin, "PATCH", &path, forged).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(code(&refused), "job_state_invalid", "{refused}");
    let (status, _) = call(&srv, &admin, "POST", &format!("{path}/cancel"), Value::Null).await;
    assert_eq!(status, StatusCode::OK);

    let (status, answer) = call(&srv, &admin, "POST", "/reindex", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer,
        json!({ "status": "completed", "reembedded": 0, "skipped": 0 })
    );
    let (_, list) = call(&srv, &admin, "GET", "/jobs?limit=1", Value::Null).await;
    assert_eq!(list["jobs"][0]["kind"], "reindex", "{list}");
    assert_eq!(list["jobs"][0]["state"], "completed", "{list}");
}

fn plant_texts(srv: &TestServer, count: usize) {
    let conn = srv.state.pool.get().expect("conn");
    for n in 0..count {
        conn.execute(
            "INSERT INTO knowledge(content, content_hash) VALUES (?1, ?1)",
            [format!("text {n}")],
        )
        .expect("text");
    }
}

#[tokio::test]
async fn a_reindex_that_cannot_write_ends_failed_and_says_why() {
    let srv = build_server();
    let admin = admin_token(&srv);
    plant_texts(&srv, 1);
    srv.state
        .pool
        .get()
        .expect("conn")
        .execute_batch("DROP TABLE vec_knowledge")
        .expect("break the index");
    let (status, answer) = call(&srv, &admin, "POST", "/reindex", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer["error"].is_string(), "{answer}");
    let (_, list) = call(&srv, &admin, "GET", "/jobs", Value::Null).await;
    assert_eq!(list["jobs"][0]["state"], "failed", "{list}");
    assert_eq!(list["jobs"][0]["error"], answer["error"], "{list}");
}

struct HeldEmbedder {
    began: std::sync::mpsc::SyncSender<()>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

impl brain_server::embed::Embedder for HeldEmbedder {
    fn encode(&self, texts: &[&str]) -> Vec<Vec<f32>> {
        if self.began.try_send(()).is_ok() {
            self.release.lock().expect("gate").recv().expect("release");
        }
        vec![vec![0.5; 512]; texts.len()]
    }

    fn model_id(&self) -> &str {
        "test/held"
    }
}

#[tokio::test]
async fn a_cancelled_reindex_stops_at_its_next_report() {
    let (began, has_begun) = std::sync::mpsc::sync_channel(1);
    let (release, held) = std::sync::mpsc::channel();
    let srv = Arc::new(serve(Arc::new(HeldEmbedder {
        began,
        release: std::sync::Mutex::new(held),
    })));
    let admin = admin_token(&srv);
    plant_texts(&srv, 130);
    let run = {
        let (srv, admin) = (Arc::clone(&srv), admin.clone());
        tokio::spawn(async move { call(&srv, &admin, "POST", "/reindex", json!({})).await })
    };
    tokio::task::spawn_blocking(move || has_begun.recv_timeout(Duration::from_secs(20)))
        .await
        .expect("wait")
        .expect("the reindex began");
    let (_, list) = call(&srv, &admin, "GET", "/jobs", Value::Null).await;
    let job = &list["jobs"][0];
    assert_eq!(
        (&job["state"], &job["total"]),
        (&json!("running"), &json!(130)),
        "{list}"
    );
    let path = format!("/jobs/{}", job["id"].as_str().expect("id"));
    let (status, _) = call(&srv, &admin, "POST", &format!("{path}/cancel"), Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    release.send(()).expect("let it go on");
    let (_, answer) = run.await.expect("the reindex answers");
    assert_eq!(
        answer,
        json!({ "error": "reindex_cancelled", "reembedded": 64, "skipped": 0 })
    );
    let (_, kept) = call(&srv, &admin, "GET", &path, Value::Null).await;
    assert_eq!(kept["state"], "cancelled", "{kept}");
}

async fn next_event(
    stream: &mut (impl tokio_stream::Stream<Item = Result<axum::body::Bytes, axum::Error>> + Unpin),
) -> String {
    let bytes = tokio::time::timeout(Duration::from_secs(20), stream.next())
        .await
        .expect("an event in time")
        .expect("the stream is open")
        .expect("bytes");
    String::from_utf8_lossy(&bytes).into_owned()
}

#[tokio::test]
async fn the_stream_shows_the_callers_open_jobs_and_then_each_change() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let bob = person_token(&srv, "bob");
    let ended = start(&srv, &ada, "import").await;
    call(
        &srv,
        &ada,
        "POST",
        &format!("/jobs/{ended}/cancel"),
        Value::Null,
    )
    .await;
    let open = start(&srv, &ada, "import").await;
    start(&srv, &bob, "import").await;
    let resp = ask(&srv, Some(&ada), "GET", "/jobs/events", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let mut stream = resp.into_body().into_data_stream();
    let hello = next_event(&mut stream).await;
    assert!(hello.contains("event: pending"), "{hello}");
    let first = next_event(&mut stream).await;
    assert!(
        first.contains("event: job") && first.contains(&open),
        "{first}"
    );
    let theirs = start(&srv, &bob, "mirror").await;
    let patched = json!({ "phase": "reading", "done": 1, "total": 4 });
    call(&srv, &ada, "PATCH", &format!("/jobs/{open}"), patched).await;
    let next = next_event(&mut stream).await;
    assert!(
        next.contains(&open) && next.contains("\"done\":1"),
        "{next}"
    );
    assert!(!next.contains(&theirs) && !next.contains(&ended), "{next}");
}
