use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "macos")]
use dispatch2::{DispatchQoS, DispatchQueue, DispatchTime, GlobalQueueIdentifier};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::deep_link::is_uuid;
use crate::grants::{self, Kind, Store};
use crate::jobs::{self, Admit, Decoder, Gate, JobStreamError, Ticket};
use crate::jobs_report::{self, Progress};
use crate::sidecar::{self, Kernel};

const INDEX_FILE: &str = "mirror_index.json";
const INDEX_VERSION: u32 = 1;
const MAX_INDEX_BYTES: usize = 64 * 1024 * 1024;
const TMP_SUFFIX: &str = ".tmp";
const INDEX_MODE: u32 = 0o600;
const FILE_MODE: u32 = 0o600;
const MODE_BITS: u32 = 0o7777;
pub const MAX_FILE_BYTES: usize = 1024 * 1024;
const FILE_ANSWER_BYTES: usize = 2 * MAX_FILE_BYTES + 64 * 1024;
const PAGE_ANSWER_BYTES: usize = 1024 * 1024;
const PAGE: usize = 1_000;
const IN_FLIGHT: usize = 4;
const INDEX_EVERY: usize = 1_024;
const MAX_NAME_BYTES: usize = 180;
const MAX_STAMP_BYTES: usize = 128;
const KERNEL_TIMEOUT: Duration = Duration::from_secs(30);
const REPORT_EVERY: u64 = 64;
const PHASE: &str = "files";
pub const DEBOUNCE: Duration = Duration::from_secs(2);
pub const HOURLY: Duration = Duration::from_secs(60 * 60);
const RECONNECT_FIRST: Duration = Duration::from_secs(1);
const RECONNECT_MOST: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kept {
    pub path: String,
    pub updated: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub modified: u64,
    #[serde(default)]
    pub mode: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Last {
    pub at: i64,
    pub withheld: u64,
    pub unwritten: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Index {
    pub version: u32,
    pub grant_id: String,
    pub root: String,
    pub files: BTreeMap<i64, Kept>,
    #[serde(default)]
    pub last: Option<Last>,
}

impl Index {
    pub fn fresh(grant_id: &str, root: &str) -> Self {
        Index {
            version: INDEX_VERSION,
            grant_id: grant_id.to_string(),
            root: root.to_string(),
            files: BTreeMap::new(),
            last: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    pub ledger: PathBuf,
    pub index: PathBuf,
}

impl Dirs {
    pub fn under(data: &Path) -> Self {
        Dirs {
            ledger: grants::ledger_in(data),
            index: data.join(INDEX_FILE),
        }
    }
}

pub trait Ledger {
    fn record(&self, root: &str) -> Result<String, String>;
    fn revoke(&self, id: &str) -> Result<(), String>;
    fn imported(&self) -> Result<Vec<String>, String>;
    fn holds(&self, id: &str, root: &str) -> Result<bool, String>;
}

pub struct Grants<'a> {
    pub kernel: &'a Kernel,
    pub ledger: &'a Path,
    pub store: Option<Store>,
}

impl Ledger for Grants<'_> {
    fn record(&self, root: &str) -> Result<String, String> {
        grants::record(
            self.kernel,
            self.ledger,
            self.store,
            root,
            Kind::Export,
            "panel",
        )
        .map(|row| row.id)
    }

    fn revoke(&self, id: &str) -> Result<(), String> {
        let here = grants::held_of(self.kernel, self.ledger, Kind::Export, id)?
            .map_or_else(|| id.to_string(), |row| row.id);
        match grants::revoke(self.kernel, self.ledger, &here) {
            Err(code) if code == "not_found" => grants::forget_own(self.ledger, id),
            revoked => revoked,
        }
    }

    fn imported(&self) -> Result<Vec<String>, String> {
        Ok(grants::held(self.kernel, self.ledger, Kind::Workspace)?
            .into_iter()
            .map(|row| row.root)
            .collect())
    }

    fn holds(&self, id: &str, root: &str) -> Result<bool, String> {
        Ok(grants::held_of(self.kernel, self.ledger, Kind::Export, id)?
            .is_some_and(|row| row.root == root))
    }
}

fn corrupt() -> String {
    "mirror_index_corrupt".to_string()
}

pub fn load(path: &Path) -> Result<Option<Index>, String> {
    let Some(text) = grants::read_capped(path, MAX_INDEX_BYTES) else {
        return match fs::symlink_metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            _ => Err(corrupt()),
        };
    };
    serde_json::from_str::<Index>(&text)
        .ok()
        .filter(|index| index.version == INDEX_VERSION && is_uuid(&index.grant_id))
        .map(Some)
        .ok_or_else(corrupt)
}

pub(crate) fn place(dir: &Path, name: &str, bytes: &[u8], mode: u32) -> std::io::Result<PathBuf> {
    let target = dir.join(name);
    let tmp = dir.join(format!("{name}{TMP_SUFFIX}"));
    if fs::symlink_metadata(&tmp).is_ok_and(|meta| meta.is_file()) {
        fs::remove_file(&tmp)?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&tmp, &target));
    if written.is_err() {
        fs::remove_file(&tmp).ok();
    }
    written.map(|()| target)
}

