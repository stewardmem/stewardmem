//! What the audit log holds about chats.
//!
//! Every write to a chat leaves one row of kind `chat` under the key the chat
//! is stored under. The row of a turn carries a fingerprint of the turn as it
//! is stored: its place in the chat, the question, the answer, the tier and
//! the verdict. The words themselves never enter the log.
//!
//! [`compare_turns`] holds the stored chats against those rows. A row under
//! another chain key, or no row at all, is no proof either way: such a turn
//! is not covered, and never reads as changed.
//!
//! The rows go through [`audit::record_tenant_checked`], in the transaction
//! of the write they describe, so a chat and its evidence commit together or
//! not at all.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, Transaction};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::chat_sessions::ChatSessionError;
use crate::audit::{self, AuditKind, AuditStatus};

pub(crate) const CREATED: &str = "chat_session_create";
pub(crate) const RENAMED: &str = "chat_session_rename";
pub(crate) const BRANCHED: &str = "chat_session_branch";
pub(crate) const DELETED: &str = "chat_session_delete";

pub(crate) fn record(
    tx: &Transaction<'_>,
    actor: &str,
    stored_key: &str,
    detail: &str,
) -> Result<(), ChatSessionError> {
    audit::record_tenant_checked(
        tx,
        AuditKind::Chat,
        actor,
        stored_key,
        AuditStatus::Ok,
        detail,
        audit::DEFAULT_TENANT,
    )
    .map(|_| ())
    .map_err(|e| ChatSessionError::Storage(format!("the audit row was not written: {e}")))
}

/// What the log is told about one turn. `seq` is the place of the question.
/// The recipe is frozen: rows in existing stores were written with it.
pub(crate) fn turn_detail(
    seq: i64,
    question: &[u8],
    answer: &[u8],
    tier: Option<&[u8]>,
    verdict: Option<&[u8]>,
) -> String {
    let mut digest = Sha256::new();
    digest.update(seq.to_le_bytes());
    for field in [Some(question), Some(answer), tier, verdict] {
        digest.update([u8::from(field.is_some())]);
        if let Some(bytes) = field {
            digest.update((bytes.len() as u64).to_le_bytes());
            digest.update(bytes);
        }
    }
    format!("chat_turn {}", audit::hex_encode(&digest.finalize()))
}

/// What a turn's row said before it carried a fingerprint.
const UNBOUND_TURN: &str = "chat_turn";

/// How many rows of the log one pass holds in memory.
const ROWS_PER_PASS: i64 = 100_000;

/// The stored turns against the log.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct TurnCheck {
    /// Turns that are exactly what their row says.
    pub checked: u64,
    /// Turns that are stored, but not as their row says.
    pub changed: u64,
    /// Turns the log holds and the store does not, in a chat nobody deleted.
    pub missing: u64,
    /// Stored turns without a row this process can check: from before the
    /// rows carried a fingerprint, copied into a branch, pruned from the log,
    /// or written under another chain key.
    pub not_covered: u64,
}

impl TurnCheck {
    pub fn holds(&self) -> bool {
        self.changed == 0 && self.missing == 0
    }
}

impl std::ops::AddAssign for TurnCheck {
    fn add_assign(&mut self, more: Self) {
        self.checked += more.checked;
        self.changed += more.changed;
        self.missing += more.missing;
        self.not_covered += more.not_covered;
    }
}

/// What the log says about one key since a chat under it was last deleted.
#[derive(Default)]
struct Logged {
    /// A row in fixed words, so the key is a chat's and was hashed under the
    /// key this process holds. The front door writes `chat` rows too, about
    /// messages.
    is_chat: bool,
    turns: HashSet<String>,
}

/// Compares every stored chat with the log, in one read snapshot. The log is
/// read in passes over a share of the keys each, so memory does not grow with
/// the store.
pub(crate) fn compare_turns(conn: &Connection) -> rusqlite::Result<TurnCheck> {
    compare_in_passes(conn, ROWS_PER_PASS)
}

