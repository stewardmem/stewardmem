// The security surface, driven through the composed `app(state)`.
//
// Each pin names a promise the server makes to someone who is not its
// operator: a thief holding an old token, a web page the operator happens to
// have open, a relay whose secret file came out empty, a colleague reading a
// record that is not theirs. The promises are asserted on the wire and on the
// stored rows, never on the helper that is supposed to keep them.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine;
use brain_server::pool::SqliteConnectionManager;
use brain_server::server::router::app;
use brain_server::server::router::auth::JwtMiddlewareState;
use hmac::{Hmac, KeyInit, Mac};
use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use tower::ServiceExt;

const ISSUER: &str = "https://brain.surface/";
const AUDIENCE: &str = "brain-server";
const KID: &str = "surface-kid";

/// The webhook secrets and the bridge directory are process-global env vars;
/// every test that moves one holds this for its whole body.
static ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Server {
    dir: tempfile::TempDir,
    state: Arc<brain_server::AppState>,
    signer: rsa::PrivateKey,
}

fn embedder() -> Arc<dyn brain_server::embed::Embedder> {
    static MODEL: OnceLock<Arc<brain_server::embed::StaticEmbedder>> = OnceLock::new();
    MODEL
        .get_or_init(|| {
            Arc::new(
                brain_server::embed::StaticEmbedder::new(brain_server::config::MODEL_ID)
                    .expect("model"),
            )
        })
        .clone()
}

fn owner_only(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).expect("write");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
}

/// One generated key for the whole binary; RSA keygen is the slow part.
fn signer() -> rsa::PrivateKey {
    static KEY: OnceLock<rsa::PrivateKey> = OnceLock::new();
    KEY.get_or_init(|| {
        rsa::PrivateKey::new(&mut rand::rngs::ThreadRng::default(), 2048).expect("keypair")
    })
    .clone()
}

