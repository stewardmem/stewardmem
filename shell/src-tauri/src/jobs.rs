use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::lines::{Line, Lines, MAX_LINE_BYTES};
use crate::proof::Bearer;
use crate::sidecar::{self, APP_ORIGIN, OWN_PORTS, PORT};

const CONNECT_TIMEOUT: Duration = Duration::from_millis(sidecar::PROBE_TIMEOUT_MS);
const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_SIZE_LINE_BYTES: usize = 32;
const MAX_JOBS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub id: String,
    pub kind: String,
    pub state: String,
    pub phase: String,
    pub done: u64,
    pub total: u64,
    pub message: String,
    pub source: String,
    pub error: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub finished_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStreamError {
    FrameTooLarge,
    FrameInvalid,
    Unauthorized,
    Unreachable,
    Refused,
    Closed,
    Stopped,
}

impl JobStreamError {
    pub fn code(self) -> &'static str {
        match self {
            Self::FrameTooLarge => "job_frame_too_large",
            Self::FrameInvalid => "job_frame_invalid",
            Self::Unauthorized => "job_stream_unauthorized",
            Self::Unreachable => "job_stream_unreachable",
            Self::Refused => "job_stream_refused",
            Self::Closed => "job_stream_closed",
            Self::Stopped => "job_stream_stopped",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobEvent {
    Open,
    Job { job: Job },
    Ended { code: &'static str },
}

pub fn dial_port(channel: &str, active: u16) -> Option<u16> {
    let own = if channel == "mas" {
        OWN_PORTS.contains(&active)
    } else {
        active == PORT
    };
    own.then_some(active)
}

enum Chunk {
    Size(Vec<u8>),
    Data(usize),
    Gap(usize),
}

pub struct Decoder {
    chunk: Chunk,
    lines: Lines,
    event: String,
    data: String,
}

impl Default for Decoder {
    fn default() -> Self {
        Self {
            chunk: Chunk::Size(Vec::new()),
            lines: Lines::default(),
            event: String::new(),
            data: String::new(),
        }
    }
}

impl Decoder {
    pub fn feed(&mut self, bytes: &[u8], sink: &mut impl FnMut(Job)) -> Result<(), JobStreamError> {
        self.frames(bytes, &mut |event, data| {
            if event == "job" {
                let job = serde_json::from_str(data).map_err(|_| JobStreamError::FrameInvalid)?;
                sink(job);
            }
            Ok(())
        })
    }

    pub fn frames(
        &mut self,
        bytes: &[u8],
        sink: &mut impl FnMut(&str, &str) -> Result<(), JobStreamError>,
    ) -> Result<(), JobStreamError> {
        let mut at = 0;
        while at < bytes.len() {
            match &mut self.chunk {
                Chunk::Size(line) => {
                    let byte = bytes[at];
                    at += 1;
                    if byte != b'\n' {
                        if line.len() == MAX_SIZE_LINE_BYTES {
                            return Err(JobStreamError::FrameInvalid);
                        }
                        line.push(byte);
                        continue;
                    }
                    match chunk_size(line)? {
                        0 => return Err(JobStreamError::Closed),
                        size => self.chunk = Chunk::Data(size),
                    }
                }
                Chunk::Data(left) => {
                    let take = (*left).min(bytes.len() - at);
                    *left -= take;
                    if *left == 0 {
                        self.chunk = Chunk::Gap(2);
                    }
                    for line in self.lines.push(&bytes[at..at + take]) {
                        if let Some((event, data)) = self.line(line)? {
                            sink(&event, &data)?;
                        }
                    }
                    at += take;
                }
                Chunk::Gap(left) => {
                    let want = if *left == 2 { b'\r' } else { b'\n' };
                    if bytes[at] != want {
                        return Err(JobStreamError::FrameInvalid);
                    }
                    at += 1;
                    *left -= 1;
                    if *left == 0 {
                        self.chunk = Chunk::Size(Vec::new());
                    }
                }
            }
        }
        Ok(())
    }

    fn line(&mut self, line: Line) -> Result<Option<(String, String)>, JobStreamError> {
        let Line::Text(text) = line else {
            return Err(JobStreamError::FrameTooLarge);
        };
        if text.is_empty() {
            let data = std::mem::take(&mut self.data);
            return match std::mem::take(&mut self.event) {
                event if event == "revoked" => Err(JobStreamError::Unauthorized),
                event => Ok(Some((event, data))),
            };
        }
        if let Some(name) = text.strip_prefix("event:") {
            self.event = name.trim_start().to_string();
        } else if let Some(value) = text.strip_prefix("data:") {
            let value = value.strip_prefix(' ').unwrap_or(value);
            if self.data.len() + value.len() + 1 > MAX_LINE_BYTES {
                return Err(JobStreamError::FrameTooLarge);
            }
            if !self.data.is_empty() {
                self.data.push('\n');
            }
            self.data.push_str(value);
        }
        Ok(None)
    }
}

fn chunk_size(line: &[u8]) -> Result<usize, JobStreamError> {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let digits = line.split(|b| *b == b';').next().unwrap_or_default();
    std::str::from_utf8(digits)
        .ok()
        .filter(|digits| (1..=16).contains(&digits.len()))
        .and_then(|digits| usize::from_str_radix(digits, 16).ok())
        .ok_or(JobStreamError::FrameInvalid)
}

struct Open {
    epoch: u64,
    next: u64,
    streams: Vec<(u64, TcpStream)>,
}

pub struct Streams {
    open: Mutex<Open>,
}

impl Streams {
    pub const fn new() -> Self {
        Streams {
            open: Mutex::new(Open {
                epoch: 0,
                next: 0,
                streams: Vec::new(),
            }),
        }
    }

    fn held(&self) -> MutexGuard<'_, Open> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn stop(&self) {
        let mut held = self.held();
        held.epoch += 1;
        for (_, stream) in held.streams.drain(..) {
            stream.shutdown(Shutdown::Both).ok();
        }
    }

    pub fn open_count(&self) -> usize {
        self.held().streams.len()
    }

    fn register(&self, epoch: u64, stream: &TcpStream) -> Option<Registered<'_>> {
        let mut held = self.held();
        if held.epoch != epoch {
            return None;
        }
        let clone = stream.try_clone().ok()?;
        held.next += 1;
        let id = held.next;
        held.streams.push((id, clone));
        Some(Registered { streams: self, id })
    }
}

impl Default for Streams {
    fn default() -> Self {
        Self::new()
    }
}

struct Registered<'a> {
    streams: &'a Streams,
    id: u64,
}

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        self.streams.held().streams.retain(|(id, _)| *id != self.id);
    }
}

