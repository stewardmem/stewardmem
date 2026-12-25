use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::choice::{self, Outcome};
#[cfg(not(feature = "mas"))]
use crate::service;
use crate::sidecar::{self, SidecarCommand};

pub(crate) const MODEL_BYTES: u64 = 130_703_808;
pub(crate) const MODEL_HOST: &str = "huggingface.co";
pub(crate) const MARKER: &str = "search-model-v1.json";
pub(crate) const SWITCH: (&str, &str) = ("BRAIN_MODEL_DOWNLOAD", "off");
pub(crate) const REPO: &str = "models--minishlab--potion-retrieval-32M";
const FILES: [&str; 3] = ["config.json", "tokenizer.json", "model.safetensors"];
const EXTERNAL: &str = "external";

#[cfg(any(test, not(feature = "mas")))]
pub(crate) fn hub_in(home: &Path) -> PathBuf {
    home.join(".cache/huggingface/hub")
}

#[cfg(feature = "mas")]
pub(crate) fn hub_of_the_apps_kernel(data_root: &Path) -> Option<PathBuf> {
    Some(data_root.join(sidecar::STORE_MODEL_CACHE_REL).join("hub"))
}

#[cfg(not(feature = "mas"))]
pub(crate) fn hub_of_the_apps_kernel(_data_root: &Path) -> Option<PathBuf> {
    std::env::home_dir().map(|home| hub_in(&home))
}

pub(crate) fn is_whole(hub: &Path) -> bool {
    let repo = hub.join(REPO);
    std::fs::read_to_string(repo.join("refs/main")).is_ok_and(|commit| {
        let snapshot = repo.join("snapshots").join(commit);
        FILES.iter().all(|file| snapshot.join(file).is_file())
    })
}

pub(crate) fn needs_a_yes(config_dir: &Path, hub: Option<&Path>) -> bool {
    !choice::read(&config_dir.join(MARKER)) && !hub.is_some_and(is_whole)
}

pub(crate) fn hold_back(
    mut spec: SidecarCommand,
    config_dir: &Path,
    hub: Option<&Path>,
) -> SidecarCommand {
    if needs_a_yes(config_dir, hub) {
        spec.env.push((SWITCH.0.to_string(), SWITCH.1.to_string()));
    }
    spec
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    pub asks: bool,
    pub owned: bool,
    pub bytes: u64,
    pub host: &'static str,
}

pub(crate) fn status_of(posture: &str, config_dir: &Path, hub: Option<&Path>) -> Status {
    let owned = posture != EXTERNAL;
    Status {
        asks: owned && needs_a_yes(config_dir, hub),
        owned,
        bytes: MODEL_BYTES,
        host: MODEL_HOST,
    }
}

#[cfg(feature = "mas")]
fn posture_now(_: &tauri::AppHandle) -> String {
    "app".to_string()
}

#[cfg(not(feature = "mas"))]
fn posture_now(app: &tauri::AppHandle) -> String {
    service::posture_load(app).posture
}

pub(crate) fn status(app: &tauri::AppHandle) -> Result<Status, String> {
    let paths = sidecar::app_paths(app).map_err(|error| error.to_string())?;
    let hub = hub_of_the_apps_kernel(&paths.data_root);
    Ok(status_of(
        &posture_now(app),
        &paths.config_dir,
        hub.as_deref(),
    ))
}

pub(crate) fn allow(
    posture: &str,
    config_dir: &Path,
    restart: impl FnOnce() -> Outcome,
) -> Outcome {
    let ended = |outcome: &str, error: Option<String>| Outcome {
        outcome: outcome.to_string(),
        posture: Some(posture.to_string()),
        detail: None,
        error,
    };
    if posture == EXTERNAL {
        return ended("refused", None);
    }
    choice::store(&config_dir.join(MARKER), true)
        .map_or_else(|error| ended("failed", Some(error)), |()| restart())
}

pub(crate) fn download(
    app: &tauri::AppHandle,
    state: &sidecar::KernelState,
) -> Result<Outcome, String> {
    let paths = sidecar::app_paths(app).map_err(|error| error.to_string())?;
    let posture = posture_now(app);
    Ok(allow(&posture, &paths.config_dir, || {
        #[cfg(not(feature = "mas"))]
        if posture == "service" {
            return choice::service_restart_outcome(
                service::service_reload_env(app),
                "the search model allowed",
            );
        }
        choice::restart_the_apps_kernel(&posture, app, state)
    }))
}
