//! The memory family: the ingestion/recall CRUD surface, embeddings,
//! quarantine, the graph reads, the domain/profile/role registries, the
//! legacy /ingest + /memory/{id} plugin contract, sources/connectors,
//! verify, suggest, procedure, consolidation, and the HITL proposal
//! queue + GDPR lifecycle (decayed/export/purge). Handlers moved
//! verbatim from main.rs. The 1 GiB import dial's sub-router lives here
//! too — `import_router()` — and MUST be merged after the shared 1 MiB
//! body limit (see mod.rs, the F-49a comment).

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Path, Query, State},
    response::{IntoResponse, Json, Response},
    routing::{delete, get, post},
};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use xxhash_rust::xxh3::{xxh3_64, xxh3_64_with_seed};
use zerocopy::IntoBytes;

use crate::config::{MAX_EXPLAIN_BYTES, MAX_MULTI_GET, MAX_QUERY_LENGTH, MODEL_ID};
use crate::handlers;
use crate::handlers::ump_ops::{News, publish};
use crate::http_limit::process_rss_mib;
use crate::search as search_mod;
use crate::search::{perform_search_with_prf, query::QueryDoc};

use crate::audit;
use crate::server::bootstrap::AppState;
use crate::service::chunk_support;
use crate::service::edge_support;
use crate::{
    chunker, config, domain_router, graph_read, hygiene, linker, screen, sources, trace, vault,
};
use crate::{
    config::{DEFAULT_K, MAX_K, MAX_REQUEST_SIZE},
    http_limit::TrackerEntry,
};
use std::time::Duration as StdDuration;
use tokio::{task, time::timeout};

/// The three legacy surfaces (`/add`, `/ingest/memory`, `/search`) that
/// sit BEFORE the `Deprecation` header route_layer in `mod.rs` — the
/// header's application set is order-frozen (see mod.rs).
pub fn legacy_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/add", post(add_chunk))
        .route("/ingest/memory", post(ingest_memory))
        .route("/search", get(search))
    // Legacy contract markers: `/add` and GET `/search` are superseded by
}

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/embeddings", post(embeddings))
        .route("/ingest/markdown", post(ingest_markdown))
        // The scholarly fetch (IMPROVE07): ONE operator route; an adapter is
        // a FETCHER, never a promoter — the handler calls the REAL markdown
        // door (ingest_markdown) below; no private insert exists to bypass
        // with. OFF unless configured (SA-3); audited per fetch.
        .route("/scholar/fetch", post(scholar_fetch))
        // The audited HITL retraction lift (IMPROVE07 S3): the ONLY act
        // that raises the tiebreak floor. Admin-gated; the act writes its
        // own audit row in-tx (the retention-override precedent).
        .route("/scholar/override", post(scholar_override))
        // The research watch's per-lane tick (IMPROVE08 S3): the ONE
        // route into the deterministic ticker — freshness gate, fetch +
        // parse outside the tx, then ONE BEGIN IMMEDIATE carrying the
        // seen inserts + the gate filings (the ONE seam) + the accounting
        // row + the CHECKED audit row (RW-3: breaking the audit write
        // fails the tick). Admin-gated; the payload is serde-defaulted so
        // the authz matrix's `{}` probe 403s, never 422s.
        .route("/watch/tick", post(watch_tick))
        // The external synthesis provider's ONE explicit per-task act
        // (IMPROVE08 S4, RW-2): the kernel NEVER calls a provider on its
        // own — this route is the only invocation site, Admin-gated, the
        // output lands as a PROPOSAL (source "synthesis") with the
        // provider + model + task named in the deterministic header.
        // Unconfigured → the named research_unconfigured (the OFF posture).
        .route("/research/synthesize", post(research_synthesize))
        .route("/reindex", post(reindex))
        .route("/get/{id}", get(get_chunk))
        .route("/multi-get", post(multi_get))
        // quarantine operator surface. `GET /quarantine` lists
        // flagged chunks; release clears the flag; delete purges the chunk.
        .route("/quarantine", get(list_quarantined))
        .route("/quarantine/{id}/release", post(release_quarantine))
        .route("/quarantine/{id}/delete", post(delete_quarantine))
        .route("/graph/entity/{name}", get(get_entity))
        .route("/graph/relations", get(get_relations))
        .route("/graph/traverse", get(traverse_graph))
        .route("/graph/relationships/{id}/history", get(get_edge_history))
        // Plugin API (contract: API_CONTRACT.md). Wire is locked.
        .route("/recall", post(handlers::recall::recall))
        .route("/ingest", post(handlers::ingest::ingest))
        // the UMP 1.0 HTTP ops binding. Capabilities +
        // `/.well-known/ump.json` are PUBLIC (negotiation handshake); the
        // rest are authz-gated per the §3.3 matrix.
        .route("/memory/{id}", delete(handlers::forget::forget))
        .route(
            "/domains",
            get(handlers::domains::domains).post(handlers::domains::create_domain),
        )
        .route("/domains/{name}", delete(handlers::domains::delete_domain))
        // bulk relabel of chunks across domains (the non-re-ingest
        // fix for the 99%-in-global corpus). A POST on a distinct path, so it
        // cannot collide with the `/domains/{name}` DELETE above.
        .route("/domains/move", post(handlers::domains::move_domains))
        // one-shot recompute sweep over every domain's centroid.
        .route(
            "/domains/recompute",
            post(handlers::domains::recompute_domains),
        )
        // per-domain lifecycle. Vacuum reclaims free pages; export
        // streams a consistent snapshot; import restores a snapshot into a new
        // domain name. `name` is validated inside each handler.
        .route(
            "/domains/{name}/vacuum",
            post(handlers::domains::vacuum_domain),
        )
        .route(
            "/domains/{name}/export",
            get(handlers::domains::export_domain),
        )
        // the preset API. Reads are Read-gated; writes
        // (profile upsert + domain binding) are Admin + audited. Dual-method
        // paths register GET first then POST (the /retention precedent) so the
        // authz source-scan lands on the Admin POST as the conservative check.
        .route("/profiles", get(handlers::profiles::list_profiles))
        .route("/profiles/{name}", get(handlers::profiles::get_profile))
        .route("/profiles/{name}", post(handlers::profiles::upsert_profile))
        .route(
            "/domains/{name}/profile",
            get(handlers::profiles::domain_profile_get),
        )
        .route(
            "/domains/{name}/profile",
            post(handlers::profiles::domain_profile_bind),
        )
        // the role API. Reads are Read-gated; writes
        // (role upsert) are Admin + audited. Dual-method on {name}: GET then
        // POST, so the authz source-scan lands on the Admin POST as the
        // conservative check (the /retention + /profiles precedent).
        .route("/roles", get(handlers::roles::list_roles))
        .route("/roles/{name}", get(handlers::roles::get_role))
        .route("/roles/{name}", post(handlers::roles::upsert_role))
        // legal hold — place/release/list holds that
        // freeze ids against erasure (decay, /purge, DSAR).
        .route("/legal-hold", post(handlers::holds::post_legal_hold))
        .route(
            "/legal-hold/{id}/release",
            post(handlers::holds::release_legal_hold),
        )
        .route("/legal-holds", get(handlers::holds::list_legal_holds))
    // the breach-notification workflow. Human-
    // opened by the DPO role; every event is hash-chained into the audit.
}

#[derive(Deserialize)]
pub struct SearchParams {
    q: String,
    #[serde(default)]
    k: Option<usize>,
    #[serde(default)]
    source: Option<String>,
    /// Comma-separated multi-source OR scope (GET-friendly). Empty = none.
    #[serde(default)]
    sources: Option<String>,
    #[serde(default)]
    since: Option<String>,
    /// Structured query: lexical/keyword terms (exact, code, phrases, `-excl`).
    #[serde(default)]
    lex: Option<String>,
    /// Structured query: semantic intent (used for the dense embedding).
    #[serde(default)]
    vec: Option<String>,
    /// Structured query: caller-supplied hypothetical answer (takes priority
    /// over `vec` for the dense embedding when present).
    #[serde(default)]
    hyde: Option<String>,
    /// Structured query: free-form intent label (recorded for provenance).
    #[serde(default)]
    intent: Option<String>,
    /// Retrieval profile hint (passthrough).
    #[serde(default)]
    profile: Option<String>,
    /// When set, include per-stage telemetry + the query plan in the response.
    #[serde(default)]
    explain: bool,
    /// include quarantined (`flagged`) chunks in results.
    #[serde(default)]
    include_flagged: bool,
    /// point-in-time recall. RFC3339 instant; returns the
    /// revision current at that time (historical mode).
    #[serde(default)]
    as_of: Option<String>,
    /// include structured `Evidence` (time + lifecycle +
    /// links) on every hit.
    #[serde(default)]
    evidence: bool,
    /// target domain. When set, search is scoped to this
    /// domain's pool (multi-db mode) or filtered by the `domain` column (shim
    /// mode). Falls back to "global" when absent.
    #[serde(default)]
    domain: Option<String>,
    /// enable the graph-PPR retriever as a third RRF leg.
    /// Default `true` (the connected multi-hop recall). Callers may pass
    /// `graph=false` per-request; the kill switch is
    /// `BRAIN_RECALL_GRAPH_ENABLED=false`.
    #[serde(default = "crate::config::brain_recall_graph_enabled")]
    graph: bool,
}

#[derive(Deserialize)]
pub struct AddRequest {
    pub text: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default = "default_source")]
    pub source: String,
}

/// the closed `/add` `source` vocabulary for
/// JWT (agent) principals. Values match what `knowledge.source` stores — the
/// search vocabulary (memory|markdown|structured|vault, `search_mod::query::
/// INGEST_KINDS`) plus the connector family kinds mapped from the shipped
/// `CONNECTOR_KINDS`. `manual` is DELIBERATELY EXCLUDED: it is the interactive
/// loopback-only value that derives `origin:human` (`gate::origin_for_source`),
/// so a token-authenticated agent cannot forge human authorship.
const ADD_SOURCES_FOR_JWT: &[&str] = &[
    "memory",
    "markdown",
    "structured",
    "vault",
    // The document-ingest kind (IMPROVE04): chunks extracted from a PDF via
    // POST /ingest/document. `origin_for_source("document")` derives
    // `imported` — an uploaded document is not a trusted local write.
    "document",
    // The scholarly kind (IMPROVE07): publisher-API records through the
    // markdown door. `origin_for_source("scholarly")` derives `imported`
    // unchanged — a fetched record is not a trusted local write.
    "scholarly",
    // Connector family kinds (see src/connector/kind.rs::CONNECTOR_KINDS).
    "github",
    "crm",
    "slack",
    "email",
    "jira",
    "linear",
    "notion",
    "hris",
    "ehr",
    // `watch` and `synthesis` (IMPROVE08) are DELIBERATELY EXCLUDED, the
    // `manual`-exclusion precedent: they are the KERNEL's filing kinds —
    // the tick files watch items through the gate, and /research/synthesize
    // files provider outputs — so a token-authenticated agent must not
    // write source=watch (or =synthesis) through /add and forge the
    // kernel's provenance. INGEST_KINDS gains both (the approved rows'
    // verbatim source); this table does not.
];

#[derive(Serialize, Default)]
struct AddResponse {
    success: bool,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    chunk_id: Option<i64>,
    /// every real inserted rowid from this request
    /// (empty for the single-chunk `/add` path and for no-op/duplicate runs).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    chunk_ids: Vec<i64>,
    /// count of chunks actually inserted.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    entries_added: Option<i64>,
    /// count of dedup-skipped entries.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    duplicates_skipped: Option<i64>,
    /// rows the write-time screen flagged (the `Quarantine`/`Reject`
    /// verdict), so the caller sees the verdict without a /quarantine
    /// round-trip — the discovery surface is no longer the queue alone.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    quarantined_chunk_ids: Vec<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl AddResponse {
    /// Legacy error envelope: `{ success: false, status: "error", error: msg }`.
    /// The shape `/add` and `/ingest/memory` have always returned on failure.
    fn error(msg: impl Into<String>) -> Self {
        Self {
            success: false,
            status: "error".to_string(),
            error: Some(msg.into()),
            ..Default::default()
        }
    }
}

fn default_source() -> String {
    "manual".to_string()
}

/// Log-injection seam: scrub control characters from a request-derived value
/// before it reaches a log line. Newlines would let a crafted payload forge
/// log entries; NUL corrupts line-oriented consumers. The scrub routes
/// through the shared `strip_control_chars`, so ANSI/C1 escape sequences no
/// longer reach log VALUES (the historical hand-rolled `\n\r\0` scrub only
/// closed line-forging). Behavior pinned to current for the
/// single-line shape the helper serves: `\n` still becomes a space, `\r`
/// (already stripped by the shared helper) disappears, `\0` is removed, and
/// tab survives (structured log consumers tolerate it). The returned value is
/// for LOGGING only — never a substitute for validating the stored value.
pub(crate) fn sanitize_log_value(v: &str) -> String {
    crate::strip_invisible::strip_control_chars(v).replace('\n', " ")
}

/// A value cleared for a log line, and the ONLY way to get one.
///
/// **Why a newtype.** `sanitize_log_value` had a single production call site
/// and fourteen tests — none of which asserted that any call site USES it. A
/// seam nothing is forced through is a convention, and conventions are what a
/// future author silently violates. Wrapping the sanitised text
/// in a type whose ONLY constructor is [`sanitize_log_value`] makes the safe
/// path the only path: a handler cannot interpolate a raw request-derived
/// identifier into a log line without either naming this type or giving up the
/// `Display` impl `tracing` needs.
///
/// **Bounds law (deliberate, and pinned).** There is no `From<&str>`, no
/// `From<String>`, no `Deref<Target = str>`, no `Default`, and the field is
/// private — so the value cannot be manufactured anywhere but its constructor.
/// Each of those escapes would re-open exactly the hole this type closes, so
/// the round's pin fails if one is ever added.
///
/// `Display` renders the SANITISED form, which is what makes the ergonomic
/// `tracing::warn!("… {}", LogValue::new(&domain))` and the field form
/// `tracing::warn!(domain = %LogValue::new(&domain), "…")` both safe.
pub(crate) struct LogValue(String);

impl LogValue {
    /// The only constructor: sanitize, then wrap.
    pub(crate) fn new(v: &str) -> Self {
        Self(sanitize_log_value(v))
    }
}

impl std::fmt::Display for LogValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum EmbeddingsInput {
    Single(String),
    Batch(Vec<String>),
}

/// cap on `/v1/embeddings` batch size. Bounds the response
/// amplification (each input → 256 floats × 4 bytes in the buffered JSON).
/// 64 is the OpenAI default; matches the upstream contract.
const MAX_EMBEDDING_BATCH: usize = 64;

#[derive(Deserialize)]
pub(crate) struct EmbeddingsRequest {
    #[serde(deserialize_with = "deserialize_input")]
    input: EmbeddingsInput,
    #[serde(default = "default_model")]
    model: String,
}

fn deserialize_input<'de, D>(deserializer: D) -> Result<EmbeddingsInput, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RawInput {
        Single(String),
        Batch(Vec<String>),
    }

    let raw = RawInput::deserialize(deserializer)?;
    Ok(match raw {
        RawInput::Single(s) => EmbeddingsInput::Single(s),
        RawInput::Batch(v) => EmbeddingsInput::Batch(v),
    })
}

fn default_model() -> String {
    MODEL_ID.to_string()
}

#[derive(Deserialize)]
pub(crate) struct MarkdownPayload {
    content: String,
    title: Option<String>,
    /// absolute file path for vault ingest provenance. When set, the
    /// server treats this as a vault file: dedup + replace are scoped to this
    /// path, and frontmatter/wikilinks are parsed into the knowledge graph.
    #[serde(default)]
    source_path: Option<String>,
    /// Target domain for the ingested content. When set, overrides any
    /// `domain:` key in YAML frontmatter. Falls back to `"global"` when
    /// neither is present.
    #[serde(default)]
    domain: Option<String>,
    /// When true and source_path is set, re-process the file even if content
    /// is unchanged — sweeps existing chunks before re-inserting. Used after
    /// linker upgrades to regenerate the knowledge graph for all docs.
    #[serde(default)]
    replace: bool,
}

#[derive(Deserialize)]
pub(crate) struct RelationsQuery {
    from: Option<String>,
    to: Option<String>,
}

/// graph endpoints read a `?limit=` that is clamped to
/// `MAX_GRAPH_EDGES` (bounded output on the operator Graph surface).
#[derive(Deserialize)]
pub(crate) struct GraphLimit {
    #[serde(default)]
    limit: Option<i64>,
}

#[derive(Deserialize)]
pub(crate) struct TraverseQuery {
    /// Start entity. `name` and `entity` accepted as aliases (the response
    /// field is `entity`, so callers may mirror it back). Docs canonical: `start`.
    #[serde(alias = "name", alias = "entity")]
    start: Option<String>,
    max_depth: Option<u8>,
    /// when true, walk edges across every known domain pool
    /// (labelled per hop). When false (default) the resolved domain only.
    #[serde(default)]
    cross_domain: bool,
    /// bi-temporal point-in-time traversal. RFC3339 or
    /// `YYYY-MM-DD`; edges whose valid-interval (valid_at, invalid_at) does
    /// NOT contain this instant are skipped (Graphiti semantics).
    #[serde(default)]
    at: Option<String>,
    /// restrict the walk to edges whose `relation_type`
    /// matches this value (exact match) or prefix (if it ends with `:`,
    /// e.g. `causes:` for the causal subgraph). Empty/absent = walk all
    /// edge types. Opt-in filter — does not claim causality.
    #[serde(default)]
    kind: Option<String>,
    /// when true, the response includes a `paths` array
    /// with structured per-hop explanations (from_entity, relation, to_entity,
    /// valid_at, invalid_at). The flat `traversal` array stays for back-compat.
    #[serde(default)]
    explain: bool,
}

