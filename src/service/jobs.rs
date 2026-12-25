use std::collections::HashSet;

use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::audit::{AuditKind, AuditStatus, AuditWriteError, DEFAULT_TENANT};
use crate::service::chat_sessions::{OwnerScope, screened};

pub const MAX_PHASE_BYTES: usize = 64;
pub const MAX_JOB_MESSAGE_BYTES: usize = 240;
pub const MAX_ERROR_BYTES: usize = 480;
pub const MAX_LISTED_JOBS: i64 = 200;
pub const SAMPLE_UNITS: i64 = 64;
pub const SAMPLE_INTERVAL_MS: i64 = 2_000;
pub const KEEP_FINISHED_SECS: i64 = 30 * 86_400;
pub const REPORTER_SILENCE_SECS: i64 = 3_600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Import,
    Reindex,
    Coding,
    Index,
    Mirror,
}

impl JobKind {
    pub fn as_str(self) -> &'static str {
        match self {
            JobKind::Import => "import",
            JobKind::Reindex => "reindex",
            JobKind::Coding => "coding",
            JobKind::Index => "index",
            JobKind::Mirror => "mirror",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        [
            JobKind::Import,
            JobKind::Reindex,
            JobKind::Coding,
            JobKind::Index,
            JobKind::Mirror,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == raw)
    }

    pub fn runs_in_the_kernel(self) -> bool {
        matches!(self, JobKind::Reindex | JobKind::Coding)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Queued,
    Running,
    WaitingApproval,
    Completed,
    Failed,
    Cancelled,
}

impl JobState {
    pub fn as_str(self) -> &'static str {
        match self {
            JobState::Queued => "queued",
            JobState::Running => "running",
            JobState::WaitingApproval => "waiting_approval",
            JobState::Completed => "completed",
            JobState::Failed => "failed",
            JobState::Cancelled => "cancelled",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        [
            JobState::Queued,
            JobState::Running,
            JobState::WaitingApproval,
            JobState::Completed,
            JobState::Failed,
            JobState::Cancelled,
        ]
        .into_iter()
        .find(|state| state.as_str() == raw)
    }

    pub fn is_finished(self) -> bool {
        matches!(
            self,
            JobState::Completed | JobState::Failed | JobState::Cancelled
        )
    }

    pub fn is_working(self) -> bool {
        matches!(self, JobState::Queued | JobState::Running)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobSource {
    Api,
    Shell,
    Surface,
}

impl JobSource {
    pub fn as_str(self) -> &'static str {
        match self {
            JobSource::Api => "api",
            JobSource::Shell => "shell",
            JobSource::Surface => "surface",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        [JobSource::Api, JobSource::Shell, JobSource::Surface]
            .into_iter()
            .find(|source| source.as_str() == raw)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub id: String,
    pub kind: JobKind,
    pub state: JobState,
    pub phase: String,
    pub done: i64,
    pub total: i64,
    pub message: String,
    pub source: JobSource,
    pub owner: String,
    pub error: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub finished_at: Option<i64>,
}

pub type JobEvent = Job;

#[derive(Debug, Clone, Copy)]
pub struct Caller<'a> {
    pub scope: &'a OwnerScope,
    pub actor: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report<'a> {
    pub phase: &'a str,
    pub done: i64,
    pub total: i64,
    pub message: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ending<'a> {
    pub state: JobState,
    pub error: &'a str,
    pub last: Option<Report<'a>>,
}

impl<'a> Ending<'a> {
    pub fn new(state: JobState, error: &'a str) -> Self {
        Ending {
            state,
            error,
            last: None,
        }
    }

    pub fn after(self, done: i64) -> Self {
        let last = Report {
            phase: "",
            done,
            total: 0,
            message: "",
        };
        Ending {
            last: Some(last),
            ..self
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample<'a> {
    pub phase: &'a str,
    pub done: i64,
    pub written_ms: i64,
}

#[derive(Debug)]
pub enum JobError {
    Unknown,
    StateInvalid,
    NotCancellable,
    ProgressNonMonotonic,
    PhaseTooLong(usize),
    MessageTooLong(usize),
    ReindexRunning,
    Storage(String),
    Audit(AuditWriteError),
}

impl JobError {
    pub fn code(&self) -> &'static str {
        match self {
            JobError::Unknown => "job_unknown",
            JobError::StateInvalid => "job_state_invalid",
            JobError::NotCancellable => "job_not_cancellable",
            JobError::ProgressNonMonotonic => "job_progress_non_monotonic",
            JobError::PhaseTooLong(_) => "job_phase_too_long",
            JobError::MessageTooLong(_) => "job_message_too_long",
            JobError::ReindexRunning => "reindex_already_running",
            JobError::Storage(_) | JobError::Audit(_) => "internal",
        }
    }
}

impl std::fmt::Display for JobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JobError::Unknown => write!(f, "no job of yours has this id"),
            JobError::StateInvalid => {
                write!(f, "the job is not in a state that takes this report")
            }
            JobError::NotCancellable => write!(
                f,
                "the job has ended, or it waits for your approval; decide that in the review queue"
            ),
            JobError::ProgressNonMonotonic => write!(
                f,
                "the count goes backwards within a phase, or past the total"
            ),
            JobError::PhaseTooLong(len) => {
                write!(
                    f,
                    "the phase is {len} bytes; the ceiling is {MAX_PHASE_BYTES}"
                )
            }
            JobError::MessageTooLong(len) => write!(
                f,
                "the message is {len} bytes; the ceiling is {MAX_JOB_MESSAGE_BYTES}"
            ),
            JobError::ReindexRunning => {
                write!(f, "a reindex is running; wait for it or cancel it first")
            }
            JobError::Storage(e) => write!(f, "database error: {e}"),
            JobError::Audit(e) => write!(f, "audit row failed: {e}"),
        }
    }
}

impl From<rusqlite::Error> for JobError {
    fn from(e: rusqlite::Error) -> Self {
        JobError::Storage(e.to_string())
    }
}

impl From<AuditWriteError> for JobError {
    fn from(e: AuditWriteError) -> Self {
        JobError::Audit(e)
    }
}

const COLUMNS: &str = "id, kind, state, phase, done, total, message, source, owner, error, \
                       created_at, updated_at, finished_at";

pub(crate) fn one_of<T>(
    r: &Row<'_>,
    at: usize,
    parse: fn(&str) -> Option<T>,
) -> rusqlite::Result<T> {
    let raw: String = r.get(at)?;
    parse(&raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            at,
            Type::Text,
            format!("{raw:?} is outside the closed list").into(),
        )
    })
}