pub static STREAMS: Streams = Streams::new();

pub fn stop_streams() {
    STREAMS.stop();
}

#[derive(Clone, Copy)]
pub struct Ticket {
    streams: &'static Streams,
    epoch: u64,
}

impl Ticket {
    pub fn now(streams: &'static Streams) -> Self {
        Ticket {
            streams,
            epoch: streams.held().epoch,
        }
    }

    pub fn stopped(&self) -> bool {
        self.streams.held().epoch != self.epoch
    }

    pub fn same(&self, other: &Ticket) -> bool {
        std::ptr::eq(self.streams, other.streams) && self.epoch == other.epoch
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admit {
    Send,
    Wait,
    Stop,
}

pub type Answers = Arc<dyn Fn(u16) -> bool + Send + Sync>;

#[derive(Clone)]
pub struct Gate {
    pub ticket: Ticket,
    answers: Answers,
}

impl Gate {
    pub fn new(ticket: Ticket, answers: impl Fn(u16) -> bool + Send + Sync + 'static) -> Self {
        Gate {
            ticket,
            answers: Arc::new(answers),
        }
    }

    pub fn admit(&self, port: u16) -> Admit {
        if self.ticket.stopped() {
            Admit::Stop
        } else if (self.answers)(port) {
            Admit::Send
        } else {
            Admit::Wait
        }
    }
}

pub const RETRY_FIRST: Duration = Duration::from_secs(1);
pub const RETRY_CAP: Duration = Duration::from_secs(10);
pub const SILENT_LIMIT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attempt {
    pub end: JobStreamError,
    pub admitted: bool,
}

pub fn follow_with_retry(
    attempt: &mut dyn FnMut() -> Attempt,
    admit: &mut dyn FnMut() -> Admit,
    healthy: &mut dyn FnMut() -> bool,
    sleep: &mut dyn FnMut(Duration),
) -> JobStreamError {
    let mut wait = RETRY_FIRST;
    let mut silent = Duration::ZERO;
    loop {
        let gate = admit();
        let Attempt { end, admitted } = match gate {
            Admit::Stop => return JobStreamError::Stopped,
            Admit::Wait => Attempt {
                end: JobStreamError::Unreachable,
                admitted: false,
            },
            Admit::Send => attempt(),
        };
        if end == JobStreamError::Stopped {
            return end;
        }
        if matches!(
            end,
            JobStreamError::Unauthorized
                | JobStreamError::FrameTooLarge
                | JobStreamError::FrameInvalid
        ) {
            return end;
        }
        if admitted {
            wait = RETRY_FIRST;
        }
        if gate == Admit::Send && healthy() {
            silent = Duration::ZERO;
        } else if silent >= SILENT_LIMIT {
            return end;
        } else {
            silent += wait;
        }
        sleep(wait);
        wait = (wait * 2).min(RETRY_CAP);
    }
}

pub fn follow_once(
    port: u16,
    bearer: &Bearer,
    ticket: Ticket,
    sink: &mut dyn FnMut(Job),
    opened: &mut dyn FnMut(),
) -> Attempt {
    let mut decoder = Decoder::default();
    let mut admitted = false;
    let end = follow_path(port, bearer, "/jobs/events", ticket, |bytes| {
        if !admitted {
            admitted = true;
            opened();
        }
        decoder.feed(bytes, &mut |job| sink(job))
    });
    Attempt { end, admitted }
}

pub fn follow_path(
    port: u16,
    bearer: &Bearer,
    path: &str,
    ticket: Ticket,
    mut feed: impl FnMut(&[u8]) -> Result<(), JobStreamError>,
) -> JobStreamError {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) else {
        return JobStreamError::Unreachable;
    };
    let Some(_registered) = ticket.streams.register(ticket.epoch, &stream) else {
        return JobStreamError::Stopped;
    };
    let Some(shown) = bearer.shown_on(&mut stream, port, CONNECT_TIMEOUT) else {
        return JobStreamError::Unreachable;
    };
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {APP_ORIGIN}\r\nAuthorization: Bearer {shown}\r\nAccept: text/event-stream\r\n\r\n"
    );
    if stream.set_write_timeout(Some(CONNECT_TIMEOUT)).is_err()
        || stream.write_all(request.as_bytes()).is_err()
    {
        return JobStreamError::Unreachable;
    }
    let Some((head, mut pending)) = read_head(&mut stream) else {
        return JobStreamError::Closed;
    };
    if let Err(end) = admitted(&head) {
        return end;
    }
    let mut buf = [0u8; 8192];
    loop {
        if let Err(end) = feed(&pending) {
            return end;
        }
        pending = match stream.read(&mut buf) {
            Ok(0) | Err(_) => return JobStreamError::Closed,
            Ok(n) => buf[..n].to_vec(),
        };
    }
}

