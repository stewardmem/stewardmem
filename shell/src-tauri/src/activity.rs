use std::time::{Duration, Instant};

use serde::Serialize;

use crate::capabilities::PlatformCapabilities;
use crate::deep_link::is_uuid;
use crate::jobs::Job;
use crate::jobs_report::is_phase;

pub const OFF: &str = "live_activities_off";
const KINDS: [&str; 3] = ["coding", "import", "reindex"];
const WAITING: &str = "waiting_approval";
const UPDATE_EVERY: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Content {
    pub phase: String,
    pub done: u64,
    pub total: u64,
    pub waiting: bool,
}

impl Content {
    pub fn of(job: &Job) -> Self {
        Self {
            phase: if is_phase(&job.phase) {
                job.phase.clone()
            } else {
                String::new()
            },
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Completed,
    Failed,
    Cancelled,
    JobGone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action<'a> {
    Start(&'a Job),
    Update(&'a Job),
    Alert(&'a Job),
    End(Reason),
    Nothing,
}

fn may_start(job: &Job) -> bool {
    matches!(job.state.as_str(), "queued" | "running")
        && KINDS.contains(&job.kind.as_str())
        && is_uuid(&job.id)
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
        let newest = snapshot
            .list
            .iter()
            .filter(|job| may_start(job))
            .max_by_key(|job| job.created_at);
        return newest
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
    let too_soon = snapshot.now.duration_since(shown.sent) < UPDATE_EVERY;
    if content == shown.content || too_soon {
        return Action::Nothing;
    }
    Action::Update(job)
}
