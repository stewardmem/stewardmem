use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use brain_shell_native::NativeError;
use serde::Serialize;
use serde_json::json;
use tauri::{AppHandle, Manager};

use crate::capabilities::{self, PlatformCapabilities};
use crate::deep_link::is_uuid;
use crate::jobs::{Admit, Gate, Job, JobStream, SILENT_LIMIT};
use crate::jobs_report::is_phase;
use crate::resident::{self, MAIN};
use crate::sidecar::Kernel;

pub const OFF: &str = "live_activities_off";
const KINDS: [&str; 3] = ["coding", "import", "reindex"];
const WAITING: &str = "waiting_approval";
const ENDINGS: [&str; 2] = ["completed", "failed"];
const UPDATE_EVERY: Duration = Duration::from_secs(1);
pub const ASK_TIMEOUT: Duration = Duration::from_secs(2);
pub const LOOK_EVERY: Duration = Duration::from_secs(15);
pub const RENEW_AFTER: Duration = Duration::from_secs(70);
pub const STALE_AFTER: Duration = Duration::from_secs(90);
const MAX_JOB_BYTES: usize = 16 * 1024;
const UNKNOWN: &str = "job_state_unknown";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Content {
    pub phase: String,
    pub done: u64,
    pub total: u64,
    pub waiting: bool,
}

