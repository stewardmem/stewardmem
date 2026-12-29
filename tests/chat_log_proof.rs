//! What the audit log says about a chat: each turn's row binds the verdict,
//! the tier, the question and the answer as they are stored, and a chat
//! write whose row cannot be written does not happen.

use std::sync::OnceLock;

use axum::http::StatusCode;
use brain_server::audit::hash;
use brain_server::service::chat_sessions::{
    OwnerScope, branch_session, delete_session, persist_turn_pair, rename_session,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[path = "common/program.rs"]
mod program;
#[path = "common/signed_app.rs"]
#[allow(dead_code)]
mod signed_app;
use signed_app::{TestServer, admin_token, ask, build_server, call, person_token};

const STUB: &str = r#"#!/usr/bin/env python3
import sys, json

for line in sys.stdin:
    req = json.loads(line)
    rid, op = req.get("id", ""), req.get("op", "")
    if op == "capabilities":
        out = {"id": rid, "ok": True, "window": 4096, "budget": 4096, "languages": ["en"],
               "pccWindow": 4096, "pccEligible": True, "pccGeneration": "ok",
               "escalationPermitted": False}
    elif op == "prewarm":
        out = {"id": rid, "ok": True}
    elif op == "turn":
        declines = "declines" in req.get("session", "")
        out = {"id": rid, "event": "final",
               "text": "I cannot find that." if declines else
                       "The lighthouse on Fern Island was painted red last spring.",
               "abstain": declines, "claims": [], "inputTokens": 20, "outputTokens": 30,
               "tier": "on_device", "turn": 1, "escalationRefused": False}
    else:
        continue
    print(json.dumps(out), flush=True)
"#;

/// Points the kernel at the stub; false when this machine has no python3.
fn stub_bridge() -> bool {
    static READY: OnceLock<bool> = OnceLock::new();
    *READY.get_or_init(|| {
        let python = std::process::Command::new("python3")
            .arg("--version")
            .output();
        if !python.is_ok_and(|out| out.status.success()) {
            eprintln!("python3 is absent, so the stub bridge cannot run: SKIPPING");
            return false;
        }
        let path = std::env::temp_dir().join(format!("brain-afm-log-{}.py", std::process::id()));
        program::write_program(&path, STUB);
        unsafe {
            std::env::set_var("BRAIN_AFM_BRIDGE", &path);
            std::env::remove_var("BRAIN_CHAT_CASCADE");
            std::env::remove_var("BRAIN_CHAT_MODEL");
        }
        true
    })
}

fn store() -> Connection {
    brain_server::register_sqlite_vec::register_sqlite_vec();
    let mut conn = Connection::open_in_memory().expect("a store");
    brain_server::migration::run_migration(&mut conn, brain_server::config::DB_MMAP_SIZE_MIB)
        .expect("migration");
    conn
}

struct Turn<'a> {
    question: &'a str,
    answer: &'a str,
    tier: Option<&'a str>,
    verdict: Option<&'a str>,
}

const DECLINED: Turn<'static> = Turn {
    question: "What is the capital of Arvendia?",
    answer: "I cannot find that in your memory.",
    tier: Some("on_device"),
    verdict: Some("abstained"),
};

fn say(conn: &mut Connection, key: &str, turn: &Turn<'_>) {
    persist_turn_pair(
        conn,
        key,
        "ana",
        turn.question,
        turn.answer,
        Some("{}"),
        turn.tier,
        turn.verdict,
        1_760_000_000,
    )
    .expect("the turn is stored");
}

/// What the log must hold for a turn, worked out here from the stored bytes
/// and not by the code under test.
fn recipe(turn: i64, fields: [Option<&str>; 4]) -> String {
    let mut digest = Sha256::new();
    digest.update(turn.to_le_bytes());
    for field in fields {
        match field {
            None => digest.update([0]),
            Some(text) => {
                digest.update([1]);
                digest.update((text.len() as u64).to_le_bytes());
                digest.update(text.as_bytes());
            }
        }
    }
    let hex: String = digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    hash(&format!("chat_turn {hex}"))
}

/// The recipe over each stored turn, oldest first.
fn expected(conn: &Connection) -> Vec<String> {
    conn.prepare(
        "SELECT q.seq, q.content, a.content, a.tier, a.support_decision
         FROM chat_turns q JOIN chat_turns a
           ON a.session_id = q.session_id AND a.seq = q.seq + 1
         WHERE q.role = 'user' ORDER BY q.id",
    )
    .expect("the turns")
    .query_map([], |r| {
        let text = |i: usize| r.get::<_, Option<String>>(i);
        let (question, answer, tier, verdict) = (text(1)?, text(2)?, text(3)?, text(4)?);
        Ok(recipe(
            r.get(0)?,
            [
                question.as_deref(),
                answer.as_deref(),
                tier.as_deref(),
                verdict.as_deref(),
            ],
        ))
    })
    .expect("the turns")
    .map(Result::unwrap)
    .collect()
}

