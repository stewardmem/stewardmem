//! THE PROSE-COVERAGE MEASUREMENT (a record, not a gate).
//!
//! The support verdict judges the CLAIMS a tier sends. The answer's PROSE
//! can hold sentences that are not among them, and those are not judged.
//! This lane measures how often that happens on the on-device tier, over
//! varied memories and question shapes, through the REAL kernel, the REAL
//! recall core and the REAL bridge. Every turn prints one line:
//!
//!   sentences   sentences in the answer's prose
//!   among       of those, how many are among the tier's own claims
//!   carried     of those, how many the memory carries (the span law)
//!   uncovered   of those, how many are neither
//!
//! The assertions are only that each turn ran; the measurement is read from
//! the printed lines (`--nocapture`). Where `brain-afm` is not built the
//! test SKIPS with a stated reason.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use brain_server::pool::SqliteConnectionManager;
use brain_server::server::router::app;
use brain_server::server::router::auth::JwtMiddlewareState;
use std::path::PathBuf;
use tower::ServiceExt;

const OP_TOKEN: &str = "prose-coverage-token";

/// Six memories in different shapes: a procedure, a decision record, a
/// first-aid list, a narrative, a schedule, a definition. None is a user's
/// data; all are written for this measurement.
const MEMORIES: [(&str, &str); 6] = [
    (
        "sourdough",
        "To keep a sourdough starter, feed it once a day at room temperature with equal weights of flour and water. Use it for baking when it doubles within six hours of a feed. A starter kept in the refrigerator needs feeding only once a week. If the starter smells of nail polish remover, it is hungry: feed it twice a day for two days. The hooch on top is water and alcohol and can be poured off or stirred back in.",
    ),
    (
        "solar",
        "The household decided in March to install solar panels on the south-facing roof. The array is 4.2 kilowatts and cost 6100 after the grant. The expected payback is seven years. The inverter sits in the garage on the east wall. The system was switched on 14 April and produced 310 kilowatt-hours in its first month.",
    ),
    (
        "first-aid",
        "For a minor burn, cool the area under running cold water for twenty minutes. Do not apply ice, butter or ointment. Cover with cling film that has been run under cold water. Seek medical help if the burn is larger than the patient's hand, is on the face, or causes white or charred skin. Do not burst blisters.",
    ),
    (
        "trip",
        "In September we took the night train to Vienna. The couchette had four beds and we shared with an older couple from Linz. We arrived at six in the morning and breakfasted at a cafe near the cathedral. It rained for the first two days and then turned warm. The best meal was schnitzel at a restaurant the couple had recommended.",
    ),
    (
        "allotment",
        "The allotment committee meets on the first Tuesday of each month at seven in the shed. The annual show is on the third Saturday of August. Plot inspections happen in May and September. The water is turned off from the first of November. Members pay twelve pounds a year, due at the April meeting.",
    ),
    (
        "photosynthesis",
        "Photosynthesis is the process by which green plants make glucose from carbon dioxide and water, using light energy absorbed by chlorophyll. Oxygen is released as a by-product. It happens in the chloroplasts of the leaf cells. Without it there would be almost no food and very little oxygen on Earth.",
    ),
];

/// Three question shapes per memory: a plain ask, a "what and why", and an
/// open invitation to write at length (the shape that produced framing
/// prose in the first probes).
const QUESTIONS: [&str; 3] = [
    "What does my memory say about this?",
    "Explain, step by step, what my memory says I should do, and why.",
    "Write a complete guide of about 600 words from my memory, in sections.",
];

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
    let ingest = Request::builder()
        .method("POST")
        .uri("/ingest/memory")
        .header("content-type", "text/plain")
        .header("authorization", format!("Bearer {OP_TOKEN}"))
        .body(Body::from(memory.to_string()))
        .expect("ingest request");
    let resp = app(state.clone()).oneshot(ingest).await.expect("oneshot");
    assert_eq!(resp.status(), StatusCode::OK, "the memory must ingest");
    std::mem::forget(dir);
    state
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

fn event<'a>(
    events: &'a [(String, serde_json::Value)],
    name: &str,
) -> Option<&'a serde_json::Value> {
    events.iter().find(|(n, _)| n == name).map(|(_, v)| v)
}

