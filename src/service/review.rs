//! The proposal-review core — the `proposals` table's complete storage story.
//!
//! Extracted from `service::gate` (the piggyback rule: the release that makes
//! the review queue domain-scoped FOR REAL also names the surface's core).
//! ONE aggregate, ONE module: the review-queue page read
//! (status filter + `since` window + optional `domain` clamp + the `LIMIT`
//! ceiling), the creation insert (now stamping the residency label + optional
//! title), the decision CASes (approve / reject / translate / TTL-expire), the
//! edit path, and the review deadline/SLA derivation.
//!
//! The KCS/promotion/export machinery stays in [`super::gate`]; the review
//! WIRE stays handler-side by contract: `review_digest` (the approve-verb
//! binding), `sanitize_read`/PII masking (the read seam), the screen-verdict
//! BADGE recomputation at emission, and every HTTP status mapping. This module
//! returns the stored forms; the handler shapes what the reviewer sees.
//!
//! Error `Display` carries the exact pre-extraction message text; the
//! handler wraps it unchanged in its internal-error form.

use std::fmt;

use rusqlite::{
    Connection, OptionalExtension as _, Transaction, TransactionBehavior, params, params_from_iter,
};

/// Max proposals returned per review page. Bounded so a runaway queue can't
/// unbounded a response. The cap rides the core so every future caller of
/// [`pending_page`] inherits it (the fence holds of the FUNCTION).
pub(crate) const MAX_PROPOSALS: usize = 200;

/// A storage failure. `Database`'s Display carries the exact pre-move
/// message; the handler wraps it unchanged in its internal-error form.
/// `ExportTooLarge` is the export cap (SP-S9): the bundle being
/// built crossed its byte ceiling and the build refused BEFORE materializing
/// more of it — the handler maps it to the named 507.
#[derive(Debug)]
pub enum GateError {
    Database(String),
    ExportTooLarge {
        /// Bytes materialized when the build stopped.
        built: u64,
        /// The configured ceiling (`BRAIN_EXPORT_MAX_BYTES`, default 1 GiB).
        cap: u64,
    },
}

impl fmt::Display for GateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GateError::Database(m) => f.write_str(m),
            GateError::ExportTooLarge { built, cap } => write!(
                f,
                "export_too_large: the export bundle reached {built} bytes, \
                 past the {cap}-byte cap"
            ),
        }
    }
}

impl From<rusqlite::Error> for GateError {
    fn from(e: rusqlite::Error) -> Self {
        GateError::Database(e.to_string())
    }
}

/// One row of the human review queue, in its STORED form. The handler adds
/// the reader-dependent layers after the read: `content_digest` (the
/// approve-verb binding) and the `sanitize_read` pass over every emitted
/// text field.
#[derive(Debug, serde::Serialize)]
pub struct ProposalView {
    pub id: i64,
    pub kind: String,
    /// the READ-canonical form — `sanitize_read` of the
    /// stored row (redact → markdown-ref → invisible strip), i.e. the exact bytes
    /// recall will emit. Every review read returns this, so the reviewer sees
    /// what the system will later recall. Stored bytes stay verbatim (evidence
    /// fidelity in /export + DSAR); this is the display boundary only.
    pub content: String,
    /// `sha256_hex(review_digest(content))` — the
    /// stable, reader-independent fingerprint of the canonical form the approve
    /// verb binds to. Present iff the row was served through a principal-aware
    /// read (list/edit); empty in the bare-`Connection` unit path.
    #[serde(default)]
    pub content_digest: String,
    pub source: Option<String>,
    pub source_prompt: Option<String>,
    pub authority: Option<f32>,
    pub novelty: f32,
    pub conflict_with: Option<i64>,
    pub salience: f32,
    pub created_at: i64,
    /// the injection-screen verdict for `content`,
    /// recomputed deterministically at read time. `clean` or `quarantine` only
    /// (`reject` is never persisted — see the propose handler).
    pub screen_verdict: String,
    /// unix ts of the last content rewrite, `None` if the
    /// pending proposal was never edited. Keys the review badge + read-time view.
    pub edited_at: Option<i64>,
    /// when this proposal ages out of the review window
    /// (unix ts), derived server-side as `created_at + TTL`. The review queue
    /// ticks against this absolute deadline, so an operator override of
    /// `BRAIN_PROPOSAL_TTL_SECS` is authoritative (no client TTL guess).
    pub expires_at: i64,
    /// the SLA band boundaries (secs of remaining life), a
    /// mirror of the alert watcher's `ALERT_WARN_SECS`/`ALERT_CRITICAL_SECS` so
    /// the client colors its countdown from the same thresholds as the server.
    pub warn_secs: i64,
    pub critical_secs: i64,
    /// unix ts of the decision (approve/reject/expire),
    /// `None` while the proposal is still pending. Exposed so a consumer can
    /// compute a decision-latency (`decided_at - created_at`) — the reviewer
    /// calibration signal. The column was written but never read (until this reader).
    #[serde(default)]
    pub decided_at: Option<i64>,
    /// the agent whose interaction produced the candidate.
    /// `None` for loopback/opaque (unowned) writes. Keys the supervisor's owner
    /// scope (role `manages`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// the supervisor's coaching note (set via the coach
    /// verb). `None` until coached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qa_note: Option<String>,
    /// the QA scorecard composed from the proposal's
    /// owner + trace signals. Advisory (never gates approve).
    #[serde(default)]
    pub qa_score: i64,
    /// the residency label the queue scopes by (Triage). Stamped at creation
    /// from the acting principal's domain context; parcels stamp the TARGET
    /// domain; pre-Triage rows read 'global' forever (backfill by default —
    /// provenance beats guessing). Always serialized so every consumer can
    /// scope on it.
    pub domain: String,
    /// the optional title the caller supplied at creation (autocapture source
    /// title, parcel row title). Sanitized at the read seam like every emitted
    /// text field; absent for bodies without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The PATH-ASSIGNED provenance
    /// marker — which producer path wrote this proposal, stamped at the
    /// producer's INSERT from the CALLING CONTEXT (the wire cannot set it;
    /// `ProposalRequest` carries no such field). Closed vocabulary
    /// operator|agent|watch|legacy; pre-marker rows read `legacy`. The
    /// approver SEES "this text was written by the model and passed gate X"
    /// beside the canonical content — the marker informs the human decision,
    /// it never gates it (HITL sacred).
    pub derived_from: String,
    /// The kernel-set producer/gate reference (the run, lane,
    /// case, or path label the filing context held). None where the path
    /// carries no stable subject id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub producer_ref: Option<String>,
    /// The GRAD arm: the size of the pending cohort THIS row's
    /// producer/gate reference shares (self included), computed by one
    /// deterministic GROUP BY over the same filtered set the page shows.
    /// Rows whose reference is unique read 1 — a batch shows when the page
    /// sees >= 2. Decomposition-across-operations files poison as N
    /// individually-innocuous rows; the grouping makes the batch VISIBLE at
    /// decision time. It informs the human; it never gates (HITL sacred).
    #[serde(default)]
    pub shared_pending_count: u32,
}

pub(crate) fn proposal_verdict(
    kind: &str,
    content: &str,
    title: &str,
) -> crate::screen::ScreenResult {
    match crate::screen::screen(content, title) {
        crate::screen::ScreenResult::Clean => packed_text_verdict(kind, content, title),
        held => held,
    }
}

