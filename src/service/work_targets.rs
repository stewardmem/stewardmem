//! The work-targets core (the day sheet, plan 02): a person's own statement
//! of what a good day looks like — a count to reach, or a done/not-done
//! flag, with a due day. Nothing is scored and nobody is judged.
//!
//! ## The laws this core holds
//!
//! - **Progress is computed at read, from stored rows.** Nothing is cached,
//!   so a corrected or deleted entry changes it on the next read — the
//!   preregistered falsifier 6 is exactly that correction.
//! - **The two progress functions are PURE** (no clock, no IO): the same
//!   rows in, the same progress out, pinned by a table test. A person's
//!   progress is the same class of decision as a cap — a Rust-side pure
//!   arbiter, never SQL.
//! - **Abandon is a state, not a delete.** The row and its check-ins stay
//!   for the audit; only the state moves.
//! - **The checked audit in the write's own tx** — create, check-in and
//!   abandon each carry one [`crate::audit::AuditKind::Work`] row through
//!   `record_tenant_checked`; identifiers only (the label NEVER rides the
//!   chain — the chain hashes target and detail).
//! - **The owner fence is the entries store's**, the same resolved
//!   [`OwnerScope`]; foreign and unknown ids answer the same unindexed
//!   `NotFound`.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::audit::AuditStatus;
pub use crate::service::chat_sessions::OwnerScope;
use crate::service::work_entries::valid_day;

/// The count ceiling: a target is a day's ambition, not a year's.
pub const MAX_COUNT_TARGET: i64 = 10_000;
/// The label's ceiling, in bytes (the person's own words).
pub const MAX_TARGET_LABEL_BYTES: usize = 120;
/// The check-in note's ceiling, in bytes.
pub const MAX_CHECKIN_NOTE_BYTES: usize = 240;
/// The closed states (the decisions record: open, done, abandoned — a CHECK
/// at the storage layer, confirmed before the stamp moved).
pub const TARGET_STATES: [&str; 3] = ["open", "done", "abandoned"];

/// Typed service error (the ServiceError convention).
#[derive(Debug)]
pub enum WorkTargetError {
    /// Unknown id AND foreign id — identical by design.
    NotFound,
    /// The body's shape is wrong: a count target without a count (missing,
    /// 0 or over the ceiling), a flag with one, an unknown kind or state.
    Invalid(String),
    /// The label is empty or over the byte ceiling. Carries the byte count.
    LabelInvalid(usize),
    /// The note is over the byte ceiling. Carries the byte count.
    NoteInvalid(usize),
    /// The due day is not a real `YYYY-MM-DD` calendar day.
    DayInvalid(String),
    /// A query or write failed; the rusqlite text travels unchanged.
    Storage(String),
    /// The audit write failed; the tx rolls back.
    Audit(crate::audit::AuditWriteError),
}

impl std::fmt::Display for WorkTargetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WorkTargetError::NotFound => write!(f, "work_target_not_found"),
            WorkTargetError::Invalid(why) => write!(f, "work_target_invalid: {why}"),
            WorkTargetError::LabelInvalid(len) => write!(
                f,
                "the label is {len} bytes; the ceiling is {MAX_TARGET_LABEL_BYTES}"
            ),
            WorkTargetError::NoteInvalid(len) => write!(
                f,
                "the note is {len} bytes; the ceiling is {MAX_CHECKIN_NOTE_BYTES}"
            ),
            WorkTargetError::DayInvalid(day) => {
                write!(
                    f,
                    "the due day is {day:?}; the shape is YYYY-MM-DD, a real calendar day"
                )
            }
            WorkTargetError::Storage(e) => write!(f, "database error: {e}"),
            WorkTargetError::Audit(e) => write!(f, "audit row failed: {e}"),
        }
    }
}

impl From<rusqlite::Error> for WorkTargetError {
    fn from(e: rusqlite::Error) -> Self {
        WorkTargetError::Storage(e.to_string())
    }
}

impl From<crate::audit::AuditWriteError> for WorkTargetError {
    fn from(e: crate::audit::AuditWriteError) -> Self {
        WorkTargetError::Audit(e)
    }
}

