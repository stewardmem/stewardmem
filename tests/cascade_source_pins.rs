//! Cascade source pins (round 17, S1) — the STANDALONE-compile class: every
//! pin here reads the tree at RUNTIME (no compile dependency on the
//! coordinator module), so the set is born red against the pre-S1 tree by
//! file-absence and greens in-commit (the TC-8 file-absence precedent).
//!
//! The TC-1/TC-6/TC-7 structural class:
//! - the coordinator module exists and registers in the agentloop;
//! - the coordinator never sends a `model` field (TC-6's AFM half: one
//!   session = one tier — the coordinator IS the AFM tier, and a `model`
//!   field on its wire would be the mid-session-swap shape);
//! - the guided route schema rides the round-14 wire (the `schema` turn
//!   field), never a new socket;
//! - the audit kind lands as ONE enum variant + its `as_str` arm (the
//!   `AuditKind::DocCorrection` precedent, external_claim_pins.rs:1144);
//! - the classify path writes its audit row (TC-7) through the existing
//!   `audit::record` door;
//! - no direct memory write anywhere in the coordinator (TC-1: cascade
//!   output lands as a returned VALUE — the module carries no INSERT and
//!   no proposal write of its own).

use std::path::Path;

const MODULE: &str = "src/agentloop/cascade.rs";
const MOD_RS: &str = "src/agentloop/mod.rs";
const AUDIT_RS: &str = "src/audit/mod.rs";

/// The byte offset of the first `#[cfg(test)]` that gates a module (an
/// item-level `#[cfg(test)]` on a helper is production-file text, not the
/// test region's start).
fn test_mod_start(src: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = src[from..].find("#[cfg(test)]") {
        let at = from + i;
        let rest = src[at + "#[cfg(test)]".len()..].trim_start();
        let rest = rest
            .strip_prefix("pub(crate) ")
            .or_else(|| rest.strip_prefix("pub "))
            .unwrap_or(rest);
        if rest.starts_with("mod ") {
            return Some(at);
        }
        from = at + 1;
    }
    None
}

fn read(p: &str) -> String {
    let manifest = env!("CARGO_MANIFEST_DIR");
    let full = Path::new(manifest).join(p);
    std::fs::read_to_string(&full).unwrap_or_else(|e| panic!("source pin read {p}: {e}"))
}

/// The module's PRODUCTION section (everything before the first cfg(test)
/// mod) — the module-shape laws (the async surface, the model assignments,
/// the http surface) hold there; the test modules legitimately add their
/// own (the pins and the S5 witness).
fn production_src() -> String {
    {
        let src = read(MODULE);
        let end = test_mod_start(&src).unwrap_or(src.len());
        src[..end].to_string()
    }
}

#[test]
fn tc1_module_exists_and_registers_in_the_agentloop() {
    let src = read(MODULE);
    assert!(
        src.contains("pub(crate) enum RouteDecision"),
        "the route decision must be a typed enum in the coordinator module"
    );
    let mod_rs = read(MOD_RS);
    assert!(
        mod_rs.contains("pub(crate) mod cascade;"),
        "the coordinator must register in src/agentloop/mod.rs"
    );
}

#[test]
fn tc6_coordinator_never_sends_a_model_field() {
    // One session = one tier (TC-6), BOTH halves: the coordinator's
    // classification turn stays `model: None` (absent = afm3-core by the
    // bridge's own law) and the writer turn carries exactly the configured
    // cascade writer tier — one model per tier turn, from its own seam, so
    // a mid-session swap is never expressible. The grep-law shape (the
    // docling shim's structural-pin precedent).
    let src = production_src();
    assert!(
        src.contains("model: None"),
        "the coordinator's classification turn must set model: None (the \
         bridge writes the wire key only when Some — None IS the wire \
         absence, absent = afm3-core by the bridge's own law)"
    );
    // The WRITER tier (S3) carries ITS tier's model — exactly one model
    // assignment per tier turn, each from its own seam, so a mid-session
    // swap is never expressible (one session = one tier, both halves).
    assert!(
        src.contains("model: crate::config::cascade_writer_model()"),
        "the writer turn must carry the configured cascade writer tier — \
         the T3 half of one-session-one-tier (the Option rides the BridgeTurn \
         directly; the child validates the vocabulary)"
    );
    // Exactly FOUR `model:` field lines — THREE wire assignments (one per
    // tier turn: the coordinator's None = absent/afm3-core, the writer's
    // configured tier, T4's provider profile) plus ONE stamp (the
    // FrontierProposal's own model field — TC-7's model-that-served, an
    // audit fact, not a wire assignment). Any other is an unnamed tier
    // sneaking in.
    assert!(!src.contains("model: Some("), "no literal Some model");
    let assigned = src
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            t.starts_with("model: None")
                || t.starts_with("model: crate::config::cascade_writer_model()")
                || t.starts_with("model: profile.model.clone()")
        })
        .count();
    assert_eq!(
        assigned, 4,
        "three wire assignments (T1's None + T3's configured tier + T4's \
         provider profile) plus the proposal's own stamp"
    );
}

