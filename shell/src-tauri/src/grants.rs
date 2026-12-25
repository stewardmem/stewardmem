use std::collections::BTreeMap;
#[cfg(any(test, feature = "mas"))]
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

use crate::deep_link::is_uuid;
use crate::sidecar::{self, Kernel};

const LEDGER: &str = "grants";
const OWN_SUFFIX: &str = ".grant";
const BOOKMARK_SUFFIX: &str = ".bookmark";
#[cfg(any(test, feature = "mas"))]
const READ_ONLY_MARK: &str = "read-only:";
#[cfg(any(test, feature = "mas"))]
const MAX_BOOKMARK_BYTES: usize = 32 * 1024;
const MAX_LEDGER_ENTRIES: usize = 4_096;
const MAX_ROOT_BYTES: usize = 4_096;
const MAX_NOTE_BYTES: usize = 16 * 1024;
const MAX_CODE_BYTES: usize = 64;
const MAX_ROW_BYTES: usize = 64 * 1024;
const MAX_LIST_BYTES: usize = 2 * 1024 * 1024;
const KERNEL_TIMEOUT: Duration = Duration::from_secs(10);

static WRITING: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Workspace,
    Export,
    Coding,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Workspace => "workspace",
            Kind::Export => "export",
            Kind::Coding => "coding",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        [Kind::Workspace, Kind::Export, Kind::Coding]
            .into_iter()
            .find(|kind| kind.as_str() == raw)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Store {
    Kernel,
    Service,
}

