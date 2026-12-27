//! THE ZERO-CLAIM PINS: a tier without the claim schema cannot be labelled
//! supported by vacuity.
//!
//! An MLX tier's final is `abstain:false, claims:[]` — the bridge's own
//! additive defaults, because that tier has no guided claim schema yet. The
//! support verdict judges the claims it is given, and over an empty list
//! every branch falls through to `supported`. So on such a tier every
//! answer read "Grounded: every claim cites the memory it came from" with
//! nothing checked behind it.
//!
//! The fix is in the kernel, not the tier: when a final carries no claims
//! and does not abstain, the kernel derives the claims from the answer's
//! own sentences by the shared span law (the cascade judge's law), and
//! judges those. A sentence the memory carries is a cited claim; one it
//! does not carry is an uncited claim, and the verdict says so.
//!
//! The lane is SELF-CONTAINED (the `chat_writer_refusal.rs` shape): a stub
//! child speaking the bridge's line protocol, pinned with
//! `BRAIN_AFM_BRIDGE`, in this target's own process so the stub is the only
//! bridge it ever spawns. The stub answers every `turn` with the MLX shape
//! and a fixed two-sentence answer: one sentence the stored memory carries,
//! one it does not.

mod common;

use axum::body::Body;
use brain_server::pool::SqliteConnectionManager;
use brain_server::server::router::app;
use brain_server::server::router::auth::JwtMiddlewareState;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock};
use tower::ServiceExt;

const OP_TOKEN: &str = "zero-claim-pins-token";

/// The stored memory: one fact, in the words the answer's first sentence
/// repeats.
const MEMORY: &str = "Green tea is made from Camellia sinensis leaves that are steamed soon after picking, which preserves catechins like EGCG.";

/// The stub's answer: the first sentence is carried by the memory, the
/// second by nothing in it.
const CARRIED_SENTENCE: &str =
    "Green tea is made from Camellia sinensis leaves that are steamed soon after picking.";
const INVENTED_SENTENCE: &str = "It was first brewed in Belgium in 1642 for the Spanish court.";

static GATE_LOCK: Mutex<()> = Mutex::new(());
static STUB_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();

