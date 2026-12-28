use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use crate::jobs::{
    self, Admit, Attempt, Decoder, Job, JobStream, JobStreamError, Streams, Ticket, Uptake,
};
use crate::lines::MAX_LINE_BYTES;
use crate::proof_pins::external;
use crate::sidecar::{OWN_PORTS, PORT};
use std::time::Duration;

const JOB: &str = r#"{"id":"3f2c8a91-5b7e-4d0a-9c16-2e8f4b7a0d53","kind":"reindex","state":"running","phase":"embed","done":3,"total":9,"message":"","source":"api","error":"","created_at":1,"updated_at":2,"finished_at":null}"#;
const STREAM_HEAD: &str =
    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";

pub(crate) type Seen = Arc<Mutex<Vec<String>>>;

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

pub(crate) fn kernel(head: &'static str, body: Vec<u8>) -> (u16, Seen) {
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
        jobs::follow_once(
            port,
            &external("shell-bearer"),
            ticket(),
            &mut |job| jobs_seen.push(job),
            &mut || {}
        ),
        attempt(JobStreamError::Unauthorized, false)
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
    let mut opened = 0;
    assert_eq!(
        jobs::follow_once(
            port,
            &external("shell-bearer"),
            ticket(),
            &mut |job| jobs_seen.push(job),
            &mut || opened += 1
        ),
        attempt(JobStreamError::Closed, true)
    );
    assert_eq!(jobs_seen, vec![job()]);
    assert_eq!(opened, 1);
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
    assert_eq!(
        jobs::follow_once(port, &external("b"), ticket(), &mut |_| {}, &mut || {}),
        attempt(JobStreamError::Refused, false)
    );
    assert_eq!(
        jobs::follow_once(
            closed_port(),
            &external("b"),
            ticket(),
            &mut |_| {},
            &mut || {}
        ),
        attempt(JobStreamError::Unreachable, false)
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

#[test]
fn a_job_that_ended_stays_ended_in_the_snapshot() {
    let stream = JobStream::default();
    let mut done = job();
    done.state = "completed".to_string();
    done.finished_at = Some(3);
    stream.keep(done.clone());
    stream.keep(job());
    assert_eq!(stream.list(), vec![done]);
}

static PINS: Streams = Streams::new();

fn ticket() -> Ticket {
    Ticket::now(&PINS)
}

#[test]
fn a_refused_token_shuts_the_job_stream_only_until_the_streams_start_anew() {
    static STREAMS: Streams = Streams::new();
    let state = JobStream::default();
    let refused = Ticket::now(&STREAMS);
    assert!(jobs::takes(&state, &refused));
    assert!(!jobs::takes(&state, &refused), "one stream at a time");
    jobs::release(&state, &refused, true);
    assert!(
        !jobs::takes(&state, &refused),
        "the same token is not sent again"
    );
    STREAMS.stop();
    let next = Ticket::now(&STREAMS);
    assert!(jobs::takes(&state, &next), "a new token has its turn");
    jobs::release(&state, &refused, false);
    assert!(
        !jobs::takes(&state, &next),
        "the ended stream frees only its own place"
    );
    jobs::release(&state, &next, false);
    assert!(jobs::takes(&state, &next));
}

#[test]
fn a_new_token_is_followed_when_the_kernel_takes_it_up() {
    static STREAMS: Streams = Streams::new();
    let ticket = Ticket::now(&STREAMS);
    let waited = |tries: usize, answers: &[bool]| {
        let (mut answers, mut waits) = (answers.iter(), Vec::new());
        let accepts = || answers.next().copied().unwrap_or(false);
        let uptake = jobs::taken_up(&ticket, tries, accepts, |pause| waits.push(pause));
        (uptake, secs(&waits))
    };
    let tries = jobs::TOKEN_TRIES;
    assert_eq!(waited(tries, &[true]), (Uptake::Accepted, vec![]));
    assert_eq!(
        waited(tries, &[false, false, true]),
        (Uptake::Accepted, vec![1, 1])
    );
    assert_eq!(waited(1, &[]), (Uptake::Refused, vec![]), "asked once");
    let (uptake, waits) = waited(tries, &[]);
    assert_eq!(
        uptake,
        Uptake::Refused,
        "a refusal is then said by the stream itself"
    );
    assert!(
        waits.iter().sum::<u64>() > 2 * 5,
        "the kernel looks every 5 s"
    );
    let stopped = jobs::taken_up(
        &ticket,
        tries,
        || {
            STREAMS.stop();
            false
        },
        |_| (),
    );
    assert_eq!(
        stopped,
        Uptake::Stopped,
        "a stop meanwhile brings its own streams"
    );
}

#[test]
fn the_streams_come_back_after_the_kernel_answered_for_the_new_token() {
    static STREAMS: Streams = Streams::new();
    let bearer = crate::proof_pins::external("new-token");
    let settled = |port: Option<u16>| {
        let (ticket, mut rejoined) = (Ticket::now(&STREAMS), 0);
        let uptake = jobs::settle_token(ticket, port, 1, Some(&bearer), || rejoined += 1);
        assert!(ticket.stopped(), "the streams of the old token have ended");
        (uptake, rejoined)
    };
    let (takes, _) = kernel("HTTP/1.1 200 OK\r\n\r\n", b"{}".to_vec());
    assert_eq!(settled(Some(takes)), (Uptake::Accepted, 1));
    let (refuses, _) = kernel("HTTP/1.1 401 Unauthorized\r\n\r\n", b"{}".to_vec());
    assert_eq!(settled(Some(refuses)), (Uptake::Refused, 1));
    assert_eq!(settled(Some(closed_port())), (Uptake::Absent, 1));
    assert_eq!(settled(None), (Uptake::Absent, 1));
}

fn attempt(end: JobStreamError, admitted: bool) -> Attempt {
    Attempt { end, admitted }
}

fn secs(waits: &[Duration]) -> Vec<u64> {
    waits.iter().map(Duration::as_secs).collect()
}

/// A stream that closes while the kernel still answers comes back after
/// 1, 2, 4 and 8 s, then every 10 s, and the wait starts again at 1 s after
/// the kernel admitted it.
#[test]
fn a_closed_job_stream_comes_back_with_a_bounded_backoff() {
    let mut ends = vec![
        attempt(JobStreamError::Closed, true),
        attempt(JobStreamError::Unreachable, false),
        attempt(JobStreamError::Unreachable, false),
        attempt(JobStreamError::Refused, false),
        attempt(JobStreamError::Unreachable, false),
        attempt(JobStreamError::Unreachable, false),
        attempt(JobStreamError::Closed, true),
        attempt(JobStreamError::Unauthorized, false),
    ]
    .into_iter();
    let mut waits = Vec::new();
    let end = jobs::follow_with_retry(
        &mut || ends.next().expect("an attempt"),
        &mut || Admit::Send,
        &mut || true,
        &mut |wait| waits.push(wait),
    );
    assert_eq!(end, JobStreamError::Unauthorized);
    assert_eq!(secs(&waits), [1, 2, 4, 8, 10, 10, 1]);
}

/// A refused bearer or a frame the decoder refuses stops at once: retrying
/// would repeat it.
#[test]
fn a_refused_bearer_or_a_bad_frame_is_not_retried() {
    for end in [
        JobStreamError::Unauthorized,
        JobStreamError::FrameTooLarge,
        JobStreamError::FrameInvalid,
    ] {
        let mut attempts = 0;
        let got = jobs::follow_with_retry(
            &mut || {
                attempts += 1;
                attempt(end, true)
            },
            &mut || Admit::Send,
            &mut || true,
            &mut |_| panic!("no retry after {end:?}"),
        );
        assert_eq!((got, attempts), (end, 1));
    }
}

/// While the kernel is silent (a restart), the stream keeps trying for up to
/// two minutes of silence, then stops and says so.
#[test]
fn a_silent_kernel_is_waited_for_two_minutes_then_the_stream_stops() {
    let mut waits = Vec::new();
    let end = jobs::follow_with_retry(
        &mut || attempt(JobStreamError::Unreachable, false),
        &mut || Admit::Send,
        &mut || false,
        &mut |wait| waits.push(wait),
    );
    assert_eq!(end, JobStreamError::Unreachable);
    let silent: Duration = waits.iter().sum();
    assert!(silent >= jobs::SILENT_LIMIT, "{silent:?}");
    assert!(silent < jobs::SILENT_LIMIT + jobs::RETRY_CAP, "{silent:?}");

    let mut answers = [false, false, false, true].into_iter().cycle();
    let mut tries = 0;
    let end = jobs::follow_with_retry(
        &mut || {
            tries += 1;
            if tries > 40 {
                attempt(JobStreamError::Unauthorized, false)
            } else {
                attempt(JobStreamError::Unreachable, false)
            }
        },
        &mut || Admit::Send,
        &mut || answers.next().expect("answer"),
        &mut |_| {},
    );
    assert_eq!(
        end,
        JobStreamError::Unauthorized,
        "a kernel that answers again resets the silence"
    );
}

#[test]
fn every_restart_outcome_reopens_the_job_stream() {
    let lib = include_str!("lib.rs");
    let import = include_str!("import.rs");
    let rerank_command = lib
        .split("async fn rerank_set_enabled(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("the rerank command");
    assert!(rerank_command.contains("rejoin_jobs("), "{rerank_command}");
    let restart = import
        .split("fn restart_kernel(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("restart_kernel");
    assert!(restart.contains("rejoin_jobs("), "{restart}");
}

fn listening() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let port = listener.local_addr().expect("addr").port();
    (listener, port)
}

fn accepted(listener: &TcpListener) -> Option<(TcpStream, String)> {
    let (mut stream, _) = listener.accept().ok()?;
    stream.set_nonblocking(false).expect("blocking");
    stream
        .set_read_timeout(Some(Duration::from_millis(500)))
        .expect("timeout");
    let mut buf = [0_u8; 4096];
    let read = stream.read(&mut buf).unwrap_or(0);
    let request = String::from_utf8_lossy(&buf[..read]).into_owned();
    Some((stream, request))
}

fn heard(listener: &TcpListener) -> Vec<String> {
    std::iter::from_fn(|| accepted(listener))
        .map(|(_, request)| request)
        .collect()
}

fn service_gate(streams: &'static Streams, agent: u32) -> jobs::Gate {
    let listener = Some(std::process::id());
    jobs::Gate::new(Ticket::now(streams), move |_| {
        crate::trust::ours("service", listener, Some(agent), None)
    })
}

/// The bearer goes only to the kernel the posture names: in the service
/// posture the listener must be the agent launchd lists under our label, in
/// the app posture the app's own child. An external kernel is the user's
/// own choice of kernel and token.
#[test]
fn a_listener_is_ours_only_when_its_pid_is_the_agents_or_the_childs() {
    use crate::trust::ours;
    assert!(ours("service", Some(543), Some(543), None));
    assert!(!ours("service", Some(967), Some(543), None));
    assert!(!ours("service", None, None, None));
    assert!(!ours("service", Some(543), None, Some(543)));
    assert!(ours("app", Some(700), None, Some(700)));
    assert!(!ours("app", Some(700), Some(700), None));
    assert!(!ours("app", Some(700), None, None));
    assert!(!ours("app", None, None, None));
    assert!(ours("external", None, None, None));
}

/// After "Stop using the background service" something else may hold the
/// port. A listener that is not the agent hears nothing from the job
/// stream: no connection, so no `Authorization` header. The stream waits
/// and asks again, then stops after its silence limit.
#[test]
fn a_listener_that_is_not_the_agent_hears_nothing_from_the_job_stream() {
    static OWN: Streams = Streams::new();
    let (listener, port) = listening();
    let gate = service_gate(&OWN, 4242);
    let follower = std::thread::spawn(move || {
        let mut asked = 0;
        let end = jobs::follow_with_retry(
            &mut || {
                jobs::follow_once(
                    port,
                    &external("shell-bearer"),
                    gate.ticket,
                    &mut |_| {},
                    &mut || {},
                )
            },
            &mut || {
                asked += 1;
                gate.admit(port)
            },
            &mut || true,
            &mut |_| {},
        );
        (end, asked)
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut requests = Vec::new();
    while !follower.is_finished() && requests.is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        requests = heard(&listener);
    }
    OWN.stop();
    let (end, asked) = follower.join().expect("join");
    requests.extend(heard(&listener));
    assert!(requests.is_empty(), "{requests:?}");
    assert_eq!(end, JobStreamError::Unreachable);
    assert!(asked > 5, "the check runs before every attempt, not once");
}

/// The same for the records mirror: neither its change stream nor its sync
/// reaches a listener that is not the agent.
#[test]
fn a_listener_that_is_not_the_agent_hears_nothing_from_the_mirror() {
    static OWN: Streams = Streams::new();
    let (listener, port) = listening();
    let gate = service_gate(&OWN, 4242);
    let (tx, rx) = std::sync::mpsc::channel();
    let poke = tx.clone();
    let acted = Arc::new(Mutex::new(0));
    let acts = acted.clone();
    let runner = std::thread::spawn(move || {
        crate::mirror::follow_while(
            move || {
                Some(crate::sidecar::Kernel {
                    port,
                    bearer: external("shell-bearer"),
                })
            },
            gate,
            tx,
            &rx,
            |_| {
                *acts.lock().expect("acts") += 1;
                None
            },
        );
    });
    std::thread::sleep(Duration::from_millis(1_500));
    OWN.stop();
    poke.send(crate::mirror::Nudge::Launch).ok();
    runner.join().expect("the runner ends after the stop");
    std::thread::sleep(Duration::from_millis(1_200));
    assert_eq!(*acted.lock().expect("acts"), 0);
    assert!(heard(&listener).is_empty());
}

/// The control: when the listener is ours the stream does reach it with the
/// bearer, and a stop (posture change, the app stopping its own kernel)
/// ends the open stream at once and sends nothing after it.
#[test]
fn a_stop_ends_an_open_stream_at_once_and_nothing_is_sent_after_it() {
    static OWN: Streams = Streams::new();
    let (listener, port) = listening();
    let gate = service_gate(&OWN, std::process::id());
    let follower = std::thread::spawn(move || {
        jobs::follow_with_retry(
            &mut || {
                jobs::follow_once(
                    port,
                    &external("shell-bearer"),
                    gate.ticket,
                    &mut |_| {},
                    &mut || {},
                )
            },
            &mut || gate.admit(port),
            &mut || true,
            &mut |_| {},
        )
    });
    // Held open until after the stop: a closed one is retried, and the retry
    // may already be waiting at the listener when the stop comes.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let (mut open, first) = loop {
        if let Some(connection) = accepted(&listener) {
            break connection;
        }
        assert!(std::time::Instant::now() < deadline, "no stream came");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(first.starts_with("GET /jobs/events "), "{first}");
    assert!(first.contains("Authorization: Bearer shell-bearer\r\n"));
    assert_eq!(OWN.open_count(), 1);
    let stopped_at = std::time::Instant::now();
    OWN.stop();
    while !follower.is_finished() && stopped_at.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(follower.is_finished(), "the stop left the stream open");
    assert_eq!(follower.join().expect("join"), JobStreamError::Stopped);
    assert_eq!(OWN.open_count(), 0);
    assert_eq!(open.read(&mut [0_u8; 64]).expect("ended"), 0);
    std::thread::sleep(Duration::from_millis(300));
    assert!(heard(&listener).is_empty());
}

/// Every posture change and every stop of the app's own kernel stops the
/// stream loops before it acts; they come back only from the ready path,
/// which a start (started, already running) now is too.
#[test]
fn every_posture_change_and_own_stop_stops_the_streams_first() {
    let lib = include_str!("lib.rs");
    for (command, act) in [
        ("async fn service_install(", "service::service_install("),
        ("async fn service_uninstall(", "service::service_uninstall("),
        ("async fn store_service_posture(", "service::posture_store("),
    ] {
        let body = lib
            .split(command)
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect(command);
        let stop = body.find("jobs::stop_streams();").expect(command);
        let act = body.find(act).expect(command);
        assert!(stop < act, "{command} stops the streams before it acts");
    }
    let sidecar = include_str!("sidecar.rs");
    let shutdown = sidecar
        .split("pub fn shutdown(state: &KernelState) -> ShutdownReport {")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("shutdown");
    assert!(
        shutdown
            .trim_start()
            .starts_with("crate::jobs::stop_streams();")
    );
    for state in ["ready", "started", "alreadyRunning"] {
        assert!(crate::opens_streams(state), "{state}");
    }
    assert!(!crate::opens_streams("starting"));
    assert!(!crate::opens_streams("refused"));
}