pub fn save(path: &Path, index: &Index) -> Result<(), String> {
    let unwritable = || "mirror_index_unwritable".to_string();
    let dir = path.parent().ok_or_else(unwritable)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(unwritable)?;
    let json = serde_json::to_vec(index).map_err(|_| unwritable())?;
    fs::create_dir_all(dir)
        .and_then(|()| place(dir, name, &json, INDEX_MODE))
        .map(drop)
        .map_err(|_| unwritable())
}

fn escape() -> String {
    "mirror_path_escape".to_string()
}

fn linked(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

pub fn resolve_inside(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let plain = |path: &Path| {
        path.components()
            .all(|part| matches!(part, Component::Normal(_) | Component::RootDir))
    };
    let parts: Vec<_> = Path::new(relative).components().collect();
    if parts.is_empty()
        || !parts
            .iter()
            .all(|part| matches!(part, Component::Normal(_)))
        || !root.is_absolute()
        || !plain(root)
        || linked(root)
    {
        return Err(escape());
    }
    let mut at = root.to_path_buf();
    for part in parts {
        at.push(part);
        if linked(&at) {
            return Err(escape());
        }
    }
    Ok(at)
}

pub fn removable(index: &Index, id: i64) -> Result<Option<PathBuf>, String> {
    let kept = index
        .files
        .get(&id)
        .ok_or_else(|| "mirror_file_unknown".to_string())?;
    let path = resolve_inside(Path::new(&index.root), &kept.path)?;
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Ok(meta) if meta.is_file() => Ok(Some(path)),
        _ => Err("mirror_file_not_regular".to_string()),
    }
}

fn unlink(index: &Index, id: i64) -> Result<bool, String> {
    let Some(path) = removable(index, id)? else {
        return Ok(false);
    };
    fs::remove_file(path)
        .map(|()| true)
        .map_err(|_| "mirror_file_unremovable".to_string())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Stopped {
    pub removed: usize,
    pub left: usize,
}

fn leave(ledger: &impl Ledger, dirs: &Dirs, index: &Index) -> Result<Stopped, String> {
    let mut stopped = Stopped::default();
    let mut left = index.clone();
    for &id in index.files.keys() {
        match unlink(index, id) {
            Ok(removed) => {
                stopped.removed += usize::from(removed);
                left.files.remove(&id);
            }
            Err(_) => stopped.left += 1,
        }
    }
    save(&dirs.index, &left)?;
    ledger.revoke(&index.grant_id)?;
    Ok(stopped)
}

pub fn stop(ledger: &impl Ledger, dirs: &Dirs) -> Result<Stopped, String> {
    let Some(index) = load(&dirs.index)? else {
        return Ok(Stopped::default());
    };
    let stopped = leave(ledger, dirs, &index)?;
    match fs::remove_file(&dirs.index) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err("mirror_index_unwritable".to_string())
        }
        _ => Ok(stopped),
    }
}

pub fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

