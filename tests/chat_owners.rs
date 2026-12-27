//! Who a chat belongs to, over the real routes, with signed-in people.
//!
//! The model bridge here is a stub that does what the real one does with a
//! chat: it keeps every live chat by the id the kernel sends, starts an
//! unknown id from the history it was given, and reads all of it. Its answer
//! says what it has read, so a pin can see whose chat an answer came from.

use std::path::PathBuf;
use std::sync::OnceLock;

use axum::http::StatusCode;
use brain_server::service::chat_sessions::persist_turn_pair;
use serde_json::{Value, json};

#[path = "common/signed_app.rs"]
#[allow(dead_code)]
mod signed_app;
use signed_app::{TestServer, ask, build_server, call, mint, mint_lead, person_token};

const MEMORY: &str = "Green tea is made from Camellia sinensis leaves that are steamed soon after picking, which preserves catechins like EGCG.";
const QUESTION: &str = "How is green tea made?";

const STUB: &str = r#"#!/usr/bin/env python3
import sys, json

live = {}

def chat(req):
    seed = [h["text"] for h in req.get("history") or [] if h["role"] == "user"]
    return live.setdefault(req["session"], seed)

for line in sys.stdin:
    req = json.loads(line)
    rid, op = req.get("id", ""), req.get("op", "")
    if op == "capabilities":
        out = {"id": rid, "ok": True, "window": 4096, "budget": 4096, "languages": ["en"],
               "pccWindow": 4096, "pccEligible": True, "pccGeneration": "stub",
               "escalationPermitted": False}
    elif op == "prewarm":
        chat(req)
        out = {"id": rid, "ok": True}
    elif op == "turn":
        read = chat(req)
        read.append(req["prompt"].rsplit("\n\n", 1)[-1])
        said = ("Green tea is made from Camellia sinensis leaves that are steamed soon after picking. "
                "Read so far: " + " / ".join(read))
        out = {"id": rid, "event": "final", "text": said, "abstain": False, "claims": [],
               "inputTokens": 20, "outputTokens": 30, "tier": "on_device", "turn": 1,
               "escalationRefused": False}
    else:
        continue
    print(json.dumps(out), flush=True)
"#;

/// Points the kernel at the stub. False when this machine has no python3.
fn stub_bridge() -> bool {
    static STUB_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    STUB_PATH
        .get_or_init(|| {
            use std::os::unix::fs::PermissionsExt;
            let python = std::process::Command::new("python3")
                .arg("--version")
                .output();
            if !python.is_ok_and(|out| out.status.success()) {
                eprintln!("python3 is absent, so the stub bridge cannot run: SKIPPING");
                return None;
            }
            let path =
                std::env::temp_dir().join(format!("brain-afm-owners-{}.py", std::process::id()));
            std::fs::write(&path, STUB).expect("write the stub");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("+x");
            unsafe {
                std::env::set_var("BRAIN_AFM_BRIDGE", &path);
                std::env::remove_var("BRAIN_CHAT_CASCADE");
                std::env::remove_var("BRAIN_CHAT_MODEL");
            }
            Some(path)
        })
        .is_some()
}

struct Answer {
    text: String,
    asked_the_model: bool,
}

/// Someone who reads everyone's memory and chats.
fn reads_all(srv: &TestServer, who: &str) -> String {
    let scopes = ["read:global/*", "write:global/*", "admin:global/*"];
    mint(srv, &format!("{who}-all"), who, &scopes, &[])
}

/// One turn. `chat` is the label the client sends; `None` sends none.
async fn turn(srv: &TestServer, token: &str, chat: Option<&str>, message: &str) -> Answer {
    let mut body = json!({ "message": message });
    if let Some(chat) = chat {
        body["session"] = json!(chat);
    }
    let reply = ask(srv, Some(token), "POST", "/chat/turns", &body.to_string()).await;
    assert_eq!(reply.status(), StatusCode::OK, "{chat:?}");
    let sse = axum::body::to_bytes(reply.into_body(), 1 << 20)
        .await
        .expect("the stream ends");
    let sse = String::from_utf8(sse.to_vec()).expect("text");
    let last: Value = sse
        .split("\n\n")
        .find(|event| event.contains("event: final"))
        .and_then(|event| event.lines().find_map(|line| line.strip_prefix("data: ")))
        .and_then(|data| serde_json::from_str(data).ok())
        .unwrap_or_else(|| panic!("no final event in {sse}"));
    Answer {
        text: last["text"].as_str().expect("an answer").to_owned(),
        asked_the_model: last["outputTokens"].as_i64() != Some(0),
    }
}