#[derive(Debug)]
pub enum AppError {
    BadRequest(&'static str),
    NotFound(&'static str),
    /// HTTP 507 — over capacity envelope.
    InsufficientStorage(String),
    /// HTTP 403 — AuthZ gate. The legacy
    /// main.rs write handlers use `AppError`, so the JWT AuthZ gate needs a
    /// 403 channel here (the modern `HandlerError` paths already have one).
    Forbidden(String),
    /// HTTP 409 — an erasure refused by an active legal
    /// hold (the quarantine delete path runs on the legacy `AppError` type).
    Conflict(String),
    /// HTTP 202 — Seatbelt review posture: the write became a pending
    /// proposal instead of inserting. A success-shaped body on a non-error
    /// status (rendered verbatim, no `error` envelope).
    Accepted(serde_json::Value),
    Internal(#[allow(dead_code)] String),
}

impl axum::response::IntoResponse for AppError {
    fn into_response(self) -> axum::response::Response {
        use axum::http::StatusCode;
        // Coerce every arm to `(StatusCode, String)` so the `InsufficientStorage`
        // variant (which carries a dynamic message) type-checks alongside the
        // `&'static str` arms.
        let (status, msg): (StatusCode, String) = match self {
            AppError::BadRequest(s) => (StatusCode::BAD_REQUEST, s.to_string()),
            AppError::NotFound(s) => (StatusCode::NOT_FOUND, s.to_string()),
            AppError::InsufficientStorage(s) => (StatusCode::INSUFFICIENT_STORAGE, s),
            AppError::Forbidden(s) => (StatusCode::FORBIDDEN, s),
            AppError::Conflict(s) => (StatusCode::CONFLICT, s),
            AppError::Accepted(v) => return (StatusCode::ACCEPTED, Json(v)).into_response(),
            // The caller learns nothing, so the log must: without this line a
            // failing ingest left no reason anywhere.
            AppError::Internal(e) => {
                tracing::error!(error = %LogValue::new(&e), "internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal error".to_string(),
                )
            }
        };
        (status, Json(serde_json::json!({ "error": msg }))).into_response()
    }
}

/// capacity guard for the main.rs ingest handlers that use
/// `AppError` (the legacy `/add` + `/ingest/memory`). Returns
/// `AppError::InsufficientStorage` when the envelope is exceeded. Best-effort:
/// fails open if the pool or measurement errors. Mirrors
/// `handlers::guard_capacity` (which uses `HandlerError` for the `/ingest` +
/// `/ingest/markdown` paths).
pub(crate) fn guard_capacity(state: &AppState) -> Result<(), AppError> {
    use crate::capacity::{CapacityEnvelope, capacity_target, classify};
    let Some(conn) = state.pool.get().ok() else {
        return Ok(());
    };
    let docs: usize = conn
        .query_row("SELECT COUNT(*) FROM knowledge", [], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
        .max(0) as usize;
    let db_mib: u64 = crate::capacity::db_size_bytes(&conn) / 1_000_000;
    // CRITICAL: process RSS, not system-wide (see measure_capacity).
    let rss_mib = process_rss_mib();
    let env = CapacityEnvelope::for_target(capacity_target());
    let status = classify(docs, db_mib, rss_mib, &env);
    if status.blocks_writes() {
        return Err(AppError::InsufficientStorage(format!(
            "capacity_exceeded: docs={docs}/{} db_mib={db_mib}/{} rss_mib={rss_mib}/{}",
            env.max_docs, env.max_db_mib, env.max_rss_mib
        )));
    }
    Ok(())
}

#[inline(always)]
pub async fn add_chunk(
    State(s): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    Json(req): Json<AddRequest>,
) -> Response {
    // AuthZ write gate. `/add` is the legacy
    // path — we return its existing `{ success: false, error }` shape rather
    // than a real 403 so the response stays shape-compatible (mirrors the
    // capacity-guard choice below). `None` principal (no JWT) = superuser.
    if let Err(e) =
        crate::handlers::authorize(&principal.0, crate::auth::Action::Write, "", "global")
    {
        return Json(AddResponse::error(e.inner.message)).into_response();
    }
    // capacity guard. `/add` is the legacy path; we return its existing
    // `{ success: false, error }` shape rather than an HTTP 507 so the
    // response stays shape-compatible. The primary paths (`/ingest`,
    // `/ingest/markdown`) return a proper 507 via HandlerError.
    if let Err(AppError::InsufficientStorage(msg)) = guard_capacity(&s) {
        return Json(AddResponse::error(msg)).into_response();
    }

    // strip reasoning/trace blocks from the raw text before
    // it is embedded/stored (manual `/add` is single explicit text, so the
    // skip-pattern drop is not applied here — that's for batch `/ingest/memory`).
    let text = hygiene::strip_reasoning_blocks(req.text.trim());
    if text.trim().is_empty() {
        return Json(AddResponse::error("text cannot be empty")).into_response();
    }
    // `source` is a trust label, not a
    // free-form field. For a JWT (agent) principal the vocabulary is closed —
    // and deliberately EXCLUDES `manual` (the `origin:human` marker,
    // `gate::origin_for_source`): an agent cannot forge human authorship.
    // `manual` stays the loopback/operator default (the interactive path is
    // the one place human provenance is real).
    let source = req.source.trim().to_string();
    // Bounds law (2026-09-11): source is a short trust LABEL, not prose —
    // cap it at both /add write seams' shared ceiling (64 chars, the
    // MAX_SOURCE_PROMPT sibling) so a hostile label can't smuggle payload
    // bulk past the content caps.
    if source.len() > crate::handlers::MAX_SOURCE {
        return Json(AddResponse::error(format!(
            "source exceeds {} bytes",
            crate::handlers::MAX_SOURCE
        )))
        .into_response();
    }
    if principal.0.is_some() && !ADD_SOURCES_FOR_JWT.contains(&source.as_str()) {
        return Json(AddResponse::error(format!(
            "invalid source: '{source}' is not allowed for token-authenticated \
             principals; allowed: {}",
            ADD_SOURCES_FOR_JWT.join("|")
        )))
        .into_response();
    }
    // enforce MAX_CONTENT on the legacy /add path too (its siblings
    // /ingest + /ingest/memory + /ingest/markdown all do). Previously /add
    // relied only on the global MAX_REQUEST_SIZE body limit, which is slightly
    // larger — inconsistent + wrong if the body is split across fields.
    if text.len() > crate::handlers::MAX_CONTENT {
        return Json(AddResponse::error(format!(
            "text exceeds {} bytes",
            crate::handlers::MAX_CONTENT
        )))
        .into_response();
    }

    // Seatbelt (Seatbelt): under BRAIN_WRITE_POSTURE=review the agent-facing
    // write surface proposes instead of inserting — no `knowledge` row until
    // an operator approves.
    if crate::handlers::effective_write_posture(&principal.0) == "review" {
        let proposal = crate::handlers::gate::create_proposal(
            s.clone(),
            principal.0.clone(),
            crate::handlers::gate::ProposalRequest {
                content: text.clone(),
                kind: "fact".to_string(),
                source: Some(source),
                authority: None,
                observed_at: None,
                domain: Some("global".to_string()),
                title: None,
                source_prompt: None,
                origin_context: None,
            },
        )
        .await;
        return proposal
            .map(|p| {
                (
                    axum::http::StatusCode::ACCEPTED,
                    Json(serde_json::json!({
                        "success": true,
                        "status": "proposal_pending",
                        "proposal_id": p.id
                    })),
                )
                    .into_response()
            })
            .unwrap_or_else(axum::response::IntoResponse::into_response);
    }

    // injection screen. Now the full two-layer
    // screen ([`screen::screen`] = blocklist + optional classifier). `Reject`
    // keeps the old HTTP-400 shape; `Quarantine` ingests then flags post-insert;
    // `Allow` disables the screen. The screen runs inside the blocking closure
    // so the (opt-in) classifier never blocks the async runtime.
    let model = Arc::clone(&s.model);
    let pool = s.pool.clone();
    let events = Arc::clone(&s);
    let title = req.title.filter(|t| !t.is_empty());
    // record the creating principal (JWT `sub`) so `/dsar` + `/purge`
    // can locate by subject; a principal-less (opaque) write stamps the
    // fixed loopback-operator label — no stamp-blind rows.
    let owner = crate::handlers::gate::content_owner_stamp(&principal.0);

    let add_future = task::spawn_blocking(move || {
        let screen_result = screen::screen(&text, title.as_deref().unwrap_or(""));
        let quarantine = match screen_result {
            screen::ScreenResult::Reject => {
                return AddResponse::error("Input contains suspicious patterns");
            }
            screen::ScreenResult::Quarantine => true,
            screen::ScreenResult::Clean => false,
        };

        // BIND-FIRST write law: boot binds before the model fetch lands, so a
        // write in the load window meets the caller-skip shape. A write is
        // NOT the deterministic path — the row either carries its vector at
        // commit or refuses BY NAME (the posture, never a bare "generation
        // failed": /health/db answers the state the message names). The
        // bounded wait covers the warm-cache window; a cold first run is the
        // app's named loading posture, not a hung request.
        let embedding = match crate::embed::encode_one_for_write(model.as_ref(), &text) {
            Ok(v) => v,
            Err(state) => {
                return AddResponse::error(format!(
                    "retrieval model not ready ({}) — retry when /health/db reports ready",
                    state.as_str()
                ));
            }
        };
        if embedding.is_empty() {
            return AddResponse::error("Embedding generation failed");
        }

        let content_hash = format!("{:016x}", xxh3_64(text.as_bytes()));
        let mut conn = match pool.get() {
            Ok(c) => c,
            Err(e) => {
                return AddResponse::error(format!("DB connection failed: {}", e));
            }
        };

        let existing = match chunk_support::existing_chunk(&conn, &content_hash, "global") {
            Ok(id) => id,
            Err(e) => return AddResponse::error(format!("Dedupe lookup failed: {e}")),
        };

        if let Some(existing_id) = existing {
            // Name this writer beside the first: deleting the first writer's
            // source, or erasing that person, must not delete this one's fact.
            let recorded = chunk_support::record_writer_alone(
                &mut conn,
                existing_id,
                &chunk_support::Writer {
                    owner: owner.as_deref(),
                    title: title.as_deref(),
                    source: Some(&source),
                    origin: Some(crate::gate::origin_for_source(Some(&source))),
                    flagged: quarantine,
                    ..Default::default()
                },
            );
            if let Err(e) = recorded {
                return AddResponse::error(format!("Recording the duplicate failed: {e}"));
            }
            return AddResponse {
                success: true,
                status: "duplicate".to_string(),
                chunk_id: Some(0),
                ..Default::default()
            };
        }

        let tx = match conn.transaction() {
            Ok(t) => t,
            Err(e) => {
                return AddResponse::error(format!("Transaction failed: {}", e));
            }
        };

        if let Err(e) = tx.execute(
            "INSERT INTO knowledge(content, title, source, content_hash, pii, owner, origin, governance_hash)
             VALUES(?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                text,
                title,
                source,
                content_hash,
                crate::gate::pii_flag(title.as_deref().unwrap_or(""), &text),
                &owner,
                crate::gate::origin_for_source(Some(&source)),
                // governance tuple as STORED: no access_scope/domain columns
                // named here, so both land at the schema defaults.
                crate::service::ingest::governance_hash(
                    owner.as_deref(),
                    "private",
                    "global",
                ),
            ],
        ) {
            return AddResponse::error(format!("Insert failed: {}", e));
        }

        let chunk_id = tx.last_insert_rowid();
        if chunk_id > 0 {
            // under Quarantine policy, flag the row IN-TX, BEFORE the
            // commit (fail-closed posture, documented below) — and a
            // quarantined plant gets NO vector, same gate as the
            // structured-ingest path, so its embedding cannot shadow clean
            // recall from the ANN top-k.
            if let Err(e) = screen::flag_if_quarantined(&tx, chunk_id, quarantine) {
                return AddResponse::error(format!("quarantine flag failed: {e}"));
            }
            if !quarantine {
                // ── store quantized vectors in vec0 (int8 + binary) ────
                if let Err(e) = tx.execute(
                    "INSERT INTO vec_knowledge(knowledge_id, embedding_int8, embedding_bit, source, created_at)
                     VALUES (?1, vec_quantize_int8(?2, 'unit'), vec_quantize_binary(?2), ?3, datetime('now'))",
                    params![chunk_id, embedding.as_bytes(), &source],
                ) {
                    return AddResponse::error(format!("vec0 insert failed: {e}"));
                }
            }

            // raw f32 vectors are no longer written to the legacy
            // `embeddings` JSON column. vec0 (int8 + binary) is the sole write
            // target. The `embeddings` table is retained read-only for one-time
            // backfill of DBs created before the vec0 store existed (see run_migration).

            // audit successful ingest (hash only, never raw text) —
            // INSIDE the tx: the evidence row commits or rolls back WITH
            // the write (the post-commit form was the crash window).
            audit::record(
                &tx,
                audit::AuditKind::Ingest,
                "api",
                &content_hash,
                audit::AuditStatus::Ok,
                &source,
            );

            if let Err(e) = tx.commit() {
                return AddResponse::error(format!("Commit failed: {}", e));
            }
            if !quarantine {
                publish(&events, "remember", chunk_id);
            }

            AddResponse {
                success: true,
                status: "created".to_string(),
                chunk_id: Some(chunk_id),
                ..Default::default()
            }
        } else {
            AddResponse::error("Failed to get chunk_id")
        }
    });

    match timeout(StdDuration::from_secs(30), add_future).await {
        Ok(Ok(resp)) => Json(resp).into_response(),
        Ok(Err(_)) => Json(AddResponse::error("Task join error")).into_response(),
        Err(_) => Json(AddResponse::error("Request timed out")).into_response(),
    }
}

pub async fn search(
    State(s): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    Query(p): Query<SearchParams>,
) -> (axum::http::StatusCode, Json<serde_json::Value>) {
    // AuthZ read gate. Legacy shape — see `/add`.
    // the gate must match the pool the query
    // actually runs against (`p.domain`, defaulting to the caller's tenant
    // domain) — authorizing `global` while querying a foreign pool let a
    // tenant-scoped principal read by name. `None` principal (loopback/
    // opaque) stays superuser; loopback behavior unchanged.
    let target_domain = p
        .domain
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("global");
    if let Err(e) =
        crate::handlers::authorize(&principal.0, crate::auth::Action::Read, "", target_domain)
    {
        return (
            axum::http::StatusCode::OK,
            Json(serde_json::json!({ "success": false, "error": e.inner.message })),
        );
    }
    let q = p.q.trim().to_string();
    if q.len() > MAX_QUERY_LENGTH {
        return (
            axum::http::StatusCode::OK,
            Json(serde_json::json!({ "success": false, "error": "Query too long" })),
        );
    }
    if screen::contains_suspicious_pattern(&q) {
        return (
            axum::http::StatusCode::OK,
            Json(serde_json::json!({
                "success": false,
                "error": "Input contains suspicious patterns"
            })),
        );
    }
    // parse `source` once. Ingest-kind → SQL equality;
    // retrieval-leg → post-fusion filter; "both"/omitted → unrestricted. Unknown
    // values get HTTP 422 before any DB/embed work (the one place this legacy
    // 200-envelope endpoint fails loud, matching `POST /recall`).
    let source_filter = p
        .source
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(search_mod::query::parse_source_filter)
        .transpose();
    let (source_kind, source_leg) = match source_filter {
        Ok(f) => search_mod::query::split_source_filter(f.as_ref()),
        Err(e) => {
            return (
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({ "success": false, "error": e.to_string() })),
            );
        }
    };

    // Lower the legacy GET params into the structured QueryDoc. The old
    // raw `lex` string maps to LexSpec.terms (now FTS5-quoted, strictly safer).
    // The domain label the authorize already validated must also SCOPE the
    // query: in shim mode the pool is shared by every tenant, so without the
    // SQL predicate a `read:<t>/global` principal would rank other tenants'
    // rows. Multi-db mirrors /recall: the pool IS the domain, drop the label.
    let doc_domain = if s.registry.is_multi_db() {
        None
    } else {
        Some(p.domain.clone().unwrap_or_else(|| "global".to_string()))
    };
    let mut doc = QueryDoc {
        q: Some(q.clone()),
        domain: doc_domain,
        k: p.k.map(|k| k as u32),
        source: source_kind,
        sources: p
            .sources
            .iter()
            .flat_map(|s| s.split(','))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        since: p.since.filter(|s| !s.trim().is_empty()),
        vec: p.vec.as_ref().map(|s| s.trim().to_string()),
        hyde: p.hyde.as_ref().map(|s| s.trim().to_string()),
        intent: p.intent.filter(|s| !s.trim().is_empty()),
        profile: p.profile.filter(|s| !s.trim().is_empty()),
        explain: p.explain,
        // Quarantine review is operator posture — non-operators are clamped.
        include_flagged: handlers::review_flags_allowed(&principal.0) && p.include_flagged,
        as_of: p.as_of.filter(|s| !s.trim().is_empty()),
        evidence: p.evidence,
        graph: p.graph,
        ..Default::default()
    };
    if let Some(lex) = p.lex.filter(|s| !s.trim().is_empty()) {
        doc.lex.terms.push(lex);
    }

    let k = doc
        .k
        .map(|k| (k as usize).clamp(1, MAX_K))
        .unwrap_or(DEFAULT_K);
    let (qtext, mut filters) = match doc.into_filters() {
        Ok(pair) => pair,
        Err(e) => {
            return (
                axum::http::StatusCode::OK,
                Json(serde_json::json!({ "success": false, "error": e.to_string() })),
            );
        }
    };
    filters.source_leg = source_leg;
    // The composite record gate (the /recall idiom): a no-role JWT carries
    // its subject as the owner predicate, so legacy /search cannot drop the
    // owner condition the by-id surfaces enforce. Role bundles resolve inside
    // the same gate; loopback/opaque stays unrestricted.
    let record_gate = crate::handlers::gate::record_read_gate(&principal.0, &s.pool);
    filters.access_scopes = record_gate.access_scopes.clone().map(std::sync::Arc::new);
    filters.owner_in = record_gate.owner_in.clone().map(std::sync::Arc::new);

    let model = Arc::clone(&s.model);
    // resolve pool from domain param (defaults to global).
    let pool = match handlers::resolve_domain_pool(&s.registry, p.domain.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            return (
                axum::http::StatusCode::OK,
                Json(serde_json::json!({ "success": false, "error": e.inner.message })),
            );
        }
    };

    let task_filters = filters.clone();
    let task_q = qtext.clone();
    // THE ENRICHMENT CONNECTION COMES FROM THE SAME POOL THE HITS CAME FROM.
    //
    // The search ran against `pool` (the domain's own database) and the
    // enrichment then joined against `s.pool` — the GLOBAL `brain.db`. Ids are
    // per-database, so an id collision attached the GLOBAL database's
    // `heading_path`, `source.uri`, `revision_id`, `valid_from`/`valid_to`,
    // `authority` and `evidence_links` to a hit that was retrieved from another
    // domain's database: metadata and attribution bleed ACROSS the domain
    // boundary, and `source.uri` is a stored path the caller never scoped.
    //
    // `/recall` gets this right (it takes the connection from the target pool),
    // so the two surfaces disagreed. `enrich_pool` closes it.
    let enrich_pool = pool.clone();
    let search_future = task::spawn_blocking(move || {
        perform_search_with_prf(&pool, &*model, task_q.clone(), k, &task_filters).map(
            |(mut results, tel)| {
                // Attach faithful, bounded snippets derived from the query.
                let snippet_q = task_filters
                    .lex
                    .clone()
                    .or_else(|| task_filters.embedding_query.clone())
                    .unwrap_or_else(|| task_q.clone());
                for r in &mut results {
                    r.with_snippet(&snippet_q);
                }
                (results, tel, snippet_q)
            },
        )
    });

    (
        axum::http::StatusCode::OK,
        match timeout(StdDuration::from_secs(8), search_future).await {
            Ok(Ok(Ok((mut results, tel, snippet_q)))) => {
                // Enrich each hit with span + source link + highlights via one
                // batched join (best-effort; enrichment failure must not fail search).
                if let Ok(conn) = enrich_pool.get() {
                    let _ = crate::search::SearchResult::enrich_evidence(
                        &conn,
                        &mut results,
                        &snippet_q,
                        filters.as_of.is_some(),
                    );
                }

                // strip snippet/evidence for flagged hits (after
                // enrichment, which would otherwise re-populate evidence) unless the
                // request opted into flagged rows (operator review path).
                for r in &mut results {
                    screen::suppress_flagged_evidence(r, filters.include_flagged);
                }

                // PII read-projection uniformity — the same
                // `redact_content` gate /recall applies, now on the legacy
                // search surface (loopback/opaque principals stay unmasked).
                // upgrade the search surface from
                // content-only redaction to the full read seam over every stored
                // text field (content, title, snippet, evidence.text/heading) —
                // the same bidi/ZW/markdown-ref boundary `/recall` uses.
                for r in &mut results {
                    r.content = crate::gate::sanitize_read_cow(&r.content, r.pii, &principal.0)
                        .into_owned();
                    r.title = crate::gate::sanitize_read_opt(r.title.take(), r.pii, &principal.0);
                    r.snippet =
                        crate::gate::sanitize_read_opt(r.snippet.take(), r.pii, &principal.0);
                    if let Some(mut ev) = r.evidence.take() {
                        ev.text = crate::gate::sanitize_read_cow(&ev.text, r.pii, &principal.0)
                            .into_owned();
                        if let Some(h) = ev.heading_path {
                            ev.heading_path =
                                crate::gate::sanitize_read_opt(Some(h), r.pii, &principal.0);
                        }
                        r.evidence = Some(ev);
                    }
                }

                // read-event audit for search reads
                // (best-effort, never fails the search the caller asked for).
                if crate::config::audit_read_events(principal.0.is_some())
                    && let Ok(conn) = s.pool.get()
                {
                    let actor = handlers::recall::principal_label(&principal.0);
                    let tenant = handlers::recall::principal_tenant(&principal.0);
                    crate::audit::record_read_event(
                        &conn,
                        crate::audit::AuditKind::Search,
                        &actor,
                        &q,
                        None,
                        &tenant,
                    );
                }

                if p.explain {
                    // Redaction: explain never serializes full `content` beyond
                    // the bounded `evidence.text`/`snippet` windows, so the payload
                    // cannot leak unrelated source text. Drop `content` per result.
                    let mut redacted: Vec<serde_json::Value> = results
                        .iter()
                        .map(serde_json::to_value)
                        .collect::<Result<_, _>>()
                        .unwrap_or_default();
                    for r in redacted.iter_mut() {
                        if let Some(obj) = r.as_object_mut() {
                            obj.remove("content");
                        }
                    }
                    let payload = serde_json::json!({
                        "results": redacted,
                        "telemetry": tel,
                        "query_plan": {
                            "k": k,
                            "lex": filters.lex,
                            "vec": p.vec,
                            "hyde": p.hyde,
                            "intent": filters.intent,
                            "sources": filters.sources.as_ref(),
                            "source": filters.source,
                            "domain": filters.domain,
                            "since": filters.since,
                            "profile": filters.profile,
                            "embedding_query": tel.embedding_query,
                        }
                    });
                    // Hard cap: if the explain payload still exceeds the redaction
                    // budget (e.g. very many hits), return the summary only.
                    if serde_json::to_vec(&payload).map(|b| b.len()).unwrap_or(0)
                        > MAX_EXPLAIN_BYTES
                    {
                        Json(serde_json::json!({
                            "telemetry": tel,
                            "query_plan": {
                                "lex": filters.lex,
                                "vec": p.vec,
                                "hyde": p.hyde,
                                "intent": filters.intent,
                                "sources": filters.sources.as_ref(),
                                "embedding_query": tel.embedding_query,
                                "note": "results omitted: explain payload exceeded size cap",
                            }
                        }))
                    } else {
                        Json(payload)
                    }
                } else {
                    Json(serde_json::json!({ "results": results }))
                }
            }
            Ok(Ok(Err(e))) => Json(serde_json::json!({ "error": e.to_string() })),
            Ok(Err(_)) => Json(serde_json::json!({ "error": "Search task failed" })),
            Err(_) => Json(serde_json::json!({ "error": "Search timed out" })),
        },
    )
}

pub async fn ingest_memory(
    State(s): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    body: Body,
) -> Response {
    // the legacy always-200 JSON-error shell gains
    // two real 4xx rejections for entries that would previously be silently
    // stored or mis-reported; every existing wire shape is unchanged.
    fn error_json(status: &str, message: &str) -> Response {
        (
            axum::http::StatusCode::OK,
            Json(serde_json::json!({ "success": false, "status": status, "message": message })),
        )
            .into_response()
    }
    // AuthZ write gate. Legacy shape — see
    // `/add`. `None` principal (no JWT) = superuser.
    if let Err(e) =
        crate::handlers::authorize(&principal.0, crate::auth::Action::Write, "", "global")
    {
        return error_json("error", &e.inner.message);
    }
    let content = match to_bytes(body, MAX_REQUEST_SIZE).await {
        Ok(b) => match String::from_utf8(b.to_vec()) {
            // Invalid UTF-8 no longer collapses to "Empty content" —
            // it is rejected up front.
            Ok(utf8) => utf8,
            Err(_) => {
                return (
                    axum::http::StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "success": false,
                        "status": "error",
                        "code": "invalid_utf8",
                        "message": "request body is not valid UTF-8"
                    })),
                )
                    .into_response();
            }
        },
        // An over-cap body (the request alone exceeds MAX_REQUEST_SIZE)
        // is a size rejection, not "empty content".
        Err(_) => {
            return (
                axum::http::StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "success": false,
                    "status": "error",
                    "code": "entry_too_large",
                    "message": format!(
                        "request body too large (limit {} bytes)",
                        MAX_REQUEST_SIZE
                    )
                })),
            )
                .into_response();
        }
    };

    let content = content.trim().to_string();
    if content.is_empty() {
        return error_json("error", "Empty content");
    }

    // capacity guard. `/ingest/memory` returns the legacy JSON shape;
    // the primary `/ingest` path returns a proper 507.
    if let Err(AppError::InsufficientStorage(msg)) = guard_capacity(&s) {
        return error_json("error", &msg);
    }

    // Seatbelt (Seatbelt): under BRAIN_WRITE_POSTURE=review the capture
    // proposes instead of inserting — one proposal per request (the raw
    // content), no `knowledge` row until an operator approves.
    if crate::handlers::effective_write_posture(&principal.0) == "review" {
        let proposal = crate::handlers::gate::create_proposal(
            s.clone(),
            principal.0.clone(),
            crate::handlers::gate::ProposalRequest {
                content: content.clone(),
                kind: "fact".to_string(),
                source: Some("memory".to_string()),
                authority: None,
                observed_at: None,
                domain: Some("global".to_string()),
                title: None,
                source_prompt: None,
                origin_context: None,
            },
        )
        .await;
        return proposal
            .map(|p| {
                (
                    axum::http::StatusCode::ACCEPTED,
                    Json(serde_json::json!({
                        "success": true,
                        "status": "proposal_pending",
                        "proposal_id": p.id
                    })),
                )
                    .into_response()
            })
            .unwrap_or_else(axum::response::IntoResponse::into_response);
    }

    let model = Arc::clone(&s.model);
    let pool = s.pool.clone();
    let tracker = std::sync::Arc::clone(&s.connection_tracker);
    // record the creating principal (see add_chunk; the owner stamp).
    let owner = crate::handlers::gate::content_owner_stamp(&principal.0);

    // the two rejections the closure can raise
    // before any write happens. Everything else keeps the legacy wire shape.
    #[derive(Debug)]
    enum MemoryReject {
        EntryTooLarge { len: usize },
        TooManyEntries { count: usize },
    }

    let news = News::new(&s, "remember");
    let ingest_future = task::spawn_blocking(move || -> Result<AddResponse, MemoryReject> {
        // RAII — the slot releases on EVERY exit (return, panic, or the
        // 60 s timeout dropping this task), not just the explicit paths.
        let _tracker_entry = TrackerEntry::new(tracker, "ingest_memory");
        let entries = parse_memory_content(&content);

        // Explicit entry-count bound (the 1 MiB body cap alone would still
        // admit thousands of micro-entries in one linear tx).
        if entries.len() > crate::handlers::MAX_INGEST_ENTRIES {
            return Err(MemoryReject::TooManyEntries {
                count: entries.len(),
            });
        }

        // Per-entry content cap, the same MAX_CONTENT bound `/ingest`
        // and `/add` enforce. All-or-nothing: one oversized entry rejects the
        // whole request with a 400 before any write.
        if let Some(len) = entries
            .iter()
            .find_map(|(t, _)| (t.len() > crate::handlers::MAX_CONTENT).then_some(t.len()))
        {
            return Err(MemoryReject::EntryTooLarge { len });
        }

        if entries.is_empty() {
            return Ok(AddResponse::error("No valid entries found"));
        }

        let mut conn = match pool.get() {
            Ok(c) => c,
            Err(e) => return Ok(AddResponse::error(format!("DB connection failed: {}", e))),
        };

        let mut added = 0;
        let mut duplicates = 0;
        // capture the real inserted rowids so the
        // response can name what it just wrote (the old `entry_id` was the
        // COUNT of added rows — useless for delete/verify round-trips).
        let mut chunk_ids: Vec<i64> = Vec::new();
        let mut quarantined_chunk_ids: Vec<i64> = Vec::new();

        for (text, title) in entries {
            let content_hash = format!("{:016x}", xxh3_64(text.as_bytes()));
            let existing = match chunk_support::existing_chunk(&conn, &content_hash, "global") {
                Ok(id) => id,
                Err(e) => {
                    eprintln!("⚠️ dedupe lookup failed — skipping entry {content_hash}: {e}");
                    continue;
                }
            };

            // prep source/revision identity for this entry before the
            // transaction opens. URI is `manual://{content_hash}` so each
            // distinct memory is its own source (no PII in the URI; stable
            // across re-ingests of the same content). Kind = 'manual' keeps
            // these immune to vault reconcile (which is kind-scoped).
            let source_uri = format!("manual://{content_hash}");
            let revision = sources::compute_revision(&text);
            let title_for_source = title.clone();
            let text_len = text.len();
            // screen each memory entry through the full two-layer
            // screen. Memory keeps its "trusted local write surface" contract —
            // never dropped, but injection-y content is flagged out of
            // retrieval. A `Quarantine` verdict flags the row; a `Reject`
            // verdict — stricter, still never dropped on this surface — also
            // flags: an injection hit the classifier is *confident*
            // about must at minimum be excluded from retrieval under the
            // default Quarantine operational posture, not stored clean.
            // (Explicit `Reject` policy still hard-rejects at the other
            // ingest surfaces via the pre-insert branch — unchanged.)
            let quarantine = matches!(
                screen::screen(&text, title.as_deref().unwrap_or("")),
                screen::ScreenResult::Quarantine | screen::ScreenResult::Reject
            );

            if let Some(existing_id) = existing {
                // The text is stored once, but this memory is named beside its
                // first writer, so deleting that writer's source (or erasing
                // that person) leaves the text for this one.
                let recorded = conn
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .map_err(anyhow::Error::from)
                    .and_then(|tx| {
                        let source_id = sources::upsert_source(
                            &tx,
                            &source_uri,
                            sources::KIND_MANUAL,
                            title.as_deref(),
                        )?;
                        let revision_id = sources::upsert_revision(
                            &tx,
                            source_id,
                            &revision,
                            Some(&content_hash),
                            1,
                            text_len as u64,
                        )?
                        .id();
                        chunk_support::record_writer(
                            &tx,
                            existing_id,
                            &chunk_support::Writer {
                                owner: owner.as_deref(),
                                source_id: Some(source_id),
                                revision_id: Some(revision_id),
                                title: title.as_deref(),
                                source: Some("memory"),
                                origin: Some(crate::gate::origin_for_source(Some("memory"))),
                                authority: Some(f64::from(sources::AUTHORITY_MANUAL)),
                                flagged: quarantine,
                                ..Default::default()
                            },
                        )?;
                        Ok(tx.commit()?)
                    });
                match recorded {
                    Ok(()) => duplicates += 1,
                    // The fail-soft posture of this loop: the entry is neither
                    // counted as added nor as a duplicate, and the log says why.
                    Err(e) => eprintln!("⚠️ recording duplicate {existing_id} failed: {e}"),
                }
                continue;
            }

            let embedding = model.encode_one(&text);
            if embedding.is_empty() {
                continue;
            }

            let tx = match conn.transaction() {
                Ok(t) => t,
                Err(_) => continue,
            };

            if tx
                .execute(
                    "INSERT INTO knowledge(content, title, source, content_hash, pii, owner, origin, governance_hash)
                     VALUES(?, ?, ?, ?, ?, ?, ?, ?)",
                    params![
                        text,
                        title,
                        "memory",
                        content_hash,
                        crate::gate::pii_flag(title.as_deref().unwrap_or(""), &text),
                        &owner,
                        // derive, never hardcode: the origin is a function of
                        // the source kind (the Seatbelt posture label truth).
                        crate::gate::origin_for_source(Some("memory")),
                        // governance tuple as STORED (schema defaults for the
                        // unnamed scope/domain columns).
                        crate::service::ingest::governance_hash(
                            owner.as_deref(),
                            "private",
                            "global",
                        )
                    ],
                )
                .is_err()
            {
                continue;
            }

            let chunk_id = tx.last_insert_rowid();
            if chunk_id > 0 {
                // write to vec0 (int8 + binary quantized). No raw
                // f32 JSON is written to the legacy `embeddings` column.
                // propagate — a chunk stored without
                // its vector is silently degraded (FTS-only retrieval with no
                // embedding to fuse). The entry is skipped, never half-stored.
                if tx
                    .execute(
                        "INSERT INTO vec_knowledge(knowledge_id, embedding_int8, embedding_bit, source, created_at)
                         VALUES (?1, vec_quantize_int8(?2, 'unit'), vec_quantize_binary(?2), 'memory', datetime('now'))",
                        params![chunk_id, embedding.as_bytes()],
                    )
                    .is_err()
                {
                    continue;
                }

                // link this memory to its source + revision. Best-effort
                // inside the tx — a failure here rolls back the whole entry (the
                // chunk INSERT + vec0 INSERT), preserving the invariant that a
                // visible memory always has source linkage. Matches the existing
                // fail-soft style: a failed entry is skipped, not fatal.
                if let Ok(source_id) = sources::upsert_source(
                    &tx,
                    &source_uri,
                    sources::KIND_MANUAL,
                    title_for_source.as_deref(),
                ) && let Ok(outcome) = sources::upsert_revision(
                    &tx,
                    source_id,
                    &revision,
                    Some(&content_hash),
                    1,
                    text_len as u64,
                ) {
                    let revision_id = match outcome {
                        sources::RevisionOutcome::Unchanged(id)
                        | sources::RevisionOutcome::Created { id, .. } => id,
                    };
                    // was `let _ =` + a comment
                    // claiming failure "rolls back the whole entry" — it did
                    // not (the tx committed regardless), so a failed link
                    // stored a visible memory with no source linkage. Now a
                    // linkage/evidence failure skips the entry for real (tx
                    // drops uncommitted), matching the fail-soft style.
                    if sources::link_chunks(
                        &tx,
                        source_id,
                        revision_id,
                        std::slice::from_ref(&chunk_id),
                    )
                    .is_err()
                    {
                        eprintln!("⚠️ source link failed — rolling back chunk {chunk_id}");
                        continue;
                    }
                    // manual memories are observed == valid_from
                    // == now and remain current (valid_to NULL); highest
                    // authority (trusted local write surface).
                    if sources::stamp_evidence(
                        &tx,
                        chunk_id,
                        &jiff::Timestamp::now()
                            .strftime("%Y-%m-%dT%H:%M:%S%.f%:z")
                            .to_string(),
                        None,
                        None,
                        sources::AUTHORITY_MANUAL,
                    )
                    .is_err()
                    {
                        eprintln!("⚠️ evidence stamp failed — rolling back chunk {chunk_id}");
                        continue;
                    }
                }

                // quarantine path only (no Reject branch here —
                // memory is a trusted local write surface; flagging keeps
                // injection-y content out of retrieval without dropping it).
                // Runs inside the tx (Transaction derefs to Connection) so it
                // commits atomically with the chunk.
                // fail closed — if the flag write
                // fails, log and let the tx drop uncommitted (rollback), so an
                // injection hit that MUST be flagged is never stored clean.
                if screen::flag_if_quarantined(&tx, chunk_id, quarantine).is_err() {
                    eprintln!("⚠️ quarantine flag failed — rolling back chunk {chunk_id}");
                    continue;
                }
                // audit successful ingest (hash only) — INSIDE the tx, so the
                // write and its evidence commit or roll back together: the
                // post-commit form was a crash window that left a durable
                // memory with no chain row while verify_chain stayed green
                // (the sibling ingest arm's shape).
                audit::record(
                    &tx,
                    audit::AuditKind::Ingest,
                    "api",
                    &content_hash,
                    audit::AuditStatus::Ok,
                    &source_uri,
                );
                if tx.commit().is_ok() {
                    added += 1;
                    chunk_ids.push(chunk_id);
                    // the verdict surfaces on the response (the register's
                    // visibility-asymmetry row): a caller that just stored
                    // injection-flagged content hears so without a
                    // /quarantine round-trip.
                    if quarantine {
                        quarantined_chunk_ids.push(chunk_id);
                    } else {
                        news.about(chunk_id);
                    }
                }
            }
        }

        // No explicit release — `_tracker_entry` drops on every exit.
        Ok(AddResponse {
            success: true,
            status: "completed".to_string(),
            chunk_id: chunk_ids.first().copied(),
            chunk_ids,
            entries_added: Some(added as i64),
            duplicates_skipped: Some(duplicates as i64),
            quarantined_chunk_ids,
            error: if duplicates > 0 {
                Some(format!("{} duplicates skipped", duplicates))
            } else {
                None
            },
        })
    });

    match timeout(StdDuration::from_secs(60), ingest_future).await {
        Ok(Ok(Ok(resp))) => {
            for &record in &resp.chunk_ids {
                crate::agentloop::tagger::after_write(&s.pool, record);
            }
            let added = resp.entries_added.unwrap_or(0);
            let status = if added == 0 { "unchanged" } else { "success" };
            (
                axum::http::StatusCode::OK,
                Json(serde_json::json!({
                    "status": status,
                    // real first inserted rowid (null when
                    // nothing was added). `entry_id` is the deprecated alias.
                    "chunk_id": resp.chunk_id,
                    "chunk_ids": resp.chunk_ids,
                    "entries_added": added,
                    "duplicates_skipped": resp.duplicates_skipped.unwrap_or(0),
                    // the screen verdict, additive: flagged row ids (empty
                    // when every entry screened clean).
                    "quarantined_chunk_ids": resp.quarantined_chunk_ids,
                    "entry_id": resp.chunk_id,
                    "similarity_score": 1.0
                })),
            )
                .into_response()
        }
        Ok(Ok(Err(MemoryReject::EntryTooLarge { len }))) => (
            axum::http::StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "success": false,
                "status": "error",
                "code": "entry_too_large",
                "message": format!(
                    "memory entry too large ({} chars; limit {})",
                    len,
                    crate::handlers::MAX_CONTENT
                )
            })),
        )
            .into_response(),
        Ok(Ok(Err(MemoryReject::TooManyEntries { count }))) => (
            axum::http::StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "success": false,
                "status": "error",
                "code": "too_many_entries",
                "message": format!(
                    "too many memory entries ({}; limit {})",
                    count,
                    crate::handlers::MAX_INGEST_ENTRIES
                )
            })),
        )
            .into_response(),
        Ok(Err(_)) => (
            axum::http::StatusCode::OK,
            Json(serde_json::json!({ "status": "error", "error": "internal error" })),
        )
            .into_response(),
        Err(_) => {
            // The timed-out clone is dropped here — `_tracker_entry`'s
            // Drop has ALREADY released the slot (the closure itself exits
            // when the task is dropped), so no leak remains to report.
            // spawn_blocking tasks cannot be cancelled mid-flight (honest
            // ceiling: the task keeps running to completion) — but the guard
            // slot it holds is freed at its exit, closing the tracker leak.
            eprintln!("⚠️ ingest_memory timed out after 60s - task dropped");
            (
                axum::http::StatusCode::OK,
                Json(serde_json::json!({ "status": "error", "error": "Ingest timed out" })),
            )
                .into_response()
        }
    }
}

pub(crate) fn parse_memory_content(text: &str) -> Vec<(String, Option<String>)> {
    let mut entries = Vec::new();
    let mut current = String::new();
    let mut title = None;

    for line in text.lines() {
        if line.starts_with("## [") || line.starts_with("##[") {
            if !current.trim().is_empty() {
                entries.push((current.trim().to_string(), title));
            }
            current.clear();
            title = Some(line.trim_start_matches('#').trim().to_string());
        } else {
            current.push_str(line);
            current.push('\n');
        }
    }

    if !current.trim().is_empty() {
        entries.push((current.trim().to_string(), title));
    }

    // strip reasoning/trace blocks; drop entries matching a
    // BRAIN_INGEST_SKIP_PATTERNS prefix (autoCapture dream prompts). Stops the
    // bleeding at the ingest door; historical cleanup is a separate sweep.
    let patterns = hygiene::skip_patterns();
    entries
        .into_iter()
        .filter_map(|(t, title)| hygiene::clean(&t, &patterns).map(|c| (c, title)))
        .collect()
}

/// measure the current capacity utilization and classify it
/// against the active target's envelope. Shared by `/health` (reports it) and
/// the ingest handlers (reject with 507 when `Exceeded`). Returns the measured
/// counts + the classification so callers don't re-query.
///
/// The DB size is measured through the open connection (`page_count ×
/// page_size`, see `capacity::db_size_bytes`) — no filesystem path argument
/// exists on this surface, closing the path-injection seam the analyzer
/// flagged on the previous `fs::metadata(db_path)` shape.
///
/// Read in the caller's `spawn_blocking` context; this fn is pure and
/// side-effect-free so it composes cleanly with the existing health/stats
/// query patterns.
pub fn measure_capacity(conn: &Connection) -> serde_json::Value {
    let target = crate::capacity::capacity_target();
    let envelope = crate::capacity::CapacityEnvelope::for_target(target);
    let docs: usize = conn
        .query_row("SELECT COUNT(*) FROM knowledge", [], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
        .max(0) as usize;
    let db_mib: u64 = crate::capacity::db_size_bytes(conn) / 1_000_000;
    // CRITICAL: measure the *process's own* RSS, not system-wide memory.
    // The envelope's max_rss_mib (320 MB) is a per-process ceiling; using
    // System::used_memory() (system-wide) would always exceed it on any
    // machine with real workload, blocking every write with a spurious 507.
    let rss_mib = process_rss_mib();
    let status = crate::capacity::classify(docs, db_mib, rss_mib, &envelope);
    serde_json::json!({
        "target": match target {
            crate::capacity::CapacityTarget::Desktop => "desktop",
            crate::capacity::CapacityTarget::Jetson => "jetson",
        },
        "docs": docs,
        "max_docs": envelope.max_docs,
        "db_mib": db_mib,
        "max_db_mib": envelope.max_db_mib,
        "rss_mib": rss_mib,
        "max_rss_mib": envelope.max_rss_mib,
        "status": status.as_str(),
    })
}

pub(crate) async fn embeddings(
    State(s): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    Json(req): Json<EmbeddingsRequest>,
) -> Json<serde_json::Value> {
    // AuthZ write gate. Legacy OpenAI-style shape.
    if let Err(e) =
        crate::handlers::authorize(&principal.0, crate::auth::Action::Write, "", "global")
    {
        return Json(serde_json::json!({
            "error": { "message": e.inner.message, "type": "forbidden" }
        }));
    }
    let inputs = match &req.input {
        EmbeddingsInput::Single(s) if s.trim().is_empty() => {
            return Json(serde_json::json!({
                "error": { "message": "input is required", "type": "invalid_request_error" }
            }));
        }
        EmbeddingsInput::Single(s) => vec![s.trim().to_string()],
        EmbeddingsInput::Batch(v) if v.is_empty() => {
            return Json(serde_json::json!({
                "error": { "message": "input is required", "type": "invalid_request_error" }
            }));
        }
        EmbeddingsInput::Batch(v) if v.len() > MAX_EMBEDDING_BATCH => {
            // bound the batch to prevent memory amplification. A
            // 1 MiB body of ~50k short strings produces ~50 MB of buffered
            // JSON response; concurrent calls OOM the server.
            return Json(serde_json::json!({
                "error": {
                    "message": format!("batch exceeds {MAX_EMBEDDING_BATCH} items"),
                    "type": "invalid_request_error"
                }
            }));
        }
        EmbeddingsInput::Batch(v) => v
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
    };

    if inputs.is_empty() {
        return Json(serde_json::json!({
            "error": { "message": "input is required", "type": "invalid_request_error" }
        }));
    }

    let model = Arc::clone(&s.model);
    let model_name = req.model;

    let encode_future = task::spawn_blocking(move || {
        // The Embedder trait takes &[&str]; build the refs from the owned inputs.
        let refs: Vec<&str> = inputs.iter().map(String::as_str).collect();
        model.encode(&refs)
    });

    match timeout(StdDuration::from_secs(30), encode_future).await {
        Ok(Ok(embeddings)) => {
            let total_tokens: usize = embeddings.iter().map(|e| e.len()).sum();
            let data: Vec<_> = embeddings
                .into_iter()
                .enumerate()
                .map(|(i, emb)| serde_json::json!({ "object": "embedding", "embedding": emb, "index": i }))
                .collect();

            Json(serde_json::json!({
                "object": "list",
                "data": data,
                "model": model_name,
                "usage": { "prompt_tokens": total_tokens, "total_tokens": total_tokens }
            }))
        }
        _ => Json(serde_json::json!({
            "error": { "message": "Failed to generate embedding", "type": "server_error" }
        })),
    }
}

// === KNOWLEDGE GRAPH FUNCTIONS ===

pub fn parse_annotations(content: &str) -> Vec<(String, String)> {
    let mut results = Vec::new();
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        if i + 4 <= len && bytes[i] == b'[' && bytes[i + 1] == b'[' {
            let start = i + 2;
            let mut mid = start;
            let mut found = false;

            while mid < len && mid - start < 50 {
                if bytes[mid] == b':' && mid + 1 < len && bytes[mid + 1] == b':' {
                    found = true;
                    break;
                }
                if bytes[mid] == b']' {
                    break;
                }
                mid += 1;
            }

            if found {
                let mut end = mid + 2;
                while end < len && end - start < 100 {
                    if bytes[end] == b']' && end + 1 < len && bytes[end + 1] == b']' {
                        break;
                    }
                    end += 1;
                }

                if end + 1 < len {
                    let relation = String::from_utf8_lossy(&bytes[start..mid])
                        .trim()
                        .to_string();
                    let entity = String::from_utf8_lossy(&bytes[mid + 2..end])
                        .trim()
                        .to_string();

                    if !relation.is_empty()
                        && !entity.is_empty()
                        && relation
                            .chars()
                            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
                        && entity
                            .chars()
                            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
                    {
                        results.push((relation, entity));
                    }
                    i = end + 2;
                    continue;
                }
            }
        }
        i += 1;
    }

    results
}

/// The scholarly-fetch payload (IMPROVE07): exactly ONE identifier
/// (`doi` or `pmid`), and optionally the adapter ("europepmc" | "pubmed";
/// default "auto" = Europe PMC when enabled, else PubMed).
#[derive(Debug, Deserialize)]
pub(crate) struct ScholarFetchPayload {
    #[serde(default)]
    doi: Option<String>,
    #[serde(default)]
    pmid: Option<String>,
    #[serde(default)]
    adapter: Option<String>,
}

fn scholar_error_code(e: &crate::scholar::ScholarError) -> (&'static str, String) {
    use crate::scholar::ScholarError as E;
    match e {
        E::MalformedJson { api } => (
            "scholar_malformed_json",
            format!("{api} response is not valid JSON"),
        ),
        E::WrongSchema { api, field } => (
            "scholar_wrong_schema",
            format!("{api} response has no {field}"),
        ),
        E::EmptyResult { api } => (
            "scholar_empty_result",
            format!("{api} response carries no records"),
        ),
        E::HostRefused => (
            "scholar_host_refused",
            "not an allowlisted scholarly host".to_string(),
        ),
        E::TransportFailed => (
            "scholar_transport_failed",
            "the fetch did not complete".to_string(),
        ),
        E::RateLimited => (
            "scholar_rate_limited",
            "the bounded backoff was exhausted - retry later".to_string(),
        ),
        E::ReplayGap => (
            "scholar_replay_gap",
            "no recorded fixture for this URL".to_string(),
        ),
        E::BadIdentifier => (
            "scholar_bad_identifier",
            "exactly one of doi/pmid is required".to_string(),
        ),
    }
}