pub fn adopt(ledger: &impl Ledger, dirs: &Dirs, root: &str) -> Result<(), String> {
    let old = load(&dirs.index)?;
    if old.as_ref().is_some_and(|old| old.root == root) {
        return Ok(());
    }
    if ledger
        .imported()?
        .iter()
        .any(|imported| overlaps(Path::new(imported), Path::new(root)))
    {
        return Err("mirror_folder_imported".to_string());
    }
    let id = ledger.record(root)?;
    old.map_or(Ok(()), |old| leave(ledger, dirs, &old).map(drop))
        .and_then(|()| save(&dirs.index, &Index::fresh(&id, root)))
        .map_err(|reason| match ledger.revoke(&id) {
            Ok(()) => reason,
            Err(_) => format!("mirror_grant_left: id {id}, reason {reason}"),
        })
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: i64,
    pub updated: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<Entry>,
    pub withheld: u64,
    pub next_expiry: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fetched {
    pub id: i64,
    pub name: String,
    pub content: String,
}

pub trait Source: Sync {
    fn listing(&self) -> Result<Listing, String>;
    fn file(&self, id: i64) -> Result<Fetched, String>;
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    ids: Vec<Entry>,
    withheld: u64,
    next_cursor: Option<i64>,
    next_expiry: Option<i64>,
}

pub struct Wire<'a> {
    pub kernel: &'a Kernel,
}

fn too_large() -> String {
    "mirror_file_too_large".to_string()
}

fn unreachable() -> String {
    "mirror_unreachable".to_string()
}

