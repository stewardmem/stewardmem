use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use brain_shell_native::NativeError;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::grants::{Store, read_capped};
use crate::jobs;
use crate::proof;
use crate::sidecar::{self, KernelState, SidecarCommand};
use crate::spotlight;
use crate::token::{MAX_TOKEN_CHARS, normalize};

pub(crate) const PRINCIPAL: &str = "stewardmem-surface";
pub(crate) const ROUTES: [&str; 4] = [
    "/health",
    "/ump/recall",
    "/ump/memory/{id}",
    "/ump/remember",
];
pub(crate) const TEXT_ROUTES: [&str; 2] = ["/ump/recall", "/ump/memory/{id}"];
pub(crate) const TOKEN_FILE: &str = "surface.token";
const ROLE: &str = "surface";
const TEXT_ROLE: &str = "surface-text";
const TEXT_PREFIX: &str = "stewardmem-surface-text-";
const PERSON: &str = "loopback";
const TOKEN_SUFFIX: &str = ".token";
const LEAVING_SUFFIX: &str = ".leaving";
const NAME_DIGITS: usize = 16;
const SETTINGS_FILE: &str = "surface.json";
const MAX_SETTINGS_BYTES: usize = 1024;
const MAX_DATA_ENTRIES: usize = 4_096;
const STORE_UNKNOWN: &str = "surface_store_unknown";
pub(crate) const KERNEL_DOWN: &str = "surface_kernel_down";
pub(crate) const REFUSED: &str = "surface_refused";
const TOKEN_UNREADABLE: &str = "surface_token_unreadable";
const NOT_REVOKED: &str = "surface_text_not_revoked";
const UNWRITABLE: &str = "surface_settings_unwritable";
const GRANT_DEADLINE: Duration = Duration::from_millis(sidecar::WAIT_MS);
const GRANT_POLL: Duration = Duration::from_millis(sidecar::POLL_MS);
const MAX_GRANT_SAID: u64 = 4 * 1024;

static TRIED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Minted {
    Kept,
    Minted,
}

fn roster_command(sidecar: &Path, words: &[&str], store: &Path) -> SidecarCommand {
    SidecarCommand {
        program: sidecar.display().to_string(),
        args: words
            .iter()
            .map(|word| word.to_string())
            .chain(["--db".to_string(), store.display().to_string()])
            .collect(),
        env: Vec::new(),
    }
}

pub(crate) fn grant_command(sidecar: &Path, store: &Path, out: &Path) -> SidecarCommand {
    let words = [
        "--principal-grant",
        "--name",
        PRINCIPAL,
        "--role",
        ROLE,
        "--domain",
        "global",
        "--routes",
        &ROUTES.join(","),
        "--out",
        &out.display().to_string(),
    ];
    roster_command(sidecar, &words, store)
}

pub(crate) fn text_grant_command(
    sidecar: &Path,
    store: &Path,
    name: &str,
    out: &Path,
) -> SidecarCommand {
    let words = [
        "--principal-grant",
        "--name",
        name,
        "--role",
        TEXT_ROLE,
        "--domain",
        "global",
        "--manages",
        PERSON,
        "--routes",
        &TEXT_ROUTES.join(","),
        "--out",
        &out.display().to_string(),
    ];
    roster_command(sidecar, &words, store)
}