/// The named-refusal helper (the document_error shape): every scholarly
/// refusal is a closed code + fixed message - no API bytes in any string.
fn scholar_refuse(
    status: axum::http::StatusCode,
    code: &'static str,
    message: String,
) -> crate::handlers::HandlerError {
    crate::handlers::HandlerError {
        status,
        inner: crate::handlers::ApiError::new(code, message),
    }
}

/// The scholarly fetch route (IMPROVE07). OFF unless configured (SA-3);
/// every on-state fetch writes an audit row (SA-3); the record crosses the
/// EXISTING markdown door by CALLING it - the doors-identical pin reads
/// this call (no private insert exists to bypass with). The retraction
/// signal the fetch carries is the S3 trust floor's input; the lift is
/// only the audited HITL override.
pub(crate) async fn scholar_fetch(
    State(state): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    Json(payload): Json<ScholarFetchPayload>,
) -> Result<Json<serde_json::Value>, crate::handlers::HandlerError> {
    crate::handlers::authorize(&principal.0, crate::auth::Action::Write, "", "global").map_err(
        |e| crate::handlers::HandlerError {
            status: axum::http::StatusCode::FORBIDDEN,
            inner: crate::handlers::ApiError::new("forbidden", e.inner.message),
        },
    )?;

    // The identifier: exactly one of doi/pmid.
    let id = match (&payload.doi, &payload.pmid) {
        (Some(d), None) if !d.trim().is_empty() => {
            crate::scholar::SourceIdentifier::Doi(crate::scholar::normalize_doi(d))
        }
        (None, Some(p)) if !p.trim().is_empty() => {
            crate::scholar::SourceIdentifier::Pmid(p.trim().to_string())
        }
        _ => {
            return Err(scholar_refuse(
                axum::http::StatusCode::BAD_REQUEST,
                "scholar_bad_identifier",
                "exactly one of doi/pmid is required".to_string(),
            ));
        }
    };

    // The profile: unconfigured = OFF (SA-3, the named refusal); partial =
    // the boot validator already made that fatal, so a per-request Err is
    // the same named refusal here.
    let profile = crate::config::ScholarProfile::from_env()
        .map_err(|_| {
            scholar_refuse(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "scholar_config_invalid",
                "the scholar profile is incomplete".to_string(),
            )
        })?
        .ok_or_else(|| {
            scholar_refuse(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "scholar_unconfigured",
                "no scholarly adapter is configured (see docs/SCHOLAR_ADAPTERS.md, section 4)"
                    .to_string(),
            )
        })?;

    // The adapter dispatch. S2 wires the PRIMARY (Europe PMC); the fallback
    // (PubMed) joins in S4 - requesting it before that lands is a named
    // refusal, never a silent reroute.
    enum Selected {
        EuropePmc,
        PubMed,
    }
    let selected = match payload.adapter.as_deref().map(str::trim) {
        None | Some("") | Some("auto") => {
            if profile.epmc_enabled {
                Selected::EuropePmc
            } else if profile.pubmed_enabled {
                Selected::PubMed
            } else {
                return Err(scholar_refuse(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "scholar_adapter_disabled",
                    "no adapter is enabled for auto selection".to_string(),
                ));
            }
        }
        Some("europepmc") => {
            if !profile.epmc_enabled {
                return Err(scholar_refuse(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "scholar_adapter_disabled",
                    "europepmc is not enabled".to_string(),
                ));
            }
            Selected::EuropePmc
        }
        Some("pubmed") => {
            if !profile.pubmed_enabled {
                return Err(scholar_refuse(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "scholar_adapter_disabled",
                    "pubmed is not enabled".to_string(),
                ));
            }
            Selected::PubMed
        }
        Some(_) => {
            return Err(scholar_refuse(
                axum::http::StatusCode::BAD_REQUEST,
                "scholar_unsupported_adapter",
                "adapter must be auto, europepmc, or pubmed".to_string(),
            ));
        }
    };

    let fetched_at = jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%S%.f%:z")
        .to_string();
    let transport = crate::scholar::process_transport(profile.rate_per_sec);
    // The fetch: both arms unify through ONE named-refusal mapping (the
    // EPMC arm returns the raw Result; the PubMed arm adds the secret-file
    // read before its keyed two-step).
    let fetched = match selected {
        Selected::EuropePmc => crate::scholar::fetch_epmc(transport, &id, &fetched_at)
            .await
            .map(|r| (r, "europepmc".to_string())),
        Selected::PubMed => {
            // The secret-file law (S4): the key is read through the
            // provider-secret contract — owner-only permissions, no
            // symlinks, no key inline, never in an error string. A
            // vanished/unreadable key file is the named OFF refusal (the
            // adapter stays OFF rather than degraded — the boot validator
            // already refuses enabled-without-configured, this covers the
            // file disappearing between boot and now).
            let key_path = profile
                .pubmed_key_file
                .as_deref()
                .filter(|p| !p.trim().is_empty())
                .ok_or_else(|| {
                    scholar_refuse(
                        axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        "scholar_adapter_disabled",
                        "pubmed is enabled but its key file is not configured".to_string(),
                    )
                })?;
            let key_file = std::path::PathBuf::from(key_path);
            let key = crate::secret_file::read_owner_only_token(&key_file).map_err(|_| {
                scholar_refuse(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "scholar_secret_file_invalid",
                    "the pubmed key file is invalid (owner-only permissions, no symlink, non-empty)"
                        .to_string(),
                )
            })?;
            // The key rides the request as the E-utilities `api_key` param
            // (the keyed builder), never logged, never echoed.
            let keyed = crate::scholar::fetch_pubmed_keyed(transport, &id, &fetched_at, &key).await;
            keyed.map(|r| (r, "pubmed".to_string()))
        }
    };
    let (mut record, api_name) = fetched.map_err(|e: crate::scholar::ScholarError| {
        // SA-3: the on-state audit row records the OUTCOME — including the
        // failure. Identifier + allowlisted host + outcome only.
        if let Ok(conn) = state.pool.get() {
            crate::audit::record(
                &conn,
                crate::audit::AuditKind::Ingest,
                "scholar_route",
                &scholar_audit_target(&id),
                crate::audit::AuditStatus::Error,
                "scholar_fetch failed before a record resolved",
            );
        }
        let (code, message) = scholar_error_code(&e);
        scholar_refuse(axum::http::StatusCode::SERVICE_UNAVAILABLE, code, message)
    })?;

    // The witness cross-check (IMPROVE07 S3): when the operator configured
    // the polite pool and the record carries a DOI, the Crossref witness
    // refines the audit-grade fields (the notice DOI + date the primary
    // flag lacks) — either lane's exact-vocabulary retraction stands (the
    // honest-data caution, arXiv:2403.13339). A witness failure DEGRADES
    // HONESTLY: the primary's signal stands and the response notes the gap.
    let mut witness_ran = false;
    if let (Some(mailto), Some(doi)) = (profile.crossref_mailto.clone(), record.doi.clone())
        && let Ok(witness) =
            crate::scholar::fetch_crossref_witness(transport, &doi, &mailto, &fetched_at).await
    {
        record = crate::scholar::merge_witness(record, witness);
        witness_ran = true;
    }
    // The fetch audit row (SA-3): the allowlisted host's API, the
    // identifier, the outcome - the operator's evidence that the surface
    // did what it did.
    if let Ok(conn) = state.pool.get() {
        crate::audit::record(
            &conn,
            crate::audit::AuditKind::Ingest,
            "scholar_route",
            &scholar_audit_target(&id),
            crate::audit::AuditStatus::Ok,
            &format!("scholar_fetch {api_name}"),
        );
    }

    // Render (deterministic, zero-token) and cross the REAL markdown door:
    // the door's own handler is CALLED, not copied - title law, caps, the
    // screen, the HITL posture, the ingest audit row all run unchanged.
    let rendered = crate::scholar::render_record_markdown(&record);
    let mut door_payload = serde_json::Map::new();
    door_payload.insert("content".to_string(), serde_json::Value::String(rendered));
    if let Some(t) = record.title.clone() {
        // The interactive-title law: the payload title carries the record's
        // own title (the door enforces the 500-char bound).
        door_payload.insert("title".to_string(), serde_json::Value::String(t));
    }
    let door_payload: MarkdownPayload =
        serde_json::from_value(serde_json::Value::Object(door_payload)).map_err(|_| {
            scholar_refuse(
                axum::http::StatusCode::BAD_REQUEST,
                "scholar_bad_identifier",
                "the rendered record failed the door payload shape".to_string(),
            )
        })?;
    let door = ingest_markdown(State(state), principal, Json(door_payload))
        .await
        .map_err(|e| {
            // The door's own error taxonomy crosses verbatim (the
            // doors-identical law): the AppError's status + message become the
            // refusal shape.
            let (status, message): (axum::http::StatusCode, String) = match &e {
                AppError::BadRequest(m) => (axum::http::StatusCode::BAD_REQUEST, (*m).to_string()),
                AppError::Forbidden(m) => (axum::http::StatusCode::FORBIDDEN, m.clone()),
                AppError::Conflict(m) => (axum::http::StatusCode::CONFLICT, m.clone()),
                AppError::InsufficientStorage(m) => {
                    (axum::http::StatusCode::INSUFFICIENT_STORAGE, m.clone())
                }
                AppError::NotFound(m) => (axum::http::StatusCode::NOT_FOUND, (*m).to_string()),
                AppError::Accepted(v) => (axum::http::StatusCode::ACCEPTED, v.to_string()),
                AppError::Internal(_) => (
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal error".to_string(),
                ),
            };
            crate::handlers::HandlerError {
                status,
                inner: crate::handlers::ApiError::new("scholar_ingest_refused", message),
            }
        })?;

    let mut body = serde_json::Map::new();
    body.insert(
        "fetched".to_string(),
        serde_json::json!({
            "doi": record.doi,
            "pmid": record.pmid,
            "source_api": record.api.as_str(),
            "fetched_at": record.fetched_at,
            "license": record.license,
            "retracted": record.retraction.is_some(),
            "updates_recorded": record.updates.len(),
            "witness": witness_ran,
        }),
    );
    body.insert("ingest".to_string(), door.0);
    Ok(Json(serde_json::Value::Object(body)))
}

/// The audit target for a scholarly fetch: the NORMALIZED identifier -
/// the same identity the dedupe key and plan-08's seen table use.
fn scholar_audit_target(id: &crate::scholar::SourceIdentifier) -> String {
    match id {
        crate::scholar::SourceIdentifier::Doi(d) => format!("doi:{d}"),
        crate::scholar::SourceIdentifier::Pmid(p) => format!("pmid:{p}"),
        crate::scholar::SourceIdentifier::Query(q) => format!("query:{q}"),
    }
}

/// The retraction-lift payload (IMPROVE07 S3): the target document and the
/// lift verb. `lift: true` sets `scholar_meta.retraction_override = true`
/// (the floor rises); `lift: false` removes the key (the floor re-applies).
/// BOTH fields are serde-defaulted — the authz matrix's `{}` probe must
/// clear the extractor and reach the Admin gate (a 403, never a 422 from
/// payload validation ahead of authz); the real fields are validated in
/// the handler, AFTER the gate.
#[derive(Debug, Deserialize)]
pub(crate) struct ScholarOverridePayload {
    #[serde(default)]
    document_id: Option<String>,
    #[serde(default)]
    lift: Option<bool>,
}

/// THE audited HITL retraction lift (IMPROVE07 S3, SA-2). The tiebreak
/// floor reads `scholar_meta.retracted` — this route writes the
/// `retraction_override` key, and NOTHING else does. The act is Admin-
/// gated and writes ONE audit row in-tx (the retention-override
/// precedent: the evidence commits or rolls back WITH the write). A row
/// with no scholarly metadata has nothing to lift — the named refusal.
pub(crate) async fn scholar_override(
    State(state): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    Json(payload): Json<ScholarOverridePayload>,
) -> Result<Json<serde_json::Value>, crate::handlers::HandlerError> {
    crate::handlers::authorize(&principal.0, crate::auth::Action::Admin, "", "global").map_err(
        |e| crate::handlers::HandlerError {
            status: axum::http::StatusCode::FORBIDDEN,
            inner: crate::handlers::ApiError::new("forbidden", e.inner.message),
        },
    )?;
    // Field validation AFTER the gate (the authz matrix's `{}` probe must
    // 403, never 422 — the extractor defaults clear, the handler names the
    // missing fields).
    let Some(raw_doc) = payload
        .document_id
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
    else {
        return Err(scholar_refuse(
            axum::http::StatusCode::BAD_REQUEST,
            "scholar_bad_identifier",
            "document_id is required".to_string(),
        ));
    };
    let doc_id = raw_doc.to_string();
    let Some(lift) = payload.lift else {
        return Err(scholar_refuse(
            axum::http::StatusCode::BAD_REQUEST,
            "scholar_lift_required",
            "lift (true | false) is required".to_string(),
        ));
    };
    let actor = handlers::recall::principal_label(&principal.0);
    let pool = state.pool.clone();
    let result = task::spawn_blocking(
        move || -> Result<Option<String>, crate::handlers::HandlerError> {
            let mut conn = pool
                .get()
                .map_err(|e| crate::handlers::HandlerError::internal(e.to_string()))?;
            // A read-modify-write governance act takes the write lock
            // UPFRONT (BEGIN IMMEDIATE — the domain-move precedent): the
            // flag write and its audit row commit-or-roll-back as one unit
            // under the same discipline as every other transition.
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|e| crate::handlers::HandlerError::internal(e.to_string()))?;
            let meta: Option<String> = tx
                .query_row(
                    "SELECT scholar_meta FROM knowledge WHERE document_id = ?1 LIMIT 1",
                    [&doc_id],
                    |r| r.get(0),
                )
                .map_err(|_| {
                    scholar_refuse(
                        axum::http::StatusCode::NOT_FOUND,
                        "scholar_row_not_found",
                        "no knowledge row carries this document_id".to_string(),
                    )
                })?;
            let Some(raw) = meta else {
                return Err(scholar_refuse(
                    axum::http::StatusCode::CONFLICT,
                    "scholar_no_metadata",
                    "the row carries no scholarly metadata — nothing to lift".to_string(),
                ));
            };
            let mut v: serde_json::Value = serde_json::from_str(&raw).map_err(|_| {
                scholar_refuse(
                    axum::http::StatusCode::CONFLICT,
                    "scholar_meta_unreadable",
                    "the row's scholar_meta is not valid JSON".to_string(),
                )
            })?;
            if lift {
                v["retraction_override"] = serde_json::Value::Bool(true);
            } else {
                if let Some(obj) = v.as_object_mut() {
                    obj.remove("retraction_override");
                }
            }
            let updated = v.to_string();
            chunk_support::set_scholar_meta(&tx, &doc_id, &updated)
                .map_err(|e| crate::handlers::HandlerError::internal(e.to_string()))?;
            // THE ACT IS AUDITED: one row, in-tx (the retention-override
            // precedent). The detail names the verb and the target — no
            // content bytes.
            crate::audit::record(
                &tx,
                crate::audit::AuditKind::Ingest,
                actor.as_str(),
                &doc_id,
                crate::audit::AuditStatus::Ok,
                if lift {
                    "retraction_override lifted"
                } else {
                    "retraction_override removed"
                },
            );
            tx.commit()
                .map_err(|e| crate::handlers::HandlerError::internal(e.to_string()))?;
            Ok::<Option<String>, crate::handlers::HandlerError>(Some(updated))
        },
    )
    .await
    .map_err(|_| crate::handlers::HandlerError::internal("Task join error".to_string()))??;
    Ok(Json(serde_json::json!({
        "success": true,
        "document_id": payload.document_id,
        "lift": lift,
        "scholar_meta": result,
    })))
}

/// `POST /watch/tick` — the research watch's per-lane tick (IMPROVE08 S3).
///
/// Admin-gated (the tick files proposals and writes the seen-state — a
/// governed act, the case_run posture). The payload is serde-defaulted and
/// validated AFTER the gate: the authz matrix's `{}` probe must land in the
/// 403 pass cell, never the extractor's 422 (the S4 lesson, now a
/// convention). The tick is per-lane (`{ lane: "name" }`); the transport is
/// the replay corpus unless `BRAIN_WATCH_LIVE_PROBE=1` (the operator-gated
/// live arm — the 07 ocr-real dual, inherited; CI never fetches, RW-6).
#[derive(Debug, Deserialize)]
pub(crate) struct WatchTickPayload {
    /// The lane name (the `watch_configs.name` row). Absent → the named
    /// 400 AFTER the gate.
    #[serde(default)]
    pub lane: Option<String>,
}

fn watch_refuse(
    status: axum::http::StatusCode,
    code: &'static str,
    message: String,
) -> crate::handlers::HandlerError {
    crate::handlers::HandlerError {
        status,
        inner: crate::handlers::ApiError::new(code, message),
    }
}

fn watch_error_status(e: &crate::watch::WatchError) -> axum::http::StatusCode {
    use crate::watch::WatchError as W;
    match e {
        W::LaneHostRequired
        | W::LaneNameInvalid
        | W::SourceKindInvalid(_)
        | W::DestinationInvalid
        | W::CadenceInvalid
        | W::ArxivCadenceTooShort => axum::http::StatusCode::BAD_REQUEST,
        W::LaneHostRefused(_) | W::FetchHostMismatch => axum::http::StatusCode::FORBIDDEN,
        W::LaneDisabled => axum::http::StatusCode::CONFLICT,
        W::FeedTooLarge
        | W::FeedDtdRefused
        | W::FeedMalformed
        | W::FeedWrongSchema
        | W::ArxivErrorEntry(_) => axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        W::TransportFailed => axum::http::StatusCode::BAD_GATEWAY,
        W::ReplayGap | W::AuditWriteFailed | W::Db(_) => {
            axum::http::StatusCode::INTERNAL_SERVER_ERROR
        }
        W::SynthesisOutputTooLarge => axum::http::StatusCode::UNPROCESSABLE_ENTITY,
    }
}

pub(crate) async fn watch_tick(
    State(state): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    Json(payload): Json<WatchTickPayload>,
) -> Result<Json<serde_json::Value>, crate::handlers::HandlerError> {
    crate::handlers::authorize(&principal.0, crate::auth::Action::Admin, "", "global").map_err(
        |e| crate::handlers::HandlerError {
            status: axum::http::StatusCode::FORBIDDEN,
            inner: crate::handlers::ApiError::new("forbidden", e.inner.message),
        },
    )?;
    // Field validation AFTER the gate (the `{}`-probe law).
    let Some(lane_name) = payload
        .lane
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty())
    else {
        return Err(watch_refuse(
            axum::http::StatusCode::BAD_REQUEST,
            "watch_lane_required",
            "lane (the watch_configs.name row) is required".to_string(),
        ));
    };

    let actor = handlers::recall::principal_label(&principal.0);
    let model = Arc::clone(&state.model);
    let pool = state.pool.clone();
    let lane_name = lane_name.to_string();
    let fetched_at = jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%S%.f%:z")
        .to_string();
    let now_epoch = jiff::Timestamp::now().as_second();

    let report = task::spawn_blocking(
        move || -> Result<crate::watch::TickReport, crate::handlers::HandlerError> {
            let mut conn = pool
                .get()
                .map_err(|e| crate::handlers::HandlerError::internal(e.to_string()))?;
            let lane = crate::watch::lane_by_name(&conn, &lane_name)
                .map_err(|e| {
                    watch_refuse(
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                        e.code(),
                        e.to_string(),
                    )
                })?
                .ok_or_else(|| {
                    watch_refuse(
                        axum::http::StatusCode::NOT_FOUND,
                        "watch_lane_not_found",
                        "no watch lane carries this name".to_string(),
                    )
                })?;
            // The transport: the replay corpus unless the operator gates
            // the live arm (RW-6 — CI never fetches; the live arm is the
            // recorded dual). The client pins THE lane's host.
            let transport = if std::env::var("BRAIN_WATCH_LIVE_PROBE").as_deref() == Ok("1") {
                crate::watch::WatchTransport::live(&lane.host)
                    .map_err(|e| watch_refuse(watch_error_status(&e), e.code(), e.to_string()))?
            } else {
                crate::watch::WatchTransport::replay()
            };
            let ctx = crate::watch::TickContext {
                conn: &mut conn,
                model: model.as_ref(),
                transport: &transport,
                lane,
                actor: actor.clone(),
                now_epoch,
                fetched_at: fetched_at.clone(),
            };
            // run_tick is async (the fetch); drive it on this worker via a
            // short-lived block-on INSIDE the blocking thread — the tick's
            // network leg must not hold a r2d2 conn across awaits on the
            // async runtime.
            let rt = tokio::runtime::Handle::try_current()
                .map_err(|_| crate::handlers::HandlerError::internal("no runtime".to_string()))?;
            rt.block_on(crate::watch::run_tick(ctx))
                .map_err(|e| watch_refuse(watch_error_status(&e), e.code(), e.to_string()))
        },
    )
    .await
    .map_err(|e| crate::handlers::HandlerError::internal(format!("task join error: {e}")))??;

    // The queue signals (the wrapper's posture): one publish per filed
    // proposal, payloads are ids — never content.
    let now = jiff::Timestamp::now().as_second();
    for (id, verdict) in report.proposal_ids.iter().zip(&report.screen_verdicts) {
        crate::alert::publish(
            &state,
            crate::alert::ALERT_KIND_PENDING,
            serde_json::json!({
                "proposal_id": id,
                "screen_verdict": screen::screen_verdict_label(*verdict),
                "created_at": now,
                "expires_at": now + crate::config::proposal_ttl_secs(),
            }),
        );
        crate::alert::publish(
            &state,
            crate::alert::ALERT_KIND_PROPOSAL,
            crate::proposal_events::open(
                crate::proposal_events::ProposalId(*id),
                now + crate::config::proposal_ttl_secs(),
                &format!("watch:{}", report.lane),
            ),
        );
    }

    Ok(Json(serde_json::json!({
        "lane": report.lane,
        "skipped_fresh": report.skipped_fresh,
        "refusal": report.refusal,
        "items_seen": report.accounting.items_seen,
        "deduped": report.accounting.deduped,
        "filed": report.accounting.filed,
        "failed": report.accounting.failed,
        "skipped_fresh_count": report.accounting.skipped_fresh,
        "proposal_ids": report.proposal_ids,
        "audit_id": report.audit_id,
    })))
}

/// `POST /research/synthesize` — the explicit per-task synthesis act
/// (IMPROVE08 S4). Admin-gated (the operator names the research task; the
/// kernel NEVER invokes a provider autonomously — RW-2). The payload is
/// serde-defaulted and validated AFTER the gate (the `{}`-probe law).
/// Unconfigured → the named `research_unconfigured`; the key rides the
/// owner-only secret file (the scholar law — a vanished/bad key is the
/// named refusal, never a degraded call); the output lands as a PROPOSAL
/// (source `synthesis`) through the REAL gate wrapper — never memory.
#[derive(Debug, Deserialize)]
pub(crate) struct ResearchSynthesizePayload {
    /// The research task, e.g. "produce a briefing on X with sources".
    #[serde(default)]
    pub task: Option<String>,
    /// The proposal's domain (the queue scopes by it; default global).
    #[serde(default)]
    pub domain: Option<String>,
}

pub(crate) async fn research_synthesize(
    State(state): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    Json(payload): Json<ResearchSynthesizePayload>,
) -> Result<Json<serde_json::Value>, crate::handlers::HandlerError> {
    crate::handlers::authorize(&principal.0, crate::auth::Action::Admin, "", "global").map_err(
        |e| crate::handlers::HandlerError {
            status: axum::http::StatusCode::FORBIDDEN,
            inner: crate::handlers::ApiError::new("forbidden", e.inner.message),
        },
    )?;
    // Field validation AFTER the gate (the `{}`-probe law).
    let Some(task) = payload
        .task
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    else {
        return Err(watch_refuse(
            axum::http::StatusCode::BAD_REQUEST,
            "research_task_required",
            "task (the research brief) is required".to_string(),
        ));
    };
    if task.chars().count() > crate::handlers::MAX_PROPOSAL_CONTENT {
        return Err(watch_refuse(
            axum::http::StatusCode::BAD_REQUEST,
            "research_task_too_long",
            format!(
                "task exceeds {} chars",
                crate::handlers::MAX_PROPOSAL_CONTENT
            ),
        ));
    }
    // The profile: unconfigured = OFF (the named refusal); partial = the
    // boot validator made it fatal, so a per-request Err is the same named
    // refusal here.
    let profile = crate::config::ResearchProviderProfile::from_env()
        .map_err(|_| {
            watch_refuse(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "research_config_invalid",
                "the research provider profile is incomplete".to_string(),
            )
        })?
        .ok_or_else(|| {
            watch_refuse(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "research_unconfigured",
                "no research provider is configured (see the BRAIN_RESEARCH_PROVIDER_* profile)"
                    .to_string(),
            )
        })?;
    // The secret-file law: the key is read through the owner-only reader
    // (600/0400, no symlink); a vanished/bad key file is the named refusal
    // — OFF, not degraded.
    let key =
        crate::secret_file::read_owner_only_token(std::path::Path::new(&profile.api_key_file))
            .map_err(|e| {
                watch_refuse(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "research_secret_file_invalid",
                    e,
                )
            })?;

    let actor = handlers::recall::principal_label(&principal.0);
    let fetched_at = jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%S%.f%:z")
        .to_string();
    // The act is audited BEFORE the network leg: the evidence row exists
    // even if the provider fails (the failure is itself evidence), the
    // task rides AS A HASH (never plaintext).
    let task_digest = crate::audit::hash(task);
    let audit_detail = format!(
        "research_synthesize provider_host={} model={} task_sha={task_digest}",
        crate::watch::watch_provider_host_of(&profile.base_url),
        profile.model,
    );
    {
        let conn = state.pool.clone();
        let detail = audit_detail.clone();
        let actor2 = actor.clone();
        task::spawn_blocking(move || -> Result<i64, crate::handlers::HandlerError> {
            let conn = conn
                .get()
                .map_err(|e| crate::handlers::HandlerError::internal(e.to_string()))?;
            crate::audit::record_tenant_checked(
                &conn,
                crate::audit::AuditKind::Ingest,
                &actor2,
                &task_digest,
                crate::audit::AuditStatus::Ok,
                &detail,
                crate::audit::DEFAULT_TENANT,
            )
            .map_err(|_| {
                crate::handlers::HandlerError::internal("research audit write failed".to_string())
            })
        })
        .await
        .map_err(|e| crate::handlers::HandlerError::internal(format!("task join error: {e}")))??
    };

    // The ONE provider call (the structural pin's only call site).
    let outcome =
        crate::watch::synthesize_task(&profile.base_url, key.trim(), &profile.model, task)
            .await
            .map_err(|e| watch_refuse(watch_error_status(&e), e.code(), e.to_string()))?;

    // THE OUTPUT LANDS AS A PROPOSAL (RW-2): the REAL gate wrapper — the
    // screen, the bounds, the owner attribution, the alerts — never a
    // private memory write.
    let (content, title) = crate::watch::render_synthesis_proposal(&outcome, task, &fetched_at);
    let filed = crate::handlers::gate::create_proposal_as(
        Arc::clone(&state),
        principal.0.clone(),
        crate::handlers::gate::ProposalRequest {
            content,
            kind: "fact".to_string(),
            source: Some("synthesis".to_string()),
            origin_context: None,
            authority: None,
            observed_at: None,
            domain: payload.domain.clone(),
            title: Some(title),
            source_prompt: None,
        },
        // the PATH-ASSIGNED stamp: the provider's synthesized
        // output is WATCH-authored — the route is one-shot (the task brief
        // rides the content), so the reference names the path.
        crate::handlers::gate::ProposalStamp::new(
            crate::handlers::gate::ProposalOrigin::Watch,
            "watch-synthesis",
        ),
    )
    .await?;

    let _ = audit_detail;
    Ok(Json(serde_json::json!({
        "proposal_id": filed.id,
        "status": filed.status,
        "provider_host": outcome.host,
        "model": outcome.model,
        "output_chars": outcome.output.chars().count()
    })))
}

