use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use brain_server::service::jobs::{self, JobKind, JobSource};
use serde_json::{Value, json};
use tokio_stream::StreamExt;

#[path = "common/signed_app.rs"]
mod signed_app;
use signed_app::{
    TestServer, admin_token, ask, assert_gated, build_server, call, code, mint, person_token, serve,
};

async fn start(srv: &TestServer, token: &str, kind: &str) -> String {
    let (status, body) = call(srv, token, "POST", "/jobs", json!({ "kind": kind })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    body["id"].as_str().expect("id").to_owned()
}

const ROUTES: [(&str, &str, &str); 6] = [
    ("GET", "/jobs", "Read"),
    ("POST", "/jobs", "Write"),
    ("GET", "/jobs/{id}", "Read"),
    ("PATCH", "/jobs/{id}", "Write"),
    ("POST", "/jobs/{id}/cancel", "Write"),
    ("GET", "/jobs/events", "Read"),
];

#[tokio::test]
async fn every_route_is_in_the_ledger_and_refuses_a_caller_without_a_bearer() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    assert_gated(&srv, &ada, &ROUTES).await;
}

#[tokio::test]
async fn a_caller_reports_its_own_job_from_start_to_end() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let id = start(&srv, &ada, "import").await;
    let path = format!("/jobs/{id}");
    let (status, job) = call(
        &srv,
        &ada,
        "PATCH",
        &path,
        json!({ "phase": "reading", "done": 2, "total": 9, "message": "notes" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{job}");
    assert_eq!(job["state"], "running", "{job}");
    assert_eq!(job["kind"], "import", "{job}");
    assert!(job.get("owner").is_none(), "{job}");
    let (status, job) = call(
        &srv,
        &ada,
        "PATCH",
        &path,
        json!({ "state": "failed", "phase": "reading", "done": 5, "total": 9, "error": "disk" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{job}");
    assert_eq!((&job["state"], &job["done"]), (&json!("failed"), &json!(5)));
    assert_eq!(job["error"], "disk", "{job}");
    let (_, read) = call(&srv, &ada, "GET", &path, Value::Null).await;
    assert_eq!(read, job);
    let (_, list) = call(&srv, &ada, "GET", "/jobs?limit=1", Value::Null).await;
    assert_eq!(list, json!({ "jobs": [job] }));
}

#[tokio::test]
async fn every_refusal_reaches_the_wire_by_name() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let id = start(&srv, &ada, "mirror").await;
    let path = format!("/jobs/{id}");
    for (body, name) in [
        (json!({ "done": -1 }), "job_progress_non_monotonic"),
        (json!({ "phase": "p".repeat(65) }), "job_phase_too_long"),
        (
            json!({ "message": "m".repeat(241) }),
            "job_message_too_long",
        ),
        (json!({ "owner": "bob" }), "job_report_invalid"),
    ] {
        let (status, refused) = call(&srv, &ada, "PATCH", &path, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert_eq!(code(&refused), name, "{refused}");
    }
    for kind in ["coding", "backup"] {
        let (status, refused) = call(&srv, &ada, "POST", "/jobs", json!({ "kind": kind })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert_eq!(code(&refused), "job_kind_invalid", "{refused}");
    }
    let surface = json!({ "kind": "import", "source": "surface" });
    let (status, refused) = call(&srv, &ada, "POST", "/jobs", surface).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(code(&refused), "job_source_invalid", "{refused}");
    let cancel = format!("{path}/cancel");
    let (status, job) = call(&srv, &ada, "POST", &cancel, Value::Null).await;
    assert_eq!(
        (status, &job["state"]),
        (StatusCode::OK, &json!("cancelled"))
    );
    let (status, refused) = call(&srv, &ada, "POST", &cancel, Value::Null).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(code(&refused), "job_not_cancellable", "{refused}");
    let done = json!({ "state": "completed" });
    let (status, refused) = call(&srv, &ada, "PATCH", &path, done).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(code(&refused), "job_state_invalid", "{refused}");
}

#[tokio::test]
async fn a_read_only_bearer_changes_nothing() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let reader = mint(&srv, "reader-jti", "ada", &["read:global/*"], &[]);
    let id = start(&srv, &ada, "import").await;
    for (method, path, body) in [
        ("POST", "/jobs".to_owned(), json!({ "kind": "import" })),
        ("PATCH", format!("/jobs/{id}"), json!({ "done": 1 })),
        ("POST", format!("/jobs/{id}/cancel"), Value::Null),
    ] {
        let (status, refused) = call(&srv, &reader, method, &path, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {refused}");
    }
    let (_, list) = call(&srv, &reader, "GET", "/jobs", Value::Null).await;
    assert_eq!(list["jobs"][0]["state"], "queued", "{list}");
    assert_eq!(list["jobs"].as_array().map(Vec::len), Some(1), "{list}");
}

#[tokio::test]
async fn another_owners_job_is_unknown_on_every_route() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let bob = person_token(&srv, "bob");
    let id = start(&srv, &ada, "import").await;
    for id in [id.as_str(), "no-such-job"] {
        for (method, path, body) in [
            ("GET", format!("/jobs/{id}"), Value::Null),
            (
                "PATCH",
                format!("/jobs/{id}"),
                json!({ "phase": "reading" }),
            ),
            (
                "PATCH",
                format!("/jobs/{id}"),
                json!({ "state": "completed" }),
            ),
            ("POST", format!("/jobs/{id}/cancel"), Value::Null),
        ] {
            let (status, refused) = call(&srv, &bob, method, &path, body).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}: {refused}");
            assert!(refused.to_string().contains("job_unknown"), "{refused}");
        }
    }
    let (_, list) = call(&srv, &bob, "GET", "/jobs", Value::Null).await;
    assert_eq!(list, json!({ "jobs": [] }));
    let (_, kept) = call(&srv, &ada, "GET", &format!("/jobs/{id}"), Value::Null).await;
    assert_eq!(kept["state"], "queued", "{kept}");
}

#[tokio::test]
async fn stored_text_reaches_the_wire_through_the_read_seam() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let id = start(&srv, &ada, "import").await;
    srv.state
        .pool
        .get()
        .expect("conn")
        .execute(
            "UPDATE jobs SET phase = ?2, message = ?2, error = ?2 WHERE id = ?1",
            (&id, "a\u{200b}b\u{7}c"),
        )
        .expect("plant");
    let (_, job) = call(&srv, &ada, "GET", &format!("/jobs/{id}"), Value::Null).await;
    for field in ["phase", "message", "error"] {
        assert_eq!(job[field], "abc", "{field}: {job}");
    }
}

#[tokio::test]
async fn a_reindex_is_an_admins_and_only_one_runs() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let admin = admin_token(&srv);
    let reindex = json!({ "kind": "reindex" });
    let (status, _) = call(&srv, &ada, "POST", "/jobs", reindex.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let running = jobs::create(
        &srv.state.pool.get().expect("conn"),
        JobKind::Reindex,
        JobSource::Api,
        "admin",
        1,
    )
    .expect("a running reindex");
    let (status, refused) = call(&srv, &admin, "POST", "/jobs", reindex.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(code(&refused), "reindex_already_running", "{refused}");
    let (status, refused) = call(&srv, &admin, "POST", "/reindex", json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error"], "reindex_already_running", "{refused}");
    let path = format!("/jobs/{}", running.id);
    let forged = json!({ "phase": "embedding", "done": 1 });
    let (status, refused) = call(&srv, &admin, "PATCH", &path, forged).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(code(&refused), "job_state_invalid", "{refused}");
    let (status, _) = call(&srv, &admin, "POST", &format!("{path}/cancel"), Value::Null).await;
    assert_eq!(status, StatusCode::OK);

    let (status, answer) = call(&srv, &admin, "POST", "/reindex", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer,
        json!({ "status": "completed", "reembedded": 0, "skipped": 0 })
    );
    let (_, list) = call(&srv, &admin, "GET", "/jobs?limit=1", Value::Null).await;
    assert_eq!(list["jobs"][0]["kind"], "reindex", "{list}");
    assert_eq!(list["jobs"][0]["state"], "completed", "{list}");
}

fn plant_texts(srv: &TestServer, count: usize) {
    let conn = srv.state.pool.get().expect("conn");
    for n in 0..count {
        conn.execute(
            "INSERT INTO knowledge(content, content_hash) VALUES (?1, ?1)",
            [format!("text {n}")],
        )
        .expect("text");
    }
}

#[tokio::test]
async fn a_reindex_that_cannot_write_ends_failed_and_says_why() {
    let srv = build_server();
    let admin = admin_token(&srv);
    plant_texts(&srv, 1);
    srv.state
        .pool
        .get()
        .expect("conn")
        .execute_batch("DROP TABLE vec_knowledge")
        .expect("break the index");
    let (status, answer) = call(&srv, &admin, "POST", "/reindex", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer["error"].is_string(), "{answer}");
    let (_, list) = call(&srv, &admin, "GET", "/jobs", Value::Null).await;
    assert_eq!(list["jobs"][0]["state"], "failed", "{list}");
    assert_eq!(list["jobs"][0]["error"], answer["error"], "{list}");
}

struct HeldEmbedder {
    began: std::sync::mpsc::SyncSender<()>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

impl brain_server::embed::Embedder for HeldEmbedder {
    fn encode(&self, texts: &[&str]) -> Vec<Vec<f32>> {
        if self.began.try_send(()).is_ok() {
            self.release.lock().expect("gate").recv().expect("release");
        }
        vec![vec![0.5; 512]; texts.len()]
    }

    fn model_id(&self) -> &str {
        "test/held"
    }
}

#[tokio::test]
async fn a_cancelled_reindex_stops_at_its_next_report() {
    let (began, has_begun) = std::sync::mpsc::sync_channel(1);
    let (release, held) = std::sync::mpsc::channel();
    let srv = Arc::new(serve(Arc::new(HeldEmbedder {
        began,
        release: std::sync::Mutex::new(held),
    })));
    let admin = admin_token(&srv);
    plant_texts(&srv, 130);
    let run = {
        let (srv, admin) = (Arc::clone(&srv), admin.clone());
        tokio::spawn(async move { call(&srv, &admin, "POST", "/reindex", json!({})).await })
    };
    tokio::task::spawn_blocking(move || has_begun.recv_timeout(Duration::from_secs(20)))
        .await
        .expect("wait")
        .expect("the reindex began");
    let (_, list) = call(&srv, &admin, "GET", "/jobs", Value::Null).await;
    let job = &list["jobs"][0];
    assert_eq!(
        (&job["state"], &job["total"]),
        (&json!("running"), &json!(130)),
        "{list}"
    );
    let path = format!("/jobs/{}", job["id"].as_str().expect("id"));
    let (status, _) = call(&srv, &admin, "POST", &format!("{path}/cancel"), Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    release.send(()).expect("let it go on");
    let (_, answer) = run.await.expect("the reindex answers");
    assert_eq!(
        answer,
        json!({ "error": "reindex_cancelled", "reembedded": 64, "skipped": 0 })
    );
    let (_, kept) = call(&srv, &admin, "GET", &path, Value::Null).await;
    assert_eq!(kept["state"], "cancelled", "{kept}");
}

async fn next_event(
    stream: &mut (impl tokio_stream::Stream<Item = Result<axum::body::Bytes, axum::Error>> + Unpin),
) -> String {
    let bytes = tokio::time::timeout(Duration::from_secs(20), stream.next())
        .await
        .expect("an event in time")
        .expect("the stream is open")
        .expect("bytes");
    String::from_utf8_lossy(&bytes).into_owned()
}

#[tokio::test]
async fn the_stream_shows_the_callers_open_jobs_and_then_each_change() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let bob = person_token(&srv, "bob");
    let ended = start(&srv, &ada, "import").await;
    call(
        &srv,
        &ada,
        "POST",
        &format!("/jobs/{ended}/cancel"),
        Value::Null,
    )
    .await;
    let open = start(&srv, &ada, "import").await;
    start(&srv, &bob, "import").await;
    let resp = ask(&srv, Some(&ada), "GET", "/jobs/events", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let mut stream = resp.into_body().into_data_stream();
    let hello = next_event(&mut stream).await;
    assert!(hello.contains("event: pending"), "{hello}");
    let first = next_event(&mut stream).await;
    assert!(
        first.contains("event: job") && first.contains(&open),
        "{first}"
    );
    let theirs = start(&srv, &bob, "mirror").await;
    let patched = json!({ "phase": "reading", "done": 1, "total": 4 });
    call(&srv, &ada, "PATCH", &format!("/jobs/{open}"), patched).await;
    let next = next_event(&mut stream).await;
    assert!(
        next.contains(&open) && next.contains("\"done\":1"),
        "{next}"
    );
    assert!(!next.contains(&theirs) && !next.contains(&ended), "{next}");
}
