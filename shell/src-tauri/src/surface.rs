use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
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

pub(crate) const ROUTES: [&str; 4] = [
    "/health",
    "/ump/recall",
    "/ump/memory/{id}",
    "/ump/remember",
];
pub(crate) const TEXT_ROUTES: [&str; 2] = ["/ump/recall", "/ump/memory/{id}"];
pub(crate) const INDEX_ROUTES: [&str; 1] = ["/ump/memory/{id}"];
const ROLE: &str = "surface";
const EARLIER_FILE: &str = "surface.token";
const TOKEN_SUFFIX: &str = ".token";
const LEAVING_SUFFIX: &str = ".leaving";
const NAME_DIGITS: usize = 16;
const DB_FILE: &str = "brain.db";
const SETTINGS_FILE: &str = "surface.json";
const MAX_SETTINGS_BYTES: usize = 1024;
const MAX_DATA_ENTRIES: usize = 4_096;
const STORE_UNKNOWN: &str = "surface_store_unknown";
pub(crate) const KERNEL_DOWN: &str = "surface_kernel_down";
pub(crate) const REFUSED: &str = "surface_refused";
const TOKEN_UNREADABLE: &str = "surface_token_unreadable";
const NOT_ACCEPTED: &str = "principal_unknown";
const NOT_REVOKED: &str = "surface_text_not_revoked";
const UNWRITABLE: &str = "surface_settings_unwritable";
const GRANT_DEADLINE: Duration = Duration::from_millis(sidecar::WAIT_MS);
const GRANT_POLL: Duration = Duration::from_millis(sidecar::POLL_MS);
const MAX_GRANT_SAID: u64 = 4 * 1024;

pub(crate) struct Credential {
    pub(crate) name: &'static str,
    role: &'static str,
    owner: Option<&'static str>,
    routes: &'static [&'static str],
    wanted: fn(Settings) -> bool,
}

pub(crate) const READING: Credential = Credential {
    name: "stewardmem-surface",
    role: ROLE,
    owner: None,
    routes: &ROUTES,
    wanted: |settings| settings.intents,
};
pub(crate) const TEXT: Credential = Credential {
    name: "stewardmem-surface-text",
    role: "surface-text",
    owner: Some("loopback"),
    routes: &TEXT_ROUTES,
    wanted: Settings::reads_text,
};
pub(crate) const INDEX: Credential = Credential {
    name: "stewardmem-surface-index",
    role: ROLE,
    owner: None,
    routes: &INDEX_ROUTES,
    wanted: |settings| settings.find && !settings.intents,
};

impl Credential {
    fn holds(&self, name: &str) -> bool {
        name.strip_prefix(self.name).is_some_and(|rest| {
            rest.is_empty()
                || rest.strip_prefix('-').is_some_and(|digits| {
                    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_hexdigit())
                })
        })
    }

    fn files(&self, root: &Path, suffix: &str) -> Vec<String> {
        let Ok(entries) = fs::read_dir(root) else {
            return Vec::new();
        };
        entries
            .flatten()
            .take(MAX_DATA_ENTRIES)
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter_map(|file| file.strip_suffix(suffix).map(str::to_string))
            .filter(|name| self.holds(name))
            .collect()
    }

    pub(crate) fn token(&self, root: &Path) -> Option<PathBuf> {
        self.files(root, TOKEN_SUFFIX)
            .first()
            .map(|name| root.join(format!("{name}{TOKEN_SUFFIX}")))
    }

    fn bearer(&self, root: &Path) -> Result<String, String> {
        bearer(&self.token(root).unwrap_or_default())
    }
}

pub(crate) fn titles_bearer(root: &Path) -> Result<String, String> {
    READING.bearer(root).or_else(|_| INDEX.bearer(root))
}

pub(crate) fn text_bearer(root: &Path) -> Result<String, String> {
    TEXT.bearer(root)
}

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

pub(crate) fn grant_command(
    credential: &Credential,
    sidecar: &Path,
    store: &Path,
    name: &str,
    out: &Path,
) -> SidecarCommand {
    let (routes, out) = (credential.routes.join(","), out.display().to_string());
    let mut words = vec!["--principal-grant", "--name", name];
    words.extend(["--role", credential.role, "--domain", "global"]);
    words.extend(
        credential
            .owner
            .iter()
            .flat_map(|owner| ["--manages", owner]),
    );
    words.extend(["--routes", &routes, "--out", &out]);
    roster_command(sidecar, &words, store)
}

pub(crate) fn holds_command(sidecar: &Path, store: &Path, token: &Path) -> SidecarCommand {
    let token = token.display().to_string();
    roster_command(sidecar, &["--principal-holds", "--token", &token], store)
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
        Some(Store::Kernel) => Some(data_root.join(DB_FILE)),
        Some(Store::Service) => service_store().filter(|db| db.is_absolute()),
        None => None,
    }
    .ok_or_else(|| STORE_UNKNOWN.to_string())
}