pub(crate) async fn ingest_markdown(
    State(state): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    Json(payload): Json<MarkdownPayload>,
) -> Result<Json<serde_json::Value>, AppError> {
    // AuthZ write gate. This is the primary
    // vault ingest path, so it gets a proper HTTP 403 via AppError::Forbidden.
    // `None` principal (no JWT) = superuser.
    crate::handlers::authorize(&principal.0, crate::auth::Action::Write, "", "global")
        .map_err(|e| AppError::Forbidden(e.inner.message))?;
    // capacity guard — the primary vault ingest path returns a proper
    // HTTP 507 when the envelope is exceeded.
    guard_capacity(&state)?;

    // vault semantics. Frontmatter is stripped before chunking (never
    // useful prose to embed); wikilinks and tags/aliases become KG edges.
    let (yaml, body) = vault::split_frontmatter(&payload.content);
    let fm = vault::parse_frontmatter(&yaml);
    let content = if yaml.is_empty() {
        payload.content.clone()
    } else {
        body
    };

    let source_path = payload
        .source_path
        .clone()
        .filter(|s| !s.trim().is_empty() && search_mod::is_client_safe_uri(s));

    // Title precedence depends on the caller:
    //   - vault ingest (source_path set): frontmatter title > filename fallback.
    //   - interactive add (no source_path): explicit payload title > frontmatter.
    let title = if source_path.is_some() {
        fm.title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| payload.title.clone().filter(|t| !t.trim().is_empty()))
            .unwrap_or_default()
    } else {
        payload
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| fm.title.clone())
            .unwrap_or_default()
    };

    if content.len() > 1_000_000 {
        return Err(AppError::BadRequest("Content too large (max 1MB)"));
    }
    if title.len() > 500 {
        return Err(AppError::BadRequest("Title too long (max 500 chars)"));
    }
    if title.is_empty() {
        return Err(AppError::BadRequest("Title is required"));
    }
    // injection screen. Now the full two-layer
    // screen ([`screen::screen`] = blocklist + optional classifier). `Reject`
    // keeps HTTP-400; `Quarantine` (default) proceeds to ingest and flags every
    // inserted chunk; `Allow` disables the screen.
    let screen_result = screen::screen(&content, &title);
    if screen_result == screen::ScreenResult::Reject {
        return Err(AppError::BadRequest("Input contains suspicious patterns"));
    }
    let quarantine_flagged = screen_result == screen::ScreenResult::Quarantine;

    // THE TITLE IS STORED RAW. Escaping is a RENDERING concern: every HTML
    // emission in this tree escapes at output (kb.rs `esc`, the sitemap), so
    // a title escaped here was double-escaped on every public page and —
    // worse — the escaped form was a DIFFERENT byte string on the row: the
    // shell rendered `Green Tea&#x27;s Secret Weapon` verbatim, and the KG
    // doc-node edges carried the escaped lowercase form. Legacy rows that
    // hold the escaped form are decoded once by
    // `migration::decode_legacy_entity_titles` (idempotent); this path now
    // writes the truth.

    // KG edges, document-level (attached to the first chunk):
    //   - inline [[relation::entity]] annotations (legacy)
    //   - wikilink targets (vault): source note `references` target note
    //   - frontmatter tags: note `tagged_with` tag
    //   - frontmatter aliases: alias `alias_of` note
    //   - deterministic linker: auto-discovers entities + typed relationships
    //     from section headings, bold terms, and sentence patterns
    let mut kg_edges: Vec<(String, String, String)> = parse_annotations(&content)
        .into_iter()
        .map(|(rel, ent)| (rel, title.to_lowercase(), ent.to_lowercase()))
        .collect();
    if !content.is_empty() {
        let from = title.to_lowercase();

        // deterministic entity linker — Aho-Corasick backed, zero LLM.
        // Builds vocabulary from document structure, merges in existing entities
        // from the database (cross-document linking), then finds mentions and
        // typed relationship patterns. Code blocks and tables are excluded.
        let code_ranges = linker::find_code_ranges(&content);
        let table_ranges = linker::find_table_ranges(&content);
        let list_bold_ranges = linker::find_list_item_bold_ranges(&content);
        let mut excluded_ranges: Vec<(usize, usize)> = code_ranges;
        excluded_ranges.extend(table_ranges);
        excluded_ranges.extend(list_bold_ranges);
        let mut vocab = linker::extract_vocabulary(&content, &excluded_ranges);
        // Merge existing entities from DB for cross-document recognition.
        if let Ok(conn) = state.pool.get()
            && let Ok(mut stmt) = conn.prepare("SELECT DISTINCT name FROM entities")
            && let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0))
        {
            for row in rows.flatten() {
                vocab.insert(&row);
            }
        }
        // Save entity set before consuming vocab.
        let entity_set: std::collections::HashSet<String> =
            std::collections::HashSet::from_iter(vocab.entities.iter().cloned());
        vocab.finalize();
        let matcher: linker::EntityMatcher = vocab.into();
        let doc_lower = title.trim().to_lowercase();

        for mention in matcher.find_mentions(&content, &excluded_ranges) {
            // Skip self-references (document title matching an entity)
            if mention == doc_lower {
                continue;
            }
            kg_edges.push(("references".to_string(), from.clone(), mention.to_string()));
        }
        // Heading hierarchy → part_of relationships.
        // A heading at level N+1 under a heading at level N creates a
        // `part_of` edge if both are known entities.
        for edge in linker::extract_heading_relationships(&content, &entity_set, &excluded_ranges) {
            if edge.from != doc_lower && edge.to != doc_lower {
                kg_edges.push((edge.relation, edge.from, edge.to));
            }
        }
        // Discover domain-specific verb patterns from this document.
        // min_freq=3 filters out words that happen to appear between entities
        // by accident and keeps genuine relationship verbs. The built-in
        // RELATION_PATTERNS handle the common infrastructure verbs as a fallback.
        let discovered = matcher.discover_verb_patterns(&content, 3, &excluded_ranges);
        let discovered_refs: Vec<(&str, &str)> = discovered
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        for edge in matcher.find_relationships(&content, &excluded_ranges, &discovered_refs) {
            let from_lower = edge.from;
            let to_lower = edge.to;
            // Skip self-references and empty sides
            if from_lower == to_lower || from_lower.is_empty() || to_lower.is_empty() {
                continue;
            }
            kg_edges.push((edge.relation, from_lower, to_lower));
        }

        for target in vault::parse_wikilinks(&content) {
            kg_edges.push((
                "references".to_string(),
                from.clone(),
                target.to_lowercase(),
            ));
        }
        for tag in &fm.tags {
            kg_edges.push(("tagged_with".to_string(), from.clone(), tag.to_lowercase()));
        }
        for alias in &fm.aliases {
            // alias -> note (so a query for the alias resolves to the note).
            kg_edges.push(("alias_of".to_string(), alias.to_lowercase(), from.clone()));
        }
    }
    // Distinct (rel, from, to) — dedup edges from repeated links.
    kg_edges.sort();
    kg_edges.dedup();

    let chunks = chunker::chunk_markdown(&content);
    let document_id = format!("{:016x}", xxh3_64(title.trim().as_bytes()));

    // Resolve domain: explicit payload field > YAML frontmatter > "global".
    let domain = payload
        .domain
        .clone()
        .filter(|d| !d.trim().is_empty())
        .or_else(|| fm.domain.clone().filter(|d| !d.trim().is_empty()))
        .unwrap_or_else(|| "global".to_string());

    // The scholarly vocabulary (IMPROVE07, SA-8): the extended frontmatter
    // keys persist into the row's `scholar_meta` JSON column — the machine
    // retraction flag the trust floor reads. The DOI normalizes through the
    // ONE named normalizer (SA-6); unknown frontmatter keys STILL drop (the
    // vault sink arm is untouched — the extension is the named act). Absent
    // keys write nothing: a document without scholarly frontmatter is
    // byte-compatible with every row stored before the extension.
    let scholar_meta = scholar_meta_from_frontmatter(&fm);

    // Seatbelt (Seatbelt): under BRAIN_WRITE_POSTURE=review the vault ingest
    // proposes instead of inserting — one proposal per chunk (capped), the
    // connector fetch loop inherits this automatically. No `knowledge` row
    // until an operator approves.
    if crate::handlers::effective_write_posture(&principal.0) == "review" {
        const MAX_REVIEW_CHUNKS: usize = 50;
        if chunks.len() > MAX_REVIEW_CHUNKS {
            return Err(AppError::BadRequest(
                "too_many_chunks_for_review (max 50 per document under review posture)",
            ));
        }
        let mut proposal_ids = Vec::with_capacity(chunks.len());
        for chunk in &chunks {
            let p = crate::handlers::gate::create_proposal(
                state.clone(),
                principal.0.clone(),
                crate::handlers::gate::ProposalRequest {
                    content: chunk.text.clone(),
                    kind: "fact".to_string(),
                    source: Some("markdown".to_string()),
                    authority: None,
                    observed_at: None,
                    domain: Some(domain.clone()),
                    title: None,
                    source_prompt: None,
                    origin_context: None,
                },
            )
            .await
            .map_err(|e| AppError::Internal(e.inner.message))?;
            proposal_ids.push(p.id);
        }
        return Err(AppError::Accepted(serde_json::json!({
            "success": true,
            "status": "proposal_pending",
            "proposal_ids": proposal_ids
        })));
    }

    let pool = state.pool.clone();
    let model = Arc::clone(&state.model);

    let chunk_texts: Vec<String> = chunks.iter().map(|c| c.text.clone()).collect();
    let total_chunks = chunks.len();
    let embeddings = task::spawn_blocking(move || {
        // The Embedder trait takes &[&str]; build the refs from the owned chunk texts.
        let refs: Vec<&str> = chunk_texts.iter().map(String::as_str).collect();
        model.encode(&refs)
    })
    .await
    .map_err(|_| AppError::Internal("Embedding task failed".into()))?;
    if embeddings.len() != chunks.len() {
        return Err(AppError::Internal("Embedding count mismatch".into()));
    }

    let doc_title = title.clone();
    let doc_id = document_id.clone();
    let edges = kg_edges.clone();
    let raw_content_for_source = payload.content.clone();
    let replace = payload.replace;
    // record the creating principal (see add_chunk; the owner stamp).
    let owner = crate::handlers::gate::content_owner_stamp(&principal.0);
    let events = Arc::clone(&state);
    let result = task::spawn_blocking(move || -> Result<(i64, usize, usize, usize), AppError> {
        let mut replaced = None;
        let mut conn = pool.get().map_err(|e| AppError::Internal(e.to_string()))?;
        // IMMEDIATE: this reads before it writes, and a plain transaction that
        // another writer overtakes in between fails with "database is locked"
        // at once, without waiting.
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| AppError::Internal(e.to_string()))?;
        if replace && let Some(sp) = source_path.as_deref() {
            // Collect stale knowledge IDs for this source_path,
            // then sweep vec_knowledge + relationships + knowledge.
            let stale_ids: Vec<i64> = {
                let mut stmt = tx
                    .prepare("SELECT id FROM knowledge WHERE source_path = ?1")
                    .map_err(|e| AppError::Internal(e.to_string()))?;
                let rows = stmt
                    .query_map(params![sp], |r| r.get::<_, i64>(0))
                    .map_err(|e| AppError::Internal(e.to_string()))?;
                rows.filter_map(|r| r.ok()).collect()
            };
            replaced = stale_ids.first().copied();
            for id in &stale_ids {
                // was `let _ =` — a stale vec0 row
                // would surface the old chunk in retrieval after the replace.
                tx.execute(
                    "DELETE FROM vec_knowledge WHERE knowledge_id = ?1",
                    params![id],
                )
                .map_err(|e| AppError::Internal(e.to_string()))?;
            }
            // Sweep relationships: both those still linked (previously
            // stale_ids) AND orphans already NULLed by prior re-ingests.
            // The replace sweep is an erasure path: a held chunk refuses
            // the whole re-ingest (same 409 fence as /purge) — held
            // evidence must not be destroyed by routine supersession.
            crate::legal_hold::refuse_if_held(&tx, &stale_ids).map_err(|e| {
                AppError::Conflict(format!("{}: {}", e.inner.code, e.inner.message))
            })?;
            tx.execute("DELETE FROM relationships WHERE knowledge_id IS NULL", [])
                .map_err(|e| AppError::Internal(e.to_string()))?;
            // An edge a text outside this file also states passes to that text.
            edge_support::withdraw_chunks(&tx, &stale_ids, &mut Default::default())
                .map_err(|e| AppError::Internal(e.to_string()))?;
            tx.execute("DELETE FROM knowledge WHERE source_path = ?1", params![sp])
                .map_err(|e| AppError::Internal(e.to_string()))?;
        }
        let r = write_markdown_ingest(
            &tx,
            &chunks,
            &embeddings,
            &doc_title,
            &doc_id,
            &source_path,
            &edges,
            &raw_content_for_source,
            quarantine_flagged,
            &owner,
            scholar_meta.as_deref(),
        )?;
        // The scholarly provenance persist (IMPROVE07): in-tx, AFTER the
        // rows exist (the UPDATE needs them), BEFORE the audit row — the
        // whole ingest commits or rolls back as one unit.
        if let Some(meta) = scholar_meta.as_deref() {
            persist_scholar_meta(&tx, &doc_id, meta)?;
        }
        // audit successful markdown ingest (identifier only) — INSIDE the
        // tx: the evidence row commits or rolls back WITH the write (the
        // post-commit form was the crash window).
        audit::record(
            &tx,
            audit::AuditKind::Ingest,
            "api",
            &doc_id,
            audit::AuditStatus::Ok,
            &source_path
                .clone()
                .unwrap_or_else(|| "markdown".to_string()),
        );
        tx.commit().map_err(|e| AppError::Internal(e.to_string()))?;
        let (first_id, inserted, ..) = r;
        match replaced {
            Some(_) if inserted > 0 => publish(&events, "revise", first_id),
            Some(gone) => publish(&events, "forget", gone),
            None if inserted > 0 && !quarantine_flagged => publish(&events, "remember", first_id),
            None => {}
        }
        Ok(r)
    })
    .await
    .map_err(|_| AppError::Internal("Task join error".into()))??;

    let (first_id, inserted, duplicates, edges_skipped) = result;

    // Apply domain from frontmatter or payload field. When the domain differs
    // from the default ("global"), update every chunk for this document_id.
    // Using an UPDATE keeps write_markdown_ingest's signature unchanged and
    // avoids touching 14 test call sites.
    if domain != "global" {
        let pool = state.pool.clone();
        let d = domain.clone();
        let did = document_id.clone();
        let events = Arc::clone(&state);
        // was `let _ = ... .await;` — a failed post-commit
        // domain move left chunks in "global" with no signal. Post-commit, so a
        // rejection is dishonest; log instead.
        match task::spawn_blocking(move || -> Result<(), AppError> {
            let mut conn = pool.get().map_err(|e| AppError::Internal(e.to_string()))?;
            // A domain move is a governance act: every moved chunk's
            // governance hash must be recomputed for the NEW tuple, in the
            // same tx as the move (Rust computes; the read and the update
            // share the tx so the hash matches the state it commits with).
            // IMMEDIATE (the write-discipline needle): read-modify-write —
            // the moved rows are read, hashed in Rust, and rewritten.
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|e| AppError::Internal(e.to_string()))?;
            let moved: Vec<(i64, Option<String>, String)> = {
                let mut stmt = tx
                    .prepare(
                        "SELECT id, owner, access_scope FROM knowledge \
                         WHERE document_id = ?1 AND domain = 'global'",
                    )
                    .map_err(|e| AppError::Internal(e.to_string()))?;
                let rows = stmt
                    .query_map(params![did], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get(1)?, r.get(2)?))
                    })
                    .map_err(|e| AppError::Internal(e.to_string()))?;
                rows.collect::<Result<Vec<_>, _>>()
                    .map_err(|e| AppError::Internal(e.to_string()))?
            };
            {
                let mut stmt = tx
                    .prepare("UPDATE knowledge SET domain = ?1, governance_hash = ?2 WHERE id = ?3")
                    .map_err(|e| AppError::Internal(e.to_string()))?;
                for (id, owner, access_scope) in &moved {
                    stmt.execute(params![
                        d,
                        crate::service::ingest::governance_hash(owner.as_deref(), access_scope, &d),
                        id
                    ])
                    .map_err(|e| AppError::Internal(e.to_string()))?;
                }
            }
            tx.commit().map_err(|e| AppError::Internal(e.to_string()))?;
            if let Some((id, ..)) = moved.first() {
                publish(&events, "revise", *id);
            }
            Ok(())
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!("⚠️ domain move failed for {document_id}: {e:?}"),
            Err(join) => eprintln!("⚠️ domain move task failed for {document_id}: {join}"),
        }
    }

    // Refresh the domain centroid so routing stays current.
    // was `let _ =` — a failed refresh silently left
    // stale routing. Post-commit; log.
    if let Err(e) = domain_router::recompute_centroid(&state.pool, &domain, &state.pool) {
        // Log-injection seam: `domain` rides the request payload, so control
        // characters are scrubbed before the value reaches a log line — a
        // crafted `\n` would otherwise forge entries in the journald/launchd
        // log stream. The DB write above uses the unscrubbed value (bound,
        // not interpolated).
        let logged = sanitize_log_value(&domain);
        eprintln!("⚠️ centroid refresh failed for domain {logged}: {e}");
    }

    Ok(Json(serde_json::json!({
        "success": true,
        "id": first_id,
        "document_id": document_id,
        "chunks_inserted": inserted,
        "chunks_duplicate": duplicates,
        "edges_skipped": edges_skipped,
        "total_chunks": total_chunks
    })))
}

// ── POST /ingest/document (IMPROVE04, Tier 0) ───────────────────────────────
// The contract is docs/DOCUMENT_INGESTION_CONTRACT.md; the pure extraction +
// emit + row core is src/ingest_document.rs. THIS handler is the door
// composition: everything extracted crosses the EXISTING doors — the AuthZ
// write gate, the capacity guard, the reasoning-trace strip, the injection
// screen, dedupe, the trust-label bounds, the HITL posture — and a PDF is
// NOT a new promotion path. The shared 1 MiB body cap bounds the request
// (base64-in-JSON is the existing idiom; there is no multipart machinery in
// the tree); an over-cap request refuses NAMED, never truncates.

/// The document-ingest payload. `data` is base64 of the PDF bytes.
#[derive(Deserialize)]
pub(crate) struct DocumentPayload {
    /// base64 of the PDF bytes (base64-in-JSON, the `auth.rs` idiom).
    data: String,
    /// the stored title (the chunker's title law — required, like the
    /// markdown door).
    title: String,
    /// the trust label. Defaults to `document` (a new ingest kind — added to
    /// `ADD_SOURCES_FOR_JWT` + `search::query::INGEST_KINDS`; origin derives
    /// to `imported` via `origin_for_source`).
    #[serde(default)]
    source: Option<String>,
    /// target domain (defaults to `global`).
    #[serde(default)]
    domain: Option<String>,
    /// Tier selection. Tier 0 (`text-layer`) is the DEFAULT and needs zero
    /// configuration. `docling` is the Tier-2 variant (S4's seam); any other
    /// value is a named refusal.
    #[serde(default)]
    tier: Option<String>,
    /// IMPROVE16: the doc-correction request flag. Absent/false = the
    /// DEFAULT pipeline, byte-identical to the pre-lane shape (CA-1). True
    /// = the route ALSO produces the corrected variant as a SECOND
    /// artifact — never a rewrite (the verbatim row is untouched), refused
    /// named when the lane is unconfigured. The correction is an explicit,
    /// operator-configured act — never a silent hot-path step (OV-5).
    #[serde(default)]
    correct: Option<bool>,
}

fn document_error(
    status: axum::http::StatusCode,
    code: &'static str,
    message: String,
) -> crate::handlers::HandlerError {
    crate::handlers::HandlerError {
        status,
        inner: crate::handlers::ApiError::new(code, message),
    }
}

pub async fn ingest_document(
    State(state): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    body: Body,
) -> Result<Json<serde_json::Value>, crate::handlers::HandlerError> {
    use crate::handlers::HandlerError;
    use axum::body::to_bytes;

    // AuthZ write gate — the primary-door shape (proper 403, like the
    // markdown door). `None` principal (no JWT) = superuser.
    crate::handlers::authorize(&principal.0, crate::auth::Action::Write, "", "global").map_err(
        |e| HandlerError {
            status: axum::http::StatusCode::FORBIDDEN,
            inner: e.inner,
        },
    )?;
    // capacity guard — proper 507 (the primary-door shape).
    crate::handlers::guard_capacity(&state)?;

    // Read the body UNDER the shared cap ourselves so the over-cap refusal
    // is NAMED (the tower layer's generic 413 would name nothing). The
    // to_bytes error is the cap firing — the DI-6 refusal. Never truncates:
    // an error is an error, the bytes are not read.
    let raw = to_bytes(body, config::MAX_REQUEST_SIZE).await.map_err(|_| {
        document_error(
            axum::http::StatusCode::PAYLOAD_TOO_LARGE,
            "document_too_large",
            format!(
                "document exceeds the shared request cap ({} bytes); scan-grade PDFs are a plan-05/06 surface",
                config::MAX_REQUEST_SIZE
            ),
        )
    })?;
    let payload: DocumentPayload = serde_json::from_slice(&raw).map_err(|e| {
        document_error(
            axum::http::StatusCode::BAD_REQUEST,
            "invalid_document",
            format!("request body is not a valid document payload: {e}"),
        )
    })?;

    // IMPROVE16 — the doc-correction lane's config gate, BEFORE any work:
    // an unconfigured lane refuses NAMED (CA-1) and NOTHING lands (the
    // request was correction-shaped; a silent verbatim-only insert would
    // hide the operator's intent). The GDL all-or-nothing law: a PARTIAL
    // profile is the named config refusal, never a half-built client.
    let correct_requested = payload.correct.unwrap_or(false);
    let corrector_profile = if correct_requested {
        match crate::config::DocCorrectorProfile::from_env() {
            Err(_) => {
                return Err(document_error(
                    axum::http::StatusCode::BAD_REQUEST,
                    "corrector_config_invalid",
                    "document corrector configuration is invalid or incomplete \
                     (BRAIN_DOC_CORRECTOR_BASE_URL/_MODEL/_SECRET_FILE/_SECRET_ROOT \
                     are all-or-nothing)"
                        .to_string(),
                ));
            }
            Ok(None) => {
                return Err(document_error(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "corrector_unconfigured",
                    "the doc-correction lane is not configured: set \
                     BRAIN_DOC_CORRECTOR_BASE_URL/_MODEL/_SECRET_FILE/_SECRET_ROOT \
                     (all four; none = the lane is OFF)"
                        .to_string(),
                ));
            }
            Ok(Some(profile)) => Some(profile),
        }
    } else {
        None
    };

    // Tier selection. Tier 0 (`text-layer`) is the DEFAULT and needs zero
    // configuration. `docling` is the Tier-2 variant (IMPROVE06): the probe
    // runs FIRST (OV-4's shape — the probes are independent), and a
    // present tool runs the REAL pipeline below. `ocr` is the IMPROVE05
    // hybrid (the second probe). `vlm` is IMPROVE16.1's generative-extraction
    // tier (the FOURTH probe sibling — the shim honors the tool protocol's
    // FILE contract under the vlm tier's OWN law, docs/VLM_OCR_TIER.md;
    // measured before adopted, plans-repo improve161-vlm-gate). Tier 0 is
    // never touched by any of this.
    let tier = payload
        .tier
        .clone()
        .unwrap_or_else(|| crate::ingest_document::TIER_TEXT_LAYER.to_string());
    let converter_exe = if tier == crate::ingest_document::TIER_DOCLING {
        match crate::ingest_document::probe_document_converter(
            crate::config::document_converter_path().as_deref(),
        ) {
            crate::ingest_document::ConverterProbe::Present(path) => Some(path),
            crate::ingest_document::ConverterProbe::Unconfigured
            | crate::ingest_document::ConverterProbe::PathMissing => {
                return Err(document_error(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "converter_unavailable",
                    "the Tier-2 converter is not available: BRAIN_DOCLING_PATH is unset or its \
                     path does not exist; Tier 0 (text-layer) needs no configuration"
                        .to_string(),
                ));
            }
        }
    } else {
        None
    };
    // IMPROVE16.1: the vlm arm — the FOURTH probe sibling. The probe runs
    // BEFORE any extraction work (OV-4: absent → the named 503 posture;
    // the other arms are unaffected — the probes are independent). Present →
    // the same run_converter pipeline below (the tool protocol's FILE
    // contract is the shim's, the kernel's cross-check is shared).
    let vlm_exe = if tier == crate::ingest_document::TIER_VLM {
        match crate::ingest_document::probe_vlm_ocr(crate::config::vlm_ocr_path().as_deref()) {
            crate::ingest_document::ConverterProbe::Present(path) => Some(path),
            crate::ingest_document::ConverterProbe::Unconfigured
            | crate::ingest_document::ConverterProbe::PathMissing => {
                return Err(document_error(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "vlm_ocr_unavailable",
                    "the vlm tier is not available: BRAIN_VLM_OCR_PATH is unset or its path \
                     does not exist; Tier 0 (text-layer) needs no configuration"
                        .to_string(),
                ));
            }
        }
    } else {
        None
    };
    // IMPROVE05: the ocr arm — the THIRD probe sibling. The probe runs
    // BEFORE any extraction work (OV-4: absent → the named 503 posture;
    // Tier 0 and the docling arm are unaffected — the three probes are
    // independent). Present → the hybrid pipeline below routes per page.
    let ocr_sidecar = if tier == crate::ingest_document::TIER_OCR {
        match crate::ingest_document::probe_ocr_bridge(crate::config::ocr_bridge_path().as_deref())
        {
            crate::ingest_document::OcrProbe::Present(path) => Some(path),
            crate::ingest_document::OcrProbe::Absent
            | crate::ingest_document::OcrProbe::PathMissing(_) => {
                return Err(document_error(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "ocr_unavailable",
                    "the OCR sidecar is not available: BRAIN_VISION_BRIDGE is unset or its                      path does not exist and no shell-vision was found beside the server;                      Tier 0 (text-layer) needs no configuration"
                        .to_string(),
                ));
            }
        }
    } else {
        None
    };
    let tier = payload
        .tier
        .clone()
        .unwrap_or_else(|| crate::ingest_document::TIER_TEXT_LAYER.to_string());
    if tier != crate::ingest_document::TIER_TEXT_LAYER
        && tier != crate::ingest_document::TIER_OCR
        && tier != crate::ingest_document::TIER_DOCLING
        && tier != crate::ingest_document::TIER_VLM
    {
        return Err(document_error(
            axum::http::StatusCode::BAD_REQUEST,
            "unsupported_tier",
            format!(
                "tier {tier:?} is not available in this build; supported: {}, {}, {}, {}",
                crate::ingest_document::TIER_TEXT_LAYER,
                crate::ingest_document::TIER_OCR,
                crate::ingest_document::TIER_DOCLING,
                crate::ingest_document::TIER_VLM
            ),
        ));
    }

    // decode base64 → the untrusted bytes. Invalid base64 is a named refusal
    // (an attacker-controlled payload must not surface as a bare 500).
    use base64::Engine as _;
    let pdf_bytes = base64::engine::general_purpose::STANDARD
        .decode(payload.data.trim())
        .map_err(|e| {
            document_error(
                axum::http::StatusCode::BAD_REQUEST,
                "invalid_document",
                format!("data is not valid base64: {e}"),
            )
        })?;
    if pdf_bytes.is_empty() {
        return Err(document_error(
            axum::http::StatusCode::BAD_REQUEST,
            "invalid_document",
            "data decodes to zero bytes".to_string(),
        ));
    }

    // trust-label bounds (the same law /add enforces — a short LABEL, never
    // prose; the closed vocabulary for token-authenticated principals).
    let source = payload
        .source
        .clone()
        .unwrap_or_else(|| "document".to_string());
    if source.len() > crate::handlers::MAX_SOURCE {
        return Err(document_error(
            axum::http::StatusCode::BAD_REQUEST,
            "invalid_document",
            format!("source exceeds {} bytes", crate::handlers::MAX_SOURCE),
        ));
    }
    if principal.0.is_some() && !ADD_SOURCES_FOR_JWT.contains(&source.as_str()) {
        return Err(document_error(
            axum::http::StatusCode::FORBIDDEN,
            "invalid_document",
            format!(
                "invalid source: '{source}' is not allowed for token-authenticated principals; allowed: {}",
                ADD_SOURCES_FOR_JWT.join("|")
            ),
        ));
    }
    // the title law (the markdown door's bounds).
    let title = payload.title.trim().to_string();
    if title.is_empty() {
        return Err(document_error(
            axum::http::StatusCode::BAD_REQUEST,
            "invalid_document",
            "Title is required".to_string(),
        ));
    }
    if title.len() > 500 {
        return Err(document_error(
            axum::http::StatusCode::BAD_REQUEST,
            "invalid_document",
            "Title too long (max 500 chars)".to_string(),
        ));
    }
    let domain = payload
        .domain
        .clone()
        .filter(|d| !d.trim().is_empty())
        .unwrap_or_else(|| "global".to_string());
    let owner = crate::handlers::gate::content_owner_stamp(&principal.0);

    // sha of the SOURCE bytes (the `doc:` header field's authority).
    let sha = crate::ingest_document::sha256_hex(&pdf_bytes);

    // duplicate path: same sha → re-derive the pinned markdown with the
    // ROW's extracted stamp (a re-serve is not a re-extraction — DI-1's
    // rule keeps the round-trip byte-identical) and verify it against the
    // row. No new chunks: the stored rows already hold this document.
    let existing = state
        .pool
        .get()
        .map_err(|e| HandlerError::internal(e.to_string()))
        .and_then(|conn| {
            crate::ingest_document::find_document_by_sha(&conn, &sha)
                .map_err(|e| HandlerError::internal(e.to_string()))
        });
    if let Ok(Some(row)) = existing {
        let derived = match rederive_document_markdown(&pdf_bytes, &row) {
            Ok(m) => m,
            Err(RederiveFailure::OcrUnavailable) => {
                return Err(document_error(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "ocr_unavailable",
                    "this stored document's OCR pages were derived by the shell-vision                      sidecar, and it is not available now (BRAIN_VISION_BRIDGE unset/absent)                      — a re-serve re-derives under the row's pinned engine or refuses"
                        .to_string(),
                ));
            }
            Err(RederiveFailure::Mismatch(e)) => {
                return Err(document_error(
                    axum::http::StatusCode::CONFLICT,
                    "document_row_mismatch",
                    format!("stored document can no longer be re-derived byte-identically: {e}"),
                ));
            }
            Err(RederiveFailure::ConverterUnavailable) => {
                return Err(document_error(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "converter_unavailable",
                    "this stored document was converted by the Tier-2 tool, and it is not \
                     available now (BRAIN_DOCLING_PATH unset/absent) — a re-serve re-derives \
                     under the row's pinned converter or refuses"
                        .to_string(),
                ));
            }
            Err(RederiveFailure::RemoteRefused) => {
                return Err(document_error(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "converter_remote_refused",
                    "the converter refused a remote-services posture during re-derivation \
                     (DOCLING_SERVICE_URL / DOCLING_SERVICE_API_KEY / DOCLING_RS_VLM_ENDPOINT \
                     set); the Tier-2 tier runs local-only"
                        .to_string(),
                ));
            }
        };
        // The bytes are stored, but this sender may be new to them: name them
        // on the document's chunks, or erasing the first sender would delete a
        // document this one also sent. Under the review posture nothing is
        // recorded — that posture writes no knowledge without an approval.
        let record_sender = crate::handlers::effective_write_posture(&principal.0) != "review";
        if record_sender {
            record_document_sender(&state, &row.sha256, &title, &source, &owner).await?;
        }
        // A withdrawal under a partial legal hold erases only the text that is
        // not held. What is missing is stored again, for this sender. Under the
        // review posture nothing is, as above.
        let restored = if record_sender {
            let sender = crate::ingest_document::DocumentRow {
                title: title.clone(),
                source: source.clone(),
                owner: owner.clone(),
                ..row.clone()
            };
            restore_missing_chunks(&state, sender, &derived).await?
        } else {
            DocumentIngestOutcome::default()
        };
        // IMPROVE16: the re-derive proved byte-identity, so the corrected
        // variant's lineage anchor IS row.markdown_sha256 (sha(M_v)). When
        // the operator asked for correction on an already-stored document:
        // the corrected variant EXISTS → the duplicate response names it
        // (additive; a re-request never silently re-corrects or
        // overwrites — the two-artifact law's dedupe posture); it does NOT
        // exist → the correction runs NOW on the re-derived verbatim
        // markdown (the lane's actual usage pattern: re-post a scanned PDF
        // with correct:true after an initial plain ingest).
        let mut duplicate_response = serde_json::json!({
            "success": true,
            "status": "duplicate",
            "document_id": row.id,
            "sha256": row.sha256,
            "tier": row.tier,
            "extractor": format!("{}/{}", row.extractor, row.extractor_version),
            "pages": row.pages,
            "layout_unverified": row.layout_unverified,
            "chunk_ids": restored.chunk_ids,
            "entries_added": restored.inserted,
            "quarantined_chunk_ids": restored.quarantined_chunk_ids,
            "markdown": derived,
        });
        if let (true, Some(profile)) = (correct_requested, corrector_profile.as_ref()) {
            let existing_corrected = {
                let pool = state.pool.clone();
                let sha = row.markdown_sha256.clone();
                task::spawn_blocking(move || {
                    pool.get().map_err(|e| e.to_string()).and_then(|conn| {
                        crate::ingest_document::find_document_by_sha(&conn, &sha)
                            .map_err(|e| e.to_string())
                    })
                })
                .await
                .map_err(|_| HandlerError::internal("Task join error".to_string()))
                .and_then(|r| r.map_err(HandlerError::internal))?
            };
            match existing_corrected {
                Some(c_row) => {
                    if record_sender {
                        record_document_sender(&state, &c_row.sha256, &title, &source, &owner)
                            .await?;
                    }
                    duplicate_response
                        .as_object_mut()
                        .expect("the duplicate response is an object")
                        .insert(
                            "corrected".to_string(),
                            serde_json::json!({
                                "status": "exists",
                                "document_id": c_row.id,
                                "sha256": c_row.sha256,
                                "tier": c_row.tier,
                                "corrector": c_row.extractor_version,
                            }),
                        );
                }
                None => {
                    let correction =
                        run_correction(&state, profile, &derived, &title, &principal.0).await?;
                    let (write_c, _) = write_corrected_row(
                        &state,
                        &correction,
                        row.pages,
                        row.page_tiers.clone(),
                        row.low_confidence_pages,
                        row.ocr_engine.clone(),
                        &title,
                        &source,
                        &domain,
                        &owner,
                    )
                    .await?;
                    duplicate_response
                        .as_object_mut()
                        .expect("the duplicate response is an object")
                        .insert(
                            "corrected".to_string(),
                            serde_json::json!({
                                "document_id": write_c.document_id,
                                "sha256": correction.input_sha,
                                "tier": correction.tier,
                                "corrector": correction.stamp,
                                "pages": row.pages,
                                "chunk_ids": write_c.chunk_ids,
                                "entries_added": write_c.inserted,
                                "duplicates_skipped": write_c.duplicates,
                                "quarantined_chunk_ids": write_c.quarantined_chunk_ids,
                                "markdown": correction.markdown,
                            }),
                        );
                }
            }
        }
        return Ok(Json(duplicate_response));
    }

    // ── the extraction. The Tier-2 converter (IMPROVE06), when requested and
    // configured, REPLACES both the Tier-0 parse and the OCR merge: the tool
    // reads the whole document itself (the layout model is whole-document by
    // design) and hands back per-page blocks through the protocol's files.
    // Tier 0 and the ocr arm keep their pipeline verbatim (the helper below).
    let (extracted, provenance, derived_tier) = if let Some(tool_exe) = converter_exe {
        let pdf = pdf_bytes.clone();
        let tool = tool_exe.clone();
        let output =
            task::spawn_blocking(move || crate::ingest_document::run_converter(&tool, &pdf))
                .await
                .map_err(|_| {
                    HandlerError::internal("the converter task could not complete".to_string())
                })?;
        let output = match output {
            Ok(output) => output,
            Err(e) => return Err(converter_refusal(e)),
        };
        let provenance = crate::ingest_document::DocumentProvenance::Converter {
            tool: output.tool.clone(),
            version: output.version.clone(),
        };
        (
            crate::ingest_document::ExtractedDocument {
                pages: output.pages,
            },
            provenance,
            crate::ingest_document::TIER_DOCLING.to_string(),
        )
    } else if let Some(tool_exe) = vlm_exe {
        // IMPROVE16.1: the vlm lane — the IDENTICAL run_converter machinery
        // (the tool FILE contract, the exit vocabulary, the DC-5 cross-check)
        // under the vlm tier's OWN law. The provenance carries the tool's
        // meta.json identity (the by-record stamp); the derived tier is the
        // named `vlm` value; the doors below are INHERITED, no bypass.
        let pdf = pdf_bytes.clone();
        let tool = tool_exe.clone();
        let output =
            task::spawn_blocking(move || crate::ingest_document::run_converter(&tool, &pdf))
                .await
                .map_err(|_| {
                    HandlerError::internal("the converter task could not complete".to_string())
                })?;
        let output = match output {
            Ok(output) => output,
            Err(e) => return Err(converter_refusal(e)),
        };
        let provenance = crate::ingest_document::DocumentProvenance::Vlm {
            tool: output.tool.clone(),
            version: output.version.clone(),
        };
        (
            crate::ingest_document::ExtractedDocument {
                pages: output.pages,
            },
            provenance,
            crate::ingest_document::TIER_VLM.to_string(),
        )
    } else {
        let (extracted, ocr_assembly, tier_ran) =
            tier0_extract_and_route_ocr(&pdf_bytes, ocr_sidecar, &tier).await?;
        let provenance = ocr_assembly.map_or(
            crate::ingest_document::DocumentProvenance::TextLayer,
            crate::ingest_document::DocumentProvenance::Ocr,
        );
        (extracted, provenance, tier_ran)
    };

    // ── the doors, in the door order ──
    // 1. the reasoning-trace strip, PER PAGE (the same pre-insert strip /add
    //    applies — a <think> span inside a PDF does not survive ingest; and
    //    because the strip runs before the anchors exist, a hostile page
    //    cannot swallow its own anchor). The OCR text crosses the SAME
    //    strip — no bypass exists because the assembled markdown crosses
    //    the identical path DI-5 already pins.
    let stripped_pages: Vec<String> = extracted
        .pages
        .iter()
        .map(|p| hygiene::strip_reasoning_blocks(p))
        .collect();
    let stripped_doc = crate::ingest_document::ExtractedDocument {
        pages: stripped_pages,
    };
    // 2. the deterministic emitter (the clock lands HERE — the only
    //    volatile field in the output).
    let extracted_utc = jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%S%.f%:z")
        .to_string();
    let markdown = crate::ingest_document::emit_annotated_markdown(
        &stripped_doc,
        &sha,
        &source,
        &derived_tier,
        &extracted_utc,
        crate::ingest_document::LAYOUT_UNVERIFIED,
        &provenance,
    );
    // 3. fail-closed self-check: the route refuses to ship its own malformed
    //    output (DI-2's enforcement point).
    crate::ingest_document::verify_anchor_contract(&markdown, extracted.pages.len())
        .map_err(|e| HandlerError::internal(format!("anchor contract violated: {e}")))?;
    // 4. the injection screen — the FULL two-layer screen, the markdown
    //    door's verdict semantics (Reject → refusal; Quarantine → every
    //    inserted chunk flagged, no vector).
    let screen_result = screen::screen(&markdown, &title);
    if screen_result == screen::ScreenResult::Reject {
        return Err(document_error(
            axum::http::StatusCode::BAD_REQUEST,
            "invalid_document",
            "Input contains suspicious patterns".to_string(),
        ));
    }
    let quarantine_flagged = screen_result == screen::ScreenResult::Quarantine;

    let markdown_sha = crate::ingest_document::sha256_hex(markdown.as_bytes());
    let page_count = extracted.pages.len();
    // the row's provenance (IMPROVE05/06): the map as a JSON array, the
    // below-floor count, and the engine stamp — all derived from the SAME
    // provenance the header was emitted from (OV-2's three-way agreement
    // starts here, not at the check). A docling row: all-`docling` map,
    // no engine, 0 flagged pages, extractor from the tool's meta.json.
    let page_tiers_json = provenance
        .page_tier_map(page_count)
        .map(|map| serde_json::to_string(&map).expect("a string array serializes"));
    let low_confidence_pages = match &provenance {
        crate::ingest_document::DocumentProvenance::Ocr(a) => a.low_confidence_count() as i64,
        _ => 0,
    };
    let ocr_engine = match &provenance {
        crate::ingest_document::DocumentProvenance::Ocr(a) => Some(a.engine.clone()),
        _ => None,
    };
    let (row_extractor, row_extractor_version) = match &provenance {
        crate::ingest_document::DocumentProvenance::Converter { tool, version }
        | crate::ingest_document::DocumentProvenance::Vlm { tool, version } => {
            (tool.clone(), version.clone())
        }
        _ => (
            crate::ingest_document::EXTRACTOR_NAME.to_string(),
            crate::ingest_document::EXTRACTOR_VERSION.to_string(),
        ),
    };
    // 5. the chunker (the markdown door's chunker — "## Page N" headings are
    //    the chunk boundaries, so page provenance rides the stored text).
    let chunks = chunker::chunk_markdown(&markdown);

    // Seatbelt (the HITL gate): under the review posture the document ingest
    // PROPOSES instead of inserting — one proposal per chunk (capped), no
    // `knowledge` row, no vector, nothing auto-promoted. A PDF is NOT a new
    // promotion path (DI-4; the case_run.rs:588-611 no-auto-publish pattern
    // applied to the document path).
    if crate::handlers::effective_write_posture(&principal.0) == "review" {
        const MAX_REVIEW_CHUNKS: usize = 50;
        if chunks.len() > MAX_REVIEW_CHUNKS {
            return Err(document_error(
                axum::http::StatusCode::BAD_REQUEST,
                "too_many_chunks_for_review",
                format!(
                    "too_many_chunks_for_review (max 50 per document under review posture; got {})",
                    chunks.len()
                ),
            ));
        }
        let mut proposal_ids = Vec::with_capacity(chunks.len());
        for chunk in &chunks {
            let p = crate::handlers::gate::create_proposal(
                state.clone(),
                principal.0.clone(),
                crate::handlers::gate::ProposalRequest {
                    content: chunk.text.clone(),
                    kind: "fact".to_string(),
                    source: Some(source.clone()),
                    authority: None,
                    observed_at: None,
                    domain: Some(domain.clone()),
                    title: None,
                    source_prompt: None,
                    origin_context: None,
                },
            )
            .await
            .map_err(|e| HandlerError::internal(e.inner.message))?;
            proposal_ids.push(p.id);
        }
        // IMPROVE16 (CA-6): the corrected variant files its OWN proposals —
        // the same gate, the same cap, nothing auto-promoted. The
        // correction call runs (the operator asked; HITL governs what
        // PROMOTES, not what gets corrected), the cage verifies the
        // structure, and the corrected chunks propose like the verbatim
        // ones. No rows land under review.
        let mut corrected_proposal_ids: Vec<i64> = Vec::new();
        if let Some(profile) = corrector_profile.as_ref() {
            let correction =
                run_correction(&state, profile, &markdown, &title, &principal.0).await?;
            corrected_proposal_ids = propose_corrected_chunks(
                &state,
                principal.0.clone(),
                &correction.markdown,
                &source,
                &domain,
            )
            .await?;
        }
        return Err(HandlerError {
            status: axum::http::StatusCode::ACCEPTED,
            inner: crate::handlers::ApiError::new(
                "proposal_pending",
                serde_json::json!({
                    "success": true,
                    "status": "proposal_pending",
                    "proposal_ids": proposal_ids,
                    "corrected_proposal_ids": corrected_proposal_ids,
                })
                .to_string(),
            ),
        });
    }

    // 6. embeddings (spawn_blocking, the markdown door's shape).
    let chunk_texts: Vec<String> = chunks.iter().map(|c| c.text.clone()).collect();
    let model = Arc::clone(&state.model);
    let embeddings = task::spawn_blocking(move || {
        let refs: Vec<&str> = chunk_texts.iter().map(String::as_str).collect();
        model.encode(&refs)
    })
    .await
    .map_err(|_| HandlerError::internal("Embedding task failed".to_string()))?;
    if embeddings.len() != chunks.len() {
        return Err(HandlerError::internal(
            "Embedding count mismatch".to_string(),
        ));
    }

    // 7. the write: document row + chunks + vec0 + source linkage + audit,
    //    one tx — the document row commits or rolls back WITH its chunks.
    let write_result = {
        let pool = state.pool.clone();
        let sha_for_row = sha.clone();
        let tier_for_row = derived_tier.clone();
        let page_tiers_for_row = page_tiers_json.clone();
        let low_conf_for_row = low_confidence_pages;
        let engine_for_row = ocr_engine.clone();
        let source_for_row = source.clone();
        let domain_for_row = domain.clone();
        let owner_for_row = owner.clone();
        let utc_for_row = extracted_utc.clone();
        let markdown_sha_for_row = markdown_sha.clone();
        let title_for_row = title.clone();
        let extractor_for_row = row_extractor.clone();
        let extractor_version_for_row = row_extractor_version.clone();
        let events = Arc::clone(&state);
        task::spawn_blocking(move || -> Result<DocumentIngestOutcome, HandlerError> {
            let mut conn = pool
                .get()
                .map_err(|e| HandlerError::internal(e.to_string()))?;
            let tx = conn
                .transaction()
                .map_err(|e| HandlerError::internal(e.to_string()))?;
            let outcome = write_document_ingest(
                &tx,
                &crate::ingest_document::DocumentRow {
                    id: 0,
                    sha256: sha_for_row,
                    title: title_for_row,
                    tier: tier_for_row,
                    extractor: extractor_for_row,
                    extractor_version: extractor_version_for_row,
                    pages: page_count as i64,
                    layout_unverified: true,
                    source: source_for_row,
                    domain: domain_for_row,
                    owner: owner_for_row,
                    extracted_utc: utc_for_row,
                    markdown_sha256: markdown_sha_for_row,
                    page_tiers: page_tiers_for_row,
                    low_confidence_pages: low_conf_for_row,
                    ocr_engine: engine_for_row,
                },
                &chunks,
                &embeddings,
                quarantine_flagged,
            )
            .map_err(|e| HandlerError::internal(e.to_string()))?;
            tx.commit()
                .map_err(|e| HandlerError::internal(e.to_string()))?;
            outcome.announce(&events);
            Ok(outcome)
        })
        .await
        .map_err(|_| HandlerError::internal("Task join error".to_string()))??
    };

    // IMPROVE16 — the corrected variant, AFTER the verbatim write (two
    // artifacts, one lineage: the verbatim row is the audit anchor and is
    // NEVER touched again; a refused correction leaves it whole). The
    // cage, the stamps, and the second row all live in `run_correction`.
    let corrected_block = match corrector_profile.as_ref() {
        None => None,
        Some(profile) => {
            let correction =
                run_correction(&state, profile, &markdown, &title, &principal.0).await?;
            // the corrected row's lineage anchor IS the verbatim markdown
            // sha (what was corrected); its markdown_sha256 is what was
            // produced. The duplicate check happened inside run_correction
            // (before the provider call — a refusal needs no outbound act).
            let (write_c, _) = write_corrected_row(
                &state,
                &correction,
                page_count as i64,
                page_tiers_json.clone(),
                low_confidence_pages,
                ocr_engine.clone(),
                &title,
                &source,
                &domain,
                &owner,
            )
            .await?;
            Some(serde_json::json!({
                "document_id": write_c.document_id,
                "sha256": correction.input_sha,
                "tier": correction.tier,
                "corrector": correction.stamp,
                "pages": page_count,
                "chunk_ids": write_c.chunk_ids,
                "entries_added": write_c.inserted,
                "duplicates_skipped": write_c.duplicates,
                "quarantined_chunk_ids": write_c.quarantined_chunk_ids,
                "markdown": correction.markdown,
            }))
        }
    };

    let mut response = serde_json::json!({
        "success": true,
        "status": "created",
        "document_id": write_result.document_id,
        "sha256": sha,
        "tier": derived_tier,
        "extractor": format!("{}/{}", row_extractor, row_extractor_version),
        "ocr_engine": ocr_engine,
        "pages": page_count,
        "page_tiers": page_tiers_json.map(|j| serde_json::from_str::<serde_json::Value>(&j).expect("the row map is JSON")),
        "low_confidence_pages": low_confidence_pages,
        "layout_unverified": true,
        "chunk_ids": write_result.chunk_ids,
        "entries_added": write_result.inserted,
        "duplicates_skipped": write_result.duplicates,
        "quarantined_chunk_ids": write_result.quarantined_chunk_ids,
        "markdown": markdown,
    });
    // The ADDITIVE wire law: the default response (no correction) is
    // byte-identical to the pre-lane shape — the key exists ONLY when the
    // correction ran.
    if let Some(block) = corrected_block {
        response
            .as_object_mut()
            .expect("the response is an object")
            .insert("corrected".to_string(), block);
    }
    Ok(Json(response))
}

