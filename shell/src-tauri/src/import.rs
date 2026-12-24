//! The workspace import's APP SIDE (the Settings surface's engine) — the
//! boundary that makes the D3 card's "import later from Settings" sentence
//! true. The merge core is the KERNEL's (`migrate_merge.rs`, run through the
//! bundled sidecar's `--import` offline mode); this module ONLY resolves the
//! paths, spawns the sidecar, and hands back the tool's OWN JSON report.
//! No SQL here, no schema knowledge here — the shell has no second path to
//! the store's bytes.
//!
//! ## The laws
//!
//! - **The source is fenced by grants.** The import reads a file inside a
//!   live workspace grant this app made: the OpenClaw workspace, recorded on
//!   first use, or a folder the person picked. A path outside them is
//!   refused before any process runs, so the webview can never point the
//!   tool at an arbitrary file.
//! - **The target is the app's own kernel store**, resolved the same way
//!   the service core resolves it (`<app_data_dir>/kernel/brain.db`) and
//!   required to EXIST (the tool refuses to create a target — the kernel's
//!   boot owns store creation).
//! - **The report is the tool's own JSON**, byte-for-byte what
//!   `--import` printed on stdout. A nonzero exit carries the state
//!   `refused` and the stderr tail — never a synthesized success.
//! - **Consent lives in the UI flow, the tool enforces it mechanically**:
//!   the report (the default) lands nothing; the commit must carry the
//!   report's own batch id (the tool refuses a stale one); the revert reads
//!   the batch receipt the commit wrote. This module never invents a batch
//!   id and never re-runs a commit the user did not name.
//! - **Bounded wait.** A wedged sidecar is killed at the deadline (the
//!   notarytool wedge lesson); the deadline is generous (a real 8.7k-row
//!   merge measured ~6 s) but finite.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::grants::{self, Kind, Light, Note, RefusedPath, Store};
use crate::jobs_report::{self, Job, JobReportError, Progress};
use crate::lines::{Line, Lines, Pipe, pump};
use crate::proof::{self, Bearer};
use crate::{sidecar, signature};

/// The documented OpenClaw workspace the D3 detection lists.
fn workspace_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    use tauri::Manager;
    let home = app
        .path()
        .home_dir()
        .map_err(|error| format!("home_dir: {error}"))?;
    Ok(home.join(".openclaw").join("workspace"))
}

pub(crate) fn admit_source(source: &str, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let path = PathBuf::from(source);
    if !path.is_absolute() {
        return Err("import_source_not_absolute".to_string());
    }
    let canon_source = path
        .canonicalize()
        .map_err(|_| "import_source_missing".to_string())?;
    if !roots.iter().any(|root| canon_source.starts_with(root)) {
        return Err("import_source_outside_workspace".to_string());
    }
    if !canon_source.is_file() {
        return Err("import_source_not_a_file".to_string());
    }
    Ok(canon_source)
}

const LEGACY_RECORDED: &str = "legacy_workspace";

pub(crate) fn first_use(
    ledger: &Path,
    root: Option<String>,
    record: impl FnOnce(&str) -> Result<(), String>,
) -> Result<(), String> {
    let marker = ledger.join(LEGACY_RECORDED);
    let Some(root) = root.filter(|_| !marker.exists()) else {
        return Ok(());
    };
    record(&root)?;
    std::fs::write(&marker, b"").map_err(|_| "grant_ledger_unwritable".to_string())
}

fn record_workspace(ledger: &Path, store: Option<Store>, root: &str) -> Result<(), String> {
    let kernel = grants::app_kernel()?;
    match grants::record(
        &kernel,
        ledger,
        store,
        root,
        Kind::Workspace,
        LEGACY_RECORDED,
    ) {
        Ok(_) => Ok(()),
        Err(code) if code == "grant_already_held" => grants::live(&kernel, Kind::Workspace)?
            .into_iter()
            .find(|row| row.root == root && row.via == LEGACY_RECORDED)
            .ok_or(code)
            .and_then(|row| {
                let note =
                    Note::new(root, Kind::Workspace, LEGACY_RECORDED).held_in(store, &row.id);
                grants::mark_own(ledger, &row.id, &note)
            }),
        Err(code) => Err(code),
    }
}

