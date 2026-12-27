use std::sync::Arc;

use axum::{body::Body, http::Request, http::StatusCode};
use brain_server::pool::SqliteConnectionManager;
use brain_server::server::router::app;
use brain_server::server::router::auth::JwtMiddlewareState;
use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};
use serde_json::Value;
use tower::ServiceExt;

const ISSUER: &str = "https://brain.matrix/";
const AUDIENCE: &str = "brain-server";

pub struct TestServer {
    _dir: tempfile::TempDir,
    pub state: Arc<brain_server::AppState>,
    priv_key: rsa::PrivateKey,
}

pub fn build_server() -> TestServer {
    serve(Arc::new(
        brain_server::embed::StaticEmbedder::new(brain_server::config::MODEL_ID).expect("model"),
    ))
}

pub fn serve(model: Arc<dyn brain_server::embed::Embedder>) -> TestServer {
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

pub fn mint(srv: &TestServer, jti: &str, sub: &str, scopes: &[&str], roles: &[&str]) -> String {
    mint_lead(srv, jti, sub, scopes, roles, &[])
}

/// A token whose `manages` claim names the people this person leads.
pub fn mint_lead(
    srv: &TestServer,
    jti: &str,
    sub: &str,
    scopes: &[&str],
    roles: &[&str],
    manages: &[&str],
) -> String {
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
        manages: manages.iter().map(|s| s.to_string()).collect(),
        chain: None,
        azp: None,
    };
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("matrix-kid".to_string());
    let pem = srv.priv_key.to_pkcs8_pem(LineEnding::LF).unwrap();
    let encoding = EncodingKey::from_rsa_pem(pem.as_bytes()).unwrap();
    encode(&header, &claims, &encoding).unwrap()
}

pub async fn ask(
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

pub fn person_token(srv: &TestServer, sub: &str) -> String {
    mint(
        srv,
        &format!("{sub}-jti"),
        sub,
        &["read:global/*", "write:global/*"],
        &[],
    )
}

pub fn admin_token(srv: &TestServer) -> String {
    mint(
        srv,
        "admin-jti",
        "admin",
        &["read:global/*", "write:global/*", "admin:global/*"],
        &[],
    )
}

pub async fn call(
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

pub fn code(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap_or_default()
}

pub async fn assert_gated(srv: &TestServer, token: &str, routes: &[(&str, &str, &str)]) {
    use brain_server::server::router::route_guards::{AUTHZ_GATES, OPENAPI_ROUTES};
    for &(method, path, action) in routes {
        assert!(AUTHZ_GATES.contains(&(path, action)), "{path} {action}");
        assert!(OPENAPI_ROUTES.contains(&path), "{path}");
        let concrete = path.replace("{id}", "x");
        let (status, _) = send(srv, None, method, &concrete, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        let answered = ask(srv, Some(token), method, &concrete, "").await;
        assert!(
            answered.headers().contains_key("content-type"),
            "{method} {path} is not routed: {}",
            answered.status()
        );
    }
}