fn grant(
    credential: &Credential,
    sidecar: &Path,
    root: &Path,
    store: &Path,
    fresh: impl FnOnce() -> Result<String, String>,
    spawn: impl FnOnce(&SidecarCommand) -> Result<(), String>,
) -> Result<(), String> {
    let name = format!("{}-{}", credential.name, fresh()?);
    let out = root.join(format!("{name}{TOKEN_SUFFIX}"));
    spawn(&grant_command(credential, sidecar, store, &name, &out))?;
    bearer(&out).map(drop)
}

pub(crate) fn mint(
    sidecar: &Path,
    root: &Path,
    store: Result<PathBuf, String>,
    settings: Settings,
    fresh: impl FnOnce() -> Result<String, String>,
    spawn: impl FnOnce(&SidecarCommand) -> Result<(), String>,
) -> Result<Minted, String> {
    if !settings.intents || READING.token(root).is_some() {
        return Ok(Minted::Kept);
    }
    grant(&READING, sidecar, root, &store?, fresh, spawn).map(|()| Minted::Minted)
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
    root: &Path,
) -> Result<Option<Access>, String> {
    let settings = settings_in(data);
    if !settings.intents {
        return Ok(None);
    }
    store.as_ref().map_err(String::clone)?;
    Ok(Some(Access {
        port: port.ok_or(STORE_UNKNOWN)?,
        bearer: READING.bearer(root)?,
        text_bearer: settings
            .answers_in_full()
            .then(|| TEXT.bearer(root).ok())
            .flatten(),
    }))
}

pub(crate) fn for_the_kit(
    store: &Result<PathBuf, String>,
    port: Option<u16>,
    data: &Path,
    root: &Path,
    trust: &proof::Trust,
) -> Result<Option<(Access, proof::ProofKey)>, String> {
    let Some(access) = access(store, port, data, root)? else {
        return Ok(None);
    };
    if *trust == proof::Trust::External {
        return Err(STORE_UNKNOWN.to_string());
    }
    Ok(trust.kit_key(root).map(|key| (access, key)))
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

const FIRST: Settings = Settings {
    intents: true,
    find: true,
    text: false,
    full_answers: false,
};
const NOTHING: Settings = Settings {
    intents: false,
    find: false,
    text: false,
    full_answers: false,
};

/// What the person chose. A file that is there but cannot be read may have
/// said "off", so it turns nothing on.
pub(crate) fn settings_in(data: &Path) -> Settings {
    let file = data.join(SETTINGS_FILE);
    if fs::symlink_metadata(&file).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return FIRST;
    }
    read_capped(&file, MAX_SETTINGS_BYTES)
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(NOTHING)
}

pub(crate) fn save(data: &Path, settings: Settings) -> Result<(), String> {
    serde_json::to_vec(&settings)
        .map_err(std::io::Error::from)
        .and_then(|json| crate::mirror::place(data, SETTINGS_FILE, &json, 0o600))
        .map(drop)
        .map_err(|_| UNWRITABLE.to_string())
}

pub(crate) const STORES: [Store; 2] = [Store::Kernel, Store::Service];

fn earlier(data: &Path) -> Vec<(PathBuf, String)> {
    let mut left = Vec::new();
    if fs::symlink_metadata(data.join(EARLIER_FILE)).is_ok() {
        let name = format!("{}{TOKEN_SUFFIX}", READING.name);
        left.push((data.join(EARLIER_FILE), name));
    }
    for suffix in [TOKEN_SUFFIX, LEAVING_SUFFIX] {
        let files = TEXT.files(data, suffix).into_iter();
        left.extend(files.map(|name| {
            let file = format!("{name}{suffix}");
            (data.join(&file), file)
        }));
    }
    left
}

fn make_private(path: &Path) -> Result<(), String> {
    fs::symlink_metadata(path)
        .ok()
        .filter(fs::Metadata::is_file)
        .and_then(|_| fs::set_permissions(path, fs::Permissions::from_mode(0o600)).ok())
        .ok_or_else(|| TOKEN_UNREADABLE.to_string())
}