fn packed_text_verdict(kind: &str, content: &str, title: &str) -> crate::screen::ScreenResult {
    use crate::screen::ScreenResult;
    use crate::service::coding_change_set::{ChangeSetBody, PROP_KIND_CODING_CHANGE_SET};
    let fields = |text: &str, heading: &str| {
        let packed: serde_json::Value = serde_json::from_str(content).ok()?;
        let word = |field: &str| packed[field].as_str().map(str::to_string);
        Some((word(text)?, word(heading)?, true))
    };
    let packed = match kind {
        crate::workflow::kcs::KIND_TRANSLATE => fields("body_md", "title"),
        crate::workflow::channels::PROP_KIND_CHANNEL_TEMPLATE => fields("body", "template"),
        crate::workflow::outreach::KIND_CAMPAIGN => fields("template_id", "domain"),
        PROP_KIND_CODING_CHANGE_SET => {
            serde_json::from_str::<ChangeSetBody>(content)
                .ok()
                .map(|set| {
                    let (text, whole) = set.added_text();
                    (text, title.to_string(), whole)
                })
        }
        _ => return ScreenResult::Clean,
    };
    let Some((text, heading, whole)) = packed else {
        return ScreenResult::Quarantine;
    };
    match crate::screen::screen(&text, &heading) {
        ScreenResult::Clean if !whole => ScreenResult::Quarantine,
        verdict => verdict,
    }
}

/// the review deadline + SLA bands, shared by every
/// `ProposalView` construction site so the countdown is one definition.
pub fn proposal_deadline(created_at: i64) -> (i64, i64, i64) {
    (
        created_at + crate::config::proposal_ttl_secs(),
        crate::config::ALERT_WARN_SECS,
        crate::config::ALERT_CRITICAL_SECS,
    )
}

/// the review-queue page — the statement the
/// `decided_at` column + the optional `since` window ride on. Column order is
/// pinned by the index-based `r.get(n)`.
/// A `since` bound still leaves `LIMIT` as the hard ceiling, so a windowed
/// stat fetch MUST pass `limit=MAX_PROPOSALS` or it only samples the default.
/// `domain` is the Triage clamp: `Some(d)` narrows the page to rows stamped
/// `d` (the handler passes only a domain the caller is authorized to read —
/// the fence holds of the CALLER'S GATE, this statement just honors it);
/// `None` is the legacy unscoped query.
///
/// `owner_in` is the same fence applied to the ROW: the handler passes the
/// record gate's resolved owner set, so an owner-bound caller reads its own
/// pending proposals and a shared-pool reviewer role reads everyone's. `None`
/// is the unrestricted case (admin-scoped, loopback, or a role whose owner
/// filter opens the pool). The SQL is an `IN`, so a row with a NULL owner
/// does not match an owner-bound caller — the same NULL semantics every
/// read surface applies.
pub(crate) fn pending_page(
    conn: &Connection,
    status: &str,
    limit: usize,
    since: Option<i64>,
    domain: Option<&str>,
    owner_in: Option<&[String]>,
) -> Result<Vec<ProposalView>, GateError> {
    const COLS: &str =
        "id, kind, content, source, source_prompt, authority, novelty, conflict_with,
                        salience, created_at, edited_at, decided_at, owner, qa_note, domain, title,
                        derived_from, producer_ref";
    // ?1 = status, ?2 = LIMIT (positions pinned); later predicates bind in
    // insertion order after them.
    let mut predicates: Vec<String> = vec!["status = ?1".to_string()];
    let mut bind: Vec<Box<dyn rusqlite::types::ToSql>> =
        vec![Box::new(status.to_string()), Box::new(limit as i64)];
    if let Some(s) = since {
        bind.push(Box::new(s));
        predicates.push(format!("created_at >= ?{}", bind.len()));
    }
    if let Some(d) = domain {
        bind.push(Box::new(d.to_string()));
        predicates.push(format!("domain = ?{}", bind.len()));
    }
    if let Some(owners) = owner_in.filter(|o| !o.is_empty()) {
        // Positional binds: one placeholder per owner, each after the last
        // predicate's, so `LIMIT` stays at ?2.
        let holes: Vec<String> = owners
            .iter()
            .map(|o| {
                bind.push(Box::new(o.clone()));
                format!("?{}", bind.len())
            })
            .collect();
        predicates.push(format!("owner IN ({})", holes.join(", ")));
    }
    let sql = format!(
        "SELECT {COLS} FROM proposals WHERE {} ORDER BY created_at DESC LIMIT ?2",
        predicates.join(" AND ")
    );
    let mut stmt = conn.prepare(&sql).map_err(GateError::from)?;
    // positional binds are passed by reference so the grouping query below
    // can rebind the SAME positions over the same filtered set.
    let mut rows = stmt
        .query_map(
            params_from_iter(
                bind.iter()
                    .map(|b| b.as_ref() as &dyn rusqlite::types::ToSql),
            ),
            |r| {
                let row_content: String = r.get(2)?;
                let row_kind: String = r.get(1)?;
                let row_title: Option<String> = r.get(15)?;
                let created_at: i64 = r.get(9)?;
                let owner: Option<String> = r.get(12)?;
                // THE APPEAL'S BANDS ARE THE CLOCK (IMPROVE15): the queue's
                // countdown for an appeal row renders the DECLARED review
                // clock's deadline, never the TTL deadline — the commitment
                // the chain can prove, visible on the very row the operator
                // decides.
                let (expires_at, warn_secs, critical_secs) = if row_kind == "appeal" {
                    (
                        crate::workflow::journey::appeal_clock_deadline(created_at),
                        crate::config::ALERT_WARN_SECS,
                        crate::config::ALERT_CRITICAL_SECS,
                    )
                } else {
                    proposal_deadline(created_at)
                };
                // compose the QA scorecard. Proposals are not
                // recall-trace-linked in schema, so `has_trace` stays false — the
                // absent-trace neutral corner (never NaN). `in_scope` = the candidate
                // is agent-owned (the supervisor QA surface) vs an unowned loopback.
                let qa_score = crate::qa::score_for(owner.is_some(), false, false, false);
                Ok(ProposalView {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    screen_verdict: crate::screen::screen_verdict_label(proposal_verdict(
                        &row_kind,
                        &row_content,
                        row_title.as_deref().unwrap_or(""),
                    ))
                    .to_string(),
                    content: row_content,
                    // the digest is reader-dependent only
                    // through None (no PII redaction) — it is banker-settled in the
                    // principal-aware HTTP layer (`list_proposals`), not here.
                    content_digest: String::new(),
                    source: r.get(3)?,
                    source_prompt: r.get(4)?,
                    authority: r.get(5)?,
                    novelty: r.get(6)?,
                    conflict_with: r.get(7)?,
                    salience: r.get(8)?,
                    created_at,
                    edited_at: r.get(10)?,
                    expires_at,
                    warn_secs,
                    critical_secs,
                    decided_at: r.get(11)?,
                    owner,
                    qa_note: r.get(13)?,
                    qa_score,
                    domain: r.get(14)?,
                    title: r.get(15)?,
                    derived_from: r.get(16)?,
                    producer_ref: r.get(17)?,
                    // the cohort size is stamped AFTER the collect (the GROUP BY
                    // below) — the neutral 1 here is replaced for every row.
                    shared_pending_count: 1,
                })
            },
        )
        .map_err(GateError::from)?
        .filter_map(|r| r.ok())
        .collect::<Vec<_>>();
    // The GRAD grouping: ONE deterministic GROUP BY over the SAME filtered
    // set this page serves — rows sharing a producer/gate reference learn
    // their cohort size, so a batch of individually-innocuous filings
    // renders as a batch (never gate-worthy by itself; the human decides).
    // The grouping SQL renumbers the predicates' holes compactly: the page's
    // ?2 is the LIMIT (never a predicate) and the appended filters sit at
    // ?3.. — here they become ?2.. so the bind list is exactly the WHERE
    // binds, no gap filler.
    let renumber = |pred: &str| -> String {
        let mut out = String::with_capacity(pred.len());
        let chars: Vec<char> = pred.chars().collect();
        let mut i = 0usize;
        while i < chars.len() {
            if chars[i] == '?' {
                let mut j = i + 1;
                let mut num = String::new();
                while j < chars.len() && chars[j].is_ascii_digit() {
                    num.push(chars[j]);
                    j += 1;
                }
                if num.is_empty() {
                    out.push('?');
                } else {
                    let n: usize = num.parse().unwrap_or(0);
                    let shifted = if n >= 3 { n - 1 } else { n };
                    out.push('?');
                    out.push_str(&shifted.to_string());
                }
                i = j;
            } else {
                out.push(chars[i]);
                i += 1;
            }
        }
        out
    };
    let group_where: Vec<String> = predicates.iter().map(|p| renumber(p)).collect();
    let group_sql = format!(
        "SELECT producer_ref, COUNT(*) FROM proposals WHERE {} \
         AND producer_ref IS NOT NULL GROUP BY producer_ref",
        group_where.join(" AND ")
    );
    let mut cohorts: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    {
        let mut gstmt = conn.prepare(&group_sql).map_err(GateError::from)?;
        let bind_refs: Vec<&dyn rusqlite::types::ToSql> = bind
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != 1)
            .map(|(_, b)| b.as_ref() as &dyn rusqlite::types::ToSql)
            .collect();
        let gmap = gstmt
            .query_map(params_from_iter(bind_refs), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(GateError::from)?
            .filter_map(|r| r.ok());
        for (r, n) in gmap {
            cohorts.insert(r, n);
        }
    }
    for row in rows.iter_mut() {
        if let Some(r) = row.producer_ref.as_deref() {
            row.shared_pending_count = cohorts
                .get(r)
                .copied()
                .unwrap_or(1)
                .clamp(0, u32::MAX as i64) as u32;
        } else {
            row.shared_pending_count = 1;
        }
    }
    Ok(rows)
}

