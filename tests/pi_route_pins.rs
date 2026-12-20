//! rp8-replan W5: `POST /v1/pi/stream`, the pi-native model proxy, through
//! the REAL router (auth, RBAC, the shared body cap) against a scripted
//! loopback engine. Own test target (own process): the route reads
//! `BRAIN_PI_UPSTREAM_URL` per request, so the env window is serialized
//! behind a file-local mutex and restored on drop.
//!
//! Pinned here: unconfigured refuses by name; a non-loopback upstream
//! refuses by name and is never dialed; the auth gate holds; the body is
//! bounded; the round trip (the crate's pi-native CLIENT reading what the
//! route serves) carries text, usage and a tool call; and the tool call
//! comes back as an EVENT — the route makes exactly one upstream request
//! and executes nothing.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use axum::body::Body;
use brain_coder_core::stream::{AssistantMessageEvent, ByteSource, StreamError};
use brain_server::pool::SqliteConnectionManager;
use brain_server::server::router::app;
use brain_server::server::router::auth::JwtMiddlewareState;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tower::ServiceExt;

const OP_TOKEN: &str = "w5-pi-route-token";
const URL_KEY: &str = "BRAIN_PI_UPSTREAM_URL";
const WIRE_KEY: &str = "BRAIN_PI_UPSTREAM_WIRE";

const COMPLETIONS_PLAIN: &[u8] =
    include_bytes!("../crates/brain-coder-core/tests/fixtures/openai/plain_text_with_usage.sse");
const COMPLETIONS_TOOL: &[u8] =
    include_bytes!("../crates/brain-coder-core/tests/fixtures/openai/tool_call_fragments.sse");

static ENV_LOCK: Mutex<()> = Mutex::new(());

/// The upstream knobs for one test; both removed on drop.
struct UpstreamEnv;

impl UpstreamEnv {
    fn set(url: Option<&str>) -> (MutexGuard<'static, ()>, Self) {
        let guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        unsafe {
            std::env::remove_var(WIRE_KEY);
            match url {
                Some(url) => std::env::set_var(URL_KEY, url),
                None => std::env::remove_var(URL_KEY),
            }
        }
        (guard, Self)
    }
}

impl Drop for UpstreamEnv {
    fn drop(&mut self) {
        unsafe {
            std::env::remove_var(URL_KEY);
            std::env::remove_var(WIRE_KEY);
        }
    }
}

fn state() -> (Arc<brain_server::AppState>, tempfile::TempDir) {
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
        db_path: db_path.clone(),
        connection_tracker: Arc::new(brain_server::http_limit::ConnectionTracker::new()),
        rate_limiter: Arc::new(brain_server::http_limit::RateLimiter::new()),
        snapshot: brain_server::integrity::SnapshotState::default(),
        audit_chain_cache: Arc::new(Mutex::new(None)),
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
    (state, dir)
}

/// The scripted local engine: answers each accepted connection with the
/// next SSE body; counts accepts; records each request's head and body.
#[derive(Default)]
struct Engine {
    accepts: AtomicUsize,
    requests: Mutex<Vec<(String, Vec<u8>)>>,
}

async fn read_request(sock: &mut tokio::net::TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        let n = sock.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_ascii_lowercase();
    let len: usize = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    while buf.len() < head_end + len {
        let n = sock.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Some((head, buf[head_end..head_end + len].to_vec()))
}

async fn spawn_engine(bodies: Vec<&'static [u8]>) -> (SocketAddr, Arc<Engine>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let engine = Arc::new(Engine::default());
    let log = Arc::clone(&engine);
    tokio::spawn(async move {
        let mut bodies = VecDeque::from(bodies);
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            log.accepts.fetch_add(1, Ordering::SeqCst);
            let Some(body) = bodies.pop_front() else {
                continue;
            };
            if let Some(request) = read_request(&mut sock).await {
                log.requests.lock().expect("log").push(request);
            }
            let mut reply = b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                              connection: close\r\n\r\n"
                .to_vec();
            reply.extend_from_slice(body);
            let _ = sock.write_all(&reply).await;
            let _ = sock.shutdown().await;
        }
    });
    (addr, engine)
}