pub(crate) fn adopt(
    sidecar: &Path,
    data: &Path,
    spawn: impl Fn(&SidecarCommand) -> Result<(), String>,
) -> Result<(), String> {
    let mut done = Ok(());
    for (left, file) in earlier(data) {
        let sound = bearer(&left).is_ok();
        if !sound && make_private(&left).and_then(|()| bearer(&left)).is_err() {
            fs::remove_file(&left).ok();
            continue;
        }
        let mut asked = Ok(None);
        for root in STORES.map(|store| store.root(data)) {
            let store = root.join(DB_FILE);
            if !store.is_file() {
                continue;
            }
            match spawn(&holds_command(sidecar, &store, &left)) {
                Ok(()) => {
                    asked = Ok(Some(root));
                    break;
                }
                Err(said) if said.contains(NOT_ACCEPTED) => {}
                Err(said) => asked = Err(said),
            }
        }
        let moved = asked.and_then(|root| {
            match root {
                Some(root) if sound => fs::rename(&left, root.join(&file)),
                Some(root) => {
                    fs::rename(&left, root.join(file.replace(TOKEN_SUFFIX, LEAVING_SUFFIX)))
                }
                None => fs::remove_file(&left),
            }
            .map_err(|error| format!("{TOKEN_UNREADABLE}: {error}"))
        });
        done = done.and(moved);
    }
    done
}

pub(crate) fn owe(credential: &Credential, root: &Path, wanted: bool) -> Result<(), String> {
    for name in credential.files(root, TOKEN_SUFFIX) {
        let live = root.join(format!("{name}{TOKEN_SUFFIX}"));
        if !wanted || bearer(&live).is_err() {
            crate::mirror::place(root, &format!("{name}{LEAVING_SUFFIX}"), b"", 0o600)
                .and_then(|_| fs::remove_file(live))
                .map_err(|error| format!("{NOT_REVOKED}: {error}"))?;
        }
    }
    Ok(())
}

pub(crate) fn is_owed(data: &Path) -> bool {
    !earlier(data).is_empty()
        || STORES.iter().any(|store| {
            [READING, TEXT, INDEX].iter().any(|credential| {
                let left = credential.files(&store.root(data), LEAVING_SUFFIX);
                !left.is_empty()
            })
        })
}

fn pay(
    credential: &Credential,
    sidecar: &Path,
    root: &Path,
    store: &Result<PathBuf, String>,
    spawn: impl Fn(&SidecarCommand) -> Result<(), String>,
) -> Result<(), String> {
    let mut left = Ok(());
    for name in credential.files(root, LEAVING_SUFFIX) {
        let revoked = store
            .clone()
            .and_then(|store| spawn(&revoke_command(sidecar, &store, &name)))
            .or_else(|said| said.contains(NOT_ACCEPTED).then_some(()).ok_or(said))
            .and_then(|()| {
                fs::remove_file(root.join(format!("{name}{LEAVING_SUFFIX}")))
                    .map_err(|error| format!("{NOT_REVOKED}: {error}"))
            });
        left = left.and(revoked);
    }
    left
}