/// The stub child: answers `capabilities`, finals `prewarm`, and answers
/// every `turn` with the MLX tier's final — `abstain:false`, no claims.
/// `None` = python3 is absent; the pin skips WITH ITS NAME.
fn stub_bridge() -> Option<&'static PathBuf> {
    STUB_PATH
        .get_or_init(|| {
            let Ok(output) = std::process::Command::new("python3").arg("-c").arg("print(1)").output()
            else {
                eprintln!("python3 is absent — the stub bridge cannot run; SKIPPING (the stub owns these pins)");
                return None;
            };
            if !output.status.success() {
                eprintln!("python3 is absent — the stub bridge cannot run; SKIPPING (the stub owns these pins)");
                return None;
            }
            let path = std::env::temp_dir().join(format!("brain-afm-zero-claim-stub-{}.py", std::process::id()));
            std::fs::write(
                &path,
                r#"#!/usr/bin/env python3
import sys, json

ANSWER = "Green tea is made from Camellia sinensis leaves that are steamed soon after picking. It was first brewed in Belgium in 1642 for the Spanish court."
INVENTED = "It was first brewed in Belgium in 1642 for the Spanish court."

def reply(line):
    try:
        req = json.loads(line)
    except Exception:
        return
    rid = req.get("id", "")
    op = req.get("op", "")
    if op == "capabilities":
        print(json.dumps({"id": rid, "ok": True, "window": 4096, "budget": 4096,
                          "languages": ["en"], "pccWindow": 4096, "pccEligible": True,
                          "pccGeneration": "stub", "escalationPermitted": False}), flush=True)
        return
    if op == "prewarm":
        print(json.dumps({"id": rid, "ok": True}), flush=True)
        return
    if op == "turn":
        if req.get("session", "").startswith("empty-"):
            # The kernel must never ask on an empty store. Answer as the
            # on-device model does (no abstain), so the pin fails on the
            # answer's shape if it ever does.
            print(json.dumps({"id": rid, "event": "final", "text": "Sophocles",
                              "abstain": False, "claims": [],
                              "inputTokens": 9, "outputTokens": 2,
                              "tier": "on_device", "turn": 1, "escalationRefused": False}), flush=True)
            return
        if req.get("session", "").startswith(("words-", "turned-", "flipped-")):
            said = {"words": "Leaves steamed after picking preserve EGCG.",
                    "turned": "Leaves steamed before picking preserve EGCG.",
                    "flipped": "Green tea is not made from Camellia sinensis leaves that are steamed soon after picking."
                    }[req["session"].split("-")[0]]
            print(json.dumps({"id": rid, "event": "final", "text": said, "abstain": False,
                              "claims": [{"text": said, "cites": [0]}],
                              "inputTokens": 9, "outputTokens": 9,
                              "tier": "on_device", "turn": 1, "escalationRefused": False}), flush=True)
            return
        said = INVENTED if "Spanish court" in req.get("prompt", "") else ANSWER
        print(json.dumps({"id": rid, "event": "delta", "text": said, "replace": False}), flush=True)
        print(json.dumps({"id": rid, "event": "final", "text": said,
                          "abstain": False, "claims": [],
                          "inputTokens": 20, "outputTokens": 30,
                          "tier": "mlx_native", "turn": 1, "escalationRefused": False}), flush=True)
        return

for line in sys.stdin:
    reply(line)
"#,
            )
            .expect("write the stub bridge script");
            let mut perms = std::fs::metadata(&path).expect("stub metadata").permissions();
            use std::os::unix::fs::PermissionsExt;
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms).expect("chmod the stub");
            Some(path)
        })
        .as_ref()
}

/// The env window: the bridge pinned to the stub, the cascade OFF (the
/// plain chat path is the one under test). Both are removed on drop.
struct StubBridgeEnv;

impl StubBridgeEnv {
    fn set(stub: &PathBuf) -> (MutexGuard<'static, ()>, Self) {
        let guard = GATE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        unsafe {
            std::env::set_var("BRAIN_AFM_BRIDGE", stub);
            std::env::remove_var("BRAIN_CHAT_CASCADE");
            // An MLX id, so the kernel sends `model` and the turn is the
            // shape a real MLX tier produces.
            std::env::set_var("BRAIN_CHAT_MODEL", "qwen3.5-4b-4bit");
        }
        (guard, Self)
    }
}

impl Drop for StubBridgeEnv {
    fn drop(&mut self) {
        unsafe {
            std::env::remove_var("BRAIN_AFM_BRIDGE");
            std::env::remove_var("BRAIN_CHAT_MODEL");
        }
    }
}

async fn app_with_memory(memory: &str) -> std::sync::Arc<brain_server::AppState> {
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
    let ingest = axum::http::Request::builder()
        .method("POST")
        .uri("/ingest/memory")
        .header("content-type", "text/plain")
        .header("authorization", format!("Bearer {OP_TOKEN}"))
        .body(Body::from(memory.to_string()))
        .expect("ingest request");
    let resp = app(state.clone()).oneshot(ingest).await.expect("oneshot");
    assert_eq!(
        resp.status(),
        axum::http::StatusCode::OK,
        "the memory must ingest"
    );
    // The temp dir must outlive `state`; leak it for the process's life.
    std::mem::forget(dir);
    state
}

/// One `/chat/turns` request, parsed into its SSE events.
async fn post_turn(
    state: std::sync::Arc<brain_server::AppState>,
    session: &str,
    message: &str,
) -> Vec<(String, serde_json::Value)> {
    post_body(
        state,
        serde_json::json!({ "session": session, "message": message }),
    )
    .await
}