fn validate_source(app: &tauri::AppHandle, source: &str) -> Result<PathBuf, String> {
    let ledger = grants::ledger_dir(app)?;
    let workspace = workspace_dir(app)
        .ok()
        .and_then(|dir| grants::canonical_root(&dir).ok());
    let store = grants::store_of(app);
    first_use(&ledger, workspace, |root| {
        record_workspace(&ledger, store, root)
    })?;
    let roots: Vec<PathBuf> = grants::held(&grants::app_kernel()?, &ledger, Kind::Workspace)?
        .into_iter()
        .map(|row| PathBuf::from(row.root))
        .collect();
    admit_source(source, &roots)
}

/// The import target, resolved from the posture the app can VOUCH for.
///
/// MEASURED (2026-11-03): the shipped resolution hard-coded
/// `<app_data_dir>/kernel/brain.db` — the app posture's store — while the
/// kernel the app attaches to serves wherever ITS operator pointed it (the
/// service core resolves `BRAIN_DATA_ROOT` > `BRAIN_DB_PATH`'s parent > the
/// workspace default). On the operator's own machine the card named a file
/// that did not exist while the kernel served the workspace store: the
/// unserved-store defect, caught fail-closed only because the guessed path
/// happened to be absent. The resolution now follows the posture:
///
/// - `app` — the kernel this app spawns serves `<app_data_dir>/kernel/brain.db`;
/// - `service` — the kernel this app installs serves `<app_data_dir>/service/brain.db`;
/// - `external` (and any unrecognized marker) — REFUSED: a kernel the app
///   did not start keeps its store wherever its operator pointed it, and an
///   app-side guess is the defect itself. The card names the refusal.
///
/// The target must EXIST in the vouched postures — the kernel's boot owns
/// store creation; the import never creates one. A `service` marker whose
/// install root is absent is ALSO unresolved: the marker names a choice,
/// the install names a fact.
pub(crate) fn target_for(posture: &str, app_data_dir: &Path) -> Result<PathBuf, String> {
    let root = kernel_root(posture, app_data_dir)?;
    let db = root.join("brain.db");
    if !db.is_file() {
        return Err(format!(
            "import_target_missing: the {posture} posture's kernel has not booted its store \
             ({}) — the kernel's boot owns store creation; run the kernel first",
            db.display()
        ));
    }
    Ok(db)
}

pub(crate) fn kernel_root(posture: &str, app_data_dir: &Path) -> Result<PathBuf, String> {
    match posture {
        "app" => Ok(app_data_dir.join("kernel")),
        "service" => {
            let root = app_data_dir.join("service");
            if !root.is_dir() {
                return Err(
                    "import_target_unresolved: the service posture is chosen but this app has \
                     not installed its service — the kernel on the port was not started by this \
                     app, so the app cannot vouch for which store an import would land in"
                        .to_string(),
                );
            }
            Ok(root)
        }
        _ => Err(
            "import_target_unresolved: the attached kernel was not started by this app — \
             the app cannot vouch for which store an import would land in"
                .to_string(),
        ),
    }
}

fn app_data_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    use tauri::Manager;
    app.path()
        .app_data_dir()
        .map_err(|error| format!("app_data_dir: {error}"))
}

fn resolve_target(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let posture = crate::service::posture_load(app).posture;
    target_for(&posture, &app_data_dir(app)?)
}

/// The degenerate deployment refuses BY NAME: the fence directory may
/// contain the kernel's own store (the operator's machine serves
/// `~/.openclaw/workspace/brain.db` itself), and importing a store into
/// itself lands nothing while looking like an act. Both paths are compared
/// canonicalized — the source already is; the target exists by law.
pub(crate) fn ensure_distinct(source: &Path, target: &Path) -> Result<(), String> {
    let target_canon = target
        .canonicalize()
        .unwrap_or_else(|_| target.to_path_buf());
    if source == target_canon {
        return Err(
            "import_source_is_target: the chosen store IS the kernel's own — importing it into \
             itself lands nothing; pick one of the workspace's other stores"
                .to_string(),
        );
    }
    Ok(())
}

fn resolve_sidecar() -> Result<PathBuf, String> {
    signature::program(sidecar::SIDECAR_NAME)
        .map_err(|refusal| refusal.code("import_sidecar_missing").to_string())
}