impl Store {
    pub fn as_str(self) -> &'static str {
        match self {
            Store::Kernel => "kernel",
            Store::Service => "service",
        }
    }

    pub(crate) fn root(self, data: &Path) -> PathBuf {
        data.join(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    pub root: String,
    pub kind: Kind,
    pub via: String,
    pub ids: BTreeMap<Store, String>,
    pub removed: bool,
}

impl Note {
    pub fn new(root: &str, kind: Kind, via: &str) -> Self {
        Note {
            root: root.to_string(),
            kind,
            via: via.to_string(),
            ids: BTreeMap::new(),
            removed: false,
        }
    }

    pub(crate) fn held_in(mut self, store: Option<Store>, id: &str) -> Self {
        self.ids.extend(store.map(|store| (store, id.to_string())));
        self
    }

    fn is_sound(&self) -> bool {
        is_canonical(&self.root) && is_code(&self.via) && self.ids.values().all(|id| is_uuid(id))
    }
}

enum Own {
    Root(String),
    Note(Note),
}

impl Own {
    fn parse(text: &str) -> Option<Own> {
        if !text.starts_with('{') {
            return (text.len() <= MAX_ROOT_BYTES).then(|| Own::Root(text.to_string()));
        }
        serde_json::from_str::<Note>(text)
            .ok()
            .filter(Note::is_sound)
            .map(Own::Note)
    }

    fn root(&self) -> &str {
        match self {
            Own::Root(root) => root,
            Own::Note(note) => &note.root,
        }
    }

    fn held_ids(&self, file: &str) -> Vec<String> {
        match self {
            Own::Note(note) if note.removed => Vec::new(),
            Own::Note(note) => std::iter::once(file.to_string())
                .chain(note.ids.values().cloned())
                .collect(),
            Own::Root(_) => vec![file.to_string()],
        }
    }

    fn names(&self, file: &str, id: &str) -> bool {
        file == id || matches!(self, Own::Note(note) if note.ids.values().any(|held| held == id))
    }
}

fn is_code(text: &str) -> bool {
    (1..=MAX_CODE_BYTES).contains(&text.len())
        && text.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

fn is_canonical(root: &str) -> bool {
    root.len() <= MAX_ROOT_BYTES
        && root
            .strip_prefix('/')
            .is_some_and(|rest| rest.split('/').all(|part| !matches!(part, "" | "." | "..")))
}

fn writing() -> MutexGuard<'static, ()> {
    WRITING.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PickedFolder {
    pub root: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantRow {
    pub id: String,
    pub root: String,
    pub kind: String,
    pub via: String,
    #[serde(default)]
    pub light: Option<String>,
    #[serde(default)]
    pub light_errno: Option<i64>,
}

#[derive(Deserialize)]
struct Listed {
    grants: Vec<GrantRow>,
}

pub(crate) fn canonical_root(picked: &Path) -> Result<String, String> {
    picked
        .canonicalize()
        .ok()
        .filter(|path| path.is_dir())
        .and_then(|path| path.to_str().map(str::to_string))
        .filter(|root| root.len() <= MAX_ROOT_BYTES)
        .ok_or_else(|| "grant_root_not_canonical".to_string())
}

pub(crate) fn chosen(
    picked: Option<PathBuf>,
    record: impl FnOnce(&str) -> Result<String, String>,
) -> Result<Option<PickedFolder>, String> {
    let Some(picked) = picked else {
        return Ok(None);
    };
    let root = canonical_root(&picked)?;
    let id = record(&root)?;
    Ok(Some(PickedFolder { root, id }))
}

fn write_private(ledger: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let written = (|| -> std::io::Result<()> {
        fs::create_dir_all(ledger)?;
        fs::set_permissions(ledger, fs::Permissions::from_mode(0o700))?;
        let path = crate::mirror::place(ledger, name, bytes, 0o600)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
    })();
    written.map_err(|_| "grant_ledger_unwritable".to_string())
}

pub(crate) fn mark_own(ledger: &Path, id: &str, note: &Note) -> Result<(), String> {
    let text = serde_json::to_string(note)
        .ok()
        .filter(|text| is_uuid(id) && note.is_sound() && text.len() <= MAX_NOTE_BYTES)
        .ok_or_else(|| "grant_ledger_unwritable".to_string())?;
    write_private(ledger, &format!("{id}{OWN_SUFFIX}"), text.as_bytes())
}

pub(crate) fn read_capped(path: &Path, cap: usize) -> Option<String> {
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(cap as u64 + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() <= cap).then_some(text)
}

fn notes(ledger: &Path) -> (BTreeMap<String, Own>, Vec<String>) {
    let mut read = BTreeMap::new();
    let mut unreadable = Vec::new();
    let Ok(entries) = fs::read_dir(ledger) else {
        return (read, unreadable);
    };
    for entry in entries.flatten().take(MAX_LEDGER_ENTRIES) {
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|name| name.strip_suffix(OWN_SUFFIX))
            .filter(|id| is_uuid(id))
        else {
            continue;
        };
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let parsed = read_capped(&entry.path(), MAX_NOTE_BYTES)
            .as_deref()
            .and_then(Own::parse);
        if let Some(own) = parsed {
            read.insert(id.to_string(), own);
        } else {
            unreadable.push(id.to_string());
        }
    }
    (read, unreadable)
}

#[cfg(any(test, feature = "mas"))]
pub(crate) fn keep_bookmark(ledger: &Path, id: &str, bookmark: &str) -> Result<(), String> {
    if !is_uuid(id) || bookmark.len() > MAX_BOOKMARK_BYTES {
        return Err("grant_ledger_unwritable".to_string());
    }
    write_private(
        ledger,
        &format!("{id}{BOOKMARK_SUFFIX}"),
        bookmark.as_bytes(),
    )
}

#[cfg(any(test, feature = "mas"))]
pub(crate) fn sync_access(
    ledger: &Path,
    live: &[GrantRow],
    started: &mut BTreeSet<String>,
    start: impl Fn(&GrantRow, &str) -> Result<String, String>,
    stop: impl Fn(&str),
) -> Vec<(String, String)> {
    let bookmark = |id: &str| {
        is_uuid(id)
            .then(|| {
                read_capped(
                    &ledger.join(format!("{id}{BOOKMARK_SUFFIX}")),
                    MAX_BOOKMARK_BYTES,
                )
            })
            .flatten()
    };
    let gone: Vec<String> = started
        .iter()
        .filter(|id| !live.iter().any(|row| &row.id == *id) || bookmark(id).is_none())
        .cloned()
        .collect();
    for id in gone {
        stop(&id);
        started.remove(&id);
    }
    let mut refused = Vec::new();
    for row in live.iter().take(MAX_LEDGER_ENTRIES) {
        if started.contains(&row.id) {
            continue;
        }
        let Some(kept) = bookmark(&row.id) else {
            refused.push((row.id.clone(), "grant_bookmark_stale".to_string()));
            continue;
        };
        match start(row, &kept) {
            Ok(path) if path == row.root => {
                started.insert(row.id.clone());
            }
            opened => {
                stop(&row.id);
                let code = opened
                    .err()
                    .unwrap_or_else(|| "grant_bookmark_stale".to_string());
                refused.push((row.id.clone(), code));
            }
        }
    }
    refused
}

#[cfg(any(test, feature = "mas"))]
pub(crate) trait FolderKit {
    fn bookmark(&self, root: &str, read_only: bool) -> Result<String, String>;
    fn start(&self, id: &str, bookmark: &str) -> Result<(String, bool), String>;
    fn give_back(&self, picked: &Path);
}

#[cfg(any(test, feature = "mas"))]
fn keep_new_bookmark(
    kit: &impl FolderKit,
    ledger: &Path,
    id: &str,
    root: &str,
    read_only: bool,
) -> Result<String, String> {
    let made = kit.bookmark(root, read_only)?;
    let mark = if read_only { READ_ONLY_MARK } else { "" };
    keep_bookmark(ledger, id, &format!("{mark}{made}"))?;
    Ok(made)
}

#[cfg(any(test, feature = "mas"))]
pub(crate) fn open_kept(
    kit: &impl FolderKit,
    ledger: &Path,
    row: &GrantRow,
    kept: &str,
) -> Result<String, String> {
    let read_only = row.kind == Kind::Workspace.as_str();
    let marked = kept.strip_prefix(READ_ONLY_MARK);
    let (path, stale) = kit.start(&row.id, marked.unwrap_or(kept))?;
    let root = canonical_root(Path::new(&path)).map_err(|_| "grant_bookmark_stale")?;
    let too_wide = read_only && marked.is_none();
    if stale || too_wide {
        let made = keep_new_bookmark(kit, ledger, &row.id, &root, read_only)?;
        if too_wide {
            kit.start(&row.id, &made)?;
        }
    }
    Ok(root)
}

#[cfg(any(test, feature = "mas"))]
pub(crate) fn pick_kept(
    kit: &impl FolderKit,
    ledger: &Path,
    picked: Option<PathBuf>,
    kind: Kind,
    record: impl FnOnce(&str) -> Result<GrantRow, String>,
) -> Result<Option<PickedFolder>, String> {
    let panel = picked.clone();
    let mut made = String::new();
    let folder = chosen(picked, |root| {
        let row = record(root)?;
        made = keep_new_bookmark(kit, ledger, &row.id, root, kind == Kind::Workspace)?;
        Ok(row.id)
    });
    if let Some(panel) = panel {
        kit.give_back(&panel);
    }
    if let Ok(Some(folder)) = &folder {
        kit.start(&folder.id, &made)?;
    }
    folder
}

pub(crate) fn own_roots(ledger: &Path) -> BTreeMap<String, String> {
    notes(ledger)
        .0
        .iter()
        .flat_map(|(file, own)| {
            own.held_ids(file)
                .into_iter()
                .map(move |id| (id, own.root().to_string()))
        })
        .collect()
}

pub(crate) fn walkable(rows: Vec<GrantRow>, own: &BTreeMap<String, String>) -> Vec<GrantRow> {
    rows.into_iter()
        .filter(|row| own.get(&row.id) == Some(&row.root))
        .collect()
}

pub(crate) fn ledger_in(data: &Path) -> PathBuf {
    data.join(LEDGER)
}

pub(crate) fn ledger_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| ledger_in(&dir))
        .map_err(|_| "grant_ledger_unwritable".to_string())
}