async fn post_body(
    state: std::sync::Arc<brain_server::AppState>,
    body: serde_json::Value,
) -> Vec<(String, serde_json::Value)> {
    let turn = axum::http::Request::builder()
        .method("POST")
        .uri("/chat/turns")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {OP_TOKEN}"))
        .body(Body::from(body.to_string()))
        .expect("chat request");
    let resp = app(state).oneshot(turn).await.expect("oneshot");
    assert_eq!(
        resp.status(),
        axum::http::StatusCode::OK,
        "the turn streams"
    );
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

fn event<'a>(
    events: &'a [(String, serde_json::Value)],
    name: &str,
) -> Option<&'a serde_json::Value> {
    events.iter().find(|(n, _)| n == name).map(|(_, v)| v)
}

/// THE PIN. A zero-claim final whose answer is half carried by the memory
/// and half not is `partial`, never `supported`; the `final` carries the
/// derived claims, so the shell can dim the sentence nothing backs.
#[allow(clippy::await_holding_lock)] // the env window spans the body's awaits (the house shape)
#[tokio::test]
async fn a_zero_claim_answer_is_judged_by_its_sentences_not_labelled_supported() {
    let Some(stub) = stub_bridge() else {
        eprintln!(
            "SKIPPING: a_zero_claim_answer_is_judged_by_its_sentences_not_labelled_supported (the stub owns it)"
        );
        return;
    };
    let (_lock, _env) = StubBridgeEnv::set(stub);
    let state = app_with_memory(MEMORY).await;
    let events = post_turn(state, "zero-claim-1", "How is green tea made?").await;

    let support = event(&events, "support").expect("a support event");
    assert_eq!(
        support["decision"].as_str(),
        Some("partial"),
        "one sentence carried, one invented: {support}"
    );
    assert_eq!(support["cited"].as_u64(), Some(1), "{support}");
    assert_eq!(support["carried"].as_u64(), Some(1), "{support}");
    assert_eq!(support["uncited"].as_u64(), Some(1), "{support}");

    let final_event = event(&events, "final").expect("a final event");
    let claims = final_event["claims"]
        .as_array()
        .expect("the final carries claims");
    assert_eq!(claims.len(), 2, "one claim per sentence: {claims:?}");
    assert!(
        claims
            .iter()
            .any(|c| c["text"].as_str() == Some(CARRIED_SENTENCE)
                && !c["cites"].as_array().unwrap().is_empty()),
        "the carried sentence cites the memory: {claims:?}"
    );
    assert!(
        claims
            .iter()
            .any(|c| c["text"].as_str() == Some(INVENTED_SENTENCE)
                && c["cites"].as_array().unwrap().is_empty()),
        "the invented sentence cites nothing: {claims:?}"
    );
}

/// The answer cache serves a repeat question without the bridge. The
/// cached answer's claims are the model's raw ones — empty, on this tier —
/// so the cache-hit arm must derive too, or every repeat question would
/// slip back to the vacuous label.
#[allow(clippy::await_holding_lock)] // the env window spans the body's awaits (the house shape)
#[tokio::test]
async fn a_repeated_question_from_the_answer_cache_is_judged_the_same_way() {
    let Some(stub) = stub_bridge() else {
        eprintln!(
            "SKIPPING: a_repeated_question_from_the_answer_cache_is_judged_the_same_way (the stub owns it)"
        );
        return;
    };
    let (_lock, _env) = StubBridgeEnv::set(stub);
    let state = app_with_memory(MEMORY).await;
    // The same (model, prompt) twice: the second is a cache hit and never
    // reaches the stub.
    let first = post_turn(state.clone(), "zero-claim-3", "How is green tea made?").await;
    let second = post_turn(state, "zero-claim-4", "How is green tea made?").await;
    for (label, events) in [("first", &first), ("second (cached)", &second)] {
        let support = event(events, "support").expect("a support event");
        assert_eq!(
            support["decision"].as_str(),
            Some("partial"),
            "{label}: {support}"
        );
        assert_eq!(support["uncited"].as_u64(), Some(1), "{label}: {support}");
    }
    let cached_final = event(&second, "final").expect("a final event");
    assert_eq!(
        cached_final["inputTokens"].as_u64(),
        Some(0),
        "the second turn generated nothing"
    );
    assert_eq!(
        cached_final["claims"].as_array().map(Vec::len),
        Some(2),
        "the cached final carries the derived claims: {cached_final}"
    );
}

