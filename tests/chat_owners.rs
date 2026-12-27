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
use signed_app::{TestServer, ask, build_server, call, mint, person_token};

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
