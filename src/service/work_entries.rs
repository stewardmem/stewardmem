//! The work-entry store's core (the day sheet, plan 01): a person's record
//! of what they handled. One line a person files — what they handled, for
//! which client label, optionally how long — keyed to their local day.
//!
//! ## The laws this core holds
//!
//! - **Owner-scoped, the chat-session shape.** Reads and writes move through
//!   [`OwnerScope`] (re-exported from the chat store — the same resolved
//!   record-gate owner set). A foreign id and an unknown id are the SAME
//!   refusal ([`WorkEntryError::NotFound`], deliberately unindexed).
//! - **The audit is the checked variant, inside the write's own tx.** Every
//!   write appends exactly one [`crate::audit::AuditKind::Work`] row through
//!   `record_tenant_checked` before its commit — never `record`, never
//!   `let _ =`. An audit failure fails the write: no entry can exist
//!   unaudited. The chain stores hashes of target + detail, so no entry
//!   text, no client label and no ref ever rides the chain raw.
//! - **Caps are Rust-side pure arbiters**, pinned by tests — SQL never
//!   decides a row's fate. The caps follow `MAX_LABEL_BYTES`' shape: bytes,
//!   never characters (240 CJK chars are 720 bytes; a byte cap refuses them,
//!   a character cap would not).
//! - **The day is a real calendar day.** `YYYY-MM-DD` exactly (no dashes
//!   missing, no trailing space), a real date (no month 13), year ≥ 1 (no
//!   year zero). The filer's local day — the kernel computes nothing; the
//!   caller names the day (the shell's `localMidnightUnix()` is day 5's
//!   business).
//! - **Screening at write.** Entry text passes the read-seam pipeline ONCE
//!   at write (`screened` — the chat store's law verbatim), so the stored
//!   form is exactly what the read seam would emit.
//! - **`seq` orders a person's day.** Assigned as MAX(seq)+1 per
//!   (owner, day) inside the write's tx; the unique index is the last line
//!   of defence.
//!
//! Wall-clock time enters as an argument (`now_unix`), so a pin can hold
//! the timestamps to a known second.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::audit::AuditStatus;
pub use crate::service::chat_sessions::OwnerScope;

/// The text ceiling, in BYTES (a character cap would pass 240 CJK chars).
pub const MAX_ENTRY_TEXT_BYTES: usize = 480;
/// The client label's ceiling, in bytes.
pub const MAX_ENTRY_CLIENT_BYTES: usize = 64;
/// The person's own reference's ceiling, in bytes.
pub const MAX_ENTRY_REF_BYTES: usize = 128;
/// The minutes floor (a workday is 1440 minutes; an entry is at least one).
pub const MIN_ENTRY_MINUTES: i64 = 1;
/// The minutes ceiling.
pub const MAX_ENTRY_MINUTES: i64 = 1440;
/// The bounds law's two page knobs — ONE definition, the chat store's
/// (dup_guard's law: the caps are the house's, not per-store copies).
pub use crate::service::chat_sessions::{DEFAULT_LIST_LIMIT, MAX_PAGE_LIMIT};

/// The closed kinds (the decisions record, 2026-12-13): the client-work
/// shapes and the two universal internal categories, decided before the
/// CHECK landed because a CHECK cannot change without a table rebuild.
pub const ENTRY_KINDS: [&str; 8] = ["ticket", "call", "chat", "email", "meeting", "admin", "task", "other"];