/// The doc-correction lane's shared body (IMPROVE16 S2): everything the
/// review posture and the open posture both need — the duplicate-corrected
/// check (BEFORE the provider call: a refusal needs no outbound act), the
/// client construction, the ONE correction call, the audit row per call,
/// the route-owned re-header, and the CAGE ([`verify_anchor_contract`] on
/// the assembled markdown — a structure-breaking correction refuses
/// `correction_contract_violation`, the deterministic veto; no model sits
/// in the gate). Returns the assembled corrected markdown, its derived
/// row fields, and its chunked+embedded chunks.
#[allow(clippy::too_many_lines)]
async fn run_correction(
    state: &Arc<AppState>,
    profile: &crate::config::DocCorrectorProfile,
    verbatim_markdown: &str,
    title: &str,
    principal: &Option<crate::auth::Principal>,
) -> Result<CorrectedArtifact, crate::handlers::HandlerError> {
    use crate::handlers::HandlerError;
    // The verbatim header is the lineage source for the corrected one.
    let verbatim_header = crate::ingest_document::parse_document_header(verbatim_markdown)
        .map_err(|e| HandlerError::internal(format!("the verbatim header does not parse: {e}")))?;
    let input_sha = crate::ingest_document::sha256_hex(verbatim_markdown.as_bytes());

    // The corrected duplicate check FIRST: a second `correct: true` for a
    // document that already carries a corrected row refuses named —
    // re-correction is an operator data act (clearing the row), never a
    // silent overwrite (the two-artifact law's dedupe posture; §1.5: a
    // re-derive re-runs the VERBATIM pipeline and never re-corrects).
    {
        let pool = state.pool.clone();
        let sha = input_sha.clone();
        let existing = task::spawn_blocking(move || {
            pool.get().map_err(|e| e.to_string()).and_then(|conn| {
                crate::ingest_document::find_document_by_sha(&conn, &sha).map_err(|e| e.to_string())
            })
        })
        .await
        .map_err(|_| HandlerError::internal("Task join error".to_string()))
        .and_then(|r| r.map_err(HandlerError::internal))?;
        if existing.is_some() {
            return Err(document_error(
                axum::http::StatusCode::CONFLICT,
                "corrected_already_exists",
                "this document already carries a corrected variant; re-correction is an \
                 explicit data act (clear the corrected row first) — a re-request never \
                 silently overwrites the second artifact"
                    .to_string(),
            ));
        }
    }

    // The client: the secret read + the endpoint screen happen here (the
    // GDL construction shape, per call). A screened-refused endpoint is
    // the named unavailable posture.
    let client = crate::doc_corrector::DocCorrectorClient::new(profile).map_err(|_| {
        document_error(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "corrector_unavailable",
            "the configured corrector endpoint could not be resolved/screened or its \
             secret file is invalid"
                .to_string(),
        )
    })?;

    // THE call — the outbound act. Bounded, one retry, audited per call.
    let (outcome, record) = client.correct(verbatim_markdown).await;
    {
        let pool = state.pool.clone();
        let input = input_sha.clone();
        let actor = crate::handlers::gate::content_owner_stamp(principal)
            .unwrap_or_else(|| "api".to_string());
        let record = record.clone();
        task::spawn_blocking(move || {
            if let Ok(conn) = pool.get() {
                crate::doc_corrector::record_correction_audit(&conn, &actor, &input, &record);
            }
        })
        .await
        .map_err(|_| HandlerError::internal("Task join error".to_string()))?;
    }
    let content = match outcome {
        crate::doc_corrector::CorrectorOutcome::Corrected {
            content,
            model_served,
        } => {
            let stamp = crate::doc_corrector::corrector_stamp(&profile.model, Some(&model_served));
            (content, stamp)
        }
        crate::doc_corrector::CorrectorOutcome::Unavailable => {
            return Err(document_error(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "corrector_unavailable",
                "the corrector endpoint never answered a usable completion after the \
                 retry ceiling; the verbatim document row is whole"
                    .to_string(),
            ));
        }
        crate::doc_corrector::CorrectorOutcome::Failed => {
            return Err(document_error(
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                "corrector_failed",
                "the corrector endpoint's answer was unusable (4xx, malformed, or \
                 empty); the verbatim document row is whole"
                    .to_string(),
            ));
        }
    };
    let (content, stamp) = content;

    // The route owns the header wholesale; the body is the corrector's
    // (reasoning-stripped, from the first page heading).
    let corrected_utc = jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%S%.f%:z")
        .to_string();
    let header = crate::ingest_document::emit_corrected_header(
        &verbatim_header,
        &input_sha,
        &corrected_utc,
        &stamp,
    );
    let corrected_markdown = crate::ingest_document::assemble_corrected_markdown(&content, header)
        .map_err(|e| {
            document_error(
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                "correction_contract_violation",
                format!("the corrected markdown does not carry the page structure: {e}"),
            )
        })?;
    // THE CAGE: the corrected markdown re-passes the SAME deterministic
    // contract the verbatim pipeline's own output passes (DI-2). A
    // correction that breaks the structure refuses NAMED — the anchor
    // contract IS the veto (the EditVeto frame's deterministic analogue:
    // no model in the gate).
    crate::ingest_document::verify_anchor_contract(&corrected_markdown, verbatim_header.pages)
        .map_err(|e| {
            document_error(
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                "correction_contract_violation",
                format!("the corrected markdown violates the anchor contract: {e}"),
            )
        })?;
    // The corrector's OUTPUT is untrusted input like the PDF bytes were:
    // it crosses the SAME two-layer injection screen the verbatim markdown
    // crossed (Reject → the named refusal; Quarantine → the corrected
    // chunks land flagged, no vector — the door's verdict semantics).
    let screen_result_c = screen::screen(&corrected_markdown, title);
    if screen_result_c == screen::ScreenResult::Reject {
        return Err(document_error(
            axum::http::StatusCode::BAD_REQUEST,
            "invalid_document",
            "the corrected markdown contains suspicious patterns".to_string(),
        ));
    }
    let quarantine_flagged_c = screen_result_c == screen::ScreenResult::Quarantine;

    let chunks = chunker::chunk_markdown(&corrected_markdown);
    let chunk_texts: Vec<String> = chunks.iter().map(|c| c.text.clone()).collect();
    let model = Arc::clone(&state.model);
    let embeddings = task::spawn_blocking(move || {
        let refs: Vec<&str> = chunk_texts.iter().map(String::as_str).collect();
        model.encode(&refs)
    })
    .await
    .map_err(|_| HandlerError::internal("Embedding task failed".to_string()))?;
    if embeddings.len() != chunks.len() {
        return Err(HandlerError::internal(
            "Embedding count mismatch".to_string(),
        ));
    }
    let markdown_sha_c = crate::ingest_document::sha256_hex(corrected_markdown.as_bytes());
    Ok(CorrectedArtifact {
        quarantine_flagged: quarantine_flagged_c,
        markdown: corrected_markdown,
        markdown_sha: markdown_sha_c,
        input_sha,
        stamp,
        tier: crate::ingest_document::corrected_tier(&verbatim_header.tier),
        corrected_utc,
        chunks,
        embeddings,
    })
}

/// The corrected artifact between the cage and the row write.
struct CorrectedArtifact {
    quarantine_flagged: bool,
    markdown: String,
    markdown_sha: String,
    input_sha: String,
    stamp: String,
    tier: String,
    corrected_utc: String,
    chunks: Vec<chunker::Chunk>,
    embeddings: Vec<Vec<f32>>,
}

/// The corrected row's write — the SAME core the verbatim row went through
/// ([`write_document_ingest`]: row + chunks + vec0 + source linkage +
/// audit, one tx), over the corrected vocabulary: sha256 = the verbatim
/// markdown sha (the lineage anchor), markdown_sha256 = the corrected
/// bytes, extractor = `doc-corrector` carrying the stamp, tier = the
/// verbatim tier + `-corrected`. The OCR provenance fields carry over —
/// they are LINEAGE, not the corrector's.
#[allow(clippy::too_many_arguments)]
async fn write_corrected_row(
    state: &Arc<AppState>,
    correction: &CorrectedArtifact,
    pages: i64,
    page_tiers_json: Option<String>,
    low_confidence_pages: i64,
    ocr_engine: Option<String>,
    title: &str,
    source: &str,
    domain: &str,
    owner: &Option<String>,
) -> Result<(DocumentIngestOutcome, ()), crate::handlers::HandlerError> {
    use crate::handlers::HandlerError;
    let input_sha_c = correction.input_sha.clone();
    let md_sha_c = correction.markdown_sha.clone();
    let tier_c = correction.tier.clone();
    let stamp_c = correction.stamp.clone();
    let utc_c = correction.corrected_utc.clone();
    let chunks_c = correction.chunks.clone();
    let embeddings_c = correction.embeddings.clone();
    let flagged_c = correction.quarantine_flagged;
    let source_c = source.to_string();
    let domain_c = domain.to_string();
    let owner_c = owner.clone();
    let title_c = title.to_string();
    let pool = state.pool.clone();
    let events = Arc::clone(state);
    let outcome = task::spawn_blocking(move || -> Result<DocumentIngestOutcome, HandlerError> {
        let mut conn = pool
            .get()
            .map_err(|e| HandlerError::internal(e.to_string()))?;
        let tx = conn
            .transaction()
            .map_err(|e| HandlerError::internal(e.to_string()))?;
        let outcome = write_document_ingest(
            &tx,
            &crate::ingest_document::DocumentRow {
                id: 0,
                sha256: input_sha_c,
                title: title_c,
                tier: tier_c,
                extractor: crate::ingest_document::DOC_CORRECTOR_EXTRACTOR.to_string(),
                extractor_version: stamp_c,
                pages,
                layout_unverified: true,
                source: source_c,
                domain: domain_c,
                owner: owner_c,
                extracted_utc: utc_c,
                markdown_sha256: md_sha_c,
                page_tiers: page_tiers_json,
                low_confidence_pages,
                ocr_engine,
            },
            &chunks_c,
            &embeddings_c,
            flagged_c,
        )
        .map_err(|e| HandlerError::internal(e.to_string()))?;
        tx.commit()
            .map_err(|e| HandlerError::internal(e.to_string()))?;
        outcome.announce(&events);
        Ok(outcome)
    })
    .await
    .map_err(|_| HandlerError::internal("Task join error".to_string()))??;
    Ok((outcome, ()))
}

/// The review posture's corrected-variant proposals (CA-6): the same gate,
/// the same cap, one proposal per chunk, nothing auto-promoted.
async fn propose_corrected_chunks(
    state: &Arc<AppState>,
    principal: Option<crate::auth::Principal>,
    corrected_markdown: &str,
    source: &str,
    domain: &str,
) -> Result<Vec<i64>, crate::handlers::HandlerError> {
    use crate::handlers::HandlerError;
    const MAX_REVIEW_CHUNKS: usize = 50;
    let chunks = chunker::chunk_markdown(corrected_markdown);
    if chunks.len() > MAX_REVIEW_CHUNKS {
        return Err(document_error(
            axum::http::StatusCode::BAD_REQUEST,
            "too_many_chunks_for_review",
            format!(
                "too_many_chunks_for_review (max 50 per corrected variant under review posture; got {})",
                chunks.len()
            ),
        ));
    }
    let mut ids = Vec::with_capacity(chunks.len());
    for chunk in &chunks {
        let p = crate::handlers::gate::create_proposal(
            state.clone(),
            principal.clone(),
            crate::handlers::gate::ProposalRequest {
                content: chunk.text.clone(),
                kind: "fact".to_string(),
                source: Some(source.to_string()),
                authority: None,
                observed_at: None,
                domain: Some(domain.to_string()),
                title: None,
                source_prompt: None,
                origin_context: None,
            },
        )
        .await
        .map_err(|e| HandlerError::internal(e.inner.message))?;
        ids.push(p.id);
    }
    Ok(ids)
}

/// The Tier-0 + OCR pipeline, verbatim as the improve05 round landed it: the
/// isolated child parse (pdf-extract is expect()-heavy on hostile and merely
/// unusual input — the CHILD dies alone, the parent refuses named), the
/// per-page emptiness routing, the VERBATIM merge, and the derived tier.
/// IMPROVE06 moved it into a helper UNCHANGED so the Tier-2 converter can
/// replace the whole lane when it runs — the doors downstream never know
/// which lane produced the pages.
#[allow(clippy::too_many_lines)]
async fn tier0_extract_and_route_ocr(
    pdf_bytes: &[u8],
    ocr_sidecar: Option<std::path::PathBuf>,
    tier: &str,
) -> Result<
    (
        crate::ingest_document::ExtractedDocument,
        Option<crate::ingest_document::OcrAssembly>,
        String,
    ),
    crate::handlers::HandlerError,