pub(crate) fn panel(app: &AppHandle) -> Option<PathBuf> {
    app.dialog()
        .file()
        .blocking_pick_folder()
        .and_then(|path| path.into_path().ok())
}

pub(crate) fn app_kernel() -> Result<Kernel, String> {
    Kernel::app().ok_or_else(|| "grant_unreachable".to_string())
}

pub(crate) fn refusal_or(answer: &sidecar::Answer, fallback: &str) -> String {
    serde_json::from_str::<serde_json::Value>(&answer.body)
        .ok()
        .and_then(|body| body["error"]["code"].as_str().map(str::to_string))
        .filter(|code| is_code(code))
        .unwrap_or_else(|| fallback.to_string())
}

fn refusal(answer: &sidecar::Answer) -> String {
    refusal_or(answer, "grant_refused")
}

fn ask(
    kernel: &Kernel,
    line: &str,
    json: Option<&str>,
    cap: usize,
) -> Result<sidecar::Answer, String> {
    kernel
        .exchange(KERNEL_TIMEOUT, line, json, cap)
        .ok_or_else(|| "grant_unreachable".to_string())
}

pub(crate) trait GrantRoutes {
    fn list_grants(&self, kind: Option<Kind>) -> Result<Vec<GrantRow>, String>;
    fn post_grant(&self, root: &str, kind: Kind, via: &str) -> Result<GrantRow, String>;
    fn delete_grant(&self, id: &str) -> Result<(), String>;
}