/// Typed service error (the ServiceError convention: one enum per module).
/// `NotFound` is the ONLY per-row refusal and it is deliberately unindexed —
/// unknown and foreign ids carry no distinguishing payload.
#[derive(Debug)]
pub enum WorkEntryError {
    /// Unknown id AND foreign id — identical by design.
    NotFound,
    /// The text is empty or over the byte ceiling. Carries the byte count.
    TextInvalid(usize),
    /// The client label is over the byte ceiling. Carries the byte count.
    ClientInvalid(usize),
    /// The ref is over the byte ceiling. Carries the byte count.
    RefInvalid(usize),
    /// The minutes are outside 1..=1440.
    MinutesInvalid(i64),
    /// The day is not a real `YYYY-MM-DD` calendar day (year ≥ 1).
    DayInvalid(String),
    /// The page is outside the bounds law (limit over the cap, negative).
    PageInvalid,
    /// The kind is not in the closed list. Carries the offending value.
    KindInvalid(String),
    /// The link is not the closed shape (unknown key, unknown type, a bad
    /// session key, a non-positive knowledge id), the linked chat does not
    /// exist or belongs to another person, or the linked article is absent
    /// or quarantined. Carries the reason, fixed-string by the Display law.
    /// Case links carry the connector posture: they land with the connector
    /// work (the decision record's default).
    LinkInvalid(String),
    /// A query or write failed; the rusqlite text travels unchanged.
    Storage(String),
    /// The audit write failed; the tx rolls back — the write never lands
    /// unaudited.
    Audit(crate::audit::AuditWriteError),
}

impl std::fmt::Display for WorkEntryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WorkEntryError::NotFound => write!(f, "work_entry_not_found"),
            WorkEntryError::TextInvalid(len) => write!(
                f,
                "the text is {len} bytes; the ceiling is {MAX_ENTRY_TEXT_BYTES}"
            ),
            WorkEntryError::ClientInvalid(len) => write!(
                f,
                "the client label is {len} bytes; the ceiling is {MAX_ENTRY_CLIENT_BYTES}"
            ),
            WorkEntryError::RefInvalid(len) => write!(
                f,
                "the ref is {len} bytes; the ceiling is {MAX_ENTRY_REF_BYTES}"
            ),
            WorkEntryError::MinutesInvalid(m) => write!(
                f,
                "the minutes are {m}; the range is {MIN_ENTRY_MINUTES}..={MAX_ENTRY_MINUTES}"
            ),
            WorkEntryError::DayInvalid(day) => write!(
                f,
                "the day is {day:?}; the shape is YYYY-MM-DD, a real calendar day, year >= 1"
            ),
            WorkEntryError::PageInvalid => write!(f, "the page is out of bounds"),
            WorkEntryError::KindInvalid(kind) => write!(
                f,
                "the kind is {kind:?}; the closed list is {:?}",
                ENTRY_KINDS
            ),
            WorkEntryError::LinkInvalid(why) => write!(f, "the link is refused: {why}"),
            WorkEntryError::Storage(e) => write!(f, "database error: {e}"),
            WorkEntryError::Audit(e) => write!(f, "audit row failed: {e}"),
        }
    }
}

impl From<rusqlite::Error> for WorkEntryError {
    fn from(e: rusqlite::Error) -> Self {
        WorkEntryError::Storage(e.to_string())
    }
}

impl From<crate::audit::AuditWriteError> for WorkEntryError {
    fn from(e: crate::audit::AuditWriteError) -> Self {
        WorkEntryError::Audit(e)
    }
}

/// One entry as stored. `text` is the SCREENED form; readers still pass it
/// through the read seam (idempotent — the emission boundary is where the
/// seam belongs). `link_json` is the closed capture link's stored form
/// (NULL when the entry is unlinked — the column's reserved shape from
/// plan 01).
#[derive(Debug, Clone)]
pub struct EntryRow {
    pub id: i64,
    pub owner: String,
    pub day: String,
    pub kind: String,
    pub text: String,
    pub client: String,
    pub ref_: String,
    pub minutes: Option<i64>,
    pub source: String,
    pub link_json: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub seq: i64,
}

/// What the filer offers at create time. `client`/`ref`/`minutes` are
/// optional; empty client/ref store as `''` (the column default's shape).
/// `link` is the parsed capture link (plan 05): present means the entry is
/// checked against its target at filing and stored `source: 'linked'`.
#[derive(Debug, Clone)]
pub struct EntryDraft<'a> {
    pub day: &'a str,
    pub kind: &'a str,
    pub text: &'a str,
    pub client: &'a str,
    pub ref_: &'a str,
    pub minutes: Option<i64>,
    pub link: Option<&'a WorkLink>,
}

