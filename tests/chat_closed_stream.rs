mod common;

use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use brain_server::AppState;
use brain_server::pool::SqliteConnectionManager;
use brain_server::server::router::app;
use brain_server::server::router::auth::JwtMiddlewareState;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_stream::StreamExt;
use tower::ServiceExt;

const TOKEN: &str = "chat-closed-stream-token";
const MEMORY: &str = "Green tea is made from Camellia sinensis leaves that are steamed soon after picking, which preserves catechins like EGCG.";
const ANSWER: &str = "Green tea leaves are steamed soon after picking.";
const PATIENCE: Duration = Duration::from_secs(5);
const HELPER: &str = r#"#!/bin/sh
of() { printf '%s' "$line" | sed "s/.*\"$1\":\"\([^\"]*\)\".*/\1/"; }
while read -r line; do
  id=$(of id)
  case "$line" in
  *'"op":"capabilities"'*)
    printf '{"id":"%s","ok":true,"window":4096,"budget":4096,"languages":["en"],"pccWindow":4096,"pccEligible":true,"pccGeneration":"stub","escalationPermitted":false}\n' "$id" ;;
  *'"op":"prewarm"'*)
    printf '{"id":"%s","ok":true}\n' "$id" ;;
  *'"op":"cancel"'*)
    echo "cancel $(of target)" >>"$0.seen" ;;
  *'"op":"turn"'*)
    session=$(of session)
    session=${session%% *}
    echo "$session $id" >>"$0.seen"
    if [ "$session" = answered ]; then
      while [ ! -e "$0.answer" ]; do sleep 0.05; done
      printf '{"id":"%s","event":"final","text":"ANSWER"}\n' "$id"
      echo "final $id" >>"$0.seen"
    fi ;;
  esac
done
"#;

fn helper() -> &'static PathBuf {
    static HELPER_PATH: OnceLock<PathBuf> = OnceLock::new();
    HELPER_PATH.get_or_init(|| {
        let path = tempfile::tempdir().expect("dir").keep().join("helper");
        std::fs::write(&path, HELPER.replace("ANSWER", ANSWER)).expect("the helper is written");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("+x");
        unsafe { std::env::set_var("BRAIN_AFM_BRIDGE", &path) };
        path
    })
}

fn seen() -> String {
    match std::fs::read_to_string(helper().with_extension("seen")) {
        Ok(seen) => seen,
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        Err(e) => panic!("the helper's log is read: {e}"),
    }
}

