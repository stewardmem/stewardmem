//! Configuration constants for brain-server

pub const MODEL_ID: &str = "minishlab/potion-retrieval-32M";
pub const DEFAULT_K: usize = 5;
pub const MAX_K: usize = 100;
/// Drive version from Cargo.toml so /version and logs always match the build.
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

pub const MAX_REQUEST_SIZE: usize = 1024 * 1024;
pub const MAX_QUERY_LENGTH: usize = 2000;

/// The request deadline the router's `TimeoutLayer` enforces, in seconds.
///
/// **Named, so the handler-side budget cannot drift from it.** This was
/// a bare `StdDuration::from_secs(30)` written inline in the layer stack; a
/// write handler that wants to refuse work it cannot finish has to know the
/// number the middleware will actually apply, and two literals in two files is
/// exactly how they diverge silently.
pub const REQUEST_TIMEOUT_SECS: u64 = 30;

/// The chat turn route's own HTTP budget (round 21, the served-chat repair):
/// the cascade's writer turn is minutes-scale when honest — a cold MLX tier
/// loads the writer model (witnessed ~60-90 s for the 9B) and then generates
/// at its measured tok/s — and the handler awaits the writer BEFORE the SSE
/// response returns, so the shared 30 s wall 408'd EVERY cold-tier writer
/// turn before its answer could travel (the live witness, 2026-11-15: three
/// writer turns, three 408s at exactly 30 s, zero bytes on the wire, the
/// child working the whole time). The IMPROVE06 document-ingest precedent is
/// the shape: the route merges OUTSIDE the shared `REQUEST_TIMEOUT_SECS`
/// TimeoutLayer (see `server::router::chat::turn_router`) and carries its own
/// named budget — 300 s = a cold load + a full 1024-token generation with
/// headroom. The kernel-side writer budget is unchanged (S2's
/// WRITER_RESPONSE_TOKENS; the child's clamp owns the ceiling).
pub const CHAT_TURN_TIMEOUT_SECS: u64 = 300;

/// The GDL case launch's wall cap (`POST /workflow/cases/{id}/gdl`,
/// loops-harden): a real case is nine or more provider exchanges, each
/// bounded by the provider's own total timeout, so the shared 30 s wall
/// cut every real case mid-flight (and a dropped case cannot relaunch).
/// Past this cap the case's token is cancelled and the case settles
/// `Canceled`; the route answers `gdl_case_wall_cap`.
pub const GDL_CASE_WALL_SECS: u64 = 900;

/// The GDL case route's own HTTP budget: the wall cap plus the shared
/// budget, so the cancelled case's named answer can travel. The route
/// merges OUTSIDE the shared `REQUEST_TIMEOUT_SECS` TimeoutLayer (see
/// `server::router::workflow::gdl_case_router`).
pub const GDL_CASE_TIMEOUT_SECS: u64 = GDL_CASE_WALL_SECS + REQUEST_TIMEOUT_SECS;

/// The document-ingest route's own HTTP budget (IMPROVE06): the converter
/// bound + the shared budget. The route is merged OUTSIDE the shared
/// `REQUEST_TIMEOUT_SECS` TimeoutLayer (see `memory::document_ingest_router`)
/// because the Tier-2 converter's honest work is minutes-scale — the
/// measured 2026-11-08 e2e found a real 6-page clinical-guideline conversion
/// taking 29.5 s warm, inside the 30 s wall by less than one second, and a
/// cold load or a larger document would 408 before the kernel's named
/// `converter_timeout` could ever answer. The tier's kernel-side kill stays
/// `ingest_document::CONVERTER_TIMEOUT_SECS` (the tool cannot run past it);
/// this constant is the HTTP headroom that lets the named refusal travel.
pub const DOCUMENT_INGEST_TIMEOUT_SECS: u64 =
    crate::ingest_document::CONVERTER_TIMEOUT_SECS + REQUEST_TIMEOUT_SECS;

/// The margin a write handler holds back from [`REQUEST_TIMEOUT_SECS`] so its
/// refusal has time to travel back to the client.
///
/// The window is the problem this margin exists for: `TimeoutLayer` drops the handler
/// future at the deadline, but a `spawn_blocking` closure is NOT cancellable —
/// dropping the join handle runs the closure to completion and it COMMITS. A
/// write that starts too close to the deadline is therefore abandoned
/// mid-flight: the client sees a 408, the row lands anyway, and a retry
/// double-commits. Refusing to BEGIN unless there is enough budget left is the
/// only posture that keeps the two facts consistent.
pub const WRITE_DEADLINE_MARGIN_SECS: u64 = 5;

/// max distinct client-IP buckets the rate limiter tracks
/// before evicting the oldest 25%. Bounds memory against an attacker cycling
/// spoofed `X-Forwarded-For` values. ponytail: in-process LRU — multi-instance
/// rate limiting needs a shared store (deferred).
pub const RATE_LIMIT_MAX_KEYS: usize = 10_000;

/// the maximum number of per-domain DB files a
/// multi-db registry may register/create. The domain-creation surface is the
/// ONLY file-creation path; every other name resolves `domain_unknown`, so
/// this cap bounds disk-fill from a probeable API. Override with
/// `BRAIN_MAX_DOMAIN_DBS`.
pub const MAX_DOMAIN_DBS: usize = 256;

/// bounds for the opt-in `/suggest` surface. `k` is capped
/// small because suggestions are supplementary context, not a replacement for
/// `/recall`; `exclude` is capped so a caller can't OOM the NOT IN clause.
pub const MAX_SUGGEST_K: u32 = 20;
pub const MAX_SUGGEST_EXCLUDE: usize = 100;
pub const DEFAULT_SUGGEST_K: u32 = 5;

/// The knowledge version a newly opened case is recorded against.
///
/// An integer monotonic counter, not a timestamp: ordering is then total and
/// comparison is a single integer.
///
/// **CEILING, stated rather than hidden: this constant is the BASE, not the
/// value.** It is what a domain sits at before it has ever published, and the
/// per-domain axis (`knowledge_domain_versions`) is what a case is now recorded
/// against. It records which knowledge version a case opened against. It
/// does NOT by itself prevent mixed-basis reasoning — a case reopened after a
/// publication re-enters Solve against a moved base, and this column is what
/// makes that visible. **The delta is surfaced and audited, and nothing
/// branches on it:** an unmeasured "your basis moved" prompt with no operator
/// policy behind it would be a new unmeasured gate. The delta OFFER is where
/// prevention lives; delta semantics are not yet defined. A sentinel `0` is
/// deliberately not used: `NULL` means "predates tracking", and `0` would
/// falsely date every legacy row to version zero.
pub const KNOWLEDGE_BASE_VERSION: i64 = 1;

/// The historical constant, kept as the named BASE so the axis reads against a
/// single defined value rather than a literal repeated at its call sites.
pub const KNOWLEDGE_VERSION: i64 = KNOWLEDGE_BASE_VERSION;

/// Evidence quality: bounded snippet window (chars) and the redaction cap
/// on `explain` payloads so they can never leak unbounded source text.
pub const MAX_SNIPPET_CHARS: usize = 240;
pub const SNIPPET_CONTEXT_CHARS: usize = 60;
pub const MAX_EXPLAIN_BYTES: usize = 64 * 1024;
pub const MAX_MULTI_GET: usize = 1000;

/// Max ids accepted by a single `/purge` call. Explicit-only deletion must be
/// deliberate; a huge batch is a footgun. Lives here (not the gate handler)
/// since both the route's 400 fence and the service core's defensive
/// re-assertion (`service::lifecycle::purge`) share the one constant — a
/// service module may not name a handler-module symbol.
pub const MAX_PURGE_IDS: usize = 1000;

/// graph endpoints return a bounded edge set. The KG's clean
/// semantic edge set is far below this; the cap exists for the pathological
/// mega-hub. Mirrors the `MAX_MULTI_GET` bound pattern (consts, not env limits).
pub const MAX_GRAPH_EDGES: i64 = 500;

/// `/decayed` returns a paged, bounded first page (default
/// 500, `?offset=` pages the rest). Matches the graph cap for operator review.
pub const MAX_DECAYED: i64 = 500;

/// how long an auto-captured proposal can sit in the
/// review queue before a human decides it. A stale prompt's context-loss makes
/// the candidate unverifiable, so beyond this the queue refuses to act and the
/// row is audited as expired. Default 7 days. `BRAIN_PROPOSAL_TTL_SECS` overrides.
pub const DEFAULT_PROPOSAL_TTL_SECS: i64 = 7 * 24 * 3600;

/// the four fixed alert kinds fed by the decision cores.
/// The `/events` SSE feed + `BRAIN_ALERT_WEBHOOK_URL` sink both speak these.
pub const ALERT_KIND_PENDING: &str = "pending";
pub const ALERT_KIND_EXPIRY: &str = "expiry";
pub const ALERT_KIND_SCREEN: &str = "screen";
pub const ALERT_KIND_CHAIN: &str = "chain";
/// proposal conversation events (`proposal/open|updated|decided`)
/// feeding the client's review-job node — metadata-only payloads.
pub const ALERT_KIND_PROPOSAL: &str = "proposal";
/// Drained `workflow/*` outbox events on the SSE bus. Additive and default-off — a `/events` subscriber receives these only when
/// it explicitly asks `?kinds=workflow`, so existing consumers are unaffected.
pub const ALERT_KIND_WORKFLOW: &str = "workflow";
/// Valet due-envelopes (drained `workflow/valet-%` outbox topics) — the
/// personal assistant's reminder/digest pings. Same additive,
/// opt-in subscription posture as `workflow`.
pub const ALERT_KIND_VALET: &str = "valet/due";
/// The appeal's review-clock alert (IMPROVE15): a missed review clock rides
/// the EXISTING webhook alerting path (publish → the operator's own
/// webhook), never a new channel. The payload names the appeal, its declared
/// deadline, and the verdict — the commitment the chain can prove.
pub const ALERT_KIND_APPEAL: &str = "appeal";

/// `GET /events` SSE broadcast buffer. Bounded — a slow
/// consumer drops missed events (broadcast lag semantics), never blocks the
/// publish path (same posture as `UMP_EVENT_BUFFER`).
pub const ALERT_EVENT_BUFFER: usize = 256;
pub const JOB_EVENT_BUFFER: usize = 256;

/// how often the expiry watcher scans pending proposals.
/// The tier clock is a watch, not a tick-per-event — a proposal only alerts
/// as it crosses a boundary, so a coarse interval is honest.
pub const ALERT_WATCH_INTERVAL_SECS: u64 = 30;

/// default cadence for the integrity watcher's full-chain
/// check (`audit::verify_chain`). The chain is a tamper-evident log; a 60s
/// watch makes a break a watched signal instead of a manual `/audit/verify`.
/// Read via [`chain_check_secs`].
pub const DEFAULT_CHAIN_CHECK_SECS: u64 = 60;

/// SLA tier boundaries (seconds remaining), mirroring the
/// client ops-clock budgets (`< 5 min` critical, `< 1 hr` warn). A proposal
/// alerts once per boundary crossed, not on every scan.
pub const ALERT_CRITICAL_SECS: i64 = 5 * 60;
pub const ALERT_WARN_SECS: i64 = 60 * 60;

/// Optional alert webhook sink. When set, every alert is enqueued to the
/// existing `webhook_queue` (kind='alert') AND POSTed to this URL via the
/// Standard Webhooks handshake. Fail-soft: a sink failure never
/// blocks the SSE publish path.
pub fn alert_webhook_url() -> Option<String> {
    std::env::var("BRAIN_ALERT_WEBHOOK_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// HMAC secret for the alert webhook's `webhook-signature: v1,<base64>`.
/// When unset, the sink sends the headers unsigned (documented — the caller
/// should still receive the notification; signing is best practice).
pub fn alert_webhook_secret() -> Option<String> {
    std::env::var("BRAIN_ALERT_WEBHOOK_SECRET")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// The server-owned delivery-bindings profile. Like the provider profile
/// above, this is complete-or-absent and resolved server-side: a request never
/// selects an endpoint, a secret path, or a target. Consent to an external
/// authority is GIVEN by configuring a binding here and WITHDRAWN by setting
/// `active = 0` on it — never by a request-time operation, because a request
/// must never be able to create or widen an authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeliveryBindingsProfile {
    /// The directory per-binding secret FILE NAMEs resolve against. Absolute,
    /// and root-confined by the reader every time it is used.
    pub secret_root: std::path::PathBuf,
    /// One descriptor per binding the operator configured.
    pub bindings: Vec<DeliveryBindingProfile>,
}

/// One configured binding, before it becomes a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeliveryBindingProfile {
    pub domain: String,
    pub target_kind: String,
    pub target_ref: String,
    /// The endpoint. Validated to the exact host by the frame — an operator
    /// typo must not become a bearer sent somewhere else.
    pub endpoint: String,
    /// The secret's FILE NAME beneath `secret_root`. Never a path: a
    /// configured absolute path would defeat the root confinement.
    pub secret_file_name: String,
    /// The raw capabilities JSON, parsed with refusal by the frame.
    pub capabilities_json: String,
}

impl DeliveryBindingsProfile {
    /// Resolve from the environment. Absent configuration is `None` (no
    /// bindings, the default posture); a PARTIAL profile is an error, because
    /// a half-configured authority is a fail-open waiting to happen.
    pub(crate) fn from_env() -> Result<Option<Self>, String> {
        let raw = match std::env::var("BRAIN_DELIVERY_BINDINGS") {
            Ok(value) if !value.trim().is_empty() => value,
            _ => return Ok(None),
        };
        // Bounded: configuration is not a place to smuggle an unbounded
        // document past a 16 KiB file read.
        if raw.len() > 64 * 1024 {
            return Err("delivery bindings profile is too large".to_string());
        }
        if raw.chars().any(char::is_control) {
            return Err("delivery bindings profile is invalid".to_string());
        }
        let bindings: Vec<serde_json::Value> = serde_json::from_str(&raw)
            .map_err(|_| "delivery bindings profile is invalid".to_string())?;
        let Some(root) = std::env::var_os("BRAIN_DELIVERY_BINDINGS_SECRET_ROOT") else {
            return Err("delivery bindings secret root is required".to_string());
        };
        let secret_root = std::path::PathBuf::from(root);
        if !secret_root.is_absolute() {
            return Err("delivery bindings secret root must be absolute".to_string());
        }
        if bindings.is_empty() {
            return Err("delivery bindings profile declares no bindings".to_string());
        }
        let mut parsed = Vec::with_capacity(bindings.len());
        for entry in bindings {
            parsed.push(parse_binding_entry(&entry)?);
        }
        Ok(Some(Self {
            secret_root,
            bindings: parsed,
        }))
    }
}

/// One entry's field extraction, with every bound named. The error strings
/// carry no configured VALUE — an operator's target ref and secret file name
/// must not ride a boot log.
fn parse_binding_entry(entry: &serde_json::Value) -> Result<DeliveryBindingProfile, String> {
    let object = entry
        .as_object()
        .ok_or_else(|| "delivery bindings profile is invalid".to_string())?;
    let field = |name: &str| -> Result<String, String> {
        object
            .get(name)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty() && !v.chars().any(char::is_control))
            .map(str::to_string)
            .ok_or_else(|| "delivery bindings profile is incomplete".to_string())
    };
    let domain = field("domain")?;
    let target_kind = field("target_kind")?;
    let target_ref = field("target_ref")?;
    let endpoint = field("endpoint")?;
    let secret_file_name = field("secret_file_name")?;
    // The secret's FILE NAME, never a path. A separator here would let a
    // configured value escape the root the reader confines it to.
    if secret_file_name.contains('/') || secret_file_name.contains('\\') {
        return Err("delivery bindings secret must be a file name".to_string());
    }
    if domain.chars().count() > 100 || target_ref.chars().count() > 200 {
        return Err("delivery bindings profile is invalid".to_string());
    }
    let capabilities_json = object
        .get("capabilities")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        // A missing capabilities block is the read-only default, not a
        // wildcard: the frame's default grants reads and no intents.
        .unwrap_or_else(|| {
            serde_json::to_string(&crate::connector::delivery::Capabilities::default_read_only())
                .unwrap_or_else(|_| "{}".to_string())
        });
    Ok(DeliveryBindingProfile {
        domain,
        target_kind,
        target_ref,
        endpoint,
        secret_file_name,
        capabilities_json,
    })
}

/// Validate the bindings profile at boot. This is LOAD-BEARING and sits beside
/// the provider-posture gate for the same reason: the bindings are the
/// machine's standing authority over an external system, and provisioning them
/// unvalidated would be a fail-open in a repo whose law is fail-closed.
///
/// Returns the resolved profile so boot provisions from the SAME value it
/// validated — validating one thing and storing another is how a config gate
/// stops meaning anything.
pub(crate) fn validate_delivery_bindings() -> Result<Option<DeliveryBindingsProfile>, String> {
    let profile = DeliveryBindingsProfile::from_env()
        .map_err(|_| "delivery bindings configuration is invalid or incomplete".to_string())?;
    let Some(profile) = profile else {
        return Ok(None);
    };
    for binding in &profile.bindings {
        crate::connector::delivery::Capabilities::parse(&binding.capabilities_json)
            .map_err(|_| "delivery bindings configuration is invalid".to_string())?;
        crate::connector::delivery::assert_api_host(&binding.endpoint)
            .map_err(|_| "delivery bindings configuration is invalid".to_string())?;
        if !crate::connector::delivery::TARGET_KINDS.contains(&binding.target_kind.as_str()) {
            return Err("delivery bindings configuration is invalid".to_string());
        }
    }
    Ok(Some(profile))
}

/// The server-owned provider profile used by the GDL launch boundary.
/// None means the operator has not configured the surface; a partial profile
/// is a configuration error. The request never selects any of these values.
#[derive(Clone)]
pub(crate) struct GdlProviderProfile {
    pub(crate) base_url: String,
    pub(crate) model: String,
    pub(crate) secret_file: std::path::PathBuf,
    pub(crate) secret_root: std::path::PathBuf,
}

impl GdlProviderProfile {
    /// Resolve the profile without copying paths, credentials, or other
    /// configuration values into an error string. Detailed diagnostics belong
    /// at the operator's config boundary; the route receives a stable code.
    pub(crate) fn from_env() -> Result<Option<Self>, String> {
        let decode = |value: Option<std::ffi::OsString>| -> Result<Option<String>, String> {
            value
                .map(|value| {
                    value
                        .into_string()
                        .map_err(|_| "GDL provider profile is invalid".to_string())
                })
                .transpose()
        };
        let values = [
            decode(std::env::var_os("BRAIN_GDL_PROVIDER_BASE_URL"))?,
            decode(std::env::var_os("BRAIN_GDL_PROVIDER_MODEL"))?,
            decode(std::env::var_os("BRAIN_GDL_PROVIDER_SECRET_FILE"))?,
            decode(std::env::var_os("BRAIN_GDL_PROVIDER_SECRET_ROOT"))?,
        ];
        let present = values.iter().filter(|value| value.is_some()).count();
        if present == 0 {
            return Ok(None);
        }
        if present != values.len() {
            return Err("GDL provider profile is incomplete".to_string());
        }
        let [
            Some(base_url_value),
            Some(model_value),
            Some(secret_file_value),
            Some(secret_root_value),
        ] = values
        else {
            return Err("GDL provider profile is incomplete".to_string());
        };
        if base_url_value.chars().any(char::is_control)
            || model_value.chars().any(char::is_control)
            || secret_file_value.chars().any(char::is_control)
            || secret_root_value.chars().any(char::is_control)
        {
            return Err("GDL provider profile is invalid".to_string());
        }
        let base_url = base_url_value.trim();
        let model = model_value.trim();
        let secret_file_value = secret_file_value.trim();
        let secret_root_value = secret_root_value.trim();
        if base_url.is_empty()
            || base_url.len() > 2048
            || model.is_empty()
            || model.len() > 256
            || secret_file_value.is_empty()
            || secret_root_value.is_empty()
        {
            return Err("GDL provider profile is invalid".to_string());
        }
        let secret_root = std::path::PathBuf::from(secret_root_value);
        if !secret_root.is_absolute() {
            return Err("GDL provider secret root must be absolute".to_string());
        }
        let secret_file = std::path::PathBuf::from(secret_file_value);
        Ok(Some(Self {
            base_url: base_url.to_string(),
            model: model.to_string(),
            secret_file,
            secret_root,
        }))
    }
}

/// Redacted GDL provider configuration posture. No URL, path, model, or
/// credential is retained in this value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GdlProviderPosture {
    Disabled,
    Configured,
    Invalid,
}

impl GdlProviderPosture {
    pub(crate) const fn as_ready_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Configured => "configured",
            Self::Invalid => "invalid",
        }
    }
}

// ── the scholarly fetch profile (IMPROVE07) — the GDL all-or-nothing pattern ──

/// The operator-configured scholarly-adapter profile. `None` means the
/// operator has not configured the surface: every adapter is OFF (SA-3),
/// the route refuses named, and NO byte leaves. A partial profile is a
/// named configuration error (the GDL law). The request never selects any
/// of these values — they are server-owned.
#[derive(Clone)]
pub(crate) struct ScholarProfile {
    /// Europe PMC: the PRIMARY adapter, no key.
    pub(crate) epmc_enabled: bool,
    /// PubMed: the key-configured FALLBACK (S4 wires the adapter; the
    /// config shape is validated now so a partial profile fails at boot).
    pub(crate) pubmed_enabled: bool,
    /// Read by the S4 adapter (the secret-file law's input). The config
    /// shape is validated HERE so a partial profile fails at boot.
    #[allow(dead_code)]
    pub(crate) pubmed_key_file: Option<String>,
    /// Crossref: the retraction WITNESS — its presence IS the on-switch
    /// (the polite pool requires the mailto; no mailto, no witness). Read
    /// by the S3 witness call.
    #[allow(dead_code)]
    pub(crate) crossref_mailto: Option<String>,
    /// The LOCAL throttle (req/s, 1..=10) — the compliance mechanism.
    pub(crate) rate_per_sec: u32,
}

fn scholar_flag_off(v: &str) -> bool {
    v == "0" || v == "false" || v == "no" || v == "off"
}

impl ScholarProfile {
    /// Resolve the profile without copying paths, credentials, or other
    /// configuration values into an error string (the GDL law).
    pub(crate) fn from_env() -> Result<Option<Self>, String> {
        let decode = |name: &'static str| -> Result<Option<String>, String> {
            std::env::var_os(name)
                .map(|value| {
                    value
                        .into_string()
                        .map_err(|_| "scholar profile is invalid".to_string())
                })
                .transpose()
        };
        let epmc_raw = decode("BRAIN_SCHOLAR_EPMC_ENABLED")?;
        let pubmed_raw = decode("BRAIN_SCHOLAR_PUBMED_ENABLED")?;
        let key_raw = decode("BRAIN_SCHOLAR_PUBMED_API_KEY_FILE")?;
        let mailto_raw = decode("BRAIN_SCHOLAR_CROSSREF_MAILTO")?;
        let rate_raw = decode("BRAIN_SCHOLAR_RATE_PER_SEC")?;

        if epmc_raw.is_none()
            && pubmed_raw.is_none()
            && key_raw.is_none()
            && mailto_raw.is_none()
            && rate_raw.is_none()
        {
            return Ok(None);
        }

        // The all-or-nothing law, per adapter:
        //  - Europe PMC: one flag.
        //  - PubMed: the flag AND its key file — either alone is incomplete.
        //  - Crossref: one value (the mailto).
        //  - the rate: one value, default 1 when the surface is otherwise
        //    unconfigured-adjacent.
        let epmc_enabled = epmc_raw
            .as_deref()
            .map(|v| !scholar_flag_off(v.trim()))
            .unwrap_or(false);
        let pubmed_enabled = pubmed_raw
            .as_deref()
            .map(|v| !scholar_flag_off(v.trim()))
            .unwrap_or(false);
        // A key file configured for an EXPLICITLY-disabled adapter is not
        // an error (the operator disabled the lane and left the mount in
        // place); a key file with NO pubmed flag word is the incomplete half.
        if pubmed_raw.is_none() && key_raw.is_some() {
            return Err("scholar profile is incomplete".to_string());
        }
        if pubmed_enabled
            && key_raw
                .as_deref()
                .map(|k| k.trim())
                .unwrap_or("")
                .is_empty()
        {
            return Err("scholar profile is incomplete".to_string());
        }
        let pubmed_key_file = key_raw.as_deref().map(|k| k.trim().to_string());

