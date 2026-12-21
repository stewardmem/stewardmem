use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use crate::jobs::{self, Decoder, Job, JobStream, JobStreamError};
use crate::lines::MAX_LINE_BYTES;
use crate::sidecar::{OWN_PORTS, PORT};

const JOB: &str = r#"{"id":"3f2c8a91-5b7e-4d0a-9c16-2e8f4b7a0d53","kind":"reindex","state":"running","phase":"embed","done":3,"total":9,"message":"","source":"api","error":"","created_at":1,"updated_at":2,"finished_at":null}"#;
const STREAM_HEAD: &str =
    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";

type Seen = Arc<Mutex<Vec<String>>>;

fn chunk(text: &str) -> Vec<u8> {
    format!("{:x}\r\n{text}\r\n", text.len()).into_bytes()
}

fn decode(decoder: &mut Decoder, bytes: &[u8]) -> Result<Vec<Job>, JobStreamError> {
    let mut jobs = Vec::new();
    decoder.feed(bytes, &mut |job| jobs.push(job))?;
    Ok(jobs)
}

fn job() -> Job {
    serde_json::from_str(JOB).expect("a job")
}

fn kernel(head: &'static str, body: Vec<u8>) -> (u16, Seen) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut raw = Vec::new();
            let mut buf = [0u8; 1024];
            while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).expect("read");
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
            }
            log.lock()
                .expect("log")
                .push(String::from_utf8_lossy(&raw).into_owned());
            stream.write_all(head.as_bytes()).expect("head");
            stream.write_all(&body).expect("body");
        }
    });
    (port, seen)
}

fn closed_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    listener.local_addr().expect("addr").port()
}

#[test]
fn a_job_event_decodes_to_its_job() {
    let mut bytes = chunk("event: pending\ndata: {}\n\n");
    bytes.extend(chunk(&format!(
        ": keep-alive\n\nevent: job\ndata: {JOB}\n\n"
    )));
    assert_eq!(decode(&mut Decoder::default(), &bytes), Ok(vec![job()]));
}

#[test]
fn a_half_frame_is_completed_by_the_next_read() {
    let bytes = chunk(&format!("event: job\ndata: {JOB}\n\n"));
    for cut in [1, 3, 10, bytes.len() / 2, bytes.len() - 3] {
        let mut decoder = Decoder::default();
        assert_eq!(
            decode(&mut decoder, &bytes[..cut]),
            Ok(Vec::new()),
            "cut at {cut}"
        );
        assert_eq!(
            decode(&mut decoder, &bytes[cut..]),
            Ok(vec![job()]),
            "cut at {cut}"
        );
    }
}

#[test]
fn an_event_split_across_chunks_is_one_event() {
    let text = format!("event: job\ndata: {JOB}\n\n");
    let (first, second) = text.split_at(20);
    let mut bytes = chunk(first);
    bytes.extend(chunk(second));
    assert_eq!(decode(&mut Decoder::default(), &bytes), Ok(vec![job()]));
}

#[test]
fn a_frame_over_the_cap_is_job_frame_too_large() {
    let one_line = format!("data: {}\n", "a".repeat(MAX_LINE_BYTES));
    assert_eq!(
        decode(&mut Decoder::default(), &chunk(&one_line)),
        Err(JobStreamError::FrameTooLarge)
    );
    let half = "a".repeat(MAX_LINE_BYTES / 2 + 1);
    let two_lines = format!("data: {half}\ndata: {half}\n\n");
    assert_eq!(
        decode(&mut Decoder::default(), &chunk(&two_lines)),
        Err(JobStreamError::FrameTooLarge)
    );
    let fits = format!("event: other\ndata: {}\n\n", "a".repeat(1000));
    assert_eq!(
        decode(&mut Decoder::default(), &chunk(&fits)),
        Ok(Vec::new())
    );
    assert_eq!(JobStreamError::FrameTooLarge.code(), "job_frame_too_large");
}