impl GrantRoutes for Kernel {
    fn list_grants(&self, kind: Option<Kind>) -> Result<Vec<GrantRow>, String> {
        let line = kind.map_or_else(
            || "GET /grants".to_string(),
            |kind| format!("GET /grants?kind={}", kind.as_str()),
        );
        let answer = ask(self, &line, None, MAX_LIST_BYTES)?;
        if !(200..300).contains(&answer.status) {
            return Err(refusal(&answer));
        }
        serde_json::from_str::<Listed>(&answer.body)
            .map(|listed| listed.grants)
            .map_err(|_| "grant_refused".to_string())
    }

    fn post_grant(&self, root: &str, kind: Kind, via: &str) -> Result<GrantRow, String> {
        let body = json!({ "root": root, "kind": kind.as_str(), "via": via }).to_string();
        let answer = ask(self, "POST /grants", Some(&body), MAX_ROW_BYTES)?;
        if answer.status != 201 {
            return Err(refusal(&answer));
        }
        serde_json::from_str(&answer.body).map_err(|_| "grant_refused".to_string())
    }

    fn delete_grant(&self, id: &str) -> Result<(), String> {
        let answer = ask(self, &revoke_line(id)?, None, MAX_ROW_BYTES)?;
        if !(200..300).contains(&answer.status) {
            return Err(refusal(&answer));
        }
        Ok(())
    }
}

pub(crate) fn record(
    routes: &impl GrantRoutes,
    ledger: &Path,
    store: Option<Store>,
    root: &str,
    kind: Kind,
    via: &str,
) -> Result<GrantRow, String> {
    let row = routes.post_grant(root, kind, via)?;
    let note = Note::new(root, kind, via).held_in(store, &row.id);
    mark_own(ledger, &row.id, &note).map_err(|reason| take_back(routes, &row.id, reason))?;
    Ok(row)
}

fn take_back(routes: &impl GrantRoutes, id: &str, reason: String) -> String {
    match routes.delete_grant(id) {
        Ok(()) => reason,
        Err(_) => format!("grant_left: id {id}, reason {reason}"),
    }
}

pub(crate) fn live(routes: &impl GrantRoutes, kind: Kind) -> Result<Vec<GrantRow>, String> {
    routes.list_grants(Some(kind))
}

pub(crate) fn held(
    routes: &impl GrantRoutes,
    ledger: &Path,
    kind: Kind,
) -> Result<Vec<GrantRow>, String> {
    Ok(walkable(live(routes, kind)?, &own_roots(ledger)))
}

pub(crate) fn held_of(
    routes: &impl GrantRoutes,
    ledger: &Path,
    kind: Kind,
    id: &str,
) -> Result<Option<GrantRow>, String> {
    let ids = notes(ledger)
        .0
        .iter()
        .find(|(file, own)| own.names(file, id))
        .map(|(file, own)| own.held_ids(file))
        .unwrap_or_default();
    Ok(held(routes, ledger, kind)?
        .into_iter()
        .find(|row| ids.contains(&row.id)))
}

pub(crate) fn revoke_line(id: &str) -> Result<String, String> {
    if !is_uuid(id) {
        return Err("grant_unknown".to_string());
    }
    Ok(format!("DELETE /grants/{id}"))
}

fn forget_files(ledger: &Path, id: &str) -> Result<(), String> {
    for suffix in [BOOKMARK_SUFFIX, OWN_SUFFIX] {
        match fs::remove_file(ledger.join(format!("{id}{suffix}"))) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err("grant_ledger_unwritable".to_string());
            }
            _ => {}
        }
    }
    Ok(())
}