/// The chat rows of the log whose detail is one of `expected`, oldest first.
fn logged(conn: &Connection, expected: &[String]) -> Vec<String> {
    conn.prepare("SELECT detail_hash FROM audit_events WHERE kind = 'chat' ORDER BY id")
        .expect("the log")
        .query_map([], |r| r.get::<_, String>(0))
        .expect("the log")
        .map(Result::unwrap)
        .filter(|detail| expected.contains(detail))
        .collect()
}

#[test]
fn the_row_of_a_turn_binds_the_verdict_the_tier_and_both_texts_as_stored() {
    let mut conn = store();
    let variants = [
        DECLINED,
        Turn {
            verdict: Some("supported"),
            ..DECLINED
        },
        Turn {
            verdict: None,
            ..DECLINED
        },
        Turn {
            tier: Some("pcc"),
            ..DECLINED
        },
        Turn {
            tier: None,
            ..DECLINED
        },
        Turn {
            answer: "Velmora.",
            ..DECLINED
        },
        Turn {
            question: "What is the capital of Austria?",
            ..DECLINED
        },
        // The screen changes these bytes before they are stored.
        Turn {
            question: "  bold\u{200b}ly? <script>x</script> ",
            ..DECLINED
        },
    ];
    for (n, turn) in variants.iter().enumerate() {
        say(&mut conn, &format!("s-{n}"), turn);
    }
    let expected = expected(&conn);
    assert_eq!(expected.len(), variants.len());
    assert_eq!(logged(&conn, &expected), expected);
    let different: std::collections::HashSet<_> = expected.iter().collect();
    assert_eq!(
        different.len(),
        variants.len(),
        "each change shows in the row"
    );
}

#[test]
fn the_same_words_twice_in_a_chat_leave_two_different_rows() {
    let mut conn = store();
    say(&mut conn, "s-1", &DECLINED);
    say(&mut conn, "s-1", &DECLINED);
    let expected = expected(&conn);
    assert_ne!(expected[0], expected[1]);
    assert_eq!(logged(&conn, &expected), expected);
}