async fn post(
    state: Arc<brain_server::AppState>,
    token: Option<&str>,
    body: Vec<u8>,
) -> (axum::http::StatusCode, Option<String>, Vec<u8>) {
    let mut request = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/pi/stream")
        .header("content-type", "application/json");
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let resp = app(state)
        .oneshot(request.body(Body::from(body)).expect("request"))
        .await
        .expect("oneshot");
    let status = resp.status();
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = axum::body::to_bytes(resp.into_body(), 16 * 1024 * 1024)
        .await
        .expect("body")
        .to_vec();
    (status, content_type, bytes)
}

fn pi_request(with_tool: bool) -> Vec<u8> {
    let tools = if with_tool {
        r#","tools":[{"name":"read_file","description":"read a file","parameters":{"type":"object","properties":{"path":{"type":"string"}}}}]"#
    } else {
        ""
    };
    format!(
        r#"{{"modelId":"local","context":{{"systemPrompt":["Be brief."],"messages":[{{"role":"user","content":"hi"}}]{tools}}},"options":{{"maxTokens":64,"temperature":0.9}}}}"#
    )
    .into_bytes()
}

fn error_code(bytes: &[u8]) -> String {
    serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()
        .and_then(|v| v["error"]["code"].as_str().map(str::to_string))
        .unwrap_or_else(|| format!("<no code: {}>", String::from_utf8_lossy(bytes)))
}