fn settle(ledger: &Path, id: &str, revoked_here: bool) -> Result<(), String> {
    if !is_uuid(id) {
        return Err("grant_unknown".to_string());
    }
    let _held = writing();
    let (read, unreadable) = notes(ledger);
    if unreadable.iter().any(|file| file == id) {
        return forget_files(ledger, id);
    }
    let Some((file, own)) = read.into_iter().find(|(file, own)| own.names(file, id)) else {
        return Ok(());
    };
    let Own::Note(mut note) = own else {
        return forget_files(ledger, &file);
    };
    if revoked_here {
        note.ids.retain(|_, held| held != id);
    }
    note.removed = true;
    if note.ids.is_empty() {
        forget_files(ledger, &file)
    } else {
        mark_own(ledger, &file, &note)
    }
}

pub(crate) fn forget_own(ledger: &Path, id: &str) -> Result<(), String> {
    settle(ledger, id, false)
}

pub(crate) fn revoke(routes: &impl GrantRoutes, ledger: &Path, id: &str) -> Result<(), String> {
    routes.delete_grant(id)?;
    settle(ledger, id, true)?;
    #[cfg(feature = "mas")]
    access::stop(id);
    Ok(())
}

#[cfg(feature = "mas")]
mod access {
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, MutexGuard};

    use super::{
        FolderKit, GrantRow, Kernel, Kind, PickedFolder, held, open_kept, pick_kept, sync_access,
    };

    static STARTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

    struct NativeKit;

    impl FolderKit for NativeKit {
        fn bookmark(&self, root: &str, read_only: bool) -> Result<String, String> {
            brain_shell_native::bookmark_store(root, read_only).map_err(stale)
        }

        fn start(&self, id: &str, bookmark: &str) -> Result<(String, bool), String> {
            brain_shell_native::access_start(id, bookmark)
                .map(|opened| (opened.path, opened.stale))
                .map_err(stale)
        }

        fn give_back(&self, picked: &Path) {
            let given = brain_shell_native::access_give_back(&picked.to_string_lossy());
            if let Err(error) = given {
                eprintln!(
                    "brain-shell: the folder panel's access was not given back: {}",
                    error.code
                );
            }
        }
    }

    fn started() -> MutexGuard<'static, BTreeSet<String>> {
        STARTED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn stale<T>(_: T) -> String {
        "grant_bookmark_stale".to_string()
    }

    fn release(id: &str) {
        if let Err(error) = brain_shell_native::access_stop(id) {
            eprintln!("brain-shell: folder access was not stopped: {}", error.code);
        }
    }

    pub(crate) fn stop(id: &str) {
        if started().remove(id) {
            release(id);
        }
    }

    pub(crate) fn pick(
        ledger: &Path,
        picked: Option<PathBuf>,
        kind: Kind,
        record: impl FnOnce(&str) -> Result<GrantRow, String>,
    ) -> Result<Option<PickedFolder>, String> {
        let folder = pick_kept(&NativeKit, ledger, picked, kind, record)?;
        started().extend(folder.iter().map(|folder| folder.id.clone()));
        Ok(folder)
    }

    pub(crate) fn sync(kernel: &Kernel, ledger: &Path) -> Result<Vec<(String, String)>, String> {
        let mut live: Vec<GrantRow> = Vec::new();
        for kind in [Kind::Workspace, Kind::Export, Kind::Coding] {
            live.extend(held(kernel, ledger, kind)?);
        }
        let start = |row: &GrantRow, kept: &str| open_kept(&NativeKit, ledger, row, kept);
        Ok(sync_access(ledger, &live, &mut started(), start, release))
    }
}

#[cfg(feature = "mas")]
pub(crate) fn keep_access(app: &AppHandle) {
    let synced = app_kernel()
        .and_then(|kernel| ledger_dir(app).and_then(|ledger| access::sync(&kernel, &ledger)));
    match synced {
        Ok(refused) => {
            for (id, code) in refused {
                eprintln!("brain-shell: folder {id}: {code}");
            }
        }
        Err(code) => eprintln!("brain-shell: folder access was not kept: {code}"),
    }
}

#[cfg(not(feature = "mas"))]
pub(crate) use sighting::{FirstRead, Light, PENDING, RefusedPath, first_reads, light, report};