/// Rows already in a store were written with this recipe. A different one
/// would make every turn of theirs read as changed.
#[test]
fn the_recipe_does_not_move() {
    let mut conn = store();
    say(&mut conn, "s-1", &DECLINED);
    let row: String = conn
        .query_row(
            "SELECT detail_hash FROM audit_events WHERE kind = 'chat' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .expect("the row");
    assert_eq!(row, GOLDEN);
}
const GOLDEN: &str = "0678bd46fe8a2d1cc3906bb2e75005851c4ffb621b5b859b1bd998b9bc7251fd";

#[test]
fn a_chat_write_whose_row_cannot_be_written_does_not_happen() {
    let mut conn = store();
    say(&mut conn, "s-1", &DECLINED);
    let everything = |conn: &Connection| -> (i64, i64, String) {
        conn.query_row(
            "SELECT (SELECT COUNT(*) FROM chat_sessions), (SELECT COUNT(*) FROM chat_turns),
                    (SELECT group_concat(label || turn_count) FROM chat_sessions)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("the store")
    };
    let before = everything(&conn);
    conn.execute_batch(
        "CREATE TRIGGER no_chat_rows BEFORE INSERT ON audit_events WHEN NEW.kind = 'chat'
         BEGIN SELECT RAISE(ABORT, 'no'); END;",
    )
    .expect("the trigger");
    let ana = OwnerScope::own("ana");
    let turn = |conn: &mut Connection, key: &str| {
        persist_turn_pair(conn, key, "ana", "q", "a", None, None, None, 1).is_err()
    };
    assert!(turn(&mut conn, "s-1"), "a turn in a chat");
    assert!(turn(&mut conn, "s-2"), "the first turn of a chat");
    assert!(rename_session(&mut conn, &ana, "s-1", "new", "ana").is_err());
    assert!(branch_session(&mut conn, &ana, "s-1", "s-3", 2, "ana", 1).is_err());
    assert!(delete_session(&mut conn, &ana, "s-1", "ana").is_err());
    assert_eq!(everything(&conn), before);
}

async fn answered(srv: &TestServer, token: &str, session: &str, question: &str) -> Value {
    let body = json!({ "session": session, "message": question }).to_string();
    let reply = ask(srv, Some(token), "POST", "/chat/turns", &body).await;
    assert_eq!(reply.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(reply.into_body(), 1 << 20)
        .await
        .expect("the stream ends");
    let text = String::from_utf8(bytes.to_vec()).expect("text");
    let last = text
        .split("\n\n")
        .find(|frame| frame.contains("event: final"))
        .and_then(|frame| frame.lines().find_map(|l| l.strip_prefix("data: ")))
        .unwrap_or_else(|| panic!("no final: {text}"));
    serde_json::from_str(last).expect("json")
}

/// The three ways an answer reaches the store: the model's own, the same one
/// again from the cache, and the notice when memory holds nothing.
#[tokio::test]
async fn an_answer_a_cached_answer_and_an_empty_memory_are_all_bound() {
    if !stub_bridge() {
        return;
    }
    let srv = build_server();
    let token = person_token(&srv, "ana");
    let color = "What color is the lighthouse on Fern Island?";
    let nothing = answered(&srv, &token, "nothing", color).await;
    assert_eq!(nothing["tier"], "deterministic", "{nothing}");
    let memory = "The lighthouse on Fern Island was painted red last spring.";
    let note = json!({ "title": "Fern Island", "content": memory });
    let (status, body) = call(&srv, &token, "POST", "/ingest", note).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let fresh = answered(&srv, &token, "fresh", color).await;
    let cached = answered(&srv, &token, "cached", color).await;
    assert_eq!((&fresh["turn"], &cached["turn"]), (&json!(1), &json!(0)));
    assert_eq!(fresh["text"], cached["text"]);
    let declined = answered(&srv, &token, "declines", "Who painted it?").await;
    assert_eq!(declined["abstain"], true, "{declined}");
    let conn = srv.state.pool.get().expect("conn");
    let expected = expected(&conn);
    assert_eq!(expected.len(), 4);
    assert_eq!(logged(&conn, &expected), expected);
}

/// What `GET /ump/audit/verify` says: `ok`, whether the log itself holds, and
/// the turns checked, changed, missing and not covered.
async fn verified(srv: &TestServer) -> (bool, bool, [i64; 4]) {
    let token = admin_token(srv);
    let (status, body) = call(srv, &token, "GET", "/ump/audit/verify", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let count = |name: &str| body["chat_turns"][name].as_i64().unwrap_or(-1);
    (
        body["ok"] == true,
        body["domains"]["global"] == true,
        ["checked", "changed", "missing", "not_covered"].map(count),
    )
}

/// The first chat holds a decline, an answer and an invented answer.
fn seeded() -> TestServer {
    let srv = build_server();
    let mut conn = srv.state.pool.get().expect("conn");
    say(&mut conn, "s-1", &DECLINED);
    for (answer, verdict) in [
        ("The spare key hangs in the shed.", "supported"),
        ("Velmora.", "unsupported"),
    ] {
        let turn = Turn {
            answer,
            verdict: Some(verdict),
            ..DECLINED
        };
        say(&mut conn, "s-1", &turn);
    }
    say(&mut conn, "s-2", &DECLINED);
    drop(conn);
    srv
}

#[tokio::test]
async fn a_chat_that_is_not_what_the_log_says_fails_the_check() {
    let srv = seeded();
    let conn = srv.state.pool.get().expect("conn");
    conn.execute_batch(
        "CREATE TABLE kept_turns AS SELECT * FROM chat_turns;
         CREATE TABLE kept_sessions AS SELECT * FROM chat_sessions;",
    )
    .expect("a copy to go back to");
    assert_eq!(verified(&srv).await, (true, true, [4, 0, 0, 0]));
    let answer = "UPDATE chat_turns SET content = 'Tarsibel.' WHERE session_id = 1 AND seq = 6";
    for (what, sql, found) in [
        (
            "a verdict",
            "UPDATE chat_turns SET support_decision = 'supported' WHERE session_id = 1 AND seq = 6",
            [3, 1, 0, 0],
        ),
        (
            "a verdict taken away",
            "UPDATE chat_turns SET support_decision = NULL WHERE session_id = 1 AND seq = 2",
            [3, 1, 0, 0],
        ),
        (
            "a tier",
            "UPDATE chat_turns SET tier = 'pcc' WHERE session_id = 1 AND seq = 2",
            [3, 1, 0, 0],
        ),
        ("an answer", answer, [3, 1, 0, 0]),
        (
            "a question",
            "UPDATE chat_turns SET content = content || ' ' WHERE session_id = 1 AND seq = 1",
            [3, 1, 0, 0],
        ),
        (
            "two answers that trade places",
            "UPDATE chat_turns SET content = (SELECT content FROM kept_turns k
             WHERE k.session_id = 1 AND k.seq = 8 - chat_turns.seq)
             WHERE session_id = 1 AND seq IN (2, 6)",
            [2, 2, 0, 0],
        ),
        (
            "a turn",
            "DELETE FROM chat_turns WHERE session_id = 1 AND seq IN (1, 2)",
            [3, 0, 1, 0],
        ),
        (
            "a turn, and the count that told of it",
            "DELETE FROM chat_turns WHERE session_id = 1 AND seq IN (5, 6);
             UPDATE chat_sessions SET turn_count = 2 WHERE id = 1",
            [3, 0, 1, 0],
        ),
        (
            "an answer without its question",
            "DELETE FROM chat_turns WHERE session_id = 1 AND seq = 2",
            [3, 1, 0, 0],
        ),
        (
            "every turn of a chat",
            "DELETE FROM chat_turns WHERE session_id = 1",
            [1, 0, 3, 0],
        ),
        (
            "a whole chat",
            "DELETE FROM chat_turns WHERE session_id = 1; DELETE FROM chat_sessions WHERE id = 1",
            [1, 0, 3, 0],
        ),
        (
            "every chat",
            "DELETE FROM chat_turns; DELETE FROM chat_sessions",
            [0, 0, 4, 0],
        ),
        (
            "the name of a chat",
            "UPDATE chat_sessions SET session_key = 's-9' WHERE id = 1",
            [1, 0, 3, 3],
        ),
    ] {
        conn.execute_batch(sql).expect(what);
        assert_eq!(verified(&srv).await, (false, true, found), "{what}");
        conn.execute_batch(
            "DELETE FROM chat_turns; INSERT INTO chat_turns SELECT * FROM kept_turns;
             DELETE FROM chat_sessions; INSERT INTO chat_sessions SELECT * FROM kept_sessions;",
        )
        .expect("back to the start");
        assert_eq!(verified(&srv).await, (true, true, [4, 0, 0, 0]), "{what}");
    }
}

/// Turns the log says nothing about are told apart from turns that match.
#[tokio::test]
async fn a_turn_put_in_by_hand_is_not_covered() {
    let srv = seeded();
    let conn = srv.state.pool.get().expect("conn");
    conn.execute_batch(
        "INSERT INTO chat_turns(session_id, seq, role, content, created_at)
         VALUES (2, 3, 'user', 'Really?', 1), (2, 4, 'assistant', 'Yes.', 1),
                (2, 5, 'user', 'A question alone', 1);",
    )
    .expect("two more");
    assert_eq!(verified(&srv).await, (true, true, [4, 0, 0, 2]));
}

#[tokio::test]
async fn what_people_do_with_chats_never_reads_as_tampering() {
    let srv = seeded();
    let ana = OwnerScope::own("ana");
    let mut conn = srv.state.pool.get().expect("conn");
    rename_session(&mut conn, &ana, "s-1", "new", "ana").expect("rename");
    assert_eq!(verified(&srv).await, (true, true, [4, 0, 0, 0]), "a rename");
    branch_session(&mut conn, &ana, "s-1", "s-3", 4, "ana", 1).expect("branch");
    assert_eq!(verified(&srv).await, (true, true, [4, 0, 0, 2]), "a branch");
    say(&mut conn, "s-3", &DECLINED);
    assert_eq!(verified(&srv).await, (true, true, [5, 0, 0, 2]), "goes on");
    delete_session(&mut conn, &ana, "s-1", "ana").expect("delete");
    assert_eq!(verified(&srv).await, (true, true, [2, 0, 0, 2]), "a delete");
    say(&mut conn, "s-1", &DECLINED);
    assert_eq!(verified(&srv).await, (true, true, [3, 0, 0, 2]), "its name");
    persist_turn_pair(&mut conn, "s-1", "bo", "hello", "hi", None, None, None, 1)
        .expect("another person's turn");
    let erase = json!({ "subject": "ana", "action": "purge" });
    let (status, said) = call(&srv, &admin_token(&srv), "POST", "/dsar", erase).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(verified(&srv).await, (true, true, [1, 0, 0, 0]), "erasure");
}

/// With one file per domain the chats stay in the global one, beside the log
/// that holds their rows.
#[tokio::test]
async fn one_file_per_domain_changes_nothing_about_the_check() {
    use brain_server::domain_registry::DomainRegistry;
    let mut srv = seeded();
    let state = std::sync::Arc::get_mut(&mut srv.state).expect("nobody else holds it");
    state.registry = DomainRegistry::new(state.pool.clone(), &state.db_path, true);
    state.registry.register("work").expect("a second file");
    let token = admin_token(&srv);
    let (_, body) = call(&srv, &token, "GET", "/ump/audit/verify", Value::Null).await;
    assert_eq!(body["domains"], json!({ "global": true, "work": true }));
    assert_eq!(verified(&srv).await, (true, true, [4, 0, 0, 0]));
    let conn = srv.state.pool.get().expect("conn");
    conn.execute("DELETE FROM chat_turns WHERE session_id = 2", [])
        .expect("tampering");
    assert_eq!(verified(&srv).await, (false, true, [3, 0, 1, 0]));
}
