use std::time::Duration;

use serde::Serialize;
use serde_json::json;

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
    pub bearer: String,
    pub id: String,
}

pub fn map_line(line: &str) -> Option<Progress> {
    let (phase, counts) = line.strip_prefix("merge: ")?.split_once(' ')?;
    let (done, total) = counts.split_once('/')?;
    let (done, total) = (count(done)?, count(total)?);
    let named = (1..=MAX_PHASE_BYTES).contains(&phase.len())
        && phase.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    (named && done <= total).then(|| Progress {
        phase: phase.to_string(),
        done,
        total,
    })
}

fn count(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn send(
    port: u16,
    line: &str,
    bearer: &str,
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

pub fn start(port: u16, bearer: &str) -> Result<Job, JobReportError> {
    let body = send(
        port,
        "POST /jobs",
        bearer,
        &json!({"kind": "import", "source": "shell"}),
    )?;
    let id = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|answer| answer.get("id")?.as_str().map(str::to_string))
        .filter(|id| crate::deep_link::is_uuid(id))
        .ok_or(JobReportError::Refused)?;
    Ok(Job {
        port,
        bearer: bearer.to_string(),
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

pub fn cancel(job: &Job) -> Result<(), JobReportError> {
    let line = format!("POST /jobs/{}/cancel", job.id);
    send(job.port, &line, &job.bearer, &json!({})).map(drop)
}