#[cfg(not(feature = "mas"))]
pub(crate) mod sighting {
    use std::collections::VecDeque;
    use std::io::{self, Read};
    use std::path::Path;
    use std::sync::Mutex;

    use serde::{Deserialize, Serialize};
    use serde_json::json;

    use super::{GrantRow, Kernel, MAX_ROW_BYTES, ask, is_uuid, refusal};

    const EPERM: i32 = 1;
    const EACCES: i32 = 13;
    const MAX_LISTED: usize = 256;
    const MAX_PENDING: usize = 64;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "lowercase")]
    pub enum Light {
        Reading,
        Asking,
        Blocked,
    }

    impl Light {
        fn as_str(self) -> &'static str {
            match self {
                Light::Reading => "reading",
                Light::Asking => "asking",
                Light::Blocked => "blocked",
            }
        }
    }

    pub(crate) fn light_of(read: io::Result<()>) -> Result<(Light, Option<i32>), String> {
        let Err(error) = read else {
            return Ok((Light::Reading, None));
        };
        match error.raw_os_error() {
            Some(EPERM) => Ok((Light::Asking, Some(EPERM))),
            Some(EACCES) => Ok((Light::Blocked, Some(EACCES))),
            _ => Err("grant_light_unreadable".to_string()),
        }
    }

    fn one_read(root: &Path) -> io::Result<()> {
        let first = std::fs::read_dir(root)?
            .take(MAX_LISTED)
            .flatten()
            .find(|entry| {
                !entry.file_name().to_string_lossy().starts_with('.')
                    && entry.file_type().is_ok_and(|kind| kind.is_file())
            });
        let Some(entry) = first else {
            return Ok(());
        };
        std::fs::File::open(entry.path())?
            .read(&mut [0u8; 1])
            .map(drop)
    }

    pub(crate) fn light(root: &Path) -> Result<(Light, Option<i32>), String> {
        light_of(one_read(root))
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct RefusedPath {
        pub path: String,
        pub errno: i64,
    }

    pub(crate) fn report(
        kernel: &Kernel,
        id: &str,
        light: Light,
        errno: Option<i32>,
        refused: &[RefusedPath],
    ) -> Result<(), String> {
        if !is_uuid(id) {
            return Err("grant_not_live".to_string());
        }
        let mut body = json!({ "light": light.as_str(), "refused": refused });
        if let Some(errno) = errno {
            body["errno"] = json!(errno);
        }
        let answer = ask(
            kernel,
            &format!("POST /grants/{id}/report"),
            Some(&body.to_string()),
            MAX_ROW_BYTES,
        )?;
        if !(200..300).contains(&answer.status) {
            return Err(refusal(&answer));
        }
        Ok(())
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize)]
    pub struct FirstRead {
        pub id: String,
        pub light: Option<Light>,
        pub unreported: Option<String>,
    }

    pub(crate) fn first_reads(
        rows: Vec<GrantRow>,
        tell: impl Fn(&str, Light, Option<i32>) -> Result<(), String>,
        pending: &Pending,
    ) -> Vec<FirstRead> {
        rows.into_iter()
            .map(|row| {
                let seen = light(Path::new(&row.root)).ok();
                let told = seen.map(|(light, errno)| {
                    if light != Light::Reading {
                        pending.ask(&row.id);
                    }
                    tell(&row.id, light, errno)
                });
                FirstRead {
                    id: row.id,
                    light: seen.map(|(light, _)| light),
                    unreported: told.and_then(Result::err),
                }
            })
            .collect()
    }

    #[derive(Debug, Default)]
    pub struct Pending(Mutex<VecDeque<String>>);

    pub(crate) static PENDING: Pending = Pending(Mutex::new(VecDeque::new()));

    impl Pending {
        pub(crate) fn ask(&self, id: &str) {
            let mut pending = self
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if pending.iter().any(|held| held == id) {
                return;
            }
            if pending.len() == MAX_PENDING {
                pending.pop_front();
            }
            pending.push_back(id.to_string());
        }

        pub(crate) fn restart_once(
            &self,
            ids: &[String],
            restart: impl FnOnce() -> Result<(), String>,
        ) -> Result<bool, String> {
            let ids = &ids[..ids.len().min(MAX_PENDING)];
            let mut pending = self
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !pending.iter().any(|held| ids.contains(held)) {
                return Ok(false);
            }
            restart()?;
            pending.retain(|held| !ids.contains(held));
            Ok(true)
        }
    }
}