fn read(r: &Row<'_>) -> rusqlite::Result<Job> {
    Ok(Job {
        id: r.get(0)?,
        kind: one_of(r, 1, JobKind::parse)?,
        state: one_of(r, 2, JobState::parse)?,
        phase: r.get(3)?,
        done: r.get(4)?,
        total: r.get(5)?,
        message: r.get(6)?,
        source: one_of(r, 7, JobSource::parse)?,
        owner: r.get(8)?,
        error: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
        finished_at: r.get(12)?,
    })
}

pub(crate) fn immediately<T, E: From<rusqlite::Error>>(
    conn: &Connection,
    act: impl FnOnce(&Transaction<'_>) -> Result<T, E>,
) -> Result<T, E> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let outcome = act(&tx)?;
    tx.commit()?;
    Ok(outcome)
}

pub(crate) fn evidence(
    tx: &Transaction<'_>,
    kind: AuditKind,
    actor: &str,
    target: &str,
    act: &str,
) -> Result<(), AuditWriteError> {
    crate::audit::record_tenant_checked(
        tx,
        kind,
        actor,
        target,
        AuditStatus::Ok,
        act,
        DEFAULT_TENANT,
    )?;
    Ok(())
}

fn store(tx: &Transaction<'_>, job: &Job) -> Result<(), JobError> {
    let written = tx.execute(
        "UPDATE jobs SET state = ?2, phase = ?3, done = ?4, total = ?5, message = ?6,
                error = ?7, updated_at = ?8, finished_at = ?9
          WHERE id = ?1",
        params![
            job.id,
            job.state.as_str(),
            job.phase,
            job.done,
            job.total,
            job.message,
            job.error,
            job.updated_at,
            job.finished_at,
        ],
    )?;
    if written == 1 {
        Ok(())
    } else {
        Err(JobError::Unknown)
    }
}

fn clipped(text: &str, cap: usize) -> String {
    let clean = screened(text);
    clean[..clean.floor_char_boundary(cap)].to_owned()
}

fn within(text: &str, cap: usize, over: fn(usize) -> JobError) -> Result<String, JobError> {
    let text = text.trim();
    if text.len() > cap {
        return Err(over(text.len()));
    }
    Ok(clipped(text, cap))
}

pub fn should_write(prev: &Sample<'_>, next: &Sample<'_>, now_ms: i64) -> bool {
    next.phase != prev.phase
        || (next.done - prev.done >= SAMPLE_UNITS && now_ms - prev.written_ms >= SAMPLE_INTERVAL_MS)
}

