//! The front door over the real route: the decision is on record before the
//! model bridge is asked, and nothing starts that the person did not see.
//!
//! The bridge is a stub. It writes down every chat it is asked about, and
//! answers from "the cloud" when the chat's label says so.

use std::path::PathBuf;
use std::sync::OnceLock;

use axum::http::StatusCode;
use brain_server::audit::hash;
use serde_json::{Value, json};

#[path = "common/signed_app.rs"]
#[allow(dead_code)]
mod signed_app;
use signed_app::{TestServer, ask, build_server, call, person_token};

const MEMORY: &str =
    "The lighthouse on Fern Island was painted red last spring, and its lamp turns twice a minute.";
const QUESTION: &str = "What color is the lighthouse on Fern Island?";
const EXAMPLE: &str = r#"{"text":"kettle is broken","path":"interview","worktype":"incident"}"#;

const STUB: &str = r#"#!/usr/bin/env python3
import sys, json

for line in sys.stdin:
    req = json.loads(line)
    rid, op, chat = req.get("id", ""), req.get("op", ""), req.get("session", "")
    with open(__file__ + ".log", "a") as log:
        log.write(op + " " + chat + (" allowed" if "cloud" in req else "") + "\n")
    if op == "capabilities":
        out = {"id": rid, "ok": True, "window": 4096, "budget": 4096, "languages": ["en"],
               "pccWindow": 4096, "pccEligible": True, "pccGeneration": "not_asked"}
    elif op == "prewarm":
        out = {"id": rid, "ok": True}
    elif op == "turn" and "stopped" in chat:
        out = {"id": rid, "event": "delta", "text": "The lighthouse"}
    elif op == "turn" and "fails" in chat:
        code = "escalation_failed" if "cloud" in chat else "generation_failed"
        out = {"id": rid, "event": "error", "code": code, "message": "no"}
    elif op == "turn":
        out = {"id": rid, "event": "final",
               "text": "The lighthouse on Fern Island was painted red last spring.",
               "abstain": False, "claims": [], "inputTokens": 20, "outputTokens": 30,
               "tier": "pcc" if "cloud" in chat else "on_device", "turn": 1,
               "escalationRefused": False}
        if "unnamed" in chat:
            del out["tier"]
    else:
        continue
    print(json.dumps(out), flush=True)
"#;

/// Points the kernel at the stub; `None` when this machine has no python3.
fn stub_bridge() -> Option<&'static PathBuf> {
    static LOG: OnceLock<Option<PathBuf>> = OnceLock::new();
    LOG.get_or_init(|| {
        use std::os::unix::fs::PermissionsExt;
        let python = std::process::Command::new("python3")
            .arg("--version")
            .output();
        if !python.is_ok_and(|out| out.status.success()) {
            eprintln!("python3 is absent, so the stub bridge cannot run: SKIPPING");
            return None;
        }
        let path = std::env::temp_dir().join(format!("brain-afm-door-{}.py", std::process::id()));
        std::fs::write(&path, STUB).expect("write the stub");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("+x");
        let log = PathBuf::from(format!("{}.log", path.display()));
        std::fs::write(&log, "").expect("an empty log");
        unsafe {
            std::env::set_var("BRAIN_AFM_BRIDGE", &path);
            std::env::remove_var("BRAIN_CHAT_CASCADE");
            std::env::remove_var("BRAIN_CHAT_MODEL");
        }
        Some(log)
    })
    .as_ref()
}

async fn server_that_knows_the_island() -> (TestServer, String) {
    let srv = build_server();
    let token = person_token(&srv, "ana");
    let note = json!({ "title": "Fern Island", "content": MEMORY });
    let (status, body) = call(&srv, &token, "POST", "/ingest", note).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    (srv, token)
}

/// One turn: its status, and its events in order.
async fn turn(srv: &TestServer, token: &str, body: Value) -> (StatusCode, Vec<(String, Value)>) {
    let body = body.to_string();
    let whole = async {
        let reply = ask(srv, Some(token), "POST", "/chat/turns", &body).await;
        let status = reply.status();
        (
            status,
            axum::body::to_bytes(reply.into_body(), 1 << 20).await,
        )
    };
    let (status, bytes) = tokio::time::timeout(std::time::Duration::from_secs(30), whole)
        .await
        .expect("the turn ends");
    let bytes = bytes.expect("the stream ends");
    let text = String::from_utf8(bytes.to_vec()).expect("text");
    let events = text
        .split("\n\n")
        .filter_map(|frame| {
            let name = frame.lines().find_map(|l| l.strip_prefix("event: "))?;
            let data = frame.lines().find_map(|l| l.strip_prefix("data: "))?;
            Some((name.to_owned(), serde_json::from_str(data).ok()?))
        })
        .collect();
    (status, events)
}