/// What a correction may touch (plan 01 §4: text, client, ref, minutes,
/// kind; plan 05 adds the link). `None` = leave unchanged;
/// `Some(None)` = CLEAR the link; `Some(Some(link))` = set it. The source
/// follows the link: linked when present, manual when cleared. The link is
/// OWNED (the patch moves into the spawn_blocking task; the draft borrows
/// because the create handler's request outlives it — different lifetimes,
/// one shape each).
#[derive(Debug, Clone, Default)]
pub struct EntryPatch {
    pub text: Option<String>,
    pub client: Option<String>,
    pub ref_: Option<String>,
    pub minutes: Option<i64>,
    pub kind: Option<String>,
    pub link: Option<Option<WorkLink>>,
}

/// The write-time screen — the chat store's ONE definition, reused (the
/// stored form is the read-seam pipeline's output, computed ONCE at write).
use crate::service::chat_sessions::screened;

/// The day's fence: `YYYY-MM-DD` exactly, a real calendar day, year ≥ 1.
/// The kernel computes nothing about the filer's local day — the caller
/// names it — but storage never sees a day the wire would have refused.
pub fn valid_day(day: &str) -> bool {
    let b = day.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !b[..4].iter().all(|c| c.is_ascii_digit())
        || !b[5..7].iter().all(|c| c.is_ascii_digit())
        || !b[8..].iter().all(|c| c.is_ascii_digit())
    {
        return false;
    }
    let year: i16 = day[..4].parse().unwrap_or(0);
    let month: i8 = day[5..7].parse().unwrap_or(0);
    let day_of_month: i8 = day[8..].parse().unwrap_or(0);
    if year < 1 {
        return false;
    }
    jiff::civil::Date::new(year, month, day_of_month).is_ok()
}

/// The kind's fence: the closed list the CHECK enforces at the storage
/// layer, re-asserted here as the pure arbiter (SQL never decides a row's
/// fate — the arbiter refuses first, by name). The handler refuses through
/// this same arbiter, so the wire and the store name one vocabulary.
pub(crate) fn valid_entry_kind(kind: &str) -> bool {
    ENTRY_KINDS.contains(&kind)
}

/// The text's fence: non-empty after trim, at most [`MAX_ENTRY_TEXT_BYTES`]
/// BYTES. Returns the screened form.
fn bounded_text(text: &str) -> Result<String, WorkEntryError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(WorkEntryError::TextInvalid(0));
    }
    if trimmed.len() > MAX_ENTRY_TEXT_BYTES {
        return Err(WorkEntryError::TextInvalid(trimmed.len()));
    }
    Ok(screened(trimmed))
}

/// A label-ish field's fence (client, ref): optional, byte-capped, trimmed.
fn bounded_label_field(value: &str, cap: usize) -> Result<String, WorkEntryError> {
    let trimmed = value.trim();
    if trimmed.len() > cap {
        return Err(WorkEntryError::ClientInvalid(trimmed.len()));
    }
    Ok(trimmed.to_owned())
}

/// The minutes' fence: `None` stays `None` (optional — the decisions
/// record's law); a value outside 1..=1440 refuses by name.
fn bounded_minutes(minutes: Option<i64>) -> Result<Option<i64>, WorkEntryError> {
    match minutes {
        None => Ok(None),
        Some(m) if (MIN_ENTRY_MINUTES..=MAX_ENTRY_MINUTES).contains(&m) => Ok(Some(m)),
        Some(m) => Err(WorkEntryError::MinutesInvalid(m)),
    }
}

/// The link's ceiling: the session key rides the chat store's fence, the
/// article id a rowid — the JSON's own bytes are bounded by the request
/// body's 1 MiB cap before this fence sees it.
pub use crate::service::chat_sessions::MAX_SESSION_KEY_BYTES;

/// One parsed capture link (plan 05 §3): the entry points at a thing that
/// already exists instead of re-describing it. The reference is STORED AS
/// GIVEN and checked at filing; it is never re-verified on read (the target
/// may later be erased, and the entry is still the person's true
/// statement). Two types ship: `chat` and `article`. `case` is a KNOWN type
/// that waits for the connector work (the decision record's default) and
/// refuses by name until then.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkLink {
    /// A chat session the person just had. The stored reference is the
    /// session key — a random identifier, never subject text (the §4 pin).
    Chat { session_key: String },
    /// A knowledge article.
    Article { knowledge_id: i64 },
}