        let crossref_mailto = mailto_raw
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string);
        if let Some(m) = &crossref_mailto
            && (m.chars().any(char::is_control) || m.len() > 254)
        {
            return Err("scholar profile is invalid".to_string());
        }
        if epmc_raw.is_none() && pubmed_raw.is_none() && crossref_mailto.is_none() {
            // Only the rate was set: a throttle for no adapter — treat as
            // the incomplete surface it is.
            return Err("scholar profile is incomplete".to_string());
        }

        let rate_per_sec = match rate_raw.as_deref().map(str::trim) {
            None => 1,
            Some(v) => {
                let Some(n) = v.parse::<u32>().ok().filter(|n| (1..=10).contains(n)) else {
                    return Err("scholar profile is invalid".to_string());
                };
                n
            }
        };

        Ok(Some(Self {
            epmc_enabled,
            pubmed_enabled,
            pubmed_key_file,
            crossref_mailto,
            rate_per_sec,
        }))
    }
}

/// The boot-time fail-closed validator: a partial or invalid scholar
/// profile is FATAL, before any socket or DB work (the GDL validator
/// posture). Unconfigured is fine — the adapters are OFF.
pub(crate) fn validate_scholar_config() -> Result<(), String> {
    ScholarProfile::from_env().map(|_| ())
}

/// The external research provider's profile (IMPROVE08 S4) — the
/// GDL/ScholarProfile all-or-nothing pattern: `BRAIN_RESEARCH_PROVIDER_BASE_URL`
/// (the FULL endpoint the operator's agent answers, e.g. a local
/// GPT-Researcher `/research`), `BRAIN_RESEARCH_PROVIDER_API_KEY_FILE`
/// (the secret-file law's input — owner-only, no symlink), and
/// `BRAIN_RESEARCH_PROVIDER_MODEL`. NONE of the three = unconfigured (the
/// surface is OFF — the explicit per-task act refuses the named
/// `research_unconfigured`); PARTIAL = the named fatal at boot via
/// [`validate_research_config`]. Fixed error strings; no configured value
/// or path ever rides one.
pub(crate) struct ResearchProviderProfile {
    pub(crate) base_url: String,
    pub(crate) api_key_file: String,
    pub(crate) model: String,
}

impl ResearchProviderProfile {
    /// Resolve the profile without copying paths, credentials, or other
    /// configuration values into an error string (the GDL law).
    pub(crate) fn from_env() -> Result<Option<Self>, String> {
        let decode = |name: &'static str| -> Result<Option<String>, String> {
            std::env::var_os(name)
                .map(|value| {
                    value
                        .into_string()
                        .map_err(|_| "research provider profile is invalid".to_string())
                })
                .transpose()
        };
        let base_raw = decode("BRAIN_RESEARCH_PROVIDER_BASE_URL")?;
        let key_raw = decode("BRAIN_RESEARCH_PROVIDER_API_KEY_FILE")?;
        let model_raw = decode("BRAIN_RESEARCH_PROVIDER_MODEL")?;
        let present =
            base_raw.is_some() as usize + key_raw.is_some() as usize + model_raw.is_some() as usize;
        if present == 0 {
            return Ok(None);
        }
        if present != 3 {
            return Err("research provider profile is incomplete".to_string());
        }
        let base_url = base_raw.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let api_key_file = key_raw.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let model = model_raw
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (Some(base_url), Some(api_key_file), Some(model)) = (base_url, api_key_file, model)
        else {
            return Err("research provider profile is incomplete".to_string());
        };
        // URL shape: bounded, parseable, with a host (the provider_http
        // law's pre-DNS bound). The scheme law: https anywhere; http ONLY
        // so the local-endpoint posture survives (the plan's
        // "local-endpoint preferred" — an operator who names a loopback
        // agent is not refused; the SSRF screen + BRAIN_EGRESS_ALLOW_PRIVATE
        // still govern what the client may reach).
        if base_url.len() > 2048 {
            return Err("research provider profile is invalid".to_string());
        }
        let parsed = reqwest::Url::parse(base_url)
            .map_err(|_| "research provider profile is invalid".to_string())?;
        if !matches!(parsed.scheme(), "https" | "http") || parsed.host_str().is_none() {
            return Err("research provider profile is invalid".to_string());
        }
        if model.len() > 256 {
            return Err("research provider profile is invalid".to_string());
        }
        Ok(Some(Self {
            base_url: base_url.to_string(),
            api_key_file: api_key_file.to_string(),
            model: model.to_string(),
        }))
    }
}

/// The boot-time fail-closed validator (the ScholarProfile sibling, IMPROVE08):
/// a partial or invalid research provider profile is FATAL, before any
/// socket or DB work. Unconfigured is fine — the surface is OFF.
pub(crate) fn validate_research_config() -> Result<(), String> {
    ResearchProviderProfile::from_env().map(|_| ())
}

#[cfg(test)]
mod research_profile_tests {
    // The all-or-nothing law, pinned in-crate (the surface is pub(crate) —
    // the external pins file cannot see it; the law travels with the type).
    use super::*;

    fn clear() {
        for name in [
            "BRAIN_RESEARCH_PROVIDER_BASE_URL",
            "BRAIN_RESEARCH_PROVIDER_API_KEY_FILE",
            "BRAIN_RESEARCH_PROVIDER_MODEL",
        ] {
            // SAFETY: the config test module's env discipline (set + restore
            // within the test; no other thread reads these concurrently).
            unsafe {
                std::env::remove_var(name);
            }
        }
    }

    #[test]
    fn research_profile_is_all_or_nothing() {
        clear();
        // None = unconfigured, the OFF posture.
        assert!(matches!(ResearchProviderProfile::from_env(), Ok(None)));
        let full = [
            (
                "BRAIN_RESEARCH_PROVIDER_BASE_URL",
                "http://127.0.0.1:8000/research",
            ),
            ("BRAIN_RESEARCH_PROVIDER_API_KEY_FILE", "/tmp/keyfile"),
            ("BRAIN_RESEARCH_PROVIDER_MODEL", "gpt-researcher"),
        ];
        // Any PARTIAL set = the named fatal.
        for drop in 0..3 {
            for (i, (name, value)) in full.iter().enumerate() {
                if i == drop {
                    continue;
                }
                // SAFETY: as above.
                unsafe {
                    std::env::set_var(name, value);
                }
            }
            let err = ResearchProviderProfile::from_env()
                .err()
                .expect("a two-of-three profile must refuse");
            assert!(
                err.contains("incomplete") || err.contains("invalid"),
                "the named refusal: {err}"
            );
            clear();
        }
        // One var alone = incomplete too (the set/reset loops above cover
        // pairs; the singles ride the same present-count check).
        unsafe {
            std::env::set_var("BRAIN_RESEARCH_PROVIDER_MODEL", "solo");
        }
        assert!(ResearchProviderProfile::from_env().is_err());
        unsafe {
            std::env::remove_var("BRAIN_RESEARCH_PROVIDER_MODEL");
        }
        // The full set boots — the local-endpoint posture (http loopback
        // is the plan's preferred shape).
        for (name, value) in full.iter() {
            // SAFETY: as above.
            unsafe {
                std::env::set_var(name, value);
            }
        }
        let profile = ResearchProviderProfile::from_env()
            .ok()
            .flatten()
            .expect("the full profile");
        assert_eq!(profile.model, "gpt-researcher");
        assert!(validate_research_config().is_ok());
        // An empty-string half is incomplete, not a silent default.
        unsafe {
            std::env::set_var("BRAIN_RESEARCH_PROVIDER_MODEL", "   ");
        }
        assert!(ResearchProviderProfile::from_env().is_err());
        clear();
    }
}

// ── the doc-corrector profile (IMPROVE16 S1) — the GDL all-or-nothing pattern ──

/// The operator-configured document-correction profile. `None` means the
/// operator has not configured the lane: every `correct: true` request
/// refuses NAMED (`corrector_unconfigured`) and the DEFAULT document
/// pipeline is byte-identical to the pre-lane shape (CA-1). A PARTIAL
/// profile is a named configuration error (the GDL law) — fatal at boot via
/// [`validate_doc_corrector_config`]. Fixed error strings; no configured
/// value or path ever rides one. The request never selects any of these
/// values — they are server-owned.
pub(crate) struct DocCorrectorProfile {
    pub(crate) base_url: String,
    pub(crate) model: String,
    pub(crate) secret_file: std::path::PathBuf,
    pub(crate) secret_root: std::path::PathBuf,
}

impl DocCorrectorProfile {
    /// Resolve the profile without copying paths, credentials, or other
    /// configuration values into an error string (the GDL law). Detailed
    /// diagnostics belong at the operator's config boundary; the route
    /// receives a stable code.
    pub(crate) fn from_env() -> Result<Option<Self>, String> {
        let decode = |value: Option<std::ffi::OsString>| -> Result<Option<String>, String> {
            value
                .map(|value| {
                    value
                        .into_string()
                        .map_err(|_| "document corrector profile is invalid".to_string())
                })
                .transpose()
        };
        let values = [
            decode(std::env::var_os("BRAIN_DOC_CORRECTOR_BASE_URL"))?,
            decode(std::env::var_os("BRAIN_DOC_CORRECTOR_MODEL"))?,
            decode(std::env::var_os("BRAIN_DOC_CORRECTOR_SECRET_FILE"))?,
            decode(std::env::var_os("BRAIN_DOC_CORRECTOR_SECRET_ROOT"))?,
        ];
        let present = values.iter().filter(|value| value.is_some()).count();
        if present == 0 {
            return Ok(None);
        }
        if present != values.len() {
            return Err("document corrector profile is incomplete".to_string());
        }
        let [
            Some(base_url_value),
            Some(model_value),
            Some(secret_file_value),
            Some(secret_root_value),
        ] = values
        else {
            return Err("document corrector profile is incomplete".to_string());
        };
        if base_url_value.chars().any(char::is_control)
            || model_value.chars().any(char::is_control)
            || secret_file_value.chars().any(char::is_control)
            || secret_root_value.chars().any(char::is_control)
        {
            return Err("document corrector profile is invalid".to_string());
        }
        let base_url = base_url_value.trim();
        let model = model_value.trim();
        let secret_file_value = secret_file_value.trim();
        let secret_root_value = secret_root_value.trim();
        if base_url.is_empty()
            || base_url.len() > 2048
            || model.is_empty()
            || model.len() > 256
            || secret_file_value.is_empty()
            || secret_root_value.is_empty()
        {
            return Err("document corrector profile is invalid".to_string());
        }
        // URL shape: bounded, parseable, with a host. The scheme law is the
        // ResearchProviderProfile's: https anywhere; http ONLY so the
        // lane's LOCAL-ENDPOINT posture survives (an ollama/MLX/LM Studio
        // endpoint on the operator's own machine — the no-data-leaves law's
        // preferred shape; a hosted endpoint is the operator's explicit
        // choice, recorded in the audit row per call).
        let parsed = reqwest::Url::parse(base_url)
            .map_err(|_| "document corrector profile is invalid".to_string())?;
        if !matches!(parsed.scheme(), "https" | "http") || parsed.host_str().is_none() {
            return Err("document corrector profile is invalid".to_string());
        }
        let secret_root = std::path::PathBuf::from(secret_root_value);
        if !secret_root.is_absolute() {
            return Err("document corrector secret root must be absolute".to_string());
        }
        let secret_file = std::path::PathBuf::from(secret_file_value);
        Ok(Some(Self {
            base_url: base_url.to_string(),
            model: model.to_string(),
            secret_file,
            secret_root,
        }))
    }
}

/// The boot-time fail-closed validator (the GDL/Scholar posture): a partial
/// or invalid doc-corrector profile is FATAL, before any socket or DB work.
/// Unconfigured is fine — the lane is OFF.
pub(crate) fn validate_doc_corrector_config() -> Result<(), String> {
    DocCorrectorProfile::from_env().map(|_| ())
}

#[cfg(test)]
mod doc_corrector_profile_tests {
    // The all-or-nothing law, pinned in-crate (the surface is pub(crate) —
    // the external pins file cannot see it; the law travels with the type).
    use super::*;

    /// The env-discipline lock: both tests below mutate the same four
    /// variables and run in PARALLEL (cargo's default) — without the lock
    /// the all-or-nothing test sees the other test's partial sets. The
    /// `with_envs` helper's discipline, local to this module.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn clear() {
        for name in [
            "BRAIN_DOC_CORRECTOR_BASE_URL",
            "BRAIN_DOC_CORRECTOR_MODEL",
            "BRAIN_DOC_CORRECTOR_SECRET_FILE",
            "BRAIN_DOC_CORRECTOR_SECRET_ROOT",
        ] {
            // SAFETY: the config test module's env discipline (set + restore
            // within the test; no other thread reads these concurrently).
            unsafe {
                std::env::remove_var(name);
            }
        }
    }

    #[test]
    fn doc_corrector_profile_is_all_or_nothing() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear();
        // None = unconfigured, the OFF posture (CA-1).
        assert!(matches!(DocCorrectorProfile::from_env(), Ok(None)));
        let full = [
            ("BRAIN_DOC_CORRECTOR_BASE_URL", "http://127.0.0.1:11434/v1"),
            ("BRAIN_DOC_CORRECTOR_MODEL", "qwen2.5:7b"),
            ("BRAIN_DOC_CORRECTOR_SECRET_FILE", "corrector.key"),
            ("BRAIN_DOC_CORRECTOR_SECRET_ROOT", "/tmp/doc-corrector-root"),
        ];
        // Any PARTIAL set = the named fatal (every strict subset refuses).
        for skip in 0..4 {
            for (i, (name, value)) in full.iter().enumerate() {
                if i == skip {
                    continue;
                }
                // SAFETY: as above.
                unsafe {
                    std::env::set_var(name, value);
                }
            }
            let err = DocCorrectorProfile::from_env()
                .err()
                .expect("a three-of-four profile must refuse");
            assert!(
                err.contains("incomplete") || err.contains("invalid"),
                "the named refusal: {err}"
            );
            clear();
        }
        // The complete set resolves.
        for (name, value) in full.iter() {
            // SAFETY: as above.
            unsafe {
                std::env::set_var(name, value);
            }
        }
        let profile = DocCorrectorProfile::from_env()
            .expect("the complete profile is valid")
            .expect("the complete profile is Some");
        assert_eq!(profile.model, "qwen2.5:7b");
        assert_eq!(
            profile.secret_root,
            std::path::PathBuf::from("/tmp/doc-corrector-root")
        );
        clear();
    }

    #[test]
    fn doc_corrector_profile_refuses_a_relative_secret_root_and_bad_scheme() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear();
        let mut full = [
            ("BRAIN_DOC_CORRECTOR_BASE_URL", "http://127.0.0.1:11434/v1"),
            ("BRAIN_DOC_CORRECTOR_MODEL", "qwen2.5:7b"),
            ("BRAIN_DOC_CORRECTOR_SECRET_FILE", "corrector.key"),
            ("BRAIN_DOC_CORRECTOR_SECRET_ROOT", "relative-root"),
        ];
        for (name, value) in full.iter() {
            // SAFETY: as above.
            unsafe {
                std::env::set_var(name, value);
            }
        }
        let err = DocCorrectorProfile::from_env()
            .err()
            .expect("a relative secret root must refuse");
        assert!(err.contains("absolute"), "the named refusal: {err}");
        // A non-http(s) scheme is not an endpoint shape the lane admits.
        full[0].1 = "ftp://127.0.0.1:11434/v1";
        for (name, value) in full.iter() {
            // SAFETY: as above.
            unsafe {
                std::env::set_var(name, value);
            }
        }
        let err = DocCorrectorProfile::from_env()
            .err()
            .expect("a non-http(s) scheme must refuse");
        assert!(err.contains("invalid"), "the named refusal: {err}");
        clear();
    }
}

/// The GDL provider transport kind (`BRAIN_GDL_PROVIDER_KIND`) — the pilot
/// round's D-P1 decision. `http` (the default) is today's OpenAI-compatible
/// seam, byte-unchanged; `afm-stdio` routes the loop's propose calls through
/// the kernel's ONE egress to `brain-afm` (`agentloop/bridge_afm.rs`, the
/// chat spine's own client) — stdio JSONL, no new network surface. The
/// alternatives were DECLINED with reasons: a Swift-side HTTP server would
/// put a network listener on a deliberately-stdio process; a hosted
/// provider would move case data off the machine, which the local-first
/// posture refuses for the pilot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GdlProviderKind {
    Http,
    AfmStdio,
}

/// Resolve the configured kind. Absent → `http` (the byte-unchanged
/// default); any other value — including an empty one — is an error
/// (fail-closed: an unknown kind must never silently mean http).
pub(crate) fn gdl_provider_kind() -> Result<GdlProviderKind, String> {
    match std::env::var("BRAIN_GDL_PROVIDER_KIND").as_deref() {
        Err(_) => Ok(GdlProviderKind::Http),
        Ok("http") => Ok(GdlProviderKind::Http),
        Ok("afm-stdio") => Ok(GdlProviderKind::AfmStdio),
        Ok(other) => Err(format!("unknown BRAIN_GDL_PROVIDER_KIND value {other:?}")),
    }
}

/// Resolve the current redacted posture without reading a bearer or retaining a
/// provider path. This is safe for `/ready` and reports a changed environment
/// honestly; normal bootstrap separately refuses invalid configuration.
pub(crate) fn gdl_provider_posture() -> GdlProviderPosture {
    validate_gdl_provider_config().unwrap_or(GdlProviderPosture::Invalid)
}

/// Validate the complete-or-absent profile during normal serving bootstrap.
/// URL shape and static profile bounds are checked here; secret contents and
/// provider reachability remain launch-time checks at the existing reader and
/// constructor seams. The `afm-stdio` kind takes NO HTTP profile at all — the
/// bridge binary's presence is likewise a launch-time check (the constructor
/// seam's named refusal), so the posture here is the configuration's SHAPE,
/// never the child's health.
pub(crate) fn validate_gdl_provider_config() -> Result<GdlProviderPosture, String> {
    let kind = gdl_provider_kind()?;
    if kind == GdlProviderKind::AfmStdio {
        // A mixed posture — any HTTP profile key beside the stdio kind — is
        // an INVALID configuration, not an ignored one: an operator must
        // never believe a key is doing work it is not. Presence matches
        // `from_env`'s own law (any var_os occurrence counts).
        let mixed = [
            "BRAIN_GDL_PROVIDER_BASE_URL",
            "BRAIN_GDL_PROVIDER_MODEL",
            "BRAIN_GDL_PROVIDER_SECRET_FILE",
            "BRAIN_GDL_PROVIDER_SECRET_ROOT",
        ]
        .iter()
        .any(|key| std::env::var_os(key).is_some());
        if mixed {
            return Err("the afm-stdio provider kind takes no HTTP provider profile".to_string());
        }
        return Ok(GdlProviderPosture::Configured);
    }
    let profile = GdlProviderProfile::from_env()
        .map_err(|_| "GDL provider configuration is invalid or incomplete".to_string())?;
    let Some(profile) = profile else {
        return Ok(GdlProviderPosture::Disabled);
    };
    if profile.base_url.len() > 2048
        || profile
            .base_url
            .bytes()
            .any(|byte| byte <= b' ' || byte == 0x7f)
        || profile.model.is_empty()
        || profile.model.len() > 256
        || profile.model.chars().any(char::is_control)
        || !profile.secret_root.is_absolute()
        || profile.secret_file.as_os_str().is_empty()
    {
        return Err("GDL provider configuration is invalid".to_string());
    }
    let Ok(url) = reqwest::Url::parse(&profile.base_url) else {
        return Err("GDL provider configuration is invalid".to_string());
    };
    if url.scheme() != "https"
        || url.host_str().is_none_or(str::is_empty)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("GDL provider configuration is invalid".to_string());
    }
    Ok(GdlProviderPosture::Configured)
}

pub fn proposal_ttl_secs() -> i64 {
    std::env::var("BRAIN_PROPOSAL_TTL_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|s| *s > 0)
        .unwrap_or(DEFAULT_PROPOSAL_TTL_SECS)
}

/// the agent-write posture (`BRAIN_WRITE_POSTURE`, the Seatbelt posture).
/// `open` (default, back-compat): write surfaces insert directly.
/// `review`: the six agent-facing write surfaces route through the proposal
/// pipeline instead — agents propose, operators dispose. Unknown values are
/// refused at startup (fail-closed); see `validate_write_posture`.
pub fn write_posture() -> &'static str {
    match std::env::var("BRAIN_WRITE_POSTURE").as_deref() {
        Ok("review") => "review",
        _ => "open",
    }
}

/// startup validation: an unknown `BRAIN_WRITE_POSTURE` value refuses to
/// boot rather than silently degrading to `open`.
pub fn validate_write_posture() -> Result<(), String> {
    // Absent env reads as the empty string — the same open default.
    match std::env::var("BRAIN_WRITE_POSTURE")
        .unwrap_or_default()
        .as_str()
    {
        "" | "open" | "review" => Ok(()),
        other => Err(format!(
            "BRAIN_WRITE_POSTURE='{other}' is invalid; must be open or review"
        )),
    }
}

/// The `azp` environment variable. The token-intent binding for a JWT
/// deployment whose `BRAIN_JWT_AUDIENCE` is **tenant-wide** (the common
/// shared-IdP case: Auth0/Okta/Entra/Keycloak all issue for many client
/// applications under one issuer). There, `aud` says "this tenant" and
/// nothing says "this application" — `azp` is the only per-application
/// binding, and until now it was absent from this codebase entirely.
///
/// **Unset is the default and is not an error**: `azp` is OPTIONAL in
/// RFC 7519 §4.1.3, so refusing tokens that omit it would break every
/// existing deployment. Set = azp required: absent refuses, mismatched
/// refuses, matched accepts.
///
/// A **present-but-blank** value is the one case that REFUSES the boot (P63.4).
/// It is indistinguishable at the enforcement layer from "unset" — it would
/// resolve to the identical unbound posture — so silently accepting it would
/// hand an operator who believes enforcement is on a deployment where it is
/// not. That is the false-sense-of-enforcement failure mode the ceilings name,
/// so it is a loud refusal instead, exactly as `BRAIN_WRITE_POSTURE` treats an
/// unrecognised value.
pub const JWT_AZP_ENV: &str = "BRAIN_JWT_AZP";

/// Resolve `BRAIN_JWT_AZP` to the value `check_azp` compares against.
/// `Ok(None)` = unbound (the historical posture). `Ok(Some(_))` = bound.
/// `Err` = present-but-blank, which refuses the boot.
pub fn resolve_jwt_azp() -> Result<Option<String>, String> {
    match std::env::var(JWT_AZP_ENV) {
        Err(_) => Ok(None),
        Ok(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(format!(
                    "{JWT_AZP_ENV} is set but empty; unset it to run unbound, or give it \
                     the application id this server accepts (refusing rather than silently \
                     degrading to unbound)"
                ));
            }
            Ok(Some(trimmed.to_string()))
        }
    }
}

/// Boot validation for the `azp` family. Separate from [`resolve_jwt_azp`] to
/// match the house shape (`validate_write_posture`, `egress_allow_private`):
/// a validator that refuses, called from bootstrap before the value is used.
pub fn validate_jwt_azp_env() -> Result<(), String> {
    resolve_jwt_azp().map(|_| ())
}

/// Deadbolt: the ONE egress opt-out. `BRAIN_EGRESS_ALLOW_PRIVATE=1` admits a
/// webhook sink whose host is (or resolves to) a private/loopback/metadata
/// address — the admission is a loud boot warn and the sink stays DNS-pinned
/// (the opt-out is grace for LAN-webhook operators, never silence). Absent/
/// empty = refused (the default: a private sink refuses the boot). Any other
/// value is invalid and refuses the boot rather than silently degrading —
/// the `BRAIN_WRITE_POSTURE` pattern.
pub fn egress_allow_private() -> Result<bool, String> {
    match std::env::var("BRAIN_EGRESS_ALLOW_PRIVATE")
        .unwrap_or_default()
        .as_str()
    {
        "" => Ok(false),
        "1" => Ok(true),
        other => Err(format!(
            "BRAIN_EGRESS_ALLOW_PRIVATE='{other}' is invalid; must be 1 or unset"
        )),
    }
}

