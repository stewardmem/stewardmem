//! A3 error-taxonomy audit: every error type, one table, machine-checked.
//!
//! Why a table, not prose: error types are the failure contract — each one
//! decides what an operator (or an attacker probing the seam) learns when
//! something breaks. An unlisted error enum is an unreviewed failure story:
//! does it render via `Display` (operator-safe, fixed strings) or does it
//! leak `Debug` internals (paths, SQL, key material) to a client? This test
//! fails when an unlisted error enum appears, forcing its author to classify
//! it (name → file → category → renderer) in [`KNOWN_ERRORS`] before merge.
//!
//! Renderer rule (the security property):
//! * `display` — the file contains `impl ... Display ... for {Name}`. The
//!   messages are fixed strings; no variant formats raw internals.
//! * `http-envelope` — renders through `IntoResponse` (status + envelope),
//!   never through `Display`. Only [`AppError`] (the legacy HTTP type).
//! * `gap` — listed in [`KNOWN_GAPS`] with a reason. The test pins the gap
//!   set EXACTLY: fixing the gap without removing its entry fails (stale
//!   acceptance), and a new gap without an entry fails (silent rot).
//!
//! Method: source-scan over `src/` in the `dup_guard` idiom. New file only —
//! nothing under `src/` changes for the audit itself (the two `Display`
//! impls this audit produced live beside their enums, not here).

use std::path::{Path, PathBuf};