/// What the Settings surface renders. `report` is the tool's OWN JSON
/// (parsed, so the webview reads fields — but never anything this module
/// computed about the store).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportOutcome {
    /// "planned" | "committed" | "reverted" | "refused"
    pub state: String,
    /// The tool's own JSON report (null only when the tool produced nothing
    /// parseable — then `stderr_tail` names why).
    pub report: Option<serde_json::Value>,
    /// The process exit code (present when the sidecar ran).
    pub exit_code: Option<i32>,
    /// The last stderr lines (progress/refusal text) — diagnosis only.
    pub stderr_tail: Vec<String>,
    pub job: Option<String>,
}

pub(crate) fn open_job(port: u16, bearer: Option<Bearer>) -> Option<Job> {
    jobs_report::start(port, &bearer?, "import")
        .inspect_err(|error| eprintln!("{}", error.code()))
        .ok()
}

fn noted(result: Result<(), JobReportError>) {
    if let Err(error) = result {
        eprintln!("{}", error.code());
    }
}

const STDERR_TAIL_LINES: usize = 12;
pub(crate) const MAX_REPORT_BYTES: usize = 8 * 1024 * 1024;

fn heard(line: Line, job: Option<&Job>, last: &mut Progress, tail: &mut VecDeque<String>) {
    let Line::Text(text) = line else { return };
    if let (Some(job), Some(progress)) = (job, jobs_report::map_line(&text)) {
        noted(jobs_report::report(job, &progress));
        *last = progress;
    }
    if tail.len() == STDERR_TAIL_LINES {
        tail.pop_front();
    }
    tail.push_back(text);
}

fn shell_job() -> Option<Job> {
    open_job(sidecar::active_port(), sidecar::own_bearer())
}

/// The bounded wait: run the sidecar to completion, cap the wall time.
pub(crate) fn run_sidecar(
    sidecar: &Path,
    args: &[String],
    deadline: Duration,
    job: Option<Job>,
) -> Result<ImportOutcome, String> {
    // The final argv decides the verb; the report's own verdict field is
    // the truth the UI renders.
    let done = match args.iter().position(|a| a == "--revert-batch") {
        Some(_) => "reverted",
        None if args.iter().any(|a| a == "--commit-batch") => "committed",
        None => "planned",
    };
    let mut command = std::process::Command::new(sidecar);
    command.args(args);
    run_child(command, deadline, job, done)
}

pub(crate) fn run_child(
    mut command: std::process::Command,
    deadline: Duration,
    job: Option<Job>,
    done: &str,
) -> Result<ImportOutcome, String> {
    let started = Instant::now();
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("import_spawn_failed: {error}"))?;

    let (to, from) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        pump(stdout, Pipe::Out, to.clone());
    }
    if let Some(stderr) = child.stderr.take() {
        pump(stderr, Pipe::Err, to.clone());
    }
    drop(to);

    let mut stderr_lines: VecDeque<String> = VecDeque::with_capacity(STDERR_TAIL_LINES);
    let mut stdout_bytes: Vec<u8> = Vec::new();
    let mut overflowed = false;
    let mut lines = Lines::default();
    let mut last = Progress::default();
    let mut drained = false;
    let status = loop {
        let Some(left) = deadline.checked_sub(started.elapsed()) else {
            let _ = child.kill();
            if let Some(job) = &job {
                noted(jobs_report::cancel(job));
            }
            return Err("import_timeout".to_string());
        };
        if drained {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => std::thread::sleep(left.min(Duration::from_millis(120))),
                Err(error) => return Err(format!("import_wait_failed: {error}")),
            }
            continue;
        }
        match from.recv_timeout(left) {
            Ok(Pipe::Out(bytes)) if stdout_bytes.len() + bytes.len() <= MAX_REPORT_BYTES => {
                stdout_bytes.extend_from_slice(&bytes)
            }
            Ok(Pipe::Out(_)) => overflowed = true,
            Ok(Pipe::Err(bytes)) => {
                for line in lines.push(&bytes) {
                    heard(line, job.as_ref(), &mut last, &mut stderr_lines);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => drained = true,
        }
    };
    if let Some(line) = lines.finish() {
        heard(line, job.as_ref(), &mut last, &mut stderr_lines);
    }
    let exit_code = status.code().unwrap_or(-1);
    if let Some(job) = &job {
        let error = (exit_code != 0).then(|| format!("import_exit_{exit_code}"));
        noted(jobs_report::finish(job, &last, error.as_deref()));
    }
    let state = if exit_code == 0 { done } else { "refused" };
    let report = if stdout_bytes.is_empty() || overflowed {
        None
    } else {
        serde_json::from_slice(&stdout_bytes).ok()
    };
    Ok(ImportOutcome {
        state: state.to_string(),
        report,
        exit_code: Some(exit_code),
        stderr_tail: stderr_lines.into(),
        job: job.map(|job| job.id),
    })
}

