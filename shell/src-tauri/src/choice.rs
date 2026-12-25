use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use serde::Serialize;

#[cfg(not(feature = "mas"))]
use crate::service;
use crate::sidecar;

/// The marker's whole content. One fact: the CHOICE.
pub fn marker_json(enabled: bool) -> String {
    serde_json::json!({ "enabled": enabled }).to_string()
}

/// The marker parse: `{"enabled": true}` — anything else reads OFF. A
/// corrupt marker is not a choice to honor; the section shows the truth
/// (off) and a re-enable rewrites it.
pub fn marker_enabled(raw: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|v| v.get("enabled").and_then(|e| e.as_bool()))
        .unwrap_or(false)
}

pub(crate) fn read(marker: &Path) -> bool {
    fs::read_to_string(marker).is_ok_and(|raw| marker_enabled(&raw))
}

pub(crate) fn store(marker: &Path, enabled: bool) -> Result<(), String> {
    fs::write(marker, marker_json(enabled)).map_err(|e| format!("marker write failed: {e}"))?;
    fs::set_permissions(marker, fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("marker chmod failed: {e}"))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub outcome: String, // "restarted" | "starting" | "saved" | "stopped" | "refused" | "failed" | "notRestarted"
    pub posture: Option<String>,
    pub detail: Option<String>,
    pub error: Option<String>,
}

pub(crate) fn restart_the_apps_kernel(
    posture: &str,
    app: &tauri::AppHandle,
    state: &sidecar::KernelState,
) -> Outcome {
    let report = sidecar::shutdown(state);
    let status = sidecar::start(app, state, false);
    app_restart_outcome(posture, &status, report.kill_error.as_deref())
}

pub fn app_restart_outcome(
    posture: &str,
    status: &sidecar::StatusDto,
    kill_error: Option<&str>,
) -> Outcome {
    let version = status.version.as_deref().unwrap_or("unknown");
    let (outcome, detail, error) = match status.state.as_str() {
        "started" => (
            "restarted",
            format!("the kernel restarted and answers with API version {version}"),
            None,
        ),
        "starting" => (
            "starting",
            format!(
                "the kernel restarted and is still starting after {} ms",
                status.waited_ms.unwrap_or(0)
            ),
            None,
        ),
        "alreadyRunning" => (
            "saved",
            "another kernel answers on this port; the choice applies when the app next starts its own kernel".to_string(),
            None,
        ),
        state => (
            "failed",
            format!(
                "the kernel did not start again ({state}: {})",
                status.kind.as_deref().unwrap_or("unknown")
            ),
            Some(
                status
                    .last_error
                    .clone()
                    .unwrap_or_else(|| state.to_string()),
            ),
        ),
    };
    let detail = match kill_error {
        Some(kill) => format!("{detail}; the old kernel could not be stopped: {kill}"),
        None => detail,
    };
    Outcome {
        outcome: outcome.to_string(),
        posture: Some(posture.to_string()),
        detail: Some(detail),
        error,
    }
}

#[cfg(not(feature = "mas"))]
pub fn service_restart_outcome(reload: service::EnvReload, with: &str) -> Outcome {
    use service::EnvReload;
    let (outcome, detail, error) = match reload {
        EnvReload::Answered { version } => (
            "restarted",
            format!(
                "the background service was reloaded with {with} and answers with API version {version}"
            ),
            None,
        ),
        EnvReload::NotInstalled => (
            "saved",
            "the background service is not installed; its install will carry the choice"
                .to_string(),
            None,
        ),
        EnvReload::Unchanged(error) => (
            "failed",
            "the background service was not changed".to_string(),
            Some(error),
        ),
        EnvReload::NotReloaded(error) => (
            "saved",
            format!(
                "the plist now has {with}, but the running service was not reloaded and keeps its old setting until it next starts"
            ),
            Some(error),
        ),
        EnvReload::Stopped(error) => (
            "stopped",
            "the background service was stopped and did not start again".to_string(),
            Some(error),
        ),
        EnvReload::Unanswered(error) => (
            "failed",
            format!(
                "the background service was reloaded with {with} but did not answer as expected"
            ),
            Some(error),
        ),
        EnvReload::Starting { waited_ms } => (
            "starting",
            format!(
                "the background service was reloaded with {with} and is still starting after {waited_ms} ms"
            ),
            None,
        ),
    };
    Outcome {
        outcome: outcome.to_string(),
        posture: Some("service".to_string()),
        detail: Some(detail),
        error: error.map(|error| error.to_string()),
    }
}
