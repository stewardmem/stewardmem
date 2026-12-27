use brain_interview_core::InterviewError;
use brain_interview_core::ambiguity::{Milestone, derive_milestone};
use brain_interview_core::state::{
    InterviewEnvelope, Round, initialize_context, record_answer, validate_limits,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::audit::AuditStatus;
use crate::service::chat_sessions::{ChatSessionError, OwnerScope, owned_session};
use crate::service::dsar::sweep::{SweepReport, delete_run, frozen_runs};
use crate::workflow::state::{CasError, cas_update, open_run};

const KIND: &str = "interview";
const DOMAIN: &str = "global";
const THRESHOLD_UNITS: u32 = 500;
const THRESHOLD_SOURCE: &str = "default";
const RUN_COLUMNS: &str = "SELECT id, state_json, state_revision, status FROM workflow_runs";
const OF_SESSION: &str = "kind = 'interview' AND json_extract(
    CASE WHEN json_valid(state_json) THEN state_json ELSE '{}' END, '$.chat.session_id') = ?1";

#[derive(Debug, PartialEq)]
pub enum ChatInterviewError {
    NotOpen,
    Closed,
    Session(String),
    Core(InterviewError),
    Cas(CasError),
    Storage(String),
}

impl std::fmt::Display for ChatInterviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotOpen => write!(f, "interview_not_open"),
            Self::Closed => write!(f, "interview_closed"),
            Self::Session(e) | Self::Storage(e) => write!(f, "{e}"),
            Self::Core(e) => write!(f, "{e}"),
            Self::Cas(e) => write!(f, "{e}"),
        }
    }
}

impl From<ChatSessionError> for ChatInterviewError {
    fn from(e: ChatSessionError) -> Self {
        match e {
            ChatSessionError::Storage(e) => Self::Storage(e),
            other => Self::Session(other.to_string()),
        }
    }
}

impl From<rusqlite::Error> for ChatInterviewError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Storage(e.to_string())
    }
}

impl From<serde_json::Error> for ChatInterviewError {
    fn from(e: serde_json::Error) -> Self {
        Self::Storage(format!("corrupt interview state: {e}"))
    }
}

impl From<InterviewError> for ChatInterviewError {
    fn from(e: InterviewError) -> Self {
        Self::Core(e)
    }
}

impl From<CasError> for ChatInterviewError {
    fn from(e: CasError) -> Self {
        Self::Cas(e)
    }
}

#[derive(Debug, PartialEq)]
pub struct Next {
    pub run_id: i64,
    pub revision: i64,
    pub milestone: Milestone,
}

#[derive(Serialize, Deserialize)]
struct Chat {
    session_id: i64,
    owner: String,
}

#[derive(Serialize, Deserialize)]
struct State {
    chat: Chat,
    interview: InterviewEnvelope,
    #[serde(flatten)]
    routing: Map<String, Value>,
}

struct Run {
    id: i64,
    revision: i64,
    status: String,
    state: State,
}