/// The env var that admits loopback endpoints for `brain coder print --live`
/// (rp8-replan W3, the A-RP2 named act; review:
/// `docs/coder/bench/W3_LOCAL_PROFILE_SECURITY_REVIEW_2026-12-02.md`).
pub const PROVIDER_LOCAL_PROFILE_ENV: &str = "BRAIN_PROVIDER_LOCAL_PROFILE";

/// The local provider profile: `BRAIN_PROVIDER_LOCAL_PROFILE=1` lets the
/// coder live wire reach a loopback IP literal (`127.0.0.0/8`, `[::1]`,
/// http or https) and nothing else: never a name, never a private or other
/// address. OFF by default. Read in exactly ONE place (this function; a
/// source pin holds it), by the live wire's construction only. Two callers
/// build that wire: the coder CLI (`coder print --live`, the bench) and the
/// server's coding route (`POST /chat/coding/runs`, whose engine is set by
/// `BRAIN_CODER_*`). The GDL chat path and the webhook screen never see it.
/// Unset/empty = off; `1` = on; anything else refuses the run (the
/// `BRAIN_EGRESS_ALLOW_PRIVATE` pattern).
pub fn provider_local_profile() -> Result<bool, String> {
    parse_provider_local_profile(
        std::env::var("BRAIN_PROVIDER_LOCAL_PROFILE")
            .ok()
            .as_deref(),
    )
}

/// The pure half of [`provider_local_profile`], so the parse is pinned
/// without mutating the process environment.
pub fn parse_provider_local_profile(raw: Option<&str>) -> Result<bool, String> {
    match raw.unwrap_or_default() {
        "" => Ok(false),
        "1" => Ok(true),
        other => Err(format!(
            "{PROVIDER_LOCAL_PROFILE_ENV}='{other}' is invalid; must be 1 or unset"
        )),
    }
}

/// The pi-native route's upstream engine (rp8-replan W5): the base URL of
/// ONE local engine `POST /v1/pi/stream` proxies to. Review:
/// `docs/coder/bench/W5_PI_ROUTE_SECURITY_NOTE_2026-12-03.md`.
pub const PI_UPSTREAM_URL_ENV: &str = "BRAIN_PI_UPSTREAM_URL";
/// The wire the pi-native route speaks to its upstream (default
/// `openai-completions`, llama-server's native route).
pub const PI_UPSTREAM_WIRE_ENV: &str = "BRAIN_PI_UPSTREAM_WIRE";

/// The pi-native route's upstream, as configured: the operator's base URL
/// and the wire's canonical name. The loopback screen is NOT here: the
/// route admits the URL only through the live wire's loopback-literal
/// constructor, at request time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiUpstream {
    pub base_url: String,
    pub wire: String,
}

/// `BRAIN_PI_UPSTREAM_URL` / `BRAIN_PI_UPSTREAM_WIRE`, read on each call.
/// Unset or empty URL = the route is OFF (`Ok(None)`, a named refusal at
/// the route). This is the route's own knob: it is not the coder CLI's
/// local profile and does not read it.
pub fn pi_upstream() -> Result<Option<PiUpstream>, String> {
    parse_pi_upstream(
        std::env::var("BRAIN_PI_UPSTREAM_URL").ok().as_deref(),
        std::env::var("BRAIN_PI_UPSTREAM_WIRE").ok().as_deref(),
    )
}

/// The pure half of [`pi_upstream`]. The wire must name one the crate
/// encodes, and never `pi-native` itself (the route would proxy to a pi
/// route, possibly its own). The URL is only bounded here; its screen is
/// the loopback constructor's.
pub fn parse_pi_upstream(
    url: Option<&str>,
    wire: Option<&str>,
) -> Result<Option<PiUpstream>, String> {
    let url = url.unwrap_or_default();
    if url.is_empty() {
        return Ok(None);
    }
    if url.len() > 2048 || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!(
            "{PI_UPSTREAM_URL_ENV} is invalid (over 2048 bytes, whitespace or a control character)"
        ));
    }
    let wire = match wire.unwrap_or_default() {
        "" => brain_coder_core::stream::Protocol::OpenAiCompat,
        name => brain_coder_core::stream::Protocol::from_name(name)
            .ok_or_else(|| format!("{PI_UPSTREAM_WIRE_ENV}='{name}' names no known wire"))?,
    };
    if wire == brain_coder_core::stream::Protocol::PiNative {
        return Err(format!(
            "{PI_UPSTREAM_WIRE_ENV} may not be pi-native (the route would proxy to a pi route)"
        ));
    }
    Ok(Some(PiUpstream {
        base_url: url.trim_end_matches('/').to_string(),
        wire: wire.name().to_string(),
    }))
}

/// this round : the deny posture for a principal whose `roles` claim is EMPTY.
///
/// **The default is `pass`, and that is load-bearing.** A principal with no
/// roles keeps reaching the non-approval role gates exactly as before, and two
/// shipped pins in `tests/authz_matrix.rs` require the single-token operator to
/// keep reaching Admin routes. Flipping the default would be a breaking release
/// dressed as a security fix. An operator who has minted roles at their IdP and
/// wants "a token with no roles now gets nothing" sets `deny`; a deployment
/// cannot get there by accident, because an unknown value refuses the boot
/// rather than degrading (the `BRAIN_WRITE_POSTURE` /
/// `BRAIN_EGRESS_ALLOW_PRIVATE` pattern).
///
/// **Read by an enforcement path, twice.** `authorize_role` refuses every role
/// gate for a role-less principal under `deny`, and `record_read_gate` compiles
/// its record permit to the empty permit — so "gets nothing" is literal rather
/// than a promise in a table. One posture, one answer: this function is the only
/// place it is resolved. `approve`/`reject` are refused for a role-less
/// principal under BOTH postures, which is a separate rule living beside this
/// one, not an effect of it.
pub fn rbac_roleless_posture() -> Result<&'static str, String> {
    match std::env::var("BRAIN_RBAC_ROLELESS_POSTURE")
        .unwrap_or_default()
        .as_str()
    {
        "" | "pass" => Ok("pass"),
        "deny" => Ok("deny"),
        other => Err(format!(
            "BRAIN_RBAC_ROLELESS_POSTURE='{other}' is invalid; must be pass or deny"
        )),
    }
}

/// Refuses boot when set but no token resolves: with `BRAIN_REQUIRE_AUTH=1`
/// an unauthenticated start is a misconfiguration, not a posture.
pub fn require_auth() -> Result<bool, String> {
    match std::env::var("BRAIN_REQUIRE_AUTH")
        .unwrap_or_default()
        .as_str()
    {
        "" => Ok(false),
        "1" => Ok(true),
        other => Err(format!(
            "BRAIN_REQUIRE_AUTH='{other}' is invalid; must be 1 or unset"
        )),
    }
}

/// The `admin:*/*` wildcard-grant admission. Absent = a team+domain wildcard
/// scope grants nothing (fail closed); `=1` admits it with a loud boot warn.
pub fn allow_wildcard_grant() -> Result<bool, String> {
    match std::env::var("BRAIN_ALLOW_WILDCARD_GRANT")
        .unwrap_or_default()
        .as_str()
    {
        "" => Ok(false),
        "1" => Ok(true),
        other => Err(format!(
            "BRAIN_ALLOW_WILDCARD_GRANT='{other}' is invalid; must be 1 or unset"
        )),
    }
}

// ── export cap (SP-S9) ──────────────────────────────

/// Default ceiling for the GDPR `/export` bundle: 1 GiB of materialized
/// bundle bytes. The bundle buffers rows before serialization; unbounded, a
/// multi-GB DB turns an Admin read into an OOM (an availability hazard, not
/// a disclosure one). The chunked DSAR export path is the escape hatch.
pub const DEFAULT_EXPORT_MAX_BYTES: u64 = 1_073_741_824;

/// Resolve `BRAIN_EXPORT_MAX_BYTES` against the 1 GiB default. Unset/empty →
/// the default. A bare non-negative integer = bytes. Anything else refuses
/// (fail-closed parse, the `BRAIN_WRITE_POSTURE` pattern) via
/// [`validate_export_max_bytes`] at boot; 0 also refuses — a zero cap can
/// only refuse everything, and silence-by-configuration is not a posture.
pub fn export_max_bytes() -> Result<u64, String> {
    let raw = match std::env::var("BRAIN_EXPORT_MAX_BYTES") {
        Ok(v) => v,
        Err(_) => return Ok(DEFAULT_EXPORT_MAX_BYTES),
    };
    if raw.trim().is_empty() {
        return Ok(DEFAULT_EXPORT_MAX_BYTES);
    }
    let parsed: u64 = raw
        .trim()
        .parse()
        .map_err(|_| format!("BRAIN_EXPORT_MAX_BYTES='{raw}' is invalid; must be a byte count"))?;
    if parsed == 0 {
        return Err(
            "BRAIN_EXPORT_MAX_BYTES=0 would refuse every export; unset it or name a real cap"
                .to_string(),
        );
    }
    Ok(parsed)
}

/// Startup validation: an unknown `BRAIN_EXPORT_MAX_BYTES` value refuses the
/// boot rather than failing per-request at read time.
pub fn validate_export_max_bytes() -> Result<(), String> {
    export_max_bytes().map(|_| ())
}

// ── durability policy (Headroom) ─────────────────────────────────────────
// The write path's pragma policy becomes explicit, per-capacity-target, and
// fail-closed: the envelope carries the per-target defaults (pinned equal to
// the pre-Headroom effective behavior), and these resolvers layer the
// optional env overrides on top — refusing the boot on an unknown value
// rather than silently degrading, exactly like `BRAIN_WRITE_POSTURE` above.

/// Resolve `BRAIN_SYNCHRONOUS` (full|normal, case-insensitive) against the
/// envelope's per-target default. Unset/empty → the default. Anything else is
/// a boot refusal (`validate_durability_env`).
pub fn resolve_synchronous(
    default: crate::capacity::SynchronousMode,
) -> Result<crate::capacity::SynchronousMode, String> {
    match std::env::var("BRAIN_SYNCHRONOUS")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "" => Ok(default),
        "full" => Ok(crate::capacity::SynchronousMode::Full),
        "normal" => Ok(crate::capacity::SynchronousMode::Normal),
        other => Err(format!(
            "BRAIN_SYNCHRONOUS='{other}' is invalid; must be full or normal"
        )),
    }
}

/// Accepted `BRAIN_WAL_AUTOCHECKPOINT` page range. Bounded both ways by the
/// bounds law: `0` would DISABLE autocheckpoint entirely (an unbounded WAL is
/// a disk-fill footgun this surface refuses rather than documents), and the
/// upper bound keeps a typo'd value from effectively doing the same.
pub const WAL_AUTOCHECKPOINT_MIN_PAGES: u32 = 1;
pub const WAL_AUTOCHECKPOINT_MAX_PAGES: u32 = 65_536;

/// Resolve `BRAIN_WAL_AUTOCHECKPOINT` (pages, 1..=65 536) against the
/// envelope's per-target default. Unset/empty → the default.
pub fn resolve_wal_autocheckpoint(default: u32) -> Result<u32, String> {
    let raw = std::env::var("BRAIN_WAL_AUTOCHECKPOINT")
        .unwrap_or_default()
        .trim()
        .to_string();
    if raw.is_empty() {
        return Ok(default);
    }
    let pages: u32 = raw
        .parse()
        .map_err(|_| format!("BRAIN_WAL_AUTOCHECKPOINT='{raw}' is not an integer"))?;
    if (WAL_AUTOCHECKPOINT_MIN_PAGES..=WAL_AUTOCHECKPOINT_MAX_PAGES).contains(&pages) {
        Ok(pages)
    } else {
        Err(format!(
            "BRAIN_WAL_AUTOCHECKPOINT='{raw}' is out of range; must be \
             {WAL_AUTOCHECKPOINT_MIN_PAGES}..={WAL_AUTOCHECKPOINT_MAX_PAGES} pages"
        ))
    }
}

/// Startup validation for both durability overrides: resolves against the
/// active envelope's defaults and refuses the boot on any invalid value.
/// Called from the bootstrap beside `validate_write_posture`.
pub fn validate_durability_env() -> Result<(), String> {
    let envelope =
        crate::capacity::CapacityEnvelope::for_target(crate::capacity::capacity_target());
    resolve_synchronous(envelope.synchronous_mode)?;
    resolve_wal_autocheckpoint(envelope.wal_autocheckpoint_pages)?;
    Ok(())
}

/// the GDPR Art 17/12 DSAR response window (days). How
/// long after a request's `created_at` the erosive-erasure deadline lapses.
/// This is a *commitment the ledger shows*, not an enforced bound — a
/// reminder/notification channel is v2.x, and the ledger TTL is the
/// only automatic bound.
pub const DEFAULT_DSAR_WINDOW_DAYS: i64 = 30;

/// the Art 17 erasure window in seconds.
/// `BRAIN_DSAR_WINDOW_DAYS` overrides the default (same env-resolution pattern
/// as `BRAIN_PROPOSAL_TTL_SECS`).
pub fn dsar_window_secs() -> i64 {
    std::env::var("BRAIN_DSAR_WINDOW_DAYS")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|d| *d > 0)
        .map(|d| d * 86400)
        .unwrap_or(DEFAULT_DSAR_WINDOW_DAYS * 86400)
}

/// the FCR repeat-contact attribution window (days), SQM-style: a contact
/// that recurs within the window of its predecessor counts the predecessor
/// as NOT first-contact-resolved. Documented in `docs/metrics.md`.
pub const DEFAULT_FCR_WINDOW_DAYS: i64 = 7;

/// `BRAIN_FCR_WINDOW_DAYS` overrides the default (same env-resolution
/// pattern as `BRAIN_DSAR_WINDOW_DAYS`).
pub fn fcr_window_days() -> i64 {
    std::env::var("BRAIN_FCR_WINDOW_DAYS")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|d| *d > 0)
        .unwrap_or(DEFAULT_FCR_WINDOW_DAYS)
}

/// integrity-watcher cadence (seconds). Reads
/// `BRAIN_CHAIN_CHECK_SECS`, defaulting to [`DEFAULT_CHAIN_CHECK_SECS`].
pub fn chain_check_secs() -> u64 {
    std::env::var("BRAIN_CHAIN_CHECK_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|s| *s > 0)
        .unwrap_or(DEFAULT_CHAIN_CHECK_SECS)
}

pub const POOL_MAX_SIZE: u32 = 20;
pub const POOL_MIN_IDLE: u32 = 2;
pub const POOL_CONNECTION_TIMEOUT_SECS: u64 = 30;
pub const POOL_MAX_LIFETIME_SECS: u64 = 300;
pub const POOL_IDLE_TIMEOUT_SECS: u64 = 60;

/// mmap budget (MiB) for SQLite memory-mapped I/O. Tuned for the target RSS
/// ceiling: lets SQLite page the DB from disk without loading it all into RSS.
pub const DB_MMAP_SIZE_MIB: i64 = 256;

pub const CONNECTION_WATCHDOG_INTERVAL_SECS: u64 = 30;
pub const CONNECTION_WATCHDOG_THRESHOLD_SECS: u64 = 300;

pub const CORS_DEFAULT_ORIGINS: &str = "http://localhost:3000,http://localhost:8080";
// PATCH joins the allowlist beside the session store: the shell renames a
// chat session with PATCH from the webview, and a browser preflights the
// non-simple method — a default that omits it makes the rename fail in the
// app while the same request answers fine over curl (measured: the e2e's
// rename silently no-oped until this list carried it).
pub const CORS_DEFAULT_METHODS: &str = "GET,POST,PUT,PATCH,DELETE,OPTIONS";
pub const CORS_DEFAULT_HEADERS: &str = "content-type,authorization";
pub const CORS_MAX_AGE_SECS: u64 = 3600;

/// Retrieval profiles. The default keeps the edge budget; the others are
/// opt-in and change the model footprint and rerank behaviour.
pub const PROFILE_EDGE_DEFAULT: &str = "edge-default";
pub const PROFILE_QUALITY_LOCAL: &str = "quality-local";
/// The lightweight English static profile — `minishlab/potion-base-2M`, the
/// smallest/fastest model in the pack (2M params, local, no transformer).
/// Formerly named `multilingual` — that label was wrong: potion-base is an
/// English model (distilled from `BAAI/bge-base-en-v1.5`), not multilingual.
/// `PROFILE_MULTILINGUAL` remains as a deprecated alias so existing configs
/// resolve to the same profile instead of silently falling back to edge-default.
pub const PROFILE_COMPACT: &str = "compact";
#[doc(hidden)]
/// Deprecated alias for the compact profile. The `multilingual` label was
/// wrong: `potion-base-2M` is an English model (distilled from
/// `BAAI/bge-base-en-v1.5`), not multilingual. Kept so existing configs that
/// used `MODEL_PROFILE=multilingual` keep resolving to the same profile.
pub const PROFILE_MULTILINGUAL: &str = "multilingual";
pub const PROFILE_AIR_GAPPED: &str = "air-gapped";
/// The enterprise profile selects the neural tier (bge-m3 via
/// FastEmbed-rs, `--features neural-embed`) when compiled in, else falls back to
/// the static default. See `embed::embedder_for_profile`.
pub const PROFILE_ENTERPRISE: &str = "enterprise";
/// The desktop profile (laptop/AMD-desktop) selects
/// `gte-base-en-v1.5` (768-d) — the light-English neural tier. Same feature
/// gate as enterprise.
pub const PROFILE_DESKTOP: &str = "desktop";

// ── Env-var helpers ──────────────────────────────────────────────────
// Each reads an env var with a fallback to the config constant above.
// Used by main() to wire the documented env vars into the real layers.

/// Comma-separated origins. Reads `CORS_ORIGINS`, falling back to
/// [`CORS_DEFAULT_ORIGINS`]. Safety guard: when the env var is unset, the
/// fallback is loopback-only — non-loopback origins are rejected unless the
/// deployer explicitly sets `CORS_ORIGINS`. This prevents an accidental open
/// CORS policy in production. Dev origins (localhost:3000/8080) are allowed
/// because they are loopback.
///
/// `*` is never a valid CORS origin and is stripped from
/// whatever source the list came from. The layer exact-matches origin strings
/// (see `build_app`), so a literal `*` entry would otherwise silently match
/// nothing — a deployer who writes `CORS_ORIGINS=*` deserves an error, not a
/// config that looks permissive but grants zero cross-origin access.
pub fn cors_origins() -> String {
    let raw = match std::env::var("CORS_ORIGINS") {
        Ok(v) => v,
        Err(_) => {
            // Unset: lock down to loopback-only. The default list contains only
            // loopback origins; any non-loopback entry is stripped.
            CORS_DEFAULT_ORIGINS
                .split(',')
                .filter(|o| is_loopback_origin(o.trim()))
                .collect::<Vec<_>>()
                .join(",")
        }
    };
    sanitize_origins(&raw)
}

/// Trim, drop empties, and reject the literal `*` (never a valid CORS origin).
/// Pure so the no-wildcard guard is unit-testable without mutating env.
fn sanitize_origins(raw: &str) -> String {
    raw.split(',')
        .map(|o| o.trim())
        .filter(|o| !o.is_empty() && *o != "*")
        .collect::<Vec<_>>()
        .join(",")
}

/// True for loopback origins (`http(s)://localhost`, `127.0.0.1`, `[::1]`).
fn is_loopback_origin(origin: &str) -> bool {
    is_loopback_name(authority_host(origin))
}

/// The host in `scheme://host:port/path` or `host:port`, brackets off.
fn authority_host(origin: &str) -> &str {
    let rest = origin.split_once("://").map_or(origin, |(_, rest)| rest);
    let authority = rest.split('/').next().unwrap_or("");
    let (from, end) = authority
        .strip_prefix('[')
        .map_or((authority, ':'), |v6| (v6, ']'));
    from.split(end).next().unwrap_or("")
}

fn is_loopback_name(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Did somebody on this machine send this, or a web page they have open?
///
/// With no token configured, reaching the loopback socket is the whole
/// credential, and a page in the operator's browser reaches it too. Two
/// headers are the browser's to set and not the page's: the `Host` it dialled
/// (a rebound name keeps the attacker's) and the `Origin` it runs at. Both
/// must be local, or one the operator listed in `CORS_ORIGINS`. A program
/// that is not a browser sends no `Origin` and a loopback `Host`.
pub fn is_local_request(uri: &axum::http::Uri, headers: &axum::http::HeaderMap) -> bool {
    use axum::http::header::{HOST, ORIGIN};
    let listed = cors_origins();
    let mut listed = listed.split(',').filter(|o| !o.is_empty());
    let dialled = match (uri.authority(), headers.get(HOST)) {
        (Some(authority), _) => Some(authority.as_str()),
        (None, Some(host)) => match host.to_str() {
            Ok(host) => Some(host),
            Err(_) => return false,
        },
        (None, None) => None,
    };
    let host_ok = dialled.is_none_or(|dialled| {
        let host = authority_host(dialled);
        is_loopback_name(host)
            || listed
                .clone()
                .any(|o| authority_host(o).eq_ignore_ascii_case(host))
    });
    let origin_ok = headers.get(ORIGIN).is_none_or(|origin| {
        origin
            .to_str()
            .is_ok_and(|origin| is_loopback_origin(origin) || listed.any(|o| o == origin))
    });
    host_ok && origin_ok
}

/// Comma-separated methods. Reads `CORS_METHODS`, falls back to
/// [`CORS_DEFAULT_METHODS`].
pub fn cors_methods() -> String {
    std::env::var("CORS_METHODS").unwrap_or_else(|_| CORS_DEFAULT_METHODS.to_string())
}

/// Comma-separated headers. Reads `CORS_HEADERS`, falls back to
/// [`CORS_DEFAULT_HEADERS`].
pub fn cors_headers() -> String {
    std::env::var("CORS_HEADERS").unwrap_or_else(|_| CORS_DEFAULT_HEADERS.to_string())
}

// ── SHUTDOWN_DRAIN_SECS was removed. The original
// implementation wrapped the ENTIRE `axum::serve(...)` future in a timeout,
// capping total server lifetime at 30s — not just the drain phase. This
// caused a 30s crash-loop on systemd deployments. Fixed: the server now runs
// indefinitely until SIGTERM, then axum's built-in drain handles the rest.
// If a request hangs after SIGTERM, systemd's TimeoutStopSec (default 90s)
// is the outer cap.

// ── security constants ──────────────────────────────────

/// When `BIND_HOST` fails to parse as an IP, refuse to bind instead of falling
/// back to `0.0.0.0` (which would expose the server on all interfaces). An
/// operator who genuinely wants LAN exposure sets `BIND_PUBLIC=1` to opt in.
pub const BIND_PUBLIC_OPT_IN: &str = "BIND_PUBLIC";

/// Webhook replay protection: a delivery whose timestamp is further than this
/// many seconds from "now" is rejected (too old = replay risk, too new = clock
/// skew / forged). GitHub sends `X-GitHub-Delivery` + `X-Hub-Signature-256`.
/// This bounds the FRESHNESS window only — replay IDEMPOTENCY is the
/// `webhook_seen` claim table, which is retained by volume (see
/// [`WEBHOOK_SEEN_MAX`]), not by this clock: a captured signed delivery is a
/// `Duplicate` for as long as its claim row survives eviction, not for five
/// minutes.
pub const WEBHOOK_REPLAY_SECS: u64 = 300;

/// Hard cap on the `webhook_seen` replay-claim table. Retention is BY COUNT
/// (oldest-quarter eviction at the cap — the same bounded-cache law the
/// signal-gateway cache follows), NOT by time: time-pruning the table was
/// what let a captured delivery replay as fresh once the window elapsed.
/// The cap sits comfortably above `SIGNAL_MAX_PER_HOUR` (1_000) so the
/// trailing-hour flood count reads a full hour of claims before eviction
/// can trim it.
pub const WEBHOOK_SEEN_MAX: usize = 4096;

/// How many claim rows one eviction pass removes when the table is at the
/// cap (a quarter — small enough to stay bounded under a storm, large
/// enough that eviction is not per-insert churn).
pub const WEBHOOK_SEEN_EVICT: usize = WEBHOOK_SEEN_MAX / 4;

/// The Beacon hot-topic threshold: when a published slug's kb_feedback
/// count first reaches this many deliveries, the rising-repeat `workflow`
/// alert fires (edge-triggered at == threshold).
pub const KB_HOT_TOPIC_THRESHOLD: i64 = 3;

/// The Beacon feedback flood bound: more than this many `kb_feedback` rows in
/// the trailing hour makes the receiver refuse (503) — the synchronous path
/// bypasses the webhook queue cap, so it carries its own bounded-ingest guard.
pub const KB_FEEDBACK_MAX_PER_HOUR: i64 = 500;

/// when `BRAIN_WEBHOOK_TIMESTAMP_REQUIRED=1`, the
/// webhook receiver requires the Standard Webhooks header set
/// (`webhook-id`/`webhook-timestamp`/`webhook-signature`) and verifies the
/// signature over `{id}.{timestamp}.{raw body}` (spec's canonical form), so a
/// sender cannot re-stamp a stale timestamp. Off by default — GitHub sends no
/// such timestamp and keeps its legacy delivery-id idempotency path.
pub fn webhook_timestamp_required() -> bool {
    std::env::var("BRAIN_WEBHOOK_TIMESTAMP_REQUIRED")
        .ok()
        .map(|s| s == "1")
        .unwrap_or(false)
}

/// Hard cap on the verified-webhook ingest queue (rows in `webhook_queue`).
/// Backpressure: once full, new verified deliveries are rejected with 503 until
/// the drain worker catches up. Bounds the blast radius of a webhook storm.
pub const WEBHOOK_QUEUE_MAX: usize = 10_000;

/// Injection-screen policy. `quarantine` (default) ingests flagged chunks but
/// marks them `flagged=1` so they are excluded from recall until reviewed;
/// `reject` preserves the old behavior (HTTP 400 at ingest); `allow` disables
/// the screen entirely (trusted local sources only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InjectionPolicy {
    #[default]
    Quarantine,
    Reject,
    Allow,
}

/// Resolve the injection-screen policy from `INJECTION_POLICY`
/// (quarantine|reject|allow). Unknown/empty → `quarantine`.
pub fn injection_policy() -> InjectionPolicy {
    match std::env::var("INJECTION_POLICY")
        .ok()
        .map(|s| s.trim().to_lowercase())
        .as_deref()
    {
        Some("reject") => InjectionPolicy::Reject,
        Some("allow") => InjectionPolicy::Allow,
        _ => InjectionPolicy::Quarantine,
    }
}

/// The one boot-time visibility seam for `INJECTION_POLICY=allow` — the env
/// var that disables the injection screen entirely. `allow` is a REAL
/// posture (trusted-local-sources deployments run it), so it gets a loud
/// warning + the `/health/db` echo, not a refuse path: the operator must see
/// the screen is off in the boot log and in every health scrape. Called once
/// from the bootstrap (never per-request); the resolved value is the same
/// `injection_policy()` read the ingest paths use, so warn and behavior
/// cannot disagree.
pub fn injection_policy_boot_warning() {
    if injection_policy() == InjectionPolicy::Allow {
        tracing::warn!(
            "INJECTION_POLICY=allow: the injection screen is DISABLED — every ingest is stored unflagged. This is a trusted-local-sources posture; if untrusted content can reach ingest, set INJECTION_POLICY=quarantine (default) or reject."
        );
    }
}

/// The `/health/db` echo value for the resolved injection policy: the wire
/// spelling of [`InjectionPolicy`], matching the env vocabulary.
pub fn injection_policy_echo() -> &'static str {
    match injection_policy() {
        InjectionPolicy::Quarantine => "quarantine",
        InjectionPolicy::Reject => "reject",
        InjectionPolicy::Allow => "allow",
    }
}