/// (error type, file relative to `src/`, failure category, renderer).
/// Categories are coarse and security-shaped: `auth` (identity decisions),
/// `storage` (where bytes live), `input` (request-derived), `integrity`
/// (hashes/keys/vectors), `service` (operator workflows), `workflow`
/// (governed lanes), `http` (the wire envelope).
const KNOWN_ERRORS: &[(&str, &str, &str, &str)] = &[
    // The coding run's project resolution. `input`: the name is the
    // request's. The Display is the refusal's fixed message, the same one
    // the route answers with — no path, no secret.
    ("ResolveError", "service/chat_coding.rs", "input", "display"),
    // The approval's apply of a coding run's change set. `workflow`: a
    // governed lane's refusal. The Display is a fixed string plus the
    // repo-relative path the refusal is about; the internal cause of a
    // failed or malformed apply goes to the log, never the wire.
    (
        "ApplyError",
        "service/coding_change_set.rs",
        "workflow",
        "display",
    ),
    (
        "BridgeError",
        "agentloop/bridge_afm.rs",
        "provider",
        "display",
    ),
    // The executor seam's refusal. `workflow` category: the governed coding
    // lane. The Display is label-only by pin — no secret, no path, no
    // newline — and the body's verdict rides the outcome enum, not the error.
    (
        "ExecutorError",
        "agentloop/executor.rs",
        "workflow",
        "display",
    ),
    ("LoadError", "auth/jwks.rs", "auth", "display"),
    ("AuthError", "auth/jwt.rs", "auth", "display"),
    ("RefreshError", "auth/revocation.rs", "auth", "display"),
    (
        "StorageLayoutError",
        "storage_layout.rs",
        "storage",
        "display",
    ),
    // C2 (plan 28): the pack chain's refusals. SigError is integrity by
    // nature (keys/keynums/prehashes — the two-key law's vocabulary);
    // ArchiveError is input (caller-derived bytes: traversal, corruption,
    // unsupported tar entries — every arm names the entry it died at).
    ("SigError", "packs/signature.rs", "integrity", "display"),
    ("ArchiveError", "packs/archive.rs", "input", "display"),
    ("EmbedError", "embed.rs", "integrity", "display"),
    (
        "AppError",
        "server/router/memory.rs",
        "http",
        "http-envelope",
    ),
    ("QueryDocError", "search/query.rs", "input", "display"),
    (
        "DomainRegistryError",
        "domain_registry.rs",
        "storage",
        "display",
    ),
    ("ChainKeyError", "audit/mod.rs", "integrity", "display"),
    ("AuditWriteError", "audit/mod.rs", "integrity", "display"),
    ("MeshError", "workflow/mesh.rs", "workflow", "display"),
    ("ValetError", "workflow/valet.rs", "workflow", "display"),
    ("ChannelError", "workflow/channel.rs", "workflow", "display"),
    ("ParcelError", "workflow/parcels.rs", "workflow", "display"),
    ("ShiftError", "workflow/shifts.rs", "workflow", "display"),
    ("OutboxError", "workflow/outbox.rs", "workflow", "display"),
    ("CrewError", "workflow/crew.rs", "workflow", "display"),
    // The deferral decision's error. `workflow` category: it refuses a case
    // rather than failing a write, so it is a governed-lane outcome.
    (
        "DeferralError",
        "workflow/confidence.rs",
        "workflow",
        "display",
    ),
    ("OfferError", "workflow/relay.rs", "workflow", "display"),
    ("TokenError", "ump_integrity.rs", "auth", "display"),
    ("PurgeError", "service/purge.rs", "service", "display"),
    // The shared-chunk core: the rusqlite or audit failure's own text, never
    // a chunk's content or a writer's name.
    (
        "SupportError",
        "service/chunk_support.rs",
        "service",
        "display",
    ),
    // The scaffold registry's act boundary (SI0 S3). `service`: the Display
    // names the cause plainly — Input carries only the caller's malformed
    // closed-vocabulary word (never stored content), Database the rusqlite
    // text verbatim (the ChatSessionError precedent), Audit the audit
    // failure's own text — and the refusal codes ride the outcome enum, not
    // the error.
    (
        "ScaffoldActError",
        "service/scaffold.rs",
        "service",
        "display",
    ),
    // The quarantine-by-id core. `gap`, not `display`: the router maps every
    // variant to `AppError` explicitly (404 / 403 / 409 / 500) and never
    // formats this type. `NotFound` and `PurgeForbidden` must share one answer
    // on the release path, so a free-form Display could only invite the
    // existence oracle the mapping avoids.
    ("QuarantineError", "service/quarantine.rs", "service", "gap"),
    ("GateError", "service/review.rs", "input", "display"),
    ("IngestError", "service/ingest.rs", "input", "display"),
    ("DsarError", "service/dsar.rs", "service", "display"),
    (
        "RetentionError",
        "service/retention.rs",
        "service",
        "display",
    ),
    // The routing seam's refusal. `service` category: every variant names a cause
    // and none interpolates a stored verdict, so the Display is operator-safe.
    ("RoutingError", "service/routing.rs", "service", "display"),
    // The chat-session core's refusal. `service` category: the Display names
    // the cause plainly (invalid key/label shape, not-found without an index,
    // storage with the rusqlite text) and never formats stored turn content —
    // the handler maps SessionNotFound onto the probe-blind 404.
    (
        "ChatSessionError",
        "service/chat_sessions.rs",
        "service",
        "display",
    ),
    (
        "ChatInterviewError",
        "service/chat_interview.rs",
        "service",
        "display",
    ),
    ("AnswerError", "workflow/state.rs", "workflow", "display"),
    // The day sheet's work-entry core (plan 01). `service` category: the
    // Display names the cap, the day's shape, or the closed kind list —
    // fixed strings, never stored entry text (the ChatSessionError
    // precedent); the handler maps NotFound onto the probe-blind 404.
    (
        "WorkEntryError",
        "service/work_entries.rs",
        "service",
        "display",
    ),
    // The day sheet's targets core (plan 02). `service` category: the
    // Display names the closed kind/state lists, the byte ceilings, or the
    // day's shape — fixed strings, never a target label (the same
    // precedent); the handler maps NotFound onto the probe-blind 404.
    (
        "WorkTargetError",
        "service/work_targets.rs",
        "service",
        "display",
    ),
    ("JobError", "service/jobs.rs", "service", "display"),
    ("GrantError", "service/grants.rs", "service", "display"),
    ("WfmError", "bin_common/wfm_import.rs", "service", "display"),
    // IMPROVE04's extraction core. `service` category: the extraction
    // service's failure contract. Both render fixed-prefix strings — the
    // parse-error text (DocumentExtractError::InvalidPdf) is parser
    // diagnostic output (the ChatSessionError/rusqlite-text precedent), and
    // ChildExtractError's variants are literals by construction (the
    // child's internals are unknowable from the parent's seat).
    (
        "DocumentExtractError",
        "ingest_document.rs",
        "service",
        "display",
    ),
    (
        "ChildExtractError",
        "ingest_document.rs",
        "service",
        "display",
    ),
    // IMPROVE05's sidecar client. `service` category: the one-shot OCR
    // sidecar's failure contract as the parent sees it (the
    // ChildExtractError precedent — the child's internals are unknowable
    // from the parent's seat; the variants are fixed classifications, and
    // BadReply's text is a fixed framing-diagnostic).
    (
        "OcrSidecarError",
        "ingest_document.rs",
        "service",
        "display",
    ),
    // IMPROVE06's converter client. `service` category: the one-shot Tier-2
    // tool's failure contract as the parent sees it (the OcrSidecarError
    // shape): Failed's payload is the tool's BOUNDED stderr tail (512 bytes,
    // whitespace-collapsed in the constructor's helper — never raw tool
    // internals), and the other three variants are fixed classifications.
    ("ConverterError", "ingest_document.rs", "service", "display"),
    // IMPROVE07's scholarly adapters. `service` category: the publisher-API
    // fetch lane's failure contract as the parent sees it (the
    // OcrSidecarError shape — the API's internals are unknowable from the
    // parent's seat). Every variant is a fixed classification with a
    // fixed-prefix Display; no API bytes flow into any error string (the
    // GDL config error law — a refusal names the failure, never the
    // response that caused it).
    ("ScholarError", "scholar.rs", "service", "display"),
    // The drift census's operator-facing error. `service` category: it is a
    // cadence job's failure contract, and every variant is a fixed-prefix
    // string with the offending value interpolated by the CONSTRUCTOR, never by
    // a `Display` that would format raw internals from a stored variant.
    ("RunError", "census.rs", "service", "display"),
    ("SecretError", "secrets.rs", "service", "display"),
    ("ProviderSecretError", "secret_file.rs", "input", "display"),
    // IMPROVE08's research watch. `service` category: the feed-lane
    // failure contract as the operator sees it (the ScholarError shape —
    // feed bytes are untrusted data and never ride an error string; the
    // one interpolated variant, LaneHostRefused, carries the egress
    // screen's own fixed-shape reason for the OPERATOR's own host input,
    // and ArxivErrorEntry's payload is the API's protocol-level error id,
    // both rendered through fixed-prefix Display arms).
    ("WatchError", "watch.rs", "service", "display"),
];