fn read_head(stream: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = raw.split_off(end + 4);
            return Some((String::from_utf8_lossy(&raw).into_owned(), rest));
        }
        if raw.len() > MAX_HEAD_BYTES {
            return None;
        }
        let n = stream.read(&mut buf).ok().filter(|n| *n > 0)?;
        raw.extend_from_slice(&buf[..n]);
    }
}

fn admitted(head: &str) -> Result<(), JobStreamError> {
    match sidecar::response_status(head) {
        Some(401 | 403) => return Err(JobStreamError::Unauthorized),
        Some(200) => {}
        _ => return Err(JobStreamError::Refused),
    }
    let chunked = head.split("\r\n").any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.trim().eq_ignore_ascii_case("transfer-encoding")
                && value.trim().eq_ignore_ascii_case("chunked")
        })
    });
    if chunked {
        Ok(())
    } else {
        Err(JobStreamError::Refused)
    }
}

#[derive(Default)]
pub struct JobStream {
    jobs: Mutex<Vec<Job>>,
    running: Mutex<Option<u64>>,
}

impl JobStream {
    pub fn keep(&self, job: Job) {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        if jobs
            .iter()
            .any(|kept| kept.id == job.id && kept.finished_at.is_some())
        {
            return;
        }
        jobs.retain(|kept| kept.id != job.id);
        jobs.insert(0, job);
        jobs.truncate(MAX_JOBS);
    }