/// THE EMPTY-STORE PIN. A question the store holds nothing for is the
/// kernel's own answer, and the bridge is never asked. The gate once
/// passed an `ok` decision with zero hits to the model, which then
/// answered from its own knowledge and reported `abstain: false`. On an
/// `empty-*` session the stub answers as that model does ("Sophocles",
/// no abstain), so if the kernel ever asks, this pin fails on the answer's
/// own shape. Seen red against the old gate: the kernel returned exactly
/// that frame.
#[allow(clippy::await_holding_lock)] // the env window spans the body's awaits (the house shape)
#[tokio::test]
async fn an_empty_store_is_answered_by_the_kernel_and_the_bridge_is_never_asked() {
    let Some(stub) = stub_bridge() else {
        eprintln!(
            "SKIPPING: an_empty_store_is_answered_by_the_kernel_and_the_bridge_is_never_asked (the stub owns it)"
        );
        return;
    };
    let (_lock, _env) = StubBridgeEnv::set(stub);
    let state = app_with_memory("").await;
    let events = post_turn(state, "empty-store-1", "Who wrote Antigone?").await;

    let final_event = event(&events, "final").expect("a final event");
    assert_eq!(
        final_event["abstain"].as_bool(),
        Some(true),
        "the kernel abstains: {final_event}"
    );
    assert_eq!(
        final_event["tier"].as_str(),
        Some("deterministic"),
        "the notice is the kernel's, not a tier's: {final_event}"
    );
    assert!(
        event(&events, "error").is_none(),
        "the bridge was not asked: {:?}",
        event(&events, "error")
    );
    let support = event(&events, "support").expect("a support event");
    assert_eq!(support["decision"].as_str(), Some("abstained"), "{support}");
    assert_eq!(
        event(&events, "delta"),
        None,
        "no prose is streamed for an abstain"
    );
}

/// THE REPLY CAP IS REFUSED BY NAME, BEFORE THE MODEL IS ASKED. The typed
/// answer is a structure; a reply cut off inside it does not decode, and
/// the bridge answers `generation_failed` instead of a short answer
/// (measured: caps from 16 to 96 fail on a one-question turn; 112 is the
/// smallest that produced a final). The kernel used to clamp a too-small
/// request up to 16 and send it. It now refuses with
/// `chat_reply_cap_invalid`, and no turn reaches the bridge.
#[allow(clippy::await_holding_lock)] // the env window spans the body's awaits (the house shape)
#[tokio::test]
async fn a_reply_cap_too_small_for_a_typed_answer_is_refused_before_the_model_is_asked() {
    let Some(stub) = stub_bridge() else {
        eprintln!(
            "SKIPPING: a_reply_cap_too_small_for_a_typed_answer_is_refused_before_the_model_is_asked (the stub owns it)"
        );
        return;
    };
    let (_lock, _env) = StubBridgeEnv::set(stub);
    let state = app_with_memory(MEMORY).await;

    let turn = axum::http::Request::builder()
        .method("POST")
        .uri("/chat/turns")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {OP_TOKEN}"))
        .body(Body::from(
            r#"{"session":"cap-64","message":"How is green tea made?","max_response_tokens":64}"#,
        ))
        .expect("chat request");
    let resp = app(state).oneshot(turn).await.expect("oneshot");
    assert_eq!(
        resp.status(),
        axum::http::StatusCode::BAD_REQUEST,
        "refused, not streamed"
    );
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("body")
        .to_vec();
    let body: serde_json::Value =
        serde_json::from_slice(&bytes).expect("the error envelope is JSON");
    assert_eq!(
        body["error"]["code"].as_str(),
        Some("chat_reply_cap_invalid"),
        "the refusal is named: {body}"
    );
}