pub(crate) fn settle(
    credential: &Credential,
    sidecar: &Path,
    root: &Path,
    store: &Result<PathBuf, String>,
    wanted: bool,
    fresh: impl FnOnce() -> Result<String, String>,
    spawn: impl Fn(&SidecarCommand) -> Result<(), String>,
) -> Result<(), String> {
    owe(credential, root, wanted)?;
    let left = pay(credential, sidecar, root, store, &spawn);
    if !wanted {
        return left;
    }
    if let Err(code) = left {
        eprintln!("brain-shell: an old credential of the system surfaces: {code}");
    }
    if credential.token(root).is_some() {
        return Ok(());
    }
    grant(credential, sidecar, root, &store.clone()?, fresh, spawn)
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

pub(crate) fn kernel_stopped(forget: impl FnOnce() -> Result<(), NativeError>) {
    let _told = telling();
    if let Err(NativeError { code, .. }) = forget() {
        eprintln!("brain-shell: the kit keeps the stopped kernel's credential: {code}");
    }
}

pub(crate) trait Roster {
    fn act(&self, command: &SidecarCommand) -> Result<(), String>;
    fn fresh(&self) -> Result<String, String>;
}

struct Bundled;

impl Roster for Bundled {
    fn act(&self, command: &SidecarCommand) -> Result<(), String> {
        let revoking = command.args.iter().any(|word| word == "--principal-revoke");
        run(
            command,
            if revoking {
                NOT_REVOKED
            } else {
                TOKEN_UNREADABLE
            },
        )
    }

    fn fresh(&self) -> Result<String, String> {
        sidecar::generate_token()
            .map(|token| token[..NAME_DIGITS].to_string())
            .map_err(|_| TOKEN_UNREADABLE.to_string())
    }
}

pub(crate) struct Place {
    pub(crate) runs: Option<Store>,
    pub(crate) sidecar: PathBuf,
    pub(crate) data: PathBuf,
    pub(crate) store: Result<PathBuf, String>,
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

    pub(crate) fn root(&self) -> PathBuf {
        self.runs.unwrap_or(Store::Kernel).root(&self.data)
    }

    pub(crate) fn mint(&self, settings: Settings, roster: &impl Roster) -> Result<Minted, String> {
        mint(
            &self.sidecar,
            &self.root(),
            self.store.clone(),
            settings,
            || roster.fresh(),
            |command| roster.act(command),
        )
    }

    pub(crate) fn settle(
        &self,
        credential: &Credential,
        wanted: bool,
        roster: &impl Roster,
    ) -> Result<(), String> {
        if self.runs.is_none() && !wanted {
            return Ok(());
        }
        settle(
            credential,
            &self.sidecar,
            &self.root(),
            &self.store,
            wanted,
            || roster.fresh(),
            |command| roster.act(command),
        )
    }

    pub(crate) fn settle_the_rest(
        &self,
        settings: Settings,
        roster: &impl Roster,
    ) -> Result<(), String> {
        let act = |command: &SidecarCommand| roster.act(command);
        let mut done = Ok(());
        for store in STORES.into_iter().filter(|store| self.runs != Some(*store)) {
            for credential in [&READING, &TEXT, &INDEX] {
                let wanted = (credential.wanted)(settings);
                done = done.and(owe(credential, &store.root(&self.data), wanted));
            }
        }
        if self.runs.is_none() {
            return done;
        }
        let reading = if settings.intents {
            pay(&READING, &self.sidecar, &self.root(), &self.store, act)
        } else {
            self.settle(&READING, false, roster)
        };
        let index = self.settle(&INDEX, (INDEX.wanted)(settings), roster);
        done.and(reading).and(index)
    }

    pub(crate) fn arrive(
        &self,
        settings: Settings,
        roster: &impl Roster,
    ) -> Result<Minted, String> {
        let adopted = adopt(&self.sidecar, &self.data, |command| roster.act(command));
        let rest = self.settle_the_rest(settings, roster);
        let text = self.settle(&TEXT, (TEXT.wanted)(settings), roster);
        let minted = self.mint(settings, roster);
        adopted.and(rest).and(text).and(minted)
    }

    fn tell_the_kit(&self, kernel: &KernelState) -> Result<(), String> {
        let port = jobs::dial_port(crate::channel(), sidecar::active_port());
        let trust = proof::Trust::now();
        let told = for_the_kit(&self.store, port, &self.data, &self.root(), &trust)?;
        let Some((access, key)) = told else {
            return brain_shell_native::surface_off().map_err(|error| error.code);
        };
        hand_over(self.runs, kernel, || {
            brain_shell_native::surface_configure(
                access.port,
                &access.bearer,
                access.text_bearer.as_deref(),
                Some(&[key.told_to_the_kit()]),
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
            spotlight::follow(kernel, self.data.clone(), self.root(), changed, gate);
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

static ARRIVED: Mutex<Option<Store>> = Mutex::new(None);

pub(crate) fn come_to(
    last: &Mutex<Option<Store>>,
    runs: Option<Store>,
    forget: impl FnOnce() -> Result<(), NativeError>,
    arrive: impl FnOnce() -> Result<Minted, String>,
) -> Result<Minted, String> {
    let before = std::mem::replace(
        &mut *last.lock().unwrap_or_else(PoisonError::into_inner),
        runs,
    );
    if before == runs {
        return Ok(Minted::Kept);
    }
    let forgotten = {
        let _told = telling();
        forget().map_err(|error| error.code)
    };
    let arrived = if runs.is_some() {
        arrive()
    } else {
        Ok(Minted::Kept)
    };
    forgotten.and(arrived)
}

pub(crate) fn follow(app: &AppHandle, state: &str) {
    if !matches!(state, "ready" | "started" | "alreadyRunning") {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let _held = settling();
        let settled = Place::of(&app).and_then(|place| {
            let settings = settings_in(&place.data);
            let withdrawn = spotlight::withdraw(&place.data, settings);
            let settled = come_to(
                &ARRIVED,
                place.runs,
                brain_shell_native::surface_forget,
                || place.arrive(settings, &Bundled),
            );
            let told = place.tell_the_kit(app.state::<KernelState>().inner());
            place.keep_the_index(&app, false);
            told.and(withdrawn).and(settled)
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
    pub owed: bool,
}

impl Status {
    fn of(data: &Path) -> Self {
        let index = spotlight::load(data).ok().flatten().unwrap_or_default();
        Status {
            settings: settings_in(data),
            records: index.records.len(),
            full: index.is_full(),
            owed: is_owed(data),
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
            || place.mint(settings, &Bundled).map(drop),
            |wanted| place.settle(&TEXT, wanted, &Bundled),
            || spotlight::withdraw(&place.data, settings),
        );
        let turned = turned.and(place.settle_the_rest(settings_in(&place.data), &Bundled));
        if let Err(code) = place.tell_the_kit(app.state::<KernelState>().inner()) {
            eprintln!("brain-shell: the system surfaces' credential: {code}");
        }
        place.keep_the_index(&app, true);
        turned.map(|()| Status::of(&place.data))
    })
    .await
    .map_err(|_| "surface_set_failed".to_string())?
}
