use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};

use crate::grants::{Store, read_capped};
use crate::sidecar::{self, SidecarCommand};
use crate::token::{MAX_TOKEN_CHARS, normalize};

pub(crate) const PRINCIPAL: &str = "stewardmem-surface";
pub(crate) const ROUTES: [&str; 4] = [
    "/health",
    "/ump/recall",
    "/ump/memory/{id}",
    "/ump/remember",
];
pub(crate) const TOKEN_FILE: &str = "surface.token";
const ROLE: &str = "surface";
const STORE_UNKNOWN: &str = "surface_store_unknown";
const TOKEN_UNREADABLE: &str = "surface_token_unreadable";
const GRANT_DEADLINE: Duration = Duration::from_millis(sidecar::WAIT_MS);
const GRANT_POLL: Duration = Duration::from_millis(sidecar::POLL_MS);
const MAX_GRANT_SAID: u64 = 4 * 1024;

static TRIED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Minted {
    Kept,
    Minted,
}

pub(crate) fn grant_command(sidecar: &Path, store: &Path, out: &Path) -> SidecarCommand {
    let routes = ROUTES.join(",");
    let out = out.display().to_string();
    let store = store.display().to_string();
    let words: [&str; 13] = [
        "--principal-grant",
        "--name",
        PRINCIPAL,
        "--role",
        ROLE,
        "--domain",
        "global",
        "--routes",
        &routes,
        "--out",
        &out,
        "--db",
        &store,
    ];
    SidecarCommand {
        program: sidecar.display().to_string(),
        args: words.iter().map(|word| word.to_string()).collect(),
        env: Vec::new(),
    }
}

pub(crate) fn store_path(
    store: Option<Store>,
    data_root: &Path,
    service_store: impl FnOnce() -> Option<PathBuf>,
) -> Result<PathBuf, String> {
    match store {
        Some(Store::Kernel) => Some(data_root.join("brain.db")),
        Some(Store::Service) => service_store().filter(|db| db.is_absolute()),
        None => None,
    }
    .ok_or_else(|| STORE_UNKNOWN.to_string())
}

pub(crate) fn mint(
    sidecar: &Path,
    out: &Path,
    store: Result<PathBuf, String>,
    spawn: impl FnOnce(&SidecarCommand) -> Result<(), String>,
) -> Result<Minted, String> {
    if fs::symlink_metadata(out).is_ok() {
        return Ok(Minted::Kept);
    }
    spawn(&grant_command(sidecar, &store?, out))?;
    bearer(out).map(|_| Minted::Minted)
}

pub(crate) fn bearer(path: &Path) -> Result<String, String> {
    fs::symlink_metadata(path)
        .ok()
        .filter(|meta| meta.is_file() && meta.permissions().mode() & 0o077 == 0)
        .and_then(|_| read_capped(path, MAX_TOKEN_CHARS))
        .and_then(|text| normalize(text).ok())
        .ok_or_else(|| TOKEN_UNREADABLE.to_string())
}

fn run(command: &SidecarCommand) -> Result<(), String> {
    let refused = |why: String| format!("{TOKEN_UNREADABLE}: {why}");
    let mut child = sidecar::build_command(command)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| refused(format!("the grant did not start ({error})")))?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < GRANT_DEADLINE => std::thread::sleep(GRANT_POLL),
            Ok(None) => {
                child.kill().ok();
                child.wait().ok();
                return Err(refused(format!(
                    "the grant ran past {} ms",
                    sidecar::WAIT_MS
                )));
            }
            Err(error) => return Err(refused(error.to_string())),
        }
    };
    if status.success() {
        return Ok(());
    }
    let mut said = String::new();
    if let Some(stderr) = child.stderr.take() {
        stderr.take(MAX_GRANT_SAID).read_to_string(&mut said).ok();
    }
    Err(refused(format!(
        "the grant ended with {status}: {}",
        said.trim()
    )))
}

#[cfg(feature = "mas")]
fn held(app: &AppHandle) -> Option<Store> {
    sidecar::child_alive(app.state::<sidecar::KernelState>().inner()).then_some(Store::Kernel)
}

#[cfg(not(feature = "mas"))]
fn held(app: &AppHandle) -> Option<Store> {
    crate::grants::store_of(app)
}

#[cfg(feature = "mas")]
fn service_store(_: &AppHandle) -> Option<PathBuf> {
    None
}

#[cfg(not(feature = "mas"))]
fn service_store(app: &AppHandle) -> Option<PathBuf> {
    crate::service::plist_store(app)
}

fn ensure(app: &AppHandle) -> Result<Minted, String> {
    let paths = sidecar::app_paths(app).map_err(|_| STORE_UNKNOWN.to_string())?;
    let data = app
        .path()
        .app_data_dir()
        .map_err(|_| STORE_UNKNOWN.to_string())?;
    let store = store_path(held(app), &paths.data_root, || service_store(app));
    mint(&paths.sidecar, &data.join(TOKEN_FILE), store, run)
}

pub(crate) fn follow(app: &AppHandle, state: &str) {
    if !matches!(state, "ready" | "started" | "alreadyRunning")
        || TRIED.swap(true, Ordering::SeqCst)
    {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || match ensure(&app) {
        Ok(Minted::Minted) => eprintln!("brain-shell: the system surfaces' credential was minted"),
        Ok(Minted::Kept) => {}
        Err(code) => eprintln!("brain-shell: the system surfaces' credential: {code}"),
    });
}