/// The crate's own pi-native CLIENT over what the route served.
fn client_events(bytes: &[u8]) -> Vec<Result<AssistantMessageEvent, StreamError>> {
    struct Once(Option<Vec<u8>>);
    impl ByteSource for Once {
        fn next_chunk(&mut self) -> Option<Result<Vec<u8>, StreamError>> {
            self.0.take().map(Ok)
        }
    }
    brain_coder_core::provider::pi_native_stream(Once(Some(bytes.to_vec()))).collect()
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::await_holding_lock)] // the env window spans the body's awaits (the house shape)
async fn unconfigured_the_route_refuses_by_name() {
    let (_lock, _env) = UpstreamEnv::set(None);
    let (state, _dir) = state();
    let (status, _, body) = post(state, Some(OP_TOKEN), pi_request(false)).await;
    assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(error_code(&body), "pi_upstream_unconfigured");
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::await_holding_lock)]
async fn a_non_loopback_upstream_refuses_and_is_never_dialed() {
    let (addr, engine) = spawn_engine(vec![COMPLETIONS_PLAIN]).await;
    let port = addr.port();
    for url in [
        format!("http://localhost:{port}/v1"),
        format!("https://example.com:{port}/v1"),
        format!("http://10.0.0.1:{port}/v1"),
        format!("http://user@127.0.0.1:{port}/v1"),
        format!("http://127.1:{port}/v1"),
    ] {
        let (_lock, _env) = UpstreamEnv::set(Some(&url));
        let (state, _dir) = state();
        let (status, _, body) = post(state, Some(OP_TOKEN), pi_request(false)).await;
        assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE, "{url}");
        assert_eq!(error_code(&body), "pi_upstream_not_loopback", "{url}");
    }
    assert_eq!(engine.accepts.load(Ordering::SeqCst), 0, "nothing dialed");
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::await_holding_lock)]
async fn a_pi_native_upstream_is_misconfigured() {
    let (_lock, _env) = UpstreamEnv::set(Some("http://127.0.0.1:9/v1"));
    unsafe { std::env::set_var(WIRE_KEY, "pi-native") };
    let (state, _dir) = state();
    let (status, _, body) = post(state, Some(OP_TOKEN), pi_request(false)).await;
    assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(error_code(&body), "pi_upstream_misconfigured");
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::await_holding_lock)]
async fn the_auth_gate_holds_before_anything_is_dialed() {
    let (addr, engine) = spawn_engine(vec![COMPLETIONS_PLAIN]).await;
    let url = format!("http://127.0.0.1:{}/v1", addr.port());
    let (_lock, _env) = UpstreamEnv::set(Some(&url));
    for token in [None, Some("not-the-token")] {
        let (state, _dir) = state();
        let (status, _, _) = post(state, token, pi_request(false)).await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED, "{token:?}");
    }
    assert_eq!(engine.accepts.load(Ordering::SeqCst), 0, "nothing dialed");
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::await_holding_lock)]
async fn the_body_is_bounded_and_a_bad_body_is_named() {
    let (addr, engine) = spawn_engine(vec![COMPLETIONS_PLAIN]).await;
    let url = format!("http://127.0.0.1:{}/v1", addr.port());
    let (_lock, _env) = UpstreamEnv::set(Some(&url));
    let (state, _dir) = state();
    let mut huge =
        br#"{"modelId":"local","context":{"messages":[{"role":"user","content":""#.to_vec();
    huge.extend(std::iter::repeat_n(
        b'a',
        brain_server::config::MAX_REQUEST_SIZE + 1,
    ));
    huge.extend_from_slice(br#""}]}}"#);
    let (status, _, _) = post(Arc::clone(&state), Some(OP_TOKEN), huge).await;
    assert_eq!(status, axum::http::StatusCode::PAYLOAD_TOO_LARGE);
    let (status, _, body) = post(
        state,
        Some(OP_TOKEN),
        br#"{"modelId":"local","context":{"messages":[{"role":"robot","content":"x"}]}}"#.to_vec(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
    assert_eq!(error_code(&body), "pi_request_invalid");
    assert_eq!(engine.accepts.load(Ordering::SeqCst), 0, "nothing dialed");
}

/// THE ROUND TRIP: the route proxies one turn to the loopback engine
/// (openai-completions, llama-server's route) and the crate's pi-native
/// client reads the reply back — text, usage and the done terminal.
#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::await_holding_lock)]
async fn the_round_trip_carries_text_and_usage_through_the_pi_client() {
    let (addr, engine) = spawn_engine(vec![COMPLETIONS_PLAIN]).await;
    let url = format!("http://127.0.0.1:{}/v1", addr.port());
    let (_lock, _env) = UpstreamEnv::set(Some(&url));
    let (state, _dir) = state();
    let (status, content_type, body) = post(state, Some(OP_TOKEN), pi_request(false)).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(content_type.as_deref(), Some("text/event-stream"));
    let events: Vec<AssistantMessageEvent> = client_events(&body)
        .into_iter()
        .map(|e| e.expect("the pi client reads the route's stream"))
        .collect();
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            AssistantMessageEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Hello world");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AssistantMessageEvent::Usage { usage } if usage.output > 0)),
        "{events:?}"
    );
    assert!(matches!(
        events.last(),
        Some(AssistantMessageEvent::Done { .. })
    ));
    assert_eq!(engine.accepts.load(Ordering::SeqCst), 1);
    let requests = engine.requests.lock().expect("log");
    assert!(
        requests[0]
            .0
            .starts_with("post /v1/chat/completions http/1.1\r\n")
    );
    assert!(!requests[0].0.contains("authorization:"), "no key upstream");
    let sent: serde_json::Value = serde_json::from_slice(&requests[0].1).expect("json body");
    assert_eq!(sent["max_tokens"], 64, "{sent}");
    assert_eq!(sent["temperature"], 0.0, "the kernel owns sampling: {sent}");
}

/// THE MODEL-PROXY LAW: a tool call comes back as EVENTS for the client to
/// run; the route dials the engine exactly once and runs nothing.
#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::await_holding_lock)]
async fn a_tool_call_rides_back_as_events_and_nothing_executes() {
    let (addr, engine) = spawn_engine(vec![COMPLETIONS_TOOL, COMPLETIONS_PLAIN]).await;
    let url = format!("http://127.0.0.1:{}/v1", addr.port());
    let (_lock, _env) = UpstreamEnv::set(Some(&url));
    let (state, _dir) = state();
    let (status, _, body) = post(state, Some(OP_TOKEN), pi_request(true)).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let events: Vec<AssistantMessageEvent> = client_events(&body)
        .into_iter()
        .map(|e| e.expect("the pi client reads the route's stream"))
        .collect();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AssistantMessageEvent::ToolCallStart { .. })),
        "{events:?}"
    );
    let raw = String::from_utf8_lossy(&body);
    assert!(raw.contains(r#""type":"toolcall_end""#), "{raw}");
    assert!(
        !raw.contains("toolResult"),
        "no tool result is produced: {raw}"
    );
    assert_eq!(
        engine.accepts.load(Ordering::SeqCst),
        1,
        "one upstream turn; no tool ran and no follow-up turn was made"
    );
    let requests = engine.requests.lock().expect("log");
    let sent: serde_json::Value = serde_json::from_slice(&requests[0].1).expect("json body");
    assert_eq!(sent["tools"][0]["function"]["name"], "read_file", "{sent}");
}