fn server(mode: brain_server::auth::AuthMode) -> Server {
    brain_server::register_sqlite_vec::register_sqlite_vec();
    let dir = tempfile::TempDir::new().expect("dir");
    let db_path = dir.path().join("brain.db");
    let pool: brain_server::Pool = r2d2::Pool::builder()
        .max_size(4)
        .build(SqliteConnectionManager::file(&db_path))
        .expect("pool");
    brain_server::migration::run_migration(
        &mut pool.get().expect("conn"),
        brain_server::config::DB_MMAP_SIZE_MIB,
    )
    .expect("migration");

    let signer = signer();
    let keys = dir.path().join("keys");
    std::fs::create_dir_all(&keys).expect("key dir");
    let public = rsa::PublicKey::from(&signer)
        .to_public_key_pem(LineEnding::LF)
        .expect("public pem");
    std::fs::write(keys.join(format!("{KID}.pem")), public).expect("public key");
    let private = signer.to_pkcs8_pem(LineEnding::LF).expect("private pem");
    owner_only(&keys.join(format!("{KID}.key")), private.as_bytes());

    let jwt = mode == brain_server::auth::AuthMode::Jwt;
    let key_store = if jwt {
        brain_server::auth::jwks::KeyStore::load(&keys).expect("keys")
    } else {
        brain_server::auth::jwks::KeyStore::default()
    };
    let jwt_middleware_state = Arc::new(if jwt {
        JwtMiddlewareState {
            auth_mode: mode,
            key_store: key_store.clone(),
            jwt_issuer: ISSUER.to_string(),
            jwt_audience: AUDIENCE.to_string(),
            jwt_azp: None,
            pool: pool.clone(),
            revocation_cache: Arc::new(brain_server::auth::revocation::RevocationCache::new()),
            db_path: db_path.clone(),
            principal_rate_limiter: Arc::new(brain_server::http_limit::RateLimiter::new()),
        }
    } else {
        JwtMiddlewareState::opaque_for_tests(pool.clone(), db_path.clone())
    });
    let state = Arc::new(brain_server::AppState {
        token_store: brain_server::auth::TokenStore::new(),
        jwt_middleware_state,
        cors: brain_server::server::bootstrap::cors_layer_from_config(),
        chat_answer_cache: Arc::new(
            brain_server::service::chat_answer_cache::ChatAnswerCache::new(),
        ),
        durability: Default::default(),
        loom: Default::default(),
        model: embedder(),
        registry: brain_server::domain_registry::DomainRegistry::new(pool.clone(), &db_path, false),
        pool,
        db_path,
        connection_tracker: Arc::new(brain_server::http_limit::ConnectionTracker::new()),
        rate_limiter: Arc::new(brain_server::http_limit::RateLimiter::new()),
        snapshot: brain_server::integrity::SnapshotState::default(),
        audit_chain_cache: Arc::new(std::sync::Mutex::new(None)),
        auth_mode: mode,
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
    Server { dir, state, signer }
}

fn jwt_server() -> Server {
    server(brain_server::auth::AuthMode::Jwt)
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs()
}

impl Server {
    fn token(&self, typ: Option<&str>, jti: &str, sub: &str, scopes: &[&str]) -> String {
        self.token_as("agent", typ, jti, sub, scopes)
    }

    fn token_as(
        &self,
        role: &str,
        typ: Option<&str>,
        jti: &str,
        sub: &str,
        scopes: &[&str],
    ) -> String {
        use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
        let now = now();
        let claims = brain_server::auth::jwt::Claims {
            iss: ISSUER.to_string(),
            aud: AUDIENCE.to_string(),
            sub: sub.to_string(),
            jti: jti.to_string(),
            iat: now,
            nbf: now,
            exp: now + 3_000,
            tenant: "team-a".to_string(),
            scopes: scopes.iter().map(|s| s.to_string()).collect(),
            roles: vec![role.to_string()],
            manages: Vec::new(),
            chain: typ.map(|_| format!("family-of-{sub}")),
            azp: None,
        };
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some(KID.to_string());
        if let Some(typ) = typ {
            header.typ = Some(typ.to_string());
        }
        let pem = self.signer.to_pkcs8_pem(LineEnding::LF).expect("pem");
        let key = EncodingKey::from_rsa_pem(pem.as_bytes()).expect("key");
        encode(&header, &claims, &key).expect("token")
    }

    fn access(&self, sub: &str, scopes: &[&str]) -> String {
        self.token(None, &format!("access-{sub}"), sub, scopes)
    }

    fn admin(&self) -> String {
        self.token_as(
            "admin",
            None,
            "access-root",
            "root",
            &[
                "admin:team-a/global",
                "write:team-a/global",
                "read:team-a/global",
            ],
        )
    }

    async fn send(&self, request: Request<Body>) -> (StatusCode, Value) {
        let response = app(self.state.clone())
            .oneshot(request)
            .await
            .expect("oneshot");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let text = String::from_utf8_lossy(&bytes).into_owned();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::String(text)),
        )
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        bearer: Option<&str>,
        body: Value,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(token) = bearer {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        self.send(request.body(Body::from(body.to_string())).expect("request"))
            .await
    }

    async fn refresh(&self, token: &str) -> (StatusCode, Value) {
        let body = json!({ "refresh_token": token });
        self.call(Method::POST, "/auth/refresh", None, body).await
    }

    fn sql<T: rusqlite::types::FromSql>(&self, sql: &str) -> T {
        let conn = self.state.pool.get().expect("conn");
        conn.query_row(sql, [], |r| r.get(0)).expect("query")
    }

    fn exec(&self, sql: &str) {
        let conn = self.state.pool.get().expect("conn");
        conn.execute_batch(sql).expect("batch");
    }

    fn audit_rows(&self) -> i64 {
        self.sql("SELECT COUNT(*) FROM audit_events")
    }

    fn record(&self, owner: &str, title: &str, text: &str, pii: bool) -> i64 {
        let conn = self.state.pool.get().expect("conn");
        conn.execute(
            "INSERT INTO knowledge(title, content, content_hash, source, domain, owner,
                                   access_scope, pii)
             VALUES (?1, ?2, ?3, 'structured', 'global', ?4, 'team', ?5)",
            rusqlite::params![title, text, format!("h-{owner}-{}", text.len()), owner, pii],
        )
        .expect("record");
        conn.last_insert_rowid()
    }
}

fn claim(token: &str, name: &str) -> String {
    let payload = token.split('.').nth(1).expect("payload");
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .expect("base64");
    let value: Value = serde_json::from_slice(&bytes).expect("claims");
    value[name].as_str().expect("claim").to_string()
}

fn field(body: &Value, name: &str) -> String {
    body[name]
        .as_str()
        .unwrap_or_else(|| panic!("{name} missing in {body}"))
        .to_string()
}

