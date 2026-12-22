use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::deep_link::is_uuid;
use crate::grants::{self, Kind};
use crate::sidecar::Kernel;

const INDEX_FILE: &str = "mirror_index.json";
const INDEX_VERSION: u32 = 1;
const MAX_INDEX_BYTES: usize = 64 * 1024 * 1024;
const TMP_SUFFIX: &str = ".tmp";
const INDEX_MODE: u32 = 0o600;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kept {
    pub path: String,
    pub updated: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Index {
    pub version: u32,
    pub grant_id: String,
    pub root: String,
    pub files: BTreeMap<i64, Kept>,
}

impl Index {
    pub fn fresh(grant_id: &str, root: &str) -> Self {
        Index {
            version: INDEX_VERSION,
            grant_id: grant_id.to_string(),
            root: root.to_string(),
            files: BTreeMap::new(),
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
}

impl Ledger for Grants<'_> {
    fn record(&self, root: &str) -> Result<String, String> {
        grants::record(self.kernel, self.ledger, root, Kind::Export, "panel").map(|row| row.id)
    }

    fn revoke(&self, id: &str) -> Result<(), String> {
        match grants::revoke(self.kernel, self.ledger, id) {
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
        Ok(grants::held(self.kernel, self.ledger, Kind::Export)?
            .iter()
            .any(|row| row.id == id && row.root == root))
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

fn place(dir: &Path, name: &str, bytes: &[u8], mode: u32) -> std::io::Result<PathBuf> {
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
    let adopted = old
        .map_or(Ok(()), |old| leave(ledger, dirs, &old).map(drop))
        .and_then(|()| save(&dirs.index, &Index::fresh(&id, root)));
    if adopted.is_err() {
        ledger.revoke(&id).ok();
    }
    adopted
}

pub fn guard_import(dirs: &Dirs, root: &Path) -> Result<(), String> {
    match load(&dirs.index) {
        Ok(Some(index)) if overlaps(Path::new(&index.root), root) => {
            Err("mirror_folder_imported".to_string())
        }
        _ => Ok(()),
    }
}

pub fn available() -> bool {
    cfg!(not(feature = "mas"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    pub available: bool,
    pub root: Option<String>,
    pub files: usize,
}

pub fn status(dirs: &Dirs) -> Result<Status, String> {
    let index = load(&dirs.index)?;
    Ok(Status {
        available: available(),
        files: index.as_ref().map_or(0, |index| index.files.len()),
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
        let ledger = Grants {
            kernel: &kernel,
            ledger: &dirs.ledger,
        };
        let picked = grants::chosen(grants::panel(&app), |root| {
            adopt(&ledger, &dirs, root).map(|()| root.to_string())
        })?;
        picked.map(|_| status(&dirs)).transpose()
    })
    .await
    .map_err(|_| "mirror_choose_failed".to_string())?
}

#[tauri::command]
pub async fn mirror_status(app: AppHandle) -> Result<Status, String> {
    tauri::async_runtime::spawn_blocking(move || status(&dirs_of(&app)?))
        .await
        .map_err(|_| "mirror_status_failed".to_string())?
}
