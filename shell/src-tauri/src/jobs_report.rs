use std::time::Duration;

#[cfg(not(feature = "mas"))]
use serde::Deserialize;
use serde::Serialize;
use serde_json::json;

use crate::proof::Bearer;
use crate::sidecar;

const MAX_PHASE_BYTES: usize = 64;
const REPORT_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_ANSWER_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub phase: String,
    pub done: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobReportError {
    Refused,
    Unreachable,
}

impl JobReportError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Refused => "job_report_refused",
            Self::Unreachable => "job_report_unreachable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub port: u16,
    pub bearer: Bearer,
    pub id: String,
}

pub(crate) fn is_phase(text: &str) -> bool {
    (1..=MAX_PHASE_BYTES).contains(&text.len())
        && text.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

#[cfg(not(feature = "mas"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Walked {
    phase: String,
    done: u64,
    total: u64,
}

#[cfg(not(feature = "mas"))]
pub fn map_line(line: &str) -> Option<Progress> {
    let (phase, done, total) = match line.strip_prefix("merge: ") {
        Some(merge) => {
            let (phase, counts) = merge.split_once(' ')?;
            let (done, total) = counts.split_once('/')?;
            (phase.to_string(), count(done)?, count(total)?)
        }
        None => {
            let walked: Walked = serde_json::from_str(line).ok()?;
            (walked.phase, walked.done, walked.total)
        }
    };
    (is_phase(&phase) && done <= total).then_some(Progress { phase, done, total })
}

#[cfg(not(feature = "mas"))]
fn count(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn send(
    port: u16,
    line: &str,
    bearer: &Bearer,
    body: &serde_json::Value,
) -> Result<String, JobReportError> {
    let answer = sidecar::exchange(
        port,
        REPORT_TIMEOUT,
        line,
        bearer,
        Some(&body.to_string()),
        MAX_ANSWER_BYTES,
    )
    .ok_or(JobReportError::Unreachable)?;
    match answer.status {
        200..=299 => Ok(answer.body),
        _ => Err(JobReportError::Refused),
    }
}

pub fn start(port: u16, bearer: &Bearer, kind: &str) -> Result<Job, JobReportError> {
    let body = send(
        port,
        "POST /jobs",
        bearer,
        &json!({"kind": kind, "source": "shell"}),
    )?;
    let id = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|answer| answer.get("id")?.as_str().map(str::to_string))
        .filter(|id| crate::deep_link::is_uuid(id))
        .ok_or(JobReportError::Refused)?;
    Ok(Job {
        port,
        bearer: bearer.clone(),
        id,
    })
}

pub fn report(job: &Job, progress: &Progress) -> Result<(), JobReportError> {
    let line = format!("PATCH /jobs/{}", job.id);
    send(job.port, &line, &job.bearer, &json!(progress)).map(drop)
}

pub fn finish(job: &Job, last: &Progress, error: Option<&str>) -> Result<(), JobReportError> {
    let mut body = json!(last);
    body["state"] = json!(if error.is_some() {
        "failed"
    } else {
        "completed"
    });
    if let Some(error) = error {
        body["error"] = json!(error);
    }
    let line = format!("PATCH /jobs/{}", job.id);
    send(job.port, &line, &job.bearer, &body).map(drop)
}

#[cfg(not(feature = "mas"))]
pub fn cancel(job: &Job) -> Result<(), JobReportError> {
    let line = format!("POST /jobs/{}/cancel", job.id);
    send(job.port, &line, &job.bearer, &json!({})).map(drop)
}