pub(crate) fn revoke_command(sidecar: &Path, store: &Path, name: &str) -> SidecarCommand {
    roster_command(sidecar, &["--principal-revoke", "--name", name], store)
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
    settings: Settings,
    spawn: impl FnOnce(&SidecarCommand) -> Result<(), String>,
) -> Result<Minted, String> {
    if !settings.intents || fs::symlink_metadata(out).is_ok() {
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

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Access {
    pub(crate) port: u16,
    pub(crate) bearer: String,
    pub(crate) text_bearer: Option<String>,
}

pub(crate) fn access(
    store: &Result<PathBuf, String>,
    port: Option<u16>,
    data: &Path,
) -> Result<Option<Access>, String> {
    let settings = settings_in(data);
    if !settings.intents {
        return Ok(None);
    }
    store.as_ref().map_err(String::clone)?;
    Ok(Some(Access {
        port: port.ok_or(STORE_UNKNOWN)?,
        bearer: bearer(&data.join(TOKEN_FILE))?,
        text_bearer: settings
            .answers_in_full()
            .then(|| text_token(data).and_then(|path| bearer(&path).ok()))
            .flatten(),
    }))
}

pub(crate) fn for_the_kit<'a>(
    store: &Result<PathBuf, String>,
    port: Option<u16>,
    data: &Path,
    trust: &'a proof::Trust,
) -> Result<Option<(Access, Vec<&'a str>)>, String> {
    let Some(access) = access(store, port, data)? else {
        return Ok(None);
    };
    let keys = trust.kit_keys().ok_or(STORE_UNKNOWN)?;
    Ok((!keys.is_empty()).then_some((access, keys)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub intents: bool,
    pub find: bool,
    pub text: bool,
    pub full_answers: bool,
}

impl Settings {
    fn answers_in_full(self) -> bool {
        self.intents && self.full_answers
    }

    pub(crate) fn reads_text(self) -> bool {
        self.text || self.answers_in_full()
    }
}

pub(crate) fn settings_in(data: &Path) -> Settings {
    read_capped(&data.join(SETTINGS_FILE), MAX_SETTINGS_BYTES)
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Settings {
            intents: true,
            find: true,
            text: false,
            full_answers: false,
        })
}

pub(crate) fn save(data: &Path, settings: Settings) -> Result<(), String> {
    serde_json::to_vec(&settings)
        .map_err(std::io::Error::from)
        .and_then(|json| crate::mirror::place(data, SETTINGS_FILE, &json, 0o600))
        .map(drop)
        .map_err(|_| UNWRITABLE.to_string())
}

fn text_names(data: &Path, suffix: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(data) else {
        return Vec::new();
    };
    entries
        .flatten()
        .take(MAX_DATA_ENTRIES)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter_map(|file| file.strip_suffix(suffix).map(str::to_string))
        .filter(|name| {
            name.strip_prefix(TEXT_PREFIX).is_some_and(|digits| {
                !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_hexdigit())
            })
        })
        .collect()
}

pub(crate) fn text_token(data: &Path) -> Option<PathBuf> {
    text_names(data, TOKEN_SUFFIX)
        .first()
        .map(|name| data.join(format!("{name}{TOKEN_SUFFIX}")))
}

pub(crate) fn settle_text(
    sidecar: &Path,
    data: &Path,
    store: &Result<PathBuf, String>,
    wanted: bool,
    fresh: impl FnOnce() -> Result<String, String>,
    spawn: impl Fn(&SidecarCommand) -> Result<(), String>,
) -> Result<(), String> {
    let stuck = |error: std::io::Error| format!("{NOT_REVOKED}: {error}");
    let file = |name: &str, suffix: &str| data.join(format!("{name}{suffix}"));
    for name in text_names(data, TOKEN_SUFFIX) {
        let live = file(&name, TOKEN_SUFFIX);
        if !wanted || bearer(&live).is_err() {
            fs::rename(live, file(&name, LEAVING_SUFFIX)).map_err(stuck)?;
        }
    }
    let mut left = Ok(());
    for name in text_names(data, LEAVING_SUFFIX) {
        let revoked = store
            .clone()
            .and_then(|store| spawn(&revoke_command(sidecar, &store, &name)))
            .and_then(|()| fs::remove_file(file(&name, LEAVING_SUFFIX)).map_err(stuck));
        left = left.and(revoked);
    }
    if !wanted {
        return left;
    }
    if let Err(code) = left {
        eprintln!("brain-shell: an old text credential: {code}");
    }
    if text_token(data).is_some() {
        return Ok(());
    }
    let name = format!("{TEXT_PREFIX}{}", fresh()?);
    let out = file(&name, TOKEN_SUFFIX);
    spawn(&text_grant_command(sidecar, &store.clone()?, &name, &out))?;
    bearer(&out).map(drop)
}

fn run(command: &SidecarCommand, code: &str) -> Result<(), String> {
    let refused = |why: String| format!("{code}: {why}");
    let mut child = sidecar::build_command(command)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| refused(format!("the kernel did not start ({error})")))?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < GRANT_DEADLINE => std::thread::sleep(GRANT_POLL),
            Ok(None) => {
                child.kill().ok();
                child.wait().ok();
                return Err(refused(format!(
                    "the kernel ran past {} ms",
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
        "the kernel ended with {status}: {}",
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

static SETTLING: Mutex<()> = Mutex::new(());

fn settling() -> MutexGuard<'static, ()> {
    SETTLING.lock().unwrap_or_else(PoisonError::into_inner)
}

static TELLING: Mutex<()> = Mutex::new(());

fn telling() -> MutexGuard<'static, ()> {
    TELLING.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn hand_over(
    runs: Option<Store>,
    kernel: &KernelState,
    configure: impl FnOnce() -> Result<(), NativeError>,
) -> Result<(), String> {
    let _told = telling();
    if runs == Some(Store::Kernel) && !sidecar::child_alive(kernel) {
        return Err(KERNEL_DOWN.to_string());
    }
    configure().map_err(|error| error.code)
}

pub(crate) fn kernel_lost(
    kernel: &KernelState,
    pid: u32,
    forget: impl FnOnce() -> Result<(), NativeError>,
) -> Result<(), String> {
    let _told = telling();
    if sidecar::lost_child(kernel, pid).is_none() {
        return Ok(());
    }
    forget().map_err(|error| error.code)
}

struct Place {
    runs: Option<Store>,
    sidecar: PathBuf,
    data: PathBuf,
    store: Result<PathBuf, String>,
}

fn data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map_err(|_| STORE_UNKNOWN.to_string())
}

impl Place {
    fn of(app: &AppHandle) -> Result<Self, String> {
        let paths = sidecar::app_paths(app).map_err(|_| STORE_UNKNOWN.to_string())?;
        let runs = held(app);
        Ok(Place {
            runs,
            store: store_path(runs, &paths.data_root, || service_store(app)),
            sidecar: paths.sidecar,
            data: data_dir(app)?,
        })
    }

    fn mint(&self, settings: Settings) -> Result<Minted, String> {
        let grant = |command: &SidecarCommand| run(command, TOKEN_UNREADABLE);
        mint(
            &self.sidecar,
            &self.data.join(TOKEN_FILE),
            self.store.clone(),
            settings,
            grant,
        )
    }

    fn settle_text(&self, wanted: bool) -> Result<(), String> {
        settle_text(
            &self.sidecar,
            &self.data,
            &self.store,
            wanted,
            || {
                sidecar::generate_token()
                    .map(|token| token[..NAME_DIGITS].to_string())
                    .map_err(|_| TOKEN_UNREADABLE.to_string())
            },
            |command| {
                let granting = command.args.iter().any(|word| word == "--out");
                run(
                    command,
                    if granting {
                        TOKEN_UNREADABLE
                    } else {
                        NOT_REVOKED
                    },
                )
            },
        )
    }

    fn tell_the_kit(&self, kernel: &KernelState) -> Result<(), String> {
        let port = jobs::dial_port(crate::channel(), sidecar::active_port());
        let trust = proof::Trust::now();
        let Some((access, keys)) = for_the_kit(&self.store, port, &self.data, &trust)? else {
            return brain_shell_native::surface_off().map_err(|error| error.code);
        };
        hand_over(self.runs, kernel, || {
            brain_shell_native::surface_configure(
                access.port,
                &access.bearer,
                access.text_bearer.as_deref(),
                Some(&keys),
            )
        })
    }

    fn keep_the_index(&self, app: &AppHandle, changed: bool) {
        let port = jobs::dial_port(crate::channel(), sidecar::active_port());
        if let (Ok(_), Some(port), Some(kernel)) = (&self.store, port, sidecar::Kernel::app()) {
            let kernel = sidecar::Kernel { port, ..kernel };
            let trusted = app.clone();
            let gate = jobs::Gate::new(jobs::Ticket::now(&jobs::STREAMS), move |port| {
                crate::trust::answers(&trusted, port)
            });
            spotlight::follow(kernel, self.data.clone(), changed, gate);
        }
    }
}

pub(crate) fn turn(
    data: &Path,
    wanted: Settings,
    mint: impl FnOnce() -> Result<(), String>,
    settle: impl Fn(bool) -> Result<(), String>,
    withdraw: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let before = settings_in(data);
    let more = wanted.text && !before.text || wanted.answers_in_full() && !before.answers_in_full();
    if wanted.intents && !before.intents {
        mint()?;
    }
    if more {
        settle(true)?;
    }
    save(data, wanted).inspect_err(|_| {
        if more
            && !before.reads_text()
            && let Err(code) = settle(false)
        {
            eprintln!("brain-shell: the text credential: {code}");
        }
    })?;
    let withdrawn = withdraw();
    let settled = if more {
        Ok(())
    } else {
        settle(wanted.reads_text())
    };
    if let (Err(code), Err(_)) = (&withdrawn, &settled) {
        eprintln!("brain-shell: the Spotlight index was not emptied: {code}");
    }
    settled.and(withdrawn)
}

pub(crate) fn follow(app: &AppHandle, state: &str) {
    if !matches!(state, "ready" | "started" | "alreadyRunning") {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let _held = settling();
        let first = !TRIED.swap(true, Ordering::SeqCst);
        let settled = Place::of(&app).and_then(|place| {
            let settings = settings_in(&place.data);
            let withdrawn = spotlight::withdraw(&place.data, settings);
            let (minted, settled) = if first {
                (
                    place.mint(settings),
                    place.settle_text(settings.reads_text()),
                )
            } else {
                (Ok(Minted::Kept), Ok(()))
            };
            let told = place.tell_the_kit(app.state::<KernelState>().inner());
            place.keep_the_index(&app, false);
            told.and(settled).and(withdrawn).and(minted)
        });
        match settled {
            Ok(Minted::Minted) => {
                eprintln!("brain-shell: the system surfaces' credential was minted")
            }
            Ok(Minted::Kept) => {}
            Err(code) => eprintln!("brain-shell: the system surfaces' credential: {code}"),
        }
    });
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    pub settings: Settings,
    pub records: usize,
    pub full: bool,
}

impl Status {
    fn of(data: &Path) -> Self {
        let index = spotlight::load(data).ok().flatten().unwrap_or_default();
        Status {
            settings: settings_in(data),
            records: index.records.len(),
            full: index.is_full(),
        }
    }
}

pub(crate) fn spotlight_refusal(app: &AppHandle) -> Option<&'static str> {
    data_dir(app)
        .is_ok_and(|data| Status::of(&data).full)
        .then_some(spotlight::QUOTA)
}

#[tauri::command]
pub async fn surface_status(app: AppHandle) -> Result<Status, String> {
    tauri::async_runtime::spawn_blocking(move || data_dir(&app).map(|data| Status::of(&data)))
        .await
        .map_err(|_| "surface_status_failed".to_string())?
}

#[tauri::command]
pub async fn surface_set(app: AppHandle, settings: Settings) -> Result<Status, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _held = settling();
        let place = Place::of(&app)?;
        let turned = turn(
            &place.data,
            settings,
            || place.mint(settings).map(drop),
            |wanted| place.settle_text(wanted),
            || spotlight::withdraw(&place.data, settings),
        );
        if let Err(code) = place.tell_the_kit(app.state::<KernelState>().inner()) {
            eprintln!("brain-shell: the system surfaces' credential: {code}");
        }
        place.keep_the_index(&app, true);
        turned.map(|()| Status::of(&place.data))
    })
    .await
    .map_err(|_| "surface_set_failed".to_string())?
}