#[test]
fn a_job_event_that_is_not_a_job_is_refused() {
    assert_eq!(
        decode(
            &mut Decoder::default(),
            &chunk("event: job\ndata: {\"id\":1}\n\n")
        ),
        Err(JobStreamError::FrameInvalid)
    );
    assert_eq!(
        decode(&mut Decoder::default(), b"zz\r\n"),
        Err(JobStreamError::FrameInvalid)
    );
}

#[test]
fn a_revoked_bearer_and_the_last_chunk_end_the_stream() {
    assert_eq!(
        decode(
            &mut Decoder::default(),
            &chunk("event: revoked\ndata: {}\n\n")
        ),
        Err(JobStreamError::Unauthorized)
    );
    assert_eq!(
        decode(&mut Decoder::default(), b"0\r\n\r\n"),
        Err(JobStreamError::Closed)
    );
}

#[test]
fn a_job_before_the_end_still_reaches_the_sink() {
    let mut bytes = chunk(&format!("event: job\ndata: {JOB}\n\n"));
    bytes.extend(b"0\r\n\r\n");
    let mut jobs_seen = Vec::new();
    assert_eq!(
        Decoder::default().feed(&bytes, &mut |job| jobs_seen.push(job)),
        Err(JobStreamError::Closed)
    );
    assert_eq!(jobs_seen, vec![job()]);
}

#[test]
fn a_401_ends_the_reader_with_no_retry() {
    let (port, seen) = kernel(
        "HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n",
        Vec::new(),
    );
    let mut jobs_seen = Vec::new();
    assert_eq!(
        jobs::follow(port, "shell-bearer", |job| jobs_seen.push(job)),
        JobStreamError::Unauthorized
    );
    assert_eq!(seen.lock().expect("log").len(), 1);
    assert!(jobs_seen.is_empty());
    assert_eq!(
        JobStreamError::Unauthorized.code(),
        "job_stream_unauthorized"
    );
}

#[test]
fn the_reader_hands_each_job_to_its_sink_until_the_stream_ends() {
    let mut body = chunk("event: pending\ndata: {}\n\n");
    body.extend(chunk(&format!("event: job\ndata: {JOB}\n\n")));
    body.extend(b"0\r\n\r\n");
    let (port, seen) = kernel(STREAM_HEAD, body);
    let mut jobs_seen = Vec::new();
    assert_eq!(
        jobs::follow(port, "shell-bearer", |job| jobs_seen.push(job)),
        JobStreamError::Closed
    );
    assert_eq!(jobs_seen, vec![job()]);
    let request = seen.lock().expect("log")[0].clone();
    assert!(
        request.starts_with("GET /jobs/events HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(request.contains("Authorization: Bearer shell-bearer\r\n"));
}

#[test]
fn a_stream_that_is_not_chunked_is_refused() {
    let (port, _) = kernel(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n",
        b"event: job\n".to_vec(),
    );
    assert_eq!(jobs::follow(port, "b", |_| {}), JobStreamError::Refused);
    assert_eq!(
        jobs::follow(closed_port(), "b", |_| {}),
        JobStreamError::Unreachable
    );
}

#[test]
fn the_store_channel_never_dials_the_service_port() {
    assert_eq!(jobs::dial_port("mas", PORT), None);
    for port in OWN_PORTS {
        assert_eq!(jobs::dial_port("mas", port), Some(port));
    }
    assert_eq!(jobs::dial_port("direct", PORT), Some(PORT));
    assert_eq!(jobs::dial_port("direct", OWN_PORTS[0]), None);
}

#[test]
fn the_snapshot_keeps_the_newest_state_of_each_job_and_at_most_200() {
    let stream = JobStream::default();
    let mut first = job();
    stream.keep(first.clone());
    first.done = 4;
    stream.keep(first.clone());
    assert_eq!(stream.list(), vec![first.clone()]);
    for n in 0..250 {
        let mut other = job();
        other.id = format!("{n:08}-0000-4000-8000-000000000000");
        stream.keep(other);
    }
    let kept = stream.list();
    assert_eq!(kept.len(), 200);
    assert!(kept.iter().all(|job| job.id != first.id));
    assert_eq!(kept[0].id, "00000249-0000-4000-8000-000000000000");
}