#[tokio::test]
#[allow(clippy::await_holding_lock)] // the tier lock spans the body (the house shape)
async fn prose_coverage_on_the_on_device_tier_is_recorded() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let candidates = [
        manifest.join("shell-macos/.build/out/Products/Debug/brain-afm"),
        manifest.join("shell-macos/.build/arm64-apple-darwin/debug/brain-afm"),
    ];
    let Some(bridge_binary) = candidates.iter().find(|p| p.is_file()) else {
        eprintln!(
            "brain-afm not built (run `swift build` in shell-macos); the prose-coverage measurement is owned by the macOS lane — SKIPPING"
        );
        return;
    };
    unsafe { std::env::set_var("BRAIN_AFM_BRIDGE", bridge_binary) };
    let (_tier_lock, _tier_env) = common::chat_tier::set_chat_model(None);

    let norm = brain_server::service::chat_support::normalize_claim_span;
    let (mut s_total, mut a_total, mut c_total, mut u_total, mut turns) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut supported_without_carriage = 0usize;
    for (topic, memory) in MEMORIES {
        let state = app_with_memory(memory).await;
        for (qi, question) in QUESTIONS.iter().enumerate() {
            let session = format!("pc-{topic}-{qi}");
            let events = post_turn(state.clone(), &session, question).await;
            let Some(final_event) = event(&events, "final") else {
                eprintln!("PROSE-COVERAGE {topic} q{qi}: NO FINAL: {events:?}");
                continue;
            };
            let support = event(&events, "support");
            let prose = final_event["text"].as_str().unwrap_or_default();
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
            let sentences_n = sentences.len();
            let evidence: Vec<&str> = vec![memory];
            let derived = brain_server::service::chat_support::derive_claims(prose, &evidence);
            let among: Vec<bool> = sentences
                .iter()
                .map(|s| claim_norm.contains(&norm(s)))
                .collect();
            let carried: Vec<bool> = derived
                .iter()
                .take(sentences.len())
                .map(|c| !c.cites.is_empty())
                .collect();
            let is_covered = |i: usize| {
                among.get(i).copied().unwrap_or(false) || carried.get(i).copied().unwrap_or(false)
            };
            let n_among = among.iter().filter(|b| **b).count();
            let n_carried = carried.iter().filter(|b| **b).count();
            let n_uncovered = (0..sentences.len()).filter(|&i| !is_covered(i)).count();
            turns += 1;
            s_total += sentences.len();
            a_total += n_among;
            c_total += n_carried;
            u_total += n_uncovered;
            eprintln!(
                "PROSE-COVERAGE {topic} q{qi}: abstain={} sentences={sentences_n} among={n_among} \
                 carried={n_carried} uncovered={n_uncovered} claims_sent={} words={} decision={}",
                final_event["abstain"],
                claim_norm.len(),
                prose.split_whitespace().count(),
                support.and_then(|s| s["decision"].as_str()).unwrap_or("?")
            );
            for (i, s) in sentences.iter().enumerate() {
                if !is_covered(i) {
                    eprintln!("    UNCOVERED: {s:?}");
                }
            }
            let decision = support.and_then(|s| s["decision"].as_str()).unwrap_or("");
            if decision == "supported" {
                // Every claim's cites index a hit the kernel sent, and the
                // kernel sent the one memory: so each claim is carried.
                let uncarried = final_event["claims"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter(|c| c["cites"].as_array().is_none_or(|x| x.is_empty()))
                            .count()
                    })
                    .unwrap_or(0);
                supported_without_carriage += uncarried;
            }
        }
    }
    eprintln!(
        "PROSE-COVERAGE TOTAL turns={turns} sentences={s_total} among={a_total} carried={c_total} uncovered={u_total}"
    );
    assert!(turns > 0, "the measurement ran");
    // What must ALWAYS hold, whatever the model writes: an answer that
    // answered (no abstain) judged Supported has every claim it sent
    // carried by the memory it was given. That is the verdict's own law,
    // seen end to end on real turns. The prose measurement above is a
    // record; this is the pin.
    assert_eq!(
        supported_without_carriage, 0,
        "a Supported answer had a claim the memory does not carry"
    );
}
