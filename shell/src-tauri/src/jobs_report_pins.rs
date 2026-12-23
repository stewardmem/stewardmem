use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use crate::import;
use crate::jobs_report::{self, Job, JobReportError, Progress};
use crate::lines::{Line, Lines, MAX_LINE_BYTES};
use crate::proof_pins::external;

const ID: &str = "3f2c8a91-5b7e-4d0a-9c16-2e8f4b7a0d53";
const BEARER: &str = "shell-bearer";

type Seen = Arc<Mutex<Vec<String>>>;

fn kernel(status: &'static str, body: &'static str) -> (u16, Seen) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let request = read_request(&mut stream);
            log.lock().expect("log").push(request);
            let answer = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(answer.as_bytes()).expect("answer");
        }
    });
    (port, seen)
}

fn read_request(stream: &mut TcpStream) -> String {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = stream.read(&mut buf).expect("read");
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&raw);
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: "))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if body.len() >= length {
                break;
            }
        }
    }
    String::from_utf8_lossy(&raw).into_owned()
}

fn closed_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    listener.local_addr().expect("addr").port()
}

fn body_of(request: &str) -> Value {
    let (_, body) = request.split_once("\r\n\r\n").expect("a body");
    serde_json::from_str(body).expect("json")
}

fn job(port: u16) -> Job {
    Job {
        port,
        bearer: external(BEARER),
        id: ID.to_string(),
    }
}

fn shell(script: &str) -> Vec<String> {
    vec!["-c".to_string(), script.to_string()]
}

fn requests(seen: &Seen) -> Vec<String> {
    seen.lock().expect("log").clone()
}

#[test]
fn a_progress_line_maps_to_its_phase_and_counts() {
    assert_eq!(
        jobs_report::map_line("merge: knowledge 12/40"),
        Some(Progress {
            phase: "knowledge".to_string(),
            done: 12,
            total: 40,
        })
    );
    assert!(jobs_report::map_line(&format!("merge: {} 1/2", "a".repeat(64))).is_some());
}

#[test]
fn a_line_that_is_not_progress_maps_to_nothing() {
    let long_phase = format!("merge: {} 1/2", "a".repeat(65));
    for line in [
        "import: the source store is locked",
        "merge: unique conflict skipped: memories.id",
        "merge: knowledge 41/40",
        "merge: knowledge +1/40",
        "merge: Knowledge 1/40",
        "merge: knowledge 1/",
        "merge: knowledge",
        "knowledge 1/2",
        "",
        long_phase.as_str(),
    ] {
        assert_eq!(jobs_report::map_line(line), None, "{line}");
    }
    assert!(jobs_report::map_line("merge: knowledge 40/40").is_some());
}

#[test]
fn a_half_line_waits_for_its_end_and_an_over_cap_line_is_named() {
    let mut lines = Lines::default();
    assert_eq!(lines.push(b"merge: know"), Vec::new());
    assert_eq!(
        lines.push(b"ledge 1/2\r\nimport: x\n"),
        vec![
            Line::Text("merge: knowledge 1/2".to_string()),
            Line::Text("import: x".to_string()),
        ]
    );
    let mut over = vec![b'a'; MAX_LINE_BYTES + 1];
    over.push(b'\n');
    assert_eq!(lines.push(&over), vec![Line::OverCap]);
    let mut exact = vec![b'a'; MAX_LINE_BYTES];
    exact.push(b'\n');
    assert!(
        matches!(lines.push(&exact).as_slice(), [Line::Text(text)] if text.len() == MAX_LINE_BYTES)
    );
    assert_eq!(lines.push(b"tail"), Vec::new());
    assert_eq!(lines.finish(), Some(Line::Text("tail".to_string())));
    assert_eq!(lines.finish(), None);
}

#[test]
fn a_job_is_asked_for_with_the_bearer_and_reported_by_patch() {
    let (port, seen) = kernel(
        "202 Accepted",
        r#"{"id":"3f2c8a91-5b7e-4d0a-9c16-2e8f4b7a0d53"}"#,
    );
    let started = jobs_report::start(port, &external(BEARER), "import").expect("started");
    assert_eq!(started, job(port));
    let progress = Progress {
        phase: "knowledge".to_string(),
        done: 3,
        total: 9,
    };
    jobs_report::report(&started, &progress).expect("reported");
    let seen = requests(&seen);
    assert_eq!(seen.len(), 2);
    assert!(
        seen[0].starts_with("POST /jobs HTTP/1.1\r\n"),
        "{}",
        seen[0]
    );
    assert!(seen[0].contains(&format!("Authorization: Bearer {BEARER}\r\n")));
    assert_eq!(
        body_of(&seen[0]),
        json!({"kind": "import", "source": "shell"})
    );
    assert!(seen[1].starts_with(&format!("PATCH /jobs/{ID} HTTP/1.1\r\n")));
    assert_eq!(
        body_of(&seen[1]),
        json!({"phase": "knowledge", "done": 3, "total": 9})
    );
}

