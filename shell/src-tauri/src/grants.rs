use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

use crate::deep_link::is_uuid;
use crate::sidecar;

const LEDGER: &str = "grants";
const OWN_SUFFIX: &str = ".grant";
const MAX_LEDGER_ENTRIES: usize = 4_096;
const MAX_ROOT_BYTES: usize = 4_096;
const MAX_CODE_BYTES: usize = 64;
const MAX_ROW_BYTES: usize = 64 * 1024;
const MAX_LIST_BYTES: usize = 2 * 1024 * 1024;
const KERNEL_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

pub(crate) fn mark_own(ledger: &Path, id: &str, root: &str) -> Result<(), String> {
    if !is_uuid(id) || root.len() > MAX_ROOT_BYTES {
        return Err("grant_ledger_unwritable".to_string());
    }
    let path = ledger.join(format!("{id}{OWN_SUFFIX}"));
    let written = (|| -> std::io::Result<()> {
        fs::create_dir_all(ledger)?;
        fs::set_permissions(ledger, fs::Permissions::from_mode(0o700))?;
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        file.write_all(root.as_bytes())?;
        file.sync_all()
    })();
    written.map_err(|_| "grant_ledger_unwritable".to_string())
}

fn read_root(path: &Path) -> Option<String> {
    let mut root = String::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_ROOT_BYTES as u64 + 1)
        .read_to_string(&mut root)
        .ok()?;
    (root.len() <= MAX_ROOT_BYTES).then_some(root)
}

pub(crate) fn own_roots(ledger: &Path) -> BTreeMap<String, String> {
    let Ok(entries) = fs::read_dir(ledger) else {
        return BTreeMap::new();
    };
    entries
        .flatten()
        .take(MAX_LEDGER_ENTRIES)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let name = entry.file_name();
            let id = name.to_str()?.strip_suffix(OWN_SUFFIX)?.to_string();
            is_uuid(&id).then_some(())?;
            Some((id, read_root(&entry.path())?))
        })
        .collect()
}

pub(crate) fn walkable(rows: Vec<GrantRow>, own: &BTreeMap<String, String>) -> Vec<GrantRow> {
    rows.into_iter()
        .filter(|row| own.get(&row.id) == Some(&row.root))
        .collect()
}

pub(crate) fn ledger_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|dir| dir.join(LEDGER))
        .map_err(|_| "grant_ledger_unwritable".to_string())
}

fn bearer() -> Result<String, String> {
    crate::token::resolve_platform(std::env::var("BRAIN_SHELL_TOKEN").ok())
        .ok_or_else(|| "grant_unreachable".to_string())
}

fn refusal(answer: &sidecar::Answer) -> String {
    serde_json::from_str::<serde_json::Value>(&answer.body)
        .ok()
        .and_then(|body| body["error"]["code"].as_str().map(str::to_string))
        .filter(|code| {
            (1..=MAX_CODE_BYTES).contains(&code.len())
                && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        })
        .unwrap_or_else(|| "grant_refused".to_string())
}

fn ask(line: &str, json: Option<&str>, cap: usize) -> Result<sidecar::Answer, String> {
    sidecar::exchange(
        sidecar::active_port(),
        KERNEL_TIMEOUT,
        line,
        &bearer()?,
        json,
        cap,
    )
    .ok_or_else(|| "grant_unreachable".to_string())
}

pub(crate) fn record(ledger: &Path, root: &str, kind: Kind, via: &str) -> Result<GrantRow, String> {
    let body = json!({ "root": root, "kind": kind.as_str(), "via": via }).to_string();
    let answer = ask("POST /grants", Some(&body), MAX_ROW_BYTES)?;
    if answer.status != 201 {
        return Err(refusal(&answer));
    }
    let row: GrantRow =
        serde_json::from_str(&answer.body).map_err(|_| "grant_refused".to_string())?;
    mark_own(ledger, &row.id, root)?;
    Ok(row)
}

pub(crate) fn live(kind: Kind) -> Result<Vec<GrantRow>, String> {
    let answer = ask(
        &format!("GET /grants?kind={}", kind.as_str()),
        None,
        MAX_LIST_BYTES,
    )?;
    if !(200..300).contains(&answer.status) {
        return Err(refusal(&answer));
    }
    serde_json::from_str::<Listed>(&answer.body)
        .map(|listed| listed.grants)
        .map_err(|_| "grant_refused".to_string())
}

pub(crate) fn held(ledger: &Path, kind: Kind) -> Result<Vec<GrantRow>, String> {
    Ok(walkable(live(kind)?, &own_roots(ledger)))
}

fn kind_named(raw: &str) -> Result<Kind, String> {
    Kind::parse(raw).ok_or_else(|| "grant_kind_invalid".to_string())
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle, kind: String) -> Result<Option<PickedFolder>, String> {
    let kind = kind_named(&kind)?;
    tauri::async_runtime::spawn_blocking(move || {
        let ledger = ledger_dir(&app)?;
        let picked = app
            .dialog()
            .file()
            .blocking_pick_folder()
            .and_then(|path| path.into_path().ok());
        chosen(picked, |root| {
            record(&ledger, root, kind, "panel").map(|row| row.id)
        })
    })
    .await
    .map_err(|_| "grant_pick_failed".to_string())?
}

#[tauri::command]
pub async fn held_folders(app: AppHandle, kind: String) -> Result<Vec<GrantRow>, String> {
    let kind = kind_named(&kind)?;
    tauri::async_runtime::spawn_blocking(move || held(&ledger_dir(&app)?, kind))
        .await
        .map_err(|_| "grant_list_failed".to_string())?
}