impl Run {
    fn find(
        conn: &Connection,
        predicate: &str,
        key: i64,
    ) -> Result<Option<Run>, ChatInterviewError> {
        let sql = format!("{RUN_COLUMNS} WHERE {predicate}");
        let row: Option<(i64, String, i64, String)> = conn
            .query_row(&sql, params![key], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?;
        row.map(|(id, state, revision, status)| {
            Ok(Run {
                id,
                revision,
                status,
                state: serde_json::from_str(&state)?,
            })
        })
        .transpose()
    }

    fn is_open(&self) -> bool {
        self.status == "active"
    }

    fn save(
        &mut self,
        conn: &Connection,
        status: &str,
        now: i64,
    ) -> Result<Next, ChatInterviewError> {
        validate_limits(&self.state.interview)?;
        let json = serde_json::to_string(&self.state)?;
        cas_update(conn, self.id, self.revision, &json, status, now)?;
        self.revision += 1;
        Ok(self.next())
    }

    fn next(&self) -> Next {
        let envelope = &self.state.interview;
        Next {
            run_id: self.id,
            revision: self.revision,
            milestone: derive_milestone(envelope.state.current_ambiguity, envelope.threshold),
        }
    }
}

pub fn open(
    conn: &Connection,
    scope: &OwnerScope,
    session: &str,
    now: i64,
) -> Result<Next, ChatInterviewError> {
    let (session_id, owner) = owned_session(conn, scope, session)?;
    if let Some(run) = Run::find(conn, OF_SESSION, session_id)? {
        return if !run.is_open() {
            Err(ChatInterviewError::Closed)
        } else if run.state.interview.state.rounds.is_empty() {
            Ok(run.next())
        } else {
            Err(InterviewError::Conflict("DI_INTERVIEW_ALREADY_ACTIVE".into()).into())
        };
    }
    let state = State {
        chat: Chat { session_id, owner },
        interview: initialize_context(THRESHOLD_UNITS, THRESHOLD_SOURCE),
        routing: Map::new(),
    };
    let run_id = open_run(conn, DOMAIN, KIND, &serde_json::to_string(&state)?, now)?;
    crate::workflow::audit_write_checked(
        conn,
        run_id,
        &format!("run:{run_id}"),
        AuditStatus::Ok,
        "interview_open",
    )?;
    Ok(Run {
        id: run_id,
        revision: 0,
        status: "active".into(),
        state,
    }
    .next())
}

pub fn answer(
    conn: &Connection,
    scope: &OwnerScope,
    run_id: i64,
    question_id: &str,
    text: &str,
    now: i64,
) -> Result<Next, ChatInterviewError> {
    let mut run = Run::find(conn, "id = ?1 AND kind = 'interview'", run_id)?
        .filter(|run| scope.admits(&run.state.chat.owner))
        .ok_or(ChatSessionError::SessionNotFound)?;
    if !run.is_open() {
        return Err(ChatInterviewError::NotOpen);
    }
    let envelope = &mut run.state.interview;
    let round = envelope.state.rounds.len() + 1;
    let expected = envelope.state.state_revision;
    record_answer(
        envelope,
        Round {
            id: format!("{run_id}::r:{round}::q:{question_id}"),
            question_id: question_id.into(),
            lifecycle: "answered".into(),
            answer: Some(text.into()),
            score: None,
        },
        expected,
    )?;
    run.save(conn, "active", now)
}

pub fn close(
    conn: &Connection,
    scope: &OwnerScope,
    session: &str,
    now: i64,
) -> Result<Next, ChatInterviewError> {
    let (session_id, _) = owned_session(conn, scope, session)?;
    let mut run = Run::find(conn, OF_SESSION, session_id)?
        .filter(Run::is_open)
        .ok_or(ChatInterviewError::NotOpen)?;
    run.save(conn, "closed", now)
}

pub(crate) fn erase(tx: &Transaction<'_>, session_id: i64) -> Result<(), ChatInterviewError> {
    let run_id: Option<i64> = tx
        .query_row(
            &format!("SELECT id FROM workflow_runs WHERE {OF_SESSION}"),
            params![session_id],
            |r| r.get(0),
        )
        .optional()?;
    let refused = |e: crate::service::dsar::DsarError| ChatInterviewError::Storage(e.to_string());
    if let Some(run_id) = run_id
        && !frozen_runs(tx).map_err(refused)?.contains(&run_id)
    {
        delete_run(tx, run_id, &mut SweepReport::default()).map_err(refused)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::chat_sessions::{delete_session, persist_turn_pair};
    use crate::workflow::state::{read_state_and_revision, run_row};
    use crate::workflow::tx::WorkflowTx;
    use brain_interview_core::state::{InterviewEnvelope, initialize_context};

    const OWNER: &str = "ana";
    const T0: i64 = 1_800_000_000;

    fn db() -> Connection {
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut conn = Connection::open_in_memory().expect("open");
        crate::migration::run_migration(&mut conn, crate::config::DB_MMAP_SIZE_MIB)
            .expect("migrate");
        conn
    }

    fn turn(conn: &mut Connection, session: &str, owner: &str) {
        persist_turn_pair(
            conn, session, owner, "it broke", "noted", None, None, None, T0,
        )
        .expect("turn");
    }

    fn opened(conn: &mut Connection, session: &str) -> Next {
        turn(conn, session, OWNER);
        let mut tx = WorkflowTx::begin(conn).expect("begin");
        let next = open(tx.tx(), &mine(), session, T0).expect("open");
        tx.commit().expect("commit");
        next
    }

    fn mine() -> OwnerScope {
        OwnerScope::narrowed(vec![OWNER.to_string()])
    }

    fn theirs() -> OwnerScope {
        OwnerScope::narrowed(vec!["bo".to_string()])
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).expect("count")
    }

    fn runs(conn: &Connection) -> i64 {
        count(conn, "SELECT COUNT(*) FROM workflow_runs")
    }

    fn audits(conn: &Connection) -> i64 {
        count(conn, "SELECT COUNT(*) FROM audit_events")
    }

    #[test]
    fn an_interview_is_one_run_row_per_session() {
        let mut conn = db();
        let first = opened(&mut conn, "s-1");
        assert_eq!(first.revision, 0);
        let again = open(&conn, &mine(), "s-1", T0 + 1).expect("an empty interview reopens");
        assert_eq!(again, first);
        let other = opened(&mut conn, "s-2");
        assert_ne!(other.run_id, first.run_id);
        assert_eq!(runs(&conn), 2);
        let row = run_row(&conn, first.run_id).expect("read").expect("row");
        assert_eq!((row.2.as_str(), row.3.as_str()), ("interview", "active"));

        answer(&conn, &mine(), first.run_id, "q-1", "the pump", T0 + 2).expect("answer");
        assert_eq!(
            open(&conn, &mine(), "s-1", T0 + 3).unwrap_err(),
            ChatInterviewError::Core(InterviewError::Conflict(
                "DI_INTERVIEW_ALREADY_ACTIVE".into()
            ))
        );
        close(&conn, &mine(), "s-1", T0 + 4).expect("close");
        assert_eq!(
            open(&conn, &mine(), "s-1", T0 + 5).unwrap_err(),
            ChatInterviewError::Closed
        );
        assert_eq!(
            answer(&conn, &mine(), first.run_id, "q-2", "late", T0 + 6).unwrap_err(),
            ChatInterviewError::NotOpen
        );
        assert_eq!(
            close(&conn, &mine(), "s-1", T0 + 7).unwrap_err(),
            ChatInterviewError::NotOpen
        );
        assert!(matches!(
            open(&conn, &mine(), "never-spoken", T0).unwrap_err(),
            ChatInterviewError::Session(_)
        ));
        assert_eq!(runs(&conn), 2);
    }

    #[test]
    fn the_envelope_is_opaque_to_the_server() {
        let mut conn = db();
        let next = opened(&mut conn, "s-1");
        let (stored, _) = read_state_and_revision(&conn, next.run_id)
            .expect("read")
            .expect("row");
        let state: serde_json::Value = serde_json::from_str(&stored).expect("json");
        let envelope: InterviewEnvelope =
            serde_json::from_value(state["interview"].clone()).expect("the crate's own shape");
        assert_eq!(envelope, initialize_context(500, "default"));

        let mut foreign_shape = state.clone();
        foreign_shape["interview"] = serde_json::json!({"a shape": ["no core knows"]});
        let bytes = foreign_shape.to_string();
        crate::workflow::state::cas_update(&conn, next.run_id, 0, &bytes, "active", T0)
            .expect("the server stores any envelope");
        let (back, _) = read_state_and_revision(&conn, next.run_id)
            .expect("read")
            .expect("row");
        assert_eq!(back, bytes);

        let mut readers = Vec::new();
        let mut dirs = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).expect("dir").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if std::fs::read_to_string(&path)
                    .is_ok_and(|text| text.contains("brain_interview_core::"))
                {
                    readers.push(entry.file_name().to_string_lossy().into_owned());
                }
            }
        }
        assert_eq!(readers, ["chat_interview.rs"]);
    }

    #[test]
    fn a_foreign_session_cannot_answer_an_interview() {
        let mut conn = db();
        let next = opened(&mut conn, "s-1");
        let before = run_row(&conn, next.run_id).expect("read");
        let foreign = answer(&conn, &theirs(), next.run_id, "q-1", "mine now", T0).unwrap_err();
        let unknown = answer(&conn, &theirs(), 9_999, "q-1", "mine now", T0).unwrap_err();
        assert!(matches!(foreign, ChatInterviewError::Session(_)));
        assert_eq!(foreign, unknown);
        assert_eq!(
            open(&conn, &theirs(), "s-1", T0).unwrap_err(),
            close(&conn, &theirs(), "s-1", T0).unwrap_err()
        );
        assert_eq!(run_row(&conn, next.run_id).expect("read"), before);
        answer(&conn, &mine(), next.run_id, "q-1", "the pump", T0).expect("the owner answers");
    }

    #[test]
    fn an_answer_is_a_round_of_the_envelope_and_moves_no_score() {
        let mut conn = db();
        let next = opened(&mut conn, "s-1");
        let one = answer(&conn, &mine(), next.run_id, "q-1", "the pump", T0).expect("one");
        let two = answer(&conn, &mine(), next.run_id, "q-1", "since May", T0).expect("two");
        assert_eq!((one.revision, two.revision), (1, 2));
        assert_eq!(two.milestone, Milestone::Initial);
        let (stored, _) = read_state_and_revision(&conn, next.run_id)
            .expect("read")
            .expect("row");
        let state: serde_json::Value = serde_json::from_str(&stored).expect("json");
        let envelope: InterviewEnvelope =
            serde_json::from_value(state["interview"].clone()).expect("shape");
        let rounds: Vec<_> = envelope
            .state
            .rounds
            .iter()
            .map(|r| (r.question_id.as_str(), r.answer.as_deref(), r.score))
            .collect();
        assert_eq!(
            rounds,
            [
                ("q-1", Some("the pump"), None),
                ("q-1", Some("since May"), None)
            ]
        );
        assert_eq!(envelope.state.current_ambiguity, 10_000);
    }

    #[test]
    fn a_full_envelope_refuses_the_answer_and_writes_nothing() {
        let mut conn = db();
        let next = opened(&mut conn, "s-1");
        let long = "x".repeat(4_000);
        let refused = (0..64)
            .find_map(|n| {
                let before = run_row(&conn, next.run_id).expect("read");
                answer(&conn, &mine(), next.run_id, &format!("q-{n}"), &long, T0)
                    .err()
                    .map(|e| (e, before))
            })
            .expect("the cap is reached");
        assert_eq!(
            refused.0,
            ChatInterviewError::Core(InterviewError::LimitExceeded(
                "DI_OUTPUT_LIMIT_EXCEEDED".into()
            ))
        );
        assert_eq!(run_row(&conn, next.run_id).expect("read"), refused.1);
    }

    #[test]
    fn an_interview_write_and_its_audit_row_land_together_or_not_at_all() {
        let mut conn = db();
        turn(&mut conn, "s-1", OWNER);
        let quiet = audits(&conn);
        let mut tx = WorkflowTx::begin(&mut conn).expect("begin");
        open(tx.tx(), &mine(), "s-1", T0).expect("open");
        drop(tx);
        assert_eq!((runs(&conn), audits(&conn)), (0, quiet));

        let next = opened(&mut conn, "s-1");
        let before = audits(&conn);
        answer(&conn, &mine(), next.run_id, "q-1", "the pump", T0).expect("answer");
        let answered = audits(&conn);
        close(&conn, &mine(), "s-1", T0).expect("close");
        assert!(before > quiet && answered > before && audits(&conn) > answered);
    }

    #[test]
    fn erasing_a_session_takes_its_interview_and_a_held_one_stays() {
        let mut conn = db();
        let free = opened(&mut conn, "s-1");
        let held = opened(&mut conn, "s-2");
        let tx = conn.transaction().expect("begin");
        crate::legal_hold::insert_holds(&tx, &[-held.run_id], "litigation", Some("dpo"), T0)
            .expect("hold");
        tx.commit().expect("commit");
        for session in ["s-1", "s-2"] {
            delete_session(&mut conn, &mine(), session, OWNER).expect("erase");
        }
        assert!(run_row(&conn, free.run_id).expect("read").is_none());
        assert!(run_row(&conn, held.run_id).expect("read").is_some());
    }

    #[test]
    fn erasing_a_person_takes_the_interview_that_never_names_them() {
        let mut conn = db();
        let theirs = opened(&mut conn, "s-1");
        turn(&mut conn, "s-2", "bo");
        let other = open(&conn, &OwnerScope::unrestricted(), "s-2", T0).expect("open");
        let mut erase = |dry_run| {
            crate::service::dsar::run_pool(
                &mut conn, "global", OWNER, "purge", dry_run, 1_000, true, None, false, "dpo",
            )
            .expect("dsar")
            .workflow_rows
        };
        assert_eq!(erase(true), erase(false));
        assert!(run_row(&conn, theirs.run_id).expect("read").is_none());
        assert!(run_row(&conn, other.run_id).expect("read").is_some());
    }
}