// ── layer-2 classifier config ─────────────────────

/// Default reject threshold (score ≥ this → HTTP 400). Conservative: a false
/// positive here costs a legit memory at the boundary, so `reject` sits above
/// `quarantine`.
pub const INJECTION_THRESHOLD_HIGH: f32 = 0.9;
/// Default quarantine threshold (score ≥ this → stored flagged). Deliberately
/// below the reject band so ambiguous scores favor quarantine over a hard
/// reject — the cost of a false quarantine (a legit memory held for review) is
/// lower than a false negative (a plant stored unflagged).
pub const INJECTION_THRESHOLD_LOW: f32 = 0.7;

/// How the layer-2 classifier resolves. `Off` is the
/// explicit `BRAIN_INJECTION_CLASSIFIER=off` opt-out; `Auto` (unset/`on`)
/// loads when the default artifact location resolves; `Path` is the
/// historical explicit model path (back-compat — the env var carried a path
/// before auto-on existed).
#[cfg(feature = "injection-classifier")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClassifierSetting {
    Off,
    Auto,
    Path(String),
}

/// Resolve `BRAIN_INJECTION_CLASSIFIER` per the Pores vocabulary:
/// unset/empty/`on` → [`ClassifierSetting::Auto`]; `off` → the explicit
/// opt-out; any other value is the explicit model path (back-compat).
/// Unknown NON-path values refuse the boot via
/// [`validate_injection_classifier_env`] — a typo must not silently disable
/// layer 2 (the `BRAIN_WRITE_POSTURE` fail-closed pattern).
#[cfg(feature = "injection-classifier")]
pub fn injection_classifier_setting() -> ClassifierSetting {
    match std::env::var("BRAIN_INJECTION_CLASSIFIER")
        .unwrap_or_default()
        .trim()
    {
        "" | "on" | "ON" | "On" => ClassifierSetting::Auto,
        "off" | "OFF" | "Off" => ClassifierSetting::Off,
        p => ClassifierSetting::Path(p.to_string()),
    }
}

/// The default model artifact location probed by
/// [`ClassifierSetting::Auto`]: `<config dir>/models/injection-classifier/`
/// holding `model.onnx` + `tokenizer.json`. Returns `None` unless BOTH files
/// exist — a missing artifact is the silent `absent` posture, never a boot
/// failure (the deterministic blocklist remains the always-on layer).
#[cfg(feature = "injection-classifier")]
pub fn injection_classifier_default_paths() -> Option<(String, String)> {
    let dir = dirs::home_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join(".config/brain-server/models/injection-classifier");
    let model = dir.join("model.onnx");
    let tok = dir.join("tokenizer.json");
    if model.is_file() && tok.is_file() {
        Some((
            model.to_string_lossy().into_owned(),
            tok.to_string_lossy().into_owned(),
        ))
    } else {
        None
    }
}

/// Boot validation: an explicit `BRAIN_INJECTION_CLASSIFIER` PATH
/// value must resolve to an existing file, or the boot REFUSES (fail-closed —
/// the historical behavior logged a lazy load failure and quietly ran
/// layer-1 only). Only compiled under the `injection-classifier` feature;
/// the env vocabulary itself (`on`/`off`) is total.
#[cfg(feature = "injection-classifier")]
pub fn validate_injection_classifier_env() -> Result<(), String> {
    if let ClassifierSetting::Path(p) = injection_classifier_setting()
        && !std::path::Path::new(&p).is_file()
    {
        return Err(format!(
            "BRAIN_INJECTION_CLASSIFIER='{p}' does not resolve to a model file; set an existing .onnx path, 'on' (default artifact location), or 'off'"
        ));
    }
    Ok(())
}

/// Path to the matching BERT `tokenizer.json`. Required (with the model) to
/// enable layer-2.
#[cfg(feature = "injection-classifier")]
pub fn injection_tokenizer_path() -> String {
    std::env::var("BRAIN_INJECTION_TOKENIZER").unwrap_or_default()
}

/// Resolve `BRAIN_INJECTION_THRESHOLD_HIGH` (0..1); unparsable → default.
pub fn injection_threshold_high() -> f32 {
    std::env::var("BRAIN_INJECTION_THRESHOLD_HIGH")
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| *v >= 0.0 && *v <= 1.0)
        .unwrap_or(INJECTION_THRESHOLD_HIGH)
}

/// Resolve `BRAIN_INJECTION_THRESHOLD_LOW` (0..1); unparsable → default.
pub fn injection_threshold_low() -> f32 {
    std::env::var("BRAIN_INJECTION_THRESHOLD_LOW")
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| *v >= 0.0 && *v <= 1.0)
        .unwrap_or(INJECTION_THRESHOLD_LOW)
}

fn parse_threshold_env(name: &str, default: f32) -> Result<f32, String> {
    let raw = std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .unwrap_or_default();
    if raw.is_empty() {
        return Ok(default);
    }
    let v = raw.parse::<f32>().map_err(|_| {
        format!("{name}='{raw}' is not a number in 0..=1 — refusing boot (fail-closed)")
    })?;
    if (0.0..=1.0).contains(&v) {
        Ok(v)
    } else {
        Err(format!(
            "{name}='{raw}' is outside 0..=1 — refusing boot (fail-closed)"
        ))
    }
}

/// Fail-closed boot validation for the injection tripwire thresholds:
/// a typo'd `BRAIN_INJECTION_THRESHOLD_HIGH`
/// used to degrade SILENTLY to the compiled default (`.parse().ok()` +
/// `unwrap_or`), the one env family that failed open while every sibling
/// refused boot. Unset/empty reads the default; a present-but-unparsable
/// or out-of-range value — or high < low, which would invert the
/// reject/quarantine ladder — refuses startup.
pub fn validate_injection_thresholds() -> Result<(), String> {
    let high = parse_threshold_env("BRAIN_INJECTION_THRESHOLD_HIGH", INJECTION_THRESHOLD_HIGH)?;
    let low = parse_threshold_env("BRAIN_INJECTION_THRESHOLD_LOW", INJECTION_THRESHOLD_LOW)?;
    if high < low {
        return Err(format!(
            "BRAIN_INJECTION_THRESHOLD_HIGH ({high}) < BRAIN_INJECTION_THRESHOLD_LOW ({low}) — \
             the reject/quarantine ladder would invert; refusing boot (fail-closed)"
        ));
    }
    Ok(())
}

/// Database file path. Reads `BRAIN_DB_PATH`; falls back to
/// `~/.openclaw/workspace/brain.db`. Delegates to
/// `StorageLayout::detect()?.legacy_db()` so this path and the layout's path
/// are byte-identical (the back-compat invariant locked by
/// `storage_layout::tests::legacy_db_matches_brain_db_path_env_when_set`).
/// The historical default is preserved exactly.
pub fn brain_db_path() -> std::path::PathBuf {
    crate::storage_layout::StorageLayout::detect()
        .map(|l| l.legacy_db())
        .unwrap_or_else(|_| {
            // Defensive: detect() only fails on a non-absolute BRAIN_DATA_ROOT,
            // in which case we fall back to the historical default rather than
            // panic at startup. The bad env var is logged by the caller.
            let home = dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("."));
            home.join(".openclaw/workspace/brain.db")
        })
}

/// directory of the built brain-client web assets
/// `GET /ump/subscribe` SSE broadcast buffer. Bounded —
/// a slow consumer drops missed events (broadcast lag semantics), never
/// blocks the publish path.
pub const UMP_EVENT_BUFFER: usize = 128;

/// directory holding the operator Ed25519 signing key
/// (raw 32-byte seed file, e.g. `operator.key`). `None` → L2 conformance
/// (hash-only integrity); a key present → L3 (records signed + verified).
pub fn ump_key_dir() -> std::path::PathBuf {
    std::env::var("BRAIN_UMP_KEY_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            dirs::home_dir()
                .unwrap_or_else(|| std::path::PathBuf::from("."))
                .join(".config/brain-server/ump")
        })
}

// ── token rotation constants ───────────────────
// The token-store background task stats the file at this cadence and reloads
// on mtime change. The auth check itself is hot-path, so it reads from the
// cached set under a single RwLock — not from disk.
pub const TOKEN_ROTATION_POLL_SECS: u64 = 5;

/// TTL for the `/metrics` audit-chain cache. `/metrics` is scraped
/// frequently (Prometheus default 15s); running a full O(n) chain scan on
/// every scrape wastes CPU. `/audit/verify` stays authoritative (always scans);
/// `/metrics` returns the cached result and refreshes when older than this.
/// 60s = max staleness window for the `brain_audit_chain_ok` gauge.
pub const AUDIT_CHAIN_CACHE_TTL_SECS: u64 = 60;