#[test]
fn tc2_route_schema_rides_the_documented_wire() {
    let src = production_src();
    assert!(
        src.contains("schema:"),
        "the route classification must ride the round-14 schema turn field"
    );
    assert!(
        src.contains("answer_from_memory")
            && src.contains("read_more")
            && src.contains("synthesize")
            && src.contains("escalate_frontier"),
        "the four-case roster must be named in the coordinator"
    );
    // No raw socket, no unscreened client: T1's only egress is the bridge
    // child (stdio); the module's ONE http reference is the screened
    // provider door T4 constructs through (the SSRF screen lives inside
    // HttpProvider::new).
    assert!(
        !src.contains("TcpStream") && !src.contains("reqwest"),
        "no raw sockets and no unscreened client anywhere in the module"
    );
    // Every http reference is the screened provider door's own path —
    // no bare http:: and no other client crate.
    assert_eq!(
        src.matches("http::").count(),
        src.matches("provider_http::").count(),
        "the only http surface is the screened provider door"
    );
    assert!(src.contains("provider_http::HttpProvider::new(cfg)"));
}

#[test]
fn tc7_audit_kind_is_one_variant_plus_one_arm() {
    let audit = read(AUDIT_RS);
    assert!(
        audit.contains("Cascade,"),
        "AuditKind gains the Cascade variant (the DocCorrection precedent)"
    );
    assert!(
        audit.contains(r#""cascade""#),
        "the variant's as_str arm names it"
    );
    let src = read(MODULE);
    assert!(
        src.contains("AuditKind::Cascade"),
        "the classify path must write its audit row through the existing \
         audit::record door"
    );
    assert!(
        src.contains("audit::record"),
        "the row rides audit::record (no private audit write)"
    );
}

#[test]
fn tc1_no_memory_write_in_the_coordinator() {
    // Cascade output lands as a returned VALUE; the coordinator performs no
    // INSERT of its own (memory entry is HITL-only, the gate law).
    let src = read(MODULE);
    for banned in [
        "INSERT INTO chunks",
        "INSERT INTO proposals",
        "ingest_proposal",
        "create_proposal",
    ] {
        assert!(
            !src.contains(banned),
            "the coordinator must not write memory or proposals ({banned})"
        );
    }
}

#[test]
fn tc3_the_reader_is_model_absent_by_construction() {
    // TC-3's structural law: NO model import anywhere in the reader's path.
    // The module's ONE async function is T1's classify_route (the bridge
    // turn) — the reader adds NO async surface at all, so it cannot call a
    // model; and the module names no model-serving wire anywhere.
    let src = production_src();
    // The module carries exactly FOUR async fns
    // — one per tier turn plus the writer drain. (The cfg(test) modules —
    // the pins and the S5 witness — are excluded: the scan stops at the
    // first cfg(test) mod.)
    let src = src[..test_mod_start(&src).unwrap_or(src.len())].to_string();
    // The module carries the tier turns' async surface — T1's classify_route,
    // T3's writer_turn, T4's escalate_frontier, each the ONLY async surface
    // of its tier — plus round 18 §2's `drain_writer_turn` (the
    // writer-refusal law): a channel consumer mapping the writer turn's OWN
    // events into named outcomes, model-absent like the reader. THE LAW'S
    // SUBSTANCE IS UNCHANGED: the READER (T2) adds none — it is pure
    // functions over fetched results, structurally unable to call a model —
    // and the drain adds no model surface either (it consumes the writer's
    // already-opened channel; it never constructs a request). (The roster
    // gained the drain when round 18 §2 landed it; the pin was left red by
    // that commit and the roster is repaired here, ownership named.)
    let async_fns: Vec<String> = src
        .lines()
        .filter(|l| l.contains("async fn"))
        .filter_map(|l| {
            let name = l.split("async fn").nth(1)?.trim();
            let name = name.split('(').next()?.trim();
            Some(name.to_string())
        })
        .collect();
    assert_eq!(
        async_fns,
        vec![
            "classify_route".to_string(),
            "writer_turn".to_string(),
            "escalate_frontier".to_string(),
            "drain_writer_turn".to_string(),
        ],
        "the cascade's async surface is exactly the three named tier turns \
         by name — the reader stays model-absent"
    );
    for banned in ["chat/completions", "MlxOut", "embed("] {
        assert!(
            !src.contains(banned),
            "the cascade module must not name a model-serving wire ({banned})"
        );
    }
}

#[test]
fn s2_the_reader_rides_the_substrate_caps_not_new_ones() {
    // The reader's limits come from the substrate (BRAIN_RECALL_* at the
    // run_recall call the caller makes) and the packer's preregistered
    // caps — the module must not invent a second recall implementation.
    let src = read(MODULE);
    assert!(
        src.contains("EVIDENCE_MAX_HITS")
            && src.contains("EVIDENCE_HIT_CAP_CHARS")
            && src.contains("EVIDENCE_TOTAL_CAP_CHARS"),
        "the packer's caps are named constants (S0's preregistered law)"
    );
    assert!(
        src.contains("wrap_fenced"),
        "the evidence block rides the kernel's own fence"
    );
}

#[test]
fn tc5_audit_precedes_network_and_output_is_proposal() {
    // TC-5's audit law, structurally: in the escalation orchestrator the
    // BEFORE-network row's call site appears BEFORE the provider call's
    // construction, and the outcome row names the proposal kind
    // proposal-never-memory (TC-1's law at the T4 boundary).
    let src = read(MODULE);
    let audit_idx = src
        .find("audit_frontier_request(conn, &grant.reason, &query_sha)")
        .expect("the orchestrator writes the request row");
    let provider_idx = src
        .find("HttpProvider::new(cfg)")
        .expect("the provider call");
    assert!(
        audit_idx < provider_idx,
        "the request row precedes the provider construction — the audit \
         precedes the network call"
    );
    assert!(
        src.contains("\"proposal_kind\": \"proposal-never-memory\""),
        "the outcome row names the proposal kind (never memory)"
    );
}

#[test]
fn tc5_no_allowlist_no_session_scope() {
    // The per-task law: the module carries no allowlist surface — no
    // "remember", no session-scoped grant cache, no set-based grant store.
    let src = read(MODULE);
    for banned in [
        "allowlist",
        "grant_cache",
        "PERMITTED_TASKS",
        "remembered_grants",
    ] {
        assert!(
            !src.contains(banned),
            "the escalation must not carry an allowlist or remember-me \
             surface ({banned})"
        );
    }
    // The grant is a constructed VALUE with a reason — the only way in.
    assert!(
        src.contains("pub(crate) struct EscalationGrant"),
        "the grant is a typed per-task value"
    );
    assert!(
        !src.contains("impl Default for EscalationGrant"),
        "the grant must not be defaultable (a silent grant is a cached one)"
    );
}

#[test]
fn tc5_the_provider_rides_the_screened_door() {
    // The frontier's only network door is HttpProvider — the SSRF screen
    // lives inside its `new` (at construction), the client is
    // redirect-none; no raw socket anywhere in the module.
    let src = read(MODULE);
    assert!(
        src.contains("HttpProvider::new(cfg)"),
        "the escalation constructs through HttpProvider::new (the SSRF \
         screen at construction)"
    );
    assert!(
        !src.contains("TcpStream"),
        "no raw sockets in the cascade module"
    );
}

// ── round 21 · the served-chat repair ───────────────────────────────────────

/// S2 — THE WRITER'S BUDGET IS THE CEILING, NEVER THE REQUEST DEFAULT. The
/// truncation witness (2026-11-15, the serving kernel): a synthesis turn at
/// the chat request's 512 default died mid-sentence at 223 chars with an
/// `abstained` verdict — the visible answer competes with the MLX think
/// block for the same budget. The writer call site carries
/// `WRITER_RESPONSE_TOKENS` (= MAX_RESPONSE_TOKENS, the child's own clamp
/// ceiling — the `provider_afm.rs` mirror pin owns that string; the kernel
/// may never exceed it), and the REQUEST path's 512 default stays untouched
/// (the AFM tier keeps its ceiling).
#[test]
fn s2_the_writer_budget_is_the_ceiling_not_the_request_default() {
    let chat = read("src/handlers/chat.rs");
    assert!(
        chat.contains("const WRITER_RESPONSE_TOKENS: i64 = MAX_RESPONSE_TOKENS;"),
        "the writer budget is the ceiling constant, derived from the child's clamp bound"
    );
    assert!(
        chat.contains("max_response_tokens: Some(WRITER_RESPONSE_TOKENS),"),
        "the writer call site carries the writer budget, never the request default"
    );
    // The single call-site law: the AFM-tier bridge turn (:1282) keeps the
    // request's own budget — exactly ONE Some(WRITER_RESPONSE_TOKENS) site.
    assert_eq!(
        chat.matches("Some(WRITER_RESPONSE_TOKENS)").count(),
        1,
        "exactly one writer-budget call site — the request path is untouched"
    );
    assert!(
        chat.contains("Some(max_response_tokens)"),
        "the request path's own budget still flows to the AFM tier"
    );
    assert!(
        chat.contains("the truncation witness"),
        "the law's comment names the witness that demanded it"
    );
}

/// S4 — THE ROUTE GUARD: the verbatim evidence-as-answer arm fires ONLY when
/// the route IS answer_from_memory AND the query is not synthesis-shaped AND
/// the confidence stands at or above the preregistered ROUTE_ANSWER_FLOOR
/// (0.5 — the same constant family as ESCALATE_CONFIDENCE_THRESHOLD). The
/// misroute witness (2026-11-15): a synthesis-shaped query routed
/// answer_from_memory at 0.02 served the top hit VERBATIM. The escalation
/// law is UNTOUCHED — escalation_due reads the same confidence as before;
/// only the executor's route choice gains the guard. Falsifier F4's
/// discipline: the guard is lexical and deterministic — NO numeric transform
/// of the reported confidence exists anywhere in the parse path.
#[test]
fn s4_the_verbatim_arm_is_gated_by_shape_and_floor() {
    let cascade = read(MODULE);
    assert!(
        cascade.contains("pub(crate) const ROUTE_ANSWER_FLOOR: f64 = 0.5;"),
        "the floor is the preregistered 0.5, the escalation threshold's family"
    );
    assert!(
        cascade.contains("pub(crate) fn synthesis_shaped(query: &str) -> bool"),
        "the predicate is a pure lexical function in the coordinator"
    );
    for marker in [
        " and what ",
        "compare",
        " vs ",
        " with it ",
        "difference between",
    ] {
        assert!(
            cascade.contains(&format!("\"{marker}\"")),
            "the preregistered marker {marker:?} rides the predicate"
        );
    }
    let chat = read("src/handlers/chat.rs");
    assert!(
        chat.contains("&& !crate::agentloop::cascade::synthesis_shaped(&message)")
            && chat.contains(
                "&& route_call.confidence >= crate::agentloop::cascade::ROUTE_ANSWER_FLOOR"
            ),
        "the executor gates the verbatim arm on BOTH the shape and the floor"
    );
    assert!(
        chat.contains("route guard refused the verbatim path"),
        "the refusal is LOUD and named"
    );
    // F4's hard line: the reported confidence is never transformed.
    assert!(
        !cascade.contains("confidence / 100")
            && !cascade.contains("confidence * 100")
            && !cascade.contains("rescale"),
        "no numeric transform of the model's reported confidence — the F4 law"
    );
    // The escalation law untouched: the pure trigger, unchanged in place.
    assert!(
        cascade.contains(
            "pub(crate) fn escalation_due(t1_confidence: f64, threshold: f64, t3_abstained: bool) -> bool {\n    t1_confidence < threshold && t3_abstained\n}"
        ),
        "escalation_due keeps its exact preregistered conjunctive shape"
    );
}