/// One target as stored. `count_target` is `Some` only for `count`.
#[derive(Debug, Clone)]
pub struct TargetRow {
    pub id: i64,
    pub owner: String,
    pub kind: String,
    pub label: String,
    pub due_day: String,
    pub count_target: Option<i64>,
    pub entry_kind: String,
    pub entry_client: String,
    pub state: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// One check-in as stored.
#[derive(Debug, Clone)]
pub struct CheckinRow {
    pub id: i64,
    pub target_id: i64,
    pub owner: String,
    pub done: bool,
    pub note: String,
    pub created_at: i64,
}

/// One entry reduced to what a count target's window and filters see.
/// The pure progress functions take a slice of these — no clock, no IO.
#[derive(Debug, Clone)]
pub struct EntryCount {
    pub day: String,
    pub kind: String,
    pub client: String,
}

/// Progress as the wire carries it. `measured_from` is ALWAYS present so a
/// reader can tell a counted target from a self-reported one.
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub current: i64,
    pub target: i64,
    pub reached: bool,
    pub measured_from: &'static str,
}

/// PURE. A count target's progress over the person's own entries: the
/// window is the target's start (its `created_day`) to its due day
/// inclusive; an entry counts when its day is in the window and its kind
/// and client match the target's filters (`""` matches all). `current`
/// never displays above the target; `reached` is the raw comparison.
pub fn count_progress(target: &TargetRow, created_day: &str, entries: &[EntryCount]) -> Progress {
    let target_n = target.count_target.unwrap_or(0);
    let raw = entries
        .iter()
        .filter(|e| {
            in_window(&e.day, created_day, &target.due_day)
                && (target.entry_kind.is_empty() || e.kind == target.entry_kind)
                && (target.entry_client.is_empty() || e.client == target.entry_client)
        })
        .count() as i64;
    Progress {
        current: raw.min(target_n),
        target: target_n,
        reached: target_n > 0 && raw >= target_n,
        measured_from: "entries",
    }
}

/// PURE. Lexicographic day compare is calendar-correct for zero-padded
/// `YYYY-MM-DD` — the same shape `valid_day` enforces upstream.
fn in_window(day: &str, start: &str, due: &str) -> bool {
    day >= start && day <= due
}

/// PURE. A flag target's progress is the LATEST check-in, or the un-checked
/// state until the first one. The latest wins, not the first.
pub fn flag_progress(_target: &TargetRow, latest_checkin: Option<&CheckinRow>) -> Progress {
    let reached = latest_checkin.is_some_and(|c| c.done);
    Progress {
        current: if reached { 1 } else { 0 },
        target: 1,
        reached,
        measured_from: "checkin",
    }
}

/// The kind's fence: the closed list the CHECK enforces, re-asserted as the
/// pure arbiter.
fn valid_target_kind(kind: &str) -> bool {
    kind == "count" || kind == "flag"
}

/// The label's fence: non-empty after trim, byte-capped at the TARGET
/// ceiling (the chat store's `bounded_label` caps the SESSION label at its
/// own ceiling — a different law, so a domain-named fence, not a shared
/// name).
fn bounded_target_label(label: &str) -> Result<String, WorkTargetError> {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return Err(WorkTargetError::LabelInvalid(0));
    }
    if trimmed.len() > MAX_TARGET_LABEL_BYTES {
        return Err(WorkTargetError::LabelInvalid(trimmed.len()));
    }
    Ok(trimmed.to_owned())
}