/// The GRAD cohort count for ONE row's producer/gate reference (the edit
/// response's view). The core owns the SQL; the handler stays an adapter.
pub(crate) fn shared_pending_count(conn: &Connection, producer_ref: Option<&str>) -> u32 {
    let Some(r) = producer_ref else { return 1 };
    conn.query_row(
        "SELECT COUNT(*) FROM proposals WHERE status = 'pending' AND producer_ref = ?1",
        params![r],
        |row| row.get::<_, i64>(0),
    )
    .unwrap_or(1)
    .clamp(0, u32::MAX as i64) as u32
}

/// narrow a proposal page to the owners a supervisor
/// manages (role `owner IN manages`). Empty `manages` → the whole page
/// (an admin who manages no agents sees the unrestricted queue).
pub(crate) fn owner_in_filtered(rows: Vec<ProposalView>, manages: &[String]) -> Vec<ProposalView> {
    if manages.is_empty() {
        return rows;
    }
    rows.into_iter()
        .filter(|p| {
            p.owner
                .as_deref()
                .is_some_and(|o| manages.iter().any(|m| m == o))
        })
        .collect()
}

/// The PATH-ASSIGNED provenance marker's closed vocabulary (the
/// provenance-marker schema round; `customer` joined when the customer's
/// appeal gained its own provenance value — a customer-sourced proposal
/// stamped `operator` would be exactly the provenance blur that round
/// closed). Every producer's INSERT stamps ONE of
/// these values at the kernel side, derived from the CALLING CONTEXT — the
/// request struct gains NO field, so the wire cannot set the marker
/// (request-borne provenance is the MemForm defeat). `legacy` marks
/// pre-marker rows (provenance beats guessing — the domain-column backfill
/// precedent). The marker INFORMS the human approval; it never gates it
/// (HITL sacred).
pub const DERIVED_FROM_VOCABULARY: [&str; 5] = ["operator", "agent", "watch", "customer", "legacy"];

/// The marker's reference bound: a kernel-set label, never caller text.
pub const MAX_PRODUCER_REF: usize = 128;

/// A candidate awaiting review, exactly as the creation insert persists it.
/// The injection screen + bounds + kind validation stay handler-side (they
/// produce handler-shaped 400s); this is the storage contract only.
pub(crate) struct NewProposal<'a> {
    pub kind: &'a str,
    pub content: &'a str,
    pub source: Option<&'a str>,
    pub authority: Option<f32>,
    pub observed_at: Option<i64>,
    pub novelty: f32,
    pub conflict_with: Option<i64>,
    pub salience: f32,
    pub created_at: i64,
    /// the SCREENED form — the caller applies `screen_source_prompt`.
    pub source_prompt: Option<&'a str>,
    pub owner: Option<&'a str>,
    /// the draft advisory lint report (JSON), `None` for non-drafts.
    pub lint_json: Option<&'a str>,
    /// the residency label stamped on the row (Triage). The caller passes the
    /// SAME domain it authorized against — the queue scopes by this value, so
    /// a label that outran the authz would be a scoping lie.
    pub domain: &'a str,
    /// the caller's optional title (autocapture source title, parcel row
    /// title), stored verbatim; the read seam sanitizes at emission.
    pub title: Option<&'a str>,
    /// the PATH-ASSIGNED provenance marker — a [`DERIVED_FROM_VOCABULARY`]
    /// value the CALLING CONTEXT selects (never the request body). The
    /// vocabulary is re-checked here (fail-closed, the origin_context
    /// precedent: an unknown value is an error, never a silent store).
    pub derived_from: &'a str,
    /// the kernel-set producer/gate reference (the run, lane, case, or path
    /// label the filing context held), bounded [`MAX_PRODUCER_REF`].
    pub producer_ref: Option<&'a str>,
}

/// Queue a scored candidate: the `proposals` insert + its `proposal_pending`
/// audit row (the evidence lands inside whatever tx context the caller
/// holds — audit-per-write).
pub(crate) fn insert_proposal(conn: &Connection, p: &NewProposal<'_>) -> Result<i64, GateError> {
    // the closed vocabulary, fail-closed (an unknown marker is a producer
    // bug, never a silent store — the origin_context precedent)
    if !DERIVED_FROM_VOCABULARY.contains(&p.derived_from) {
        return Err(GateError::Database(format!(
            "derived_from vocabulary violation: {:?} (allowed: {DERIVED_FROM_VOCABULARY:?})",
            p.derived_from
        )));
    }
    if let Some(r) = p.producer_ref
        && r.len() > MAX_PRODUCER_REF
    {
        return Err(GateError::Database(format!(
            "producer_ref exceeds {MAX_PRODUCER_REF} bytes"
        )));
    }
    let id: i64 = conn
        .query_row(
            "INSERT INTO proposals(kind, content, title, source, authority, observed_at,
                               novelty, conflict_with, salience, created_at, source_prompt,
                               owner, lint_json, domain, derived_from, producer_ref)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
         RETURNING id",
            rusqlite::params![
                p.kind,
                p.content,
                p.title,
                p.source,
                p.authority,
                p.observed_at,
                p.novelty,
                p.conflict_with,
                p.salience,
                p.created_at,
                p.source_prompt,
                p.owner,
                p.lint_json,
                p.domain,
                p.derived_from,
                p.producer_ref,
            ],
            |r| r.get(0),
        )
        .map_err(|e| GateError::Database(format!("proposal insert failed: {e}")))?;
    crate::audit::record(
        conn,
        crate::audit::AuditKind::Ingest,
        p.owner.unwrap_or("api"),
        &format!("proposal:{id}"),
        crate::audit::AuditStatus::Ok,
        "proposal_pending",
    );
    Ok(id)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct QueuedProposal {
    pub id: i64,
    pub novelty: f32,
    pub conflict_with: Option<i64>,
    pub salience: f32,
    pub waiting: bool,
}