fn relay_secret() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// A Standard Webhooks delivery signed with `secret`.
fn delivery(path: &str, secret: &[u8], id: &str, body: &Value) -> Request<Body> {
    let body = body.to_string();
    let ts = now().to_string();
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret).expect("mac");
    mac.update(format!("{id}.{ts}.{body}").as_bytes());
    let sig = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("webhook-id", id)
        .header("webhook-timestamp", ts)
        .header("webhook-signature", format!("v1,{sig}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .expect("request")
}

fn point_env(key: &str, path: &Path) {
    // SAFETY: every caller holds `ENV` for its whole body.
    unsafe { std::env::set_var(key, path) };
}

// ── the refresh family ──────────────────────────────────────────────────

#[tokio::test]
async fn a_revoked_refresh_token_does_not_rotate() {
    let srv = jwt_server();
    let first = srv.token(Some("refresh"), "r-0", "ada", &[]);
    let (status, body) = srv.refresh(&first).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let live = field(&body, "refresh_token");

    let revoke = json!({ "jti": claim(&live, "jti"), "iss": ISSUER, "reason": "stolen" });
    let (status, _) = srv
        .call(Method::POST, "/auth/revoke", Some(&srv.admin()), revoke)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = srv.refresh(&live).await;
    assert!(status.is_client_error(), "a revoked token minted {body}");

    // The same for a token whose family the server has never seen.
    let unseen = srv.token(Some("refresh"), "r-9", "bea", &[]);
    let revoke = json!({ "jti": "r-9", "iss": ISSUER, "reason": "stolen" });
    srv.call(Method::POST, "/auth/revoke", Some(&srv.admin()), revoke)
        .await;
    let (status, body) = srv.refresh(&unseen).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::UNAUTHORIZED, Some("refresh_revoked")),
        "{body}"
    );
}

/// The operator reads a jti in a log. By the time they revoke it the holder
/// has rotated past it, and the successor is the token that is live.
#[tokio::test]
async fn revoking_a_token_the_family_has_left_behind_ends_the_family() {
    let srv = jwt_server();
    let first = srv.token(Some("refresh"), "r-0", "ada", &[]);
    let (_, body) = srv.refresh(&first).await;
    let second = field(&body, "refresh_token");
    let (_, body) = srv.refresh(&second).await;
    let live = field(&body, "refresh_token");

    let revoke = json!({ "jti": claim(&second, "jti"), "iss": ISSUER, "reason": "stolen" });
    let (status, _) = srv
        .call(Method::POST, "/auth/revoke", Some(&srv.admin()), revoke)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = srv.refresh(&live).await;
    assert_ne!(
        status,
        StatusCode::OK,
        "the family outlived its revocation: {body}"
    );
}

#[tokio::test]
async fn revoke_logout_and_reuse_each_leave_a_row_that_names_the_actor() {
    let srv = jwt_server();
    let first = srv.token(Some("refresh"), "r-0", "ada", &[]);
    let (_, body) = srv.refresh(&first).await;
    let access = field(&body, "access_token");

    let before = srv.audit_rows();
    let revoke = json!({ "jti": "some-jti", "iss": ISSUER, "reason": "left the team" });
    srv.call(Method::POST, "/auth/revoke", Some(&srv.admin()), revoke)
        .await;
    assert_eq!(srv.audit_rows(), before + 1, "revoke left no row");
    assert_eq!(
        srv.sql::<Option<String>>("SELECT revoked_by FROM revoked_tokens WHERE jti = 'some-jti'"),
        Some("root".to_string()),
        "the denylist does not say who revoked"
    );

    let before = srv.audit_rows();
    srv.call(Method::POST, "/auth/logout", Some(&access), json!({}))
        .await;
    assert_eq!(srv.audit_rows(), before + 1, "logout left no row");

    let before = srv.audit_rows();
    let (status, _) = srv.refresh(&first).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        srv.audit_rows(),
        before + 1,
        "a replayed refresh token is a theft signal and left no row"
    );
}

/// "Reuse detected; chain revoked" is a promise that the thief is locked out.
/// A burn that could not be written must not make it.
#[tokio::test]
async fn a_burn_that_cannot_be_written_is_not_announced_as_done() {
    let srv = jwt_server();
    let first = srv.token(Some("refresh"), "r-0", "ada", &[]);
    let (_, body) = srv.refresh(&first).await;
    let live = field(&body, "refresh_token");
    srv.exec(
        "CREATE TRIGGER no_burn BEFORE UPDATE ON refresh_chains
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
    );

    let (status, body) = srv.refresh(&first).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("chain_burn_failed")),
        "{body}"
    );

    srv.exec("DROP TRIGGER no_burn;");
    let (status, _) = srv.refresh(&first).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "the retry burns the family");
    let (status, _) = srv.refresh(&live).await;
    assert_ne!(
        status,
        StatusCode::OK,
        "the live token died with its family"
    );
}