fn told(what: &str) -> String {
    let began = Instant::now();
    loop {
        let seen = seen();
        let line = seen.lines().find_map(|line| line.strip_prefix(what));
        if let Some(id) = line {
            return id.to_owned();
        }
        assert!(
            began.elapsed() < PATIENCE,
            "the helper was never told `{what}`; it saw:\n{seen}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn asked(session: &str) -> String {
    format!(r#"{{"session":"{session}","message":"what is green tea?"}}"#)
}

fn post(uri: &str, kind: &str, body: String) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", kind)
        .header("authorization", format!("Bearer {TOKEN}"))
        .body(Body::from(body))
        .expect("request")
}

async fn state_with_memory(dir: &tempfile::TempDir) -> Arc<AppState> {
    let db_path = dir.path().join("brain.db");
    brain_server::register_sqlite_vec::register_sqlite_vec();
    let mgr = SqliteConnectionManager::file(&db_path);
    let pool: brain_server::Pool = r2d2::Pool::builder().max_size(4).build(mgr).expect("pool");
    brain_server::migration::run_migration(
        &mut pool.get().expect("conn"),
        brain_server::config::DB_MMAP_SIZE_MIB,
    )
    .expect("migration");
    let token_store = brain_server::auth::TokenStore::from_file(Some(dir.path().join("tokens")));
    token_store.reload_parts_from(vec![TOKEN.to_string()], None);
    let state = Arc::new(AppState {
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
        model: Arc::new(
            brain_server::embed::StaticEmbedder::new(brain_server::config::MODEL_ID)
                .expect("model"),
        ),
        registry: brain_server::domain_registry::DomainRegistry::new(pool.clone(), &db_path, false),
        pool,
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
    let stored = app(state.clone())
        .oneshot(post("/ingest/memory", "text/plain", MEMORY.to_owned()))
        .await
        .expect("oneshot");
    assert_eq!(stored.status(), StatusCode::OK, "the memory is stored");
    state
}

async fn page_that_asked(state: Arc<AppState>, session: &str) -> (TcpStream, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let kernel = listener.local_addr().expect("addr");
    let serving = tokio::spawn(async move {
        axum::serve(listener, app(state)).await.expect("serves");
    });
    let mut page = TcpStream::connect(kernel).await.expect("connect");
    let body = asked(session);
    let request = format!(
        "POST /chat/turns HTTP/1.1\r\nhost: {kernel}\r\nauthorization: Bearer {TOKEN}\r\n\
         content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    page.write_all(request.as_bytes()).await.expect("asked");
    (page, serving)
}

struct Cascade;

impl Cascade {
    fn on() -> Self {
        unsafe { std::env::set_var("BRAIN_CHAT_CASCADE", "1") };
        Self
    }
}

impl Drop for Cascade {
    fn drop(&mut self) {
        unsafe { std::env::remove_var("BRAIN_CHAT_CASCADE") };
    }
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::await_holding_lock)]
async fn a_closed_page_cancels_the_cascades_silent_turn() {
    let (_lane, _tier) = common::chat_tier::set_chat_model(Some(""));
    let _cascade = Cascade::on();
    helper();
    let dir = tempfile::tempdir().expect("dir");
    let (page, serving) = page_that_asked(state_with_memory(&dir).await, "tiers").await;
    let route = told("cascade-route-");
    let (_, id) = route.split_once(' ').expect("the turn's id");
    let cancel = format!("cancel {id}");
    assert!(!seen().contains(&cancel), "an open page cancels nothing");

    drop(page);
    assert_eq!(told(&cancel), "");
    serving.abort();
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::await_holding_lock)]
async fn a_closed_page_cancels_a_turn_that_is_still_silent() {
    let (_lane, _tier) = common::chat_tier::set_chat_model(Some(""));
    helper();
    let dir = tempfile::tempdir().expect("dir");
    let (mut page, serving) = page_that_asked(state_with_memory(&dir).await, "silent").await;
    let mut read = Vec::new();
    while !String::from_utf8_lossy(&read).contains("event: grounding") {
        let more = tokio::time::timeout(PATIENCE, page.read_buf(&mut read)).await;
        let more = more.expect("the stream begins").expect("read");
        assert!(more > 0, "{}", String::from_utf8_lossy(&read));
    }
    let cancel = format!("cancel {}", told("silent "));
    assert!(!seen().contains(&cancel), "an open page cancels nothing");

    drop(page);
    assert_eq!(told(&cancel), "");
    serving.abort();
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn an_answer_that_arrived_before_the_page_closed_is_stored() {
    let (_lane, _tier) = common::chat_tier::set_chat_model(Some(""));
    helper();
    let dir = tempfile::tempdir().expect("dir");
    let state = state_with_memory(&dir).await;
    let reply = app(state.clone())
        .oneshot(post("/chat/turns", "application/json", asked("answered")))
        .await
        .expect("oneshot");
    let mut page = reply.into_body().into_data_stream();
    let first = page.next().await.expect("a frame").expect("read");
    assert!(first.starts_with(b"event: grounding"), "{first:?}");

    std::fs::write(helper().with_extension("answer"), "").expect("the helper may answer");
    told(&format!("final {}", told("answered ")));
    std::thread::sleep(Duration::from_millis(500));
    drop(page);

    let began = Instant::now();
    let stored = loop {
        let stored: Vec<String> = {
            let conn = state.pool.get().expect("conn");
            let mut rows = conn
                .prepare("SELECT content FROM chat_turns WHERE role = 'assistant'")
                .expect("query");
            rows.query_map([], |row| row.get(0))
                .expect("rows")
                .collect::<Result<_, _>>()
                .expect("contents")
        };
        if !stored.is_empty() || began.elapsed() > PATIENCE {
            break stored;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(stored, [ANSWER]);
}