fn named(name: &str, id: i64) -> bool {
    let Some(slug) = name.strip_suffix(&format!("-{id}.md")) else {
        return false;
    };
    name.len() <= MAX_NAME_BYTES
        && slug
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl Source for Wire<'_> {
    fn listing(&self) -> Result<Listing, String> {
        let invalid = || "mirror_manifest_invalid".to_string();
        let mut listing = Listing::default();
        let mut cursor = 0;
        loop {
            let line = format!("GET /ump/manifest?cursor={cursor}&limit={PAGE}&expiry=true");
            let answer = self
                .kernel
                .exchange(KERNEL_TIMEOUT, &line, None, PAGE_ANSWER_BYTES)
                .ok_or_else(unreachable)?;
            if answer.status != 200 {
                return Err(grants::refusal_or(&answer, "mirror_manifest_refused"));
            }
            let page: Page = answer
                .whole
                .then(|| serde_json::from_str(&answer.body).ok())
                .flatten()
                .filter(|page: &Page| {
                    page.ids
                        .iter()
                        .all(|entry| entry.id > cursor && entry.updated.len() <= MAX_STAMP_BYTES)
                })
                .ok_or_else(invalid)?;
            listing.withheld += page.withheld;
            listing.entries.extend(page.ids);
            listing.next_expiry = listing
                .next_expiry
                .into_iter()
                .chain(page.next_expiry)
                .min();
            match page.next_cursor {
                None => return Ok(listing),
                Some(next) if next > cursor => cursor = next,
                Some(_) => return Err(invalid()),
            }
        }
    }

    fn file(&self, id: i64) -> Result<Fetched, String> {
        let answer = self
            .kernel
            .exchange(
                KERNEL_TIMEOUT,
                &format!("GET /ump/file/{id}"),
                None,
                FILE_ANSWER_BYTES,
            )
            .ok_or_else(unreachable)?;
        if !answer.whole {
            return Err(too_large());
        }
        match answer.status {
            200 => {}
            404 => return Err("record_not_found".to_string()),
            _ => return Err(grants::refusal_or(&answer, "mirror_file_refused")),
        }
        serde_json::from_str::<Fetched>(&answer.body)
            .ok()
            .filter(|file| file.id == id && named(&file.name, id))
            .ok_or_else(|| "mirror_file_invalid".to_string())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub write: Vec<i64>,
    pub delete: Vec<i64>,
}

pub fn plan_sync(manifest: &[Entry], index: &Index) -> Plan {
    let current: BTreeMap<i64, &str> = manifest
        .iter()
        .map(|entry| (entry.id, entry.updated.as_str()))
        .collect();
    Plan {
        write: current
            .iter()
            .filter(|(id, updated)| {
                index
                    .files
                    .get(id)
                    .is_none_or(|kept| kept.updated != **updated)
            })
            .map(|(id, _)| *id)
            .collect(),
        delete: index
            .files
            .keys()
            .filter(|id| !current.contains_key(id))
            .copied()
            .collect(),
    }
}

fn on_disk(path: &Path) -> Option<(u64, u64, u32)> {
    let meta = fs::symlink_metadata(path)
        .ok()
        .filter(|meta| meta.is_file())?;
    let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((
        meta.len(),
        u64::try_from(modified.as_nanos()).ok()?,
        meta.permissions().mode() & MODE_BITS,
    ))
}

fn as_on_disk(index: &Index) -> Index {
    let root = Path::new(&index.root);
    let mut seen = index.clone();
    for kept in seen.files.values_mut() {
        let found = resolve_inside(root, &kept.path)
            .ok()
            .and_then(|path| on_disk(&path));
        if found != Some((kept.size, kept.modified, kept.mode)) {
            kept.updated.clear();
        }
    }
    seen
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pace {
    pub in_flight: usize,
    pub index_every: usize,
}

impl Default for Pace {
    fn default() -> Self {
        Pace {
            in_flight: IN_FLIGHT,
            index_every: INDEX_EVERY,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Synced {
    pub written: usize,
    pub deleted: usize,
    pub withheld: u64,
    pub refused: Vec<(i64, String)>,
    pub next_expiry: Option<i64>,
}

fn fetch_all(
    source: &impl Source,
    ids: &[i64],
    in_flight: usize,
    mut take: impl FnMut(i64, Result<Fetched, String>),
) {
    let next = AtomicUsize::new(0);
    let workers = in_flight.clamp(1, IN_FLIGHT).min(ids.len());
    std::thread::scope(|scope| {
        let (tx, rx) = mpsc::sync_channel(workers);
        for _ in 0..workers {
            let tx = tx.clone();
            let next = &next;
            scope.spawn(move || {
                while let Some(&id) = ids.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if tx.send((id, source.file(id))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for (id, fetched) in rx {
            take(id, fetched);
        }
    });
}

fn write_one(index: &Index, file: &Fetched, updated: &str) -> Result<Kept, String> {
    if file.content.len() > MAX_FILE_BYTES {
        return Err(too_large());
    }
    let root = Path::new(&index.root);
    let unwritable = || "mirror_file_unwritable".to_string();
    let target = resolve_inside(root, &file.name)?;
    resolve_inside(root, &format!("{}{TMP_SUFFIX}", file.name))?;
    place(root, &file.name, file.content.as_bytes(), FILE_MODE).map_err(|_| unwritable())?;
    let (size, modified, mode) = on_disk(&target).ok_or_else(unwritable)?;
    Ok(Kept {
        path: file.name.clone(),
        updated: updated.to_string(),
        size,
        modified,
        mode,
    })
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_secs()).ok())
        .unwrap_or_default()
}

pub fn sync(
    ledger: &impl Ledger,
    source: &impl Source,
    dirs: &Dirs,
    pace: Pace,
    mut progress: impl FnMut(u64, u64),
) -> Result<Synced, String> {
    let Some(mut index) = load(&dirs.index)? else {
        return Ok(Synced::default());
    };
    if !ledger.holds(&index.grant_id, &index.root)? {
        return Err("grant_not_live".to_string());
    }
    if !fs::symlink_metadata(&index.root).is_ok_and(|meta| meta.is_dir()) {
        return Err("mirror_folder_missing".to_string());
    }
    let listing = source.listing()?;
    let plan = plan_sync(&listing.entries, &as_on_disk(&index));
    let stamps: BTreeMap<i64, &str> = listing
        .entries
        .iter()
        .map(|entry| (entry.id, entry.updated.as_str()))
        .collect();
    let total = (plan.write.len() + plan.delete.len()) as u64;
    let mut synced = Synced {
        withheld: listing.withheld,
        next_expiry: listing.next_expiry,
        ..Synced::default()
    };
    let mut done = 0;
    for &id in &plan.delete {
        match unlink(&index, id) {
            Ok(_) => {
                index.files.remove(&id);
                synced.deleted += 1;
            }
            Err(code) => synced.refused.push((id, code)),
        }
        done += 1;
        progress(done, total);
    }
    let mut unsaved = 0;
    fetch_all(source, &plan.write, pace.in_flight, |id, fetched| {
        let stamp = stamps.get(&id).copied().unwrap_or_default();
        match fetched.and_then(|file| write_one(&index, &file, stamp)) {
            Ok(kept) => {
                let moved = index
                    .files
                    .get(&id)
                    .is_some_and(|old| old.path != kept.path);
                if moved && let Err(code) = unlink(&index, id) {
                    synced.refused.push((id, code));
                }
                index.files.insert(id, kept);
                synced.written += 1;
                unsaved += 1;
                if unsaved >= pace.index_every && save(&dirs.index, &index).is_ok() {
                    unsaved = 0;
                }
            }
            Err(code) => synced.refused.push((id, code)),
        }
        done += 1;
        progress(done, total);
    });
    index.last = Some(Last {
        at: now(),
        withheld: listing.withheld,
        unwritten: synced.refused.len() as u64,
    });
    save(&dirs.index, &index)?;
    Ok(synced)
}

fn reported(kernel: &Kernel, dirs: &Dirs) -> Result<Synced, String> {
    let ledger = Grants {
        kernel,
        ledger: &dirs.ledger,
        store: None,
    };
    let mut job: Option<Option<jobs_report::Job>> = None;
    let mut last = Progress::default();
    let synced = sync(
        &ledger,
        &Wire { kernel },
        dirs,
        Pace::default(),
        |done, total| {
            let open = job.get_or_insert_with(|| {
                jobs_report::start(kernel.port, &kernel.bearer, "mirror")
                    .inspect_err(|error| eprintln!("{}", error.code()))
                    .ok()
            });
            last = Progress {
                phase: PHASE.to_string(),
                done,
                total,
            };
            if let Some(open) = open
                && (done % REPORT_EVERY == 0 || done == total)
                && let Err(error) = jobs_report::report(open, &last)
            {
                eprintln!("{}", error.code());
            }
        },
    );
    if let Some(Some(open)) = &job
        && let Err(error) =
            jobs_report::finish(open, &last, synced.as_ref().err().map(String::as_str))
    {
        eprintln!("{}", error.code());
    }
    synced
}

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn one_at_a_time() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn choose_at(
    kernel: &Kernel,
    store: Option<Store>,
    dirs: &Dirs,
    picked: Option<PathBuf>,
) -> Result<Option<Status>, String> {
    let _held = one_at_a_time();
    let ledger = Grants {
        kernel,
        ledger: &dirs.ledger,
        store,
    };
    let chosen = grants::chosen(picked, |root| {
        adopt(&ledger, dirs, root).map(|()| root.to_string())
    })?;
    chosen.map(|_| status(dirs)).transpose()
}

pub fn sync_now(kernel: &Kernel, dirs: &Dirs) -> Result<Synced, String> {
    let _held = one_at_a_time();
    reported(kernel, dirs)
}

pub fn stop_now(kernel: &Kernel, dirs: &Dirs) -> Result<Stopped, String> {
    let _held = one_at_a_time();
    stop(
        &Grants {
            kernel,
            ledger: &dirs.ledger,
            store: None,
        },
        dirs,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nudge {
    Launch,
    Connected,
    Change,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trigger {
    due: Option<Instant>,
    hourly: Instant,
}

impl Trigger {
    pub fn new(now: Instant) -> Self {
        Trigger {
            due: None,
            hourly: now + HOURLY,
        }
    }

    pub fn nudge(&mut self, nudge: Nudge, now: Instant) {
        self.by(if nudge == Nudge::Change {
            now + DEBOUNCE
        } else {
            now
        });
    }

    pub fn by(&mut self, at: Instant) {
        self.due = Some(self.due.map_or(at, |due| due.min(at)));
    }

    pub fn wait(&self, now: Instant) -> Duration {
        self.due
            .map_or(self.hourly, |due| due.min(self.hourly))
            .saturating_duration_since(now)
    }

    pub fn fire(&mut self, now: Instant) -> bool {
        let due = self.due.is_some_and(|due| due <= now) || self.hourly <= now;
        if due {
            self.due = None;
            self.hourly = now + HOURLY;
        }
        due
    }
}

pub(crate) struct Wake {
    tx: Sender<Nudge>,
    waits_for: Option<i64>,
}

impl Wake {
    pub(crate) fn new(tx: &Sender<Nudge>) -> Self {
        Wake {
            tx: tx.clone(),
            waits_for: None,
        }
    }

    pub(crate) fn at(&mut self, next_expiry: Option<i64>) {
        let Some(last_second) = next_expiry.filter(|_| next_expiry != self.waits_for) else {
            return;
        };
        self.waits_for = next_expiry;
        let tx = self.tx.clone();
        let gone_in = last_second.saturating_sub(now()).saturating_add(1);
        by_the_clock(gone_in.max(0), move || {
            tx.send(Nudge::Change).ok();
        });
    }
}

#[cfg(target_os = "macos")]
fn by_the_clock(seconds: i64, work: impl FnOnce() + Send + 'static) {
    let when = DispatchTime::WALLTIME_NOW.time(seconds.saturating_mul(1_000_000_000));
    let quiet = GlobalQueueIdentifier::QualityOfService(DispatchQoS::Utility);
    if DispatchQueue::global_queue(quiet)
        .after(when, work)
        .is_err()
    {
        eprintln!("brain-shell: the next expiry is not waited for");
    }
}

#[cfg(not(target_os = "macos"))]
fn by_the_clock(seconds: i64, work: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(seconds.unsigned_abs()));
        work();
    });
}

pub fn follow_changes(
    kernel: &Kernel,
    ticket: Ticket,
    mut nudge: impl FnMut(Nudge) -> bool,
) -> JobStreamError {
    let mut decoder = Decoder::default();
    let mut heard = |event: &str, _: &str| {
        let sent = match event {
            "pending" => nudge(Nudge::Connected),
            "change" => nudge(Nudge::Change),
            "error" => return Err(JobStreamError::Refused),
            _ => true,
        };
        if sent {
            Ok(())
        } else {
            Err(JobStreamError::Closed)
        }
    };
    jobs::follow_path(
        kernel.port,
        &kernel.bearer,
        "/ump/subscribe",
        ticket,
        |bytes| decoder.frames(bytes, &mut heard),
    )
}

fn changes(kernel: impl Fn() -> Option<Kernel>, gate: &Gate, tx: &Sender<Nudge>) {
    let mut pause = RECONNECT_FIRST;
    let mut denied = None;
    while let Some(current) = kernel() {
        let opened = Instant::now();
        let admit = gate.admit(current.port);
        if admit == Admit::Stop {
            return;
        }
        if admit == Admit::Send && denied.as_ref() != Some(&current) {
            let mut gone = false;
            let end = follow_changes(&current, gate.ticket, |nudge| {
                gone = tx.send(nudge).is_err();
                !gone
            });
            if gone || end == JobStreamError::Stopped {
                return;
            }
            denied = (end == JobStreamError::Unauthorized).then_some(current);
        }
        pause = if opened.elapsed() >= RECONNECT_MOST {
            RECONNECT_FIRST
        } else {
            (pause * 2).min(RECONNECT_MOST)
        };
        std::thread::sleep(pause);
    }
}

pub fn chosen_kernel_gate() -> Gate {
    Gate::new(Ticket::now(&jobs::STREAMS), |_| true)
}

pub fn follow_folder(
    kernel: impl Fn() -> Option<Kernel> + Clone + Send + 'static,
    dirs: &Dirs,
    gate: Gate,
    tx: Sender<Nudge>,
    rx: &mpsc::Receiver<Nudge>,
    told: impl Fn(),
) {
    let index = dirs.index.clone();
    let mut wake = Wake::new(&tx);
    let kept = move || kernel().filter(|_| fs::symlink_metadata(&index).is_ok());
    follow_while(kept, gate, tx, rx, |kernel| {
        match sync_now(kernel, dirs) {
            Ok(synced) => {
                wake.at(synced.next_expiry);
                told();
            }
            Err(code) => eprintln!("brain-shell: the copy was not synced: {code}"),
        }
        None
    });
}

pub(crate) fn follow_while(
    kernel: impl Fn() -> Option<Kernel> + Clone + Send + 'static,
    gate: Gate,
    tx: Sender<Nudge>,
    rx: &mpsc::Receiver<Nudge>,
    mut act: impl FnMut(&Kernel) -> Option<Duration>,
) {
    let stream = kernel.clone();
    let nudges = tx.clone();
    let streaming = gate.clone();
    std::thread::spawn(move || changes(stream, &streaming, &nudges));
    let mut trigger = Trigger::new(Instant::now());
    trigger.nudge(Nudge::Launch, Instant::now());
    drop(tx);
    while kernel().is_some() && !gate.ticket.stopped() {
        match rx.recv_timeout(trigger.wait(Instant::now())) {
            Ok(nudge) => trigger.nudge(nudge, Instant::now()),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if !trigger.fire(Instant::now()) {
            continue;
        }
        let Some(current) = kernel() else {
            return;
        };
        match gate.admit(current.port) {
            Admit::Stop => return,
            Admit::Wait => trigger.by(Instant::now() + RECONNECT_MOST),
            Admit::Send => {
                if let Some(again) = act(&current) {
                    trigger.by(Instant::now() + again);
                }
            }
        }
    }
}

pub(crate) struct Runner {
    pub(crate) tx: Sender<Nudge>,
    pub(crate) kernel: Kernel,
    pub(crate) root: PathBuf,
    pub(crate) ticket: Ticket,
}

impl Runner {
    pub(crate) fn tell(&mut self, kernel: Kernel, root: &Path, changed: bool) -> bool {
        let news = changed || self.kernel != kernel || self.root != root;
        self.kernel = kernel;
        self.root = root.to_path_buf();
        !news || self.tx.send(Nudge::Launch).is_ok()
    }
}

pub(crate) struct Seat(Mutex<Option<Runner>>);

impl Seat {
    pub(crate) const fn empty() -> Self {
        Seat(Mutex::new(None))
    }

    pub(crate) fn held(&self) -> MutexGuard<'_, Option<Runner>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn kernel(&self) -> Option<Kernel> {
        self.held().as_ref().map(|runner| runner.kernel.clone())
    }

    pub(crate) fn seat(
        &self,
        kernel: Kernel,
        root: &Path,
        changed: bool,
        ticket: Ticket,
    ) -> Option<(Sender<Nudge>, mpsc::Receiver<Nudge>)> {
        let mut held = self.held();
        if let Some(runner) = held.as_mut()
            && !runner.ticket.stopped()
            && runner.tell(kernel.clone(), root, changed)
        {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        *held = Some(Runner {
            tx: tx.clone(),
            kernel,
            root: root.to_path_buf(),
            ticket,
        });
        Some((tx, rx))
    }

    pub(crate) fn leave(&self, ticket: &Ticket) {
        let mut held = self.held();
        if held.as_ref().is_some_and(|kept| kept.ticket.same(ticket)) {
            *held = None;
        }
    }
}

static COPYING: Seat = Seat::empty();

pub fn ensure(app: &AppHandle, channel: &str) {
    start(app, channel, false);
}

fn start(app: &AppHandle, channel: &str, kick: bool) {
    if !available() {
        return;
    }
    let Some(dirs) = dirs_of(app)
        .ok()
        .filter(|dirs| fs::symlink_metadata(&dirs.index).is_ok())
    else {
        return;
    };
    let port = jobs::dial_port(channel, sidecar::active_port());
    let Some(kernel) = port.and_then(|port| Kernel::app().map(|kernel| Kernel { port, ..kernel }))
    else {
        return;
    };
    let ticket = Ticket::now(&jobs::STREAMS);
    let trusted = app.clone();
    let gate = Gate::new(ticket, move |port| crate::trust::answers(&trusted, port));
    let page = app.clone();
    copy_on(&COPYING, kernel, dirs, gate, kick, move || {
        if let Err(error) = page.emit(SYNCED, ()) {
            eprintln!("mirror_emit_failed: {error}");
        }
    });
}

const SYNCED: &str = "mirror://synced";

pub(crate) fn copy_on(
    seat: &'static Seat,
    kernel: Kernel,
    dirs: Dirs,
    gate: Gate,
    kick: bool,
    told: impl Fn() + Send + 'static,
) {
    let ticket = gate.ticket;
    let Some((tx, rx)) = seat.seat(kernel, &dirs.index, kick, ticket) else {
        return;
    };
    std::thread::spawn(move || {
        follow_folder(|| seat.kernel(), &dirs, gate, tx, &rx, told);
        seat.leave(&ticket);
    });
}

pub fn record_at(index: Option<&Index>, path: &Path) -> Result<i64, String> {
    let unknown = || "mirror_file_unknown".to_string();
    let index = index.ok_or_else(unknown)?;
    let relative = path
        .strip_prefix(&index.root)
        .ok()
        .and_then(Path::to_str)
        .ok_or_else(unknown)?;
    index
        .files
        .iter()
        .find(|(_, kept)| kept.path == relative)
        .map(|(id, _)| *id)
        .ok_or_else(unknown)
}

pub fn opened(app: &AppHandle, url: &tauri::Url) -> Result<i64, String> {
    let path = url
        .to_file_path()
        .map_err(|()| "mirror_file_unknown".to_string())?;
    let path = path.canonicalize().unwrap_or(path);
    let dirs = dirs_of(app)?;
    record_at(load(&dirs.index)?.as_ref(), &path)
}

pub fn guard_import(dirs: &Dirs, root: &Path) -> Result<(), String> {
    match load(&dirs.index) {
        Ok(Some(index)) if overlaps(Path::new(&index.root), root) => {
            Err("mirror_folder_imported".to_string())
        }
        _ => Ok(()),
    }
}

pub fn mirror_on_store() -> bool {
    false
}

pub fn available() -> bool {
    cfg!(not(feature = "mas")) || mirror_on_store()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    pub available: bool,
    pub root: Option<String>,
    pub files: usize,
    pub last: Option<Last>,
}

pub fn status(dirs: &Dirs) -> Result<Status, String> {
    let index = load(&dirs.index)?;
    Ok(Status {
        available: available(),
        files: index.as_ref().map_or(0, |index| index.files.len()),
        last: index.as_ref().and_then(|index| index.last.clone()),
        root: index.map(|index| index.root),
    })
}

pub(crate) fn dirs_of(app: &AppHandle) -> Result<Dirs, String> {
    app.path()
        .app_data_dir()
        .map(|data| Dirs::under(&data))
        .map_err(|_| "mirror_index_unwritable".to_string())
}

fn unavailable() -> String {
    "mirror_unavailable".to_string()
}

#[tauri::command]
pub async fn mirror_choose(app: AppHandle) -> Result<Option<Status>, String> {
    if !available() {
        return Err(unavailable());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let dirs = dirs_of(&app)?;
        let kernel = grants::app_kernel()?;
        let store = grants::store_of(&app);
        let chosen = choose_at(&kernel, store, &dirs, grants::panel(&app))?;
        if chosen.is_some() {
            start(&app, crate::channel(), true);
        }
        Ok(chosen)
    })
    .await
    .map_err(|_| "mirror_choose_failed".to_string())?
}

#[tauri::command]
pub async fn mirror_stop(app: AppHandle) -> Result<Stopped, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let dirs = dirs_of(&app)?;
        stop_now(&grants::app_kernel()?, &dirs)
    })
    .await
    .map_err(|_| "mirror_stop_failed".to_string())?
}

#[tauri::command]
pub async fn mirror_status(app: AppHandle) -> Result<Status, String> {
    tauri::async_runtime::spawn_blocking(move || status(&dirs_of(&app)?))
        .await
        .map_err(|_| "mirror_status_failed".to_string())?
}