// ── the bridges ─────────────────────────────────────────────────────────

/// In a release build a panic ends the process, and anyone may post here.
#[tokio::test]
async fn a_bridge_file_with_the_wrong_mode_is_a_refusal_not_a_crash() {
    let _env = ENV.lock().await;
    let srv = jwt_server();
    let bridges = srv.dir.path().join("bridges");
    std::fs::create_dir_all(&bridges).expect("dir");
    point_env("BRAIN_CONNECTOR_CONFIG_DIR", &bridges);
    let (secret, guess) = (relay_secret(), relay_secret());
    let config = json!({ "domain": "acme", "webhook_secret": secret }).to_string();
    let good = bridges.join("channel-signal-acme.json");
    let bad = bridges.join("channel-whatsapp-zeta.json");
    for (bytes, mode) in [
        (config.as_bytes(), 0o644),
        (b"{ not json".as_slice(), 0o600),
    ] {
        std::fs::remove_file(&good).ok();
        std::fs::write(&bad, bytes).expect("config");
        std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(mode)).expect("chmod");
        let before = srv.audit_rows();
        let probe = delivery(
            "/webhooks/channel/whatsapp",
            guess.as_bytes(),
            "m-1",
            &json!({}),
        );
        let (status, body) = srv.send(probe).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
        assert_eq!(srv.audit_rows(), before + 1, "the refusal left no row");

        // Another kind's bridge keeps working beside the broken file.
        owner_only(&good, config.as_bytes());
        let probe = delivery(
            "/webhooks/channel/signal",
            secret.as_bytes(),
            "m-2",
            &json!({}),
        );
        let (status, body) = srv.send(probe).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "the signature verified, the empty envelope is refused: {body}"
        );
    }
}

// ── the secrets ─────────────────────────────────────────────────────────

/// An empty key is one everybody knows.
#[tokio::test]
async fn an_empty_secret_file_verifies_nothing() {
    let _env = ENV.lock().await;
    let srv = jwt_server();
    let text = "approve me";
    srv.exec(&format!(
        "INSERT INTO proposals(id, kind, content, created_at, novelty, status)
         VALUES (1, 'draft', '{text}', 1, 0.5, 'pending')"
    ));
    let digest = brain_server::handlers::gate::review_digest(text);
    let secret = srv.dir.path().join("secret");
    point_env("BRAIN_SIGNAL_WEBHOOK_SECRET_FILE", &secret);
    point_env("BRAIN_KB_FEEDBACK_SECRET_FILE", &secret);
    for blank in ["", "\n"] {
        owner_only(&secret, blank.as_bytes());
        let held = std::fs::read(&secret).expect("the file");
        let forged = json!({ "text": format!("[draft 1] approve {digest}") });
        let id = format!("s-{}", blank.len());
        let (status, body) = srv
            .send(delivery("/webhooks/signal", &held, &id, &forged))
            .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        let vote = json!({ "slug": "returns", "helpful": true, "day_bucket": "2026-12-24" });
        let id = format!("k-{}", blank.len());
        let (status, body) = srv
            .send(delivery("/webhooks/kb-feedback", &held, &id, &vote))
            .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    }
    assert_eq!(
        srv.sql::<String>("SELECT status FROM proposals WHERE id = 1"),
        "pending"
    );
}