> {
    use crate::handlers::HandlerError;

    // ── Tier-0 extraction — THE ISOLATED PARSE. The parse runs in the
    // extract-document CHILD process: pdf-extract is expect()-heavy on
    // hostile (and merely unusual) input — measured 2026-11-07, a legitimate
    // arXiv paper panics it — and this server's release profile runs
    // panic = "abort" (the F-50a posture), so an in-process parse panic
    // would be a PROCESS DEATH: one request, no recovery. The child's abort
    // kills only the child; the parent answers a NAMED refusal. There is NO
    // in-process fallback: an extraction lane that can kill the server is
    // worse than a lane that refuses. The child itself enforces the cap and
    // answers no_text_layer deterministically (exit 9).
    let extracted = {
        let child_exe = crate::ingest_document::resolve_child_exe().ok_or_else(|| {
            document_error(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "document_extraction_unavailable",
                "the extract-document isolation child is not installed beside the server; Tier 0 refuses rather than parse untrusted bytes in-process".to_string(),
            )
        })?;
        let pdf = pdf_bytes.to_vec();
        task::spawn_blocking(move || {
            crate::ingest_document::extract_pages_via_child(&child_exe, &pdf)
        })
        .await
        .map_err(|_| {
            document_error(
                axum::http::StatusCode::BAD_REQUEST,
                "invalid_document",
                "the extraction task could not complete".to_string(),
            )
        })?
    };
    let extracted = match extracted {
        Ok(doc) => doc,
        Err(crate::ingest_document::ChildExtractError::NoTextLayer)
            if tier == crate::ingest_document::TIER_OCR =>
        {
            // The deterministic all-scan verdict, routed (OV-1's vacuous
            // form): EVERY page is image-only, so the sidecar request marks
            // nothing (all pages) and the reply defines the page count. The
            // per-page texts stay empty until the merge below.
            crate::ingest_document::ExtractedDocument { pages: Vec::new() }
        }
        Err(crate::ingest_document::ChildExtractError::NoTextLayer) => {
            return Err(document_error(
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                "no_text_layer",
                "the PDF has no text layer (image-only scan); Tier 0 extracts text layers only — the ocr tier (the shell-vision sidecar) is the scan-grade surface".to_string(),
            ));
        }
        Err(crate::ingest_document::ChildExtractError::ChildFailed) => {
            return Err(document_error(
                axum::http::StatusCode::BAD_REQUEST,
                "invalid_document",
                "the bytes do not parse as a PDF (the isolated extractor refused them)".to_string(),
            ));
        }
        Err(crate::ingest_document::ChildExtractError::ChildMissing) => {
            return Err(document_error(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "document_extraction_unavailable",
                "the extract-document isolation child is not installed beside the server; Tier 0 refuses rather than parse untrusted bytes in-process".to_string(),
            ));
        }
    };

    // ── the per-page hybrid routing (IMPROVE05, OV-1) ──
    // A page with a text layer is NEVER sent to the sidecar: per-page
    // emptiness of the extraction is the routing signal. The sidecar is
    // one-shot per document (the extract-document lifecycle): the request
    // marks exactly the empty pages, the reply's text is merged VERBATIM
    // into the page slots (no correction path exists — OV-5), and the
    // assembly carries the engine + confidence marks the emitter, the
    // header, and the row all read. A page Vision refused is a named
    // refusal for the DOCUMENT (the hole is never shipped).
    let mut extracted = extracted;
    let ocr_assembly: Option<crate::ingest_document::OcrAssembly> = if let Some(sidecar_exe) =
        ocr_sidecar
    {
        let empty_pages: Vec<usize> = extracted
            .pages
            .iter()
            .enumerate()
            .filter(|(_, p)| p.trim().is_empty())
            .map(|(i, _)| i + 1)
            .collect();
        let doc_pages = extracted.pages.len();
        if doc_pages == 0 || !empty_pages.is_empty() {
            let request_pages: Option<Vec<usize>> = if doc_pages == 0 {
                None
            } else {
                Some(empty_pages)
            };
            let pdf = pdf_bytes.to_vec();
            let exe = sidecar_exe.clone();
            let reply = task::spawn_blocking(move || {
                crate::ingest_document::ocr_pages_via_sidecar(
                    &exe,
                    &pdf,
                    request_pages.as_deref(),
                    doc_pages,
                )
            })
            .await
            .map_err(|_| HandlerError::internal("the OCR task could not complete".to_string()))?;
            let reply = match reply {
                Ok(reply) => reply,
                // The named fallbacks, each its own refusal: the
                // sidecar's own raster verdict propagates BY NAME; a
                // page Vision refused refuses the DOCUMENT naming the
                // indices (the hole is never shipped); a dead or
                // misframing sidecar is the 502 posture.
                Err(crate::ingest_document::OcrSidecarError::RasterFailed) => {
                    return Err(document_error(
                            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                            "raster_failed",
                            "the OCR sidecar could not rasterize the document (the bytes                              parsed for the text layer, but not for the renderer)"
                                .to_string(),
                        ));
                }
                Err(crate::ingest_document::OcrSidecarError::PageFailed(indices)) => {
                    return Err(document_error(
                        axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                        "ocr_page_failed",
                        format!(
                            "the OCR sidecar refused page(s) {}: a refused page is a \
                                 named failure, never a fabricated empty — the document is \
                                 not ingested with a hole",
                            indices
                                .iter()
                                .map(std::string::ToString::to_string)
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    ));
                }
                Err(
                    crate::ingest_document::OcrSidecarError::SidecarFailed
                    | crate::ingest_document::OcrSidecarError::BadReply(_),
                ) => {
                    return Err(document_error(
                        axum::http::StatusCode::BAD_GATEWAY,
                        "ocr_sidecar_failed",
                        "the OCR sidecar died, timed out, or answered nonsense; no \
                             extraction ran in-process as a fallback"
                            .to_string(),
                    ));
                }
            };
            // the reply defines the page count only for the all-scan case
            if doc_pages == 0 {
                extracted.pages = vec![String::new(); reply.pages.len()];
            }
            for page in &reply.pages {
                if page.index == 0 || page.index > extracted.pages.len() {
                    return Err(HandlerError::internal(format!(
                        "the OCR reply named page {} of a {}-page document",
                        page.index,
                        extracted.pages.len()
                    )));
                }
                extracted.pages[page.index - 1] = page.text.clone();
            }
            Some(crate::ingest_document::OcrAssembly {
                engine: reply.engine,
                pages: reply
                    .pages
                    .iter()
                    .map(|p| crate::ingest_document::OcrPageMark {
                        index: p.index,
                        confidence: p.confidence,
                    })
                    .collect(),
            })
        } else {
            // every page carries a text layer: nothing to OCR — the
            // honest record of what ran is the Tier-0 shape.
            None
        }
    } else {
        None
    };
    // The derived tier reflects what RAN (never the request's label): the
    // all-text shape is the Tier-0 vocabulary, all-OCR is `ocr`, both is
    // `mixed`.
    let derived_tier = ocr_assembly
        .as_ref()
        .map(|a| {
            if a.pages.len() == extracted.pages.len() {
                crate::ingest_document::TIER_OCR
            } else {
                crate::ingest_document::TIER_MIXED
            }
        })
        .unwrap_or(crate::ingest_document::TIER_TEXT_LAYER)
        .to_string();
    Ok((extracted, ocr_assembly, derived_tier))
}

/// The converter's named refusals, each its own answer (the protocol's exit
/// vocabulary mapped to the route's status codes): the bytes' fault is 422
/// with the bounded stderr tail in the MESSAGE (never a row); the kernel's
/// kill at the bound is 422; a remote/generative posture is 503. A contract
/// violation (missing files, marker/page disagreement) is the bytes' fault
/// named specifically — the document is refused, never shipped with a hole.
fn converter_refusal(e: crate::ingest_document::ConverterError) -> crate::handlers::HandlerError {
    use crate::ingest_document::ConverterError as E;
    match e {
        E::Failed(tail) => document_error(
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "converter_failed",
            format!("the conversion failed: {tail}"),
        ),
        E::ContractViolation(what) => document_error(
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "converter_failed",
            format!("the conversion failed: {what}"),
        ),
        E::Timeout => document_error(
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "converter_timeout",
            format!(
                "the converter exceeded CONVERTER_TIMEOUT_SECS ({} s) and was killed; \
                 no document was ingested",
                crate::ingest_document::CONVERTER_TIMEOUT_SECS
            ),
        ),
        E::RemoteRefused => document_error(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "converter_remote_refused",
            "the converter refused a remote-services posture (DOCLING_SERVICE_URL / \
             DOCLING_SERVICE_API_KEY / DOCLING_RS_VLM_ENDPOINT set); the Tier-2 tier \
             runs local-only"
                .to_string(),
        ),
    }
}

/// What a document write produced (the response fields the closure returns).
#[derive(Default)]
struct DocumentIngestOutcome {
    document_id: i64,
    chunk_ids: Vec<i64>,
    inserted: usize,
    duplicates: usize,
    quarantined_chunk_ids: Vec<i64>,
}

impl DocumentIngestOutcome {
    fn announce(&self, events: &Arc<AppState>) {
        if let Some(&id) = self.chunk_ids.first()
            && self.inserted > 0
            && self.quarantined_chunk_ids.is_empty()
        {
            publish(events, "remember", id);
        }
    }
}

/// Re-derive a stored document's markdown from its source bytes, under the
/// ROW's extracted stamp (the duplicate path). Deterministic: the same bytes
/// with the same extractor version re-produce the pinned artifact
/// byte-for-byte. The caller then verifies the header against the row's
/// pinned fields via `verify_document_header` — a re-serve that no longer
/// matches the row (an extractor moved under a stored document) refuses
/// named.
/// Why a stored document could not be re-derived. `Mismatch` is the DI-3
/// refusal (the row moved under the bytes); `OcrUnavailable` is the OCR
/// row's posture — the pinned engine's sidecar is not here;
/// `ConverterUnavailable`/`RemoteRefused` are the docling row's postures —
/// the converter is not runnable HERE/NOW (the improve05 shape, the
/// Tier-2 seam's own names).
enum RederiveFailure {
    Mismatch(String),
    OcrUnavailable,
    ConverterUnavailable,
    RemoteRefused,
}

fn rederive_document_markdown(
    pdf_bytes: &[u8],
    row: &crate::ingest_document::DocumentRow,
) -> Result<String, RederiveFailure> {
    // IMPROVE06: a docling row re-derives by running the tool AGAIN — the
    // same protocol spawn as the create path. The header it emits carries
    // the FRESH run's extractor stamp, so a moved tool name or version
    // fails verify_document_header BY NAME (the improve05 engine-pin law,
    // extractor-shaped); an absent tool refuses ConverterUnavailable; a
    // remote/generative posture in the operator's env refuses named.
    // IMPROVE16.1: a vlm row re-derives identically under its OWN tool
    // seam (BRAIN_VLM_OCR_PATH) and its own provenance value — the stamp
    // law is the same by-record law, so a moved shim version refuses the
    // same named way (VO-2's re-derive half).
    let tool_seam = if row.tier == crate::ingest_document::TIER_DOCLING {
        Some((
            crate::ingest_document::probe_document_converter(
                crate::config::document_converter_path().as_deref(),
            ),
            false,
        ))
    } else if row.tier == crate::ingest_document::TIER_VLM {
        Some((
            crate::ingest_document::probe_vlm_ocr(crate::config::vlm_ocr_path().as_deref()),
            true,
        ))
    } else {
        None
    };
    if let Some((probe, is_vlm)) = tool_seam {
        let tool = match probe {
            crate::ingest_document::ConverterProbe::Present(path) => path,
            crate::ingest_document::ConverterProbe::Unconfigured
            | crate::ingest_document::ConverterProbe::PathMissing => {
                return Err(RederiveFailure::ConverterUnavailable);
            }
        };
        let output = match crate::ingest_document::run_converter(&tool, pdf_bytes) {
            Ok(output) => output,
            Err(crate::ingest_document::ConverterError::RemoteRefused) => {
                return Err(RederiveFailure::RemoteRefused);
            }
            Err(crate::ingest_document::ConverterError::Timeout) => {
                return Err(RederiveFailure::Mismatch(
                    "the stored document's converter timed out on re-derivation".to_string(),
                ));
            }
            Err(e) => {
                return Err(RederiveFailure::Mismatch(format!(
                    "the stored document's converter re-run failed: {e}"
                )));
            }
        };
        let stripped_pages: Vec<String> = output
            .pages
            .iter()
            .map(|p| hygiene::strip_reasoning_blocks(p))
            .collect();
        let stripped_doc = crate::ingest_document::ExtractedDocument {
            pages: stripped_pages,
        };
        let markdown = crate::ingest_document::emit_annotated_markdown(
            &stripped_doc,
            &row.sha256,
            &row.source,
            &row.tier,
            &row.extracted_utc,
            // The tool's layout reading is the TOOL's claim; the row was
            // stored with the kernel's unverified posture either way.
            crate::ingest_document::LAYOUT_UNVERIFIED,
            &(if is_vlm {
                crate::ingest_document::DocumentProvenance::Vlm {
                    tool: output.tool,
                    version: output.version,
                }
            } else {
                crate::ingest_document::DocumentProvenance::Converter {
                    tool: output.tool,
                    version: output.version,
                }
            }),
        );
        crate::ingest_document::verify_document_header(&markdown, row)
            .map_err(RederiveFailure::Mismatch)?;
        return Ok(markdown);
    }
    // the same isolated boundary as the create path — the duplicate
    // re-derivation parses the same untrusted bytes.
    let exe = crate::ingest_document::resolve_child_exe().ok_or(RederiveFailure::Mismatch(
        "the extract-document isolation child is not installed".to_string(),
    ))?;
    let extracted = crate::ingest_document::extract_pages_via_child(&exe, pdf_bytes)
        .map_err(|e| RederiveFailure::Mismatch(format!("isolated extraction failed: {e:?}")))?;
    // IMPROVE05: an ocr/mixed row re-derives its OCR pages through the SAME
    // pipeline — the sidecar is probed again, the per-page emptiness routes
    // again, and the header is verified against the ROW (including the
    // pinned engine: an OS that moved under the stored document refuses,
    // the same law as an extractor version bump).
    let mut extracted = extracted;
    let ocr_assembly = if row.ocr_engine.is_some() {
        let sidecar_exe = match crate::ingest_document::probe_ocr_bridge(
            crate::config::ocr_bridge_path().as_deref(),
        ) {
            crate::ingest_document::OcrProbe::Present(path) => path,
            _ => return Err(RederiveFailure::OcrUnavailable),
        };
        let empty_pages: Vec<usize> = extracted
            .pages
            .iter()
            .enumerate()
            .filter(|(_, p)| p.trim().is_empty())
            .map(|(i, _)| i + 1)
            .collect();
        let doc_pages = extracted.pages.len();
        let reply = if doc_pages == 0 || !empty_pages.is_empty() {
            let request_pages: Option<Vec<usize>> = if doc_pages == 0 {
                None
            } else {
                Some(empty_pages)
            };
            match crate::ingest_document::ocr_pages_via_sidecar(
                &sidecar_exe,
                pdf_bytes,
                request_pages.as_deref(),
                doc_pages,
            ) {
                Ok(reply) => Some(reply),
                Err(crate::ingest_document::OcrSidecarError::RasterFailed) => {
                    return Err(RederiveFailure::Mismatch(
                        "the OCR sidecar could not rasterize the stored bytes".to_string(),
                    ));
                }
                Err(
                    crate::ingest_document::OcrSidecarError::SidecarFailed
                    | crate::ingest_document::OcrSidecarError::BadReply(_),
                ) => {
                    return Err(RederiveFailure::OcrUnavailable);
                }
                Err(crate::ingest_document::OcrSidecarError::PageFailed(indices)) => {
                    return Err(RederiveFailure::Mismatch(format!(
                        "the OCR sidecar refused page(s) {indices:?} on re-derivation"
                    )));
                }
            }
        } else {
            None
        };
        match reply {
            Some(reply) => {
                if doc_pages == 0 {
                    extracted.pages = vec![String::new(); reply.pages.len()];
                }
                for page in &reply.pages {
                    if page.index == 0 || page.index > extracted.pages.len() {
                        return Err(RederiveFailure::Mismatch(format!(
                            "the OCR reply named page {} of a {}-page document",
                            page.index,
                            extracted.pages.len()
                        )));
                    }
                    extracted.pages[page.index - 1] = page.text.clone();
                }
                Some(crate::ingest_document::OcrAssembly {
                    engine: reply.engine,
                    pages: reply
                        .pages
                        .iter()
                        .map(|p| crate::ingest_document::OcrPageMark {
                            index: p.index,
                            confidence: p.confidence,
                        })
                        .collect(),
                })
            }
            None => None,
        }
    } else {
        None
    };
    let provenance = ocr_assembly.map_or(
        crate::ingest_document::DocumentProvenance::TextLayer,
        crate::ingest_document::DocumentProvenance::Ocr,
    );
    let stripped_pages: Vec<String> = extracted
        .pages
        .iter()
        .map(|p| hygiene::strip_reasoning_blocks(p))
        .collect();
    let stripped_doc = crate::ingest_document::ExtractedDocument {
        pages: stripped_pages,
    };
    let markdown = crate::ingest_document::emit_annotated_markdown(
        &stripped_doc,
        &row.sha256,
        &row.source,
        &row.tier,
        &row.extracted_utc,
        // Tier 0 stored this row, so the layout posture is the Tier-0 one.
        crate::ingest_document::LAYOUT_UNVERIFIED,
        &provenance,
    );
    crate::ingest_document::verify_document_header(&markdown, row)
        .map_err(RederiveFailure::Mismatch)?;
    Ok(markdown)
}

/// Name a sender on every chunk of a document the store already holds (the
/// re-upload arm of `POST /ingest/document`, which writes no chunk). Its own
/// transaction; a failure refuses the request rather than answering
/// `duplicate` for a sender nobody recorded.
async fn record_document_sender(
    state: &Arc<AppState>,
    sha256: &str,
    title: &str,
    source: &str,
    owner: &Option<String>,
) -> Result<(), crate::handlers::HandlerError> {
    use crate::handlers::HandlerError;
    let pool = state.pool.clone();
    let uri = format!("document://{sha256}");
    let title = title.to_string();
    let origin = crate::gate::origin_for_source(Some(source));
    let owner = owner.clone();
    task::spawn_blocking(move || -> Result<(), HandlerError> {
        let mut conn = pool.get().map_err(HandlerError::db_down)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| HandlerError::internal(e.to_string()))?;
        chunk_support::record_same_document(&tx, &uri, owner.as_deref(), &title, origin)
            .map_err(|e| HandlerError::internal(e.to_string()))?;
        tx.commit()
            .map_err(|e| HandlerError::internal(e.to_string()))
    })
    .await
    .map_err(|_| HandlerError::internal("Task join error".to_string()))?
}

/// Store the chunks of an already stored document that the store no longer
/// holds, from the re-derived `markdown` (byte-identical to what was stored, so
/// the chunks are too). `row` is the document's row in the name of whoever sent
/// it now. The usual answer is "nothing is missing", which embeds nothing.
async fn restore_missing_chunks(
    state: &Arc<AppState>,
    row: crate::ingest_document::DocumentRow,
    markdown: &str,
) -> Result<DocumentIngestOutcome, crate::handlers::HandlerError> {
    use crate::handlers::HandlerError;
    let chunks = chunker::chunk_markdown(markdown);
    let quarantine_flagged = match screen::screen(markdown, &row.title) {
        screen::ScreenResult::Reject => {
            return Err(document_error(
                axum::http::StatusCode::BAD_REQUEST,
                "invalid_document",
                "Input contains suspicious patterns".to_string(),
            ));
        }
        verdict => verdict == screen::ScreenResult::Quarantine,
    };
    let pool = state.pool.clone();
    let model = Arc::clone(&state.model);
    let events = Arc::clone(state);
    task::spawn_blocking(move || -> Result<DocumentIngestOutcome, HandlerError> {
        let internal = |e: &dyn std::fmt::Display| HandlerError::internal(e.to_string());
        let mut conn = pool.get().map_err(HandlerError::db_down)?;
        let mut missing = false;
        for chunk in &chunks {
            let hash = format!("{:016x}", xxh3_64(chunk.text.as_bytes()));
            missing |= chunk_support::existing_chunk(&conn, &hash, &row.domain)
                .map_err(|e| internal(&e))?
                .is_none();
        }
        if !missing {
            return Ok(DocumentIngestOutcome::default());
        }
        let refs: Vec<&str> = chunks.iter().map(|c| c.text.as_str()).collect();
        let embeddings = model.encode(&refs);
        if embeddings.len() != chunks.len() {
            return Err(HandlerError::internal(
                "Embedding count mismatch".to_string(),
            ));
        }
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| internal(&e))?;
        // Looked up again under the write lock: a withdrawal since then may have
        // taken the row, and text without its row would be unanswerable.
        let stored = crate::ingest_document::find_document_by_sha(&tx, &row.sha256)
            .map_err(|e| internal(&e))?;
        let document_id = if let Some(stored) = stored {
            stored.id
        } else {
            crate::ingest_document::insert_document_row(&tx, &row).map_err(|e| internal(&e))?
        };
        let outcome = write_document_chunks(
            &tx,
            &row,
            document_id,
            &chunks,
            &embeddings,
            quarantine_flagged,
        )
        .map_err(|e| internal(&e))?;
        tx.commit().map_err(|e| internal(&e))?;
        outcome.announce(&events);
        Ok(outcome)
    })
    .await
    .map_err(|_| HandlerError::internal("Task join error".to_string()))?
}

/// The document write, one tx: the document row, the chunk rows (the
/// markdown-door semantics: dedupe, vec0 int8+binary, quarantine flag), the
/// `sources` linkage under `document://{sha}` so recall provenance resolves,
/// and the audit record. The document row commits or rolls back WITH its
/// chunks — a visible chunk whose row is missing is a found bug.
fn write_document_ingest(
    tx: &rusqlite::Transaction<'_>,
    row: &crate::ingest_document::DocumentRow,
    chunks: &[chunker::Chunk],
    embeddings: &[Vec<f32>],
    quarantine_flagged: bool,
) -> Result<DocumentIngestOutcome, anyhow::Error> {
    // the document row first — the chunks' provenance anchor.
    let document_id = crate::ingest_document::insert_document_row(tx, row)?;
    write_document_chunks(tx, row, document_id, chunks, embeddings, quarantine_flagged)
}

/// The chunks, source linkage and audit row of [`write_document_ingest`], for a
/// document whose row exists. A chunk the store holds is not written twice.
fn write_document_chunks(
    tx: &rusqlite::Transaction<'_>,
    row: &crate::ingest_document::DocumentRow,
    document_id: i64,
    chunks: &[chunker::Chunk],
    embeddings: &[Vec<f32>],
    quarantine_flagged: bool,
) -> Result<DocumentIngestOutcome, anyhow::Error> {
    let mut inserted_ids: Vec<i64> = Vec::with_capacity(chunks.len());
    let mut quarantined_ids: Vec<i64> = Vec::new();
    let mut inserted = 0usize;
    let mut duplicates = 0usize;
    let mut first_id = 0i64;
    // chunks another writer already stored: (row id, this document's index).
    let mut shared: Vec<(i64, usize)> = Vec::new();

    for (idx, chunk) in chunks.iter().enumerate() {
        // plain xxh3 content hash (no source_path namespacing): the document
        // door's chunks dedupe against the WHOLE corpus — the existing door's
        // semantics. A page whose text already exists is a duplicate, not a
        // second row.
        let content_hash = format!("{:016x}", xxh3_64(chunk.text.as_bytes()));
        if let Some(existing_id) = chunk_support::existing_chunk(tx, &content_hash, &row.domain)? {
            duplicates += 1;
            shared.push((existing_id, idx));
            continue;
        }
        tx.execute(
            "INSERT INTO knowledge
               (title, content, source, content_hash, document_id, chunk_index,
                heading_path, line_start, line_end, pii, owner, origin, domain, governance_hash)
             VALUES (?1, ?2, 'document', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            rusqlite::params![
                &row.title,
                &chunk.text,
                &content_hash,
                // the document grouping key IS the content sha — chunks point
                // at the documents row by its unique key.
                &row.sha256,
                idx as i64,
                &chunk.heading_path,
                chunk.line_start as i64,
                chunk.line_end as i64,
                crate::gate::pii_flag(&row.title, &chunk.text)
                    || crate::gate::pii_flag(&chunk.heading_path, ""),
                &row.owner,
                crate::gate::origin_for_source(Some(&row.source)),
                &row.domain,
                crate::service::ingest::governance_hash(
                    row.owner.as_deref(),
                    "private",
                    &row.domain,
                ),
            ],
        )?;
        let k_id = tx.last_insert_rowid();
        if first_id == 0 {
            first_id = k_id;
        }
        inserted_ids.push(k_id);
        // the vec0 write, fail-loud: a chunk stored without its vector is
        // silently degraded (the markdown-door law). Quarantined chunks get
        // NO vector — the same gate as every other surface (the ANN top-k
        // must not surface a flagged row).
        let emb = &embeddings[idx];
        if !quarantine_flagged {
            tx.execute(
                "INSERT INTO vec_knowledge(knowledge_id, embedding_int8, embedding_bit, source, created_at)
                 VALUES (?1, vec_quantize_int8(?2, 'unit'), vec_quantize_binary(?2), 'document', datetime('now'))",
                rusqlite::params![k_id, emb.as_bytes()],
            )?;
        }
        inserted += 1;
    }

    // quarantine flag IN-TX, fail-closed: a screen hit that MUST be flagged
    // is never stored clean (the /ingest/memory law).
    if quarantine_flagged {
        for id in &inserted_ids {
            tx.execute("UPDATE knowledge SET flagged = 1 WHERE id = ?1", [id])?;
        }
        quarantined_ids.extend(inserted_ids.iter().copied());
    }

    // the sources linkage: one canonical source row per document
    // (`document://{sha}`), one revision (the markdown IS the revision), the
    // chunks linked. Fail-loud: an orphan chunk with no source linkage is a
    // real bug (the vault-door law). A document whose every chunk was already
    // stored gets its source row too: it states those chunks.
    if !chunks.is_empty() {
        let source_uri = format!("document://{}", row.sha256);
        let source_id =
            sources::upsert_source(tx, &source_uri, sources::KIND_DOCUMENT, Some(&row.title))?;
        let revision = sources::compute_revision(&row.markdown_sha256);
        let outcome = sources::upsert_revision(
            tx,
            source_id,
            &revision,
            Some(&row.sha256),
            inserted_ids.len() + shared.len(),
            0,
        )?;
        let revision_id = outcome.id();
        sources::link_chunks(tx, source_id, revision_id, &inserted_ids)?;
        // evidence stamp: the document's extraction event is the observation.
        // AUTHORITY_VAULT (0.8, the unverified-external factor) — an imported
        // document is not a trusted local write; the confidence factor treats
        // it like other imported content.
        sources::stamp_evidence(
            tx,
            first_id,
            &row.extracted_utc,
            None,
            None,
            sources::AUTHORITY_VAULT,
        )?;
        // After the link, so a paragraph this document repeats finds its own
        // (source, owner) on the row and records nothing.
        for (existing_id, idx) in &shared {
            let chunk = &chunks[*idx];
            chunk_support::record_writer(
                tx,
                *existing_id,
                &chunk_support::Writer {
                    owner: row.owner.as_deref(),
                    source_id: Some(source_id),
                    revision_id: Some(revision_id),
                    title: Some(&row.title),
                    source: Some("document"),
                    document_id: Some(&row.sha256),
                    chunk_index: Some(*idx as i64),
                    heading_path: Some(&chunk.heading_path),
                    line_start: Some(chunk.line_start as i64),
                    line_end: Some(chunk.line_end as i64),
                    origin: Some(crate::gate::origin_for_source(Some(&row.source))),
                    authority: Some(f64::from(sources::AUTHORITY_VAULT)),
                    observed_at: Some(&row.extracted_utc),
                    flagged: quarantine_flagged,
                    ..Default::default()
                },
            )?;
        }
    }

    // audit: hash-only, INSIDE the tx (the crash-window law — the write and
    // its evidence commit or roll back together).
    crate::audit::record(
        tx,
        crate::audit::AuditKind::Ingest,
        "api",
        &row.sha256,
        crate::audit::AuditStatus::Ok,
        "document",
    );

    Ok(DocumentIngestOutcome {
        document_id,
        chunk_ids: inserted_ids,
        inserted,
        duplicates,
        quarantined_chunk_ids: quarantined_ids,
    })
}

/// The scholarly provenance JSON (IMPROVE07, SA-8): build the `scholar_meta`
/// value from the extended frontmatter vocabulary — `None` when NO scholarly
/// key is present (a document without scholarly frontmatter persists NULL,
/// byte-compatible with every pre-extension row). The DOI normalizes through
/// the ONE named normalizer (SA-6 — a second normalizer is a found bug);
/// every other key is stored verbatim. Unknown frontmatter keys never reach
/// this function: they dropped in the vault sink arm.
pub(crate) fn scholar_meta_from_frontmatter(fm: &vault::Frontmatter) -> Option<String> {
    use serde_json::{Map, Value};
    let mut m = Map::new();
    if let Some(doi) = fm
        .doi
        .as_deref()
        .map(crate::scholar::normalize_doi)
        .filter(|s| !s.is_empty())
    {
        m.insert("doi".to_string(), Value::String(doi));
    }
    if let Some(v) = fm.pmid.as_deref().filter(|s| !s.trim().is_empty()) {
        m.insert("pmid".to_string(), Value::String(v.to_string()));
    }
    if let Some(v) = fm.source_api.as_deref().filter(|s| !s.trim().is_empty()) {
        m.insert("source_api".to_string(), Value::String(v.to_string()));
    }
    if let Some(v) = fm.fetched_at.as_deref().filter(|s| !s.trim().is_empty()) {
        m.insert("fetched_at".to_string(), Value::String(v.to_string()));
    }
    if let Some(v) = fm.license.as_deref().filter(|s| !s.trim().is_empty()) {
        m.insert("license".to_string(), Value::String(v.to_string()));
    }
    if let Some(v) = fm.retracted.as_deref().filter(|s| !s.trim().is_empty()) {
        m.insert("retracted".to_string(), Value::String(v.to_string()));
    }
    if m.is_empty() {
        None
    } else {
        Some(Value::Object(m).to_string())
    }
}

/// The scholarly provenance persist (IMPROVE07): ONE UPDATE over the
/// document's rows, in the ingest tx (commits or rolls back WITH the write,
/// the audit-row discipline). The domain-move precedent keeps
/// `write_markdown_ingest`'s signature stable; running by `document_id`
/// (not the insert path) means a re-fetch of the same record updates the
/// machine flag even when every chunk dedupes — the retraction signal must
/// survive its own no-op re-serve.
pub(crate) fn persist_scholar_meta(
    tx: &rusqlite::Transaction<'_>,
    doc_id: &str,
    meta_json: &str,
) -> Result<(), AppError> {
    chunk_support::set_scholar_meta(tx, doc_id, meta_json)
        .map_err(|e| AppError::Internal(e.to_string()))
}

/// An unchanged file states its edges again, so a store that held them before
/// statements were recorded learns who else states each one. Same names and gate
/// as the write below; a flagged text states nothing, and nothing is created.
fn restate_file_edges(
    tx: &rusqlite::Transaction<'_>,
    edges: &[(String, String, String)],
    chunk_id: i64,
) -> Result<(), AppError> {
    for (rel, from, to) in edges {
        let (Ok(rel), Ok(from), Ok(to)) = (
            crate::handlers::normalize_rel_type(rel),
            crate::handlers::normalize_name(from),
            crate::handlers::normalize_name(to),
        ) else {
            continue;
        };
        if let crate::service::edge_gate::EdgeVerdict::Accept =
            crate::service::edge_gate::gate_edge(&rel, &from, &to)
        {
            edge_support::restate_edge(tx, (&rel, &from, &to), chunk_id)
                .map_err(|e| AppError::Internal(e.to_string()))?;
        }
    }
    Ok(())
}

/// pure DB-write for a markdown ingest. Extracted from `ingest_markdown`
/// so the vault dedup/replace + KG-edge logic is unit-testable without the
/// embedding model. Caller provides pre-computed embeddings (one per chunk).
///
/// Vault semantics (when `source_path` is `Some`):
///   - unchanged file (existing chunk-hash set == new set) → true no-op;
///   - changed file → old chunks + vec0 rows for that path swept, then re-inserted;
///   - content_hash namespaced with source_path so vault chunks never collide
///     with memories or other files under the global unique index.
///
/// `edges` are document-level KG relations `(rel, from, to)` attached to the
/// first inserted chunk.
///
/// `raw_content` is the original payload (frontmatter + body). It feeds
/// `sources::compute_revision` so any change anywhere in the file — including
/// frontmatter that never reaches the chunks — yields a new revision. Vault
/// ingests (source_path set) are linked to a `sources`/`source_revisions` row;
/// interactive adds (no source_path) stay unlinked, matching the legacy
/// behavior (from before source linkage existed).
//
// ponytail: 8 positional args is past clippy's 7-arg default. Bundling them into
// a `MarkdownIngest` struct is pure ceremony here — this is a private fn with one
// production caller (ingest_markdown) plus unit tests, all of which would have
// to spell every field by name anyway. The signature stays verbose-but-honest.
#[allow(clippy::too_many_arguments)]
pub fn write_markdown_ingest(
    tx: &rusqlite::Transaction<'_>,
    chunks: &[chunker::Chunk],
    embeddings: &[Vec<f32>],
    doc_title: &str,
    doc_id: &str,
    source_path: &Option<String>,
    edges: &[(String, String, String)],
    raw_content: &str,
    quarantine_flagged: bool,
    owner: &Option<String>,
    scholar_meta: Option<&str>,
) -> Result<(i64, usize, usize, usize), AppError> {
    // The ingest kind (IMPROVE07): scholarly frontmatter ⇒ the record IS a
    // scholarly record — the kind stamps BOTH rows (the recall kind filter
    // scopes on it). Plain markdown is byte-compatible with every row
    // stored before the extension.
    let source_kind = if scholar_meta.is_some() {
        "scholarly"
    } else {
        "markdown"
    };
    let mut first_id = 0;
    let mut inserted = 0usize;
    let mut duplicates = 0usize;
    // collect inserted chunk ids so we can link them to source+revision
    // after the per-chunk INSERT loop. The vec is left empty for unchanged files.
    let mut inserted_ids: Vec<i64> = Vec::with_capacity(chunks.len());

    if let Some(sp) = source_path.as_deref() {
        let seed = xxh3_64(sp.as_bytes());
        let new_hashes: Vec<String> = chunks
            .iter()
            .map(|c| format!("{:016x}", xxh3_64_with_seed(c.text.as_bytes(), seed)))
            .collect();
        let mut existing: Vec<String> = {
            let mut stmt = tx
                .prepare("SELECT content_hash FROM knowledge WHERE source_path = ?1")
                .map_err(|e| AppError::Internal(e.to_string()))?;
            let rows = stmt
                .query_map(params![sp], |r| r.get::<_, String>(0))
                .map_err(|e| AppError::Internal(e.to_string()))?;
            rows.filter_map(|r| r.ok()).collect()
        };
        existing.sort();
        if existing == new_hashes {
            // Unchanged file: true no-op on chunks, but still refresh source /
            // revision observed_at and link any legacy rows that have NULL
            // source_id (the first source-linked ingest of a file ingested before
            // linkage existed).
            let existing_ids: Vec<i64> = {
                let mut stmt = tx
                    .prepare("SELECT id FROM knowledge WHERE source_path = ?1 ORDER BY id")
                    .map_err(|e| AppError::Internal(e.to_string()))?;
                let rows = stmt
                    .query_map(params![sp], |r| r.get::<_, i64>(0))
                    .map_err(|e| AppError::Internal(e.to_string()))?;
                rows.filter_map(|r| r.ok()).collect()
            };
            // Best-effort: source linkage on the no-op path must not retroactively
            // break a previously-working ingest. The chunks themselves are unchanged.
            let _ = link_vault_source(tx, sp, doc_title, raw_content, &existing_ids);
            let first = existing_ids.first().copied().unwrap_or(0);
            if !quarantine_flagged {
                restate_file_edges(tx, edges, first)?;
            }
            return Ok((first, 0, chunks.len(), 0));
        }
        // Changed file: sweep old chunks (+ their vec0 rows) for this path.
        let stale_ids: Vec<i64> = {
            let mut stmt = tx
                .prepare("SELECT id FROM knowledge WHERE source_path = ?1")
                .map_err(|e| AppError::Internal(e.to_string()))?;
            let rows = stmt
                .query_map(params![sp], |r| r.get::<_, i64>(0))
                .map_err(|e| AppError::Internal(e.to_string()))?;
            rows.filter_map(|r| r.ok()).collect()
        };
        // The changed-file sweep is an erasure path: a held chunk refuses the
        // re-ingest (same 409 fence as /purge) — litigation-frozen evidence
        // must not vanish because its source file changed on disk.
        crate::legal_hold::refuse_if_held(tx, &stale_ids)
            .map_err(|e| AppError::Conflict(format!("{}: {}", e.inner.code, e.inner.message)))?;
        for id in &stale_ids {
            // was `let _ =` — a stale vec0 row would
            // surface the old chunk in retrieval after the file changed.
            tx.execute(
                "DELETE FROM vec_knowledge WHERE knowledge_id = ?1",
                params![id],
            )
            .map_err(|e| AppError::Internal(e.to_string()))?;
        }
        // The graph edges the old chunks state: one another text also states
        // passes to it, the rest go, and the new chunks state theirs below.
        edge_support::withdraw_chunks(tx, &stale_ids, &mut Default::default())
            .map_err(|e| AppError::Internal(e.to_string()))?;
        // The FTS trigger cleans up the rest.
        tx.execute("DELETE FROM knowledge WHERE source_path = ?1", params![sp])
            .map_err(|e| AppError::Internal(e.to_string()))?;
    }

    for (idx, chunk) in chunks.iter().enumerate() {
        let content_hash = match source_path.as_deref() {
            Some(sp) => format!(
                "{:016x}",
                xxh3_64_with_seed(chunk.text.as_bytes(), xxh3_64(sp.as_bytes()))
            ),
            None => format!("{:016x}", xxh3_64(chunk.text.as_bytes())),
        };
        // Idempotent: skip chunks already present (stable per content hash).
        if let Some(existing_id) = chunk_support::existing_chunk(tx, &content_hash, "global")
            .map_err(|e| AppError::Internal(e.to_string()))?
        {
            duplicates += 1;
            // A vault file's hash carries its path, so its only duplicate is a
            // paragraph the same file repeats: nobody new to name.
            if source_path.is_none() {
                chunk_support::record_writer(
                    tx,
                    existing_id,
                    &chunk_support::Writer {
                        owner: owner.as_deref(),
                        title: Some(doc_title),
                        source: Some(source_kind),
                        document_id: Some(doc_id),
                        chunk_index: Some(idx as i64),
                        heading_path: Some(&chunk.heading_path),
                        line_start: Some(chunk.line_start as i64),
                        line_end: Some(chunk.line_end as i64),
                        scholar_meta,
                        flagged: quarantine_flagged,
                        ..Default::default()
                    },
                )
                .map_err(|e| AppError::Internal(e.to_string()))?;
            }
            continue;
        }

        tx.execute(
            "INSERT INTO knowledge
               (title, content, source, content_hash, document_id, chunk_index,
                heading_path, line_start, line_end, source_path, pii, owner, governance_hash,
                scholar_meta)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                doc_title,
                &chunk.text,
                source_kind,
                &content_hash,
                doc_id,
                idx as i64,
                &chunk.heading_path,
                chunk.line_start as i64,
                chunk.line_end as i64,
                source_path,
                // a whole imported document lands unflagged without this, so an
                // operator's customer-notes import leaked every PAN in the file.
                //
                // `heading_path` IS STORED ON THE ROW but the chunker removes
                // the heading bytes from `chunk.text`, so scanning only
                // title+text missed a heading that is itself an address
                //. The read sites emit `heading_path` under this
                // flag, so the flag must cover every stored free-text field.
                crate::gate::pii_flag(doc_title, &chunk.text)
                    || crate::gate::pii_flag(&chunk.heading_path, ""),
                owner,
                // governance tuple as STORED: chunks insert into 'global'
                // (the frontmatter domain move below recomputes the hash in
                // the same tx as the move when the domain differs).
                crate::service::ingest::governance_hash(owner.as_deref(), "private", "global",),
                scholar_meta,
            ],
        )
        .map_err(|e| AppError::Internal(e.to_string()))?;

        let k_id = tx.last_insert_rowid();
        if first_id == 0 {
            first_id = k_id;
        }
        inserted_ids.push(k_id);

        let emb = &embeddings[idx];
        // was `let _ =` — a chunk stored without its
        // vector is silently degraded. Fail the batch; no half-stored chunks.
        tx.execute(
            "INSERT INTO vec_knowledge(knowledge_id, embedding_int8, embedding_bit, source, created_at)
             VALUES (?1, vec_quantize_int8(?2, 'unit'), vec_quantize_binary(?2), ?3, datetime('now'))",
            params![k_id, emb.as_bytes(), source_kind],
        )
        .map_err(|e| AppError::Internal(e.to_string()))?;
        inserted += 1;
    }

    // under Quarantine policy the ingested content tripped the
    // injection screen — flag every inserted chunk so retrieval excludes it.
    if quarantine_flagged && !inserted_ids.is_empty() {
        let ph = std::iter::repeat_n("?", inserted_ids.len())
            .collect::<Vec<_>>()
            .join(",");
        let params_ref: Vec<&dyn rusqlite::ToSql> = inserted_ids
            .iter()
            .map(|id| id as &dyn rusqlite::ToSql)
            .collect();
        tx.execute(
            &format!("UPDATE knowledge SET flagged = 1 WHERE id IN ({ph})"),
            params_ref.as_slice(),
        )
        .map_err(|e| AppError::Internal(e.to_string()))?;
    }

    // link the freshly-inserted chunks to their canonical source +
    // revision. Fail-loud here (unlike the unchanged path above): an orphan
    // chunk with no source linkage is a real bug we want to surface, not a
    // degraded ingest. Vault ingests only — interactive adds stay unlinked.
    if let Some(sp) = source_path.as_deref()
        && !inserted_ids.is_empty()
    {
        link_vault_source(tx, sp, doc_title, raw_content, &inserted_ids)?;
    }

    // Document-level knowledge graph: attach relations to the first chunk.
    // Targets that don't exist yet are still created as placeholder entities
    // so the graph is complete when their file is later ingested.
    //
    // quarantined evidence must NOT become durable graph
    // structure — skip edge creation when this ingest was flagged.
    //
    // The graph's write edge is DECLINE-AND-COUNT: every edge endpoint here
    // is prose-derived (headings, bold terms, code spans, wikilink targets,
    // frontmatter tags/aliases, legacy `[[rel::entity]]` annotations), so
    // each name/type is normalized into the graph's closed charset before
    // any row is written. A non-conforming endpoint SKIPS its edge — counted
    // into the response's `edges_skipped` + one audit note — never a 400
    // (a hostile heading must not fail a document) and never a verbatim
    // entity row (the graph stays a closed set the read seam can vouch for).
    //
    // After the charset comes the shared edge gate (S1): the same
    // `gate_edge` arbiter every write site runs. A rejection drops the edge
    // the same way — counted, never a 400 — with one audit row naming the
    // reason (a code constant; never edge text: 20,756-character names
    // exist in this store). The gate runs BEFORE the endpoint inserts, so a
    // rejected edge leaves no orphan entities.
    let mut edges_skipped = 0usize;
    if !quarantine_flagged && first_id != 0 && !edges.is_empty() {
        for (rel, from, to) in edges {
            let (Some(rel), Some(from), Some(to)) = (
                crate::handlers::normalize_rel_type(rel).ok(),
                crate::handlers::normalize_name(from).ok(),
                crate::handlers::normalize_name(to).ok(),
            ) else {
                edges_skipped += 1;
                continue;
            };
            match crate::service::edge_gate::gate_edge(&rel, &from, &to) {
                crate::service::edge_gate::EdgeVerdict::Accept => {}
                crate::service::edge_gate::EdgeVerdict::Reject(reason) => {
                    edges_skipped += 1;
                    // audit-write failure is an error path and denies loudly
                    // (rollback) — repo law.
                    crate::audit::record_tenant_checked(
                        tx,
                        crate::audit::AuditKind::Ingest,
                        "api",
                        doc_id,
                        crate::audit::AuditStatus::Ok,
                        &reason.audit_detail(),
                        crate::audit::DEFAULT_TENANT,
                    )
                    .map_err(|e| AppError::Internal(format!("gate rejection audit failed: {e}")))?;
                    continue;
                }
            }
            tx.execute(
                "INSERT OR IGNORE INTO entities (name) VALUES (?1)",
                params![from],
            )
            .map_err(|e| AppError::Internal(e.to_string()))?;
            tx.execute(
                "INSERT OR IGNORE INTO entities (name) VALUES (?1)",
                params![to],
            )
            .map_err(|e| AppError::Internal(e.to_string()))?;
            let from_id: i64 = tx
                .query_row(
                    "SELECT id FROM entities WHERE name = ?1",
                    params![from],
                    |r| r.get(0),
                )
                .map_err(|e| AppError::Internal(e.to_string()))?;
            let to_id: i64 = tx
                .query_row(
                    "SELECT id FROM entities WHERE name = ?1",
                    params![to],
                    |r| r.get(0),
                )
                .map_err(|e| AppError::Internal(e.to_string()))?;
            edge_support::state_edge(
                tx,
                &edge_support::Edge {
                    from: from_id,
                    to: to_id,
                    kind: &rel,
                    window: (None, None),
                    created_at: None,
                    superseded_at: None,
                },
                first_id,
            )
            .map_err(|e| AppError::Internal(e.to_string()))?;
        }
    }
    if edges_skipped > 0 {
        // one evidence note per ingest naming the decline count —
        // identifiers only (the doc id + the count), inside the caller's tx.
        crate::audit::record(
            tx,
            crate::audit::AuditKind::Ingest,
            "api",
            doc_id,
            crate::audit::AuditStatus::Ok,
            &format!("edges_skipped:{edges_skipped}"),
        );
    }

    Ok((first_id, inserted, duplicates, edges_skipped))
}