impl WorkLink {
    /// The stored form: the closed JSON the CHECK-era schema names.
    pub fn to_json(&self) -> String {
        match self {
            WorkLink::Chat { session_key } => serde_json::json!({
                "type": "chat",
                "session_key": session_key,
            })
            .to_string(),
            WorkLink::Article { knowledge_id } => serde_json::json!({
                "type": "article",
                "knowledge_id": knowledge_id,
            })
            .to_string(),
        }
    }

    /// The stored form parsed back (the read side).
    fn from_json(raw: &str) -> Option<WorkLink> {
        let value: serde_json::Value = serde_json::from_str(raw).ok()?;
        parse_link(&value).ok().flatten()
    }
}

/// The link's pure fence (plan 05 §3): the closed shape, unknown keys and
/// unknown types refused BY NAME. `None` (absent or explicit null) is the
/// unlinked entry. The fence is the SERVICE's, so every future caller
/// inherits it — SQL never decides a row's fate.
pub fn parse_link(
    value: &serde_json::Value,
) -> Result<Option<WorkLink>, WorkEntryError> {
    if value.is_null() {
        return Ok(None);
    }
    let obj = value.as_object().ok_or_else(|| {
        WorkEntryError::LinkInvalid("the link must be a JSON object".to_owned())
    })?;
    let type_ = obj
        .get("type")
        .and_then(|t| t.as_str())
        .ok_or_else(|| {
            WorkEntryError::LinkInvalid("the link names no type".to_owned())
        })?;
    for key in obj.keys() {
        let known = matches!(key.as_str(), "type" | "session_key" | "knowledge_id");
        if !known {
            return Err(WorkEntryError::LinkInvalid(format!(
                "{key:?} is not a link key; the closed keys are type, session_key, knowledge_id"
            )));
        }
    }
    match type_ {
        "chat" => {
            if obj.contains_key("knowledge_id") {
                return Err(WorkEntryError::LinkInvalid(
                    "a chat link carries session_key, not knowledge_id".to_owned(),
                ));
            }
            let key = obj
                .get("session_key")
                .and_then(|k| k.as_str())
                .ok_or_else(|| {
                    WorkEntryError::LinkInvalid(
                        "a chat link carries the session key".to_owned(),
                    )
                })?;
            if key.is_empty() || key.len() > MAX_SESSION_KEY_BYTES {
                return Err(WorkEntryError::LinkInvalid(format!(
                    "the session key is {} bytes; the ceiling is {MAX_SESSION_KEY_BYTES}",
                    key.len()
                )));
            }
            if key.split_whitespace().count() != 1 {
                return Err(WorkEntryError::LinkInvalid(
                    "the session key must be a single token".to_owned(),
                ));
            }
            Ok(Some(WorkLink::Chat {
                session_key: key.to_owned(),
            }))
        }
        "article" => {
            if obj.contains_key("session_key") {
                return Err(WorkEntryError::LinkInvalid(
                    "an article link carries knowledge_id, not session_key".to_owned(),
                ));
            }
            let id = obj
                .get("knowledge_id")
                .and_then(|k| k.as_i64())
                .ok_or_else(|| {
                    WorkEntryError::LinkInvalid(
                        "an article link carries the knowledge id".to_owned(),
                    )
                })?;
            if id < 1 {
                return Err(WorkEntryError::LinkInvalid(
                    "the knowledge id is a positive rowid".to_owned(),
                ));
            }
            Ok(Some(WorkLink::Article { knowledge_id: id }))
        }
        "case" => Err(WorkEntryError::LinkInvalid(
            "case links land with the connector work; the closed types that ship are chat and article"
                .to_owned(),
        )),
        other => Err(WorkEntryError::LinkInvalid(format!(
            "the link type is {other:?}; the closed types are chat and article (case lands with the connector work)"
        ))),
    }
}