#[test]
fn a_refused_bearer_is_job_report_refused() {
    let (port, _) = kernel("401 Unauthorized", "");
    assert_eq!(
        jobs_report::start(port, &external(BEARER), "import"),
        Err(JobReportError::Refused)
    );
    assert_eq!(
        jobs_report::report(&job(port), &Progress::default()),
        Err(JobReportError::Refused)
    );
    assert_eq!(JobReportError::Refused.code(), "job_report_refused");
}

#[test]
fn an_id_outside_the_kernels_shape_is_refused() {
    let (port, _) = kernel("202 Accepted", r#"{"id":"x HTTP/1.1\r\nHost: elsewhere"}"#);
    assert_eq!(
        jobs_report::start(port, &external(BEARER), "import"),
        Err(JobReportError::Refused)
    );
}

#[test]
fn no_kernel_means_no_job_row() {
    assert_eq!(
        jobs_report::start(closed_port(), &external(BEARER), "import"),
        Err(JobReportError::Unreachable)
    );
    assert_eq!(
        import::open_job(closed_port(), Some(external(BEARER))),
        None
    );
    let (port, seen) = kernel(
        "202 Accepted",
        r#"{"id":"3f2c8a91-5b7e-4d0a-9c16-2e8f4b7a0d53"}"#,
    );
    assert_eq!(import::open_job(port, None), None);
    assert!(requests(&seen).is_empty());
    assert_eq!(
        import::open_job(port, Some(external(BEARER))),
        Some(job(port))
    );
}

#[test]
fn the_import_reports_its_progress_and_its_end() {
    let (port, seen) = kernel("200 OK", "{}");
    let outcome = import::run_sidecar(
        Path::new("/bin/sh"),
        &shell("echo 'merge: knowledge 1/2' >&2; echo 'merge: knowledge 2/2' >&2; echo '{}'"),
        Duration::from_secs(20),
        Some(job(port)),
    )
    .expect("ran");
    assert_eq!(outcome.state, "planned");
    assert_eq!(outcome.job.as_deref(), Some(ID));
    let seen = requests(&seen);
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert_eq!(
        body_of(&seen[0]),
        json!({"phase": "knowledge", "done": 1, "total": 2})
    );
    assert_eq!(
        body_of(&seen[1]),
        json!({"phase": "knowledge", "done": 2, "total": 2})
    );
    assert_eq!(
        body_of(&seen[2]),
        json!({"phase": "knowledge", "done": 2, "total": 2, "state": "completed"})
    );
}

#[test]
fn a_refused_import_fails_its_job_by_exit_code() {
    let (port, seen) = kernel("200 OK", "{}");
    let outcome = import::run_sidecar(
        Path::new("/bin/sh"),
        &shell("echo 'import: refused' >&2; exit 3"),
        Duration::from_secs(20),
        Some(job(port)),
    )
    .expect("ran");
    assert_eq!(outcome.state, "refused");
    let seen = requests(&seen);
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(
        body_of(&seen[0]),
        json!({"phase": "", "done": 0, "total": 0, "state": "failed", "error": "import_exit_3"})
    );
}

#[test]
fn the_stderr_tail_keeps_the_last_twelve_lines_oldest_first() {
    let outcome = import::run_sidecar(
        Path::new("/bin/sh"),
        &shell(
            "i=1; while [ $i -le 15 ]; do echo \"import: line $i\" >&2; i=$((i+1)); done; exit 3",
        ),
        Duration::from_secs(20),
        None,
    )
    .expect("ran");
    assert_eq!(outcome.state, "refused");
    assert_eq!(outcome.exit_code, Some(3));
    let expected: Vec<String> = (4..=15).map(|n| format!("import: line {n}")).collect();
    assert_eq!(outcome.stderr_tail, expected);
    assert_eq!(
        outcome.stderr_tail.last().map(String::as_str),
        Some("import: line 15")
    );
}

#[test]
fn a_refused_report_leaves_the_import_running() {
    let (port, seen) = kernel("401 Unauthorized", "");
    let outcome = import::run_sidecar(
        Path::new("/bin/sh"),
        &shell("echo 'merge: knowledge 1/2' >&2; echo '{\"verdict\":\"ok\"}'"),
        Duration::from_secs(20),
        Some(job(port)),
    )
    .expect("ran");
    assert_eq!(outcome.state, "planned");
    assert_eq!(outcome.exit_code, Some(0));
    assert_eq!(outcome.report, Some(json!({"verdict": "ok"})));
    assert_eq!(requests(&seen).len(), 2);
}

#[test]
fn an_import_past_its_deadline_cancels_its_job() {
    let (port, seen) = kernel("200 OK", "{}");
    let outcome = import::run_sidecar(
        Path::new("/bin/sh"),
        &shell("sleep 3"),
        Duration::from_secs(1),
        Some(job(port)),
    );
    assert_eq!(outcome.err().as_deref(), Some("import_timeout"));
    let seen = requests(&seen);
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(seen[0].starts_with(&format!("POST /jobs/{ID}/cancel HTTP/1.1\r\n")));
}

#[test]
fn the_folder_walk_progress_line_maps_like_the_merge_line() {
    assert_eq!(
        jobs_report::map_line(r#"{"phase":"ingest","done":64,"total":130}"#),
        Some(Progress {
            phase: "ingest".to_string(),
            done: 64,
            total: 130,
        })
    );
    for line in [
        r#"{"phase":"ingest","done":131,"total":130}"#,
        r#"{"phase":"Ingest","done":1,"total":2}"#,
        r#"{"phase":"ingest","done":-1,"total":2}"#,
        r#"{"phase":"ingest","done":1}"#,
        r#"{"phase":"ingest","done":1,"total":2} trailing"#,
        r#"{"files":3,"ingested":3}"#,
    ] {
        assert_eq!(jobs_report::map_line(line), None, "{line}");
    }
}

#[test]
fn the_folder_import_names_its_state_and_keeps_the_final_line() {
    let (port, seen) = kernel("200 OK", "{}");
    let mut command = std::process::Command::new("/bin/sh");
    command.args(shell(
        "echo '{\"phase\":\"walk\",\"done\":2,\"total\":2}' >&2; \
         echo '{\"phase\":\"ingest\",\"done\":2,\"total\":2}' >&2; \
         echo '{\"files\":2,\"ingested\":1,\"skipped\":0,\"failed\":0,\"refused\":[{\"path\":\"/r/a\",\"errno\":13}],\"refused_total\":1}'",
    ));
    let outcome = import::run_child(
        command,
        Duration::from_secs(20),
        Some(job(port)),
        "imported",
    )
    .expect("ran");
    assert_eq!(outcome.state, "imported");
    assert_eq!(
        outcome
            .report
            .as_ref()
            .map(|report| report["refused"].clone()),
        Some(json!([{"path": "/r/a", "errno": 13}]))
    );
    let seen = requests(&seen);
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert_eq!(
        body_of(&seen[2]),
        json!({"phase": "ingest", "done": 2, "total": 2, "state": "completed"})
    );
}

#[test]
fn a_report_past_its_bound_is_not_parsed() {
    let outcome = import::run_sidecar(
        Path::new("/bin/sh"),
        &shell(&format!(
            r#"printf '\"'; head -c {} /dev/zero | tr '\0' a; printf '\"\n'"#,
            import::MAX_REPORT_BYTES
        )),
        Duration::from_secs(20),
        None,
    )
    .expect("ran");
    assert_eq!(outcome.exit_code, Some(0));
    assert_eq!(outcome.report, None);
}

#[test]
fn copy_ends_the_store_build_holds_the_reporting_items_only() {
    let mut held = Vec::new();
    let mut direct_only = false;
    for line in include_str!("jobs_report.rs").lines() {
        if line == "#[cfg(not(feature = \"mas\"))]" {
            direct_only = true;
        } else if line.starts_with(|c: char| c.is_ascii_alphabetic()) {
            let item = line
                .trim_start_matches("pub(crate) ")
                .trim_start_matches("pub ");
            if !direct_only && !item.starts_with("use ") {
                held.push(
                    item.split(['(', '{', ':', ';'])
                        .next()
                        .unwrap_or(item)
                        .trim(),
                );
            }
            direct_only = false;
        }
    }
    assert_eq!(
        held,
        [
            "const MAX_PHASE_BYTES",
            "const REPORT_TIMEOUT",
            "const MAX_ANSWER_BYTES",
            "struct Progress",
            "enum JobReportError",
            "impl JobReportError",
            "struct Job",
            "fn is_phase",
            "fn send",
            "fn start",
            "fn report",
            "fn finish",
        ]
    );
}