    pub fn list(&self) -> Vec<Job> {
        self.jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

fn emitted(app: &AppHandle, event: JobEvent) {
    if let Err(error) = app.emit("job", event) {
        eprintln!("job_emit_failed: {error}");
    }
}

pub(crate) fn takes(state: &JobStream, ticket: &Ticket) -> bool {
    let mut running = state.running.lock().unwrap_or_else(PoisonError::into_inner);
    running.replace(ticket.epoch) != Some(ticket.epoch)
}

pub(crate) fn release(state: &JobStream, ticket: &Ticket, refused: bool) {
    let mut running = state.running.lock().unwrap_or_else(PoisonError::into_inner);
    if *running == Some(ticket.epoch) && !refused {
        *running = None;
    }
}

pub(crate) const TOKEN_TRIES: usize = 12;
const TOKEN_PAUSE: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Uptake {
    Accepted,
    Refused,
    Absent,
    Stopped,
}

pub(crate) fn taken_up(
    ticket: &Ticket,
    tries: usize,
    mut accepts: impl FnMut() -> bool,
    mut pause: impl FnMut(Duration),
) -> Uptake {
    for tried in 0..tries {
        if tried > 0 {
            pause(TOKEN_PAUSE);
        }
        let accepted = !ticket.stopped() && accepts();
        if ticket.stopped() {
            return Uptake::Stopped;
        }
        if accepted {
            return Uptake::Accepted;
        }
    }
    Uptake::Refused
}

pub(crate) fn settle_token(
    ticket: Ticket,
    port: Option<u16>,
    tries: usize,
    bearer: Option<&Bearer>,
    rejoin: impl FnOnce(),
) -> Uptake {
    let timeout = Duration::from_millis(sidecar::PROBE_TIMEOUT_MS);
    let uptake = match port {
        Some(port) if sidecar::probe(port, timeout) != sidecar::ProbeOutcome::NotRunning => {
            let accepts = || sidecar::kernel_accepts_bearer(port, timeout, bearer);
            taken_up(&ticket, tries, accepts, std::thread::sleep)
        }
        _ => Uptake::Absent,
    };
    if uptake != Uptake::Stopped {
        ticket.streams.stop();
        rejoin();
    }
    uptake
}

#[cfg(not(feature = "mas"))]
pub(crate) fn follow_new_token(channel: &str, rejoin: impl FnOnce() + Send + 'static) {
    let ticket = Ticket::now(&STREAMS);
    let port = dial_port(channel, sidecar::active_port());
    std::thread::spawn(move || {
        let bearer = sidecar::own_bearer();
        settle_token(ticket, port, TOKEN_TRIES, bearer.as_ref(), rejoin)
    });
}

pub fn ensure(app: &AppHandle, channel: &str) {
    let state = app.state::<JobStream>();
    let ticket = Ticket::now(&STREAMS);
    if !takes(&state, &ticket) {
        return;
    }
    let port = dial_port(channel, sidecar::active_port());
    let (Some(port), Some(bearer)) = (port, sidecar::own_bearer()) else {
        release(&state, &ticket, false);
        return;
    };
    let app = app.clone();
    let trusted = app.clone();
    let gate = Gate::new(ticket, move |port| crate::trust::answers(&trusted, port));
    let kernel = sidecar::Kernel { port, bearer };
    std::thread::spawn(move || {
        let probe_timeout = Duration::from_millis(sidecar::PROBE_TIMEOUT_MS);
        let end = follow_with_retry(
            &mut || {
                follow_once(
                    port,
                    &kernel.bearer,
                    ticket,
                    &mut |job| {
                        app.state::<JobStream>().keep(job.clone());
                        emitted(&app, JobEvent::Job { job: job.clone() });
                        crate::activity::moved(&app, job);
                    },
                    &mut || {
                        emitted(&app, JobEvent::Open);
                        crate::activity::opened(&app, kernel.clone(), gate.clone());
                        crate::surface::follow(&app, "ready");
                    },
                )
            },
            &mut || gate.admit(port),
            &mut || {
                matches!(
                    sidecar::probe(port, probe_timeout),
                    sidecar::ProbeOutcome::Probe(_)
                )
            },
            &mut std::thread::sleep,
        );
        let state = app.state::<JobStream>();
        release(&state, &ticket, end == JobStreamError::Unauthorized);
        if end == JobStreamError::Stopped {
            return;
        }
        emitted(&app, JobEvent::Ended { code: end.code() });
    });
}

#[tauri::command]
pub fn jobs_snapshot(state: tauri::State<'_, JobStream>) -> Vec<Job> {
    state.list()
}