/// The filing-time check (plan 05 §3's owner fence): the linked chat must
/// EXIST and be the FILER'S OWN (the stored session owner matches the
/// entry's owner stamp — both come from `content_owner_stamp`, the same
/// encoding); the linked article must exist and not be flagged. A link is
/// checked WHEN THE ENTRY IS FILED and stored as given; reads never
/// re-verify (the §4 law).
pub fn verify_entry_link(
    conn: &Connection,
    owner: &str,
    link: &WorkLink,
) -> Result<(), WorkEntryError> {
    match link {
        WorkLink::Chat { session_key } => {
            let stored_owner: Option<String> = conn
                .query_row(
                    "SELECT owner FROM chat_sessions WHERE session_key = ?1",
                    params![session_key],
                    |r| r.get(0),
                )
                .map(Some)
                .or_else(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => Ok(None),
                    other => Err(WorkEntryError::from(other)),
                })?;
            let Some(stored) = stored_owner else {
                return Err(WorkEntryError::LinkInvalid(
                    "the linked chat does not exist".to_owned(),
                ));
            };
            if stored != owner {
                return Err(WorkEntryError::LinkInvalid(
                    "the linked chat belongs to another person".to_owned(),
                ));
            }
            Ok(())
        }
        WorkLink::Article { knowledge_id } => {
            let flagged: Option<i64> = conn
                .query_row(
                    "SELECT flagged FROM knowledge WHERE id = ?1",
                    params![knowledge_id],
                    |r| r.get(0),
                )
                .map(Some)
                .or_else(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => Ok(None),
                    other => Err(WorkEntryError::from(other)),
                })?;
            let Some(flagged) = flagged else {
                return Err(WorkEntryError::LinkInvalid(
                    "the linked article does not exist".to_owned(),
                ));
            };
            if flagged != 0 {
                return Err(WorkEntryError::LinkInvalid(
                    "the linked article is quarantined".to_owned(),
                ));
            }
            Ok(())
        }
    }
}