pub(crate) fn insert_proposal_once(
    conn: &Connection,
    p: &NewProposal<'_>,
) -> Result<QueuedProposal, GateError> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
        .map_err(GateError::from)?;
    let waiting = match (p.producer_ref, p.source_prompt) {
        (Some(super::chat_grounding::CAPTURE_REF), Some(asked)) => waiting_capture(&tx, p, asked),
        _ => waiting_twin(&tx, p),
    };
    if let Some(waiting) = waiting.map_err(GateError::from)? {
        return Ok(waiting);
    }
    let id = insert_proposal(&tx, p)?;
    tx.commit().map_err(GateError::from)?;
    Ok(QueuedProposal {
        id,
        novelty: p.novelty,
        conflict_with: p.conflict_with,
        salience: p.salience,
        waiting: false,
    })
}

fn waiting_twin(
    conn: &Connection,
    p: &NewProposal<'_>,
) -> rusqlite::Result<Option<QueuedProposal>> {
    conn.query_row(
        "SELECT id, novelty, conflict_with, salience FROM proposals
         WHERE status = 'pending' AND owner = ?1 AND kind = ?2 AND content = ?3
           AND domain = ?4 AND title IS ?5 AND source IS ?6
           AND derived_from IS ?7 AND producer_ref IS ?8 AND created_at >= ?9
         ORDER BY id LIMIT 1",
        params![
            p.owner,
            p.kind,
            p.content,
            p.domain,
            p.title,
            p.source,
            p.derived_from,
            p.producer_ref,
            p.created_at - crate::config::proposal_ttl_secs(),
        ],
        |r| {
            Ok(QueuedProposal {
                id: r.get(0)?,
                novelty: r.get(1)?,
                conflict_with: r.get(2)?,
                salience: r.get(3)?,
                waiting: true,
            })
        },
    )
    .optional()
}

fn waiting_capture(
    conn: &Connection,
    p: &NewProposal<'_>,
    asked: &str,
) -> rusqlite::Result<Option<QueuedProposal>> {
    let mut stmt = conn.prepare(
        "SELECT id, novelty, conflict_with, salience, source_prompt FROM proposals
         WHERE status = 'pending' AND owner IS ?1 AND domain = ?2
           AND producer_ref = ?3 AND source_prompt IS NOT NULL AND created_at >= ?4
         ORDER BY id",
    )?;
    let mut rows = stmt.query(params![
        p.owner,
        p.domain,
        p.producer_ref,
        p.created_at - crate::config::proposal_ttl_secs(),
    ])?;
    while let Some(row) = rows.next()? {
        let waiting: String = row.get(4)?;
        if super::chat_grounding::same_question(asked, &waiting) {
            return Ok(Some(QueuedProposal {
                id: row.get(0)?,
                novelty: row.get(1)?,
                conflict_with: row.get(2)?,
                salience: row.get(3)?,
                waiting: true,
            }));
        }
    }
    Ok(None)
}

/// Find a live chunk whose subject conflicts with the candidate content. Reuses
/// [`crate::consolidate::find_subject_conflicts`]'s signal: a candidate that
/// contradicts an existing current claim is flagged in the review queue so the
/// human sees the conflict, not a silent overwrite.
pub(crate) fn find_conflict(conn: &Connection, content: &str) -> Option<i64> {
    // Cheap exact-subject pre-check before the O(n²) pairwise scan: only run
    // the full conflict scan when the candidate's subject appears somewhere.
    let subject = content
        .lines()
        .next()
        .unwrap_or(content)
        .chars()
        .take(120)
        .collect::<String>();
    let mut stmt = conn
        .prepare("SELECT id FROM knowledge WHERE (title IS NOT NULL AND title = ?1) OR (heading_path IS NOT NULL AND heading_path = ?1) AND valid_to IS NULL LIMIT 1")
        .ok()?;
    let matched: Option<i64> = stmt
        .query_row(rusqlite::params![subject], |r| r.get(0))
        .ok();
    drop(stmt);
    // Full pairwise conflict scan only when we have a subject-anchored hit.
    if matched.is_some()
        && let Ok(pairs) = crate::consolidate::find_subject_conflicts(conn)
    {
        return pairs.into_iter().map(|p| p.from_chunk).next();
    }
    None
}

/// The pending-fence read behind approve/reject/edit: `created_at` iff the
/// row is still pending. `None` = already decided (or absent) — the caller
/// treats that as "nothing to expire".
pub(crate) fn pending_created_at(conn: &Connection, id: i64) -> Option<i64> {
    conn.query_row(
        "SELECT created_at FROM proposals WHERE id = ?1 AND status = 'pending'",
        params![id],
        |r| r.get(0),
    )
    .ok()
}

/// The row's residency label iff it is still pending (Triage): the by-id
/// verbs re-authorize against THIS value inside the decision tx, BEFORE any
/// CAS. `None` = nothing pending (the caller's frozen 404 path).
pub(crate) fn pending_domain(conn: &Connection, id: i64) -> Option<String> {
    conn.query_row(
        "SELECT domain FROM proposals WHERE id = ?1 AND status = 'pending'",
        params![id],
        |r| r.get(0),
    )
    .ok()
}

/// Second-eyes quorum: `BRAIN_APPROVAL_QUORUM=2` requires two DISTINCT
/// principals before a proposal promotes (default 1 = today's single
/// approve). Fail-closed parse. No schema: the first approval is a
/// hash-chained audit row (`proposal:{id}:quorum-first`), so the two acts
/// commit or roll back with the decision tx like every other mutation.
pub(crate) fn approval_quorum() -> Result<u64, String> {
    match std::env::var("BRAIN_APPROVAL_QUORUM")
        .unwrap_or_default()
        .as_str()
    {
        "" | "1" => Ok(1),
        "2" => Ok(2),
        other => Err(format!(
            "BRAIN_APPROVAL_QUORUM='{other}' is invalid; must be 1, 2, or unset"
        )),
    }
}

pub(crate) enum Quorum {
    Promote,
    PendingSecond,
    SamePrincipal,
}

/// Quorum gate inside the decision tx (after the digest bind, before any
/// CAS). First approval records the chained row and defers; a repeat by the
/// same actor refuses; a distinct second actor promotes.
pub(crate) fn quorum_gate(
    tx: &rusqlite::Transaction,
    proposal_id: i64,
    actor: &str,
    tenant: &str,
) -> Result<Quorum, String> {
    if approval_quorum()? < 2 {
        return Ok(Quorum::Promote);
    }
    let marker = format!("proposal:{proposal_id}:quorum-first");
    let prior: Option<String> = tx
        .query_row(
            "SELECT actor FROM audit_events WHERE target_hash = ?1 AND kind = 'workflow' ORDER BY id LIMIT 1",
            params![crate::audit::hash(&marker)],
            |r| r.get(0),
        )
        .ok()
        .flatten();
    match prior {
        None => {
            let row = crate::audit::record_tenant(
                tx,
                crate::audit::AuditKind::Workflow,
                actor,
                &marker,
                crate::audit::AuditStatus::Ok,
                "quorum/first_approval",
                tenant,
            );
            if row.is_none() {
                return Err("quorum first-approval audit refused — chain unavailable".to_string());
            }
            Ok(Quorum::PendingSecond)
        }
        Some(prev) if prev == actor => Ok(Quorum::SamePrincipal),
        Some(_) => Ok(Quorum::Promote),
    }
}

