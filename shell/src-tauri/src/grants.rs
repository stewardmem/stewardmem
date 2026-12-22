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

pub(crate) fn revoke_line(id: &str) -> Result<String, String> {
    if !is_uuid(id) {
        return Err("grant_unknown".to_string());
    }
    Ok(format!("DELETE /grants/{id}"))
}

pub(crate) fn forget_own(ledger: &Path, id: &str) -> Result<(), String> {
    if !is_uuid(id) {
        return Err("grant_unknown".to_string());
    }
    match fs::remove_file(ledger.join(format!("{id}{OWN_SUFFIX}"))) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err("grant_ledger_unwritable".to_string())
        }
        _ => Ok(()),
    }
}

pub(crate) fn revoke(ledger: &Path, id: &str) -> Result<(), String> {
    let answer = ask(&revoke_line(id)?, None, MAX_ROW_BYTES)?;
    if !(200..300).contains(&answer.status) {
        return Err(refusal(&answer));
    }
    forget_own(ledger, id)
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

    use super::{GrantRow, MAX_ROW_BYTES, ask, is_uuid, refusal};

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
pub async fn revoke_folder(app: AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || revoke(&ledger_dir(&app)?, &id))
        .await
        .map_err(|_| "grant_revoke_failed".to_string())?
}

#[cfg(not(feature = "mas"))]
#[tauri::command]
pub async fn read_folders(app: AppHandle) -> Result<Vec<FirstRead>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let ledger = ledger_dir(&app)?;
        let mut rows = held(&ledger, Kind::Workspace)?;
        rows.extend(held(&ledger, Kind::Coding)?);
        let tell = |id: &str, light, errno| report(id, light, errno, &[]);
        Ok(first_reads(rows, tell, &PENDING))
    })
    .await
    .map_err(|_| "grant_read_failed".to_string())?
}

#[tauri::command]
pub async fn held_folders(app: AppHandle, kind: String) -> Result<Vec<GrantRow>, String> {
    let kind = kind_named(&kind)?;
    tauri::async_runtime::spawn_blocking(move || held(&ledger_dir(&app)?, kind))
        .await
        .map_err(|_| "grant_list_failed".to_string())?
}