fn generated(events: &[(String, serde_json::Value)]) -> bool {
    event(events, "final").expect("a final event")["inputTokens"].as_u64() != Some(0)
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn an_unsupported_answer_is_generated_again_when_the_question_returns() {
    let Some(stub) = stub_bridge() else {
        eprintln!(
            "SKIPPING: an_unsupported_answer_is_generated_again_when_the_question_returns (the stub owns it)"
        );
        return;
    };
    let (_lock, _env) = StubBridgeEnv::set(stub);
    let state = app_with_memory(MEMORY).await;
    for session in ["unsupported-1", "unsupported-2"] {
        let events = post_turn(
            state.clone(),
            session,
            "Was green tea first made for the Spanish court?",
        )
        .await;
        let support = event(&events, "support").expect("a support event");
        assert_eq!(
            support["decision"].as_str(),
            Some("unsupported"),
            "{support}"
        );
        assert!(generated(&events), "{session} was served from the cache");
        assert!(state.chat_answer_cache.is_empty(), "{session} was stored");
    }
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn fresh_bypasses_read_and_write_once() {
    let Some(stub) = stub_bridge() else {
        eprintln!("SKIPPING: fresh_bypasses_read_and_write_once (the stub owns it)");
        return;
    };
    let (_lock, _env) = StubBridgeEnv::set(stub);
    let state = app_with_memory(MEMORY).await;
    for (session, fresh, asked, held) in [
        ("fresh-1", true, true, 0),
        ("fresh-2", false, true, 1),
        ("fresh-3", true, true, 1),
        ("fresh-4", false, false, 1),
    ] {
        let events = post_body(
            state.clone(),
            serde_json::json!({
                "session": session,
                "message": "How is green tea made?",
                "fresh": fresh,
            }),
        )
        .await;
        assert_eq!(generated(&events), asked, "{session}");
        assert_eq!(state.chat_answer_cache.len(), held, "{session}");
    }
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn an_approved_capture_does_not_answer_its_own_question() {
    let Some(stub) = stub_bridge() else {
        eprintln!(
            "SKIPPING: an_approved_capture_does_not_answer_its_own_question (the stub owns it)"
        );
        return;
    };
    let (_lock, _env) = StubBridgeEnv::set(stub);
    let asked = "Who wrote Antigone?";
    let capture =
        format!("Unanswered chat question (abstention capture for human review): {asked}");
    let state = app_with_memory(&capture).await;
    for session in ["empty-capture-1", "empty-capture-2", "empty-capture-2"] {
        let events = post_turn(state.clone(), session, asked).await;
        let grounding = event(&events, "grounding").expect("a grounding event");
        assert_eq!(grounding["hits"], serde_json::json!([]), "{grounding}");
        assert_eq!(grounding["filtered"].as_u64(), Some(1), "{grounding}");
        let final_event = event(&events, "final").expect("a final event");
        assert_eq!(final_event["tier"].as_str(), Some("deterministic"));
        assert_eq!(final_event["abstain"].as_bool(), Some(true));
    }
    let waiting: i64 = state
        .pool
        .get()
        .expect("conn")
        .query_row(
            "SELECT COUNT(*) FROM proposals WHERE status = 'pending'",
            [],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(waiting, 1, "one question, one capture");
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_claim_carried_by_words_is_grounded_on_the_wire_and_partial_in_the_store() {
    let Some(stub) = stub_bridge() else {
        eprintln!(
            "SKIPPING: a_claim_carried_by_words_is_grounded_on_the_wire_and_partial_in_the_store (the stub owns it)"
        );
        return;
    };
    let (_lock, _env) = StubBridgeEnv::set(stub);
    let state = app_with_memory(MEMORY).await;
    for (session, generates) in [("words-1", true), ("words-2", false)] {
        let events = post_turn(state.clone(), session, "What do steamed leaves preserve?").await;
        assert_eq!(generated(&events), generates, "{session}");
        let support = event(&events, "support").expect("a support event");
        assert_eq!(support["quoted"].as_u64(), Some(0), "{support}");
        assert_eq!(support["carried"].as_u64(), Some(1), "{support}");
        assert_eq!(support["decision"].as_str(), Some("supported"), "{support}");
        assert!(support.get("stored").is_none(), "{support}");
        let stored: String = state
            .pool
            .get()
            .expect("conn")
            .query_row(
                "SELECT t.support_decision FROM chat_turns t
                 JOIN chat_sessions s ON s.id = t.session_id
                 WHERE t.role = 'assistant' ORDER BY t.id DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .expect("a stored verdict");
        assert_eq!(stored, "partial", "{session}");
    }
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_claim_that_turns_memory_is_doubted_on_the_wire() {
    let Some(stub) = stub_bridge() else {
        eprintln!("SKIPPING: a_claim_that_turns_memory_is_doubted_on_the_wire (the stub owns it)");
        return;
    };
    let (_lock, _env) = StubBridgeEnv::set(stub);
    let state = app_with_memory(MEMORY).await;
    for (session, question, generates) in [
        ("turned-1", "When are the leaves steamed?", true),
        ("turned-2", "When are the leaves steamed?", false),
        ("flipped-1", "What is green tea made from?", true),
        ("flipped-2", "What is green tea made from?", false),
    ] {
        let events = post_turn(state.clone(), session, question).await;
        assert_eq!(generated(&events), generates, "{session}");
        let support = event(&events, "support").expect("a support event");
        assert_eq!(support["carried"].as_u64(), Some(0), "{support}");
        assert_eq!(support["decision"].as_str(), Some("partial"), "{support}");
        let said = event(&events, "final").expect("a final event");
        let claims = said["claims"].as_array().expect("claims");
        assert_eq!(claims.len(), 2, "{said}");
        assert_eq!(claims[0]["cites"], serde_json::json!([0]), "{said}");
        assert_eq!(claims[1]["cites"], serde_json::json!([]), "{said}");
        assert_eq!(claims[0]["text"], claims[1]["text"], "{said}");
        assert_eq!(said["claimsDerived"].as_bool(), Some(true), "{said}");
    }
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_stored_turn_keeps_the_verdict_it_was_shown_with() {
    let Some(stub) = stub_bridge() else {
        eprintln!("SKIPPING: a_stored_turn_keeps_the_verdict_it_was_shown_with (the stub owns it)");
        return;
    };
    let (_lock, _env) = StubBridgeEnv::set(stub);
    let state = app_with_memory(MEMORY).await;
    for (session, question, generates) in [
        ("words-1", "How are the leaves steamed?", true),
        ("words-2", "How are the leaves steamed?", false),
        ("turned-1", "When are the leaves steamed?", true),
        ("flipped-1", "What is green tea made from?", true),
        ("plain-1", "What do the leaves preserve?", true),
    ] {
        let events = post_turn(state.clone(), session, question).await;
        assert_eq!(generated(&events), generates, "{session}");
        let support = event(&events, "support").expect("a support event");
        let row: String = state
            .pool
            .get()
            .expect("conn")
            .query_row(
                "SELECT grounding_json FROM chat_turns WHERE role = 'assistant'
                 ORDER BY id DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .expect("a stored turn");
        let row: serde_json::Value = serde_json::from_str(&row).expect("json");
        assert_eq!(&row["support"], support, "{session}");
        assert!(row["hits"].is_array(), "{session}: {row}");
    }
}