/// if the proposal is older than
/// [`crate::config::proposal_ttl_secs`], mark it rejected + audit
/// `proposal_expired` and return `false`. A stale auto-capture prompt's
/// context is unrecoverable, so the queue refuses to act on it (neither
/// approve nor reject — it's already beyond verification). Wall-clock enters
/// as an argument so a test pins the instant.
pub fn expire_if_stale(
    conn: &Connection,
    id: i64,
    created_at: i64,
    now: i64,
) -> Result<bool, GateError> {
    if now - created_at <= crate::config::proposal_ttl_secs() {
        return Ok(true);
    }
    // THE APPEAL'S CLOCK GOVERNS, NEVER THE TTL (IMPROVE15): the machine
    // never expires a customer's appeal — the DECLARED review clock (the
    // const table in workflow::journey) is the commitment, kept-or-missed is
    // chain-provable, and a missed clock alerts through the EXISTING webhook
    // path. A machine-expired appeal would be the customer's act dying
    // unreviewed — exactly the silent loss the clock exists to prevent. The
    // kind read rides the row the caller already resolved; an absent row
    // (a concurrent decide) falls through to the ordinary path.
    let kind: Option<String> = conn
        .query_row(
            "SELECT kind FROM proposals WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .ok();
    if kind.as_deref() == Some(crate::handlers::gate::PROP_KIND_APPEAL) {
        return Ok(true);
    }
    let expired = conn
        .execute(
            "UPDATE proposals SET status = 'rejected', decided_at = ?1
         WHERE id = ?2 AND status = 'pending'",
            params![now, id],
        )
        .map_err(GateError::from)?;
    crate::audit::record(
        conn,
        crate::audit::AuditKind::Reconcile,
        "api",
        &format!("proposal:{id}"),
        crate::audit::AuditStatus::Ok,
        "proposal_expired",
    );
    // An expired coding change set ends its run like a rejected one: the
    // run's copy of the project is removed (any other kind is left alone).
    // Only when this call expired the row: a concurrent decision that won
    // owns the copy.
    if expired > 0 {
        crate::service::coding_change_set::discard_rejected(conn, id);
    }
    Ok(false)
}

/// The reject CAS — `AND status = 'pending'` so a concurrent
/// approve/reject can't both succeed. Rows-affected belongs to the caller
/// (0 = the 404 path). The HITL accounting tick rides inside (IMPROVE11),
/// same law as [`cas_proposal_approved`]: a successful rejection records its
/// act in the caller's tx, a failing tick fails the decision. TTL expiry is
/// the machine's act (`expire_if_stale` has its own UPDATE) and never passes
/// through here.
pub(crate) fn cas_rejected(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
    now: i64,
    actor: &str,
) -> rusqlite::Result<usize> {
    let n = tx.execute(
        "UPDATE proposals SET status = 'rejected', decided_at = ?1
         WHERE id = ?2 AND status = 'pending'",
        params![now, id],
    )?;
    if n > 0 {
        record_hitl_decision(tx, id, "reject", actor, now, None)?;
    }
    Ok(n)
}

/// The stored proposal content — the digest input for the decided event +
/// the oversight basis. Best-effort callers keep their `ok()`/`unwrap_or`
/// shapes against the returned `rusqlite::Result`.
pub(crate) fn content_of(conn: &Connection, id: i64) -> rusqlite::Result<String> {
    conn.query_row(
        "SELECT content FROM proposals WHERE id = ?1",
        params![id],
        |r| r.get::<_, String>(0),
    )
}

/// The edit-path pending row: the 10-column projection the edit verb loads
/// inside its tx before rewriting (`domain` rides for the row-domain
/// re-auth, `title` so the response keeps surfacing it). `None` = no pending
/// row with that id (the handler renders the frozen 404).
pub(crate) struct PendingEditRow {
    pub kind: String,
    pub content: String,
    pub source: Option<String>,
    pub source_prompt: Option<String>,
    pub authority: Option<f32>,
    pub created_at: i64,
    pub owner: Option<String>,
    pub qa_note: Option<String>,
    pub domain: String,
    pub title: Option<String>,
    /// The PATH-ASSIGNED provenance marker + the
    /// producer/gate reference — the edit response's view renders the same
    /// marker the list served (an edit never rewrites who filed it).
    pub derived_from: String,
    pub producer_ref: Option<String>,
}

pub(crate) fn pending_edit_row(conn: &Connection, id: i64) -> Option<PendingEditRow> {
    conn.query_row(
        "SELECT kind, content, source, source_prompt, authority, created_at, owner, qa_note, domain, title, derived_from, producer_ref
         FROM proposals WHERE id = ?1 AND status = 'pending'",
        params![id],
        |r| {
            Ok(PendingEditRow {
                kind: r.get(0)?,
                content: r.get(1)?,
                source: r.get(2)?,
                source_prompt: r.get(3)?,
                authority: r.get(4)?,
                created_at: r.get(5)?,
                owner: r.get(6)?,
                qa_note: r.get(7)?,
                domain: r.get(8)?,
                title: r.get(9)?,
                derived_from: r.get(10)?,
                producer_ref: r.get(11)?,
            })
        },
    )
    .ok()
}

/// The edit CAS: rewrite content + re-scored components + the `edited_at`
/// stamp, `AND status = 'pending'` so a concurrent decision wins cleanly
/// (rows-affected 0 = the caller's rollback + 409).
pub(crate) fn apply_edit(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
    content: &str,
    novelty: f32,
    salience: f32,
    conflict_with: Option<i64>,
    edited_at: i64,
) -> rusqlite::Result<usize> {
    tx.execute(
        "UPDATE proposals SET content = ?1, novelty = ?2, salience = ?3,
                conflict_with = ?4, edited_at = ?5
         WHERE id = ?6 AND status = 'pending'",
        params![content, novelty, salience, conflict_with, edited_at, id],
    )
}

/// The approve-path pending row: the 9-column projection loaded inside the
/// decision tx (re-checked `status = 'pending'` to catch a concurrent state
/// change since the autocommit expire check). `domain` rides for the
/// row-domain re-auth — the handler re-authorizes BEFORE any branch CASes.
/// `decision_run_ref` rides for the promotion gate's mode law — the gate
/// reads the run mode out of the provenance ref and refuses exploratory
/// proposals before any branch. `None` = the frozen 404.
pub(crate) struct ApproveRow {
    pub kind: String,
    pub content: String,
    pub source: Option<String>,
    pub authority: Option<f32>,
    pub observed_at: Option<i64>,
    pub qa_note: Option<String>,
    pub domain: String,
    pub title: Option<String>,
    pub decision_run_ref: Option<String>,
}

pub(crate) fn approve_pending_row(conn: &Connection, id: i64) -> Option<ApproveRow> {
    conn.query_row(
        "SELECT kind, content, source, authority, observed_at, qa_note, domain, title, decision_run_ref
         FROM proposals WHERE id = ?1 AND status = 'pending'",
        params![id],
        |r| {
            Ok(ApproveRow {
                kind: r.get(0)?,
                content: r.get(1)?,
                source: r.get(2)?,
                authority: r.get(3)?,
                observed_at: r.get(4)?,
                qa_note: r.get(5)?,
                domain: r.get(6)?,
                title: r.get(7)?,
                decision_run_ref: r.get(8)?,
            })
        },
    )
    .ok()
}

/// The decision-run provenance ref's run mode: `"deterministic"` or
/// `"exploratory"` out of a well-formed ref, `None` for anything else
/// (ordinary NULL proposals AND malformed refs — a malformed ref is a
/// data-quality note, never a gate key; the mode is the only field the
/// promotion gate reads).
pub(crate) fn decision_run_ref_mode(ref_json: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(ref_json)
        .ok()?
        .get("mode")?
        .as_str()
        .filter(|m| *m == "deterministic" || *m == "exploratory")
        .map(str::to_string)
}

/// The proposal kind a decision-run escalation queues under. Unknown
/// kinds ride the gate's generic promote branch — exactly the path an
/// approved decision proposal should take; the mode law gates it
/// upstream.
pub(crate) const DECISION_REVIEW_PROPOSAL_KIND: &str = "decision_review";

/// A decision-run escalation proposal, exactly as the insert persists it.
/// The caller (the decision-runs route) has already screened every field;
/// `decision_run_ref` binds the proposal to the trace that proposed it —
/// the provenance the promotion gate's mode law reads.
pub(crate) struct NewDecisionRunProposal<'a> {
    pub content: &'a str,
    pub created_at: i64,
    pub owner: Option<&'a str>,
    pub domain: &'a str,
    pub decision_run_ref: &'a str,
}