fn import_argv(
    sidecar: &Path,
    source: Option<&Path>,
    target: &Path,
    commit_batch: Option<&str>,
    revert_batch: Option<&str>,
) -> Vec<String> {
    let mut args = vec![sidecar.display().to_string(), "--import".to_string()];
    if let Some(source) = source {
        args.push("--source".to_string());
        args.push(source.display().to_string());
    }
    args.push("--dest".to_string());
    args.push(target.display().to_string());
    if let Some(batch) = commit_batch {
        args.push("--commit-batch".to_string());
        args.push(batch.to_string());
    }
    if let Some(batch) = revert_batch {
        args.push("--revert-batch".to_string());
        args.push(batch.to_string());
    }
    args
}

const IMPORT_DEADLINE: Duration = Duration::from_secs(300);

/// The report (the default act — lands nothing). `sourcePath` must name a
/// file inside the documented OpenClaw workspace.
pub fn report(app: &tauri::AppHandle, source_path: &str) -> Result<ImportOutcome, String> {
    let source = validate_source(app, source_path)?;
    let target = resolve_target(app)?;
    ensure_distinct(&source, &target)?;
    let sidecar = resolve_sidecar()?;
    let args = import_argv(&sidecar, Some(&source), &target, None, None);
    // argv[0] must not ride as an arg: rebuild without the program name.
    let args = args[1..].to_vec();
    run_sidecar(&sidecar, &args, IMPORT_DEADLINE, shell_job())
}

/// The commit — the batch id comes from the report the user SAW. The tool
/// refuses a stale id; this layer refuses an empty one before spending a
/// process on it.
pub fn commit(
    app: &tauri::AppHandle,
    source_path: &str,
    batch_id: &str,
) -> Result<ImportOutcome, String> {
    if batch_id.trim().is_empty() {
        return Err("import_batch_required".to_string());
    }
    let source = validate_source(app, source_path)?;
    let target = resolve_target(app)?;
    ensure_distinct(&source, &target)?;
    let sidecar = resolve_sidecar()?;
    let args = import_argv(
        &sidecar,
        Some(&source),
        &target,
        Some(batch_id.trim()),
        None,
    )[1..]
        .to_vec();
    run_sidecar(&sidecar, &args, IMPORT_DEADLINE, shell_job())
}

/// The reversal — reads only the target (and the receipt the commit wrote).
pub fn revert(app: &tauri::AppHandle, batch_id: &str) -> Result<ImportOutcome, String> {
    if batch_id.trim().is_empty() {
        return Err("import_batch_required".to_string());
    }
    let target = resolve_target(app)?;
    let sidecar = resolve_sidecar()?;
    let args = import_argv(&sidecar, None, &target, None, Some(batch_id.trim()))[1..].to_vec();
    run_sidecar(&sidecar, &args, IMPORT_DEADLINE, shell_job())
}

const FOLDER_DEADLINE: Duration = Duration::from_secs(3600);

pub(crate) fn folder_command(
    sidecar: &Path,
    root: &Path,
    port: u16,
    auth_file: &Path,
) -> sidecar::SidecarCommand {
    sidecar::SidecarCommand {
        program: sidecar.display().to_string(),
        args: vec![
            "--ingest-dir".to_string(),
            root.display().to_string(),
            "--progress".to_string(),
            "jsonl".to_string(),
        ],
        env: vec![
            (
                "AUTH_TOKEN_FILE".to_string(),
                auth_file.display().to_string(),
            ),
            ("BIND_PORT".to_string(), port.to_string()),
            (
                "BRAIN_PROOF_KEY_FILE".to_string(),
                auth_file
                    .with_file_name(proof::KEY_FILE)
                    .display()
                    .to_string(),
            ),
        ],
    }
}

pub(crate) fn folder_run<T>(
    live: &[grants::GrantRow],
    id: &str,
    run: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    let row = live
        .iter()
        .find(|row| row.id == id)
        .ok_or_else(|| "grant_not_live".to_string())?;
    run(Path::new(&row.root))
}

const MAX_REFUSED_REPORTED: usize = 1_000;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderOutcome {
    pub id: String,
    pub light: Light,
    pub errno: Option<i32>,
    pub run: Option<ImportOutcome>,
    pub unreported: Option<String>,
}

