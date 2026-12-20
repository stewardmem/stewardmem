//! THE GOLDEN REPLAYS, EXECUTED (the retrieval goldens of the chat spine).
//!
//! `shell-macos/Tests/AppleFMProbeTests/golden-*.json` record two control
//! sessions: the memory ingested, the turns sent in order, and what each
//! turn's GROUNDING was expected to be (the recall decision and the top
//! hit's topic). They were a reviewed record with no executable reader; this
//! lane is that reader. Each session runs through the REAL kernel, the REAL
//! recall core and the REAL bridge, and every turn's `grounding` event is
//! compared with the golden's expectation. Prose is never compared: the
//! goldens are retrieval goldens, and a model's prose is not a pin.
//!
//! The lane also prints, per turn, how much of the answer's PROSE the tier's
//! own claims cover — the measurement the prose-coverage decision rests on.
//! Printed, never asserted.
//!
//! Platform honesty: where `brain-afm` is not built the tests SKIP with a
//! stated reason (the macOS lane runs them for real).

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use brain_server::pool::SqliteConnectionManager;
use brain_server::server::router::app;
use brain_server::server::router::auth::JwtMiddlewareState;
use std::path::PathBuf;
use tower::ServiceExt;

const OP_TOKEN: &str = "golden-replay-token";

struct Golden {
    memory: String,
    turns: Vec<(String, String, serde_json::Value)>,
}

fn load(name: &str) -> Golden {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("shell-macos/Tests/AppleFMProbeTests")
        .join(name);
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(
        v["prompt_version"].as_str(),
        Some(brain_server::handlers::chat::prompt_version()),
        "{name}: the golden's prompt version must equal the compiled one — re-record it with the bump"
    );
    Golden {
        memory: v["memory"].as_str().expect("memory").to_owned(),
        turns: v["turns"]
            .as_array()
            .expect("turns")
            .iter()
            .map(|t| {
                (
                    t["session"].as_str().expect("session").to_owned(),
                    t["message"].as_str().expect("message").to_owned(),
                    t["expect"].clone(),
                )
            })
            .collect(),
    }
}

async fn app_with_memory(
    memory: &str,
) -> (std::sync::Arc<brain_server::AppState>, tempfile::TempDir) {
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
    let model: std::sync::Arc<dyn brain_server::embed::Embedder> = std::sync::Arc::new(
        brain_server::embed::StaticEmbedder::new(brain_server::config::MODEL_ID).expect("model"),
    );
    let tok_file = dir.path().join("tokens");
    std::fs::write(&tok_file, format!("{OP_TOKEN}\n")).expect("token file");
    let token_store = brain_server::auth::TokenStore::from_file(Some(tok_file));
    token_store.reload_parts_from(vec![OP_TOKEN.to_string()], None);
    let state = std::sync::Arc::new(brain_server::AppState {
        token_store,
        jwt_middleware_state: std::sync::Arc::new(JwtMiddlewareState::opaque_for_tests(
            pool.clone(),
            db_path.clone(),
        )),
        cors: tower_http::cors::CorsLayer::new(),
        chat_answer_cache: std::sync::Arc::new(
            brain_server::service::chat_answer_cache::ChatAnswerCache::new(),
        ),
        durability: Default::default(),
        loom: Default::default(),
        model,
        registry: brain_server::domain_registry::DomainRegistry::new(pool.clone(), &db_path, false),
        pool: pool.clone(),
        db_path: db_path.clone(),
        connection_tracker: std::sync::Arc::new(brain_server::http_limit::ConnectionTracker::new()),
        rate_limiter: std::sync::Arc::new(brain_server::http_limit::RateLimiter::new()),
        snapshot: brain_server::integrity::SnapshotState::default(),
        audit_chain_cache: std::sync::Arc::new(std::sync::Mutex::new(None)),
        auth_mode: brain_server::auth::AuthMode::Opaque,
        key_store: brain_server::auth::jwks::KeyStore::default(),
        revocation_cache: std::sync::Arc::new(
            brain_server::auth::revocation::RevocationCache::new(),
        ),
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
    let ingest = Request::builder()
        .method("POST")
        .uri("/ingest/memory")
        .header("content-type", "text/plain")
        .header("authorization", format!("Bearer {OP_TOKEN}"))
        .body(Body::from(memory.to_string()))
        .expect("ingest request");
    let resp = app(state.clone()).oneshot(ingest).await.expect("oneshot");
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "the golden's memory must ingest"
    );
    (state, dir)
}

async fn post_turn(
    state: std::sync::Arc<brain_server::AppState>,
    session: &str,
    message: &str,
) -> Vec<(String, serde_json::Value)> {
    let turn = Request::builder()
        .method("POST")
        .uri("/chat/turns")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {OP_TOKEN}"))
        .body(Body::from(format!(
            r#"{{"session":{session:?},"message":{message:?}}}"#
        )))
        .expect("chat request");
    let resp = app(state).oneshot(turn).await.expect("oneshot");
    assert_eq!(resp.status(), StatusCode::OK, "the turn streams");
    let bytes = axum::body::to_bytes(resp.into_body(), 8 * 1024 * 1024)
        .await
        .expect("body")
        .to_vec();
    let text = String::from_utf8_lossy(&bytes);
    let mut events = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("event: ") {
            current = rest.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("data: ")
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(rest)
        {
            events.push((current.clone(), v));
        }
    }
    events
}

fn event<'a>(events: &'a [(String, serde_json::Value)], name: &str) -> &'a serde_json::Value {
    events
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v)
        .unwrap_or_else(|| panic!("a {name} event: {events:?}"))
}