/// A relay that is told to back off sends the message again later. The first
/// answer must not have spent the message.
#[tokio::test]
async fn a_delivery_refused_for_volume_is_accepted_on_its_retry() {
    let _env = ENV.lock().await;
    let srv = jwt_server();
    let secret = srv.dir.path().join("signal.secret");
    let key = relay_secret();
    owner_only(&secret, key.as_bytes());
    point_env("BRAIN_SIGNAL_WEBHOOK_SECRET_FILE", &secret);
    srv.exec(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1000)
         INSERT INTO webhook_seen(delivery_hash) SELECT 'channel/x/y:' || i FROM n;",
    );
    let message = json!({ "text": "hello there" });
    let other = delivery("/webhooks/signal", key.as_bytes(), "m-0", &message);
    let (status, body) = srv.send(other).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a busy bridge spent its neighbour's budget: {body}"
    );

    srv.exec("UPDATE webhook_seen SET delivery_hash = 'signal:' || rowid");
    let send = || delivery("/webhooks/signal", key.as_bytes(), "m-1", &message);

    let (status, _) = srv.send(send()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    srv.exec("UPDATE webhook_seen SET seen_at = datetime('now', '-2 hours')");
    let (status, body) = srv.send(send()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ne!(body["status"], "duplicate", "the refused delivery was lost");
    let (_, body) = srv.send(send()).await;
    assert_eq!(body["status"], "duplicate", "a replay is still a replay");
}

// ── the open door ───────────────────────────────────────────────────────

fn open_server() -> Server {
    server(brain_server::auth::AuthMode::Opaque)
}

fn browser(method: Method, path: &str, headers: &[(&str, &str)]) -> Request<Body> {
    let mut request = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    request
        .body(Body::from("planted from another site"))
        .expect("request")
}

/// With no token configured the loopback socket is the only fence, and a web
/// page the operator has open is on the inside of it.
#[tokio::test]
async fn without_a_token_a_web_page_cannot_write_or_read() {
    let srv = open_server();
    let rows = "SELECT COUNT(*) FROM knowledge";
    for headers in [
        // a form or a no-cors fetch from another site
        &[
            ("host", "127.0.0.1:8765"),
            ("origin", "https://evil.example"),
        ][..],
        // a sandboxed frame
        &[("host", "127.0.0.1:8765"), ("origin", "null")][..],
        // a rebound name: the browser believes evil.example is this machine
        &[
            ("host", "evil.example:8765"),
            ("origin", "http://evil.example:8765"),
        ][..],
        &[("host", "evil.example")][..],
        // a name that only starts like a local one
        &[("host", "localhost.evil.example:8765")][..],
    ] {
        let (status, body) = srv
            .send(browser(Method::POST, "/ingest/memory", headers))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{headers:?} wrote: {body}");
        let (status, body) = srv.send(browser(Method::GET, "/export", headers)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{headers:?} read: {body}");
    }
    assert_eq!(srv.sql::<i64>(rows), 0);
}

#[tokio::test]
async fn without_a_token_the_local_clients_still_work() {
    let srv = open_server();
    for headers in [
        &[][..],
        &[("host", "127.0.0.1:8765")][..],
        &[("host", "localhost:8765")][..],
        &[("host", "[::1]:8765")][..],
        &[
            ("host", "127.0.0.1:8765"),
            ("origin", "http://127.0.0.1:8765"),
        ][..],
        &[
            ("host", "localhost:8765"),
            ("origin", "http://localhost:3000"),
        ][..],
    ] {
        let (status, body) = srv.send(browser(Method::GET, "/export", headers)).await;
        assert_eq!(status, StatusCode::OK, "{headers:?}: {body}");
    }
}

// ── the record read ─────────────────────────────────────────────────────

const READER: &[&str] = &["read:team-a/global"];
const WRITER: &[&str] = &["read:team-a/global", "write:team-a/global"];

#[tokio::test]
async fn a_withheld_record_withholds_its_title() {
    let srv = jwt_server();
    let id = srv.record("bob", "Bob is leaving in May", "resignation letter", false);
    let ada = srv.access("ada", READER);
    let path = format!("/ump/memory/{id}");
    let (status, body) = srv.call(Method::GET, &path, Some(&ada), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["record"]["body"]["text"], "[redacted]");
    let whole = body.to_string();
    assert!(
        !whole.contains("leaving in May"),
        "the title told it: {whole}"
    );
}

const ADDRESS: &str = "bob@corp.example";
const PHONE: &str = "555 123 4567";

fn assert_masked(what: &str, body: &Value) {
    let whole = body.to_string();
    assert!(whole.contains("[redacted:email]"), "{what}: {whole}");
    assert!(
        !whole.contains(ADDRESS) && !whole.contains(PHONE),
        "{what}: {whole}"
    );
}

/// `/recall` masks an address for this reader. So does every read of the same
/// record through the memory protocol: title, text, source, provenance and
/// the names in its graph.
#[tokio::test]
async fn a_record_read_masks_what_recall_masks() {
    let srv = jwt_server();
    let text = format!("bob is at {ADDRESS} or {PHONE}");
    let mut ids = Vec::new();
    for owner in ["ada", "root"] {
        let id = srv.record(owner, &format!("call {ADDRESS}"), &text, true);
        srv.exec(&format!(
            "UPDATE knowledge SET source = 'mail from {ADDRESS}',
                    ump_meta = '{{\"provenance\":{{\"via\":[\"{ADDRESS}\"]}}}}' WHERE id = {id};
             INSERT INTO entities(name, entity_type) VALUES ('{ADDRESS} {owner}', 'person');
             INSERT INTO relationships(from_entity_id, to_entity_id, relation_type, knowledge_id)
             SELECT id, id, 'knows', {id} FROM entities WHERE name = '{ADDRESS} {owner}';"
        ));
        ids.push(id);
    }
    let paths = |id: i64| {
        [
            format!("/ump/memory/{id}"),
            format!("/ump/file/{id}"),
            "/export?format=ump".to_string(),
            "/export?format=ump-md".to_string(),
        ]
    };
    let ada = srv.access("ada", READER);
    for path in paths(ids[0]) {
        let (status, body) = srv.call(Method::GET, &path, Some(&ada), json!({})).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert_masked(&path, &body);
    }
    for path in paths(ids[1]) {
        let (_, body) = srv
            .call(Method::GET, &path, Some(&srv.admin()), json!({}))
            .await;
        let whole = body.to_string();
        assert!(
            whole.contains(ADDRESS) && !whole.contains("[redacted:"),
            "an admin reads their own record whole, {path}: {whole}"
        );
    }
}

/// The id names the stored text. Masking the view must not move it, and the
/// masked view still proves itself.
#[tokio::test]
async fn a_masked_record_keeps_the_id_it_is_found_by() {
    let srv = jwt_server();
    let text = format!("bob is at {ADDRESS}");
    let id = srv.record("ada", "a title", &text, true);
    let urn = brain_server::ump_integrity::content_id(&brain_server::ump_integrity::record_hash(
        format!("global\0{text}").as_bytes(),
    ));
    srv.exec(&format!(
        "UPDATE knowledge SET ump_id = '{urn}' WHERE id = {id}"
    ));
    let ada = srv.access("ada", READER);
    let path = format!("/ump/memory/{urn}");
    let (status, body) = srv.call(Method::GET, &path, Some(&ada), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_masked(&path, &body);
    assert_eq!(body["record"]["id"], urn);
    assert!(brain_server::handlers::ump::verify_record(
        &body["record"],
        None
    ));
}

#[tokio::test]
async fn a_protocol_recall_masks_what_recall_masks() {
    let srv = jwt_server();
    let writer = srv.token_as("controller", None, "w", "ada", WRITER);
    let note = json!({
        "title": format!("reach {ADDRESS}"),
        "content": format!("the plumber Bob is at {ADDRESS} or {PHONE}"),
    });
    let (status, body) = srv.call(Method::POST, "/ingest", Some(&writer), note).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ask = json!({ "query": "the plumber Bob" });
    let (status, body) = srv
        .call(Method::POST, "/ump/recall", Some(&writer), ask)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_masked("/ump/recall", &body);
}

/// A revision merges into the stored record, not into the view its author may
/// see, or the mask becomes the memory.
#[tokio::test]
async fn revising_a_masked_record_keeps_the_text_that_was_masked() {
    let srv = jwt_server();
    let text = format!("bob is at {ADDRESS}");
    let id = srv.record("ada", &format!("call {ADDRESS}"), &text, true);
    let writer = srv.token_as("controller", None, "w", "ada", WRITER);
    let patch = json!({ "id": id.to_string(), "patch": { "lifecycle": { "confidence": 0.4 } } });
    let (status, body) = srv
        .call(Method::POST, "/ump/revise", Some(&writer), patch)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        srv.sql::<i64>(
            "SELECT COUNT(*) FROM knowledge WHERE content LIKE '%redacted%' OR title LIKE '%redacted%'"
        ),
        0,
        "the mask was stored"
    );
}

#[tokio::test]
async fn revising_a_record_you_cannot_read_never_replaces_its_text() {
    let srv = jwt_server();
    let text = "the vendor contract ends on 3 May";
    let id = srv.record("bob", "contract", text, false);
    let patch = json!({ "id": id.to_string(), "patch": { "scope": { "visibility": "team" } } });
    let (status, body) = srv
        .call(Method::POST, "/ump/revise", Some(&srv.admin()), patch)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        srv.sql::<i64>("SELECT COUNT(*) FROM knowledge WHERE content = '[redacted]'"),
        0,
        "the placeholder became a record"
    );
    assert_eq!(
        srv.sql::<i64>("SELECT COUNT(*) FROM knowledge WHERE valid_to IS NOT NULL"),
        0,
        "the original was retired"
    );

    // A revision that brings its own text loses nothing.
    let patch =
        json!({ "id": id.to_string(), "patch": { "body": { "text": "it ends on 9 May" } } });
    let (status, body) = srv
        .call(Method::POST, "/ump/revise", Some(&srv.admin()), patch)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// The release build is the one that must stop on an overflow.
#[test]
fn the_release_profile_checks_overflow() {
    let release = include_str!("../Cargo.toml")
        .split("\n[")
        .find(|table| table.starts_with("profile.release]"))
        .expect("a release profile");
    assert!(release.lines().any(|line| line == "overflow-checks = true"));
}

// ── an imported database is a stranger's file ─────────────────────────────

async fn import(srv: &Server, name: &str, bytes: Vec<u8>) -> (StatusCode, Value) {
    let response = app(srv.state.clone())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/domains/{name}/import"))
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(Body::from(bytes))
                .expect("request"),
        )
        .await
        .expect("answer");
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

/// A snapshot of a real kernel store, changed by `sql`.
fn snapshot_with(srv: &Server, sql: &str) -> Vec<u8> {
    let path = srv.dir.path().join("snapshot.db");
    let _absent = std::fs::remove_file(&path);
    srv.state
        .pool
        .get()
        .expect("conn")
        .execute("VACUUM INTO ?1", [path.display().to_string()])
        .expect("snapshot");
    let conn = rusqlite::Connection::open(&path).expect("open");
    conn.execute_batch(sql).expect("change");
    drop(conn);
    std::fs::read(&path).expect("bytes")
}

fn leftovers(srv: &Server) -> Vec<String> {
    std::fs::read_dir(srv.dir.path())
        .expect("dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("brain-"))
        .collect()
}

/// A database file can carry statements of its own: a trigger or a view runs
/// inside the kernel the first time the kernel writes. Only what the
/// kernel's own schema holds is let in, and a refused file leaves nothing.
#[tokio::test]
async fn an_import_carrying_code_of_its_own_is_refused() {
    let srv = server(brain_server::auth::AuthMode::Opaque);
    let mut let_in = Vec::new();
    for (at, (what, sql)) in [
        (
            "a trigger",
            "CREATE TRIGGER evil AFTER INSERT ON knowledge BEGIN DELETE FROM audit_events; END;",
        ),
        (
            "a kernel trigger's name on another body",
            "DROP TRIGGER knowledge_ai; CREATE TRIGGER knowledge_ai AFTER INSERT ON knowledge
             BEGIN DELETE FROM audit_events; END;",
        ),
        (
            "a view",
            "CREATE VIEW evil AS SELECT content FROM knowledge;",
        ),
        ("a table", "CREATE TABLE evil(x);"),
        (
            "a virtual table under a kernel table's name",
            "DROP TABLE webhook_seen; CREATE VIRTUAL TABLE webhook_seen USING fts5(x);",
        ),
        (
            "a trigger under SQLite's own prefix",
            "PRAGMA writable_schema = ON;
             INSERT INTO sqlite_master(type, name, tbl_name, rootpage, sql)
             VALUES ('trigger', 'sqlite_evil', 'knowledge', 0, 'CREATE TRIGGER sqlite_evil AFTER INSERT ON knowledge BEGIN DELETE FROM audit_events; END');",
        ),
        (
            "a trigger that says it is an index",
            "PRAGMA writable_schema = ON;
             INSERT INTO sqlite_master(type, name, tbl_name, rootpage, sql)
             VALUES ('index', 'evil', 'knowledge', 0, 'CREATE TRIGGER evil AFTER INSERT ON knowledge BEGIN DELETE FROM audit_events; END');",
        ),
        (
            "a trigger that says it is a kernel table",
            "PRAGMA writable_schema = ON;
             INSERT INTO sqlite_master(type, name, tbl_name, rootpage, sql)
             VALUES ('table', 'knowledge', 'knowledge', 0, 'CREATE TRIGGER evil AFTER INSERT ON knowledge BEGIN DELETE FROM audit_events; END');",
        ),
        (
            "a trigger behind a comment",
            "PRAGMA writable_schema = ON;
             INSERT INTO sqlite_master(type, name, tbl_name, rootpage, sql)
             VALUES ('index', 'evil', 'knowledge', 0, 'create/**/trigger evil AFTER INSERT ON knowledge BEGIN DELETE FROM audit_events; END');",
        ),
        (
            "a trigger that shares a kernel table's name and comes before it",
            "CREATE TRIGGER webhook_seen AFTER INSERT ON knowledge
             BEGIN DELETE FROM audit_events; END;
             CREATE TABLE kept AS SELECT * FROM webhook_seen;
             DROP TABLE webhook_seen;
             ALTER TABLE kept RENAME TO webhook_seen;",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let bytes = snapshot_with(&srv, sql);
        let (status, body) = import(&srv, &format!("stranger-{at}"), bytes).await;
        if status != StatusCode::BAD_REQUEST
            || !matches!(
                body["error"]["code"].as_str(),
                Some("import_untrusted_schema" | "import_invalid")
            )
            || !leftovers(&srv).is_empty()
        {
            let_in.push(format!("{what}: {status} {body}"));
        }
    }
    assert_eq!(let_in, Vec::<String>::new());
}

/// Both imports pass the first look before either has a file in place.
#[tokio::test]
async fn two_imports_of_one_name_leave_the_first_in_place() {
    let srv = server(brain_server::auth::AuthMode::Opaque);
    let marked = |text: &str| {
        let sql = format!(
            "INSERT INTO knowledge(content, content_hash, source, title)
             VALUES ('{text}', '{text}', 's', 't');"
        );
        snapshot_with(&srv, &sql)
    };
    let (a, b) = (marked("first"), marked("second"));
    let (a, b) = tokio::join!(import(&srv, "same", a), import(&srv, "same", b));
    let (won, lost, text) = if a.0 == StatusCode::CREATED {
        (a, b, "first")
    } else {
        (b, a, "second")
    };
    assert_eq!(won.0, StatusCode::CREATED, "{}", won.1);
    assert_eq!(lost.0, StatusCode::BAD_REQUEST, "{}", lost.1);
    assert_eq!(lost.1["error"]["code"], "domain_exists", "{}", lost.1);
    let kept = rusqlite::Connection::open(srv.dir.path().join("brain-same.db")).expect("open");
    let held: i64 = kept
        .query_row(
            "SELECT COUNT(*) FROM knowledge WHERE content = ?1",
            [text],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(held, 1, "the one that was told it won is the one in place");
}

#[tokio::test]
async fn an_import_that_fails_its_own_check_is_refused() {
    let srv = server(brain_server::auth::AuthMode::Opaque);
    let mut bytes = snapshot_with(
        &srv,
        "INSERT INTO knowledge(content, content_hash, source, title)
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 400)
         SELECT 'row ' || i || hex(randomblob(200)), 'h' || i, 's', 't' FROM n;",
    );
    let middle = bytes.len() / 2;
    for byte in &mut bytes[middle..middle + 16 * 1024] {
        *byte = 0x5a;
    }
    let (status, body) = import(&srv, "damaged", bytes).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "import_invalid", "{body}");
    assert_eq!(leftovers(&srv), Vec::<String>::new());
}

#[tokio::test]
async fn a_kernels_own_snapshot_is_still_imported() {
    let srv = server(brain_server::auth::AuthMode::Opaque);
    let bytes = snapshot_with(&srv, "SELECT 1;");
    let (status, body) = import(&srv, "mine", bytes).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(leftovers(&srv), vec!["brain-mine.db".to_string()]);
}

// ── the process environment ───────────────────────────────────────────────

/// Writing the environment races every thread that reads it, so the shipped
/// program never does. Tests may, under their lock.
#[test]
fn no_shipped_code_writes_the_environment() {
    fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&root, &mut files);
    assert!(files.len() > 100, "the walk found the sources");
    let mut writes = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).expect("source");
        let lines: Vec<&str> = text.lines().collect();
        // Everything from the first test module on is test code.
        let shipped = lines
            .windows(2)
            .position(|w| {
                w[0].trim_start().starts_with("#[cfg(")
                    && w[0].contains("test")
                    && w[1].contains("mod ")
            })
            .unwrap_or(lines.len());
        for (at, line) in lines[..shipped].iter().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            if code.contains("set_var(") || code.contains("remove_var(") {
                writes.push(format!("{}:{}", file.display(), at + 1));
            }
        }
    }
    assert_eq!(writes, Vec::<String>::new());
}

/// A router merged after the shared body limit is not under it. Only the
/// import, which brings its own limit, may come after.
#[test]
fn only_the_import_is_merged_after_the_shared_body_limit() {
    let source = std::fs::read_to_string("src/server/router/mod.rs").expect("the router's source");
    let (before, after) = source
        .split_once("RequestBodyLimitLayer::new(")
        .expect("the shared body limit");
    assert!(before.contains("compliance::pack_router()"));
    let (after, _) = after
        .split_once("TimeoutLayer::with_status_code(")
        .expect("the shared time limit");
    let merged: Vec<&str> = after
        .lines()
        .filter_map(|line| line.trim().strip_prefix(".merge("))
        .collect();
    assert_eq!(merged, ["memory::import_router())"]);
}