fn names(events: &[(String, Value)]) -> Vec<&str> {
    events.iter().map(|(name, _)| name.as_str()).collect()
}

fn count(srv: &TestServer, sql: &str) -> i64 {
    let conn = srv.state.pool.get().expect("conn");
    conn.query_row(sql, [], |row| row.get(0)).expect("a count")
}

fn run_sql(srv: &TestServer, sql: &str) {
    let conn = srv.state.pool.get().expect("conn");
    conn.execute_batch(sql).expect("the statement runs");
}

/// The chat rows that name this message by its hash.
fn rows_about(srv: &TestServer, message: &str) -> i64 {
    let named = hash(&hash(message));
    count(
        srv,
        &format!(
            "SELECT COUNT(*) FROM audit_events WHERE kind = 'chat' AND target_hash = '{named}'"
        ),
    )
}

#[tokio::test]
async fn the_decision_is_written_to_audit_before_the_model_is_asked() {
    let Some(log) = stub_bridge() else { return };
    let asked = |chat: &str| {
        let log = std::fs::read_to_string(log).expect("the stub's log");
        log.lines().filter(|line| line.contains(chat)).count()
    };
    let (srv, token) = server_that_knows_the_island().await;
    run_sql(
        &srv,
        "CREATE TRIGGER no_chat_rows BEFORE INSERT ON audit_events WHEN NEW.kind = 'chat'
         BEGIN SELECT RAISE(ABORT, 'no'); END;",
    );
    for (chat, from_memory) in [("unwritten-a", false), ("unwritten-b", true)] {
        let body = json!({"message": QUESTION, "session": chat, "from_memory": from_memory});
        let (status, events) = turn(&srv, &token, body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{events:?}");
        assert_eq!(asked(chat), 0, "no row, so no model: {chat}");
    }
    run_sql(&srv, "DROP TRIGGER no_chat_rows;");
    let body = json!({"message": QUESTION, "session": "written"});
    let (status, events) = turn(&srv, &token, body).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(names(&events), ["grounding", "final", "support"]);
    assert!(asked("written") > 0, "the stub is what answers here");
    assert_eq!(rows_about(&srv, QUESTION), 1);
}

/// Another connection holds the store's write lock for longer than a turn
/// waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_locked_store_refuses_the_turn_by_name_and_the_next_one_is_answered() {
    let Some(log) = stub_bridge() else { return };
    let (srv, token) = server_that_knows_the_island().await;
    let body = json!({"message": QUESTION, "session": "locked"});
    let writer = srv.state.pool.get().expect("conn");
    writer.execute_batch("BEGIN IMMEDIATE").expect("the lock");
    let asked = std::time::Instant::now();
    let (status, refusal) = call(&srv, &token, "POST", "/chat/turns", body.clone()).await;
    let waited = asked.elapsed();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{refusal}");
    assert!(
        refusal.to_string().contains("chat_route_unrecorded"),
        "{refusal}"
    );
    assert!(waited.as_secs() < 15, "the wait ends: {waited:?}");
    let log = std::fs::read_to_string(log).expect("the stub's log");
    assert!(!log.contains("locked"), "no model was asked");
    println!("the refusal came after {waited:?}");

    writer
        .execute_batch("ROLLBACK")
        .expect("the lock is let go");
    let (status, events) = turn(&srv, &token, body).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(names(&events), ["grounding", "final", "support"]);
}