#[cfg(feature = "mas")]
pub(crate) fn store_of(_: &AppHandle) -> Option<Store> {
    None
}

#[cfg(not(feature = "mas"))]
pub(crate) use run_mode::{Reconciled, follow, follow_now, store_of};

#[cfg(not(feature = "mas"))]
pub(crate) mod run_mode {
    use std::path::{Path, PathBuf};

    use serde::Serialize;
    use tauri::{AppHandle, Manager};

    use super::{
        GrantRoutes, GrantRow, Kind, Note, Own, Store, app_kernel, forget_files, ledger_in,
        mark_own, notes, take_back, writing,
    };
    use crate::sidecar::{KernelState, child_alive};

    #[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
    pub struct Reconciled {
        pub recorded: Vec<String>,
        pub revoked: Vec<String>,
        pub refused: Vec<(String, String)>,
    }

    pub(crate) fn owned_store(posture: &str, holds_child: bool, data: &Path) -> Option<Store> {
        let root = crate::import::kernel_root(posture, data).ok()?;
        [Store::Kernel, Store::Service]
            .into_iter()
            .find(|store| root.ends_with(store.as_str()))
            .filter(|store| *store == Store::Service || holds_child)
    }

    pub(crate) fn follow_in(
        posture: &str,
        holds_child: bool,
        data: &Path,
        routes: &impl GrantRoutes,
    ) -> Option<Result<Reconciled, String>> {
        owned_store(posture, holds_child, data)
            .map(|store| reconcile(routes, &ledger_in(data), store))
    }

    pub(crate) fn reconcile(
        routes: &impl GrantRoutes,
        ledger: &Path,
        store: Store,
    ) -> Result<Reconciled, String> {
        let _held = writing();
        let live = routes.list_grants(None)?;
        let (read, unreadable) = notes(ledger);
        let mut done = Reconciled {
            refused: unreadable
                .into_iter()
                .map(|id| (id, "grant_note_unreadable".to_string()))
                .collect(),
            ..Reconciled::default()
        };
        for (file, own) in read {
            let followed = match own {
                Own::Root(root) => adopt(&live, ledger, store, &file, &root),
                Own::Note(note) => bring(routes, &live, ledger, store, &file, note, &mut done),
            };
            if let Err(code) = followed {
                done.refused.push((file, code));
            }
        }
        Ok(done)
    }

    fn adopt(
        live: &[GrantRow],
        ledger: &Path,
        store: Store,
        file: &str,
        root: &str,
    ) -> Result<(), String> {
        let Some((kind, via)) = live
            .iter()
            .find(|row| row.id == file && row.root == root)
            .and_then(|row| Some((Kind::parse(&row.kind)?, row.via.as_str())))
        else {
            return Ok(());
        };
        mark_own(
            ledger,
            file,
            &Note::new(root, kind, via).held_in(Some(store), file),
        )
    }

    fn bring(
        routes: &impl GrantRoutes,
        live: &[GrantRow],
        ledger: &Path,
        store: Store,
        file: &str,
        mut note: Note,
        done: &mut Reconciled,
    ) -> Result<(), String> {
        match (note.removed, note.ids.get(&store).cloned()) {
            (false, None) => {
                if let Some(row) = live
                    .iter()
                    .find(|row| row.id == file && row.root == note.root)
                {
                    note.ids.insert(store, row.id.clone());
                    return mark_own(ledger, file, &note);
                }
                let row = routes.post_grant(&note.root, note.kind, &note.via)?;
                note.ids.insert(store, row.id.clone());
                mark_own(ledger, file, &note)
                    .map_err(|reason| take_back(routes, &row.id, reason))?;
                done.recorded.push(row.id);
                Ok(())
            }
            (true, Some(id)) => {
                if live.iter().any(|row| row.id == id) {
                    routes.delete_grant(&id)?;
                    done.revoked.push(id);
                }
                note.ids.remove(&store);
                if note.ids.is_empty() {
                    forget_files(ledger, file)
                } else {
                    mark_own(ledger, file, &note)
                }
            }
            _ => Ok(()),
        }
    }