fn counts_forward(job: &Job, report: &Report<'_>) -> bool {
    report.done >= 0
        && report.total >= 0
        && (report.total == 0 || report.done <= report.total)
        && (report.phase != job.phase || report.done >= job.done)
}

fn admits(job: &Job, report: &Report<'_>, now_ms: i64) -> Result<bool, JobError> {
    if !job.state.is_working() {
        return Err(JobError::StateInvalid);
    }
    if !counts_forward(job, report) {
        return Err(JobError::ProgressNonMonotonic);
    }
    let prev = Sample {
        phase: &job.phase,
        done: job.done,
        written_ms: job.updated_at * 1_000 + 999,
    };
    let next = Sample {
        phase: report.phase,
        done: report.done,
        written_ms: now_ms,
    };
    Ok(job.state == JobState::Queued || should_write(&prev, &next, now_ms))
}

pub fn create(
    conn: &Connection,
    kind: JobKind,
    source: JobSource,
    owner: &str,
    now: i64,
) -> Result<Job, JobError> {
    immediately(conn, |tx| {
        if kind == JobKind::Reindex && reindex_is_running(tx)? {
            return Err(JobError::ReindexRunning);
        }
        let job = Job {
            id: uuid::Uuid::new_v4().to_string(),
            kind,
            state: JobState::Queued,
            phase: String::new(),
            done: 0,
            total: 0,
            message: String::new(),
            source,
            owner: owner.to_owned(),
            error: String::new(),
            created_at: now,
            updated_at: now,
            finished_at: None,
        };
        tx.execute(
            "INSERT INTO jobs(id, kind, state, source, owner, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![
                job.id,
                kind.as_str(),
                job.state.as_str(),
                source.as_str(),
                owner,
                now
            ],
        )?;
        evidence(
            tx,
            AuditKind::Job,
            owner,
            &job.id,
            &format!("job_create {}", kind.as_str()),
        )?;
        Ok(job)
    })
}

fn reindex_is_running(conn: &Connection) -> Result<bool, JobError> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs WHERE kind = 'reindex' AND state IN ('queued','running'))",
        [],
        |r| r.get(0),
    )?)
}

pub fn progress(
    conn: &Connection,
    by: &Caller<'_>,
    id: &str,
    report: &Report<'_>,
    now_ms: i64,
) -> Result<Option<Job>, JobError> {
    let phase = within(report.phase, MAX_PHASE_BYTES, JobError::PhaseTooLong)?;
    let message = within(
        report.message,
        MAX_JOB_MESSAGE_BYTES,
        JobError::MessageTooLong,
    )?;
    let report = Report {
        phase: &phase,
        message: &message,
        ..*report
    };
    if !admits(&find(conn, by.scope, id)?, &report, now_ms)? {
        return Ok(None);
    }
    immediately(conn, |tx| {
        let mut job = find(tx, by.scope, id)?;
        if !admits(&job, &report, now_ms)? {
            return Ok(None);
        }
        job.state = JobState::Running;
        job.phase.clone_from(&phase);
        job.done = report.done;
        job.total = report.total;
        job.message.clone_from(&message);
        job.updated_at = now_ms.div_euclid(1_000);
        store(tx, &job)?;
        evidence(
            tx,
            AuditKind::Job,
            by.actor,
            id,
            &format!("job_progress {}", job.kind.as_str()),
        )?;
        Ok(Some(job))
    })
}

pub fn await_approval(
    conn: &Connection,
    by: &Caller<'_>,
    id: &str,
    now: i64,
) -> Result<Job, JobError> {
    immediately(conn, |tx| {
        let mut job = find(tx, by.scope, id)?;
        if job.state != JobState::Running {
            return Err(JobError::StateInvalid);
        }
        job.state = JobState::WaitingApproval;
        job.updated_at = now;
        store(tx, &job)?;
        evidence(tx, AuditKind::Job, by.actor, id, "job_waiting_approval")?;
        Ok(job)
    })
}