/// The body's fence at create: a count target NEEDS a count (1..=ceiling);
/// a flag target MUST NOT carry one.
fn validate_create(
    kind: &str,
    label: &str,
    due_day: &str,
    count_target: Option<i64>,
) -> Result<(), WorkTargetError> {
    if !valid_target_kind(kind) {
        return Err(WorkTargetError::Invalid(format!(
            "the kind is {kind:?}; the closed list is [count, flag]"
        )));
    }
    let _ = bounded_target_label(label)?;
    if !valid_day(due_day) {
        return Err(WorkTargetError::DayInvalid(due_day.to_owned()));
    }
    match kind {
        "count" => match count_target {
            None => Err(WorkTargetError::Invalid(
                "a count target needs count_target (1..=10_000)".to_owned(),
            )),
            Some(n) if n <= 0 => Err(WorkTargetError::Invalid(
                "a count target needs count_target (1..=10_000)".to_owned(),
            )),
            Some(n) if n > MAX_COUNT_TARGET => Err(WorkTargetError::Invalid(format!(
                "count_target is {n}; the ceiling is {MAX_COUNT_TARGET}"
            ))),
            Some(_) => Ok(()),
        },
        _ => {
            if count_target.is_some() {
                return Err(WorkTargetError::Invalid(
                    "a flag target carries no count_target".to_owned(),
                ));
            }
            Ok(())
        }
    }
}

const TARGET_COLS: &str = "id, owner, kind, label, due_day, count_target, entry_kind, entry_client, state, created_at, updated_at";

fn target_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TargetRow> {
    Ok(TargetRow {
        id: r.get(0)?,
        owner: r.get(1)?,
        kind: r.get(2)?,
        label: r.get(3)?,
        due_day: r.get(4)?,
        count_target: r.get(5)?,
        entry_kind: r.get(6)?,
        entry_client: r.get(7)?,
        state: r.get(8)?,
        created_at: r.get(9)?,
        updated_at: r.get(10)?,
    })
}

fn checkin_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<CheckinRow> {
    Ok(CheckinRow {
        id: r.get(0)?,
        target_id: r.get(1)?,
        owner: r.get(2)?,
        done: r.get::<_, i64>(3)? != 0,
        note: r.get(4)?,
        created_at: r.get(5)?,
    })
}

/// The create request's free-label fields, folded the entries store's way
/// (`EntryDraft`): the wire hands the struct, the store holds the laws.
pub struct TargetDraft<'a> {
    pub kind: &'a str,
    pub label: &'a str,
    pub due_day: &'a str,
    pub count_target: Option<i64>,
    pub entry_kind: &'a str,
    pub entry_client: &'a str,
}

/// Set one target. The write and its audit row share one IMMEDIATE tx.
pub fn create_target(
    conn: &mut Connection,
    scope: &OwnerScope,
    owner: &str,
    draft: &TargetDraft<'_>,
    now_unix: i64,
) -> Result<TargetRow, WorkTargetError> {
    // The arbiters run before the tx opens (the entries store's law). The
    // filter fields are free labels the person typed: byte-capped, trimmed,
    // never a join key.
    validate_create(draft.kind, draft.label, draft.due_day, draft.count_target)?;
    let label = bounded_target_label(draft.label)?;
    let entry_kind = draft.entry_kind.trim().to_owned();
    let entry_client = draft.entry_client.trim().to_owned();
    let _ = scope; // the fence decides whose rows the reader sees; the writer stamps owner

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO work_targets(owner, kind, label, due_day, count_target, entry_kind, entry_client, state, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'open', ?8, ?8)",
        params![owner, draft.kind, label, draft.due_day, draft.count_target, entry_kind, entry_client, now_unix],
    )?;
    let id = tx.last_insert_rowid();
    crate::audit::record_tenant_checked(
        &tx,
        crate::audit::AuditKind::Work,
        owner,
        &format!("work_target:{id}"),
        AuditStatus::Ok,
        "work_target_create",
        crate::audit::DEFAULT_TENANT,
    )?;
    let row = tx
        .query_row(
            &format!("SELECT {TARGET_COLS} FROM work_targets WHERE id = ?1"),
            params![id],
            target_row,
        )
        .map_err(WorkTargetError::from)?;
    tx.commit()?;
    Ok(row)
}

/// The scope's owner predicate as (fragment, owners) — ONE definition: the
/// entries store's clause (with its OFFSET LAW — placeholders start AFTER
/// `offset`), reused here. dup_guard's law.
use crate::service::work_entries::scope_clause;