pub(crate) fn refused_of(run: &ImportOutcome) -> Vec<RefusedPath> {
    run.report
        .as_ref()
        .and_then(|report| Vec::<RefusedPath>::deserialize(&report["refused"]).ok())
        .unwrap_or_default()
        .into_iter()
        .take(MAX_REFUSED_REPORTED)
        .collect()
}

fn owned_kernel(app: &tauri::AppHandle) -> Result<(String, PathBuf), String> {
    let posture = crate::service::posture_load(app).posture;
    let kernel = kernel_root(&posture, &app_data_dir(app)?)?;
    Ok((posture, kernel))
}

fn folder(app: &tauri::AppHandle, id: &str) -> Result<FolderOutcome, String> {
    let wire = grants::app_kernel()?;
    let live = grants::held(&wire, &grants::ledger_dir(app)?, Kind::Workspace)?;
    folder_run(&live, id, |root| {
        crate::mirror::guard_import(&crate::mirror::dirs_of(app)?, root)?;
        let (_, kernel) = owned_kernel(app)?;
        let spec = folder_command(
            &resolve_sidecar()?,
            root,
            sidecar::active_port(),
            &kernel.join(sidecar::AUTH_FILE),
        );
        let (light, errno) = grants::light(root)?;
        let run = match light {
            Light::Reading => Some(run_child(
                sidecar::build_command(&spec),
                FOLDER_DEADLINE,
                shell_job(),
                "imported",
            )?),
            Light::Asking | Light::Blocked => {
                grants::PENDING.ask(id);
                None
            }
        };
        let refused = run.as_ref().map(refused_of).unwrap_or_default();
        let unreported = grants::report(&wire, id, light, errno, &refused).err();
        Ok(FolderOutcome {
            id: id.to_string(),
            light,
            errno,
            run,
            unreported,
        })
    })
}

#[tauri::command]
pub async fn import_folder(app: tauri::AppHandle, id: String) -> Result<FolderOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || folder(&app, &id))
        .await
        .map_err(|_| "import_folder_failed".to_string())?
}

fn restart_kernel(app: &tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    let (posture, _) = owned_kernel(app)?;
    let restarted = if posture == "service" {
        crate::service::service_kickstart(app)
            .map(drop)
            .map_err(|error| error.to_string())
    } else {
        let state = app.state::<sidecar::KernelState>();
        sidecar::shutdown(&state);
        app_restart_result(&sidecar::start(app, &state, false).state)
    };
    crate::rejoin_jobs(app);
    restarted
}

pub(crate) fn app_restart_result(state: &str) -> Result<(), String> {
    match state {
        "started" | "starting" => Ok(()),
        _ => Err("grant_restart_failed".to_string()),
    }
}

#[tauri::command]
pub async fn approve_folders(app: tauri::AppHandle, ids: Vec<String>) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        grants::PENDING.restart_once(&ids, || restart_kernel(&app))
    })
    .await
    .map_err(|_| "grant_restart_failed".to_string())?
}

/// One candidate the Settings surface offers BY NAME. The FULL path rides
/// the DTO so the webview passes back exactly what the core listed — the
/// UI never reconstructs a path (a guessable home is a second path to the
/// store's bytes).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportCandidateDto {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub modified_epoch: u64,
}

/// The detection-side listing the Settings surface offers BY NAME: the
/// workspace's candidate stores (metadata only — names, sizes, mtimes; the
/// contents are the user's). The same documented directory the installer's
/// D3 card reports.
pub fn workspace_candidates(app: &tauri::AppHandle) -> Result<Vec<ImportCandidateDto>, String> {
    let workspace = workspace_dir(app)?;
    let mut out = Vec::new();
    let entries =
        std::fs::read_dir(&workspace).map_err(|_| "import_workspace_missing".to_string())?;
    for entry in entries.flatten() {
        let path = entry.path();
        let is_db = path.extension().is_some_and(|ext| {
            let ext = ext.to_string_lossy().to_ascii_lowercase();
            ext == "db" || ext == "sqlite" || ext == "sqlite3"
        });
        if !is_db || !path.is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let modified_epoch = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        out.push(ImportCandidateDto {
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
            path: path.display().to_string(),
            size_bytes: meta.len(),
            modified_epoch,
        });
    }
    out.sort_by_key(|db| std::cmp::Reverse(db.size_bytes));
    Ok(out)
}