impl Content {
    pub fn of(job: &Job) -> Self {
        let phase = if ENDINGS.contains(&job.state.as_str()) {
            job.state.as_str()
        } else if is_phase(&job.phase) && !ENDINGS.contains(&job.phase.as_str()) {
            resident::known_phase(&job.phase)
        } else {
            ""
        };
        Self {
            phase: phase.to_string(),
            done: job.done,
            total: job.total,
            waiting: job.state == WAITING,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activity {
    job: String,
    content: Content,
    sent: Instant,
}

impl Activity {
    pub fn of(job: &Job, sent: Instant) -> Self {
        Self {
            job: job.id.clone(),
            content: Content::of(job),
            sent,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allowed(bool);

impl Allowed {
    pub fn by(capabilities: &PlatformCapabilities) -> Self {
        Self(capabilities.live_activities)
    }

    pub fn after_refusal<'a>(&mut self, code: &'a str) -> Option<&'a str> {
        if code != OFF {
            return Some(code);
        }
        self.0 = false;
        None
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Jobs<'a> {
    pub list: &'a [Job],
    pub allowed: Allowed,
    pub now: Instant,
    pub heard: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Completed,
    Failed,
    Cancelled,
    JobGone,
}

impl Reason {
    pub fn linger(self) -> Duration {
        match self {
            Self::Completed => Duration::from_secs(15 * 60),
            Self::Failed => Duration::from_secs(30 * 60),
            Self::Cancelled | Self::JobGone => Duration::ZERO,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action<'a> {
    Start(&'a Job),
    Update(&'a Job),
    Alert(&'a Job),
    End(Reason),
    Nothing,
}

fn may_show(job: &Job) -> bool {
    KINDS.contains(&job.kind.as_str()) && ended(&job.state).is_none() && is_uuid(&job.id)
}

fn newest<'a>(jobs: impl Iterator<Item = &'a Job>) -> Option<&'a Job> {
    jobs.max_by_key(|job| job.created_at)
}

fn ended(state: &str) -> Option<Reason> {
    match state {
        "queued" | "running" | WAITING => None,
        "completed" => Some(Reason::Completed),
        "failed" => Some(Reason::Failed),
        "cancelled" => Some(Reason::Cancelled),
        _ => Some(Reason::JobGone),
    }
}

pub fn activity_policy<'a>(
    snapshot: &Jobs<'a>,
    previous: Option<&Activity>,
    visible_window: bool,
) -> Action<'a> {
    let Some(shown) = previous else {
        let running = snapshot.list.iter().filter(|job| job.state != WAITING);
        return newest(running.filter(|job| may_show(job)))
            .filter(|_| snapshot.allowed.0 && visible_window)
            .map_or(Action::Nothing, Action::Start);
    };
    let Some(job) = snapshot.list.iter().find(|job| job.id == shown.job) else {
        return Action::End(Reason::JobGone);
    };
    if let Some(reason) = ended(&job.state) {
        return Action::End(reason);
    }
    let content = Content::of(job);
    if content.waiting && !shown.content.waiting {
        return Action::Alert(job);
    }
    let age = snapshot.now.duration_since(shown.sent);
    let moved = content != shown.content && age >= UPDATE_EVERY;
    if moved || (snapshot.heard > shown.sent && age >= RENEW_AFTER) {
        return Action::Update(job);
    }
    Action::Nothing
}

pub trait LiveSurface {
    fn list(&self) -> Result<Vec<String>, NativeError>;
    fn start(&self, job: &Job) -> Result<(), NativeError>;
    fn update(&self, job: &Job, alert: bool) -> Result<(), NativeError>;
    fn end(&self, id: &str, last: &Content, linger: Duration) -> Result<(), NativeError>;
    fn end_all(&self) -> Result<(), NativeError>;
}

struct MenuBar;

impl LiveSurface for MenuBar {
    fn list(&self) -> Result<Vec<String>, NativeError> {
        brain_shell_native::activity_list()
    }

    fn start(&self, job: &Job) -> Result<(), NativeError> {
        let content = json!(Content::of(job));
        brain_shell_native::activity_start(&job.id, &job.kind, content, STALE_AFTER)
    }

    fn update(&self, job: &Job, alert: bool) -> Result<(), NativeError> {
        let content = json!(Content::of(job));
        brain_shell_native::activity_update(&job.id, content, STALE_AFTER, alert)
    }

    fn end(&self, id: &str, last: &Content, linger: Duration) -> Result<(), NativeError> {
        brain_shell_native::activity_end(id, json!(last), linger)
    }

    fn end_all(&self) -> Result<(), NativeError> {
        brain_shell_native::activity_end_all()
    }
}

pub type Ask = Box<dyn Fn(&str) -> Result<Option<Job>, &'static str> + Send>;

pub enum Nudge {
    Open(Ask),
    Job(Job),
    Words,
}

pub fn ask_kernel(kernel: &Kernel, gate: &Gate, id: &str) -> Result<Option<Job>, &'static str> {
    if !is_uuid(id) || gate.admit(kernel.port) != Admit::Send {
        return Err(UNKNOWN);
    }
    let line = format!("GET /jobs/{id}");
    let answer = kernel
        .exchange(ASK_TIMEOUT, &line, None, MAX_JOB_BYTES)
        .ok_or(UNKNOWN)?;
    match answer.status {
        200 => serde_json::from_str(&answer.body)
            .map(Some)
            .map_err(|_| UNKNOWN),
        404 => Ok(None),
        _ => Err(UNKNOWN),
    }
}

fn heard(told: Result<(), NativeError>) {
    if let Err(NativeError { code, message }) = told {
        eprintln!("brain-shell: the menu bar did not take the job: {code}: {message}");
    }
}

pub struct Live<S> {
    surface: S,
    allowed: Allowed,
    leaving: &'static AtomicBool,
    ask: Option<Ask>,
    jobs: JobStream,
    shown: Option<Activity>,
    heard: Instant,
    settled: bool,
}

impl<S: LiveSurface> Live<S> {
    pub fn new(surface: S, allowed: Allowed, leaving: &'static AtomicBool) -> Self {
        Self {
            surface,
            allowed,
            leaving,
            ask: None,
            jobs: JobStream::default(),
            shown: None,
            heard: Instant::now(),
            settled: false,
        }
    }

    pub fn carried(&self) -> Option<Job> {
        let jobs = self.jobs.list();
        let Some(shown) = &self.shown else {
            return newest(jobs.iter().filter(|job| may_show(job))).cloned();
        };
        jobs.into_iter().find(|job| job.id == shown.job)
    }

    pub fn badge(&self) -> usize {
        if self.allowed.0 {
            return 0;
        }
        self.jobs.list().iter().filter(|job| may_show(job)).count()
    }

    fn told(&mut self, id: &str, now: Instant) -> Result<Option<Job>, &'static str> {
        let Some(ask) = &self.ask else {
            return Err(UNKNOWN);
        };
        let told = ask(id)?;
        self.heard = now;
        Ok(told)
    }

    fn forget(&mut self, id: &str) {
        let left = std::mem::take(&mut self.jobs).list();
        for job in left.into_iter().rev().filter(|job| job.id != id) {
            self.jobs.keep(job);
        }
    }

    pub fn hear(&mut self, nudge: Nudge, now: Instant) {
        let ask = match nudge {
            Nudge::Job(job) => {
                let id = job.id.clone();
                self.jobs.keep(job);
                if self.carried().is_some_and(|job| job.id == id) {
                    self.heard = now;
                }
                return;
            }
            Nudge::Open(ask) => ask,
            Nudge::Words => return,
        };
        self.ask = Some(ask);
        let known = self
            .carried()
            .and_then(|job| self.told(&job.id, now).unwrap_or(Some(job)));
        self.jobs = JobStream::default();
        if let Some(job) = known {
            self.jobs.keep(job);
        }
    }

    pub fn wait(&self) -> Option<Duration> {
        let job = self.carried()?;
        let behind = self
            .shown
            .as_ref()
            .is_some_and(|shown| Content::of(&job) != shown.content);
        Some(if behind { UPDATE_EVERY } else { LOOK_EVERY })
    }

    fn look(&mut self, now: Instant) {
        let quiet = now.duration_since(self.heard);
        let Some(job) = self.carried().filter(|_| quiet >= RENEW_AFTER) else {
            return;
        };
        match self.told(&job.id, now) {
            Ok(Some(job)) => self.jobs.keep(job),
            Ok(None) => self.forget(&job.id),
            Err(_) if quiet >= SILENT_LIMIT => self.jobs = JobStream::default(),
            Err(_) => {}
        }
    }

    pub fn step(&mut self, now: Instant, visible: impl Fn() -> bool) {
        self.look(now);
        while !self.leaving.load(Ordering::SeqCst) && self.act(now, &visible) {}
    }

    fn act(&mut self, now: Instant, visible: &impl Fn() -> bool) -> bool {
        if self.allowed.0 && !self.settled {
            self.settle(now);
        }
        let list = self.jobs.list();
        let snapshot = Jobs {
            list: &list,
            allowed: self.allowed,
            now,
            heard: self.heard,
        };
        let visible = self.settled && self.shown.is_none() && visible();
        let action = activity_policy(&snapshot, self.shown.as_ref(), visible);
        match action {
            Action::Nothing => return false,
            Action::Start(job) => {
                heard(self.surface.end_all());
                if let Err(NativeError { code, message }) = self.surface.start(job)
                    && let Some(code) = self.allowed.after_refusal(&code)
                {
                    eprintln!("brain-shell: the menu bar did not take the job: {code}: {message}");
                }
                self.shown = self.allowed.0.then(|| Activity::of(job, now));
            }
            Action::Update(job) | Action::Alert(job) => {
                let alert = matches!(action, Action::Alert(_));
                heard(self.surface.update(job, alert));
                self.shown = Some(Activity::of(job, now));
            }
            Action::End(reason) => {
                let last = self.carried().map(|job| Content::of(&job));
                let Some(shown) = self.shown.take() else {
                    return false;
                };
                let last = last.unwrap_or(shown.content);
                heard(self.surface.end(&shown.job, &last, reason.linger()));
            }
        }
        true
    }

    fn settle(&mut self, now: Instant) {
        let Some(ask) = &self.ask else {
            return;
        };
        let held = match self.surface.list() {
            Ok(held) => held,
            Err(error) => return heard(Err(error)),
        };
        self.settled = true;
        for id in held {
            match ask(&id) {
                Ok(Some(job)) if self.shown.is_none() && ended(&job.state).is_none() => {
                    heard(self.surface.update(&job, false));
                    self.shown = Some(Activity::of(&job, now));
                    self.heard = now;
                    self.jobs.keep(job);
                }
                Ok(told) => {
                    let last = told.map_or_else(Content::default, |job| Content::of(&job));
                    heard(self.surface.end(&id, &last, Duration::ZERO));
                }
                Err(_) => self.settled = false,
            }
        }
    }
}

pub fn quit(surface: &impl LiveSurface, leaving: &AtomicBool) {
    leaving.store(true, Ordering::SeqCst);
    heard(surface.end_all());
}

static LEAVING: AtomicBool = AtomicBool::new(false);
static NUDGES: OnceLock<Sender<Nudge>> = OnceLock::new();

pub fn leave() {
    if brain_shell_native::capabilities().is_ok_and(|kit| !kit.needs_macos_27_3) {
        quit(&MenuBar, &LEAVING);
    }
}

fn window_is_visible(app: &AppHandle) -> bool {
    app.get_webview_window(MAIN)
        .is_some_and(|window| window.is_visible().unwrap_or(false))
}

fn follow(app: &AppHandle, nudges: &Receiver<Nudge>) {
    let able = capabilities::read_platform_capabilities(crate::channel(), None);
    let mut live = Live::new(MenuBar, Allowed::by(&able), &LEAVING);
    let (mut line, mut badge) = (resident::job_line(None, resident::ENGLISH), 0);
    loop {
        let nudge = live.wait().map_or_else(
            || nudges.recv().map_err(RecvTimeoutError::from),
            |wait| nudges.recv_timeout(wait),
        );
        match nudge {
            Ok(nudge) => live.hear(nudge, Instant::now()),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        live.step(Instant::now(), || window_is_visible(app));
        let said = resident::job_line(live.carried().as_ref(), resident::language());
        let told = std::mem::replace(&mut line, said);
        if told != line {
            resident::refresh_job(app, &line);
        }
        if std::mem::replace(&mut badge, live.badge()) != badge {
            heard(brain_shell_native::dock_badge(badge));
        }
    }
}

fn nudge(app: &AppHandle, news: Nudge) {
    let nudges = NUDGES.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        let app = app.clone();
        std::thread::spawn(move || follow(&app, &rx));
        tx
    });
    if nudges.send(news).is_err() {
        eprintln!("brain-shell: the menu bar no longer follows the jobs");
    }
}

pub fn reworded(app: &AppHandle) {
    nudge(app, Nudge::Words);
}

pub fn moved(app: &AppHandle, job: Job) {
    nudge(app, Nudge::Job(job));
}

pub fn opened(app: &AppHandle, kernel: Kernel, gate: Gate) {
    nudge(
        app,
        Nudge::Open(Box::new(move |id| ask_kernel(&kernel, &gate, id))),
    );
}