/// compose the source/revision/link calls for one vault file into a
/// single helper so the unchanged and changed paths in `write_markdown_ingest`
/// share one implementation. Idempotent at every layer:
///   - `upsert_source` reuses the row (or reactivates a deleted one);
///   - `upsert_revision` is a no-op if the revision hash already exists for
///     this source (just bumps `observed_at`);
///   - `link_chunks` re-runs UPDATEs that are no-ops on already-linked rows.
///
/// `raw_content` is the file's full original payload; `chunk_ids` are the
/// knowledge rows that should point at this source + revision.
pub(crate) fn link_vault_source(
    tx: &rusqlite::Transaction<'_>,
    source_path: &str,
    title: &str,
    raw_content: &str,
    chunk_ids: &[i64],
) -> Result<(), AppError> {
    let source_id = sources::upsert_source(tx, source_path, sources::KIND_VAULT, Some(title))
        .map_err(|e| AppError::Internal(e.to_string()))?;
    let revision = sources::compute_revision(raw_content);
    let outcome = sources::upsert_revision(
        tx,
        source_id,
        &revision,
        None,
        chunk_ids.len(),
        raw_content.len() as u64,
    )
    .map_err(|e| AppError::Internal(e.to_string()))?;
    let revision_id = match outcome {
        sources::RevisionOutcome::Unchanged(id) | sources::RevisionOutcome::Created { id, .. } => {
            id
        }
    };
    if !chunk_ids.is_empty() {
        sources::link_chunks(tx, source_id, revision_id, chunk_ids)
            .map_err(|e| AppError::Internal(e.to_string()))?;
        // stamp temporal evidence on the freshly-linked vault chunks.
        // valid_from defaults to observed_at (no world-time beyond ingest time is
        // known for a vault file); authority is the vault kind's constant.
        let observed = jiff::Timestamp::now()
            .strftime("%Y-%m-%dT%H:%M:%S%.f%:z")
            .to_string();
        // was `let _ =` — a silently-missed evidence
        // stamp left vault chunks with no temporal provenance. Fail the ingest;
        // the caller reports it (matching link_chunks above).
        for cid in chunk_ids {
            sources::stamp_evidence(tx, *cid, &observed, None, None, sources::AUTHORITY_VAULT)
                .map_err(|e| AppError::Internal(e.to_string()))?;
        }
    }
    Ok(())
}

pub(crate) async fn reindex(
    State(s): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
) -> (axum::http::StatusCode, Json<serde_json::Value>) {
    // AuthZ admin gate (v1.2 matrix: reindex is an operator
    // surface). Legacy shape — see `/add`. `None` principal (no JWT) = superuser.
    let answer = |body: serde_json::Value| (axum::http::StatusCode::OK, Json(body));
    if let Err(e) =
        crate::handlers::authorize(&principal.0, crate::auth::Action::Admin, "", "global")
    {
        return answer(serde_json::json!({ "error": e.inner.message }));
    }
    let job = match crate::handlers::jobs::KernelJob::open(
        &s,
        crate::service::jobs::JobKind::Reindex,
        crate::service::jobs::JobSource::Api,
        crate::handlers::owner_stamp(&principal),
    )
    .await
    {
        Ok(job) => job,
        Err(e) if e.status == axum::http::StatusCode::CONFLICT => {
            return (e.status, Json(serde_json::json!({ "error": e.inner.code })));
        }
        Err(e) => return answer(serde_json::json!({ "error": e.inner.message })),
    };
    let run = tokio::spawn(job.reindex())
        .await
        .unwrap_or_else(|e| Err(format!("task join error: {e}")));
    answer(match run {
        Ok(run) if run.cancelled => serde_json::json!({
            "error": "reindex_cancelled",
            "reembedded": run.reembedded,
            "skipped": run.skipped
        }),
        Ok(run) => serde_json::json!({
            "status": "completed",
            "reembedded": run.reembedded,
            "skipped": run.skipped
        }),
        Err(why) => serde_json::json!({ "error": why }),
    })
}

pub async fn get_chunk(
    State(state): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    headers: axum::http::HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, AppError> {
    // AuthZ read gate, scoped to the requested domain.
    let domain = handlers::domain_from_headers(&headers);
    crate::handlers::authorize(
        &principal.0,
        crate::auth::Action::Read,
        "",
        domain.as_deref().unwrap_or("global"),
    )
    .map_err(|e| AppError::Forbidden(e.inner.message))?;
    // resolve pool from X-Brain-Domain header.
    let pool = handlers::resolve_domain_pool(&state.registry, domain.as_deref())
        .unwrap_or(state.pool.clone());
    // the read scope is the header-resolved
    // domain label. The SQL predicate below binds the same label so an id can
    // never cross domains in shim mode (multi-db pools are territory-scoped
    // already); the composite record gate (v1.14 scope / v1.23 role) resolves
    // once here, before the blocking closure may touch the pool.
    let label = domain
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("global")
        .to_string();
    let record_gate = crate::handlers::gate::record_read_gate(&principal.0, &state.pool);
    // mask PII for non-admin principals like /recall does —
    // the pii-flagged row's content never leaves unmasked through the legacy
    // read path (loopback/opaque stays unmasked by design). The row LOAD
    // lives in the lifecycle fetch core (domain-scoped, stored forms); the
    // read seam + the row's own re-authz stay HERE at the emission boundary.
    let pii_principal = principal.0.clone();
    let row = task::spawn_blocking(move || -> Result<Option<serde_json::Value>, AppError> {
        let conn = pool.get().map_err(|e| AppError::Internal(e.to_string()))?;
        let rec = crate::service::lifecycle::fetch::chunk_in_domain(&conn, id, &label)
            .map_err(|e| AppError::Internal(e.to_string()))?;
        let Some(rec) = rec else {
            return Ok(None);
        };
        let pii_flag = rec.pii;
        // title + heading_path ride the same read seam as
        // content (PII redaction + invisible-Unicode strip). `source` too
        // (the 2026-09-11 audit's seam-gap fix): it is client free-text on
        // the write side (proposal promotion carries it verbatim), so the
        // by-id read must strip it exactly like /quarantine already does.
        let title = crate::gate::sanitize_read_opt(rec.title, pii_flag, &pii_principal);
        let heading_path =
            crate::gate::sanitize_read_opt(rec.heading_path, pii_flag, &pii_principal);
        let source = crate::gate::sanitize_read_opt(rec.source, pii_flag, &pii_principal);
        let value = serde_json::json!({
            "id": rec.id,
            "title": title,
            "content": crate::gate::sanitize_read(&rec.content, pii_flag, &pii_principal),
            "source": source,
            "document_id": rec.document_id,
            "chunk_index": rec.chunk_index,
            "heading_path": heading_path,
            "line_start": rec.line_start,
            "line_end": rec.line_end,
            "created_at": rec.created_at,
            "source_uri": rec.source_uri,
            "revision_id": rec.revision_id,
            // the quarantine marker, same vocabulary recall emits — the
            // marker is the truth, the operator decides (no filtering
            // change: by-id is an operator/review surface).
            "flagged": rec.flagged,
            // the taint label, recall parity: a by-id read of
            // captured traffic says so on the wire instead of relying on
            // the consumer having used recall.
            "origin": rec.origin,
        });
        // belt-and-braces — re-authorize against the
        // row's OWN domain, and run the record gate (the recall
        // parity), so any future predicate loosening cannot leak the
        // row to a principal that could not read it via recall.
        if !handlers::can_read_domain(&pii_principal, &rec.domain) {
            return Ok(None);
        }
        if !record_gate.admits(&rec.owner, &rec.access_scope) {
            return Ok(None);
        }
        Ok(Some(value))
    })
    .await
    .map_err(|_| AppError::Internal("Task join error".into()))??;

    match row {
        Some(v) => {
            // read-event audit for direct chunk reads
            // (best-effort). Target is the chunk id — no content leaves the row.
            if crate::config::audit_read_events(principal.0.is_some())
                && let Ok(conn) = state.pool.get()
            {
                let actor = handlers::recall::principal_label(&principal.0);
                let tenant = handlers::recall::principal_tenant(&principal.0);
                crate::audit::record_read_event(
                    &conn,
                    crate::audit::AuditKind::Get,
                    &actor,
                    &format!("chunk:{id}"),
                    None,
                    &tenant,
                );
            }
            Ok(Json(v))
        }
        None => Err(AppError::NotFound("chunk not found")),
    }
}

#[derive(Deserialize)]
pub struct MultiGetRequest {
    pub ids: Vec<i64>,
}

pub async fn multi_get(
    State(state): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    headers: axum::http::HeaderMap,
    Json(req): Json<MultiGetRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    // AuthZ read gate FIRST (then size check), scoped to the
    // requested domain. Reorder — auth before size so an unauth'd
    // caller learns nothing about the request shape.
    let domain = handlers::domain_from_headers(&headers);
    crate::handlers::authorize(
        &principal.0,
        crate::auth::Action::Read,
        "",
        domain.as_deref().unwrap_or("global"),
    )
    .map_err(|e| AppError::Forbidden(e.inner.message))?;
    if req.ids.len() > MAX_MULTI_GET {
        return Err(AppError::BadRequest("too many ids"));
    }
    // resolve pool from X-Brain-Domain header.
    let pool = handlers::resolve_domain_pool(&state.registry, domain.as_deref())
        .unwrap_or(state.pool.clone());
    // same label + record gate as `/get/{id}`
    // — the domain predicate below binds `label`, and the composite gate runs
    // over every fetched row (the recall parity).
    let label = domain
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("global")
        .to_string();
    let record_gate = crate::handlers::gate::record_read_gate(&principal.0, &state.pool);
    let ids = req.ids;
    // mask PII per row for non-admin principals (loopback/
    // opaque stays unmasked by design — has_pii_read(None)). The batch row
    // LOAD lives in the lifecycle fetch core (domain-scoped, stored forms);
    // the read seam + the per-row authz filters stay HERE at the emission
    // boundary (a batch read filters like recall searches).
    let pii_principal = principal.0.clone();
    let rows = task::spawn_blocking(move || -> Result<Vec<serde_json::Value>, AppError> {
        let conn = pool.get().map_err(|e| AppError::Internal(e.to_string()))?;
        let recs = crate::service::lifecycle::fetch::chunks_in_domain(&conn, &ids, &label)
            .map_err(|e| AppError::Internal(e.to_string()))?;
        let mut out = Vec::with_capacity(recs.len());
        for rec in recs {
            let pii_flag = rec.pii;
            let title = crate::gate::sanitize_read_opt(rec.title, pii_flag, &pii_principal);
            let heading_path =
                crate::gate::sanitize_read_opt(rec.heading_path, pii_flag, &pii_principal);
            // the /get convergence: the ingest-kind label
            // rides the same seam as the by-id read — a consumer diffing the
            // two shapes sees the same seam-shaped key, not a missing one.
            let source = crate::gate::sanitize_read_opt(rec.source, pii_flag, &pii_principal);
            let value = serde_json::json!({
                "id": rec.id,
                "title": title,
                "content": crate::gate::sanitize_read(&rec.content, pii_flag, &pii_principal),
                "source": source,
                "document_id": rec.document_id,
                "chunk_index": rec.chunk_index,
                "heading_path": heading_path,
                "line_start": rec.line_start,
                "line_end": rec.line_end,
                "source_uri": rec.source_uri,
                "revision_id": rec.revision_id,
                // per-row quarantine marker (same vocabulary recall emits).
                "flagged": rec.flagged,
                // the taint label, the /get convergence.
                "origin": rec.origin,
            });
            // drop (not error) rows whose domain the
            // principal may not read and rows the record gate denies — a
            // batch read filters like recall searches, keeping id-probing
            // of foreign rows blind rather than loud.
            if !handlers::can_read_domain(&pii_principal, &rec.domain) {
                continue;
            }
            if !record_gate.admits(&rec.owner, &rec.access_scope) {
                continue;
            }
            out.push(value);
        }
        Ok(out)
    })
    .await
    .map_err(|_| AppError::Internal("Task join error".into()))??;

    // read-event audit for batched reads (best-effort).
    // One event per request; target = the chunk count, never content.
    if crate::config::audit_read_events(principal.0.is_some())
        && let Ok(conn) = state.pool.get()
    {
        let actor = handlers::recall::principal_label(&principal.0);
        let tenant = handlers::recall::principal_tenant(&principal.0);
        crate::audit::record_read_event(
            &conn,
            crate::audit::AuditKind::Get,
            &actor,
            &format!("chunks:{}", rows.len()),
            None,
            &tenant,
        );
    }

    Ok(Json(serde_json::json!({ "chunks": rows })))
}

// ── Guard: quarantine operator endpoints ──────────────────────────
// Rows with `flagged = 1` are excluded from retrieval by default (see
// vec0_knn/fts_search). These endpoints let an operator review, approve
// (release), or purge (delete) quarantined chunks.

#[derive(Deserialize)]
pub(crate) struct QuarantineListParams {
    limit: Option<usize>,
}

/// `GET /quarantine` — list flagged (quarantined) chunks for operator review.
pub(crate) async fn list_quarantined(
    State(state): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    headers: axum::http::HeaderMap,
    Query(p): Query<QuarantineListParams>,
) -> Result<Json<serde_json::Value>, AppError> {
    // AuthZ read gate (operator review surface), scoped to the header domain
    // (in shim mode the pool is shared, so the label also
    // scopes the SQL — a `read:<t>/global` grant must not review another
    // tenant's quarantine queue).
    let domain = handlers::domain_from_headers(&headers);
    crate::handlers::authorize(
        &principal.0,
        crate::auth::Action::Read,
        "",
        domain.as_deref().unwrap_or("global"),
    )
    .map_err(|e| AppError::Forbidden(e.inner.message))?;
    // The quarantine queue is an operator REVIEW posture, not a read: it lists
    // content the screen judged unfit, across every owner. `review_flags_allowed`
    // is the posture the tree already carries for exactly this decision
    // (loopback/opaque, or Admin on the caller's own tenant), so the listing
    // asks it rather than inventing a second notion of "reviewer".
    if !handlers::review_flags_allowed(&principal.0) {
        return Err(AppError::Forbidden(
            "quarantine is a reviewer posture: a read-scoped principal may not review the \
             flagged corpus"
                .to_string(),
        ));
    }
    let shim_label = if state.registry.is_multi_db() {
        None
    } else {
        Some(
            domain
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("global")
                .to_string(),
        )
    };
    let limit = p.limit.unwrap_or(100).clamp(1, config::MAX_MULTI_GET);
    let pool = state.pool.clone();
    // the /quarantine list is the reviewer-facing
    // surface for flagged content — exactly where bidi smuggling is most
    // dangerous. Run title/source through the read seam. The principal is
    // copied in (loopback/opaque stay unmasked like every read surface).
    let principal_for_rows = principal.0.clone();
    let rows = task::spawn_blocking(move || -> Result<Vec<serde_json::Value>, AppError> {
        let conn = pool.get().map_err(|e| AppError::Internal(e.to_string()))?;
        // the /quarantine list is the reviewer-facing
        // surface for flagged content — exactly where bidi smuggling is most
        // dangerous. Run title/source through the read seam. The principal is
        // copied in (loopback/opaque stay unmasked like every read surface).
        let principal_ref = &principal_for_rows;
        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<serde_json::Value> {
            let title = r.get::<_, Option<String>>(1)?;
            let source = r.get::<_, Option<String>>(2)?;
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?,
                "title": crate::gate::sanitize_read_opt(title, true, principal_ref),
                "source": crate::gate::sanitize_read_opt(source, true, principal_ref),
                "content_hash": r.get::<_, Option<String>>(3)?,
                "created_at": r.get::<_, Option<String>>(4)?,
            }))
        };
        // Shim mode binds the label into the predicate (multi-db pools
        // are territory-scoped already).
        let mut sql = String::from(
            "SELECT id, title, source, content_hash, created_at \
             FROM knowledge WHERE flagged = 1",
        );
        let mut bind: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(label) = &shim_label {
            sql.push_str(" AND domain = ?");
            bind.push(Box::new(label.clone()));
        }
        sql.push_str(" ORDER BY id DESC LIMIT ?");
        bind.push(Box::new(limit as i64));
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| AppError::Internal(e.to_string()))?;
        let out: Vec<serde_json::Value> = stmt
            .query_map(
                rusqlite::params_from_iter(bind.iter().map(|b| b.as_ref())),
                map_row,
            )
            .map_err(|e| AppError::Internal(e.to_string()))?
            .filter_map(|r| r.ok())
            .collect();
        Ok(out)
    })
    .await
    .map_err(|_| AppError::Internal("Task join error".into()))??;

    Ok(Json(
        serde_json::json!({ "quarantined": rows, "count": rows.len() }),
    ))
}