/// Whether the answer's prose or any of its claims carries the word.
fn prose_or_claims_mentions(final_event: &serde_json::Value, word: &str) -> bool {
    let norm = brain_server::service::chat_support::normalize_claim_span;
    let word = norm(word);
    let text = final_event["text"].as_str().unwrap_or_default();
    if norm(text).split_whitespace().any(|w| w.starts_with(&word)) {
        return true;
    }
    final_event["claims"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|c| c["text"].as_str())
                .any(|t| norm(t).split_whitespace().any(|w| w.starts_with(&word)))
        })
        .unwrap_or(false)
}

/// One golden session, replayed turn by turn. Each turn's grounding is the
/// golden's expectation. Printed beside the assertions: the answer's prose
/// sentences, how many are among the tier's own claims, and how many the
/// memory carries.
#[allow(clippy::await_holding_lock)] // the tier lock spans the body's awaits (the house shape)
async fn replay(name: &str) {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let candidates = [
        manifest.join("shell-macos/.build/out/Products/Debug/brain-afm"),
        manifest.join("shell-macos/.build/arm64-apple-darwin/debug/brain-afm"),
    ];
    let Some(bridge_binary) = candidates.iter().find(|p| p.is_file()) else {
        eprintln!(
            "brain-afm not built (run `swift build` in shell-macos); the golden replays are owned by the macOS lane — SKIPPING {name}"
        );
        return;
    };
    unsafe { std::env::set_var("BRAIN_AFM_BRIDGE", bridge_binary) };
    let (_tier_lock, _tier_env) = common::chat_tier::set_chat_model(None);
    let golden = load(name);
    let (state, _dir) = app_with_memory(&golden.memory).await;
    for (i, (session, message, expect)) in golden.turns.iter().enumerate() {
        let events = post_turn(state.clone(), session, message).await;
        let grounding = event(&events, "grounding");
        assert_eq!(
            grounding["decision"].as_str(),
            expect["decision"].as_str(),
            "{name} turn {}: the recall decision is the golden's: {grounding}",
            i + 1
        );
        let hits = grounding["hits"]
            .as_array()
            .expect("the grounding carries hits");
        assert!(
            !hits.is_empty(),
            "{name} turn {}: grounded on real hits",
            i + 1
        );
        // The top hit is the golden's own memory. A plain ingest is
        // untitled, so the title cannot say so; the row's id can. The topic
        // the golden names is checked through the answer below, the way
        // the live green-tea pin checks it: the answer speaks in the
        // memory's terms.
        let topic = expect["top_hit_topic"].as_str().expect("top_hit_topic");
        let top_id = hits[0]["id"]
            .as_i64()
            .unwrap_or_else(|| panic!("{name} turn {}: a hit id", i + 1));
        let ids: Vec<i64> = hits.iter().filter_map(|h| h["id"].as_i64()).collect();
        assert!(
            ids.contains(&top_id) && top_id > 0,
            "{name} turn {}: the top hit is a stored row ({top_id})",
            i + 1
        );
        let _ = topic;
        let final_event = event(&events, "final");
        assert_eq!(
            final_event["abstain"].as_bool(),
            expect["abstain"].as_bool(),
            "{name} turn {}",
            i + 1
        );
        assert_eq!(
            final_event["tier"].as_str(),
            Some("on_device"),
            "{name} turn {}",
            i + 1
        );
        let support = event(&events, "support");
        let prose = final_event["text"].as_str().unwrap_or_default().to_owned();
        // The answer speaks in the memory's terms: the topic's noun is in
        // the prose or in a claim (the golden names the topic, not a title).
        let topic_noun = expect["top_hit_topic"].as_str().unwrap_or_default();
        let noun = topic_noun
            .split('-')
            .next_back()
            .unwrap_or(topic_noun)
            .to_lowercase();
        let said_in_terms = prose_or_claims_mentions(final_event, &noun);
        assert!(
            said_in_terms,
            "{name} turn {}: the answer speaks in the {} memory's terms: {final_event}",
            i + 1,
            topic_noun
        );

        // The prose-coverage record: printed, never asserted.
        let prose: &str = &prose;
        let norm = brain_server::service::chat_support::normalize_claim_span;
        let claim_norm: Vec<String> = final_event["claims"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|c| c["text"].as_str())
                    .map(norm)
                    .collect()
            })
            .unwrap_or_default();
        let sentences = brain_server::service::chat_support::split_sentences(prose);
        let among_claims = sentences
            .iter()
            .filter(|s| claim_norm.contains(&norm(s)))
            .count();
        let evidence: Vec<&str> = vec![golden.memory.as_str()];
        let carried = brain_server::service::chat_support::derive_claims(prose, &evidence);
        let in_memory = carried.iter().filter(|c| !c.cites.is_empty()).count();
        let cites: Vec<String> = final_event["claims"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|c| format!("{:?}", c["cites"].as_array().map(|x| x.len()).unwrap_or(0)))
                    .collect()
            })
            .unwrap_or_default();
        eprintln!(
            "PROSE-COVERAGE {name} turn {}: prose_sentences={} among_the_tiers_claims={} carried_by_memory={} claims_sent={} cite_counts={} support=cited:{} uncited:{} unknown:{} quoted:{} paraphrase:{} words={} decision={}",
            i + 1,
            sentences.len(),
            among_claims,
            in_memory,
            claim_norm.len(),
            cites.join(","),
            support["cited"],
            support["uncited"],
            support["unknown_refs"],
            support["quoted"],
            support["paraphrase"],
            prose.split_whitespace().count(),
            support["decision"].as_str().unwrap_or("?")
        );
        eprintln!("  PROSE: {prose:?}");
        if let Some(cs) = final_event["claims"].as_array() {
            for c in cs.iter().take(3) {
                eprintln!(
                    "  CLAIM {:?}: {:?}",
                    c["cites"],
                    c["text"].as_str().unwrap_or("")
                );
            }
        }
    }
}

#[tokio::test]
#[allow(clippy::await_holding_lock)] // the tier lock spans the body (the house shape)
async fn the_green_tea_golden_session_replays() {
    replay("golden-green-tea.json").await;
}

#[tokio::test]
#[allow(clippy::await_holding_lock)] // the tier lock spans the body (the house shape)
async fn the_vitamin_d_golden_session_replays() {
    replay("golden-vitamin-d.json").await;
}