/// Optional bearer token for authenticated routes. When no token is resolvable,
/// the server runs unauthenticated (loopback-only is still the safe default).
/// When set, mutating/authenticated routes require `Authorization: Bearer <t>`.
///
/// Resolution order (first non-empty wins):
/// 1. `AUTH_TOKEN_FILE` — path to a `0600`-mode file containing the token(s). This
///    is the secret-file convention (à la Docker/K8s `*_FILE`); it keeps the
///    token out of the process/launchd environment and off `launchctl print`.
/// 2. `AUTH_TOKEN` — the raw env var. Kept for back-compat/dev convenience.
///
/// `auth_tokens()` here reads from disk on every call (so it
/// reflects rotation immediately when called directly). The server's hot path
/// uses `auth::TokenStore` which caches this result + reloads on mtime change,
/// audited + fail-safe against file deletion (see `auth.rs`).
pub fn auth_token() -> Option<String> {
    if let Ok(path) = std::env::var("AUTH_TOKEN_FILE") {
        let path = path.trim();
        // The documented 0600 law, enforced on the read path (the valet-relay
        // sibling's shape): a group/world-readable token file is refused, not
        // read — a leaked operator credential must not look like a working
        // configuration. The boot's misconfigured-fatal (below) names the
        // remedy when no env fallback exists.
        //
        // `read_owner_only_token` refuses a SYMLINK and re-checks the mode on
        // the file it actually opened, so a post-boot swap cannot re-admit the
        // credential. `check_secret_permissions` alone used
        // `std::fs::metadata`, which FOLLOWS a link, and validated the path
        // before re-opening it for the read.
        if let Err(e) = crate::secret_file::read_owner_only_token(std::path::Path::new(path)) {
            eprintln!("⚠️ refusing AUTH_TOKEN_FILE {path}: {e} — chmod 600 it");
        } else if let Ok(s) = crate::secret_file::read_owner_only_token(std::path::Path::new(path))
        {
            // Return the multi-token set as a single string; `auth_middleware`
            // splits on whitespace when comparing. Non-empty file => auth on.
            let s = s.trim();
            if !s.is_empty() {
                return Some(s.to_string());
            }
        }
    }
    std::env::var("AUTH_TOKEN")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

/// All accepted tokens from the resolved token source (newline/whitespace
/// separated). Empty when auth is disabled.
pub fn auth_tokens() -> Vec<String> {
    auth_token()
        .map(|s| {
            s.split_whitespace()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// The explicitly-configured token file path (`AUTH_TOKEN_FILE`, if set and
/// non-empty). `None` when auth is env-driven or file-less.
pub fn auth_token_file() -> Option<std::path::PathBuf> {
    std::env::var("AUTH_TOKEN_FILE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from)
}

/// The backup/snapshot passphrase file (`BRAIN_BACKUP_PASSPHRASE_FILE`) —
/// the SAME seam the `brain backup` / `brain restore` CLI reads, so one
/// operator file serves both the manual transport path and the integrity
/// scheduler's sealed snapshots. Owner-only (0600) by the shared secret-file
/// law; read once at scheduler spawn (rotation = restart, disclosed). `None`
/// when unset — the scheduler then runs its integrity check WITHOUT
/// retaining a snapshot, because an unencrypted retained snapshot beside a
/// database that just certified an erasure is a leak, not a recovery asset.
pub fn backup_passphrase() -> Option<Vec<u8>> {
    let path = std::path::PathBuf::from(
        std::env::var("BRAIN_BACKUP_PASSPHRASE_FILE")
            .ok()?
            .trim()
            .to_string(),
    );
    if path.as_os_str().is_empty() {
        return None;
    }
    crate::secret_file::check_secret_permissions(&path).ok()?;
    std::fs::read(&path).ok().filter(|b| !b.is_empty())
}

/// when `AUTH_TOKEN_FILE` is explicitly
/// set but cannot yield tokens (missing, unreadable, or empty) AND no
/// `AUTH_TOKEN` env fallback is configured, the server would otherwise start
/// silently unauthenticated — the wrong failure direction. Returns the fatal
/// message; the server refuses to start. ponytail: with an `AUTH_TOKEN`
/// fallback present the ladder still works (auth stays ON); the no-auth
/// loopback default is unchanged when no file is configured at all.
///
/// A SET-BUT-BLANK source (`AUTH_TOKEN=`, `AUTH_TOKEN_FILE=" "`) is a
/// misconfiguration, not "no auth": it refuses whether or not the other source
/// would hold auth up. An ABSENT source is the one case that reads as unset.
pub fn auth_token_misconfigured() -> Option<String> {
    // A SET-BUT-BLANK source is a misconfiguration, not "no auth". The old
    // filter treated `AUTH_TOKEN_FILE=" "` as unset, so the server booted with
    // authentication silently OFF (audit). Refuse loudly instead.
    //
    // These two branches sit ABOVE `auth_token_file()?` on purpose. That
    // helper reads a blank value as unset: with the branches below it, a
    // blank file source returned before its branch could run, and
    // `AUTH_TOKEN=` was excluded by its own `!raw.is_empty()` guard, so all
    // four blank shapes booted unauthenticated on loopback. They read the
    // RAW variables, here, first.
    if let Ok(raw) = std::env::var("AUTH_TOKEN_FILE")
        && raw.trim().is_empty()
    {
        return Some(
            "AUTH_TOKEN_FILE is set but empty/whitespace — refusing to start with \
             authentication silently disabled. Set a token, or unset it."
                .to_string(),
        );
    }
    if let Ok(raw) = std::env::var("AUTH_TOKEN")
        && raw.trim().is_empty()
    {
        return Some(
            "AUTH_TOKEN is set but empty/whitespace — refusing to start with \
             authentication silently disabled. Set a token, or unset it."
                .to_string(),
        );
    }
    let path = auth_token_file()?;
    let env_fallback = std::env::var("AUTH_TOKEN")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .is_some();
    if env_fallback {
        // the ladder keeps auth ON through any file failure — checked FIRST
        // so the arm below is the no-fallback refusal shape only.
        return None;
    }
    // The BOOT gate uses the SAME reader as the request path (audit: it used
    // symlink-following metadata + a path re-read, so a symlinked token file
    // passed boot and then 401'd every route). A group/world-readable,
    // symlinked, non-regular or unreadable file is the same misconfiguration
    // class as a missing one: refuse with the remedy named.
    match crate::secret_file::read_owner_only_token(&path) {
        Ok(token) if !token.is_empty() => return None,
        Ok(_) => {}
        Err(e) => {
            return Some(format!(
                "AUTH_TOKEN_FILE={} fails the secret-file law ({e}) — chmod 600 it, \
                 replace the symlink, set AUTH_TOKEN, or unset AUTH_TOKEN_FILE.",
                path.display()
            ));
        }
    }
    Some(format!(
        "AUTH_TOKEN_FILE={} is set but missing, unreadable, or empty, and AUTH_TOKEN \
         is unset — refusing to start with authentication disabled. Fix the token file \
         (e.g. `install-service.sh`), set AUTH_TOKEN, or unset AUTH_TOKEN_FILE.",
        path.display()
    ))
}

// ── the agent token source ─────────────────────────────────────────────────
//
// The installer's two-token convention (the plugin reads the SECOND
// whitespace-split line of the server's token file deliberately) becomes a
// resolved, typed source. `auth_tokens()` above stays byte-identical; the
// split lives in `auth_token_sets()` and only the middleware consumes it.

/// The agent token file (`AGENT_TOKEN_FILE`) — the same `*_FILE` secret-file
/// convention as `AUTH_TOKEN_FILE`: one 0600 file holding one bearer string,
/// keeping the agent token out of env dumps and process listings. Boot-time
/// source: the rotation watcher follows the operator token file only, so a
/// swapped agent file takes effect at restart.
pub fn agent_token_file() -> Option<std::path::PathBuf> {
    std::env::var("AGENT_TOKEN_FILE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from)
}

pub fn proof_key_file() -> Option<std::path::PathBuf> {
    std::env::var("BRAIN_PROOF_KEY_FILE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from)
}

fn agent_file_token() -> Option<String> {
    let path = agent_token_file()?;
    // The 0600 law on the agent lane's runtime reader, mirroring the
    // operator lane: boot refuses a world-readable file, and
    // `reload_if_changed` re-reads HERE on mtime advance — a post-boot swap
    // that opens the mode must not re-admit the credential.
    //
    // Same shape as the operator lane: a symlink is refused and the mode is
    // re-checked on the opened file, so the `reload_if_changed` mtime sweep
    // cannot be walked into a different credential.
    crate::secret_file::read_owner_only_token(&path)
        .map_err(|e| {
            eprintln!(
                "⚠️ refusing AGENT_TOKEN_FILE {}: {e} — chmod 600 it",
                path.display()
            );
        })
        .ok()
        .filter(|s| !s.is_empty())
}

/// Boot validation for the agent source, mirroring
/// [`auth_token_misconfigured`]: a configured `AGENT_TOKEN_FILE` must be
/// owner-only (0600/0400 — a leaked agent credential refuses the boot) AND
/// readable AND non-empty. Returns the fatal message; the server refuses to
/// start.
pub fn agent_token_misconfigured() -> Option<String> {
    let path = agent_token_file()?;
    // The law check runs only when the file EXISTS — a missing file is the
    // "missing" misconfiguration below, and a world-readable one must be
    // NAMED as the law failure it is (the runtime reader now refuses it,
    // which would otherwise reach that arm disguised as empty).
    if path.exists()
        && let Err(e) = crate::secret_file::check_secret_permissions(&path)
    {
        return Some(format!(
            "AGENT_TOKEN_FILE={} — {e}; refusing to start with a leaked agent credential \
             on disk. `chmod 600` the file or unset AGENT_TOKEN_FILE.",
            path.display()
        ));
    }
    if agent_file_token().is_none() {
        return Some(format!(
            "AGENT_TOKEN_FILE={} is set but missing, unreadable, or empty — fix the file \
             or unset AGENT_TOKEN_FILE.",
            path.display()
        ));
    }
    None
}

/// The resolved token sets: `(operators, agent)`.
///
/// - `AGENT_TOKEN_FILE` set → the agent token comes from that file and the
///   operator set is the ENTIRE `AUTH_TOKEN_FILE`/`AUTH_TOKEN` content (no
///   line semantics applied — the two sources never fight).
/// - Otherwise, when the source is the token FILE, its SECOND
///   whitespace-separated token is the agent's (the plugin's two-token
///   convention); line one and any remaining tokens stay operator.
/// - `AUTH_TOKEN` env content keeps today's all-operator semantics
///   byte-identical — the env carries no line contract.
///
/// A duplicated token (line 2 == line 1) resolves to both sets; the
/// middleware checks the operator set FIRST, so the operator posture wins —
/// the agent principal can never widen by collision.
pub fn auth_token_sets() -> (Vec<String>, Option<String>) {
    if let Some(agent) = agent_file_token() {
        // The agent token MUST NOT be in the operator set. The installer
        // writes the agent token as a line of AUTH_TOKEN_FILE, and the
        // middleware checks operators FIRST with no Principal — so returning
        // the whole file here made the agent bearer a superuser (audit).
        let operators = auth_tokens()
            .into_iter()
            .filter(|t| t != &agent)
            .collect::<Vec<_>>();
        return (operators, Some(agent));
    }
    let file_source = std::env::var("AUTH_TOKEN_FILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .and_then(|_| auth_token());
    match file_source {
        Some(content) => {
            let mut tokens: Vec<String> = content
                .split_whitespace()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .collect();
            if tokens.len() >= 2 {
                let agent = Some(tokens.remove(1));
                return (tokens, agent);
            }
            (tokens, None)
        }
        None => (auth_tokens(), None),
    }
}

/// Whether per-domain database isolation is active. When false (default),
/// every domain resolves to the shared global DB (legacy single-DB back-compat).
/// When true, non-`global` domains get their own `brain-<domain>.db` file.
pub fn multi_db() -> bool {
    std::env::var("BRAIN_MULTI_DB")
        .map(|v| {
            matches!(
                v.trim().to_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

/// the per-domain DB registration cap.
/// `BRAIN_MAX_DOMAIN_DBS` overrides [`MAX_DOMAIN_DBS`]; unparsable → default.
pub fn max_domain_dbs() -> usize {
    std::env::var("BRAIN_MAX_DOMAIN_DBS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(MAX_DOMAIN_DBS)
}

/// The GDL case machine's cumulative token ceiling:
/// `BRAIN_GDL_CASE_TOKEN_BUDGET`, else the measured
/// [`GDL_CASE_TOKEN_BUDGET_DEFAULT`]. Unparsable falls back to the default.
pub fn gdl_case_token_budget() -> Option<u64> {
    std::env::var("BRAIN_GDL_CASE_TOKEN_BUDGET")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .or(GDL_CASE_TOKEN_BUDGET_DEFAULT)
}

/// The measured default. THE PILOT'S NAMED ACT (2026-10-29, preregistered
/// in the private repo's `plans/loop-learning/PILOT_EVIDENCE_2026-10-29.md`
/// BEFORE the first live run): the basis moved from loopback accounting to
/// the LIVE provider population — the pilot's 19 inputs (12 structural
/// seeds + the 7-case gold pack) through the real `afm-stdio` bridge, whose
/// per-case total-usage p99 measured 3,987 tokens (every case advanced past
/// a first-attempt intake and terminated at the triage escalation; a
/// RESOLVING case costs more — the default is the measured floor of the
/// observed population, and the operator override remains the seam until a
/// tier re-measure completes cases). The construction is unchanged from
/// F12b: p99 × the bounded retry ladder (`MAX_PHASE_ATTEMPTS = 3`);
/// 11,961 = 3,987 × 3. The loopback pin
/// (`gdl_eval::tests::the_default_case_budget_is_the_measured_p99`) is
/// re-based as the FLOOR: it still re-derives the loopback population each
/// run (the drift alarm for the harness scale), and holds the shipped
/// default above 3 × the loopback p99 — the live basis is named here.
pub const GDL_CASE_TOKEN_BUDGET_DEFAULT: Option<u64> = Some(3 * 3_987);

/// The policy-pack bindings (GOVPACK-1, K-31): the packs whose activation
/// the pack gate guards, each with the anchor ids it requires.
/// `BRAIN_POLICY_PACK_REQUIRED_ANCHORS` carries JSON of the shape
/// `[{"pack":"gov.education","anchors":["PH-DEPED-DO-003-2026", …]}]`.
///
/// `None` when the knob is unset — and None when it is SET BUT UNPARSABLE,
/// after a WARN naming the parse failure: the knob must never silently
/// half-apply (a half-parsed binding list is either a gate with fewer
/// bindings than the operator wrote, or an allow-all the operator never
/// configured — both are the silent-degrade shape this law exists to kill).
/// The boot path does NOT read this knob; its only consumer is the pack
/// gate (`brain policy-anchor gate`), so an unparsable value never breaks
/// an existing deployment — the gate refuses, naming the knob.
pub fn policy_pack_required_anchors() -> Option<Vec<(String, Vec<String>)>> {
    let Ok(raw) = std::env::var("BRAIN_POLICY_PACK_REQUIRED_ANCHORS") else {
        return None;
    };
    match parse_required_anchors(&raw) {
        Ok(bindings) => Some(bindings),
        Err(e) => {
            tracing::warn!(
                "BRAIN_POLICY_PACK_REQUIRED_ANCHORS is not parsable and is IGNORED in full: {e} \
                 — the knob never half-applies; fix the JSON or unset it (the pack gate \
                 refuses while it is broken)"
            );
            None
        }
    }
}

/// The pure parser behind [`policy_pack_required_anchors`] (unit-drivable
/// without touching process env — a process-global env mutation in a
/// parallel suite is a known flake class). Duplicate pack ids refuse (a
/// knob that names a pack twice contradicts itself); an empty `anchors`
/// array is kept as written — the gate renders it as the no-bindings
/// refusal, fail-closed.
pub fn parse_required_anchors(raw: &str) -> Result<Vec<(String, Vec<String>)>, String> {
    let value: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("not valid JSON: {e}"))?;
    let arr = value
        .as_array()
        .ok_or("the knob is a JSON array of {\"pack\":…,\"anchors\":[…]} objects")?;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for item in arr {
        let obj = item
            .as_object()
            .ok_or("each binding is an object with a pack id and an anchors array")?;
        let pack = obj
            .get("pack")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or("each binding carries a non-empty string pack id")?;
        let anchors = obj
            .get("anchors")
            .and_then(|v| v.as_array())
            .ok_or("each binding carries an anchors array")?;
        let mut ids = Vec::new();
        for a in anchors {
            let s = a
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or("each anchor id is a non-empty string")?;
            ids.push(s.to_string());
        }
        if !seen.insert(pack.to_string()) {
            return Err(format!(
                "pack '{pack}' is bound twice — the knob contradicts itself"
            ));
        }
        out.push((pack.to_string(), ids));
    }
    Ok(out)
}

/// whether the opt-in `/suggest` routes are live. Defaults
/// to `true` (the feature ships on); set `BRAIN_SUGGEST_ENABLED=false` to
/// disable the surface entirely — the routes then return `501 Not Implemented`.
/// This is the roadmap's "otherwise the feature is removed" kill switch: an
/// operator who measures an unacceptable false-positive rate can disable
/// `/suggest` without a rebuild.
pub fn brain_suggest_enabled() -> bool {
    !matches!(
        std::env::var("BRAIN_SUGGEST_ENABLED")
            .map(|v| v.trim().to_lowercase())
            .unwrap_or_default()
            .as_str(),
        "0" | "false" | "no" | "off"
    )
}

/// whether the complexity-gated graph rescue is live.
/// Defaults to `true` (the feature ships on); set `BRAIN_GRAPH_RESCUE_ENABLED
/// =false` to restore exact pre-graph-rescue abstention behavior (a `ClarifyQuery`
/// query always returns the empty `low_confidence` envelope). Same pattern as
/// [`brain_suggest_enabled`]: an operator who measures an unacceptable
/// rescue-latency cost can disable it without a rebuild.
pub fn brain_graph_rescue_enabled() -> bool {
    !matches!(
        std::env::var("BRAIN_GRAPH_RESCUE_ENABLED")
            .map(|v| v.trim().to_lowercase())
            .unwrap_or_default()
            .as_str(),
        "0" | "false" | "no" | "off"
    )
}

/// whether the graph-PPR retriever is a DEFAULT recall leg (the "olderData"
/// cross-topic hop that links e.g. VMware↔VxRail↔vSAN↔storage↔fabric in one
/// multi-hop walk). Defaults to `true` — the third PPR leg ships on so callers
/// get the connected, best-possible recall without opting in. Set
/// `BRAIN_RECALL_GRAPH_ENABLED=false` to restore the exact two-retriever
/// (vector + FTS) default. Same kill-switch pattern as
/// [`brain_graph_rescue_enabled`]/[`brain_recall_routing_enabled`].
pub fn brain_recall_graph_enabled() -> bool {
    !matches!(
        std::env::var("BRAIN_RECALL_GRAPH_ENABLED")
            .map(|v| v.trim().to_lowercase())
            .unwrap_or_default()
            .as_str(),
        "0" | "false" | "no" | "off"
    )
}

/// whether automatic retrieval routing is live. Defaults to
/// `true` (the fix ships on); set `BRAIN_RECALL_ROUTING_ENABLED=false` to
/// restore the exact legacy shim behavior (recall searches the `global`
/// pool only, no centroid routing). Same kill-switch pattern as
/// [`brain_suggest_enabled`]/[`brain_graph_rescue_enabled`]: an operator who
/// measures a routing regression can disable it without a rebuild.
pub fn brain_recall_routing_enabled() -> bool {
    !matches!(
        std::env::var("BRAIN_RECALL_ROUTING_ENABLED")
            .map(|v| v.trim().to_lowercase())
            .unwrap_or_default()
            .as_str(),
        "0" | "false" | "no" | "off"
    )
}

// ── OpenTelemetry export ─────────────────────────

/// Whether OTLP trace export is live. Kill-switch semantics: on a build
/// compiled with `--features otel`, unset means ENABLED (the exporter is
/// installed and exports to [`otel_endpoint`]); values `0|false|no|off`
/// disable it at runtime without a rebuild. On builds without the feature
/// nothing is compiled in, so no export happens regardless.
/// Read at startup only. Same kill-switch pattern as [`brain_suggest_enabled`].
pub fn otel_enabled() -> bool {
    !matches!(
        std::env::var("BRAIN_OTEL_ENABLED")
            .map(|v| v.trim().to_lowercase())
            .unwrap_or_default()
            .as_str(),
        "0" | "false" | "no" | "off"
    )
}

/// The OTLP/HTTP endpoint spans are exported to. Defaults to the standard
/// collector HTTP path `http://127.0.0.1:4318/v1/traces`. Override with
/// `BRAIN_OTEL_ENDPOINT` (e.g. a self-hosted collector or a gateway like
/// `http://collector:4318/v1/traces`). Read at startup only.
pub fn otel_endpoint() -> String {
    std::env::var("BRAIN_OTEL_ENDPOINT")
        .unwrap_or_else(|_| "http://127.0.0.1:4318/v1/traces".to_string())
}

// ── per-kind retention ─────────────────────────────

/// Default retention (days) per `memory_kind` — the policy truth lives in
/// `brain-engine-sdk` so engines read the same table; env overrides below
/// layer on top of it.
pub use brain_engine_sdk::policy::DEFAULT_RETENTION_KIND_DAYS;

/// Whether per-kind retention is live. Defaults to `true`; set
/// `BRAIN_RETENTION_ENABLED=false` to restore exact legacy behavior (only
/// per-chunk `expires_at` governs decay). Same kill-switch pattern as
/// [`brain_suggest_enabled`].
pub fn brain_retention_enabled() -> bool {
    !matches!(
        std::env::var("BRAIN_RETENTION_ENABLED")
            .map(|v| v.trim().to_lowercase())
            .unwrap_or_default()
            .as_str(),
        "0" | "false" | "no" | "off"
    )
}

/// THE NEAR-MISS CONTRAST (round 20 S3, the DISCERN adoption's conditional
/// mechanism): `BRAIN_RECALL_NEARMISS=1` enables the recall seam's near-miss
/// route — a query that names an entity the store provably never stored
/// routes to the clarify-or-abstain vocabulary instead of committing a
/// confusable neighbor's chunk. OFF AT REST (the default is the exact
/// pre-S3 behavior; no default moves without witnesses — December S0 owns
/// any default). Read per call, the kill-switch pattern.
pub fn recall_nearmiss_enabled() -> bool {
    std::env::var("BRAIN_RECALL_NEARMISS")
        .map(|v| v.trim().to_lowercase())
        .map(|v| v == "1" || v == "true")
        .unwrap_or(false)
}

/// Resolve the effective per-kind retention (days) from the env override
/// `BRAIN_RETENTION_KIND_DAYS` (a JSON map like `{"fact":365,"episodic":30}`)
/// merged over the defaults. Keys unknown to the defaults are accepted so an
/// operator can govern a future kind. Invalid JSON or a non-integer value
/// degrades to the default for that key (never panics at the trust boundary).
pub fn retention_kind_days() -> std::collections::BTreeMap<String, i64> {
    let mut map: std::collections::BTreeMap<String, i64> = DEFAULT_RETENTION_KIND_DAYS
        .iter()
        .map(|(k, v)| (k.to_string(), *v))
        .collect();
    if let Ok(raw) = std::env::var("BRAIN_RETENTION_KIND_DAYS")
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(obj) = v.as_object()
    {
        for (k, val) in obj {
            if let Some(days) = val.as_i64() {
                map.insert(k.to_string(), days);
            }
        }
    }
    map
}

/// minimum chunk count for a domain to keep a routing centroid.
/// Defaults to 1 (a 1-vector centroid is exact for that vector, so nothing is
/// suppressed). A domain below this floor gets its centroid deleted so `route()`
/// stops sending traffic to a near-empty bucket. `ponytail:` corpus-tuned, not
/// learned — an operator who measures weak routing on sub-N domains raises it.
pub fn brain_domain_min_count() -> i64 {
    std::env::var("DOMAIN_MIN_COUNT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(1)
        .max(1)
}

/// only trust `X-Forwarded-For` when the operator has
/// explicitly told us we're behind a reversing proxy that sets it (and that
/// the proxy overwrites any client-supplied value). Default `false` — direct
/// connections use the socket address, defeating the per-request IP-spoofing
/// attack that evades the limiter and grows its HashMap unboundedly.
pub fn brain_trust_proxy() -> bool {
    matches!(
        std::env::var("BRAIN_TRUST_PROXY")
            .map(|v| v.trim().to_lowercase())
            .unwrap_or_default()
            .as_str(),
        "1" | "true" | "yes" | "on"
    )
}

// ── read-event audit + DSAR ─────────────────────────

/// Whether read events (`/recall`, `/search`, `/get`, `/multi-get`) are
/// appended to the audit hash chain. `BRAIN_AUDIT_READ_EVENTS` explicit value
/// wins; when unset the default follows the posture: **on in JWT mode** (the
/// enterprise posture — "default on for JWT"), **off for loopback/
/// opaque personal use** (noise + the personal-use contract). Read events are
/// hash-only (chunk id + scores + decision; never content) and never change
/// the primary action — best-effort by construction.
///
/// the unset case is now domain-aware — a bound
/// profile's `audit_level` decides before the JWT/loopback default does (see
/// `profile::audit_read_events_for`). This fn stays for the unbound surfaces
/// (`/search`, `/get`, `/multi-get`) and as the layer under the profile.
pub fn audit_read_events(principal_is_jwt: bool) -> bool {
    audit_read_events_explicit().unwrap_or(principal_is_jwt)
}

/// the explicit `BRAIN_AUDIT_READ_EVENTS` override as a
/// tri-state (`None` = unset, deployer left the decision to the posture /
/// the bound profile). Extracted so the recall path can layer
/// env → profile → default without re-reading the env string twice.
pub fn audit_read_events_explicit() -> Option<bool> {
    match std::env::var("BRAIN_AUDIT_READ_EVENTS")
        .map(|v| v.trim().to_lowercase())
        .ok()
        .as_deref()
    {
        Some("on" | "true" | "1" | "yes") => Some(true),
        Some("off" | "false" | "0" | "no") => Some(false),
        _ => None,
    }
}

/// Sampling rate for read events (0.0..=1.0, default 1.0 = all). A sampled-out
/// read event is simply not recorded (no trace). Bounded below 1.0 so an
/// operator can cut the noise on a busy multi-tenant server.
pub fn audit_read_sample_rate() -> f64 {
    std::env::var("BRAIN_AUDIT_READ_SAMPLE_RATE")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(1.0_f64)
        .clamp(0.0, 1.0)
}

/// Read-event / audit retention window in days. Unset = keep forever (the
/// personal-use contract). When set (deployers: ≥180 per AI Act Art 26(6)),
/// rows older than the window are pruned on read-event writes and the chain
/// re-anchored to the oldest survivor. Never runs when unset.
pub fn audit_read_retention_days() -> Option<u32> {
    std::env::var("BRAIN_AUDIT_RETENTION_DAYS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .filter(|d| *d > 0)
}

/// DSAR ledger retention window in days. Completed `dsar_requests` rows keep
/// only the bundle hash + certificate after the purge; rows
/// older than this window are deleted on the read-event prune cadence. Default
/// 30; the GDPR needs the erasure record, not the bundle bytes forever.
pub fn dsar_ledger_retention_days() -> u32 {
    std::env::var("BRAIN_DSAR_LEDGER_DAYS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .filter(|d| *d > 0)
        .unwrap_or(30)
}

/// Optional Art 19 onward-notification webhook. When set, a completed DSAR
/// purge POSTs `{subject, certified_at, certificate_id}` to this URL, HMAC-
/// signed with [`dsar_webhook_secret`]. Fail-soft: a webhook failure never
/// rolls back the purge.
pub fn dsar_webhook_url() -> Option<String> {
    std::env::var("BRAIN_DSAR_WEBHOOK_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// HMAC secret for the DSAR webhook signature (`X-Brain-Signature-256`).
/// Required whenever `BRAIN_DSAR_WEBHOOK_URL` is set (the DSAR
/// path has no unsigned opt-out — see [`require_webhook_signing`] +
/// [`webhook_boot_guard`]); the boot refuses a URL without a secret.
pub fn dsar_webhook_secret() -> Option<String> {
    std::env::var("BRAIN_DSAR_WEBHOOK_SECRET")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Outbound webhook signing posture.
/// `BRAIN_REQUIRE_WEBHOOK_SIGNING` — unset/empty/`1` = REQUIRED (the
/// default whenever a sink is configured); explicit `0` = unsigned
/// admitted with a loud boot warn + `/ready` `webhook_signing:off` + every
/// unsigned payload carrying `signed:false`. Any other value refuses the
/// boot (fail-closed parse, the `BRAIN_WRITE_POSTURE` pattern). NOTE: the
/// DSAR/Art-19 path ignores the opt-out — [`webhook_boot_guard`] refuses a
/// DSAR URL without a secret unconditionally.
pub fn require_webhook_signing() -> Result<bool, String> {
    match std::env::var("BRAIN_REQUIRE_WEBHOOK_SIGNING")
        .unwrap_or_default()
        .trim()
    {
        "" | "1" => Ok(true),
        "0" => Ok(false),
        other => Err(format!(
            "BRAIN_REQUIRE_WEBHOOK_SIGNING='{other}' is invalid; must be 1, 0, or unset"
        )),
    }
}

/// The pure boot decision for outbound webhook
/// signing. Inputs are presence-bits (URL set? secret set?) plus the
/// parsed REQUIRE flag — no env reads, so unit tests pin it without
/// touching the process environment. Returns the `/ready`-surfaced
/// posture on success, or the fatal boot-refusal message:
/// * DSAR URL without secret → ALWAYS refused (no opt-out: an Art-19
///   onward-notice the receiver cannot authenticate is a forgery
///   primitive, not a notification).
/// * alert URL without secret + REQUIRE → refused (fail-closed default).
/// * alert URL without secret + explicit `=0` → admitted UNSIGNED (loud
///   warn at the call site, `/ready` `webhook_signing:off`, payloads
///   carry `signed:false`).
/// * no URL set → admitted, signing posture `on` (nothing unsigned can
///   be sent; the flag is moot until a sink exists).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebhookSigningPosture {
    /// Every configured sink sends signed (or no sink is configured).
    On,
    /// Alert sink explicitly admitted unsigned (`=0`); DSAR still refused
    /// without a secret (the `Err` arm) — `On`/`Off` never coexists with
    /// an unsigned DSAR send.
    Off,
}

impl WebhookSigningPosture {
    pub fn as_ready_str(self) -> &'static str {
        match self {
            WebhookSigningPosture::On => "on",
            WebhookSigningPosture::Off => "off",
        }
    }
}

/// Whether a configured sink URL is refused for TRANSPORT: anything that is
/// not `https://` puts a signed, subject-bearing payload (an alert, an Art-19
/// DSAR notification) on the wire in cleartext. Pure over the URL string so the
/// boot guard and the send path can consult one rule.
///
/// `https://` is the ONLY admitted scheme. There is no opt-out: a cleartext
/// sink for a payload that names a data subject is not a posture an operator
/// can pick in an env var, it is a leak with a switch.
pub fn sink_scheme_refused(url: Option<&str>) -> bool {
    url.is_some_and(|u| !u.trim().to_ascii_lowercase().starts_with("https://"))
}

/// The refusal text for a cleartext sink. Fixed string, same reason as the
/// client's base refusal: a caller may match it, and a URL does not belong in
/// an error that will be logged.
pub const SINK_SCHEME_REFUSED: &str = "a webhook sink URL must be https:// — this sink carries signed, subject-bearing \
     payloads, and cleartext would put them on the wire in the open. There is no \
     opt-out; unset the sink or point it at an https endpoint";

pub fn webhook_boot_guard(
    alert_url: bool,
    alert_secret: bool,
    dsar_url: bool,
    dsar_secret: bool,
    require: bool,
) -> Result<WebhookSigningPosture, String> {
    // Transport first: a cleartext sink refuses whatever its signing posture,
    // because an unsigned send over https and a SIGNED send over http are the
    // same leak with different paperwork. The URLs are read from the live env
    // here on purpose — the guard already takes presence bits, and a caller
    // that had to resolve the URL string itself would be free to pass `false`.
    if sink_scheme_refused(alert_webhook_url().as_deref())
        || sink_scheme_refused(dsar_webhook_url().as_deref())
    {
        return Err(SINK_SCHEME_REFUSED.to_string());
    }
    if dsar_url && !dsar_secret {
        return Err(
            "BRAIN_DSAR_WEBHOOK_URL is set but BRAIN_DSAR_WEBHOOK_SECRET is not — \
             DSAR Art-19 notifications REQUIRE signing (no unsigned opt-out); \
             set the secret or unset the URL"
                .to_string(),
        );
    }
    if alert_url && !alert_secret {
        if require {
            return Err(
                "BRAIN_ALERT_WEBHOOK_URL is set but BRAIN_ALERT_WEBHOOK_SECRET is not — \
                 alert webhook payloads REQUIRE signing by default; set the secret or \
                 explicitly admit unsigned sends with BRAIN_REQUIRE_WEBHOOK_SIGNING=0"
                    .to_string(),
            );
        }
        return Ok(WebhookSigningPosture::Off);
    }
    Ok(WebhookSigningPosture::On)
}

/// The DSAR send-path refusal. Pure over presence
/// bits so both the boot guard AND the sender consult it: a DSAR URL
/// without a secret refuses the SEND (not just the boot) — there is no
/// unsigned opt-out on the Art-19 path, whatever
/// `BRAIN_REQUIRE_WEBHOOK_SIGNING` says.
pub fn dsar_unsigned_send_refused(url_set: bool, secret_set: bool) -> bool {
    url_set && !secret_set
}

/// Resolve the `/ready`-surfaced signing posture
/// from the LIVE environment through the same guard the boot enforces —
/// what the operator sees on `/ready` is what the boot admitted. A parse
/// failure reads as REQUIRED (fail-closed); a guard failure reads as
/// `On` (the boot would have refused, so `/ready` never serves — the
/// strict posture is the only honest fallback).
pub fn current_webhook_signing_posture() -> WebhookSigningPosture {
    let require = require_webhook_signing().unwrap_or(true);
    webhook_boot_guard(
        alert_webhook_url().is_some(),
        alert_webhook_secret().is_some(),
        dsar_webhook_url().is_some(),
        dsar_webhook_secret().is_some(),
        require,
    )
    .unwrap_or(WebhookSigningPosture::On)
}

/// Default SSE/event-stream re-auth interval (seconds). A revoked principal's
/// open stream is killed at most this long after revocation (bounded-kill,
/// not instant-kill — documented in THREAT_MODEL §5b).
pub const DEFAULT_SSE_REAUTH_SECS: u64 = 30;
/// Hard ceiling: a larger interval would silently unbound the kill (an
/// operator typo of `86400` must refuse the boot, not admit a day-long
/// revoked stream).
pub const MAX_SSE_REAUTH_SECS: u64 = 3600;

/// Heartbeat re-auth cadence for SSE/event streams
/// (`BRAIN_SSE_REAUTH_SECS`). Unset/empty = 30s default; `0` = admission-
/// only (the pre-.86 ceiling, explicitly opted into); 1–3600 = that many
/// seconds. Anything else (junk, negative, >3600) refuses the boot — a
/// typo must not silently unbound the kill.
pub fn sse_reauth_secs() -> Result<u64, String> {
    let raw = std::env::var("BRAIN_SSE_REAUTH_SECS").unwrap_or_default();
    let t = raw.trim();
    if t.is_empty() {
        return Ok(DEFAULT_SSE_REAUTH_SECS);
    }
    match t.parse::<i64>() {
        Ok(n) if n >= 0 && (n as u64) <= MAX_SSE_REAUTH_SECS => Ok(n as u64),
        _ => Err(format!(
            "BRAIN_SSE_REAUTH_SECS='{raw}' is invalid; must be 0 (admission-only) or 1–{MAX_SSE_REAUTH_SECS}"
        )),
    }
}

/// The controller name for the Art 30 register (`GET /art30`). Defaults to
/// "brain-server operator". `BRAIN_CONTROLLER_NAME` is an operator-facing,
/// non-secret label — it must not hold PII or anything sensitive.
pub fn controller_name() -> String {
    std::env::var("BRAIN_CONTROLLER_NAME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "brain-server operator".to_string())
}

/// the named **Data Protection Officer** contact.
/// A non-secret, operator-facing label (name/role/duty-officer email) surfaced
/// on `/health` + the public privacy notice so a data-subject/breach event has
/// a named channel. `None` when unset — the posture degrades to "no named
/// contact" rather than inventing one (the operator fills `BRAIN_DPO_CONTACT`).
pub fn dpo_contact() -> Option<String> {
    std::env::var("BRAIN_DPO_CONTACT")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Active retrieval profile. Reads `MODEL_PROFILE`; falls back to
/// `edge-default`. Unknown values fall back to `edge-default`.
pub fn model_profile() -> &'static str {
    match std::env::var("MODEL_PROFILE")
        .ok()
        .as_deref()
        .map(str::trim)
        .map(str::to_lowercase)
        .as_deref()
    {
        Some(PROFILE_QUALITY_LOCAL) => PROFILE_QUALITY_LOCAL,
        Some(PROFILE_COMPACT) | Some(PROFILE_MULTILINGUAL) => PROFILE_COMPACT,
        Some(PROFILE_AIR_GAPPED) => PROFILE_AIR_GAPPED,
        Some(PROFILE_ENTERPRISE) => PROFILE_ENTERPRISE,
        Some(PROFILE_DESKTOP) => PROFILE_DESKTOP,
        _ => PROFILE_EDGE_DEFAULT,
    }
}

/// Resolve the AFM bridge executable (`brain-afm`, the Apple-FoundationModels
/// child that serves chat turns). Default: the binary beside the RUNNING
/// kernel — in the shipped bundle both live in `Contents/MacOS/`, and in a
/// dev tree `BRAIN_AFM_BRIDGE` names it explicitly. `None` (absent file)
/// is a POSTURE, not an error: the chat route answers with a named refusal
/// and every other surface of the server is unaffected.
pub fn afm_bridge_path() -> Option<std::path::PathBuf> {
    let candidates = afm_bridge_candidates(
        std::env::var("BRAIN_AFM_BRIDGE").ok().as_deref(),
        std::env::current_exe().ok().as_deref(),
    )?;
    // The first candidate on disk wins; with none, the FIRST is still
    // answered, so a missing bridge names the path the caller expected
    // (the callers check `is_file` themselves). The list is never empty.
    candidates
        .iter()
        .find(|path| path.is_file())
        .or_else(|| candidates.first())
        .cloned()
}

/// The pure half of [`afm_bridge_path`], so each location is testable
/// without an env or a filesystem. In order: the explicit knob; `brain-afm`
/// beside the running executable (the Tools pkg, the Linux tarball,
/// `scripts/install-service.sh`); then the App Store edition's WRAPPED
/// helper — `Contents/Helpers/brain-afm.app/Contents/MacOS/brain-afm`
/// beside the kernel's own `Contents/MacOS/`. The helper exists because the
/// private-cloud-compute key needs a provisioning profile of its own, and
/// only an app bundle can hold one (a bare executable claiming the key is
/// killed at launch, measured 2026-12-15).
pub fn afm_bridge_candidates(
    explicit: Option<&str>,
    exe: Option<&std::path::Path>,
) -> Option<Vec<std::path::PathBuf>> {
    let trimmed = explicit.map(str::trim).unwrap_or("");
    if !trimmed.is_empty() {
        return Some(vec![std::path::PathBuf::from(trimmed)]);
    }
    let exe = exe?;
    let beside = exe.parent().map(|dir| dir.join("brain-afm"))?;
    let mut candidates = vec![beside];
    // The wrapped location is only meaningful for an absolute path inside
    // `<app>.app/Contents/MacOS/` — a relative argv[0] must not invent one.
    if exe.is_absolute()
        && let Some(contents) = exe.parent().and_then(std::path::Path::parent)
        && contents.file_name().is_some_and(|name| name == "Contents")
        && contents
            .parent()
            .and_then(std::path::Path::extension)
            .is_some_and(|ext| ext == "app")
    {
        candidates.push(
            contents
                .join("Helpers")
                .join("brain-afm.app")
                .join("Contents")
                .join("MacOS")
                .join("brain-afm"),
        );
    }
    Some(candidates)
}

/// The env knob that names gjc explicitly (rp8-replan W6).
pub const GJC_PATH_ENV: &str = "BRAIN_GJC_PATH";

/// gjc, the governed second body (rp8-replan W6): `BRAIN_GJC_PATH` when set
/// and non-empty, else `gjc` beside the running executable (the
/// `afm_bridge_path` pattern: the Tools pkg, the Linux tarball and
/// `scripts/install-service.sh` all land it there). A relative
/// `BRAIN_GJC_PATH` is refused by name (it would resolve against the
/// kernel's cwd), and so is an unreadable executable path. The caller
/// checks the file exists; a missing gjc is a named refusal at the
/// executor, never a crash.
pub fn gjc_path() -> Result<std::path::PathBuf, String> {
    gjc_path_from(
        std::env::var(GJC_PATH_ENV).ok().as_deref(),
        std::env::current_exe().ok().as_deref(),
    )
}

/// The pure half of [`gjc_path`], so every arm is testable without env.
pub fn gjc_path_from(
    explicit: Option<&str>,
    exe: Option<&std::path::Path>,
) -> Result<std::path::PathBuf, String> {
    if let Some(explicit) = explicit {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let path = std::path::PathBuf::from(trimmed);
            if !path.is_absolute() {
                return Err(format!(
                    "{GJC_PATH_ENV} must be an absolute path (a relative path resolves against the kernel's working directory)"
                ));
            }
            return Ok(path);
        }
    }
    exe.and_then(|exe| exe.parent())
        .map(|dir| dir.join("gjc"))
        .ok_or_else(|| {
            format!("no gjc path ({GJC_PATH_ENV} is unset and brain's own path is unreadable)")
        })
}

/// The Tier-2 document converter path (`BRAIN_DOCLING_PATH`, IMPROVE04 S4) —
/// the operator-configured seam for the ocr/docling tier of
/// `POST /ingest/document`. Strictly operator-configured (unlike
/// `afm_bridge_path`, there is NO exe-sibling default: Docling is a Python
/// tool that never ships beside the kernel), and `None` (unset/empty) is a
/// POSTURE, not an error: the Tier-2 variant answers `converter_unavailable`
/// and Tier 0 — the default — is unaffected and needs zero configuration.
/// The conversion itself is plans 05/06; this seam only detects.
pub fn document_converter_path() -> Option<std::path::PathBuf> {
    let explicit = std::env::var("BRAIN_DOCLING_PATH").ok()?;
    let trimmed = explicit.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(std::path::PathBuf::from(trimmed))
}

/// The vlm tier's tool path (`BRAIN_VLM_OCR_PATH`, IMPROVE16.1) — the FOURTH
/// probe sibling, beside `afm_bridge_path` / `document_converter_path` /
/// `ocr_bridge_path`. Strictly operator-configured, the same shape as
/// `document_converter_path` (no exe-sibling default: the VLM-OCR shim is an
/// operator-installed MLX stack — the poppler + mlx-vlm venv + the
/// pre-fetched HF cache — that never ships beside the kernel), and `None`
/// (unset/empty) is a POSTURE, not an error: the vlm variant answers
/// `vlm_ocr_unavailable` and Tier 0 — the default — is unaffected and needs
/// zero configuration. The measurement gate that adopted this tier is the
/// recorded WER table (plans-repo improve161-vlm-gate); this seam only
/// detects.
pub fn vlm_ocr_path() -> Option<std::path::PathBuf> {
    let explicit = std::env::var("BRAIN_VLM_OCR_PATH").ok()?;
    let trimmed = explicit.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(std::path::PathBuf::from(trimmed))
}

/// Resolve the OCR sidecar path (`shell-vision`, IMPROVE05) — the THIRD
/// probe sibling, beside `afm_bridge_path` (above) and
/// `document_converter_path` (above). Order: the env override
/// `BRAIN_VISION_BRIDGE` (the operator names it explicitly), then the binary
/// beside the RUNNING kernel (in the shipped bundle both live in
/// `Contents/MacOS/`), then the SwiftPM build output in a dev tree (the
/// `resolve_child_exe` precedent: `cargo test` does not build the Swift
/// package, but a macOS tree that ran `swift build` has it, and the
/// kernel-side presence path needs it — the Linux absence path is the
/// tested green one). `None` is a POSTURE, not an error: the ocr tier
/// answers `ocr_unavailable` and Tier 0 is unaffected.
pub fn ocr_bridge_path() -> Option<std::path::PathBuf> {
    if let Ok(explicit) = std::env::var("BRAIN_VISION_BRIDGE") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(std::path::PathBuf::from(trimmed));
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("shell-vision");
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let manifest = env!("CARGO_MANIFEST_DIR");
    let build_dir = std::path::Path::new(manifest).join("shell-macos/.build");
    [
        build_dir.join(profile).join("shell-vision"),
        build_dir
            .join(format!("arm64-apple-macosx/{profile}"))
            .join("shell-vision"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
}

/// The edition named in `BRAIN_EDITION`: the app's own build channel, or
/// `care`, which no app built here sends. Any other value, and a kernel that
/// nobody told, is no edition.
pub fn edition() -> Option<crate::service::front_door::Edition> {
    use crate::service::front_door::Edition;
    match std::env::var("BRAIN_EDITION").ok()?.trim() {
        "mas" => Some(Edition::Mas),
        "direct" => Some(Edition::Direct),
        "care" => Some(Edition::Care),
        _ => None,
    }
}

/// The chat tier the spine requests, verbatim, as the bridge wire's
/// additive-optional `model` field. Unset selects the on-device tier
/// (`afm3-core`): its answer carries the abstain flag and the
/// sentence-level claims the support verdict judges, where an MLX tier
/// sends none. An explicit empty value omits the field (Foundation Models,
/// the same tier). The kernel does NOT validate the value: the child owns
/// the vocabulary (`ChatModelId` + `forChat`), and a typo refuses loudly at
/// the first turn with the child's own named error — transport here,
/// decision there.
pub fn chat_model_id() -> Option<String> {
    let value = std::env::var("BRAIN_CHAT_MODEL").unwrap_or_else(|_| "afm3-core".to_owned());
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_owned())
}

/// The tiered cascade's writer tier (T3, round 17): the MLX id the
/// synthesis turn carries (the bridge resolves it through `ChatModelId`
/// and runs the native `ChatSession` path — the CG-10 session-kind law).
/// The default is standard `qwen3.5-4b-4bit`, overridable by env. The
/// kernel does NOT validate the value: the child owns the
/// vocabulary (`ChatModelId` + `forChat`), and a typo refuses loudly at
/// the first turn with the child's own named error — transport here,
/// decision there (the `chat_model_id` precedent verbatim).
/// The tiered cascade's chat gate (round 18): `BRAIN_CHAT_CASCADE=1` arms
/// the cascade routing in `POST /chat/turns` — the turn's grounding feeds
/// the coordinator, the typed route drives the execution, and every claim's
/// cites are KERNEL-DERIVED by span match. The default is OFF: the branch is
/// not taken and the existing chat flow runs byte-identically (the OFF law —
/// the `BIND_PUBLIC` armed-values precedent: only the explicit armed values
/// count, a set-but-unrecognised value is NOT armed).
pub fn chat_cascade_enabled() -> bool {
    matches!(
        std::env::var("BRAIN_CHAT_CASCADE").as_deref(),
        Ok("1") | Ok("true")
    )
}

pub fn cascade_writer_model() -> Option<String> {
    let value =
        std::env::var("BRAIN_CASCADE_WRITER_MODEL").unwrap_or_else(|_| "qwen3.5-4b-4bit".into());
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_owned())
}

/// `BRAIN_PARENT_PID`: the process this kernel belongs to. Set by the desktop
/// app for the kernel it starts; the kernel shuts down cleanly when it is no
/// longer that process's child. Unset, zero or unparseable is "no
/// parent": a service is never stopped by this.
pub fn parent_pid() -> Option<u32> {
    std::env::var("BRAIN_PARENT_PID")
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|pid| *pid > 1)
}

/// Resolve the embedding model id for the active profile. `compact` (formerly
/// `multilingual` — an English model, mislabeled) swaps in the smallest static
/// model; `enterprise`/`desktop` select the neural tiers (feature-gated — they
/// fall back to the static default when `neural-embed` is not compiled in). The
/// others keep the default static model and instead enable heavier
/// rerank/expansion (documented trade-off).
pub fn model_id_for_profile(profile: &str) -> &'static str {
    match profile {
        PROFILE_COMPACT | PROFILE_MULTILINGUAL => "minishlab/potion-base-2M", // compact static alternative (English; legacy alias keeps the old label working)
        PROFILE_ENTERPRISE => "BAAI/bge-m3", // neural tier (1024-d, dense+sparse+colbert)
        PROFILE_DESKTOP => "Alibaba-NLP/gte-base-en-v1.5", // desktop tier (768-d, dense)
        _ => MODEL_ID, // edge-default / quality-local / air-gapped keep the default static model
    }
}

// ── Retrieval quality estimator config ─────────────────────────────────

// ── Retrieval quality estimator config ─────────────────────────────────

/// Quality estimator weights and thresholds (read from env with defaults).
#[derive(Debug, Clone)]
pub struct QualityConfig {
    pub overlap_weight: f32,
    pub gap_weight: f32,
    pub rr_weight: f32,
    pub lex_weight: f32,
    pub agreement_min: usize,
    pub gap_threshold: f32,
    pub confidence_threshold: f32,
    pub rerank_threshold: f32,
}

impl Default for QualityConfig {
    fn default() -> Self {
        Self {
            overlap_weight: 0.4,
            gap_weight: 0.3,
            rr_weight: 0.2,
            lex_weight: 0.1,
            agreement_min: 2,
            gap_threshold: 0.023,
            confidence_threshold: 0.6,
            rerank_threshold: 0.85,
        }
    }
}

impl QualityConfig {
    pub fn from_env() -> Self {
        fn env_f32(key: &str, default: f32) -> f32 {
            std::env::var(key)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(default)
        }
        fn env_usize(key: &str, default: usize) -> usize {
            std::env::var(key)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(default)
        }
        Self {
            overlap_weight: env_f32("QUALITY_OVERLAP_WEIGHT", 0.4),
            gap_weight: env_f32("QUALITY_GAP_WEIGHT", 0.3),
            rr_weight: env_f32("QUALITY_RR_WEIGHT", 0.2),
            lex_weight: env_f32("QUALITY_LEX_WEIGHT", 0.1),
            agreement_min: env_usize("QUALITY_AGREEMENT_MIN", 2),
            gap_threshold: env_f32("QUALITY_GAP_THRESHOLD", 0.023),
            confidence_threshold: env_f32("QUALITY_CONFIDENCE_THRESHOLD", 0.6),
            rerank_threshold: env_f32("QUALITY_RERANK_THRESHOLD", 0.85),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// gjc resolves the afm_bridge_path way: the explicit knob first, then
    /// `gjc` beside the running executable (rp8-replan W6).
    #[test]
    fn gjc_path_is_the_knob_then_the_exe_sibling() {
        let exe = std::path::Path::new("/opt/stewardmem/bin/brain-server");
        assert_eq!(
            gjc_path_from(Some(" /x/gjc "), Some(exe)),
            Ok(std::path::PathBuf::from("/x/gjc"))
        );
        assert_eq!(
            gjc_path_from(Some("  "), Some(exe)),
            Ok(std::path::PathBuf::from("/opt/stewardmem/bin/gjc"))
        );
        assert_eq!(
            gjc_path_from(None, Some(exe)),
            Ok(std::path::PathBuf::from("/opt/stewardmem/bin/gjc"))
        );
        assert!(gjc_path_from(None, None).is_err());
    }

    /// The AFM bridge resolves to the knob, then the exe sibling, then the
    /// App Store helper bundle: the helper wraps brain-afm so the
    /// private-cloud-compute key has a profile to sit in.
    #[test]
    fn afm_bridge_is_the_knob_then_the_sibling_then_the_wrapped_helper() {
        let bare = std::path::Path::new("/opt/stewardmem/bin/brain-server");
        assert_eq!(
            afm_bridge_candidates(Some(" /x/brain-afm "), Some(bare)),
            Some(vec![std::path::PathBuf::from("/x/brain-afm")])
        );
        // Outside an app bundle there is no wrapped location to invent.
        assert_eq!(
            afm_bridge_candidates(None, Some(bare)),
            Some(vec![std::path::PathBuf::from(
                "/opt/stewardmem/bin/brain-afm"
            )])
        );
        // Inside one, the helper is the second candidate, in the shape the
        // MAS lane builds (release-app-store.sh moves brain-afm there).
        let bundled = std::path::Path::new("/A/StewardMem.app/Contents/MacOS/brain-server");
        assert_eq!(
            afm_bridge_candidates(None, Some(bundled)),
            Some(vec![
                std::path::PathBuf::from("/A/StewardMem.app/Contents/MacOS/brain-afm"),
                std::path::PathBuf::from(
                    "/A/StewardMem.app/Contents/Helpers/brain-afm.app/Contents/MacOS/brain-afm"
                ),
            ])
        );
        // A relative executable has no helper chain to walk.
        assert_eq!(
            afm_bridge_candidates(None, Some(std::path::Path::new("brain-server"))),
            Some(vec![std::path::PathBuf::from("brain-afm")])
        );
        assert_eq!(afm_bridge_candidates(None, None), None);
    }

    /// A relative BRAIN_GJC_PATH is refused by name: it would resolve
    /// against whatever cwd the kernel runs in.
    #[test]
    fn a_relative_gjc_path_is_refused() {
        let exe = std::path::Path::new("/opt/stewardmem/bin/brain-server");
        let refused = gjc_path_from(Some("bin/gjc"), Some(exe)).expect_err("relative");
        assert!(refused.contains("BRAIN_GJC_PATH"), "{refused}");
        assert!(gjc_path_from(Some("./gjc"), Some(exe)).is_err());
    }

    /// A cleartext sink carries signed, subject-bearing payloads (an alert, an
    /// Art-19 DSAR notification). `https://` is the only admitted scheme and
    /// there is no opt-out, so the refusal is measured on the rule itself.
    #[test]
    fn a_cleartext_sink_url_is_refused_and_https_is_not() {
        assert!(sink_scheme_refused(Some("http://sink.example.com/hook")));
        assert!(sink_scheme_refused(Some("sink.example.com/hook")));
        assert!(sink_scheme_refused(Some("ftp://sink.example.com")));
        assert!(sink_scheme_refused(Some("")));
        assert!(!sink_scheme_refused(Some("https://sink.example.com/hook")));
        assert!(!sink_scheme_refused(Some("  HTTPS://sink.example.com  ")));
        assert!(
            !sink_scheme_refused(None),
            "an unset sink is not a cleartext sink"
        );
    }

    /// The refusal reaches the BOOT, which is where an operator finds it — not
    /// the send path, where it would surface as a failed purge notification.
    #[test]
    fn the_boot_guard_refuses_a_cleartext_sink_before_any_signing_posture() {
        // Env-driven because the guard reads the live sinks by design (a caller
        // that resolved the URL itself could pass `false`).
        static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prior_alert = std::env::var("BRAIN_ALERT_WEBHOOK_URL").ok();
        let prior_dsar = std::env::var("BRAIN_DSAR_WEBHOOK_URL").ok();
        let prior_secret = std::env::var("BRAIN_DSAR_WEBHOOK_SECRET").ok();
        // SAFETY: every read of these vars in this test runs under ENV_LOCK,
        // and no other test in this module touches them.
        unsafe {
            std::env::set_var("BRAIN_DSAR_WEBHOOK_SECRET", "s3cret");
            std::env::set_var("BRAIN_DSAR_WEBHOOK_URL", "http://sink.example.com/dsar");
        }
        let refused = webhook_boot_guard(true, true, true, true, true)
            .expect_err("a cleartext DSAR sink must refuse the boot");
        assert_eq!(refused.as_str(), SINK_SCHEME_REFUSED);
        // Same guard, https sink, fully configured: it passes.
        unsafe { std::env::set_var("BRAIN_DSAR_WEBHOOK_URL", "https://sink.example.com/dsar") };
        assert!(
            webhook_boot_guard(true, true, true, true, true).is_ok(),
            "an https sink with its secret must boot"
        );
        // restore — the pin leaves the environment exactly as it found it
        let restore = |name: &str, prior: Option<String>| {
            // SAFETY: same lock discipline as the sets above.
            unsafe {
                if let Some(v) = prior {
                    std::env::set_var(name, v);
                } else {
                    std::env::remove_var(name);
                }
            }
        };
        restore("BRAIN_ALERT_WEBHOOK_URL", prior_alert);
        restore("BRAIN_DSAR_WEBHOOK_URL", prior_dsar);
        restore("BRAIN_DSAR_WEBHOOK_SECRET", prior_secret);
    }

    /// Counting WARN subscriber: the boot-warning pin scopes it with
    /// `with_default`, so no global subscriber state is touched.
    struct WarnCounter(std::sync::Arc<std::sync::atomic::AtomicUsize>);
    impl tracing::Subscriber for WarnCounter {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            if event.metadata().level() == &tracing::Level::WARN {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    static IP_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn with_policy(v: Option<&str>, f: impl FnOnce()) {
        let _guard = IP_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let set = |val: Option<&str>| {
            if let Some(v) = val {
                unsafe { std::env::set_var("INJECTION_POLICY", v) };
            } else {
                unsafe { std::env::remove_var("INJECTION_POLICY") };
            }
        };
        let prev = std::env::var("INJECTION_POLICY").ok();
        set(v);
        f();
        set(prev.as_deref());
    }

    /// The export cap parses fail-closed (the SP-S9 posture): unset/empty →
    /// the 1 GiB default; a bare byte count parses; junk and 0 refuse (0
    /// would refuse every export — silence-by-configuration is not a
    /// posture, and `validate_export_max_bytes` turns the error into a boot
    /// refusal).
    #[test]
    fn export_max_bytes_parses_fail_closed() {
        let _guard = IP_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let set = |val: Option<&str>| {
            if let Some(v) = val {
                unsafe { std::env::set_var("BRAIN_EXPORT_MAX_BYTES", v) };
            } else {
                unsafe { std::env::remove_var("BRAIN_EXPORT_MAX_BYTES") };
            }
        };
        let prev = std::env::var("BRAIN_EXPORT_MAX_BYTES").ok();
        // default + empty
        set(None);
        assert_eq!(export_max_bytes().unwrap(), DEFAULT_EXPORT_MAX_BYTES);
        set(Some(""));
        assert_eq!(export_max_bytes().unwrap(), DEFAULT_EXPORT_MAX_BYTES);
        // a real byte count
        set(Some("4096"));
        assert_eq!(export_max_bytes().unwrap(), 4096);
        // junk refuses
        set(Some("1 GiB"));
        assert!(export_max_bytes().is_err(), "junk must not parse as 1");
        // zero refuses
        set(Some("0"));
        assert!(export_max_bytes().is_err());
        set(prev.as_deref());
    }

    fn with_env(key: &str, v: Option<&str>, f: impl FnOnce()) {
        let _guard = crate::test_support::lock_env();
        let prev = std::env::var(key).ok();
        set_or_remove_env(key, v.map(str::to_string));
        f();
        set_or_remove_env(key, prev);
    }

    /// R-02 (v1.28.86): the re-auth cadence parses fail-closed — unset is
    /// the 30s default, `0` is the explicit admission-only ceiling, junk /
    /// negative / over-ceiling refuse (a typo must not silently unbound
    /// the kill).
    #[test]
    fn sse_reauth_secs_parses_fail_closed() {
        with_env("BRAIN_SSE_REAUTH_SECS", None, || {
            assert_eq!(sse_reauth_secs().unwrap(), DEFAULT_SSE_REAUTH_SECS);
        });
        with_env("BRAIN_SSE_REAUTH_SECS", Some(""), || {
            assert_eq!(sse_reauth_secs().unwrap(), DEFAULT_SSE_REAUTH_SECS);
        });
        with_env("BRAIN_SSE_REAUTH_SECS", Some("0"), || {
            assert_eq!(sse_reauth_secs().unwrap(), 0);
        });
        with_env("BRAIN_SSE_REAUTH_SECS", Some("10"), || {
            assert_eq!(sse_reauth_secs().unwrap(), 10);
        });
        for junk in ["thirty", "-5", "3.5", "99999999999999999999999"] {
            with_env("BRAIN_SSE_REAUTH_SECS", Some(junk), || {
                assert!(sse_reauth_secs().is_err(), "{junk} must refuse the boot");
            });
        }
        with_env("BRAIN_SSE_REAUTH_SECS", Some("3601"), || {
            assert!(
                sse_reauth_secs().is_err(),
                "over-ceiling must refuse the boot"
            );
        });
    }

    /// A-01 (v1.28.86): REQUIRE flag polarity — unset is REQUIRED (the
    /// fail-closed default), explicit `0` opts out, junk refuses.
    #[test]
    fn require_webhook_signing_polarity() {
        with_env("BRAIN_REQUIRE_WEBHOOK_SIGNING", None, || {
            assert!(require_webhook_signing().unwrap());
        });
        with_env("BRAIN_REQUIRE_WEBHOOK_SIGNING", Some("1"), || {
            assert!(require_webhook_signing().unwrap());
        });
        with_env("BRAIN_REQUIRE_WEBHOOK_SIGNING", Some("0"), || {
            assert!(!require_webhook_signing().unwrap());
        });
        with_env("BRAIN_REQUIRE_WEBHOOK_SIGNING", Some("never"), || {
            assert!(
                require_webhook_signing().is_err(),
                "junk must refuse the boot"
            );
        });
    }

    /// A-01 (v1.28.86): the pure boot-guard matrix — DSAR unsigned ALWAYS
    /// refused (no opt-out); alert unsigned refused by default, admitted
    /// with explicit `=0`; no sink always admits.
    #[test]
    fn webhook_boot_guard_matrix() {
        // No sink: moot, admits.
        assert_eq!(
            webhook_boot_guard(false, false, false, false, true),
            Ok(WebhookSigningPosture::On)
        );
        // Alert signed: admits.
        assert_eq!(
            webhook_boot_guard(true, true, false, false, true),
            Ok(WebhookSigningPosture::On)
        );
        // Alert unsigned, default REQUIRE: BOOT REFUSAL.
        assert!(
            webhook_boot_guard(true, false, false, false, true).is_err(),
            "unsigned alert sink must refuse the boot by default"
        );
        // Alert unsigned, explicit =0: admitted unsigned.
        assert_eq!(
            webhook_boot_guard(true, false, false, false, false),
            Ok(WebhookSigningPosture::Off)
        );
        // DSAR unsigned: refused EVEN with =0 (no opt-out).
        assert!(
            webhook_boot_guard(false, false, true, false, false).is_err(),
            "unsigned DSAR sink must refuse the boot with no opt-out"
        );
        assert!(
            webhook_boot_guard(false, false, true, false, true).is_err(),
            "unsigned DSAR sink must refuse the boot by default"
        );
        // DSAR signed: admits.
        assert_eq!(
            webhook_boot_guard(false, false, true, true, true),
            Ok(WebhookSigningPosture::On)
        );
        assert_eq!(WebhookSigningPosture::Off.as_ready_str(), "off");
        assert_eq!(WebhookSigningPosture::On.as_ready_str(), "on");
    }

    /// A-01 red (v1.28.86r): the DSAR send path refuses unsigned sends
    /// with NO opt-out — the boot guard alone is not the enforcement, the
    /// sender consults this too. Fails until the helper exists.
    #[test]
    fn dsar_unsigned_send_is_refused_without_opt_out() {
        // URL set + no secret → refused, whatever REQUIRE says.
        assert!(dsar_unsigned_send_refused(true, false));
        // Signed → sends.
        assert!(!dsar_unsigned_send_refused(true, true));
        // No sink → nothing to refuse.
        assert!(!dsar_unsigned_send_refused(false, false));
        assert!(!dsar_unsigned_send_refused(false, true));
    }

    /// Set several env vars under ONE lock acquisition (`with_env` uses the
    /// same crate-wide lock; nesting it deadlocks).
    #[test]
    fn document_converter_path_is_operator_configured_only() {
        // IMPROVE04 S4: unset/empty = None (the posture, never an error);
        // a value resolves verbatim. There is NO exe-sibling default —
        // Docling is a Python tool that never ships beside the kernel.
        with_envs(&[("BRAIN_DOCLING_PATH", None)], || {
            assert!(super::document_converter_path().is_none());
        });
        with_envs(&[("BRAIN_DOCLING_PATH", Some(""))], || {
            assert!(super::document_converter_path().is_none());
        });
        with_envs(&[("BRAIN_DOCLING_PATH", Some("  "))], || {
            assert!(super::document_converter_path().is_none());
        });
        with_envs(
            &[("BRAIN_DOCLING_PATH", Some("/opt/docling/bin/docling"))],
            || {
                assert_eq!(
                    super::document_converter_path(),
                    Some(std::path::PathBuf::from("/opt/docling/bin/docling"))
                );
            },
        );
    }

    fn with_envs(vars: &[(&str, Option<&str>)], f: impl FnOnce()) {
        let _guard = crate::test_support::lock_env();
        let prev: Vec<(&str, Option<String>)> = vars
            .iter()
            .map(|(k, _)| (*k, std::env::var(k).ok()))
            .collect();
        for (k, v) in vars {
            set_or_remove_env(k, (*v).map(str::to_string));
        }
        f();
        for (k, v) in prev {
            set_or_remove_env(k, v);
        }
    }

    /// A-01 red (v1.28.86r): `/ready` posture resolves from the live
    /// environment through the same guard the boot uses — so what the
    /// operator sees is what the boot enforced.
    #[test]
    fn gdl_absent_provider_config_reports_disabled_readiness() {
        with_envs(
            &[
                ("BRAIN_GDL_PROVIDER_BASE_URL", None),
                ("BRAIN_GDL_PROVIDER_MODEL", None),
                ("BRAIN_GDL_PROVIDER_SECRET_FILE", None),
                ("BRAIN_GDL_PROVIDER_SECRET_ROOT", None),
            ],
            || {
                assert_eq!(gdl_provider_posture(), GdlProviderPosture::Disabled);
                let body = crate::server::router::core::ready_body(
                    true,
                    WebhookSigningPosture::On,
                    GdlProviderPosture::Disabled,
                    false,
                );
                assert_eq!(body["status"], "OK");
                assert_eq!(body["gdl_provider"], "disabled");
            },
        );
    }

    #[test]
    fn gdl_complete_provider_config_reports_configured_readiness() {
        with_envs(
            &[
                (
                    "BRAIN_GDL_PROVIDER_BASE_URL",
                    Some("https://provider.example/v1/stream"),
                ),
                ("BRAIN_GDL_PROVIDER_MODEL", Some("server-model")),
                ("BRAIN_GDL_PROVIDER_SECRET_FILE", Some("provider.key")),
                ("BRAIN_GDL_PROVIDER_SECRET_ROOT", Some("/tmp/gdl-root")),
            ],
            || {
                assert_eq!(gdl_provider_posture(), GdlProviderPosture::Configured);
                let body = crate::server::router::core::ready_body(
                    true,
                    WebhookSigningPosture::On,
                    GdlProviderPosture::Configured,
                    false,
                );
                assert_eq!(body["status"], "OK");
                assert_eq!(body["gdl_provider"], "configured");
            },
        );
    }

    /// P-1 (D-P1): the transport kind. Absent → http, the byte-unchanged
    /// default; unknown → an error, never a silent http; afm-stdio is
    /// Configured with NO HTTP profile at all; a mixed posture (any HTTP
    /// key beside the stdio kind) is Invalid, never ignored.
    #[test]
    fn the_provider_kind_defaults_to_http_and_fails_closed() {
        with_envs(&[("BRAIN_GDL_PROVIDER_KIND", None)], || {
            assert_eq!(gdl_provider_kind(), Ok(GdlProviderKind::Http));
        });
        with_envs(&[("BRAIN_GDL_PROVIDER_KIND", Some("http"))], || {
            assert_eq!(gdl_provider_kind(), Ok(GdlProviderKind::Http));
        });
        with_envs(&[("BRAIN_GDL_PROVIDER_KIND", Some("afm-stdio"))], || {
            assert_eq!(gdl_provider_kind(), Ok(GdlProviderKind::AfmStdio));
        });
        for bad in ["", "stdio", "AFM-STDIO", "ssh"] {
            with_envs(&[("BRAIN_GDL_PROVIDER_KIND", Some(bad))], || {
                assert!(
                    gdl_provider_kind().is_err(),
                    "kind {bad:?} must fail closed, never default"
                );
            });
        }
    }

    #[test]
    fn the_afm_stdio_kind_is_configured_without_an_http_profile() {
        with_envs(
            &[
                ("BRAIN_GDL_PROVIDER_KIND", Some("afm-stdio")),
                ("BRAIN_GDL_PROVIDER_BASE_URL", None),
                ("BRAIN_GDL_PROVIDER_MODEL", None),
                ("BRAIN_GDL_PROVIDER_SECRET_FILE", None),
                ("BRAIN_GDL_PROVIDER_SECRET_ROOT", None),
            ],
            || {
                assert_eq!(gdl_provider_posture(), GdlProviderPosture::Configured);
                assert_eq!(
                    gdl_provider_kind(),
                    Ok(GdlProviderKind::AfmStdio),
                    "the child's health is a launch-time fact; the posture is the config's shape"
                );
            },
        );
    }

    #[test]
    fn the_afm_stdio_kind_refuses_a_mixed_profile() {
        for mixed_key in [
            "BRAIN_GDL_PROVIDER_BASE_URL",
            "BRAIN_GDL_PROVIDER_MODEL",
            "BRAIN_GDL_PROVIDER_SECRET_FILE",
            "BRAIN_GDL_PROVIDER_SECRET_ROOT",
        ] {
            with_envs(
                &[
                    ("BRAIN_GDL_PROVIDER_KIND", Some("afm-stdio")),
                    (mixed_key, Some("anything")),
                ],
                || {
                    let error = validate_gdl_provider_config().unwrap_err();
                    assert_eq!(
                        error,
                        "the afm-stdio provider kind takes no HTTP provider profile"
                    );
                    assert_eq!(gdl_provider_posture(), GdlProviderPosture::Invalid);
                },
            );
        }
    }

    #[test]
    fn the_explicit_http_kind_keeps_todays_complete_or_absent_law() {
        with_envs(
            &[
                ("BRAIN_GDL_PROVIDER_KIND", Some("http")),
                ("BRAIN_GDL_PROVIDER_BASE_URL", None),
                ("BRAIN_GDL_PROVIDER_MODEL", None),
                ("BRAIN_GDL_PROVIDER_SECRET_FILE", None),
                ("BRAIN_GDL_PROVIDER_SECRET_ROOT", None),
            ],
            || {
                assert_eq!(gdl_provider_posture(), GdlProviderPosture::Disabled);
            },
        );
        with_envs(
            &[
                ("BRAIN_GDL_PROVIDER_KIND", Some("http")),
                (
                    "BRAIN_GDL_PROVIDER_BASE_URL",
                    Some("https://provider.example/v1/stream"),
                ),
                ("BRAIN_GDL_PROVIDER_MODEL", Some("server-model")),
                ("BRAIN_GDL_PROVIDER_SECRET_FILE", Some("provider.key")),
                ("BRAIN_GDL_PROVIDER_SECRET_ROOT", Some("/tmp/gdl-root")),
            ],
            || {
                assert_eq!(gdl_provider_posture(), GdlProviderPosture::Configured);
            },
        );
    }

    #[test]
    fn gdl_partial_provider_config_refuses_bootstrap() {
        with_envs(
            &[
                (
                    "BRAIN_GDL_PROVIDER_BASE_URL",
                    Some("https://provider.example/v1/stream"),
                ),
                ("BRAIN_GDL_PROVIDER_MODEL", Some("server-model")),
                ("BRAIN_GDL_PROVIDER_SECRET_FILE", Some("provider.key")),
                ("BRAIN_GDL_PROVIDER_SECRET_ROOT", None),
            ],
            || {
                let error = validate_gdl_provider_config().unwrap_err();
                assert_eq!(error, "GDL provider configuration is invalid or incomplete");
                assert!(!error.contains("provider.example"));
                assert!(!error.contains("provider.key"));
                assert_eq!(gdl_provider_posture(), GdlProviderPosture::Invalid);
            },
        );
        with_envs(
            &[
                ("BRAIN_GDL_PROVIDER_BASE_URL", Some("")),
                ("BRAIN_GDL_PROVIDER_MODEL", None),
                ("BRAIN_GDL_PROVIDER_SECRET_FILE", None),
                ("BRAIN_GDL_PROVIDER_SECRET_ROOT", None),
            ],
            || {
                assert!(validate_gdl_provider_config().is_err());
                assert_eq!(gdl_provider_posture(), GdlProviderPosture::Invalid);
            },
        );
    }

    #[test]
    fn gdl_provider_posture_is_redacted_and_boot_validated() {
        let keys = [
            "BRAIN_GDL_PROVIDER_BASE_URL",
            "BRAIN_GDL_PROVIDER_MODEL",
            "BRAIN_GDL_PROVIDER_SECRET_FILE",
            "BRAIN_GDL_PROVIDER_SECRET_ROOT",
        ];
        with_envs(
            &[
                (keys[0], None),
                (keys[1], None),
                (keys[2], None),
                (keys[3], None),
            ],
            || {
                assert_eq!(gdl_provider_posture(), GdlProviderPosture::Disabled);
                assert_eq!(
                    validate_gdl_provider_config().unwrap(),
                    GdlProviderPosture::Disabled
                );
            },
        );
        with_envs(
            &[
                (keys[0], Some("https://provider.example/v1/stream")),
                (keys[1], Some("server-model")),
                (keys[2], Some("provider.key")),
                (keys[3], Some("/tmp/gdl-root")),
            ],
            || {
                assert_eq!(gdl_provider_posture(), GdlProviderPosture::Configured);
                assert_eq!(
                    validate_gdl_provider_config().unwrap(),
                    GdlProviderPosture::Configured
                );
            },
        );
        with_envs(
            &[
                (keys[0], Some("https://provider.example/v1/stream")),
                (keys[1], Some("server-model")),
                (keys[2], Some("provider.key")),
                (keys[3], None),
            ],
            || {
                let error = validate_gdl_provider_config().unwrap_err();
                assert_eq!(error, "GDL provider configuration is invalid or incomplete");
                assert!(!error.contains("provider.example"));
                assert!(!error.contains("provider.key"));
                assert_eq!(gdl_provider_posture(), GdlProviderPosture::Invalid);
            },
        );
    }

    #[test]
    fn ready_posture_resolves_through_boot_guard() {
        // No sinks: On (moot), even with REQUIRE unset.
        with_envs(
            &[
                ("BRAIN_ALERT_WEBHOOK_URL", None),
                ("BRAIN_ALERT_WEBHOOK_SECRET", None),
                ("BRAIN_DSAR_WEBHOOK_URL", None),
                ("BRAIN_DSAR_WEBHOOK_SECRET", None),
                ("BRAIN_REQUIRE_WEBHOOK_SIGNING", None),
            ],
            || {
                assert_eq!(current_webhook_signing_posture(), WebhookSigningPosture::On);
            },
        );
        // Alert URL without secret + explicit =0: Off (admitted unsigned).
        with_envs(
            &[
                ("BRAIN_ALERT_WEBHOOK_URL", Some("https://hooks.example/x")),
                ("BRAIN_ALERT_WEBHOOK_SECRET", None),
                ("BRAIN_DSAR_WEBHOOK_URL", None),
                ("BRAIN_REQUIRE_WEBHOOK_SIGNING", Some("0")),
            ],
            || {
                assert_eq!(
                    current_webhook_signing_posture(),
                    WebhookSigningPosture::Off
                );
            },
        );
        // Alert URL without secret, default REQUIRE: the guard refuses the
        // boot, so `/ready` falls back to the strict posture (never Off).
        with_envs(
            &[
                ("BRAIN_ALERT_WEBHOOK_URL", Some("https://hooks.example/x")),
                ("BRAIN_ALERT_WEBHOOK_SECRET", None),
                ("BRAIN_DSAR_WEBHOOK_URL", None),
                ("BRAIN_REQUIRE_WEBHOOK_SIGNING", None),
            ],
            || {
                assert_eq!(current_webhook_signing_posture(), WebhookSigningPosture::On);
            },
        );
    }

    /// `INJECTION_POLICY=allow` warns EXACTLY ONCE at the boot seam — the
    /// screen-off posture is never silent. The quieter postures (quarantine
    /// default, reject) warn never.
    #[test]
    fn injection_policy_allow_warns_once_at_boot() {
        let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        with_policy(Some("allow"), || {
            tracing::subscriber::with_default(Box::new(WarnCounter(counter.clone())), || {
                injection_policy_boot_warning();
                assert_eq!(
                    counter.load(std::sync::atomic::Ordering::SeqCst),
                    1,
                    "allow must warn exactly once"
                );
                injection_policy_boot_warning();
                assert_eq!(
                    counter.load(std::sync::atomic::Ordering::SeqCst),
                    2,
                    "one CALL warns once; two calls warn twice (the bootstrap calls this once)"
                );
            });
        });
        // The quieter postures stay silent.
        for quiet in [None, Some("quarantine"), Some("reject")] {
            let c = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let c2 = c.clone();
            with_policy(quiet, || {
                tracing::subscriber::with_default(Box::new(WarnCounter(c2)), || {
                    injection_policy_boot_warning();
                });
            });
            assert_eq!(
                c.load(std::sync::atomic::Ordering::SeqCst),
                0,
                "{quiet:?} must not warn"
            );
        }
    }

    /// The `/health/db` echo speaks the env vocabulary and follows the env.
    #[test]
    fn health_db_echo_follows_injection_policy_env() {
        with_policy(Some("allow"), || {
            assert_eq!(injection_policy_echo(), "allow");
        });
        with_policy(Some("reject"), || {
            assert_eq!(injection_policy_echo(), "reject");
        });
        with_policy(None, || {
            assert_eq!(injection_policy_echo(), "quarantine", "the default echoes");
        });
        with_policy(Some("garbage"), || {
            assert_eq!(
                injection_policy_echo(),
                "quarantine",
                "an unknown value resolves (and echoes) as the default"
            );
        });
    }

    #[test]
    fn sanitize_origins_drops_wildcard_and_empties() {
        // Audit G4: `*` must never survive into the allow-list, and
        // stray commas/whitespace produce no empty entries.
        assert_eq!(sanitize_origins("*"), "");
        assert_eq!(sanitize_origins("*,https://a.test"), "https://a.test");
        assert_eq!(
            sanitize_origins(" https://a.test , * , https://b.test "),
            "https://a.test,https://b.test"
        );
        assert_eq!(sanitize_origins("https://a.test"), "https://a.test");
        assert_eq!(sanitize_origins(""), "");
        assert_eq!(sanitize_origins(","), "");
    }

    #[test]
    fn loopback_origins_are_recognized() {
        assert!(is_loopback_origin("http://localhost:3000"));
        assert!(is_loopback_origin("http://127.0.0.1:8765"));
        assert!(is_loopback_origin("https://localhost"));
        assert!(!is_loopback_origin("https://example.com"));
    }

    /// an explicitly configured but broken token file
    #[test]
    fn write_posture_resolves_and_validates() {
        let prev = std::env::var("BRAIN_WRITE_POSTURE").ok();
        unsafe { std::env::remove_var("BRAIN_WRITE_POSTURE") };
        assert_eq!(write_posture(), "open", "default stays open (back-compat)");
        unsafe { std::env::set_var("BRAIN_WRITE_POSTURE", "review") };
        assert_eq!(write_posture(), "review");
        assert!(validate_write_posture().is_ok());
        unsafe { std::env::set_var("BRAIN_WRITE_POSTURE", "yolo") };
        assert_eq!(
            write_posture(),
            "open",
            "unknown reads fail closed to open…"
        );
        assert!(
            validate_write_posture().is_err(),
            "…but startup REFUSES the unknown value"
        );
        if let Some(v) = prev {
            unsafe { std::env::set_var("BRAIN_WRITE_POSTURE", v) };
        } else {
            unsafe { std::env::remove_var("BRAIN_WRITE_POSTURE") };
        }
    }

    /// Headroom: the durability resolvers mirror the write-posture ladder —
    /// unset reads the envelope default, known values resolve, unknown values
    /// REFUSE (resolve returns Err, and `validate_durability_env` propagates
    /// it to a boot refusal). Save/restore pattern (parallel-runner safe).
    #[test]
    fn synchronous_mode_resolves_and_refuses_unknown() {
        let prev = std::env::var("BRAIN_SYNCHRONOUS").ok();
        unsafe { std::env::remove_var("BRAIN_SYNCHRONOUS") };
        assert_eq!(
            resolve_synchronous(crate::capacity::SynchronousMode::Full).ok(),
            Some(crate::capacity::SynchronousMode::Full),
            "unset reads the envelope default"
        );
        for (raw, want) in [
            ("normal", crate::capacity::SynchronousMode::Normal),
            ("NORMAL", crate::capacity::SynchronousMode::Normal),
            (" full ", crate::capacity::SynchronousMode::Full),
        ] {
            unsafe { std::env::set_var("BRAIN_SYNCHRONOUS", raw) };
            assert_eq!(
                resolve_synchronous(crate::capacity::SynchronousMode::Full).ok(),
                Some(want),
                "'{raw}' must resolve"
            );
        }
        unsafe { std::env::set_var("BRAIN_SYNCHRONOUS", "yolo") };
        assert!(
            resolve_synchronous(crate::capacity::SynchronousMode::Full).is_err(),
            "unknown value must refuse (fail-closed, BRAIN_WRITE_POSTURE pattern)"
        );
        assert!(validate_durability_env().is_err(), "validation propagates");
        if let Some(v) = prev {
            unsafe { std::env::set_var("BRAIN_SYNCHRONOUS", v) };
        } else {
            unsafe { std::env::remove_var("BRAIN_SYNCHRONOUS") };
        }
    }

    /// Recall (A5-08): the injection tripwire thresholds fail CLOSED —
    /// unset reads the default, but a present-but-bad value (or high < low)
    /// refuses the boot instead of degrading silently to the default.
    #[test]
    fn injection_thresholds_refuse_bad_values() {
        let prev_high = std::env::var("BRAIN_INJECTION_THRESHOLD_HIGH").ok();
        let prev_low = std::env::var("BRAIN_INJECTION_THRESHOLD_LOW").ok();
        unsafe {
            std::env::remove_var("BRAIN_INJECTION_THRESHOLD_HIGH");
            std::env::remove_var("BRAIN_INJECTION_THRESHOLD_LOW");
        }
        assert!(
            validate_injection_thresholds().is_ok(),
            "unset thresholds read the defaults"
        );
        for bad in ["banana", "2", "-0.1", "NaN"] {
            unsafe { std::env::set_var("BRAIN_INJECTION_THRESHOLD_HIGH", bad) };
            assert!(
                validate_injection_thresholds().is_err(),
                "HIGH='{bad}' must refuse boot, not degrade to the default"
            );
        }
        unsafe {
            std::env::set_var("BRAIN_INJECTION_THRESHOLD_HIGH", "0.3");
            std::env::set_var("BRAIN_INJECTION_THRESHOLD_LOW", "0.7");
        }
        assert!(
            validate_injection_thresholds().is_err(),
            "high < low would invert the ladder — must refuse"
        );
        unsafe {
            std::env::set_var("BRAIN_INJECTION_THRESHOLD_HIGH", "0.9");
            std::env::set_var("BRAIN_INJECTION_THRESHOLD_LOW", "0.5");
        }
        assert!(
            validate_injection_thresholds().is_ok(),
            "a sane ordered pair boots"
        );
        if let Some(v) = prev_high {
            unsafe { std::env::set_var("BRAIN_INJECTION_THRESHOLD_HIGH", v) };
        } else {
            unsafe { std::env::remove_var("BRAIN_INJECTION_THRESHOLD_HIGH") };
        }
        if let Some(v) = prev_low {
            unsafe { std::env::set_var("BRAIN_INJECTION_THRESHOLD_LOW", v) };
        } else {
            unsafe { std::env::remove_var("BRAIN_INJECTION_THRESHOLD_LOW") };
        }
    }

    /// Headroom bounds pin: the autocheckpoint override is an integer in
    /// 1..=65 536; 0 (autocheckpoint OFF — unbounded WAL), negatives, garbage,
    /// and over-range all refuse.
    #[test]
    fn wal_autocheckpoint_resolves_and_bounds() {
        let prev = std::env::var("BRAIN_WAL_AUTOCHECKPOINT").ok();
        unsafe { std::env::remove_var("BRAIN_WAL_AUTOCHECKPOINT") };
        assert_eq!(
            resolve_wal_autocheckpoint(1_000).ok(),
            Some(1_000),
            "unset reads the envelope default"
        );
        for raw in ["1", "256", "65536", "", "  "] {
            unsafe { std::env::set_var("BRAIN_WAL_AUTOCHECKPOINT", raw) };
            let r = resolve_wal_autocheckpoint(1_000);
            if raw.trim().is_empty() {
                assert_eq!(
                    r.ok(),
                    Some(1_000),
                    "empty-but-set reads as unset (default)"
                );
            } else {
                assert!(r.is_ok(), "'{raw}' is inside the accepted range");
            }
        }
        for raw in ["0", "-1", "65537", "abc", "3.5"] {
            unsafe { std::env::set_var("BRAIN_WAL_AUTOCHECKPOINT", raw) };
            assert!(
                resolve_wal_autocheckpoint(1_000).is_err(),
                "'{raw}' must refuse (0 disables autocheckpoint; the rest are invalid)"
            );
        }
        if let Some(v) = prev {
            unsafe { std::env::set_var("BRAIN_WAL_AUTOCHECKPOINT", v) };
        } else {
            unsafe { std::env::remove_var("BRAIN_WAL_AUTOCHECKPOINT") };
        }
    }

    /// is fatal ONLY when there is no AUTH_TOKEN env fallback — the ladder
    /// (file → env) must keep auth ON, and the no-file default stays off.
    /// Save/restore pattern as in capacity.rs (parallel-runner safe).
    /// The 0600 law on the token file read path: a group/world-readable
    /// AUTH_TOKEN_FILE is refused, not read — and a compliant file loads.
    #[test]
    fn a_world_readable_auth_token_file_is_refused_not_read() {
        let _env = TOKEN_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("AUTH_TOKEN_FILE").ok();
        let dir = tempfile::tempdir().unwrap();
        let loose = dir.path().join("loose-token");
        std::fs::write(&loose, "op-token\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        unsafe { std::env::set_var("AUTH_TOKEN_FILE", &loose) };
        assert_eq!(
            auth_token(),
            None,
            "a world-readable token file must NOT be served as a working credential"
        );
        assert!(
            auth_token_misconfigured().is_some(),
            "no env fallback: the law failure refuses the boot"
        );
        // anti-vacuity: the SAME bytes at 0600 load.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert_eq!(
            auth_token().as_deref(),
            Some("op-token"),
            "a compliant token file loads normally"
        );
        assert_eq!(auth_token_misconfigured(), None);
        if let Some(v) = prev {
            unsafe { std::env::set_var("AUTH_TOKEN_FILE", v) };
        }
    }

    #[test]
    fn auth_token_misconfigured_fail_closed_ladder() {
        let _env = TOKEN_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_file = std::env::var("AUTH_TOKEN_FILE").ok();
        let prev_env = std::env::var("AUTH_TOKEN").ok();

        let valid = std::env::temp_dir().join("brain-test-valid-token");
        std::fs::write(&valid, "tok\n").unwrap();
        // the token file joins the 0600 law at creation — the fixture is a
        // compliant deployment, not a world-readable one.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&valid, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let missing = std::env::temp_dir().join("brain-test-missing-token");
        let _ = std::fs::remove_file(&missing);

        // 1. Valid file → no error, regardless of env.
        unsafe { std::env::set_var("AUTH_TOKEN_FILE", &valid) };
        assert_eq!(auth_token_misconfigured(), None);
        // 2. Broken file + no env fallback → fatal.
        unsafe { std::env::set_var("AUTH_TOKEN_FILE", &missing) };
        unsafe { std::env::remove_var("AUTH_TOKEN") };
        let msg = auth_token_misconfigured();
        assert!(msg.is_some(), "broken explicit file must refuse to start");
        assert!(msg.as_ref().unwrap().contains("AUTH_TOKEN_FILE"));
        // 3. Broken file + env fallback → ladder keeps auth ON.
        unsafe { std::env::set_var("AUTH_TOKEN", "fallback") };
        assert_eq!(auth_token_misconfigured(), None);
        // 4. No file configured → unchanged no-auth default.
        unsafe { std::env::remove_var("AUTH_TOKEN_FILE") };
        assert_eq!(auth_token_misconfigured(), None);

        let _ = std::fs::remove_file(&valid);
        match prev_file {
            Some(v) => unsafe { std::env::set_var("AUTH_TOKEN_FILE", v) },
            None => unsafe { std::env::remove_var("AUTH_TOKEN_FILE") },
        }
        match prev_env {
            Some(v) => unsafe { std::env::set_var("AUTH_TOKEN", v) },
            None => unsafe { std::env::remove_var("AUTH_TOKEN") },
        }
    }

    /// S1A (N3), measured 2026-12-19: `AUTH_TOKEN=`, `AUTH_TOKEN="   "`,
    /// `AUTH_TOKEN_FILE=` and `AUTH_TOKEN_FILE="   "` each booted UNAUTHENTICATED
    /// on loopback. Both blank branches sat behind `auth_token_file()?`, which
    /// reads a blank value as unset — the function returned before either could
    /// run, so §1.29.19's "a set-but-blank token source refuses" held for one
    /// shape only (whitespace `AUTH_TOKEN` beside a readable file).
    #[test]
    fn a_blank_token_source_refuses_instead_of_disabling_auth() {
        for (file, env, want) in [
            (None, Some(""), "AUTH_TOKEN is set but empty/whitespace"),
            (None, Some("   "), "AUTH_TOKEN is set but empty/whitespace"),
            (
                Some(""),
                None,
                "AUTH_TOKEN_FILE is set but empty/whitespace",
            ),
            (
                Some("   "),
                None,
                "AUTH_TOKEN_FILE is set but empty/whitespace",
            ),
        ] {
            let mut got = None;
            with_token_env(file, env, None, || got = auth_token_misconfigured());
            let msg = got.expect("a set-but-blank source must refuse the boot");
            assert!(msg.contains(want), "{msg}");
        }
        // A blank source stays a misconfiguration even when the other source would
        // hold auth up: the operator NAMED a source and it is empty.
        let dir = tempfile::tempdir().unwrap();
        let valid = dir.path().join("blank-pin-token");
        std::fs::write(&valid, "tok\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&valid, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let path = valid.display().to_string();
        let mut got = None;
        with_token_env(Some(""), Some("tok"), None, || {
            got = auth_token_misconfigured()
        });
        let msg = got.expect("a blank AUTH_TOKEN_FILE must refuse even beside a real AUTH_TOKEN");
        assert!(
            msg.contains("AUTH_TOKEN_FILE is set but empty/whitespace"),
            "{msg}"
        );
        let mut got = None;
        with_token_env(Some(&path), Some(""), None, || {
            got = auth_token_misconfigured()
        });
        let msg = got.expect("a blank AUTH_TOKEN must refuse even beside a readable file");
        assert!(
            msg.contains("AUTH_TOKEN is set but empty/whitespace"),
            "{msg}"
        );
        // The ladder itself is untouched: a readable file, with or without an env
        // token, an env token alone, and no source at all boot exactly as before.
        let mut got = None;
        with_token_env(Some(&path), None, None, || got = auth_token_misconfigured());
        assert_eq!(
            got, None,
            "a readable file alone is a working configuration"
        );
        with_token_env(Some(&path), Some("tok"), None, || {
            got = auth_token_misconfigured()
        });
        assert_eq!(
            got, None,
            "a readable file plus an env token is a working configuration"
        );
        with_token_env(None, Some("tok"), None, || got = auth_token_misconfigured());
        assert_eq!(got, None, "an env token alone is a working configuration");
        with_token_env(None, None, None, || got = auth_token_misconfigured());
        assert_eq!(
            got, None,
            "no source at all is the no-auth loopback default, unchanged"
        );
    }

    /// Multiple newline-separated tokens are all accepted; parsed without
    /// whitespace so rotation/revocation via the token file is live.
    /// Save/restore the prior env to avoid global-state pollution under
    /// parallel test execution.
    /// (Relocated verbatim from main.rs's tests block, Spire v1.28.54 —
    /// the pin travels with its subject, `auth_tokens`.)
    #[test]
    fn auth_tokens_supports_rotation_set() {
        let _env = TOKEN_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("AUTH_TOKEN").ok();
        unsafe { std::env::set_var("AUTH_TOKEN", "tok-a\n  tok-b\n") };
        let tokens = auth_tokens();
        assert_eq!(tokens.len(), 2);
        assert!(tokens.contains(&"tok-a".to_string()));
        assert!(tokens.contains(&"tok-b".to_string()));
        if let Some(v) = prev {
            unsafe { std::env::set_var("AUTH_TOKEN", v) }
        } else {
            unsafe { std::env::remove_var("AUTH_TOKEN") }
        }
    }

    // ── Twokeys: the agent token source (pins travel with `auth_token_sets`) ──

    /// Serializes the env-var mutations in this module's Twokeys pins —
    /// the save/restore pattern alone still races under the parallel
    /// runner. `pub(crate)`: the auth module's agent-file rotation pin
    /// mutates the SAME vars (`AUTH_TOKEN_FILE`/`AGENT_TOKEN_FILE`), and
    /// two fences over one env var are no fence at all.
    pub(crate) static TOKEN_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn set_or_remove_env(key: &str, value: Option<String>) {
        if let Some(v) = value {
            unsafe { std::env::set_var(key, v) };
        } else {
            unsafe { std::env::remove_var(key) };
        }
    }

    fn with_token_env(
        auth_token_file: Option<&str>,
        auth_token: Option<&str>,
        agent_token_file: Option<&str>,
        f: impl FnOnce(),
    ) {
        let _guard = TOKEN_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_f = std::env::var("AUTH_TOKEN_FILE").ok();
        let prev_t = std::env::var("AUTH_TOKEN").ok();
        let prev_a = std::env::var("AGENT_TOKEN_FILE").ok();
        let prev_r = std::env::var("BRAIN_REQUIRE_AUTH").ok();
        set_or_remove_env("AUTH_TOKEN_FILE", auth_token_file.map(str::to_string));
        set_or_remove_env("AUTH_TOKEN", auth_token.map(str::to_string));
        set_or_remove_env("AGENT_TOKEN_FILE", agent_token_file.map(str::to_string));
        f();
        set_or_remove_env("AUTH_TOKEN_FILE", prev_f);
        set_or_remove_env("AUTH_TOKEN", prev_t);
        set_or_remove_env("AGENT_TOKEN_FILE", prev_a);
        set_or_remove_env("BRAIN_REQUIRE_AUTH", prev_r);
    }

    #[test]
    fn require_auth_parses_fail_closed() {
        let _guard = TOKEN_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::remove_var("BRAIN_REQUIRE_AUTH") };
        assert_eq!(require_auth(), Ok(false));
        unsafe { std::env::set_var("BRAIN_REQUIRE_AUTH", "1") };
        assert_eq!(require_auth(), Ok(true));
        unsafe { std::env::set_var("BRAIN_REQUIRE_AUTH", "yes") };
        assert!(require_auth().is_err());
        unsafe { std::env::remove_var("BRAIN_REQUIRE_AUTH") };
    }

    /// The plugin's convention: line 2 of the token FILE is the agent's;
    /// line 1 stays operator. A SINGLE line keeps today's posture exactly
    /// (no agent, all-operator).
    #[test]
    fn auth_token_sets_second_line_is_agent() {
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), "op-token\nagent-token\n").unwrap();
        with_token_env(Some(f.path().to_str().unwrap()), None, None, || {
            let (operators, agent) = auth_token_sets();
            assert_eq!(operators, vec!["op-token".to_string()]);
            assert_eq!(agent, Some("agent-token".to_string()));
        });
        std::fs::write(f.path(), "only-token\n").unwrap();
        with_token_env(Some(f.path().to_str().unwrap()), None, None, || {
            let (operators, agent) = auth_token_sets();
            assert_eq!(operators, vec!["only-token".to_string()]);
            assert_eq!(agent, None, "single line = today's posture byte-identical");
        });
    }

    /// `AUTH_TOKEN` env content keeps today's all-operator semantics —
    /// the env carries no line contract, so multi-token env stays
    /// byte-identical (no agent extraction).
    #[test]
    fn auth_token_sets_env_tokens_stay_all_operator() {
        with_token_env(None, Some("env-a\nenv-b\n"), None, || {
            let (operators, agent) = auth_token_sets();
            assert_eq!(operators.len(), 2);
            assert_eq!(agent, None);
        });
    }

    /// `AGENT_TOKEN_FILE` wins as the agent source, and the agent token is
    /// REMOVED from the operator set. The installer writes the agent token as
    /// a line of `AUTH_TOKEN_FILE`; keeping the whole file as operators made
    /// the agent bearer a superuser (the middleware checks operators first
    /// with no principal) — the collision the old comment called impossible.
    #[test]
    fn auth_token_sets_agent_file_overrides() {
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), "op-token\nagent-from-file\n").unwrap();
        let a = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(a.path(), "agent-from-file\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(a.path(), std::fs::Permissions::from_mode(0o600)).unwrap();
        with_token_env(
            Some(f.path().to_str().unwrap()),
            None,
            Some(a.path().to_str().unwrap()),
            || {
                let (operators, agent) = auth_token_sets();
                assert_eq!(
                    operators,
                    vec!["op-token".to_string()],
                    "the agent token must not remain in the operator set"
                );
                assert_eq!(agent, Some("agent-from-file".to_string()));
            },
        );
    }

    /// A configured agent file must be owner-only AND non-empty: a leaked
    /// (0644) or empty file refuses the boot with the path + reason named.
    #[cfg(unix)]
    #[test]
    fn agent_token_file_modes_enforced() {
        use std::os::unix::fs::PermissionsExt;
        let a = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(a.path(), "agent-token\n").unwrap();

        std::fs::set_permissions(a.path(), std::fs::Permissions::from_mode(0o600)).unwrap();
        with_token_env(None, None, Some(a.path().to_str().unwrap()), || {
            assert_eq!(agent_token_misconfigured(), None, "0600 passes");
        });

        std::fs::set_permissions(a.path(), std::fs::Permissions::from_mode(0o644)).unwrap();
        with_token_env(None, None, Some(a.path().to_str().unwrap()), || {
            let msg = agent_token_misconfigured().expect("0644 refuses the boot");
            assert!(msg.contains("AGENT_TOKEN_FILE"), "names the source: {msg}");
            assert!(msg.contains("644"), "names the offending mode: {msg}");
        });

        with_token_env(None, None, Some("/nonexistent/agent-token"), || {
            let msg = agent_token_misconfigured().expect("missing file refuses the boot");
            assert!(msg.contains("missing, unreadable, or empty"), "{msg}");
        });
    }

    #[test]
    fn gdl_provider_profile_is_resolved_server_side() {
        let _env = crate::test_support::lock_env();
        let keys = [
            "BRAIN_GDL_PROVIDER_BASE_URL",
            "BRAIN_GDL_PROVIDER_MODEL",
            "BRAIN_GDL_PROVIDER_SECRET_FILE",
            "BRAIN_GDL_PROVIDER_SECRET_ROOT",
        ];
        let previous: Vec<_> = keys
            .iter()
            .map(|key| (*key, std::env::var(key).ok()))
            .collect();
        let root = tempfile::TempDir::new().unwrap();
        unsafe {
            std::env::set_var(
                "BRAIN_GDL_PROVIDER_BASE_URL",
                "https://provider.example/v1/stream",
            );
            std::env::set_var("BRAIN_GDL_PROVIDER_MODEL", "server-model");
            std::env::set_var("BRAIN_GDL_PROVIDER_SECRET_FILE", "provider.key");
            std::env::set_var("BRAIN_GDL_PROVIDER_SECRET_ROOT", root.path());
        }
        let profile = GdlProviderProfile::from_env()
            .expect("complete profile")
            .expect("configured profile");
        assert_eq!(profile.base_url, "https://provider.example/v1/stream");
        assert_eq!(profile.model, "server-model");
        assert_eq!(profile.secret_file, std::path::Path::new("provider.key"));
        assert_eq!(profile.secret_root, root.path());
        for (key, value) in previous {
            if let Some(value) = value {
                unsafe { std::env::set_var(key, value) };
            } else {
                unsafe { std::env::remove_var(key) };
            }
        }
    }
}

// ── brain-coder: the coding path's env vocabulary ─────
// Empty reads are the posture, not an error (the crate's own defaults
// hold); an unknown value refuses boot-side callers fail-closed.

/// The time one `exec` call of a coding run may take, in seconds:
/// `BRAIN_CODER_EXEC_TIMEOUT_SECS`, default 300, clamped to 1..=1800. A
/// build and test run needs minutes, not the engine default's 25 s; the
/// run's own wall cap still bounds the whole run. Unset or empty reads
/// as the default; a value that is not a whole number of seconds is an
/// error naming the knob (hardening B7: it used to read as the default,
/// so `5m` silently meant 300 s), and a coding run then refuses exec.
pub fn coder_exec_timeout() -> Result<std::time::Duration, String> {
    const DEFAULT: u64 = 300;
    let raw = std::env::var("BRAIN_CODER_EXEC_TIMEOUT_SECS").unwrap_or_default();
    let raw = raw.trim();
    let secs = if raw.is_empty() {
        DEFAULT
    } else {
        raw.parse::<u64>().map_err(|_| {
            "exec refused: BRAIN_CODER_EXEC_TIMEOUT_SECS is not a whole number of seconds"
                .to_owned()
        })?
    };
    Ok(std::time::Duration::from_secs(secs.clamp(1, 1800)))
}

/// Whether a chat coding run is offered the mediated `exec` tool:
/// `BRAIN_CODING_EXEC=1`. Off by default. It also needs a non-empty
/// `BRAIN_ENGINE_EXEC_ALLOWLIST`; with none, every command is refused,
/// so the tool is not offered at all.
pub fn coding_exec_enabled() -> bool {
    std::env::var("BRAIN_CODING_EXEC").is_ok_and(|v| v.trim() == "1")
}

/// The projects a coding run may touch (the coding path in one
/// conversation, C0-3): `BRAIN_CODING_PROJECTS`, a JSON array of
/// `{"name": "...", "root": "/absolute/path"}`. Registered by the
/// operator; nothing is discovered, and the list is EMPTY by default, so
/// on a fresh install no message can become a coding run. Read per call:
/// settings change without a restart, as the other env-backed seams.
pub fn coding_projects() -> Vec<crate::service::chat_route::RegisteredProject> {
    let Ok(raw) = std::env::var("BRAIN_CODING_PROJECTS") else {
        return Vec::new();
    };
    let Ok(list) = serde_json::from_str::<Vec<serde_json::Value>>(&raw) else {
        return Vec::new();
    };
    list.into_iter()
        .filter_map(|v| {
            let name = v.get("name")?.as_str()?.trim();
            let root = v.get("root")?.as_str()?.trim();
            if name.is_empty() || root.is_empty() {
                return None;
            }
            Some(crate::service::chat_route::RegisteredProject {
                name: name.to_owned(),
                root: root.to_owned(),
            })
        })
        .collect()
}

/// The coding engine the route drives (C0-1): the live wire the operator
/// names — `BRAIN_CODER_WIRE`, `BRAIN_CODER_BASE_URL`, `BRAIN_CODER_MODEL`
/// and the optional `BRAIN_CODER_API_KEY_FILE`. The default is none, so
/// the route answers `coding_engine_unconfigured` until the operator
/// configures an engine; the pin check and the launch are the operator's
/// (the bench's `scripts/rp8-arm-pin-check.sh` enforces the first).
pub struct CodingEngine {
    pub wire: String,
    pub base_url: String,
    pub model: String,
    pub api_key_file: Option<std::path::PathBuf>,
}

/// The configured coding engine, or `None` when it is not configured.
pub fn coding_engine() -> Option<CodingEngine> {
    let wire = std::env::var("BRAIN_CODER_WIRE")
        .ok()
        .filter(|s| !s.trim().is_empty())?;
    let base_url = std::env::var("BRAIN_CODER_BASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())?;
    let model = std::env::var("BRAIN_CODER_MODEL")
        .ok()
        .filter(|s| !s.trim().is_empty())?;
    Some(CodingEngine {
        wire,
        base_url,
        model,
        api_key_file: std::env::var("BRAIN_CODER_API_KEY_FILE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::PathBuf::from),
    })
}

#[cfg(test)]
mod coding_route_tests {
    use super::*;

    struct Env(Vec<(&'static str, Option<String>)>);
    impl Drop for Env {
        fn drop(&mut self) {
            for (k, saved) in &self.0 {
                match saved {
                    Some(v) => unsafe { std::env::set_var(k, v) },
                    None => unsafe { std::env::remove_var(k) },
                }
            }
        }
    }

    fn set(key: &'static str, value: &str) -> Env {
        let saved = std::env::var(key).ok();
        unsafe { std::env::set_var(key, value) };
        Env(vec![(key, saved)])
    }

    fn unset(key: &'static str) -> Env {
        let saved = std::env::var(key).ok();
        unsafe { std::env::remove_var(key) };
        Env(vec![(key, saved)])
    }

    /// The coding exec budget: 300 s by default, clamped to 1..=1800, an
    /// unparseable value an error naming the knob.
    #[test]
    fn the_coder_exec_timeout_defaults_and_clamps() {
        use std::time::Duration;
        let _g = crate::test_support::lock_env();
        let _a = set("BRAIN_CODER_EXEC_TIMEOUT_SECS", "");
        assert_eq!(coder_exec_timeout(), Ok(Duration::from_secs(300)));
        let _b = set("BRAIN_CODER_EXEC_TIMEOUT_SECS", "90");
        assert_eq!(coder_exec_timeout(), Ok(Duration::from_secs(90)));
        let _c = set("BRAIN_CODER_EXEC_TIMEOUT_SECS", "0");
        assert_eq!(coder_exec_timeout(), Ok(Duration::from_secs(1)));
        let _d = set("BRAIN_CODER_EXEC_TIMEOUT_SECS", "99999");
        assert_eq!(coder_exec_timeout(), Ok(Duration::from_secs(1800)));
        let _e = set("BRAIN_CODER_EXEC_TIMEOUT_SECS", "soon");
        let err = coder_exec_timeout().expect_err("not a number");
        assert!(err.contains("BRAIN_CODER_EXEC_TIMEOUT_SECS"), "{err}");
    }

    /// Chat coding exec is off unless the operator writes exactly 1, and
    /// the chat envelope follows it.
    #[test]
    fn chat_coding_exec_is_opt_in() {
        let _g = crate::test_support::lock_env();
        unsafe { std::env::remove_var("BRAIN_CODING_EXEC") };
        assert!(!coding_exec_enabled());
        assert!(!crate::handlers::chat_coding::coding_envelope().exec);
        for off in ["0", "true", "yes", ""] {
            let _o = set("BRAIN_CODING_EXEC", off);
            assert!(!coding_exec_enabled(), "{off:?}");
        }
        let _on = set("BRAIN_CODING_EXEC", "1");
        assert!(coding_exec_enabled());
        assert!(crate::handlers::chat_coding::coding_envelope().exec);
    }

    /// Empty by default: a fresh install has no registered project.
    #[test]
    fn no_projects_are_registered_by_default() {
        let _g = crate::test_support::lock_env();
        let _e = unset("BRAIN_CODING_PROJECTS");
        assert!(coding_projects().is_empty());
    }

    #[test]
    fn registered_projects_parse_and_malformed_entries_drop() {
        let _g = crate::test_support::lock_env();
        let _e = set(
            "BRAIN_CODING_PROJECTS",
            r#"[{"name":"garden log","root":"/tmp/garden"},{"name":"","root":"/x"},{"name":"no root"}]"#,
        );
        let p = coding_projects();
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!(p[0].name, "garden log");
        assert_eq!(p[0].root, "/tmp/garden");
    }

    #[test]
    fn the_engine_is_unconfigured_until_all_three_are_set() {
        let _g = crate::test_support::lock_env();
        let _a = set("BRAIN_CODER_WIRE", "openai-completions");
        let _url = unset("BRAIN_CODER_BASE_URL");
        let _model = unset("BRAIN_CODER_MODEL");
        assert!(coding_engine().is_none(), "a wire alone is not an engine");
        let _b = set("BRAIN_CODER_BASE_URL", "http://127.0.0.1:8080");
        let _c = set("BRAIN_CODER_MODEL", "arm-2");
        let e = coding_engine().expect("all three set");
        assert_eq!(e.wire, "openai-completions");
        assert_eq!(e.base_url, "http://127.0.0.1:8080");
        assert_eq!(e.model, "arm-2");
    }
}