/// Reads until the model's first words, hangs up, and waits for the row that
/// follows.
async fn stop_after_the_first_words(srv: &TestServer, token: &str, message: &str) {
    use tokio_stream::StreamExt;
    let body = json!({"message": message, "session": "stopped", "deep": {"enabled": true}});
    let body = body.to_string();
    let reply = ask(srv, Some(token), "POST", "/chat/turns", &body).await;
    let mut stream = reply.into_body().into_data_stream();
    let heard = async {
        while let Some(Ok(bytes)) = stream.next().await {
            if String::from_utf8_lossy(&bytes).contains("event: delta") {
                return;
            }
        }
        panic!("the stream ended without a word");
    };
    let limit = std::time::Duration::from_secs(10);
    tokio::time::timeout(limit, heard).await.expect("a word");
    drop(stream);
    for _ in 0..50 {
        if rows_about(srv, message) > 1 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn an_off_device_turn_logs_a_hash_never_the_text() {
    if stub_bridge().is_none() {
        return;
    }
    let (srv, token) = server_that_knows_the_island().await;
    for (chat, message, rows) in [
        ("here", "When was the lighthouse painted?", 1),
        ("cloud", "Who painted the lighthouse on Fern Island?", 2),
        ("cloud-fails", "How fast does the lighthouse lamp turn?", 2),
        ("fails", "Is the lighthouse on Fern Island red?", 2),
        ("unnamed", "Which island has the red lighthouse?", 2),
    ] {
        let body = json!({"message": message, "session": chat, "deep": {"enabled": true}});
        let (status, _) = turn(&srv, &token, body).await;
        assert_eq!(status, StatusCode::OK, "{chat}");
        assert_eq!(rows_about(&srv, message), rows, "{chat}");
    }
    let stopped = "Does the lighthouse lamp turn at all?";
    stop_after_the_first_words(&srv, &token, stopped).await;
    assert_eq!(rows_about(&srv, stopped), 2, "stopped");
    let conn = srv.state.pool.get().expect("conn");
    let mut read = conn
        .prepare("SELECT * FROM audit_events")
        .expect("the rows");
    let columns = read.column_count();
    let mut rows = read.query([]).expect("the rows");
    while let Some(row) = rows.next().expect("a row") {
        for column in 0..columns {
            let value = row.get_ref(column).expect("a value");
            let told = String::from_utf8_lossy(value.as_bytes().unwrap_or_default());
            assert!(!told.to_lowercase().contains("lighthouse"), "{told}");
        }
    }
}

#[tokio::test]
async fn an_approved_example_routes_a_turn_and_opens_nothing() {
    if stub_bridge().is_none() {
        return;
    }
    let (srv, token) = server_that_knows_the_island().await;
    let message = "My kettle is broken and the lighthouse is closed";
    let body = json!({"message": message, "session": "example"});
    run_sql(
        &srv,
        &format!(
            "INSERT INTO proposals(kind, content, novelty, status, created_at, domain)
             VALUES ('route_example', '{EXAMPLE}', 0.5, 'pending', 0, 'global');"
        ),
    );
    let (_, events) = turn(&srv, &token, body.clone()).await;
    assert_eq!(
        names(&events)[0],
        "grounding",
        "a waiting example is not read"
    );

    run_sql(
        &srv,
        "UPDATE proposals SET status = 'approved' WHERE kind = 'route_example';",
    );
    let (_, events) = turn(&srv, &token, body.clone()).await;
    assert_eq!(names(&events), ["route"]);
    let route = &events[0].1;
    assert_eq!(route["path"], "interview", "{route}");
    assert_eq!(route["objective"], message, "{route}");
    assert_eq!(route["worktype"], "incident", "{route}");
    assert_eq!(route["tier_ceiling"], "local_model", "{route}");
    assert_eq!(route["budget"]["output_tokens"], 192, "{route}");
    let said = route["message"].as_str().expect("a sentence");
    assert!(said.contains("nothing was started"), "{said}");
    assert!(said.contains("answer from memory"), "{said}");
    assert_eq!(count(&srv, "SELECT COUNT(*) FROM workflow_runs"), 0);

    let mut answered = body;
    answered["from_memory"] = json!(true);
    let (_, events) = turn(&srv, &token, answered).await;
    assert_eq!(
        names(&events)[0],
        "grounding",
        "the person's word comes first"
    );
}

/// The helper may use Apple's cloud only for a turn whose request says so, and
/// a turn that could not leave this machine is never recorded as one that
/// perhaps did.
#[tokio::test]
async fn the_cloud_is_closed_until_the_request_opens_it() {
    let Some(log) = stub_bridge() else { return };
    let (srv, token) = server_that_knows_the_island().await;
    for (chat, deep, allowed) in [
        ("shut-a", None, false),
        ("shut-b", Some(json!({})), false),
        ("shut-c", Some(json!({"enabled": false})), false),
        ("open-d", Some(json!({"enabled": true})), true),
    ] {
        let mut body = json!({"message": QUESTION, "session": chat, "fresh": true});
        if let Some(deep) = deep {
            body["deep"] = deep;
        }
        let (status, events) = turn(&srv, &token, body).await;
        assert_eq!(status, StatusCode::OK, "{events:?}");
        let log = std::fs::read_to_string(log).expect("the stub's log");
        let turns: Vec<&str> = log
            .lines()
            .filter(|line| line.starts_with("turn ") && line.contains(chat))
            .collect();
        assert_eq!(turns.len(), 1, "{chat}");
        assert_eq!(turns[0].ends_with(" allowed"), allowed, "{chat}");
    }
    let broken = "How tall is the lighthouse on Fern Island?";
    let body = json!({"message": broken, "session": "fails-shut"});
    let (status, _) = turn(&srv, &token, body).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rows_about(&srv, broken), 1, "nothing could have left");
}