pub fn finish(
    conn: &Connection,
    by: &Caller<'_>,
    id: &str,
    ending: &Ending<'_>,
    now: i64,
) -> Result<Job, JobError> {
    immediately(conn, |tx| {
        let mut job = find(tx, by.scope, id)?;
        if job.state.is_finished() || !ending.state.is_finished() {
            return Err(JobError::StateInvalid);
        }
        if let Some(last) = &ending.last {
            let phase = within(last.phase, MAX_PHASE_BYTES, JobError::PhaseTooLong)?;
            let message = within(
                last.message,
                MAX_JOB_MESSAGE_BYTES,
                JobError::MessageTooLong,
            )?;
            let last = Report {
                phase: if phase.is_empty() { &job.phase } else { &phase },
                ..*last
            };
            if last.done > 0 || last.total > 0 {
                if !counts_forward(&job, &last) {
                    return Err(JobError::ProgressNonMonotonic);
                }
                (job.done, job.total) = (last.done, last.total);
            }
            job.phase = last.phase.to_owned();
            if !message.is_empty() {
                job.message = message;
            }
        }
        end(tx, by.actor, job, ending.state, ending.error, now)
    })
}

fn end(
    tx: &Transaction<'_>,
    actor: &str,
    mut job: Job,
    state: JobState,
    error: &str,
    now: i64,
) -> Result<Job, JobError> {
    job.state = state;
    job.error = clipped(error, MAX_ERROR_BYTES);
    job.updated_at = now;
    job.finished_at = Some(now);
    if state == JobState::Completed && job.total > 0 {
        job.done = job.total;
    }
    store(tx, &job)?;
    evidence(
        tx,
        AuditKind::Job,
        actor,
        &job.id,
        &format!("job_finish {}", state.as_str()),
    )?;
    Ok(job)
}

pub fn cancel(conn: &Connection, by: &Caller<'_>, id: &str, now: i64) -> Result<Job, JobError> {
    immediately(conn, |tx| {
        let job = find(tx, by.scope, id)?;
        if !job.state.is_working() {
            return Err(JobError::NotCancellable);
        }
        end(tx, by.actor, job, JobState::Cancelled, "", now)
    })
}

pub fn find(conn: &Connection, scope: &OwnerScope, id: &str) -> Result<Job, JobError> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM jobs WHERE id = ?1"),
        [id],
        read,
    )
    .optional()?
    .filter(|job| scope.admits(&job.owner))
    .ok_or(JobError::Unknown)
}

fn listed(
    conn: &Connection,
    scope: &OwnerScope,
    among: &str,
    limit: i64,
) -> Result<Vec<Job>, JobError> {
    let (owned, owners) = scope.clause_for(0);
    let limit = limit.clamp(1, MAX_LISTED_JOBS);
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM jobs WHERE {owned} AND {among}
          ORDER BY created_at DESC, rowid DESC LIMIT {limit}"
    ))?;
    let jobs = stmt
        .query_map(rusqlite::params_from_iter(owners), read)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(jobs)
}

pub fn newest(conn: &Connection, scope: &OwnerScope, limit: i64) -> Result<Vec<Job>, JobError> {
    listed(conn, scope, "1=1", limit)
}

pub fn unfinished(conn: &Connection, scope: &OwnerScope) -> Result<Vec<Job>, JobError> {
    listed(conn, scope, "finished_at IS NULL", MAX_LISTED_JOBS)
}

fn was_interrupted(job: &Job, under_review: &HashSet<String>, now: i64) -> bool {
    if job.state == JobState::WaitingApproval {
        return !under_review.contains(&job.id);
    }
    job.kind.runs_in_the_kernel() || now - job.updated_at > REPORTER_SILENCE_SECS
}

pub fn close_interrupted(conn: &Connection, now: i64) -> Result<usize, JobError> {
    immediately(conn, |tx| {
        let open: Vec<Job> = tx
            .prepare(&format!(
                "SELECT {COLUMNS} FROM jobs WHERE finished_at IS NULL"
            ))?
            .query_map([], read)?
            .collect::<rusqlite::Result<_>>()?;
        let under_review = crate::service::coding_change_set::jobs_under_review(tx)?;
        let mut closed = 0;
        for job in open {
            if was_interrupted(&job, &under_review, now) {
                end(tx, "kernel", job, JobState::Failed, "job_interrupted", now)?;
                closed += 1;
            }
        }
        Ok(closed)
    })
}

pub fn tidy(conn: &Connection, now: i64) -> Result<(), JobError> {
    close_interrupted(conn, now)?;
    sweep(conn, now - KEEP_FINISHED_SECS)?;
    Ok(())
}

pub(crate) fn erase_subject(tx: &Transaction<'_>, subject: &str) -> rusqlite::Result<usize> {
    let named = crate::workflow::kcs::like_contains_pattern(subject);
    tx.execute(
        "DELETE FROM jobs WHERE owner = ?1 OR message LIKE ?2 ESCAPE '\\'
            OR error LIKE ?2 ESCAPE '\\' OR phase LIKE ?2 ESCAPE '\\'",
        params![subject, named],
    )
}