    fn standing(app: &AppHandle) -> Result<(String, bool, PathBuf), String> {
        let data = app
            .path()
            .app_data_dir()
            .map_err(|_| "grant_ledger_unwritable".to_string())?;
        let holds_child = child_alive(app.state::<KernelState>().inner());
        Ok((crate::service::posture_load(app).posture, holds_child, data))
    }

    pub(crate) fn store_of(app: &AppHandle) -> Option<Store> {
        let (posture, holds_child, data) = standing(app).ok()?;
        owned_store(&posture, holds_child, &data)
    }

    pub(crate) fn followed(app: &AppHandle) -> Result<Reconciled, String> {
        let (posture, holds_child, data) = standing(app)?;
        follow_in(&posture, holds_child, &data, &app_kernel()?)
            .unwrap_or_else(|| Ok(Reconciled::default()))
    }

    pub(crate) fn tell(done: &Result<Reconciled, String>) {
        match done {
            Ok(done) => {
                for id in &done.recorded {
                    eprintln!("brain-shell: folder {id}: recorded in this run mode's store");
                }
                for id in &done.revoked {
                    eprintln!("brain-shell: folder {id}: revoked in this run mode's store");
                }
                for (id, code) in &done.refused {
                    eprintln!("brain-shell: folder {id}: {code}");
                }
            }
            Err(code) => eprintln!("brain-shell: the folders did not follow the run mode: {code}"),
        }
    }

    pub(crate) fn follow_now(app: &AppHandle, state: &str) {
        if crate::opens_streams(state) {
            tell(&followed(app));
        }
    }

    pub(crate) fn follow(app: &AppHandle, state: &str) {
        if crate::opens_streams(state) {
            let app = app.clone();
            std::thread::spawn(move || tell(&followed(&app)));
        }
    }
}

fn kind_named(raw: &str) -> Result<Kind, String> {
    Kind::parse(raw).ok_or_else(|| "grant_kind_invalid".to_string())
}

pub(crate) fn offered(kind: Kind, channel: &str) -> Result<Kind, String> {
    if channel == "mas" && kind == Kind::Coding {
        return Err("not_in_this_edition".to_string());
    }
    Ok(kind)
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle, kind: String) -> Result<Option<PickedFolder>, String> {
    let kind = offered(kind_named(&kind)?, crate::channel())?;
    tauri::async_runtime::spawn_blocking(move || {
        let ledger = ledger_dir(&app)?;
        let record =
            |root: &str| record(&app_kernel()?, &ledger, store_of(&app), root, kind, "panel");
        #[cfg(feature = "mas")]
        {
            access::pick(&ledger, panel(&app), kind, record)
        }
        #[cfg(not(feature = "mas"))]
        {
            chosen(panel(&app), |root| record(root).map(|row| row.id))
        }
    })
    .await
    .map_err(|_| "grant_pick_failed".to_string())?
}

#[tauri::command]
pub async fn revoke_folder(app: AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || revoke(&app_kernel()?, &ledger_dir(&app)?, &id))
        .await
        .map_err(|_| "grant_revoke_failed".to_string())?
}

#[cfg(not(feature = "mas"))]
#[tauri::command]
pub async fn read_folders(app: AppHandle) -> Result<Vec<FirstRead>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let ledger = ledger_dir(&app)?;
        let kernel = app_kernel()?;
        let mut rows = held(&kernel, &ledger, Kind::Workspace)?;
        rows.extend(held(&kernel, &ledger, Kind::Coding)?);
        let tell = |id: &str, light, errno| report(&kernel, id, light, errno, &[]);
        Ok(first_reads(rows, tell, &PENDING))
    })
    .await
    .map_err(|_| "grant_read_failed".to_string())?
}

#[cfg(not(feature = "mas"))]
#[tauri::command]
pub async fn reconcile_folders(app: AppHandle) -> Result<Reconciled, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let done = run_mode::followed(&app);
        run_mode::tell(&done);
        done
    })
    .await
    .map_err(|_| "grant_reconcile_failed".to_string())?
}

#[tauri::command]
pub async fn held_folders(app: AppHandle, kind: String) -> Result<Vec<GrantRow>, String> {
    let kind = kind_named(&kind)?;
    tauri::async_runtime::spawn_blocking(move || held(&app_kernel()?, &ledger_dir(&app)?, kind))
        .await
        .map_err(|_| "grant_list_failed".to_string())?
}