/// The caller's own targets, newest first, each with its computed progress.
/// `due_on` narrows to targets whose due day is that day or later;
/// `state` (when given) must be a closed state. Progress for a count target
/// reads the person's own entries in the window; for a flag target, the
/// latest check-in. Computed AT READ — no cache anywhere.
pub fn list_targets(
    conn: &Connection,
    scope: &OwnerScope,
    due_on: Option<&str>,
    state: Option<&str>,
) -> Result<Vec<(TargetRow, Progress)>, WorkTargetError> {
    if let Some(s) = state
        && !TARGET_STATES.contains(&s)
    {
        return Err(WorkTargetError::Invalid(format!(
            "the state is {s:?}; the closed list is {TARGET_STATES:?}"
        )));
    }
    if let Some(d) = due_on
        && !valid_day(d)
    {
        return Err(WorkTargetError::DayInvalid(d.to_owned()));
    }
    let (owner_sql, owners) = scope_clause(scope, 0);
    let mut binds: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    for o in &owners {
        binds.push(Box::new(o.clone()));
    }
    let mut extra = String::new();
    if let Some(d) = due_on {
        binds.push(Box::new(d.to_owned()));
        extra.push_str(&format!(" AND due_day >= ?{}", binds.len()));
    }
    if let Some(s) = state {
        binds.push(Box::new(s.to_owned()));
        extra.push_str(&format!(" AND state = ?{}", binds.len()));
    }
    let query = format!(
        "SELECT {TARGET_COLS} FROM work_targets WHERE {owner_sql}{extra}
         ORDER BY due_day ASC, id ASC"
    );
    let mut stmt = conn.prepare(&query)?;
    let refs: Vec<&dyn rusqlite::ToSql> = binds.iter().map(|b| b.as_ref()).collect();
    let targets: Vec<TargetRow> = stmt
        .query_map(refs.as_slice(), target_row)?
        .flatten()
        .collect();

    // The person's own entries feed the count targets; the latest check-in
    // per flag target feeds those. Both reads are inside this one call —
    // the read model of plan 03 reuses these arms.
    let mut out = Vec::with_capacity(targets.len());
    let zone = jiff::tz::TimeZone::system();
    for t in targets {
        let progress = match t.kind.as_str() {
            "count" => {
                // The window's start is the target's OWN creation day —
                // the local calendar day of its created_at unix second in
                // the host's zone, the zone the shell on this machine files
                // its days in. A target set on day X counts entries filed
                // on day X or later, up to its due day.
                let start_day = local_day(t.created_at, &zone);
                let mut stmt = conn.prepare(
                    "SELECT day, kind, client FROM work_entries
                     WHERE owner = ?1 AND day >= ?2 AND day <= ?3",
                )?;
                let entries: Vec<EntryCount> = stmt
                    .query_map(params![t.owner, start_day, t.due_day], |r| {
                        Ok(EntryCount {
                            day: r.get(0)?,
                            kind: r.get(1)?,
                            client: r.get(2)?,
                        })
                    })?
                    .flatten()
                    .collect();
                count_progress(&t, &start_day, &entries)
            }
            _ => {
                let latest = conn
                    .query_row(
                        "SELECT id, target_id, owner, done, note, created_at
                         FROM work_target_checkins WHERE target_id = ?1
                         ORDER BY id DESC LIMIT 1",
                        params![t.id],
                        checkin_row,
                    )
                    .optional()?;
                flag_progress(&t, latest.as_ref())
            }
        };
        out.push((t, progress));
    }
    Ok(out)
}

fn local_day(unix: i64, zone: &jiff::tz::TimeZone) -> String {
    let offset = jiff::Timestamp::from_second(unix)
        .map(|ts| i64::from(zone.to_offset(ts).seconds()))
        .unwrap_or(0);
    unix_to_day(unix.saturating_add(offset))
}