/// The link's title at read (plan 05 §3): a chat link resolves to the
/// session's label — which the store already names from the first prompt's
/// head — or the first 40 characters of its first user turn when the label
/// was never given; an article link resolves to the knowledge title. The
/// resolution is EXISTENCE-ONLY: a target that no longer resolves reads as
/// `resolved: false` and carries no title (the sheet renders "removed"),
/// never a failure of the sheet.
fn resolve_title(conn: &Connection, link: &WorkLink) -> Option<String> {
    match link {
        WorkLink::Chat { session_key } => {
            let id: Option<i64> = conn
                .query_row(
                    "SELECT id FROM chat_sessions WHERE session_key = ?1",
                    params![session_key],
                    |r| r.get(0),
                )
                .map(Some)
                .unwrap_or(None);
            let id = id?;
            let label: String = conn
                .query_row(
                    "SELECT label FROM chat_sessions WHERE id = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .unwrap_or_default();
            let trimmed = label.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
            // The label-less session: the first user turn's head, the same
            // 40-character shape the store's own naming uses.
            let first: String = conn
                .query_row(
                    "SELECT content FROM chat_turns
                     WHERE session_id = ?1 AND role = 'user'
                     ORDER BY seq ASC LIMIT 1",
                    params![id],
                    |r| r.get(0),
                )
                .unwrap_or_default();
            let stripped = crate::strip_invisible::strip_invisible(&first);
            let head: String = stripped.trim().chars().take(40).collect();
            if head.is_empty() {
                None
            } else {
                Some(head)
            }
        }
        WorkLink::Article { knowledge_id } => {
            conn.query_row(
                "SELECT title FROM knowledge WHERE id = ?1",
                params![knowledge_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .ok()
            .flatten()
            .filter(|t| !t.trim().is_empty())
        }
    }
}

/// The wire's link object for one stored `link_json`: `{type, ...reference,
/// title, resolved}` — the resolved title present only when the target
/// still exists (§5: the entries and sheet reads return `link` with a
/// resolved title and a resolved flag). `None` for an unlinked entry.
pub fn link_wire(conn: &Connection, link_json: Option<&str>) -> Option<serde_json::Value> {
    let raw = link_json?;
    let link = WorkLink::from_json(raw)?;
    let mut wire = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    let obj = wire.as_object_mut()?;
    match resolve_title(conn, &link) {
        Some(title) => {
            obj.insert("title".to_owned(), serde_json::json!(title));
            obj.insert("resolved".to_owned(), serde_json::json!(true));
        }
        None => {
            obj.insert("title".to_owned(), serde_json::Value::Null);
            obj.insert("resolved".to_owned(), serde_json::json!(false));
        }
    }
    Some(wire)
}

/// The page's fence (the bounds law): limit 0 means "the default", a limit
/// over the cap or a negative offset refuses.
pub fn bounded_page(limit: i64, offset: i64) -> Result<(i64, i64), WorkEntryError> {
    if offset < 0 || limit < 0 || limit > MAX_PAGE_LIMIT {
        return Err(WorkEntryError::PageInvalid);
    }
    let limit = if limit == 0 { DEFAULT_LIST_LIMIT } else { limit };
    Ok((limit, offset))
}

fn entry_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<EntryRow> {
    Ok(EntryRow {
        id: r.get(0)?,
        owner: r.get(1)?,
        day: r.get(2)?,
        kind: r.get(3)?,
        text: r.get(4)?,
        client: r.get(5)?,
        ref_: r.get(6)?,
        minutes: r.get(7)?,
        source: r.get(8)?,
        link_json: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
        seq: r.get(12)?,
    })
}

const ENTRY_COLS: &str = "id, owner, day, kind, text, client, ref, minutes, source, link_json, created_at, updated_at, seq";

/// File one entry: the write's own tx, the row, then the checked audit row,
/// then the commit. The audit failure rolls the write back — no entry can
/// exist unaudited. `owner` is the filer's owner stamp (the principal's sub
/// or the loopback label — always attributable, the DSAR lesson).
pub fn insert_entry(
    conn: &mut Connection,
    _scope: &OwnerScope,
    owner: &str,
    draft: &EntryDraft<'_>,
    now_unix: i64,
) -> Result<EntryRow, WorkEntryError> {
    if !valid_day(draft.day) {
        return Err(WorkEntryError::DayInvalid(draft.day.to_owned()));
    }
    if !valid_entry_kind(draft.kind) {
        // The wire validates the kind against the same closed list first;
        // this arbiter is the storage boundary's own refusal (SQL never
        // decides a row's fate — and the CHECK is the last line, not the
        // first).
        return Err(WorkEntryError::KindInvalid(draft.kind.to_owned()));
    }
    let text = bounded_text(draft.text)?;
    let client = bounded_label_field(draft.client, MAX_ENTRY_CLIENT_BYTES)?;
    let ref_ = bounded_label_field(draft.ref_, MAX_ENTRY_REF_BYTES)?;
    let minutes = bounded_minutes(draft.minutes)?;
    // The link's fence and filing-time check (plan 05): parsed by the
    // CALLER (the handler parses the wire value through `parse_link` so a
    // malformed shape refuses before the store opens), verified against its
    // target HERE — inside the write's own tx so the check and the row
    // commit together (a session erased mid-write refuses cleanly).
    let link_json = draft.link.map(WorkLink::to_json);
    let source = if draft.link.is_some() { "linked" } else { "manual" };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(link) = draft.link {
        verify_entry_link(&tx, owner, link)?;
    }
    // seq: MAX+1 for this (owner, day), inside the tx — the unique index is
    // the last line of defence, the arbiter is the assignment.
    tx.execute(
        "INSERT INTO work_entries(owner, day, kind, text, client, ref, minutes, source, link_json, created_at, updated_at, seq)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10,
             COALESCE((SELECT MAX(seq) FROM work_entries WHERE owner = ?1 AND day = ?2), 0) + 1)",
        params![
            owner,
            draft.day,
            draft.kind,
            text,
            client,
            ref_,
            minutes,
            source,
            link_json,
            now_unix
        ],
    )?;
    let id = tx.last_insert_rowid();
    crate::audit::record_tenant_checked(
        &tx,
        crate::audit::AuditKind::Work,
        owner,
        &format!("work_entry:{id}"),
        AuditStatus::Ok,
        "work_entry_create",
        crate::audit::DEFAULT_TENANT,
    )?;
    let row = tx
        .query_row(
            &format!("SELECT {ENTRY_COLS} FROM work_entries WHERE id = ?1"),
            params![id],
            entry_row,
        )
        .map_err(WorkEntryError::from)?;
    tx.commit()?;
    Ok(row)
}

/// The caller's own page for a day (or the newest first without one),
/// oldest-newest by (day DESC, seq DESC) — the day sheet reads one day;
/// without a day the recent history reads newest first. Returns the page
/// and the total within the same scope+day filter.
pub fn list_entries(
    conn: &Connection,
    scope: &OwnerScope,
    day: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<EntryRow>, i64), WorkEntryError> {
    let (limit, offset) = bounded_page(limit, offset)?;
    if let Some(d) = day
        && !valid_day(d)
    {
        return Err(WorkEntryError::DayInvalid(d.to_owned()));
    }
    // Bind order: the scope's owners first (placeholders ?1..), then the
    // day, then the page — every fragment knows its offset.
    let mut binds: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    let (owner_sql, owners) = scope_clause(scope, 0);
    for o in &owners {
        binds.push(Box::new(o.clone()));
    }
    let day_sql = if let Some(d) = day {
        binds.push(Box::new(d.to_owned()));
        format!(" AND day = ?{}", binds.len())
    } else {
        String::new()
    };
    let where_sql = format!("{owner_sql}{day_sql}");
    let total: i64 = bind_and_query_one(
        conn,
        &format!("SELECT COUNT(*) FROM work_entries WHERE {where_sql}"),
        &binds,
    )?;
    let limit_index = binds.len() + 1;
    let offset_index = binds.len() + 2;
    let query_sql = format!(
        "SELECT {ENTRY_COLS} FROM work_entries WHERE {where_sql} \
         ORDER BY day DESC, seq DESC, id DESC \
         LIMIT ?{limit_index} OFFSET ?{offset_index}"
    );
    let mut stmt = conn.prepare(&query_sql)?;
    binds.push(Box::new(limit));
    binds.push(Box::new(offset));
    let refs: Vec<&dyn rusqlite::ToSql> = binds.iter().map(|b| b.as_ref()).collect();
    let rows = stmt.query_map(refs.as_slice(), entry_row)?.flatten().collect();
    Ok((rows, total))
}

/// A tiny binder: one query returning one i64, with boxed params.
fn bind_and_query_one(
    conn: &Connection,
    sql: &str,
    binds: &[Box<dyn rusqlite::ToSql>],
) -> Result<i64, WorkEntryError> {
    let mut stmt = conn.prepare(sql)?;
    let refs: Vec<&dyn rusqlite::ToSql> = binds.iter().map(|b| b.as_ref()).collect();
    Ok(stmt.query_row(refs.as_slice(), |r| r.get(0))?)
}

/// The scope as (WHERE fragment, owners) — the chat store's clause shape
/// with its offset law: the IN-list's placeholders start AFTER `offset`
/// bound parameters, so a caller's own `?1..` predicates (the row id) cannot
/// collide with the scope's. pub(crate): the targets store reuses it (one
/// definition — dup_guard's law).
pub(crate) fn scope_clause(scope: &OwnerScope, offset: usize) -> (String, Vec<String>) {
    match &scope.owner_in {
        None => ("1=1".to_owned(), Vec::new()),
        Some(owners) if owners.is_empty() => ("1=0".to_owned(), Vec::new()),
        Some(owners) => {
            let placeholders = owners
                .iter()
                .enumerate()
                .map(|(i, _)| format!("?{}", i + offset + 1))
                .collect::<Vec<_>>()
                .join(",");
            (format!("owner IN ({placeholders})"), owners.clone())
        }
    }
}

/// The one-row read for PATCH/DELETE, WITH the scope's owner predicate in
/// the same statement — the check-then-act closure is one unit (the
/// quarantine core's law). `None` = unknown AND foreign, identical.
fn owned_entry_row(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
    scope: &OwnerScope,
) -> Result<Option<EntryRow>, WorkEntryError> {
    let (where_sql, owners) = scope_clause(scope, 1);
    let sql = format!(
        "SELECT {ENTRY_COLS} FROM work_entries WHERE id = ?1 AND {where_sql}"
    );
    let mut binds: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(id)];
    for o in &owners {
        binds.push(Box::new(o.clone()));
    }
    let mut stmt = tx.prepare(&sql)?;
    let refs: Vec<&dyn rusqlite::ToSql> = binds.iter().map(|b| b.as_ref()).collect();
    Ok(stmt.query_row(refs.as_slice(), entry_row).optional()?)
}

/// Correct one entry. The patch's fences run first (by name), the write and
/// its audit row share one tx, and the foreign/unknown answer is `NotFound`.
pub fn update_entry(
    conn: &mut Connection,
    scope: &OwnerScope,
    id: i64,
    patch: &EntryPatch,
    actor: &str,
    now_unix: i64,
) -> Result<EntryRow, WorkEntryError> {
    // The arbiters run BEFORE the tx opens: a refusal by name costs the
    // caller nothing and the store nothing.
    let new_text = match &patch.text {
        Some(t) => Some(bounded_text(t)?),
        None => None,
    };
    let new_client = match &patch.client {
        Some(c) => Some(bounded_label_field(c, MAX_ENTRY_CLIENT_BYTES)?),
        None => None,
    };
    let new_ref = match &patch.ref_ {
        Some(r) => Some(bounded_label_field(r, MAX_ENTRY_REF_BYTES)?),
        None => None,
    };
    let new_minutes = match patch.minutes {
        None => None,
        Some(m) => Some(bounded_minutes(Some(m))?),
    };
    if let Some(k) = &patch.kind {
        if !valid_entry_kind(k) {
            return Err(WorkEntryError::KindInvalid(k.to_owned()));
        }
    }
    // The patch's link, three states (plan 05): None leaves it, Some(None)
    // clears it, Some(Some(link)) sets it — the set/clear arm is verified
    // inside the tx (the create's law). The source follows the link.
    let new_link_json = match &patch.link {
        None => None,
        Some(None) => Some(None),
        Some(Some(link)) => {
            verify_entry_link(conn, actor, link)?;
            Some(Some(link.to_json()))
        }
    };
    let link_now_linked = match &patch.link {
        None => None,
        Some(None) => Some(false),
        Some(Some(_)) => Some(true),
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(_row) = owned_entry_row(&tx, id, scope)? else {
        return Err(WorkEntryError::NotFound);
    };
    tx.execute(
        "UPDATE work_entries SET
            text = COALESCE(?2, text),
            client = COALESCE(?3, client),
            ref = COALESCE(?4, ref),
            minutes = COALESCE(?5, minutes),
            kind = COALESCE(?6, kind),
            link_json = CASE WHEN ?7 = 1 THEN ?8 ELSE link_json END,
            source = CASE WHEN ?7 = 1 THEN (CASE WHEN ?9 = 1 THEN 'linked' ELSE 'manual' END) ELSE source END,
            updated_at = ?10
         WHERE id = ?1",
        params![
            id,
            new_text,
            new_client,
            new_ref,
            new_minutes,
            patch.kind,
            patch.link.is_some(),
            new_link_json.flatten(),
            link_now_linked,
            now_unix
        ],
    )?;
    crate::audit::record_tenant_checked(
        &tx,
        crate::audit::AuditKind::Work,
        actor,
        &format!("work_entry:{id}"),
        AuditStatus::Ok,
        "work_entry_update",
        crate::audit::DEFAULT_TENANT,
    )?;
    let row = tx
        .query_row(
            &format!("SELECT {ENTRY_COLS} FROM work_entries WHERE id = ?1"),
            params![id],
            entry_row,
        )
        .map_err(WorkEntryError::from)?;
    tx.commit()?;
    Ok(row)
}

/// Remove one entry — hard delete, one `Work` audit row in the same tx. No
/// legal hold applies: the entry is the filer's own note, not case evidence
/// (plan 01 §7). The foreign/unknown answer is `NotFound`.
pub fn delete_entry(
    conn: &mut Connection,
    scope: &OwnerScope,
    id: i64,
    actor: &str,
) -> Result<(), WorkEntryError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(_row) = owned_entry_row(&tx, id, scope)? else {
        return Err(WorkEntryError::NotFound);
    };
    tx.execute("DELETE FROM work_entries WHERE id = ?1", params![id])?;
    crate::audit::record_tenant_checked(
        &tx,
        crate::audit::AuditKind::Work,
        actor,
        &format!("work_entry:{id}"),
        AuditStatus::Ok,
        "work_entry_delete",
        crate::audit::DEFAULT_TENANT,
    )?;
    tx.commit()?;
    Ok(())
}