fn compare_in_passes(conn: &Connection, rows_per_pass: i64) -> rusqlite::Result<TurnCheck> {
    let snapshot = conn.unchecked_transaction()?;
    let rows: i64 = snapshot.query_row(
        "SELECT COUNT(*) FROM audit_events WHERE kind = 'chat'",
        [],
        |r| r.get(0),
    )?;
    let passes = rows / rows_per_pass + 1;
    let mut total = TurnCheck::default();
    for pass in 0..passes {
        let in_pass = |key: &str| {
            let share = key
                .get(..8)
                .and_then(|head| i64::from_str_radix(head, 16).ok());
            share.unwrap_or(0) % passes == pass
        };
        let mut log = read_log(&snapshot, in_pass)?;
        let mut chats =
            snapshot.prepare("SELECT id, session_key, turn_count FROM chat_sessions")?;
        let mut chats = chats.query([])?;
        while let Some(chat) = chats.next()? {
            let key = audit::hash(&chat.get::<_, String>(1)?);
            if in_pass(&key) {
                let logged = log.remove(&key).unwrap_or_default();
                total += compare_chat(&snapshot, chat.get(0)?, chat.get(2)?, logged.turns)?;
            }
        }
        let gone: usize = log
            .values()
            .filter(|l| l.is_chat)
            .map(|l| l.turns.len())
            .sum();
        if gone > 0 {
            tracing::error!("the audit log holds {gone} turns of chats that nobody deleted");
            total.missing += gone as u64;
        }
    }
    Ok(total)
}

fn read_log(
    conn: &Connection,
    in_pass: impl Fn(&str) -> bool,
) -> rusqlite::Result<HashMap<String, Logged>> {
    let deleted = audit::hash(DELETED);
    let fixed = [CREATED, RENAMED, BRANCHED, UNBOUND_TURN].map(audit::hash);
    let mut log: HashMap<String, Logged> = HashMap::new();
    let mut rows = conn.prepare(
        "SELECT target_hash, detail_hash FROM audit_events WHERE kind = 'chat' ORDER BY id",
    )?;
    let mut rows = rows.query([])?;
    while let Some(row) = rows.next()? {
        let (key, detail): (String, String) = (row.get(0)?, row.get(1)?);
        if !in_pass(&key) {
            continue;
        }
        let logged = log.entry(key).or_default();
        if detail == deleted {
            *logged = Logged {
                is_chat: true,
                ..Logged::default()
            };
        } else if fixed.contains(&detail) {
            logged.is_chat = true;
        } else {
            logged.turns.insert(detail);
        }
    }
    Ok(log)
}