async fn remember(srv: &TestServer, who: &str) {
    let (status, body) = call(
        srv,
        &person_token(srv, who),
        "POST",
        "/ingest",
        json!({ "title": "Green tea", "content": MEMORY }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// The questions in the chat this caller opens under `chat`.
async fn asked(srv: &TestServer, token: &str, chat: &str) -> Vec<String> {
    let path = format!("/chat/sessions/{}/turns", chat.replace(' ', "%20"));
    let (status, page) = call(srv, token, "GET", &path, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{chat}: {page}");
    let turns = page["turns"].as_array().expect("turns");
    turns
        .iter()
        .filter(|turn| turn["role"] == "user")
        .map(|turn| turn["content"].as_str().expect("text").to_owned())
        .collect()
}

/// The keys of every chat this caller is shown, sorted.
async fn listed(srv: &TestServer, token: &str) -> Vec<String> {
    let (status, page) = call(srv, token, "GET", "/chat/sessions?limit=50", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let rows = page["sessions"].as_array().expect("sessions");
    let mut keys: Vec<String> = rows
        .iter()
        .map(|row| row["session_key"].as_str().expect("a key").to_owned())
        .collect();
    keys.sort();
    keys
}

/// Stores a chat as if each question had been asked and answered.
fn stored_chat(srv: &TestServer, who: &str, chat: &str, questions: &[&str]) {
    let mut conn = srv.state.pool.get().expect("conn");
    for question in questions {
        persist_turn_pair(
            &mut conn, chat, who, question, "Noted.", None, None, None, 1,
        )
        .expect("the turn is stored");
    }
}

#[tokio::test]
async fn two_people_never_share_a_cached_answer() {
    if !stub_bridge() {
        return;
    }
    let srv = build_server();
    remember(&srv, "ana").await;
    let (ana, bo) = (reads_all(&srv, "ana"), reads_all(&srv, "bo"));
    let first = turn(&srv, &ana, Some("k-ana"), QUESTION).await;
    assert!(first.asked_the_model, "{}", first.text);
    let bos = turn(&srv, &bo, Some("k-bo"), QUESTION).await;
    assert!(bos.asked_the_model, "bo got: {}", bos.text);
    let again = turn(&srv, &ana, Some("k-ana-2"), QUESTION).await;
    assert!(
        !again.asked_the_model,
        "ana still gets the answer made for ana"
    );
    assert_eq!(again.text, first.text);
}

#[tokio::test]
async fn a_cached_answer_belongs_to_one_whole_history() {
    if !stub_bridge() {
        return;
    }
    let srv = build_server();
    remember(&srv, "ana").await;
    let ana = person_token(&srv, "ana");
    let last = "Which leaves are used?";
    stored_chat(
        &srv,
        "ana",
        "h-1",
        &["I am pregnant.", "I like it hot.", last],
    );
    stored_chat(
        &srv,
        "ana",
        "h-first",
        &["I am a buyer.", "I like it hot.", last],
    );
    stored_chat(
        &srv,
        "ana",
        "h-middle",
        &["I am pregnant.", "I like it iced.", last],
    );
    stored_chat(
        &srv,
        "ana",
        "h-same",
        &["I am pregnant.", "I like it hot.", last],
    );

    let first = turn(&srv, &ana, Some("h-1"), QUESTION).await;
    assert!(first.asked_the_model);
    for (chat, differs) in [("h-first", "first"), ("h-middle", "middle")] {
        assert!(
            turn(&srv, &ana, Some(chat), QUESTION).await.asked_the_model,
            "a chat with another {differs} exchange gets its own answer"
        );
    }
    let same = turn(&srv, &ana, Some("h-same"), QUESTION).await;
    assert!(!same.asked_the_model, "the same history is the same answer");
    assert_eq!(same.text, first.text);
}

/// A team lead's gate admits only their people's rows, so the kernel cannot
/// read the lead's own chat back. The live chat has still read it.
#[tokio::test]
async fn a_team_leads_cached_answer_belongs_to_one_whole_history_too() {
    if !stub_bridge() {
        return;
    }
    let srv = build_server();
    remember(&srv, "ana").await;
    let scopes = ["read:global/*", "write:global/*"];
    let lead = mint_lead(&srv, "lead", "lea", &scopes, &["supervisor"], &["ana"]);
    let first = turn(&srv, &lead, Some("l-1"), "Why is green tea steamed?").await;
    assert!(first.asked_the_model, "{}", first.text);
    let second = turn(&srv, &lead, Some("l-1"), QUESTION).await;
    assert!(second.asked_the_model, "{}", second.text);
    let elsewhere = turn(&srv, &lead, Some("l-2"), QUESTION).await;
    assert!(elsewhere.asked_the_model, "{}", elsewhere.text);
}

#[tokio::test]
async fn one_label_never_opens_someone_elses_chat() {
    if !stub_bridge() {
        return;
    }
    let srv = build_server();
    remember(&srv, "ana").await;
    let first = "How is green tea made?";
    let bos = "Which leaves are used for green tea?";
    let second = "Why is green tea steamed?";
    // Bo and Dee may read everyone's chats. A turn is still their own.
    for (ana, bo, label) in [("ana", "bo", Some("same")), ("cy", "dee", None)] {
        let (ana, bo) = (reads_all(&srv, ana), reads_all(&srv, bo));
        turn(&srv, &ana, label, first).await;
        let his = turn(&srv, &bo, label, bos).await;
        assert!(
            his.text.ends_with(&format!("Read so far: {bos}")),
            "{label:?}: {}",
            his.text
        );
        let hers = turn(&srv, &ana, label, second).await;
        assert!(
            hers.text
                .ends_with(&format!("Read so far: {first} / {second}")),
            "her live chat goes on, {label:?}: {}",
            hers.text
        );
        let key = label.unwrap_or("default");
        assert_eq!(asked(&srv, &ana, key).await, [first, second], "{label:?}");
        assert_eq!(asked(&srv, &bo, key).await, [bos], "{label:?}");
    }
}

#[tokio::test]
async fn a_new_live_chat_starts_from_the_callers_own_history() {
    if !stub_bridge() {
        return;
    }
    let srv = build_server();
    remember(&srv, "ana").await;
    stored_chat(&srv, "ana", "old", &["I am pregnant."]);
    let (ana, bo) = (reads_all(&srv, "ana"), reads_all(&srv, "bo"));
    let his = turn(&srv, &bo, Some("old"), QUESTION).await;
    assert!(!his.text.contains("pregnant"), "{}", his.text);
    let hers = turn(&srv, &ana, Some("old"), QUESTION).await;
    assert!(
        hers.text
            .ends_with(&format!("Read so far: I am pregnant. / {QUESTION}")),
        "{}",
        hers.text
    );
}

#[tokio::test]
async fn nothing_says_that_a_label_is_someone_elses_chat() {
    let srv = build_server();
    stored_chat(&srv, "ana", "same", &["Ana asks."]);
    stored_chat(&srv, "ana", "hers", &["Ana asks more."]);
    stored_chat(&srv, "bo", "same", &["Bo asks."]);
    let bo = person_token(&srv, "bo");
    assert_eq!(listed(&srv, &bo).await, ["same"]);
    assert_eq!(asked(&srv, &bo, "same").await, ["Bo asks."]);

    let branch = |key: &str| json!({ "session_key": key, "through_seq": 2 });
    let path = "/chat/sessions/same/branch";
    let (status, made) = call(&srv, &bo, "POST", path, branch("hers")).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    assert_eq!(made["session_key"], "hers");
    let (status, taken) = call(&srv, &bo, "POST", path, branch("hers")).await;
    assert_eq!(status, StatusCode::CONFLICT, "his own label: {taken}");
    assert_eq!(listed(&srv, &bo).await, ["hers", "same"]);

    let label = json!({ "label": "Mine" });
    let (status, named) = call(&srv, &bo, "PATCH", "/chat/sessions/same", label).await;
    assert_eq!(status, StatusCode::OK, "{named}");
    assert_eq!(named["session_key"], "same");

    let entry = |key: &str| {
        json!({ "day": "2026-01-05", "kind": "chat", "text": "Answered",
                "link": { "type": "chat", "session_key": key } })
    };
    stored_chat(&srv, "ana", "only-hers", &["Ana asks again."]);
    let theirs = call(&srv, &bo, "POST", "/work/entries", entry("only-hers")).await;
    let nobodys = call(&srv, &bo, "POST", "/work/entries", entry("nobodys")).await;
    assert_eq!(theirs.0, StatusCode::BAD_REQUEST, "{}", theirs.1);
    assert_eq!(theirs, nobodys);
    let (status, filed) = call(&srv, &bo, "POST", "/work/entries", entry("same")).await;
    assert_eq!(status, StatusCode::CREATED, "{filed}");
    assert_eq!(filed["link"]["title"], "Mine");

    let (status, _) = call(&srv, &bo, "DELETE", "/chat/sessions/same", Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    let ana = person_token(&srv, "ana");
    assert_eq!(asked(&srv, &ana, "same").await, ["Ana asks."]);
    let path = "/work/entries?day=2026-01-05";
    let (_, page) = call(&srv, &bo, "GET", path, Value::Null).await;
    assert_eq!(page["entries"][0]["link"]["resolved"], false, "{page}");
}

#[tokio::test]
async fn a_reader_of_every_chat_can_open_and_erase_each_one() {
    let srv = build_server();
    for who in ["ana", "bo"] {
        stored_chat(&srv, who, "same", &[who]);
    }
    stored_chat(&srv, "cy", "same", &["cy"]);
    let all = reads_all(&srv, "cy");
    assert_eq!(listed(&srv, &all).await, ["same", "same ana", "same bo"]);
    for (key, who) in [("same", "cy"), ("same ana", "ana"), ("same bo", "bo")] {
        assert_eq!(asked(&srv, &all, key).await, [who]);
    }
    // The same erase sent twice never reaches the next person's chat.
    let own = "/chat/sessions/same";
    for expected in [StatusCode::OK, StatusCode::NOT_FOUND] {
        let (status, _) = call(&srv, &all, "DELETE", own, Value::Null).await;
        assert_eq!(status, expected);
    }

    let path = "/chat/sessions/same%20bo/branch";
    let copy = json!({ "session_key": "copy", "through_seq": 2 });
    let (status, made) = call(&srv, &all, "POST", path, copy).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    assert_eq!(made["session_key"], "copy bo");
    assert_eq!(listed(&srv, &all).await, ["copy bo", "same ana", "same bo"]);
    let path = "/chat/sessions/same%20ana";
    let (status, _) = call(&srv, &all, "DELETE", path, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed(&srv, &all).await, ["copy bo", "same bo"]);
    stored_chat(&srv, "bo", "same", &["bo again"]);
    let bo = person_token(&srv, "bo");
    assert_eq!(asked(&srv, &bo, "same").await, ["bo", "bo again"]);
}

#[tokio::test]
async fn a_coding_run_is_followed_up_only_by_the_person_who_asked_for_it() {
    use brain_server::service::{chat_coding::CODING_TURN_TIER, grants};
    if !stub_bridge() {
        return;
    }
    let srv = build_server();
    {
        let mut conn = srv.state.pool.get().expect("conn");
        let (kind, via) = (grants::GrantKind::Coding, grants::GrantVia::Panel);
        grants::grant_root(&conn, "/srv/teashop", kind, via, "ana", 1).expect("a project");
        let run = json!({ "coding": { "project": "teashop" } }).to_string();
        let tier = Some(CODING_TURN_TIER);
        persist_turn_pair(
            &mut conn,
            "code",
            "ana",
            "Fix it.",
            "Done.",
            Some(&run),
            tier,
            None,
            1,
        )
        .expect("the run is stored");
    }
    for (who, routed) in [("ana", true), ("bo", false)] {
        let body = json!({ "session": "code", "message": "and add a test" });
        let token = reads_all(&srv, who);
        let reply = ask(&srv, Some(&token), "POST", "/chat/turns", &body.to_string()).await;
        assert_eq!(reply.status(), StatusCode::OK, "{who}");
        let sse = axum::body::to_bytes(reply.into_body(), 1 << 20)
            .await
            .expect("the stream ends");
        let sse = String::from_utf8(sse.to_vec()).expect("text");
        assert_eq!(sse.contains("event: route"), routed, "{who}: {sse}");
    }
}