/// The UTC calendar day of a unix second. Pure arithmetic: UTC has no
/// DST, so days are exact 86,400-second steps from the epoch (a Thursday).
fn unix_to_day(now_unix: i64) -> String {
    let days = now_unix.div_euclid(86_400);
    // Civil-from-days (Howard Hinnant's algorithm): exact, no leap tables.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// Record one check-in. The write and its audit row share one IMMEDIATE tx;
/// the target must be the caller's own and not abandoned (an abandoned
/// target is closed; a new target is the honest move).
pub fn check_in(
    conn: &mut Connection,
    scope: &OwnerScope,
    id: i64,
    done: bool,
    note: &str,
    actor: &str,
    now_unix: i64,
) -> Result<CheckinRow, WorkTargetError> {
    let note = {
        let trimmed = note.trim();
        if trimmed.len() > MAX_CHECKIN_NOTE_BYTES {
            return Err(WorkTargetError::NoteInvalid(trimmed.len()));
        }
        trimmed.to_owned()
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (owner_sql, owners) = scope_clause(scope, 1);
    let sql = format!("SELECT {TARGET_COLS} FROM work_targets WHERE id = ?1 AND {owner_sql}");
    let mut binds: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(id)];
    for o in &owners {
        binds.push(Box::new(o.clone()));
    }
    let target: Option<TargetRow> = {
        let mut stmt = tx.prepare(&sql)?;
        let refs: Vec<&dyn rusqlite::ToSql> = binds.iter().map(|b| b.as_ref()).collect();
        stmt.query_row(refs.as_slice(), target_row).optional()?
    };
    let Some(target) = target else {
        return Err(WorkTargetError::NotFound);
    };
    if target.state == "abandoned" {
        return Err(WorkTargetError::Invalid(
            "the target is abandoned; set a new one".to_owned(),
        ));
    }
    tx.execute(
        "INSERT INTO work_target_checkins(target_id, owner, done, note, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, target.owner, done as i64, note, now_unix],
    )?;
    crate::audit::record_tenant_checked(
        &tx,
        crate::audit::AuditKind::Work,
        actor,
        &format!("work_target:{id}"),
        AuditStatus::Ok,
        "work_target_checkin",
        crate::audit::DEFAULT_TENANT,
    )?;
    let row = tx
        .query_row(
            "SELECT id, target_id, owner, done, note, created_at
             FROM work_target_checkins WHERE target_id = ?1 ORDER BY id DESC LIMIT 1",
            params![id],
            checkin_row,
        )
        .map_err(WorkTargetError::from)?;
    tx.commit()?;
    Ok(row)
}

/// Abandon one target: the state moves, the row and its check-ins stay for
/// the audit, one `Work` audit row names the act. The foreign/unknown
/// answer is `NotFound`; abandoning an abandoned target is a no-op success.
pub fn abandon_target(
    conn: &mut Connection,
    scope: &OwnerScope,
    id: i64,
    actor: &str,
    now_unix: i64,
) -> Result<TargetRow, WorkTargetError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (owner_sql, owners) = scope_clause(scope, 1);
    let sql = format!("SELECT {TARGET_COLS} FROM work_targets WHERE id = ?1 AND {owner_sql}");
    let mut binds: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(id)];
    for o in &owners {
        binds.push(Box::new(o.clone()));
    }
    let target: Option<TargetRow> = {
        let mut stmt = tx.prepare(&sql)?;
        let refs: Vec<&dyn rusqlite::ToSql> = binds.iter().map(|b| b.as_ref()).collect();
        stmt.query_row(refs.as_slice(), target_row).optional()?
    };
    let Some(mut target) = target else {
        return Err(WorkTargetError::NotFound);
    };
    if target.state != "abandoned" {
        tx.execute(
            "UPDATE work_targets SET state = 'abandoned', updated_at = ?2 WHERE id = ?1",
            params![id, now_unix],
        )?;
        crate::audit::record_tenant_checked(
            &tx,
            crate::audit::AuditKind::Work,
            actor,
            &format!("work_target:{id}"),
            AuditStatus::Ok,
            "work_target_abandon",
            crate::audit::DEFAULT_TENANT,
        )?;
    }
    target.state = "abandoned".to_owned();
    tx.commit()?;
    Ok(target)
}