/// Accepted renderer gaps: (error type, reason, owner). The test pins this
/// list exactly — see the module docs.
const KNOWN_GAPS: &[(&str, &str, &str)] = &[(
    "QuarantineError",
    "no Display by design: the router maps each variant to AppError \
         (404/403/409/500) and never formats it; NotFound and PurgeForbidden \
         share one answer so the route is not an id-existence oracle",
    "service",
)];

fn src_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_rs_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}

/// Top-level `pub enum {Name}` sites for every Name ending in `Error`
/// (the `singularity_pins` top-level idiom: indented items are methods or
/// nested types, never the error contract).
fn error_enum_sites(root: &Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    collect_rs_files(root, &mut files);
    let mut out = Vec::new();
    for f in &files {
        let text = match std::fs::read_to_string(f) {
            Ok(t) => t,
            Err(_) => continue,
        };
        for line in text.lines() {
            if line.starts_with(' ') || line.starts_with('\t') {
                continue;
            }
            let mut rest = line.trim_start();
            if let Some(after_pub) = rest.strip_prefix("pub ") {
                rest = after_pub.trim_start();
                if let Some(after_paren) = rest.strip_prefix('(')
                    && let Some(close) = after_paren.find(')')
                {
                    rest = after_paren[close + 1..].trim_start();
                }
            }
            if let Some(after_enum) = rest.strip_prefix("enum ") {
                let ident: String = after_enum
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if ident.ends_with("Error") {
                    let display = f
                        .strip_prefix(root)
                        .unwrap_or(f)
                        .to_string_lossy()
                        .to_string();
                    out.push((ident, display));
                }
            }
        }
    }
    out.sort();
    out
}