/// Queue one decision-run escalation proposal: the `proposals` insert +
/// its `proposal_pending` audit row, inside the caller's transition (the
/// decision-runs route rides the trace writer's OWN transaction — the
/// proposal and the trace that proposed it commit together or not at
/// all). A dedicated insert (not [`insert_proposal`]) so every existing
/// caller's shape stays untouched.
pub(crate) fn insert_decision_run_proposal(
    conn: &Connection,
    p: &NewDecisionRunProposal<'_>,
) -> Result<i64, GateError> {
    let id: i64 = conn
        .query_row(
            "INSERT INTO proposals(kind, content, novelty, salience, created_at, owner, domain, decision_run_ref, derived_from, producer_ref)
             VALUES (?1, ?2, 0, 0, ?3, ?4, ?5, ?6, 'agent', ?6)
             RETURNING id",
            rusqlite::params![
                DECISION_REVIEW_PROPOSAL_KIND,
                p.content,
                p.created_at,
                p.owner,
                p.domain,
                p.decision_run_ref
            ],
            |r| r.get(0),
        )
        .map_err(|e| GateError::Database(format!("decision-run proposal insert failed: {e}")))?;
    crate::audit::record(
        conn,
        crate::audit::AuditKind::Ingest,
        p.owner.unwrap_or("api"),
        &format!("proposal:{id}"),
        crate::audit::AuditStatus::Ok,
        "proposal_pending",
    );
    Ok(id)
}

/// The HITL accounting tick (IMPROVE11) — ONE append-only `hitl_decision_events`
/// row per decided act. Written IN the decision's own transaction (the caller
/// passes its `Transaction`/connection): a failing event write propagates as an
/// error and fails the DECISION (the tx rolls back), never the reverse. The
/// telemetry's only consumer is the human reviewing their own pattern — no
/// threshold, score, or aggregate may influence an approval (the inalienability
/// law; nothing here reads anything but its own row's ids and the clock).
///
/// Derivation, all Rust/SQL — NO model:
/// - `latency_ms` = (now − created_at) × 1000, from the row's own `created_at`
///   read in this tx (NULL on edit — an edit is not a decision). The source
///   clocks are second-granularity; the column is unit-honest, not
///   precision-honest, and says so.
/// - `edit_depth_chars` = the caller-computed SIGNED char delta
///   (after − before), from the before-content the edit handler holds in hand
///   (NULL off edit).
/// - `interval_ms` = (now − MAX(ts)) × 1000 over the ACTOR's previous event,
///   NULL on an actor's first recorded act — the burst signal.
/// - `domain` is the proposal row's own residency stamp, read in this tx — the
///   same label the decision bound itself to.
pub(crate) fn record_hitl_decision(
    conn: &Connection,
    proposal_id: i64,
    decision: &str,
    actor: &str,
    now: i64,
    edit_depth_chars: Option<i64>,
) -> rusqlite::Result<()> {
    let latency_ms: Option<i64> = if decision == "edit" {
        None
    } else {
        conn.query_row(
            "SELECT created_at FROM proposals WHERE id = ?1",
            params![proposal_id],
            |r| r.get::<_, i64>(0),
        )
        .ok()
        .map(|created_at| (now - created_at) * 1000)
    };
    let interval_ms: Option<i64> = conn
        .query_row(
            "SELECT MAX(ts) FROM hitl_decision_events WHERE actor = ?1",
            params![actor],
            |r| r.get::<_, Option<i64>>(0),
        )
        .ok()
        .flatten()
        .map(|prev_ts| (now - prev_ts) * 1000);
    let domain: String = conn
        .query_row(
            "SELECT domain FROM proposals WHERE id = ?1",
            params![proposal_id],
            |r| r.get(0),
        )
        .unwrap_or_else(|_| "global".to_string());
    conn.execute(
        "INSERT INTO hitl_decision_events
             (proposal_id, decision, actor, latency_ms, edit_depth_chars, interval_ms, ts, domain)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            proposal_id,
            decision,
            actor,
            latency_ms,
            edit_depth_chars,
            interval_ms,
            now,
            domain
        ],
    )?;
    Ok(())
}

/// The shared decision CAS — one definition behind every approve branch
/// (kcs publish, outreach consent, campaign/follow-up, channel template, the
/// KCS capture, and the generic promote). `AND status = 'pending'` so a
/// concurrent approve/reject can't both succeed; combined with the handler's
/// IMMEDIATE tx this eliminates the double-promote race (the UNIQUE
/// content_hash index is the last-resort backstop). Rows-affected belongs to
/// the caller: 0 = concurrent decision won — the caller rolls back.
///
/// The HITL accounting tick rides INSIDE the CAS (IMPROVE11): every branch
/// that successfully CASes records its act by construction — a branch that
/// never CASes never decided (the quorum pending-second arm commits without a
/// CAS and correctly records nothing). The tick is a SEPARATE write beside
/// the UPDATE, not a column of it; a failing tick fails the decision (the
/// caller's `?` maps it to an error and the tx rolls back). TTL expiry is the
/// machine's act and never passes through here.
pub(crate) fn cas_proposal_approved(
    conn: &Connection,
    id: i64,
    now: i64,
    actor: &str,
) -> rusqlite::Result<usize> {
    let n = conn.execute(
        "UPDATE proposals SET status = 'approved', decided_at = ?1
         WHERE id = ?2 AND status = 'pending'",
        params![now, id],
    )?;
    if n > 0 {
        record_hitl_decision(conn, id, "approve", actor, now, None)?;
    }
    Ok(n)
}

/// Bind the proposal→chunk correspondence for an approval that PROMOTED a
/// memory, so a later erasure of that memory can reach the proposal behind it
/// by id. A separate write beside [`cas_proposal_approved`], NOT a new
/// CAS parameter: the non-promoting approve branches have no chunk at all, and
/// a NULL `promoted_chunk_id` is the correct recorded state for them — the CAS
/// signature is shared by all seven call sites and widening it would force a
/// meaningless argument into four of them.
///
/// Runs inside the caller's approve transaction, so an approval that rolls
/// back records no edge. Returns the number of proposals stamped (0 when the
/// proposal row is already gone).
pub(crate) fn record_promoted_chunk(
    conn: &Connection,
    proposal_id: i64,
    chunk_id: i64,
) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE proposals SET promoted_chunk_id = ?1 WHERE id = ?2",
        params![chunk_id, proposal_id],
    )
}