pub fn sweep(conn: &Connection, older_than: i64) -> Result<usize, JobError> {
    immediately(conn, |tx| {
        let gone = tx.execute("DELETE FROM jobs WHERE finished_at < ?1", [older_than])?;
        if gone > 0 {
            evidence(
                tx,
                AuditKind::Job,
                "kernel",
                "jobs",
                &format!("job_sweep {gone}"),
            )?;
        }
        Ok(gone)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;
    const NOW_MS: i64 = NOW * 1_000;

    fn store() -> Connection {
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut conn = Connection::open_in_memory().expect("memory store");
        crate::migration::run_migration(&mut conn, 0).expect("migration");
        conn
    }

    fn started(conn: &Connection, kind: JobKind, owner: &str) -> Job {
        create(conn, kind, JobSource::Api, owner, NOW).expect("create")
    }

    fn at<'a>(phase: &'a str, done: i64, total: i64) -> Report<'a> {
        Report {
            phase,
            done,
            total,
            message: "",
        }
    }

    fn evidence_rows(conn: &Connection, detail: &str) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM audit_events WHERE kind = 'job' AND detail_hash = ?1",
            [crate::audit::hash(detail)],
            |r| r.get(0),
        )
        .expect("audit rows")
    }

    #[test]
    fn a_job_runs_from_create_to_finish_and_the_chain_verifies() {
        let conn = store();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        let job = started(&conn, JobKind::Import, "ada");
        assert_eq!(job.state, JobState::Queued);
        let job = progress(&conn, &by, &job.id, &at("reading", 3, 10), NOW_MS)
            .expect("progress")
            .expect("a first phase always writes");
        assert_eq!((job.state, job.done, job.total), (JobState::Running, 3, 10));
        let job = finish(
            &conn,
            &by,
            &job.id,
            &Ending::new(JobState::Completed, ""),
            NOW + 9,
        )
        .expect("finish");
        assert_eq!(job.state, JobState::Completed);
        assert_eq!(job.done, 10, "a completed job did every unit of its total");
        assert_eq!(job.finished_at, Some(NOW + 9));
        assert_eq!(find(&conn, &all, &job.id).expect("find"), job);
        assert_eq!(evidence_rows(&conn, "job_create import"), 1);
        assert_eq!(evidence_rows(&conn, "job_progress import"), 1);
        assert_eq!(evidence_rows(&conn, "job_finish completed"), 1);
        assert!(crate::audit::verify_chain(&conn));
    }

    #[test]
    fn a_cancelled_job_never_completes() {
        let conn = store();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        let job = started(&conn, JobKind::Import, "ada");
        let cancelled = cancel(&conn, &by, &job.id, NOW).expect("cancel");
        assert_eq!(cancelled.state, JobState::Cancelled);
        assert_eq!(evidence_rows(&conn, "job_finish cancelled"), 1);
        for refused in [
            finish(
                &conn,
                &by,
                &job.id,
                &Ending::new(JobState::Completed, ""),
                NOW,
            )
            .err(),
            progress(&conn, &by, &job.id, &at("reading", 1, 2), NOW_MS).err(),
            await_approval(&conn, &by, &job.id, NOW).err(),
        ] {
            assert_eq!(refused.expect("refused").code(), "job_state_invalid");
        }
        assert_eq!(
            cancel(&conn, &by, &job.id, NOW).expect_err("twice").code(),
            "job_not_cancellable"
        );
        assert_eq!(find(&conn, &all, &job.id).expect("find"), cancelled);
    }

    #[test]
    fn only_a_finished_state_finishes_a_job() {
        let conn = store();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        let job = started(&conn, JobKind::Import, "ada");
        for state in [
            JobState::Queued,
            JobState::Running,
            JobState::WaitingApproval,
        ] {
            assert_eq!(
                finish(&conn, &by, &job.id, &Ending::new(state, ""), NOW)
                    .expect_err("not an end")
                    .code(),
                "job_state_invalid"
            );
        }
    }

    #[test]
    fn the_end_keeps_the_last_count_the_sampler_held_back() {
        let conn = store();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        let id = started(&conn, JobKind::Import, "ada").id;
        progress(&conn, &by, &id, &at("reading", 1, 10), NOW_MS).expect("progress");
        let ending = |done| Ending {
            last: Some(at("reading", done, 10)),
            ..Ending::new(JobState::Failed, "disk full")
        };
        for (done, name) in [(0, None), (11, Some("job_progress_non_monotonic"))] {
            if let Some(name) = name {
                let refused = finish(&conn, &by, &id, &ending(done), NOW);
                assert_eq!(refused.expect_err("refused").code(), name);
            }
        }
        let job = finish(&conn, &by, &id, &ending(7), NOW).expect("finish");
        assert_eq!((job.done, job.total), (7, 10));
        assert_eq!(
            (job.phase.as_str(), job.error.as_str()),
            ("reading", "disk full")
        );
    }

    #[test]
    fn a_job_that_waits_for_approval_is_decided_by_the_review_queue() {
        let conn = store();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        let job = started(&conn, JobKind::Coding, "ada");
        assert_eq!(
            await_approval(&conn, &by, &job.id, NOW)
                .expect_err("it never ran")
                .code(),
            "job_state_invalid"
        );
        progress(&conn, &by, &job.id, &at("working", 0, 0), NOW_MS).expect("progress");
        let job = await_approval(&conn, &by, &job.id, NOW).expect("waits");
        assert_eq!(job.state, JobState::WaitingApproval);
        assert_eq!(
            cancel(&conn, &by, &job.id, NOW).expect_err("waits").code(),
            "job_not_cancellable"
        );
        finish(
            &conn,
            &by,
            &job.id,
            &Ending::new(JobState::Completed, ""),
            NOW,
        )
        .expect("applied");
    }

    #[test]
    fn the_count_never_passes_the_total_or_goes_back_within_a_phase() {
        let conn = store();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        let id = started(&conn, JobKind::Import, "ada").id;
        progress(&conn, &by, &id, &at("reading", 5, 10), NOW_MS).expect("progress");
        for bad in [
            at("reading", 11, 10),
            at("reading", 4, 10),
            at("writing", -1, 10),
            at("writing", 0, -1),
        ] {
            assert_eq!(
                progress(&conn, &by, &id, &bad, NOW_MS + 60_000)
                    .expect_err("refused")
                    .code(),
                "job_progress_non_monotonic"
            );
        }
        let next = progress(&conn, &by, &id, &at("writing", 0, 3), NOW_MS)
            .expect("a new phase counts from zero")
            .expect("written");
        assert_eq!((next.done, next.total), (0, 3));
        let open = progress(&conn, &by, &id, &at("walking", 900, 0), NOW_MS)
            .expect("a total of zero is a size nobody knows yet")
            .expect("written");
        assert_eq!((open.done, open.total), (900, 0));
    }

    #[test]
    fn the_sampler_writes_on_a_new_phase_or_on_enough_units_and_time() {
        let prev = Sample {
            phase: "reading",
            done: 100,
            written_ms: NOW_MS,
        };
        let next = |phase, done| Sample {
            phase,
            done,
            written_ms: NOW_MS,
        };
        assert!(should_write(&prev, &next("writing", 100), NOW_MS));
        assert!(should_write(&prev, &next("reading", 164), NOW_MS + 2_000));
        assert!(!should_write(&prev, &next("reading", 163), NOW_MS + 9_000));
        assert!(!should_write(&prev, &next("reading", 900), NOW_MS + 1_999));
    }

    #[test]
    fn a_sampled_report_writes_neither_a_row_nor_evidence() {
        let conn = store();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        let id = started(&conn, JobKind::Import, "ada").id;
        progress(&conn, &by, &id, &at("reading", 0, 500), NOW_MS).expect("progress");
        let before = find(&conn, &all, &id).expect("find");
        let sampled = progress(&conn, &by, &id, &at("reading", 64, 500), NOW_MS + 2_000);
        assert!(
            sampled.expect("accepted").is_none(),
            "the stored second may be up to 999 ms older than the write it names"
        );
        assert_eq!(find(&conn, &all, &id).expect("find"), before);
        assert_eq!(evidence_rows(&conn, "job_progress import"), 1);
        progress(&conn, &by, &id, &at("reading", 64, 500), NOW_MS + 3_000)
            .expect("accepted")
            .expect("two full seconds have passed");
    }

    #[test]
    fn text_over_its_cap_is_refused_by_name_and_counted_in_bytes() {
        let conn = store();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        let id = started(&conn, JobKind::Import, "ada").id;
        let long_message = "語".repeat(81);
        let long_phase = "p".repeat(65);
        let refused = progress(
            &conn,
            &by,
            &id,
            &Report {
                message: &long_message,
                ..at("reading", 0, 0)
            },
            NOW_MS,
        );
        assert_eq!(
            refused.expect_err("243 bytes").code(),
            "job_message_too_long"
        );
        assert_eq!(
            progress(&conn, &by, &id, &at(&long_phase, 0, 0), NOW_MS)
                .expect_err("65 bytes")
                .code(),
            "job_phase_too_long"
        );
    }

    #[test]
    fn a_failure_is_kept_however_long_its_text_is() {
        let conn = store();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        let id = started(&conn, JobKind::Import, "ada").id;
        let why = format!("a\u{200b}b{}", "語".repeat(400));
        let job =
            finish(&conn, &by, &id, &Ending::new(JobState::Failed, &why), NOW).expect("finish");
        assert_eq!(job.state, JobState::Failed);
        assert!(job.error.len() <= MAX_ERROR_BYTES);
        assert!(job.error.starts_with("ab語"), "{}", job.error);
    }

    #[test]
    fn another_owners_job_is_unknown_on_every_verb() {
        let conn = store();
        let all = OwnerScope::unrestricted();
        let bob = OwnerScope::narrowed(vec!["bob".to_owned()]);
        let by = Caller {
            scope: &bob,
            actor: "bob",
        };
        let id = started(&conn, JobKind::Import, "ada").id;
        let own = started(&conn, JobKind::Import, "bob").id;
        for refused in [
            find(&conn, &bob, &id).err(),
            progress(&conn, &by, &id, &at("reading", 0, 0), NOW_MS).err(),
            await_approval(&conn, &by, &id, NOW).err(),
            finish(&conn, &by, &id, &Ending::new(JobState::Completed, ""), NOW).err(),
            cancel(&conn, &by, &id, NOW).err(),
            find(&conn, &bob, "no-such-job").err(),
        ] {
            assert_eq!(refused.expect("refused").code(), "job_unknown");
        }
        let seen = |scope: &OwnerScope| -> Vec<String> {
            newest(&conn, scope, MAX_LISTED_JOBS)
                .expect("newest")
                .into_iter()
                .map(|job| job.id)
                .collect()
        };
        assert_eq!(seen(&bob), vec![own.clone()]);
        assert_eq!(seen(&all), vec![own, id], "newest first");
        assert_eq!(unfinished(&conn, &bob).expect("unfinished").len(), 1);
    }

    #[test]
    fn the_snapshot_holds_only_unfinished_jobs_and_both_lists_are_capped() {
        let conn = store();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        let ended = started(&conn, JobKind::Mirror, "ada").id;
        finish(
            &conn,
            &by,
            &ended,
            &Ending::new(JobState::Completed, ""),
            NOW,
        )
        .expect("finish");
        for _ in 0..MAX_LISTED_JOBS + 1 {
            started(&conn, JobKind::Mirror, "ada");
        }
        let open = unfinished(&conn, &all).expect("unfinished");
        assert_eq!(open.len() as i64, MAX_LISTED_JOBS);
        assert!(open.iter().all(|job| !job.state.is_finished()));
        assert_eq!(
            newest(&conn, &all, 10_000).expect("newest").len() as i64,
            MAX_LISTED_JOBS
        );
        assert_eq!(newest(&conn, &all, 3).expect("newest").len(), 3);
    }

    #[test]
    fn one_reindex_runs_at_a_time() {
        let conn = store();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        let first = started(&conn, JobKind::Reindex, "ada").id;
        let second = create(&conn, JobKind::Reindex, JobSource::Api, "bob", NOW);
        assert_eq!(
            second.expect_err("one at a time").code(),
            "reindex_already_running"
        );
        started(&conn, JobKind::Import, "bob");
        finish(
            &conn,
            &by,
            &first,
            &Ending::new(JobState::Failed, "stopped"),
            NOW,
        )
        .expect("finish");
        started(&conn, JobKind::Reindex, "bob");
    }

    #[test]
    fn the_sweep_deletes_exactly_the_finished_jobs_past_the_bound() {
        let conn = store();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        let bound = NOW - KEEP_FINISHED_SECS;
        let mut ids = Vec::new();
        for (finished, when) in [(true, bound - 1), (true, bound), (false, bound - 1)] {
            let job = create(&conn, JobKind::Import, JobSource::Shell, "ada", when).expect("job");
            if finished {
                finish(
                    &conn,
                    &by,
                    &job.id,
                    &Ending::new(JobState::Completed, ""),
                    when,
                )
                .expect("finish");
            }
            ids.push(job.id);
        }
        assert_eq!(sweep(&conn, bound).expect("sweep"), 1);
        assert_eq!(
            find(&conn, &all, &ids[0]).expect_err("swept").code(),
            "job_unknown"
        );
        find(&conn, &all, &ids[1]).expect("on the bound stays");
        find(&conn, &all, &ids[2]).expect("an unfinished job stays");
        assert_eq!(evidence_rows(&conn, "job_sweep 1"), 1);
        assert_eq!(sweep(&conn, bound).expect("sweep"), 0);
        assert_eq!(evidence_rows(&conn, "job_sweep 0"), 0);
        assert!(crate::audit::verify_chain(&conn));
    }

    #[test]
    fn a_start_closes_what_the_last_stop_interrupted() {
        let conn = store();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        let reindex = started(&conn, JobKind::Reindex, "ada").id;
        let fresh_import = started(&conn, JobKind::Import, "ada").id;
        let silent = create(
            &conn,
            JobKind::Mirror,
            JobSource::Shell,
            "ada",
            NOW - REPORTER_SILENCE_SECS - 1,
        )
        .expect("job")
        .id;
        let under_review = |status: &str| {
            let id = started(&conn, JobKind::Coding, "ada").id;
            progress(&conn, &by, &id, &at("working", 0, 0), NOW_MS).expect("progress");
            await_approval(&conn, &by, &id, NOW).expect("waits");
            let set = serde_json::json!({
                "project": "proj", "worktree": "/tmp/coding-run-1", "base": "abc", "files": [],
                "diff_digest": "", "diff": "", "diff_truncated": false, "job": id,
            });
            conn.execute(
                "INSERT INTO proposals (kind, content, novelty, status, created_at)
                 VALUES ('coding_change_set', ?1, 0, ?2, ?3)",
                params![set.to_string(), status, NOW],
            )
            .expect("proposal");
            id
        };
        let waiting = under_review("pending");
        let left_behind = under_review("expired");
        assert_eq!(close_interrupted(&conn, NOW).expect("close"), 3);
        for id in [&reindex, &silent, &left_behind] {
            let job = find(&conn, &all, id).expect("find");
            assert_eq!(job.state, JobState::Failed);
            assert_eq!(job.error, "job_interrupted");
        }
        for id in [&fresh_import, &waiting] {
            assert!(!find(&conn, &all, id).expect("find").state.is_finished());
        }
        assert_eq!(evidence_rows(&conn, "job_finish failed"), 3);
        tidy(&conn, NOW + KEEP_FINISHED_SECS + 1).expect("tidy");
        assert_eq!(
            find(&conn, &all, &reindex).expect_err("swept").code(),
            "job_unknown"
        );
        started(&conn, JobKind::Reindex, "ada");
    }

    #[test]
    fn erasing_a_person_takes_their_jobs_and_the_ones_that_name_them() {
        let mut conn = store();
        let all = OwnerScope::unrestricted();
        let by = Caller {
            scope: &all,
            actor: "ada",
        };
        started(&conn, JobKind::Import, "jane_doe");
        let named = started(&conn, JobKind::Import, "ada").id;
        let report = Report {
            message: "reading jane_doe.md",
            ..at("reading", 0, 0)
        };
        progress(&conn, &by, &named, &report, NOW_MS).expect("progress");
        let kept = started(&conn, JobKind::Import, "janeXdoe").id;
        let tx = conn.transaction().expect("tx");
        assert_eq!(erase_subject(&tx, "jane_doe").expect("erase"), 2);
        tx.commit().expect("commit");
        let left = newest(&conn, &all, MAX_LISTED_JOBS).expect("newest");
        assert_eq!(left.into_iter().map(|j| j.id).collect::<Vec<_>>(), [kept]);
    }

    #[test]
    fn the_table_refuses_a_word_outside_its_lists() {
        let conn = store();
        let insert = |kind: &str, state: &str, source: &str| {
            conn.execute(
                "INSERT INTO jobs(id, kind, state, source, owner, created_at, updated_at)
                 VALUES (?1, ?1, ?2, ?3, 'ada', 1, 1)",
                params![kind, state, source],
            )
        };
        for kind in ["import", "reindex", "coding", "index", "mirror"] {
            insert(kind, "queued", "api").expect(kind);
            assert_eq!(JobKind::parse(kind).expect(kind).as_str(), kind);
        }
        for (kind, state, source) in [
            ("backup", "queued", "api"),
            ("import", "paused", "api"),
            ("import", "queued", "cron"),
        ] {
            let refused = insert(kind, state, source)
                .expect_err("refused")
                .to_string();
            assert!(refused.contains("CHECK"), "{refused}");
        }
        assert!(JobKind::parse("backup").is_none());
        assert!(JobState::parse("paused").is_none());
        assert!(JobSource::parse("cron").is_none());
    }
}