fn compare_chat(
    conn: &Connection,
    chat: i64,
    turns_ever: i64,
    mut logged: HashSet<String>,
) -> rusqlite::Result<TurnCheck> {
    let (mut stored, mut checked) = (0, 0);
    let mut question: Option<(i64, Vec<u8>)> = None;
    let mut turns = conn.prepare_cached(
        "SELECT seq, role = 'assistant', content, tier, support_decision
         FROM chat_turns WHERE session_id = ?1 ORDER BY seq",
    )?;
    let mut turns = turns.query([chat])?;
    while let Some(row) = turns.next()? {
        let seq: i64 = row.get(0)?;
        let content = row.get_ref(2)?.as_bytes()?;
        if !row.get::<_, bool>(1)? {
            stored += u64::from(question.replace((seq, content.to_vec())).is_some());
            continue;
        }
        stored += 1;
        if let Some((asked_at, asked)) = question.take()
            && asked_at + 1 == seq
        {
            let (tier, verdict) = (row.get_ref(3)?, row.get_ref(4)?);
            let detail = turn_detail(
                asked_at,
                &asked,
                content,
                tier.as_bytes_or_null()?,
                verdict.as_bytes_or_null()?,
            );
            checked += u64::from(logged.remove(&audit::hash(&detail)));
        }
    }
    stored += u64::from(question.is_some());
    // Every row left over is a turn that is not there as it was written. The
    // chat's own count says how many are gone; it only sorts the two kinds.
    let left = logged.len() as u64;
    let unmatched = stored - checked;
    let gone = u64::try_from(turns_ever)
        .unwrap_or(0)
        .saturating_sub(stored);
    let missing = left.min(gone).max(left.saturating_sub(unmatched));
    let changed = left - missing;
    if left > 0 {
        tracing::error!(
            chat,
            changed,
            missing,
            "a stored chat is not what the audit log says"
        );
    }
    Ok(TurnCheck {
        checked,
        changed,
        missing,
        not_covered: unmatched - changed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::chat_interview::test_support::waiting_interview;
    use crate::service::chat_sessions::{OwnerScope, delete_session, persist_turn_pair};
    use std::path::Path;

    /// A store of its own, with no chain key until the test installs one.
    /// The guard keeps other tests from changing the key meanwhile.
    fn store() -> (std::sync::MutexGuard<'static, ()>, Connection) {
        let gate = audit::key_gate_for_test();
        audit::set_chain_key_for_test(None);
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut conn = Connection::open_in_memory().expect("a store");
        crate::migration::run_migration(&mut conn, crate::config::DB_MMAP_SIZE_MIB)
            .expect("migration");
        (gate, conn)
    }

    fn say(conn: &mut Connection, key: &str) {
        persist_turn_pair(
            conn,
            key,
            "ana",
            "Who?",
            "I cannot find that.",
            None,
            Some("on_device"),
            Some("abstained"),
            1,
        )
        .expect("a turn");
    }

    /// Checked, changed, missing, not covered.
    fn found(conn: &Connection) -> [u64; 4] {
        let all = compare_turns(conn).expect("the check");
        [all.checked, all.changed, all.missing, all.not_covered]
    }

    fn change_every_answer(conn: &Connection) {
        conn.execute(
            "UPDATE chat_turns SET content = 'Velmora.' WHERE role = 'assistant'",
            [],
        )
        .expect("tampering");
    }

    #[test]
    fn a_turn_from_before_the_fingerprint_is_not_covered() {
        let (_gate, mut conn) = store();
        say(&mut conn, "s-1");
        conn.execute(
            "UPDATE audit_events SET detail_hash = ?1 WHERE id = (SELECT MAX(id) FROM audit_events)",
            [audit::hash("chat_turn")],
        )
        .expect("the row as it was written before");
        assert_eq!(found(&conn), [0, 0, 0, 1]);
        say(&mut conn, "s-1");
        assert_eq!(found(&conn), [1, 0, 0, 1]);
        change_every_answer(&conn);
        assert_eq!(found(&conn), [0, 1, 0, 1]);
        conn.execute("DELETE FROM chat_turns WHERE seq > 2", [])
            .expect("tampering");
        assert_eq!(found(&conn), [0, 0, 1, 1]);
        delete_session(&mut conn, &OwnerScope::own("ana"), "s-1", "ana").expect("delete");
        assert_eq!(found(&conn), [0, 0, 0, 0]);
    }

    #[test]
    fn a_turn_whose_row_was_pruned_is_not_covered() {
        let (_gate, mut conn) = store();
        say(&mut conn, "s-1");
        say(&mut conn, "s-2");
        std::thread::sleep(std::time::Duration::from_millis(1100));
        assert_eq!(audit::prune_audit_retention(&conn, 0), Some(4));
        assert_eq!(found(&conn), [0, 0, 0, 2]);
        say(&mut conn, "s-1");
        assert_eq!(found(&conn), [1, 0, 0, 2]);
        delete_session(&mut conn, &OwnerScope::own("ana"), "s-2", "ana").expect("delete");
        assert_eq!(found(&conn), [1, 0, 0, 1]);
        change_every_answer(&conn);
        assert_eq!(found(&conn), [0, 1, 0, 1]);
    }

    /// Installing a key re-links the log. The hashes inside the older rows
    /// stay as they were made, so their turns cannot be checked any more.
    #[test]
    fn a_turn_logged_under_another_key_is_not_covered() {
        let (_gate, mut conn) = store();
        say(&mut conn, "s-1");
        say(&mut conn, "s-2");
        assert_eq!(found(&conn), [2, 0, 0, 0]);
        audit::set_chain_key_for_test(Some([7u8; 32]));
        assert!(audit::reanchor_to_hmac(&conn).expect("re-anchored") > 0);
        assert_eq!(found(&conn), [0, 0, 0, 2]);
        say(&mut conn, "s-1");
        assert_eq!(found(&conn), [1, 0, 0, 2]);
        delete_session(&mut conn, &OwnerScope::own("ana"), "s-2", "ana").expect("delete");
        assert_eq!(found(&conn), [1, 0, 0, 1]);
        assert!(audit::verify_chain(&conn));
        change_every_answer(&conn);
        assert_eq!(found(&conn), [0, 1, 0, 1]);
        audit::set_chain_key_for_test(Some([8u8; 32]));
        assert_eq!(found(&conn), [0, 0, 0, 2]);
        audit::set_chain_key_for_test(None);
    }

    #[test]
    fn an_interview_checks_like_any_other_chat() {
        let (_gate, mut conn) = store();
        waiting_interview(&mut conn, "ana");
        assert_eq!(found(&conn), [1, 0, 0, 0]);
        say(&mut conn, "s-1");
        assert_eq!(found(&conn), [2, 0, 0, 0]);
        delete_session(&mut conn, &OwnerScope::own("ana"), "s-1", "ana").expect("delete");
        assert_eq!(found(&conn), [0, 0, 0, 0]);
    }

    /// The front door writes rows of the same kind, about messages.
    #[test]
    fn a_row_that_is_not_about_a_chat_is_no_missing_turn() {
        let (_gate, mut conn) = store();
        say(&mut conn, "s-1");
        audit::record(
            &conn,
            AuditKind::Chat,
            "ana",
            &audit::hash("Who?"),
            AuditStatus::Ok,
            r#"{"event":"chat_route","path":"ask"}"#,
        );
        assert_eq!(found(&conn), [1, 0, 0, 0]);
    }

    #[test]
    fn many_passes_say_what_one_pass_says() {
        let (_gate, mut conn) = store();
        for n in 0..12 {
            say(&mut conn, &format!("s-{n}"));
            say(&mut conn, &format!("s-{n}"));
        }
        conn.execute_batch(
            "UPDATE chat_turns SET support_decision = 'supported' WHERE session_id = 3 AND seq = 2;
             DELETE FROM chat_turns WHERE session_id = 5 AND seq > 2;
             DELETE FROM chat_turns WHERE session_id = 7;
             DELETE FROM chat_sessions WHERE id = 7;",
        )
        .expect("tampering");
        assert_eq!(found(&conn), [20, 1, 3, 0]);
        for rows_per_pass in [1, 5, 36] {
            assert_eq!(
                compare_in_passes(&conn, rows_per_pass).expect("the check"),
                compare_turns(&conn).expect("the check"),
                "{rows_per_pass}"
            );
        }
    }

    #[test]
    fn a_restored_backup_checks_as_its_store_did() {
        let (_gate, _) = store();
        let dir = tempfile::tempdir().expect("a folder");
        let [first, sealed, second] =
            ["first.db", "backup.enc", "second.db"].map(|name| dir.path().join(name));
        let mut conn = Connection::open(&first).expect("a store");
        crate::migration::run_migration(&mut conn, crate::config::DB_MMAP_SIZE_MIB)
            .expect("migration");
        say(&mut conn, "s-1");
        say(&mut conn, "s-1");
        conn.execute(
            "UPDATE chat_turns SET support_decision = 'supported' WHERE seq = 2",
            [],
        )
        .expect("tampering");
        let phrase = b"correct horse battery staple";
        crate::backup::backup_with_config_dir(&first, &sealed, phrase, Some(dir.path()))
            .expect("backup");
        crate::backup::restore(&sealed, &second, phrase).expect("restore");
        let restored = Connection::open(&second).expect("the restored store");
        assert_eq!(found(&restored), [1, 1, 0, 0]);
    }

    /// A stored turn is written once and then only ever removed. Code that
    /// changes one would make honest chats read as tampered with.
    #[test]
    fn no_code_changes_a_stored_turn() {
        fn scan(dir: &Path, writers: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).expect("a source folder") {
                let path = entry.expect("an entry").path();
                if path.is_dir() {
                    scan(&path, writers);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let text = std::fs::read_to_string(&path).expect("source");
                    let code = text.split("#[cfg(test)]\nmod tests").next().unwrap_or("");
                    let one_line = code.split_whitespace().collect::<Vec<_>>().join(" ");
                    let name = path.file_name().expect("a name").to_string_lossy();
                    for verb in ["UPDATE", "INSERT INTO", "REPLACE INTO"] {
                        if one_line.contains(&format!("{verb} chat_turns")) {
                            writers.push(format!("{name} {verb}"));
                        }
                    }
                }
            }
        }
        let mut writers = Vec::new();
        scan(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut writers,
        );
        assert_eq!(writers, ["chat_sessions.rs INSERT INTO"]);
    }
}