/// `POST /quarantine/{id}/release` — operator approves the evidence; clears the
/// flag so the chunk re-enters retrieval.
pub(crate) async fn release_quarantine(
    State(state): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    headers: axum::http::HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, AppError> {
    // The domain the caller's OWN scope admits. Previously this route authorized
    // against the literal "global" and then wrote with no domain predicate, so
    // a tenant-A admin could un-quarantine tenant-B's flagged rows in shim mode
    // — and clearing the flag re-admits a payload the injection screen had
    // quarantined. The list surface beside it already scoped by header; these
    // two by-id routes were strictly weaker than the list they hang off.
    let domain = handlers::domain_from_headers(&headers);
    crate::handlers::authorize(
        &principal.0,
        crate::auth::Action::Admin,
        "",
        domain.as_deref().unwrap_or("global"),
    )
    .map_err(|e| AppError::Forbidden(e.inner.message))?;
    // THE PRIVILEGE ARM, part one of two. `release_quarantine` is a declared
    // capability (`role::CAN_ACTIONS`, granted by four shipped presets) that no
    // gate ever READ — `authorize_role` was only ever called with `approve`,
    // `reject`, `workflow`, `publish`, `calibrate`, `purge` and `dsar_export`, so
    // the capability could not restrict anything at all. Clearing the quarantine
    // flag re-admits a payload the injection screen rejected, which is a
    // containment act and not merely an admin one, so the capability is read
    // here.
    //
    // Part two is the record gate + domain predicate, inside the core.
    crate::handlers::authorize_role(&principal.0, &state.pool, "release_quarantine")
        .map_err(|e| AppError::Forbidden(e.inner.message))?;
    let record_gate = handlers::gate::record_read_gate(&principal.0, &state.pool);
    let shim_label = if state.registry.is_multi_db() {
        None
    } else {
        Some(
            domain
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("global")
                .to_string(),
        )
    };
    let actor =
        handlers::gate::principal_to_owner(&principal.0).unwrap_or_else(|| "operator".to_string());
    // Resolve the pool from the SAME header the authorize above used. In
    // multi-db the header domain is the trust boundary and `state.pool` is the
    // GLOBAL db: using it here let an Admin-for-domain-A token release/purge a
    // flagged row in the global database. The sibling by-id read
    // (`get_chunk`) already resolves this way.
    let pool = handlers::resolve_domain_pool(&state.registry, domain.as_deref())
        .unwrap_or(state.pool.clone());
    let events = Arc::clone(&state);
    let released = task::spawn_blocking(move || -> Result<usize, AppError> {
        let mut conn = pool.get().map_err(|e| AppError::Internal(e.to_string()))?;
        let scope = crate::service::quarantine::QuarantineScope {
            domain: shim_label.as_deref(),
            access_scopes: record_gate.access_scopes.clone(),
            owner_in: record_gate.owner_in.clone(),
            purge_granted: false,
        };
        match crate::service::quarantine::release_flagged(&mut conn, id, &scope, &actor) {
            Ok(n) => {
                if n > 0 {
                    publish(&events, "remember", id);
                }
                Ok(n)
            }
            Err(crate::service::quarantine::QuarantineError::NotFound) => Ok(0),
            Err(crate::service::quarantine::QuarantineError::PurgeForbidden) => Ok(0),
            Err(crate::service::quarantine::QuarantineError::Held(m)) => Err(AppError::Conflict(m)),
            Err(crate::service::quarantine::QuarantineError::Storage(e)) => {
                Err(AppError::Internal(e))
            }
        }
    })
    .await
    .map_err(|_| AppError::Internal("Task join error".into()))??;

    // One answer for "no such id", "another domain", "another owner" and "not
    // flagged" — so this route is not an existence oracle (the module header).
    if released == 0 {
        return Err(AppError::NotFound("no quarantined chunk with that id"));
    }
    Ok(Json(
        serde_json::json!({ "ok": true, "released": released }),
    ))
}

/// `POST /quarantine/{id}/delete` — operator purges a quarantined chunk (removes
/// the knowledge row + its vec0 index entry).
pub async fn delete_quarantine(
    State(state): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    headers: axum::http::HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, AppError> {
    // Domain-scoped, same reason as `release_quarantine` above.
    let domain = handlers::domain_from_headers(&headers);
    crate::handlers::authorize(
        &principal.0,
        crate::auth::Action::Admin,
        "",
        domain.as_deref().unwrap_or("global"),
    )
    .map_err(|e| AppError::Forbidden(e.inner.message))?;
    // THE PRIVILEGE ARM. This is the `/purge` act on a quarantined row, and it
    // was reachable with `Admin` scope ALONE — so the shipped `supervisor`
    // preset (which has `release_quarantine` and deliberately NOT `purge`) was
    // correctly refused at `/purge` and reached the same hard delete here. The
    // grant is resolved server-side from the roles store, exactly as
    // `authorize_role` does everywhere else.
    crate::handlers::authorize_role(&principal.0, &state.pool, "purge")
        .map_err(|e| AppError::Forbidden(e.inner.message))?;
    let record_gate = handlers::gate::record_read_gate(&principal.0, &state.pool);
    let shim_label = if state.registry.is_multi_db() {
        None
    } else {
        Some(
            domain
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("global")
                .to_string(),
        )
    };
    let actor =
        handlers::gate::principal_to_owner(&principal.0).unwrap_or_else(|| "operator".to_string());
    // Same resolution as release: the header domain's pool, never the global
    // db in multi-db mode.
    let pool = handlers::resolve_domain_pool(&state.registry, domain.as_deref())
        .unwrap_or(state.pool.clone());
    let deleted = task::spawn_blocking(move || -> Result<usize, AppError> {
        let mut conn = pool.get().map_err(|e| AppError::Internal(e.to_string()))?;
        let scope = crate::service::quarantine::QuarantineScope {
            domain: shim_label.as_deref(),
            access_scopes: record_gate.access_scopes.clone(),
            owner_in: record_gate.owner_in.clone(),
            purge_granted: true, // authorize_role resolved it above
        };
        match crate::service::quarantine::delete_flagged(&mut conn, id, &scope, &actor) {
            Ok(n) => Ok(n),
            // The core checks the grant before it reads the row, so this 403
            // cannot be used to probe which ids are quarantined.
            Err(crate::service::quarantine::QuarantineError::PurgeForbidden) => {
                Err(AppError::Forbidden("purge capability required".into()))
            }
            Err(crate::service::quarantine::QuarantineError::NotFound) => Ok(0),
            // A held chunk refuses any erasure, including this path (a held id
            // can be flagged). 409 matches `/purge`'s envelope.
            Err(crate::service::quarantine::QuarantineError::Held(m)) => Err(AppError::Conflict(m)),
            Err(crate::service::quarantine::QuarantineError::Storage(e)) => {
                Err(AppError::Internal(e))
            }
        }
    })
    .await
    .map_err(|_| AppError::Internal("Task join error".into()))??;

    if deleted == 0 {
        return Err(AppError::NotFound("no quarantined chunk with that id"));
    }
    Ok(Json(serde_json::json!({ "ok": true, "deleted": deleted })))
}

pub(crate) async fn get_entity(
    State(state): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    Query(limit_q): Query<GraphLimit>,
) -> Result<Json<serde_json::Value>, AppError> {
    // Allow spaces: entity names are normalized per NAME_RE (^[A-Za-z0-9 _-]{1,100}$),
    // which permits spaces (e.g. note titles like "bignay fruit").
    if name.len() > 100
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || c == ' ' || c == '_' || c == '-')
    {
        return Err(AppError::BadRequest("Invalid entity name"));
    }

    // AuthZ read gate, scoped to the requested domain.
    let domain = handlers::domain_from_headers(&headers);
    crate::handlers::authorize(
        &principal.0,
        crate::auth::Action::Read,
        "",
        domain.as_deref().unwrap_or("global"),
    )
    .map_err(|e| AppError::Forbidden(e.inner.message))?;
    // resolve pool from X-Brain-Domain header.
    let pool = handlers::resolve_domain_pool(&state.registry, domain.as_deref())
        .unwrap_or(state.pool.clone());
    let name_lower = name.to_lowercase();
    // finite edge set, clamped like the multi-get cap.
    let limit = graph_read::clamp_graph_limit(limit_q.limit);
    // in shim mode a JWT principal reads only
    // edges whose chunk provenance carries the requested domain label.
    let domain_scoped = domain.as_deref().unwrap_or("global");
    let domain_scope = handlers::graph_domain_scope(&principal.0, &state.registry, domain_scoped);

    // The record gate lowered onto every edge's knowledge row (the
    // `(owner, access_scope)` pair the by-id reads enforce), rendered once
    // for the shared SQL seam — ?1 id, ?2 limit, ?3 domain precede it.
    let record_gate = crate::handlers::gate::record_read_gate(&principal.0, &state.pool);
    let gate_sql = crate::graph_read::record_gate_sql(&record_gate, 4);
    let result = task::spawn_blocking(move || {
        let conn = pool.get().map_err(|e| AppError::Internal(e.to_string()))?;

        let entity = conn
            .query_row(
                "SELECT id, name, entity_type FROM entities WHERE name = ?1",
                params![name_lower],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .ok();

        let Some((id, name, etype)) = entity else {
            return Ok(serde_json::json!({"error": "Entity not found"}));
        };

        // The graph family is a stored-text read surface: entity names and
        // types are markdown-derived, so every emitted string passes the
        // read seam (graph rows carry no PII flag — `false` keeps the mask
        // arm off; the strip arms are principal-independent).
        let relations = entity_relations(
            &conn,
            id,
            limit,
            domain_scope.as_deref(),
            false,
            &principal.0,
            gate_sql.as_ref().map(|(c, b)| (c.as_str(), b.as_slice())),
        )?;

        Ok(serde_json::json!({
            "name": crate::gate::sanitize_read_cow(&name, false, &principal.0).into_owned(),
            "type": etype
                .map(|t| crate::gate::sanitize_read_cow(&t, false, &principal.0).into_owned())
                .unwrap_or_else(|| "concept".to_string()),
            "relations": relations
        }))
    })
    .await
    .map_err(|_| AppError::Internal("Task join error".into()))??;

    Ok(Json(result))
}

/// the edge set for an entity, capped at `limit` (newest ids
/// first — a stable, reproducible order; the KG has no histogram to rank by).
/// Extracted so the LIMIT contract is unit-testable without an HTTP stack.
/// `domain_scope` restricts edges to those whose
/// chunk provenance carries the label (shim mode, JWT principal) — an edge
/// with no knowledge link has no domain atom and is invisible to scoped
/// readers. `None` = loopback/opaque/multi-db (unrestricted, unchanged).
pub fn entity_relations(
    conn: &rusqlite::Connection,
    id: i64,
    limit: i64,
    domain_scope: Option<&str>,
    pii: bool,
    principal: &Option<crate::auth::Principal>,
    gate: Option<(&str, &[rusqlite::types::Value])>,
) -> Result<Vec<serde_json::Value>, AppError> {
    // The record gate rides the same LEFT JOIN k seam the domain scope does:
    // an edge whose chunk is outside the caller's (owner, access_scope)
    // reach is invisible, exactly as a foreign-domain edge already is.
    let (gate_clause, gate_binds) = gate.unwrap_or(("", &[]));
    let gate_tail = if gate_clause.is_empty() {
        String::new()
    } else {
        format!(" AND {gate_clause}")
    };
    let mut stmt = conn
        .prepare(&format!(
            "SELECT e.name, r.relation_type, CASE WHEN r.from_entity_id = ?1 THEN 'out' ELSE 'in' END as dir, k.origin
             FROM relationships r
             JOIN entities e ON (r.to_entity_id = e.id OR r.from_entity_id = e.id)
             LEFT JOIN knowledge k ON r.knowledge_id = k.id
             WHERE (r.from_entity_id = ?1 OR r.to_entity_id = ?1)
               AND r.superseded_at IS NULL
               AND (?3 IS NULL OR k.domain = ?3)
               {gate_tail}
             ORDER BY r.id LIMIT ?2"
        ))
        .map_err(|e| AppError::Internal(e.to_string()))?;

    let mut binds = vec![
        rusqlite::types::Value::Integer(id),
        rusqlite::types::Value::Integer(limit),
        domain_scope
            .map(|s| rusqlite::types::Value::Text(s.to_string()))
            .unwrap_or(rusqlite::types::Value::Null),
    ];
    binds.extend(gate_binds.iter().cloned());
    let relations = stmt
        .query_map(rusqlite::params_from_iter(binds), |r| {
            let name = r.get::<_, String>(0)?;
            let rel = r.get::<_, String>(1)?;
            Ok(serde_json::json!({
                "to_entity": crate::gate::sanitize_read_cow(&name, pii, principal).into_owned(),
                "relation_type": crate::gate::sanitize_read_cow(&rel, pii, principal).into_owned(),
                "direction": r.get::<_, String>(2)?,
                // the taint label of the underlying row: the graph
                // family renders captured content, so the edge says so.
                "origin": r.get::<_, Option<String>>(3)?
            }))
        })
        .map_err(|e| AppError::Internal(e.to_string()))?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();
    Ok(relations)
}

pub(crate) async fn get_relations(
    State(state): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    headers: axum::http::HeaderMap,
    Query(params): Query<RelationsQuery>,
    Query(limit_q): Query<GraphLimit>,
) -> Result<Json<serde_json::Value>, AppError> {
    let (param, is_from) = match (&params.from, &params.to) {
        (Some(f), None) if !f.is_empty() => (f.clone(), true),
        (None, Some(t)) if !t.is_empty() => (t.clone(), false),
        _ => return Err(AppError::BadRequest("Must specify 'from' or 'to'")),
    };

    // AuthZ read gate, scoped to the requested domain.
    let domain = handlers::domain_from_headers(&headers);
    crate::handlers::authorize(
        &principal.0,
        crate::auth::Action::Read,
        "",
        domain.as_deref().unwrap_or("global"),
    )
    .map_err(|e| AppError::Forbidden(e.inner.message))?;
    // resolve pool from X-Brain-Domain header.
    let pool = handlers::resolve_domain_pool(&state.registry, domain.as_deref())
        .unwrap_or(state.pool.clone());
    let param_lower = param.to_lowercase();
    // finite edge set, clamped like the multi-get cap.
    let limit = graph_read::clamp_graph_limit(limit_q.limit);
    // shim-mode JWT edge scoping (see
    // `graph_domain_scope`).
    let domain_scope = handlers::graph_domain_scope(
        &principal.0,
        &state.registry,
        domain.as_deref().unwrap_or("global"),
    );

    // The record gate lowered onto every edge's knowledge row (see
    // `get_entity`) — same placeholder order, rendered once.
    let record_gate = crate::handlers::gate::record_read_gate(&principal.0, &state.pool);
    let gate_sql = crate::graph_read::record_gate_sql(&record_gate, 4);
    let result = task::spawn_blocking(move || {
        let conn = pool.get().map_err(|e| AppError::Internal(e.to_string()))?;
        let direction = if is_from { "out" } else { "in" };
        let results = relations_for(
            &conn,
            &param_lower,
            is_from,
            direction,
            limit,
            domain_scope.as_deref(),
            false,
            &principal.0,
            gate_sql.as_ref().map(|(c, b)| (c.as_str(), b.as_slice())),
        )?;
        Ok(serde_json::json!({ "relations": results }))
    })
    .await
    .map_err(|_| AppError::Internal("Task join error".into()))??;

    Ok(Json(result))
}

/// the relations fan-out/in from an entity, capped at `limit`
/// (newest ids first). Extracted for the LIMIT contract to be unit-testable.
/// `domain_scope` restricts edges by their chunk
/// provenance label (see `entity_relations`).
#[allow(clippy::too_many_arguments)] // the read seam's (pii, principal) pair rides every mapper; a struct would add ceremony to the single call site
pub fn relations_for(
    conn: &rusqlite::Connection,
    param_lower: &str,
    is_from: bool,
    direction: &str,
    limit: i64,
    domain_scope: Option<&str>,
    pii: bool,
    principal: &Option<crate::auth::Principal>,
    gate: Option<(&str, &[rusqlite::types::Value])>,
) -> Result<Vec<serde_json::Value>, AppError> {
    // The record gate rides the LEFT JOIN k seam (see `entity_relations`).
    let (gate_clause, gate_binds) = gate.unwrap_or(("", &[]));
    let gate_tail = if gate_clause.is_empty() {
        String::new()
    } else {
        format!(" AND {gate_clause}")
    };
    let query = if is_from {
        format!(
            "SELECT e.name, r.relation_type, k.origin FROM relationships r
         JOIN entities e ON r.to_entity_id = e.id
         LEFT JOIN knowledge k ON r.knowledge_id = k.id
         WHERE r.from_entity_id = (SELECT id FROM entities WHERE name = ?1)
           AND r.superseded_at IS NULL
           AND (?3 IS NULL OR k.domain = ?3)
           {gate_tail}
         ORDER BY r.id LIMIT ?2"
        )
    } else {
        format!(
            "SELECT e.name, r.relation_type, k.origin FROM relationships r
         JOIN entities e ON r.from_entity_id = e.id
         LEFT JOIN knowledge k ON r.knowledge_id = k.id
         WHERE r.to_entity_id = (SELECT id FROM entities WHERE name = ?1)
           AND r.superseded_at IS NULL
           AND (?3 IS NULL OR k.domain = ?3)
           {gate_tail}
         ORDER BY r.id LIMIT ?2"
        )
    };

    let mut stmt = conn
        .prepare(&query)
        .map_err(|e| AppError::Internal(e.to_string()))?;

    let mut binds = vec![
        rusqlite::types::Value::Text(param_lower.to_string()),
        rusqlite::types::Value::Integer(limit),
        domain_scope
            .map(|s| rusqlite::types::Value::Text(s.to_string()))
            .unwrap_or(rusqlite::types::Value::Null),
    ];
    binds.extend(gate_binds.iter().cloned());
    let results = stmt
        .query_map(rusqlite::params_from_iter(binds), |r| {
            let name = r.get::<_, String>(0)?;
            let rel = r.get::<_, String>(1)?;
            Ok(serde_json::json!({
                "entity": crate::gate::sanitize_read_cow(&name, pii, principal).into_owned(),
                "relation": crate::gate::sanitize_read_cow(&rel, pii, principal).into_owned(),
                "direction": direction,
                // the taint label of the underlying row.
                "origin": r.get::<_, Option<String>>(2)?,
            }))
        })
        .map_err(|e| AppError::Internal(e.to_string()))?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();
    Ok(results)
}

/// `GET /graph/relationships/{id}/history` — the supersession lineage of an
/// edge.
///
/// Given any version of a (from,to,relation_type) triple, return **every**
/// version of that triple in version order (oldest → newest), each with its
/// four timestamps (valid_at, invalid_at, created_at, superseded_at) and a
/// `current` flag (`superseded_at IS NULL`). This is the historical surface
/// that a "current belief" read deliberately hides: retired versions carry
/// entity names + valid intervals that a default view redacts. It is the
/// read-side guarantee of the four-timestamp model — supersession never
/// deletes, so this surface can always reconstruct what brain believed and
/// when it stopped.
///
/// Admin-gated at the row level (the history is operator evidence, not a
/// regular read); the call is audit-recorded (`AuditKind::GraphRead`) so the
/// retrieval of retired PII-bearing labels is itself on the chain.
/// The edge-history surface is bounded like every sibling list surface (the
/// one unbounded `ORDER BY r.id` in an otherwise capped family); a lineage
/// that reaches the ceiling sets `truncated: true` rather than clamping
/// silently. Public: the bound is wire-visible (the response discloses it)
/// and the behavioral pin asserts against the same constant.
pub const EDGE_HISTORY_MAX: usize = 500;

pub(crate) async fn get_edge_history(
    State(state): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    headers: axum::http::HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, AppError> {
    // AuthZ: Admin-level read (the supersession lineage is operator evidence).
    // The gate was `Action::Read` while every doc
    // surface (CHANGELOG §1.27.22, openapi.yaml, docs/api.md, this comment)
    // claims Admin — the retired PII-bearing labels this surface returns are
    // operator evidence, not a regular read. Code now matches the docs.
    let domain = handlers::domain_from_headers(&headers);
    crate::handlers::authorize(
        &principal.0,
        crate::auth::Action::Admin,
        "",
        domain.as_deref().unwrap_or("global"),
    )
    .map_err(|e| AppError::Forbidden(e.inner.message))?;
    let pool = handlers::resolve_domain_pool(&state.registry, domain.as_deref())
        .unwrap_or(state.pool.clone());
    let actor = principal
        .0
        .as_ref()
        .map(|p| p.sub.clone())
        .unwrap_or_else(|| "auto".to_string());

    let result = task::spawn_blocking(move || -> Result<serde_json::Value, AppError> {
        let conn = pool.get().map_err(|e| AppError::Internal(e.to_string()))?;
        // Resolve the triple from the requested version id.
        let triple: Option<(i64, i64, String)> = conn
            .query_row(
                "SELECT from_entity_id, to_entity_id, relation_type FROM relationships WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok();
        let Some((from_id, to_id, kind)) = triple else {
            return Err(AppError::NotFound("Relationship not found"));
        };
        // Every version of the triple, oldest → newest. Retired versions keep
        // their entity names — this surface is the read-side guarantee that
        // supersession never deletes.
        let mut stmt = conn
            .prepare(
                "SELECT e1.name, e2.name, r.relation_type, r.knowledge_id,
                        r.valid_at, r.invalid_at, r.created_at, r.superseded_at,
                        r.id
                 FROM relationships r
                 JOIN entities e1 ON r.from_entity_id = e1.id
                 JOIN entities e2 ON r.to_entity_id = e2.id
                 WHERE r.from_entity_id = ?1 AND r.to_entity_id = ?2
                   AND r.relation_type = ?3
                 ORDER BY r.id
                 LIMIT ?4",
            )
            .map_err(|e| AppError::Internal(e.to_string()))?;
        let versions: Vec<serde_json::Value> = stmt
            .query_map(params![from_id, to_id, kind, EDGE_HISTORY_MAX as i64], |r| {
                let from_name = r.get::<_, String>(0)?;
                let to_name = r.get::<_, String>(1)?;
                let rel = r.get::<_, String>(2)?;
                // The history surface carries retired entity names — the
                // same read-seam law applies to every version row.
                Ok(serde_json::json!({
                    "id": r.get::<_, i64>(8)?,
                    "relation_id": r.get::<_, i64>(8)?,
                    "from_entity": crate::gate::sanitize_read_cow(&from_name, false, &principal.0).into_owned(),
                    "to_entity": crate::gate::sanitize_read_cow(&to_name, false, &principal.0).into_owned(),
                    "relation_type": crate::gate::sanitize_read_cow(&rel, false, &principal.0).into_owned(),
                    "knowledge_id": r.get::<_, Option<i64>>(3)?,
                    "valid_at": r.get::<_, Option<String>>(4)?,
                    "invalid_at": r.get::<_, Option<String>>(5)?,
                    "created_at": r.get::<_, Option<String>>(6)?,
                    "superseded_at": r.get::<_, Option<String>>(7)?,
                    "current": r.get::<_, Option<String>>(7)?.is_none(),
                }))
            })
            .map_err(|e| AppError::Internal(e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AppError::Internal(e.to_string()))?;
        if versions.is_empty() {
            // The triple resolved but produced no versions (should not happen
            // with FK integrity, but fail closed rather than return an empty
            // lineage).
            return Err(AppError::NotFound("Relationship not found"));
        }
        let current_count = versions.iter().filter(|v| v["current"] == true).count();
        // Audit the read (the retrieval of retired, PII-bearing labels is
        // evidence). Best-effort for the response, never silent for the
        // operator: a dropped evidence row logs loudly —
        // this surface's own comment says the audit IS the guarantee.
        if crate::audit::record(
            &conn,
            crate::audit::AuditKind::GraphRead,
            &actor,
            &id.to_string(),
            crate::audit::AuditStatus::Ok,
            &format!("lineage:{from_id}:->:{to_id}:={kind} current={current_count}"),
        )
        .is_none()
        {
            tracing::warn!("edge-history audit record dropped (id {id}) — evidence gap");
        }
        let truncated = versions.len() >= EDGE_HISTORY_MAX;
        Ok(serde_json::json!({
            "relation_id": versions[0]["relation_id"],
            "from_entity": versions[0]["from_entity"],
            "to_entity": versions[0]["to_entity"],
            "relation_type": kind,
            "current": versions.iter().find(|v| v["current"] == true),
            // the bounded lineage names its ceiling: a silent clamp would be
            // its own defect (the response must under-report NOTHING).
            "truncated": truncated,
            "versions": versions,
        }))
    })
    .await
    .map_err(|_| AppError::Internal("Task join error".into()))??;

    Ok(Json(result))
}

pub(crate) async fn traverse_graph(
    State(state): State<Arc<AppState>>,
    principal: crate::handlers::auth::OptPrincipal,
    headers: axum::http::HeaderMap,
    Query(params): Query<TraverseQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    // AuthZ read gate, scoped to the requested domain.
    let domain = handlers::domain_from_headers(&headers);
    crate::handlers::authorize(
        &principal.0,
        crate::auth::Action::Read,
        "",
        domain.as_deref().unwrap_or("global"),
    )
    .map_err(|e| AppError::Forbidden(e.inner.message))?;
    let entity = params.start.unwrap_or_default();
    // hard-cap traversal depth at trace::MAX_HOPS
    // (forbidden-list rule: no unbounded graph walks).
    let depth = params.max_depth.unwrap_or(2).min(trace::MAX_HOPS as u8);
    let cross_domain = params.cross_domain;
    // structured path output (default off for back-compat).
    let explain = params.explain;

    if entity.is_empty() {
        return Err(AppError::BadRequest("Entity is required"));
    }
    if entity.len() > 100
        || !entity
            .chars()
            .all(|c| c.is_alphanumeric() || c == ' ' || c == '_' || c == '-')
    {
        return Err(AppError::BadRequest("Invalid entity name"));
    }

    // normalize the bi-temporal `at` filter to the
    // SQLite-comparable format. Reject malformed timestamps (a silent lexical
    // compare would be wrong, not just useless).
    let at_normalized: Option<String> = match params.at.as_deref().map(str::trim) {
        Some("") | None => None,
        Some(s) => Some(search_mod::normalize_since(s).map_err(|_| {
            AppError::BadRequest("invalid 'at' timestamp; expected ISO-8601 or YYYY-MM-DD")
        })?),
    };

    // normalize the `kind` filter into either an exact
    // match or a prefix match (if it ends with `:`). Empty → None (walk all).
    // The filter is applied INSIDE the recursive CTE via parameterized SQL,
    // never interpolation (forbidden-list rule).
    let kind_filter: Option<String> = params
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());

    // resolve pool from X-Brain-Domain header. When `cross_domain=true`,
    // walk edges across every known domain pool.
    let header_domain = handlers::domain_from_headers(&headers);
    // Scope label: computed once (the header is moved into the target
    // list below, so the label is materialized before the move).
    let scope_label = header_domain.as_deref().unwrap_or("global").to_string();
    let entity_lower = entity.to_lowercase();

    // Build the (domain, pool) target list. Cross-domain fans out to every
    // known domain; otherwise just the resolved one.
    let mut targets: Vec<(String, crate::Pool)> = Vec::new();
    if cross_domain {
        for d in state.registry.known_domains() {
            if let Ok(p) = state.registry.pool_for(&d) {
                targets.push((d, p));
            }
        }
    }
    if targets.is_empty() {
        let d = scope_label.clone();
        let p = handlers::resolve_domain_pool(&state.registry, Some(&d))
            .unwrap_or_else(|_| state.pool.clone());
        targets.push((d, p));
    }
    // a tenant-scoped principal must not
    // walk FOREIGN pools. Drop every target whose domain it may not read —
    // the same retain `/recall` federation applies. Loopback/opaque
    // (superuser) is untouched. An emptied list is a legitimate "nothing
    // walkable", not an error.
    targets.retain(|(d, _)| handlers::can_read_domain(&principal.0, d));
    // shim-mode JWT edge scoping (the entity tables carry no
    // domain column; the chunk link is the domain atom).
    let domain_scope = handlers::graph_domain_scope(&principal.0, &state.registry, &scope_label);
    // The record gate lowered onto every WALKED edge's knowledge row — not
    // just the rendered ones: a foreign private edge must neither render nor
    // be walked THROUGH (its derived text would surface one hop later).
    // Placeholders continue after eid(?1), depth(?2), and whichever of
    // at/kind/scope compiled in — the binding order below matches exactly.
    let record_gate = crate::handlers::gate::record_read_gate(&principal.0, &state.pool);
    let gate_first = 3
        + usize::from(at_normalized.is_some())
        + usize::from(kind_filter.is_some())
        + usize::from(domain_scope.is_some());
    let gate_sql = graph_read::record_gate_sql(&record_gate, gate_first);
    // the read seam rides the closure: every traversal row's string fields
    // pass sanitize_read_cow (the graph family is a stored-text surface).
    let seam_principal = principal.0.clone();

    let result = task::spawn_blocking(move || -> Result<serde_json::Value, AppError> {
        // bi-temporal edge filter. When `at` is set, an
        // edge is traversable iff its valid-interval [valid_at, invalid_at)
        // contains `at`: valid_at <= at AND (invalid_at IS NULL OR invalid_at > at).
        // NULL valid_at ⇒ origin unknown ⇒ treated as always-valid (the
        // additive-migration default for pre-v1.4 edges). Parameterized, never
        // interpolated. Graphiti-validity semantics (Context7 2026-07-30).
        //
        // the CTE also bounds depth (already) and visits
        // (the recursive UNION ALL has no global visited-set; the path-based
        // cycle guard below prevents infinite loops). MAX_HOPS/MAX_VISITED are
        // enforced on the Rust side after the walk.
        //
        // the CTE now carries `relation_type` per hop so the
        // structured `paths` output can render faithful explanations
        // (`A --works_at--> B --ceo_of--> C`). The flat `traversal` array stays
        // for back-compat. Path string carries ids+rels as `id:rel:id:rel:id`.
        let valid_clause = if at_normalized.is_some() {
            " AND (valid_at IS NULL OR valid_at <= ?at) \
               AND (invalid_at IS NULL OR invalid_at > ?at)"
        } else {
            ""
        };
        // Traversal meets its own doc. The
        // module doc promised "traversal skips edges that a later same-typed
        // edge has superseded" — the code never did (it filtered only by the
        // valid-time window). This predicate makes an edge a *current belief*
        // per the true bi-temporal model (SQL:2011 / Snodgrass): it is live
        // (`superseded_at IS NULL` — transaction-time END unset) AND it is the
        // newest live version of its (from,to,relation_type) triple
        // (`NOT EXISTS` a newer live `r2.id`). Currency is a **transaction-time**
        // property, deliberately NOT a valid-time one: a corrected belief that
        // is backdated (earlier valid_at) still supersedes the old current belief
        // (see graph_supersede::backdated_overlap_preserves_both_valid_intervals),
        // so the anti-join orders by id, not by valid interval.
        //
        // It is a no-op on well-formed + legacy DBs (byte-identical default:
        // the UNIQUE idx_rels_unique historically enforced one row per triple,
        // so a lone row has no same-triple live peer and the NOT EXISTS holds).
        // On a corrupt legacy DB (multiple live rows for one triple, written
        // before the invariant), the anti-join deterministically converges to
        // the newest live edition. When `at` is present the valid-time window
        // (already served by `valid_clause`) is composed on the SAME current
        // belief — the standard bi-temporal as-of query (current beliefs whose
        // valid interval contains `at`).
        let current_clause = "
                AND r.superseded_at IS NULL
                AND NOT EXISTS (SELECT 1 FROM relationships r2
                    WHERE r2.from_entity_id = r.from_entity_id
                      AND r2.to_entity_id = r.to_entity_id
                      AND r2.relation_type = r.relation_type
                      AND r2.superseded_at IS NULL
                      AND r2.id > r.id)";
        // The seed CTE's `relationships` is aliased `rs` (it joins `knowledge`
        // for the domain scope). Qualify every correlated reference with `rs.`
        // so the NOT EXISTS subquery's `r2` does not shadow the outer row
        // (a shadowed `r2.id > id` would compare a row to itself — always false,
        // the NOT EXISTS always true, and the seed anti-join silently disabled).
        let current_seed_clause = "
                AND rs.superseded_at IS NULL
                AND NOT EXISTS (SELECT 1 FROM relationships r2
                    WHERE r2.from_entity_id = rs.from_entity_id
                      AND r2.to_entity_id = rs.to_entity_id
                      AND r2.relation_type = rs.relation_type
                      AND r2.superseded_at IS NULL
                      AND r2.id > rs.id)";
        // kind filter. Prefix match when kind ends with `:` (e.g.
        // `causes:`), exact match otherwise. Applied to BOTH the seed and the
        // recursive step so the walk stays inside the requested edge type.
        // Use named placeholders that we'll substitute to the right ?N below.
        let kind_clause_tmpl = match &kind_filter {
            Some(k) if k.ends_with(':') => " AND r.relation_type LIKE ?kind ESCAPE '\\' ",
            Some(_) => " AND r.relation_type = ?kind ",
            None => "",
        };
        // The seed clause references the columns without the `r.` alias.
        let kind_seed_clause_tmpl = match &kind_filter {
            Some(k) if k.ends_with(':') => " AND relation_type LIKE ?kind ESCAPE '\\' ",
            Some(_) => " AND relation_type = ?kind ",
            None => "",
        };
        // Compute the positional placeholder indices based on which optional
        // params are bound. ?1 = eid (always), ?2 = depth (always, in the
        // recursive step). After that: ?3 = at (if present), then the next
        // index = kind (if present). This is the bug fix: previously kind was
        // hardcoded to ?4, which only worked when `at` was also bound.
        let at_ph = "?3";
        let kind_ph = if at_normalized.is_some() { "?4" } else { "?3" };
        // the scope placeholder sits after every
        // optional at/kind param (always bound, as `Option<String>`); the
        // scope clause is compiled in only when the request is scoped, so
        // unscoped walks (loopback/opaque/multi-db) keep the byte-identical
        // query shape.
        // The k join now serves two masters: the domain scope (when the
        // walk is scoped) and the record gate (when the caller's gate is
        // narrowed) — either one needs the knowledge row beside every edge,
        // and the gate may need it with no domain scope at all (a multi-db
        // pool where domain filtering is pool-isolated but private rows
        // still bind by owner).
        let scope_ph = if at_normalized.is_some() {
            "?5"
        } else if kind_filter.is_some() {
            "?4"
        } else {
            "?3"
        };
        let scope_clause = match &domain_scope {
            // `scope_ph` carries its own `?` — the template must not add a
            // second one (`??3` is a syntax error; the pre-gate rewrite
            // shipped that doubling, so a scoped (JWT) walk never compiled
            // and answered 500 — the matrix's "neither 401 nor 403" pass
            // cell read the 500 as a pass).
            Some(_) => format!(" AND ({scope_ph} IS NULL OR k.domain = {scope_ph})"),
            None => String::new(),
        };
        let (scope_join, scope_join_rec) = if domain_scope.is_some() || gate_sql.is_some() {
            (
                "LEFT JOIN knowledge k ON k.id = rs.knowledge_id",
                "LEFT JOIN knowledge k ON r.knowledge_id = k.id",
            )
        } else {
            ("", "")
        };
        let gate_clause = gate_sql
            .as_ref()
            .map(|(c, _)| format!(" AND {c}"))
            .unwrap_or_default();
        let valid_clause = valid_clause.replace("?at", at_ph);
        let kind_clause = kind_clause_tmpl.replace("?kind", kind_ph);
        let kind_seed_clause = kind_seed_clause_tmpl.replace("?kind", kind_ph);
        // The current-belief clauses carry no `?at` placeholder (currency is
        // transaction-time, independent of the valid-time window); they are
        // constants, not templates.
        let current_clause = current_clause.to_string();
        let current_seed_clause = current_seed_clause.to_string();
        let query = format!(
            "WITH RECURSIVE traversal(from_id, to_id, depth, path, edge_path) AS (\
                SELECT rs.from_entity_id, rs.to_entity_id, 1, \
                       CAST(rs.from_entity_id AS TEXT), CAST(rs.relation_type AS TEXT) \
                FROM relationships rs {scope_join} \
                WHERE rs.from_entity_id = ?1{valid_clause}{kind_seed_clause}{current_seed_clause}{scope_clause}{gate_clause} \
                UNION ALL \
                SELECT r.from_entity_id, r.to_entity_id, t.depth + 1, \
                       t.path || '->' || CAST(r.from_entity_id AS TEXT), \
                       t.edge_path || '|' || r.relation_type \
                FROM relationships r \
                JOIN traversal t ON r.from_entity_id = t.to_id \
                {scope_join_rec} \
                WHERE t.depth < ?2{valid_clause}{kind_clause}{current_clause}{scope_clause}{gate_clause} \
            ) \
            SELECT DISTINCT e.name, t.depth, t.path, t.edge_path, \
                   (SELECT name FROM entities WHERE id = t.from_id) AS from_name \
            FROM traversal t \
            JOIN entities e ON t.to_id = e.id"
        );
        let mut all: Vec<serde_json::Value> = Vec::new();
        let mut total_visited = 0;
        for (domain, pool) in &targets {
            // Hard cap on visited nodes across the whole walk (forbidden-list
            // rule: no unbounded graph walks). Stop once breached.
            if total_visited >= trace::MAX_VISITED {
                break;
            }
            let conn = match pool.get() {
                Ok(c) => c,
                Err(e) => return Err(AppError::Internal(e.to_string())),
            };
            let entity_id: Option<i64> = conn
                .query_row(
                    "SELECT id FROM entities WHERE name = ?1",
                    params![entity_lower],
                    |r| r.get(0),
                )
                .ok();
            let Some(eid) = entity_id else { continue };
            let mut stmt = conn
                .prepare(&query)
                .map_err(|e| AppError::Internal(e.to_string()))?;
            // Build the params for the kind filter (same value used for both
            // seed and recursive step; SQLite's ?N is positional per-CTE-clause
            // but we pass it once and reference it twice via the format string).
            // For prefix matches, escape the trailing `_` and `%` wildcards in
            // the user's input so `causes:` doesn't match `causes_x` (the `_`
            // is a SQL LIKE wildcard). The escape char is `\\`.
            let kind_param: Option<String> = kind_filter.as_ref().map(|k| {
                if k.ends_with(':') {
                    // Prefix match: escape wildcards then append `%`.
                    let escaped = k.replace('_', "\\_").replace('%', "\\%");
                    format!("{escaped}%")
                } else {
                    k.clone()
                }
            });
            // One ordered binding: eid, depth, then whichever of
            // at/kind/scope compiled in (the same order the placeholder
            // indices were assigned above), then the record gate's set
            // elements. The positional parameters are referenced by index,
            // so the gate's clause copies (seed AND recursive step) bind
            // their values exactly once.
            let mut binds: Vec<rusqlite::types::Value> = vec![
                rusqlite::types::Value::Integer(eid),
                rusqlite::types::Value::Integer(i64::from(depth)),
            ];
            if let Some(at) = &at_normalized {
                binds.push(rusqlite::types::Value::Text(at.clone()));
            }
            if let Some(k) = &kind_param {
                binds.push(rusqlite::types::Value::Text(k.clone()));
            }
            if let Some(sc) = &domain_scope {
                binds.push(rusqlite::types::Value::Text(sc.clone()));
            }
            if let Some((_, gate_binds)) = &gate_sql {
                binds.extend(gate_binds.iter().cloned());
            }
            let rows: Vec<_> = stmt
                .query_map(
                    rusqlite::params_from_iter(binds),
                    graph_read::traverse_row_mapper(domain, false, seam_principal.clone()),
                )
                .map_err(|e| AppError::Internal(e.to_string()))?
                .filter_map(|r| r.ok())
                .take(trace::MAX_VISITED.saturating_sub(total_visited))
                .collect();
            total_visited += rows.len();
            all.extend(rows);
        }
        // build the structured `paths` array when requested.
        // Each entry groups a traversal row into a hop chain with named entities
        // + relation types, so a consuming agent can render
        // "A --works_at--> B --ceo_of--> C" without parsing the id-string.
        let paths = if explain {
            graph_read::build_explanation_paths(&all)
        } else {
            Vec::new()
        };
        let mut out = serde_json::json!({ "traversal": all, "visited": total_visited });
        if explain {
            out["paths"] = serde_json::Value::Array(paths);
        }
        Ok(out)
    })
    .await
    .map_err(|_| AppError::Internal("Task join error".into()))??;

    Ok(Json(result))
}

/// The 1 GiB import dial (F-49a): merged AFTER the shared 1 MiB cap in
/// `mod.rs` — see the mod.rs comment for the tower-http ordering.
pub fn import_router() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/domains/{name}/import",
            post(handlers::domains::import_domain),
        )
        // F-49a: this dial is DELIBERATE and scoped to exactly this route
        // group — bulk markdown imports are Admin-gated (handler re-checks
        // before reading a byte) and stream-parsed one file at a time, so
        // the 1 GiB ceiling is an operator-scale allowance, not an anonymous
        // amplification surface. Every other route stays at the 1 MiB
        // default layered after this router.
        .layer(tower_http::limit::RequestBodyLimitLayer::new(
            1024 * 1024 * 1024,
        ))
}

/// The document-ingest route, OUTSIDE the shared request timeout (IMPROVE06,
/// the import_router merge-order precedent): merged into `mod.rs` AFTER the
/// shared [`crate::config::REQUEST_TIMEOUT_SECS`] TimeoutLayer, so the 30 s
/// wall never covers it — the Tier-2 converter's honest work is minutes-scale
/// (`CONVERTER_TIMEOUT_SECS` = 300: the tool cold-loads GB-scale model
/// artifacts), and the measured 2026-11-08 e2e found the wall firing at
/// 30 s with a generic 408 BEFORE the kernel's own kill could answer
/// `converter_timeout` — the tier's named bound was unreachable dead code.
/// The route carries its OWN timeout instead:
/// [`crate::config::DOCUMENT_INGEST_TIMEOUT_SECS`] = the converter bound +
/// the shared budget (the handler's post-conversion work: strip, embed,
/// write). Everything layered AFTER the merge point in mod.rs (CatchPanic,
/// the RBAC route_layer, auth) still covers this route — `.layer()` applies
/// to routes registered so far, and this merge sits before them in source.
pub fn document_ingest_router() -> Router<Arc<AppState>> {
    use axum::http::StatusCode;
    use std::time::Duration;
    Router::new()
        .route("/ingest/document", post(ingest_document))
        .layer(tower_http::timeout::TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            Duration::from_secs(crate::config::DOCUMENT_INGEST_TIMEOUT_SECS),
        ))
}

#[cfg(test)]
mod log_injection_seam_tests {
    use super::sanitize_log_value;

    /// The log-injection pin: a request-derived value must not carry control
    /// characters into a log line — a crafted `\n` would forge entries in the
    /// journald/launchd stream the operator reads. Pores delta: `\r` is now
    /// REMOVED by the shared strip (was: replaced with a space) — still
    /// line-forge-proof, one space narrower.
    #[test]
    fn sanitize_log_value_strips_line_forging_characters() {
        assert_eq!(
            sanitize_log_value("work\n⚠️ FORGED ENTRY"),
            "work ⚠️ FORGED ENTRY"
        );
        assert_eq!(sanitize_log_value("a\r\nb"), "a b");
        assert_eq!(sanitize_log_value("nul\0byte"), "nulbyte");
        // benign values pass through untouched
        assert_eq!(sanitize_log_value("my-domain_2"), "my-domain_2");
        assert_eq!(sanitize_log_value(""), "");
    }

    /// Pores M4 (X-R7): an ANSI/C1 escape smuggled through a request-derived
    /// value must never reach a log line — the shared
    /// `strip_control_chars` now closes the terminal-scripting class the
    /// hand-rolled `\n\r\0` scrub ignored.
    #[test]
    fn ansi_escape_never_reaches_log_values() {
        // The ESC control char never reaches the log value, so no terminal
        // interprets a sequence (the printable bytes "[31m" are inert
        // literal text — the ESCAPE char is what scripts a terminal).
        assert_eq!(sanitize_log_value("a\u{1B}[31mred"), "a[31mred");
        assert_eq!(sanitize_log_value("a\u{7F}b"), "ab");
        assert_eq!(sanitize_log_value("a\u{9B}b"), "ab"); // CSI single-char C1
        assert_eq!(sanitize_log_value("a\u{85}b"), "ab"); // NEL
    }

    /// Pores M4: the single-line contract pinned — `\n` becomes a space (a
    /// value stays one log line), tab SURVIVES (structured consumers tolerate
    /// it; the helper's callers pass single-line values, so this matches the
    /// pre-Pores behavior exactly).
    #[test]
    fn tab_newline_behavior_pinned() {
        assert_eq!(sanitize_log_value("a\tb"), "a\tb");
        assert_eq!(sanitize_log_value("a\nb"), "a b");
        assert_eq!(sanitize_log_value("a\r\nb\nc"), "a b c");
    }
}