fn file_has_display(src_file: &Path, name: &str) -> bool {
    let text = match std::fs::read_to_string(src_file) {
        Ok(t) => t,
        Err(_) => return false,
    };
    // `impl Display for X`, `impl std::fmt::Display for X`, `impl fmt::Display
    // for X` — any path spelling counts; the property is "a Display impl
    // exists", not its import style.
    text.split("impl")
        .skip(1)
        .any(|block| block.contains("Display") && block.contains(&format!("for {name}")))
}

/// 1. The inventory is complete: the scanner's error-enum set equals the
///
/// table's name set. A new error type fails here until it is classified.
#[test]
fn taxonomy_covers_every_error_enum() {
    let root = src_root();
    let found = error_enum_sites(&root);
    let mut found_names: Vec<&str> = found.iter().map(|(n, _)| n.as_str()).collect();
    found_names.sort_unstable();
    let mut known_names: Vec<&str> = KNOWN_ERRORS.iter().map(|(n, _, _, _)| *n).collect();
    known_names.sort_unstable();
    assert_eq!(
        found_names, known_names,
        "error-enum set drifted — classify the newcomer in KNOWN_ERRORS \
         (found: {found_names:?}, table: {known_names:?})"
    );
    // Each table row points at the file that actually defines the enum.
    for (name, file, _, _) in KNOWN_ERRORS {
        let hits: Vec<&String> = found
            .iter()
            .filter(|(n, f)| n == name && f == file)
            .map(|(_, f)| f)
            .collect();
        assert_eq!(
            hits.len(),
            1,
            "{name} must be defined in exactly {file} (hits: {hits:?}) — \
             the enum moved; update the table deliberately"
        );
    }
}

/// 2. The renderer rule holds per row: `display` rows have a Display impl,
///
/// `http-envelope` rows render through IntoResponse, `gap` rows are exactly
/// the accepted gap set (no silent new gaps, no stale acceptances).
#[test]
fn every_error_renders_safely_or_is_a_pinned_gap() {
    let root = src_root();
    let gap_names: Vec<&str> = KNOWN_GAPS.iter().map(|(n, _, _)| *n).collect();
    for (name, file, _, renderer) in KNOWN_ERRORS {
        let path = root.join(file);
        match *renderer {
            "display" => assert!(
                file_has_display(&path, name),
                "{name} ({file}) is tabled as `display` but has no Display impl — \
                 add one (fixed strings, no internals) or re-table it"
            ),
            "http-envelope" => {
                let text = std::fs::read_to_string(&path).unwrap();
                assert!(
                    text.contains(&format!("IntoResponse for {name}")),
                    "{name} ({file}) is tabled as `http-envelope` but has no \
                     IntoResponse impl — the wire mapping moved; update the table"
                );
            }
            "gap" => assert!(
                gap_names.contains(name),
                "{name} ({file}) is tabled as `gap` but has no KNOWN_GAPS entry — \
                 every gap needs a reason + owner"
            ),
            other => panic!("{name}: unknown renderer {other:?} — fix the table"),
        }
    }
    // The gap set is exact: a fixed gap left listed fails (stale acceptance),
    // an unlisted gap fails above. Both directions ratchet toward zero gaps.
    for (name, reason, owner) in KNOWN_GAPS {
        let row = KNOWN_ERRORS
            .iter()
            .find(|(n, _, _, _)| n == name)
            .unwrap_or_else(|| panic!("KNOWN_GAPS lists {name} but KNOWN_ERRORS does not"));
        assert_eq!(
            row.3, "gap",
            "{name} is in KNOWN_GAPS but tabled as {:?} — pick one",
            row.3
        );
        assert!(
            !reason.is_empty() && !owner.is_empty(),
            "{name}: gap needs reason + owner"
        );
        let path = root.join(row.1);
        assert!(
            !file_has_display(&path, name),
            "{name} grew a Display impl but is still listed in KNOWN_GAPS — \
             remove the gap entry (the ratchet only moves toward zero)"
        );
    }
    eprintln!(
        "error taxonomy: {} types, {} pinned gap(s)",
        KNOWN_ERRORS.len(),
        KNOWN_GAPS.len()
    );
}