/// The translation-approval CAS. Quirk preserved verbatim from the pre-move
/// handler: this one branch stamps `decided_at = datetime('now')` (a SQL-side
/// clock) instead of the bound unix-second param every other branch uses.
/// Needs a pin or a fix — filed as a follow-up, NOT changed in the move.
/// The HITL accounting tick still rides inside (IMPROVE11): the event's ts and
/// latency use the Rust clock passed by the caller — same second granularity
/// as the SQL stamp, a sub-second skew the quirk already tolerates.
pub(crate) fn cas_translation_approved(
    conn: &Connection,
    id: i64,
    actor: &str,
) -> Result<usize, GateError> {
    let n = conn
        .execute(
            "UPDATE proposals SET status = 'approved', decided_at = datetime('now')
             WHERE id = ?1 AND status = 'pending'",
            params![id],
        )
        .map_err(|e| GateError::Database(format!("update failed: {e}")))?;
    if n > 0 {
        let now = jiff::Timestamp::now().as_second();
        record_hitl_decision(conn, id, "approve", actor, now, None)
            .map_err(|e| GateError::Database(format!("hitl event write failed: {e}")))?;
    }
    Ok(n)
}

/// Test seam: the stored draft-lint report for one proposal (the valet lint
/// pins assert what `create_proposal` persisted without re-stating the
/// column list handler-side).
#[cfg(test)]
pub(crate) fn stored_lint_json(conn: &Connection, id: i64) -> Option<String> {
    conn.query_row(
        "SELECT lint_json FROM proposals WHERE id=?1",
        params![id],
        |r| r.get(0),
    )
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    // The quorum pins below take the crate-wide env fence
    // (`crate::test_support::lock_env`), not a lock of their own:
    // `BRAIN_APPROVAL_QUORUM` is read per call by every approve path, and a
    // second fence over one env var is no fence at all — the Signal lane's
    // quorum pin (handlers::webhooks) moves the same var.

    /// The provenance ref's mode extraction: the closed modes read,
    /// everything else (NULL absent at the caller, malformed JSON, wrong
    /// type, an out-of-vocabulary mode) is None — never a guess, never a
    /// gate on unparseable data.
    #[test]
    fn decision_run_ref_mode_extraction_is_pure() {
        let deterministic =
            r#"{"trace_id":9,"run_id":5,"mode":"deterministic","config_hash":"ab"}"#;
        let exploratory = r#"{"trace_id":9,"run_id":5,"mode":"exploratory","config_hash":"ab"}"#;
        assert_eq!(
            decision_run_ref_mode(deterministic).as_deref(),
            Some("deterministic")
        );
        assert_eq!(
            decision_run_ref_mode(exploratory).as_deref(),
            Some("exploratory")
        );
        assert_eq!(decision_run_ref_mode("not json"), None);
        assert_eq!(decision_run_ref_mode(r#"{"mode":7}"#), None);
        assert_eq!(decision_run_ref_mode(r#"{"mode":"wild"}"#), None);
        assert_eq!(decision_run_ref_mode(r#"{}"#), None);
    }

    fn restore_env(key: &str, prev: Option<String>) {
        if let Some(v) = prev {
            unsafe { std::env::set_var(key, v) };
        } else {
            unsafe { std::env::remove_var(key) };
        }
    }

    #[test]
    fn approval_quorum_parses_fail_closed() {
        let _guard = crate::test_support::lock_env();
        let prev = std::env::var("BRAIN_APPROVAL_QUORUM").ok();
        unsafe { std::env::remove_var("BRAIN_APPROVAL_QUORUM") };
        assert_eq!(approval_quorum(), Ok(1));
        unsafe { std::env::set_var("BRAIN_APPROVAL_QUORUM", "2") };
        assert_eq!(approval_quorum(), Ok(2));
        unsafe { std::env::set_var("BRAIN_APPROVAL_QUORUM", "3") };
        assert!(approval_quorum().is_err());
        restore_env("BRAIN_APPROVAL_QUORUM", prev);
    }

    #[test]
    fn quorum_gate_defers_first_and_refuses_same_principal() {
        crate::register_sqlite_vec::register_sqlite_vec();
        let _guard = crate::test_support::lock_env();
        let prev = std::env::var("BRAIN_APPROVAL_QUORUM").ok();
        unsafe { std::env::set_var("BRAIN_APPROVAL_QUORUM", "2") };
        let mut conn = rusqlite::Connection::open_in_memory().expect("db");
        crate::migration::run_migration(&mut conn, 1).expect("migration");
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        assert!(matches!(
            quorum_gate(&tx, 7, "ada", "global"),
            Ok(Quorum::PendingSecond)
        ));
        assert!(matches!(
            quorum_gate(&tx, 7, "ada", "global"),
            Ok(Quorum::SamePrincipal)
        ));
        assert!(matches!(
            quorum_gate(&tx, 7, "grace", "global"),
            Ok(Quorum::Promote)
        ));
        drop(tx);
        restore_env("BRAIN_APPROVAL_QUORUM", prev);
    }

    /// an ingested proposal records its agent `owner`, and
    /// `pending_page` returns it alongside a `qa_score` — in-scope
    /// (owned) gets the absent-trace neutral corner, unowned degrades to
    /// out-of-scope. The supervisor page filter (R1 `manages`) keeps only
    /// owned rows.
    #[test]
    fn proposal_owner_and_scorecard_round_trip() {
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut conn = rusqlite::Connection::open_in_memory().expect("db");
        crate::migration::run_migration(&mut conn, 1).expect("migration");
        let now = jiff::Timestamp::now().as_second();
        let owned: i64 = conn
            .query_row(
                "INSERT INTO proposals(kind, content, novelty, salience, created_at, owner)
                 VALUES ('fact', 'agent body', 0.9, 0.5, ?1, 'agent-1') RETURNING id",
                [now],
                |r| r.get(0),
            )
            .unwrap();
        let unowned: i64 = conn
            .query_row(
                "INSERT INTO proposals(kind, content, novelty, salience, created_at)
                 VALUES ('fact', 'unowned body', 0.9, 0.5, ?1) RETURNING id",
                [now],
                |r| r.get(0),
            )
            .unwrap();

        let pending =
            pending_page(&conn, "pending", MAX_PROPOSALS, None, None, None).expect("pending");
        let owned_v = pending
            .iter()
            .find(|v| v.id == owned)
            .expect("owned present");
        assert_eq!(owned_v.owner.as_deref(), Some("agent-1"));
        assert_eq!(
            owned_v.qa_score, 90,
            "owned + absent trace = cited-neutral in-scope"
        );
        assert!(owned_v.qa_note.is_none());
        let unowned_v = pending
            .iter()
            .find(|v| v.id == unowned)
            .expect("unowned present");
        assert_eq!(unowned_v.owner, None);
        assert_eq!(
            unowned_v.qa_score, 40,
            "unowned = out-of-scope neutral corner"
        );

        let manages = vec!["agent-1".to_string()];
        assert!(
            owner_in_filtered(Vec::new(), &[]).is_empty(),
            "empty manages → whole queue (short-circuit, keeps rows)"
        );
        let scoped = owner_in_filtered(pending, &manages);
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].id, owned, "outside-manages proposal excluded");
    }

    /// `decided_at` surfaces on every `ProposalView`
    /// — `None` while pending, set after a decision (the write paths stamp it),
    /// and set on a TTL auto-expire. The round-trip proves the column now reads
    /// where the writers always wrote it.
    #[test]
    fn proposal_view_round_trips_decided_at() {
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut conn = rusqlite::Connection::open_in_memory().expect("db");
        crate::migration::run_migration(&mut conn, 1).expect("migration");
        let now = jiff::Timestamp::now().as_second();
        let pending: i64 = conn
            .query_row(
                "INSERT INTO proposals(kind, content, novelty, salience, created_at)
                 VALUES ('fact', 'still open', 0.9, 0.5, ?1) RETURNING id",
                [now],
                |r| r.get(0),
            )
            .unwrap();
        let decided: i64 = conn
            .query_row(
                "INSERT INTO proposals(kind, content, novelty, salience, created_at)
                 VALUES ('fact', 'decided body', 0.9, 0.5, ?1) RETURNING id",
                [now - 100],
                |r| r.get(0),
            )
            .unwrap();
        // Mirror the approve/reject write site (gate.rs:424 / :618 / :753).
        conn.execute(
            "UPDATE proposals SET status = 'approved', decided_at = ?1 WHERE id = ?2",
            rusqlite::params![now - 5, decided],
        )
        .unwrap();
        let expired: i64 = conn
            .query_row(
                "INSERT INTO proposals(kind, content, novelty, salience, created_at)
                 VALUES ('fact', 'expired body', 0.9, 0.5, ?1) RETURNING id",
                [now - crate::config::proposal_ttl_secs() - 1],
                |r| r.get(0),
            )
            .unwrap();
        // TTL auto-expire stamps decided_at (expire_if_stale's write).
        conn.execute(
            "UPDATE proposals SET status = 'rejected', decided_at = ?1 WHERE id = ?2",
            rusqlite::params![now - 1, expired],
        )
        .unwrap();

        let views =
            pending_page(&conn, "approved", MAX_PROPOSALS, None, None, None).expect("approved");
        let decided_view = views
            .iter()
            .find(|v| v.id == decided)
            .expect("decided present");
        assert_eq!(
            decided_view.decided_at,
            Some(now - 5),
            "approved carries its decision"
        );

        let pending_views =
            pending_page(&conn, "pending", MAX_PROPOSALS, None, None, None).expect("pending");
        let pending_view = pending_views
            .iter()
            .find(|v| v.id == pending)
            .expect("pending present");
        assert_eq!(
            pending_view.decided_at, None,
            "a pending proposal has no decision"
        );

        let rejected_views =
            pending_page(&conn, "rejected", MAX_PROPOSALS, None, None, None).expect("rejected");
        let expired_view = rejected_views
            .iter()
            .find(|v| v.id == expired)
            .expect("expired present");
        assert_eq!(
            expired_view.decided_at,
            Some(now - 1),
            "an expired (auto-rejected) proposal still records a latency"
        );
    }

    /// `since` bounds the page by `created_at`, and
    /// its absence returns the legacy full query (back-compat pinned).
    #[test]
    fn proposals_since_filters_created_at_and_is_optional() {
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut conn = rusqlite::Connection::open_in_memory().expect("db");
        crate::migration::run_migration(&mut conn, 1).expect("migration");
        // Three approved rows at distinct created_at (newest first by default).
        conn.execute_batch(
            "INSERT INTO proposals(kind, content, novelty, salience, created_at, status) VALUES
                 ('fact', 'oldest', 0.9, 0.5, 1000, 'approved'),
                 ('fact', 'middle', 0.9, 0.5, 2000, 'approved'),
                 ('fact', 'newest', 0.9, 0.5, 3000, 'approved');",
        )
        .unwrap();

        // Absent `since` → all rows, newest first (legacy behavior unchanged).
        let all = pending_page(&conn, "approved", MAX_PROPOSALS, None, None, None).expect("all");
        let ids: Vec<i64> = all.iter().map(|v| v.id).collect();
        assert_eq!(ids.len(), 3, "no since → every row");
        let newest = all.iter().find(|v| v.content == "newest").unwrap();
        assert_eq!(ids[0], newest.id, "newest first preserved");

        // `since=2000` excludes rows created before the bound.
        let windowed = pending_page(&conn, "approved", MAX_PROPOSALS, Some(2000), None, None)
            .expect("windowed");
        let wids: Vec<i64> = windowed.iter().map(|v| v.id).collect();
        assert_eq!(wids.len(), 2, "since=2000 keeps created_at >= 2000");
        assert!(
            windowed.iter().all(|v| v.created_at >= 2000),
            "no row older than the bound"
        );
        assert!(
            all.iter().any(|v| v.created_at < 2000),
            "the old row still exists without the bound"
        );
    }

    /// v1.28.53 "Triage" — the queue is domain-scoped FOR REAL: every row
    /// carries its residency label (`insert_proposal` stamps what the caller
    /// authorized; pre-Triage rows backfill 'global'), the optional `title`
    /// round-trips, and `pending_page`'s domain filter clamps EXACTLY — a
    /// scoped page never leaks a foreign-domain row and the global page never
    /// hides a global row. The handler passes only domains it has authorized
    /// (the JWT clamp); this pin proves the statement honors the clamp.
    #[test]
    fn proposal_rows_carry_their_domain_and_clamp_to_caller_scopes() {
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut conn = rusqlite::Connection::open_in_memory().expect("db");
        crate::migration::run_migration(&mut conn, 1).expect("migration");
        let now = jiff::Timestamp::now().as_second();

        // The creation insert stamps the caller's domain context + title.
        let acme: i64 = insert_proposal(
            &conn,
            &NewProposal {
                kind: "fact",
                content: "acme autocapture",
                source: Some("agent"),
                authority: None,
                observed_at: None,
                novelty: 0.9,
                conflict_with: None,
                salience: 0.5,
                created_at: now,
                source_prompt: None,
                owner: Some("agent-1"),
                lint_json: None,
                domain: "acme-us",
                title: Some("ACME outage"),
                derived_from: "agent",
                producer_ref: Some("test-fixture"),
            },
        )
        .expect("acme insert");
        // A pre-Triage-shaped row: the column default ('global'), no title.
        let legacy: i64 = conn
            .query_row(
                "INSERT INTO proposals(kind, content, novelty, salience, created_at)
                 VALUES ('fact', 'legacy pending body', 0.9, 0.5, ?1) RETURNING id",
                [now],
                |r| r.get(0),
            )
            .unwrap();

        // The unscoped page (loopback posture) returns both, each labeled.
        let all = pending_page(&conn, "pending", MAX_PROPOSALS, None, None, None).expect("all");
        let acme_v = all.iter().find(|v| v.id == acme).expect("acme present");
        assert_eq!(acme_v.domain, "acme-us", "the row carries its stamp");
        assert_eq!(
            acme_v.title.as_deref(),
            Some("ACME outage"),
            "the caller's title round-trips"
        );
        let legacy_v = all.iter().find(|v| v.id == legacy).expect("legacy present");
        assert_eq!(
            legacy_v.domain, "global",
            "pre-Triage rows read 'global' (backfill default)"
        );
        assert_eq!(legacy_v.title, None, "no title, no invention");

        // The domain clamp narrows EXACTLY: the acme reviewer never sees the
        // global row; the global page keeps its own row.
        let scoped = pending_page(&conn, "pending", MAX_PROPOSALS, None, Some("acme-us"), None)
            .expect("acme");
        assert_eq!(scoped.len(), 1, "the clamp is exact, not additive");
        assert_eq!(scoped[0].id, acme);
        let global_page = pending_page(&conn, "pending", MAX_PROPOSALS, None, Some("global"), None)
            .expect("global");
        assert_eq!(global_page.len(), 1, "the global page keeps global rows");
        assert_eq!(global_page[0].id, legacy);
        assert!(
            pending_page(&conn, "pending", MAX_PROPOSALS, None, Some("beta-eu"), None)
                .expect("foreign")
                .is_empty(),
            "a foreign scope yields nothing (deny-by-default)"
        );

        // The by-id fence reads the row's own label (the approve/reject/edit
        // re-auth input), pending rows only.
        assert_eq!(
            pending_domain(&conn, acme).as_deref(),
            Some("acme-us"),
            "the re-auth reads the ROW's stamp, not the caller's claim"
        );
        assert_eq!(pending_domain(&conn, 424_242), None);
    }
}
