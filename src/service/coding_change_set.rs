//! The approval before the first write (stage C3 of the coding path in one
//! conversation): a coding run's change set becomes a proposal on the
//! existing review surface, and only an approval applies it to the user's
//! checkout.
//!
//! THE LAWS:
//! - The run works in a detached worktree; nothing it does reaches the
//!   user's files. At the run's end the kernel reads the worktree's change
//!   set (what `git` sees against the run's base), files it as a pending
//!   proposal of kind [`PROP_KIND_CODING_CHANGE_SET`], and the run ends.
//! - The model never sees the approval. It is a kernel state on the
//!   proposal row, decided by a human after the run has ended, so no
//!   prompt can talk its way past it.
//! - The kind is the kernel's: the ingest route refuses it, so an approval
//!   only ever applies what a run produced.
//! - The apply re-checks everything the approval could not see: the
//!   project is still registered (the root comes from the registry, never
//!   from the row), the worktree is still a run worktree of that root, its
//!   change set still digests to what was shown, the stored proposal names
//!   exactly the files the run changed (a change set is never editable; the
//!   bytes written are the staged blobs the digest covers), and the user's own file
//!   at each path is still the run's base. Any miss refuses by name and
//!   writes nothing.
//! - The writes go through the rooted seam, and the approval, its HITL
//!   tick and one audit row per applied file share ONE transaction. A
//!   write that fails, or a commit that fails, restores every file already
//!   written: the checkout ends as it was or as approved, never between.

use crate::agentloop::executor_impl::WorkspaceSeam;
use crate::service::chat_route::RegisteredProject;
use brain_engine_sdk::env::FsSeam as _;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The proposal kind a run's change set is filed under. Kernel-only.
pub const PROP_KIND_CODING_CHANGE_SET: &str = "coding_change_set";

/// More files than this in one run is not a change a person reviews in a
/// chat; the run's filing refuses by name instead.
pub const MAX_CHANGED_FILES: usize = 200;

/// What a file of the change set does to the checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
}

/// One file of a change set, by its path relative to the project root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    pub status: FileStatus,
}

/// A worktree's change set against the commit the run started from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeSet {
    /// The commit the run's worktree was cut from.
    pub base: String,
    pub files: Vec<ChangedFile>,
    /// The full binary diff, as `git` writes it.
    pub diff: String,
    /// sha256 (hex) of [`ChangeSet::diff`]: what the approval binds to.
    pub digest: String,
}

/// The proposal's content: what the reviewer is shown and what the apply
/// re-checks. The diff is a preview, bounded to the proposal seam's
/// ceiling; the digest covers the whole diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeSetBody {
    pub project: String,
    pub worktree: String,
    pub base: String,
    pub files: Vec<ChangedFile>,
    pub diff_digest: String,
    pub diff: String,
    pub diff_truncated: bool,
    /// The run's stop reason when it stopped before completing (wall cap,
    /// turn budget, cancel): the change may be half made. Absent when the
    /// run completed (hardening B5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
}

impl ChangeSetBody {
    pub(crate) fn added_text(&self) -> (String, bool) {
        let mut text: String = self
            .files
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let (mut sections, mut binary) = (0, false);
        for line in self.diff.lines() {
            if let Some(added) = line.strip_prefix('+') {
                text.push('\n');
                text.push_str(added);
            }
            sections += usize::from(line.starts_with("diff --git "));
            binary |= line == "GIT binary patch";
        }
        let whole = !self.diff_truncated && !binary && sections >= self.files.len();
        (text, whole)
    }
}

fn git_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let args: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsStr::new).collect();
    git_os(dir, &args)
}

fn git_os(dir: &Path, args: &[&std::ffi::OsStr]) -> Result<Vec<u8>, String> {
    let out = crate::service::chat_coding::git_command()
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(stderr
            .lines()
            .last()
            .unwrap_or("git failed")
            .trim()
            .to_owned());
    }
    Ok(out.stdout)
}

/// A run worktree's git, located from the project ROOT's repository and
/// never from the worktree's own `.git` file: the body could rewrite that
/// file to name a repository it built, whose config runs a command
/// (`core.fsmonitor`, filters, hooks) on the kernel's next `git add`.
/// Every kernel git call on a worktree passes these two paths explicitly.
struct RunGit {
    git_dir: PathBuf,
    work_tree: PathBuf,
}

impl RunGit {
    /// The worktree's admin directory under the root's common git dir:
    /// the `worktrees/<id>` entry whose `gitdir` file names this worktree.
    fn locate(root: &Path, worktree: &Path) -> Result<Self, String> {
        let common = git_bytes(
            root,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        let common = PathBuf::from(String::from_utf8_lossy(&common).trim());
        let entries = std::fs::read_dir(common.join("worktrees"))
            .map_err(|_| "the project has no worktrees".to_owned())?;
        for entry in entries.flatten() {
            let admin = entry.path();
            let Ok(named) = std::fs::read_to_string(admin.join("gitdir")) else {
                continue;
            };
            let named = Path::new(named.trim());
            if named.file_name().is_some_and(|n| n == ".git")
                && named.parent().is_some_and(|p| same_path(p, worktree))
            {
                return Ok(Self {
                    git_dir: admin,
                    work_tree: worktree.to_path_buf(),
                });
            }
        }
        Err("the worktree is not one of the project's".to_owned())
    }

    fn run(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        let mut pinned: Vec<std::ffi::OsString> = vec![
            "--git-dir".into(),
            self.git_dir.clone().into(),
            "--work-tree".into(),
            self.work_tree.clone().into(),
        ];
        pinned.extend(args.iter().map(std::ffi::OsString::from));
        let pinned: Vec<&std::ffi::OsStr> = pinned.iter().map(|a| a.as_os_str()).collect();
        git_os(&self.work_tree, &pinned)
    }
}

/// The `-z --name-status` grammar: `<status>\0<path>\0`, repeated. Renames
/// are off at the call site, so every entry is one status and one path.
fn parse_name_status(raw: &[u8]) -> Result<Vec<ChangedFile>, String> {
    let fields: Vec<&[u8]> = raw.split(|b| *b == 0).filter(|f| !f.is_empty()).collect();
    if !fields.len().is_multiple_of(2) {
        return Err("git name-status output is not status/path pairs".to_owned());
    }
    fields
        .chunks(2)
        .map(|pair| {
            let status = match pair[0].first() {
                Some(b'A') => FileStatus::Added,
                Some(b'M') | Some(b'T') => FileStatus::Modified,
                Some(b'D') => FileStatus::Deleted,
                other => {
                    return Err(format!(
                        "git reported a change this apply does not carry: {:?}",
                        other.map(|b| *b as char)
                    ));
                }
            };
            let path = String::from_utf8(pair[1].to_vec())
                .map_err(|_| "a changed path is not UTF-8".to_owned())?;
            Ok(ChangedFile { path, status })
        })
        .collect()
}

/// The worktree's change set: every change the run made (staged into the
/// WORKTREE's own index, never the user's), against the commit the
/// worktree was cut from.
///
/// Git is located from `root`, never from the worktree's `.git` file.
pub fn change_set(root: &Path, worktree: &Path) -> Result<ChangeSet, String> {
    let git = RunGit::locate(root, worktree)?;
    change_set_in(&git)
}

fn change_set_in(git: &RunGit) -> Result<ChangeSet, String> {
    git.run(&["add", "-A"])?;
    let base = String::from_utf8_lossy(&git.run(&["rev-parse", "HEAD"])?)
        .trim()
        .to_owned();
    let names = git.run(&[
        "diff",
        "--cached",
        "--no-renames",
        "-z",
        "--name-status",
        "HEAD",
    ])?;
    let files = parse_name_status(&names)?;
    let diff = git.run(&[
        "diff",
        "--cached",
        "--no-renames",
        "--binary",
        "--no-color",
        "--no-ext-diff",
        "HEAD",
    ])?;
    Ok(ChangeSet {
        base,
        files,
        digest: crate::ingest_document::sha256_hex(&diff),
        diff: String::from_utf8_lossy(&diff).into_owned(),
    })
}

/// The proposal's content for a change set, sized to the proposal seam's
/// ceiling: the diff preview shrinks until the whole body fits. Refused
/// when the file list alone cannot fit, or holds more than
/// [`MAX_CHANGED_FILES`].
pub fn proposal_body(
    project: &str,
    worktree: &Path,
    set: &ChangeSet,
    ceiling: usize,
    stopped: Option<&str>,
    job: Option<&str>,
) -> Result<String, String> {
    if set.files.len() > MAX_CHANGED_FILES {
        return Err(format!(
            "the run changed {} files; a change set holds at most {MAX_CHANGED_FILES}",
            set.files.len()
        ));
    }
    let mut keep = set.diff.chars().count();
    loop {
        let preview: String = set.diff.chars().take(keep).collect();
        let body = ChangeSetBody {
            project: project.to_owned(),
            worktree: worktree.to_string_lossy().into_owned(),
            base: set.base.clone(),
            files: set.files.clone(),
            diff_digest: set.digest.clone(),
            diff_truncated: keep < set.diff.chars().count(),
            diff: preview,
            stopped: stopped.map(str::to_owned),
            job: job.map(str::to_owned),
        };
        let text = serde_json::to_string(&body).map_err(|e| e.to_string())?;
        if text.chars().count() <= ceiling {
            return Ok(text);
        }
        if keep == 0 {
            return Err("the change set's file list does not fit a proposal".to_owned());
        }
        keep = keep.saturating_sub(keep.div_ceil(4).max(64));
    }
}

/// A short title for the review queue. A run that stopped early says so
/// first, so the reviewer reads the change as unfinished (hardening B5).
pub fn proposal_title(project: &str, files: usize, stopped: Option<&str>) -> String {
    match stopped {
        None => format!("A change to {project}: {files} file(s), from a coding run"),
        Some(reason) => format!(
            "An unfinished change to {project}: {files} file(s), from a coding run that \
             stopped early ({reason})"
        ),
    }
}

/// File the change set as a pending proposal, its `proposal_pending` audit
/// row in the same transaction. The body is screened first (a refused body
/// is never stored). Returns the id and the digest the
/// approval binds to (the review queue's own `content_digest`).
pub fn file_change_set(
    conn: &mut rusqlite::Connection,
    owner: &str,
    session: &str,
    project: &str,
    body: &str,
    files: usize,
    now: i64,
) -> Result<(i64, String), String> {
    let stopped: Option<String> = serde_json::from_str::<ChangeSetBody>(body)
        .ok()
        .and_then(|b| b.stopped);
    let title = proposal_title(project, files, stopped.as_deref());
    // The model wrote this diff: untrusted text, screened at write time like
    // every other. `Reject` is never stored; `Quarantine` is stored and the
    // review queue badges it at read time (the ingest law).
    // What the model wrote is screened as text: the paths and the diff's
    // added lines without their `+` marker (inside the JSON body newlines
    // are escaped, and the marker glued to a word hides it from the screen).
    let parsed: ChangeSetBody = serde_json::from_str(body).map_err(|e| e.to_string())?;
    if crate::screen::screen(&parsed.added_text().0, &title) == crate::screen::ScreenResult::Reject
    {
        return Err(
            "the change set holds text the injection screen refuses; nothing was filed".to_owned(),
        );
    }
    let producer: String = format!("chat-coding:{session}")
        .chars()
        .take(crate::service::review::MAX_PRODUCER_REF)
        .collect();
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let id = crate::service::review::insert_proposal(
        &tx,
        &crate::service::review::NewProposal {
            kind: PROP_KIND_CODING_CHANGE_SET,
            content: body,
            source: Some("chat-coding"),
            authority: None,
            observed_at: None,
            novelty: 1.0,
            conflict_with: None,
            salience: 0.5,
            created_at: now,
            source_prompt: None,
            owner: Some(owner),
            lint_json: None,
            domain: "global",
            title: Some(&title),
            derived_from: "agent",
            producer_ref: Some(&producer),
        },
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok((id, crate::workflow::channels::review_digest(body)))
}

/// Why an approval did not apply. Every variant writes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyError {
    /// The stored content is not a change set.
    Malformed(String),
    /// The project is no longer registered (or none are).
    Unregistered(String),
    /// The run's worktree is gone, or is not a run worktree of the root.
    WorkspaceGone,
    /// The worktree's change set no longer digests to what was shown.
    Drift,
    /// The stored proposal names a file the run did not change.
    PathUnknown(String),
    /// The user's own file at a path is no longer the run's base.
    Conflict(String),
    /// A file to write is not text (the seam writes text).
    NotText(String),
    /// The proposal is no longer pending.
    NotPending,
    /// The change is larger than the preview the reviewer was shown
    /// (`diff_truncated`): approving it would apply what nobody saw.
    Unseen,
    /// A write, a restore, the audit or the commit failed.
    Failed(String),
}

impl ApplyError {
    /// The wire's named code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Malformed(_) => "coding_change_set_malformed",
            Self::Unregistered(_) => "coding_project_unregistered",
            Self::WorkspaceGone => "coding_change_set_workspace_gone",
            Self::Drift => "coding_change_set_drift",
            Self::PathUnknown(_) => "coding_change_set_path_unknown",
            Self::Conflict(_) => "coding_change_set_conflict",
            Self::NotText(_) => "coding_change_set_not_text",
            Self::NotPending => "proposal_not_pending",
            Self::Unseen => "coding_change_set_unseen",
            Self::Failed(_) => "coding_change_set_apply_failed",
        }
    }

    /// The plain-language message: fixed strings, and the relative path a
    /// refusal is about. The internal cause of `Malformed` and `Failed` is
    /// for the log ([`ApplyError::detail`]), never the wire.
    pub fn message(&self) -> String {
        match self {
            Self::Malformed(_) => {
                "the stored change set cannot be read; nothing was written".to_owned()
            }
            Self::Unregistered(name) => {
                format!("{name:?} is no longer a registered project; nothing was written")
            }
            Self::WorkspaceGone => {
                "the run's copy of the project is gone; nothing was written".to_owned()
            }
            Self::Drift => {
                "the run's copy changed after it was shown; nothing was written".to_owned()
            }
            Self::PathUnknown(path) => {
                format!("{path} is not a file this run changed; nothing was written")
            }
            Self::Conflict(path) => {
                format!("{path} changed in your project since the run started; nothing was written")
            }
            Self::NotText(path) => {
                format!("{path} is not a text file; nothing was written")
            }
            Self::NotPending => "the proposal is no longer pending".to_owned(),
            Self::Unseen => "the change is larger than the review view shows; nothing was \
                             written. The run's copy is kept, so it can be applied by hand \
                             from git"
                .to_owned(),
            Self::Failed(_) => {
                "the change set was not applied; any file already written was restored".to_owned()
            }
        }
    }

    /// The internal cause, for the operator's log.
    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Malformed(why) | Self::Failed(why) => Some(why),
            _ => None,
        }
    }

    /// Whether the refusal is a 409 (the world moved) rather than a 400.
    pub fn is_conflict(&self) -> bool {
        matches!(
            self,
            Self::WorkspaceGone | Self::Drift | Self::Conflict(_) | Self::NotPending | Self::Unseen
        )
    }
}

impl std::fmt::Display for ApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message())
    }
}

/// What an approval applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub project: String,
    pub files: Vec<ChangedFile>,
}

fn same_path(a: &Path, b: &Path) -> bool {
    let ca = a.canonicalize().unwrap_or_else(|_| a.to_path_buf());
    let cb = b.canonicalize().unwrap_or_else(|_| b.to_path_buf());
    ca == cb
}

/// Is `worktree` a run worktree (`coding-run-*`) that `git` lists under
/// `root`? The row's path is never trusted alone.
pub fn is_run_worktree(root: &Path, worktree: &Path) -> bool {
    let named = worktree
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("coding-run-"));
    if !named || !worktree.is_dir() {
        return false;
    }
    let Ok(listed) = git_bytes(root, &["worktree", "list", "--porcelain"]) else {
        return false;
    };
    String::from_utf8_lossy(&listed)
        .lines()
        .filter_map(|l| l.strip_prefix("worktree "))
        .any(|p| same_path(Path::new(p.trim()), worktree))
}

/// The file's bytes at the run's base, read from the worktree's object
/// store (shared with the root). `None` when the base has no such file.
fn base_text(git: &RunGit, base: &str, path: &str) -> Option<Vec<u8>> {
    git.run(&["show", &format!("{base}:{path}")]).ok()
}

/// The staged blob for `path`. The `:0:` stage is always named: a bare
/// `:<path>` reads a path such as `0:README.md` as stage 0 of
/// `README.md`, which would write another file's bytes.
fn staged_bytes(git: &RunGit, path: &str) -> Result<Vec<u8>, String> {
    git.run(&["show", &format!(":0:{path}")])
}

/// A checkout file's bytes; `None` only when the file does not exist. Any
/// other read failure is an error: treating it as absent would let an
/// added file be written over something the kernel could not read.
fn checkout_bytes(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// One file of an approved apply: the new text (`None` deletes) and the
/// user's bytes before it (`None` = the file did not exist).
struct Step {
    file: ChangedFile,
    new_text: Option<String>,
    before: Option<Vec<u8>>,
}

/// Apply a change set on approval. Owns the approval's transaction: the
/// pending-to-approved CAS, the HITL tick and one audit row per applied
/// file land in it, the files are written through the rooted seam, and the
/// commit comes last. Every failure restores what was written.
pub fn apply_change_set(
    tx: rusqlite::Transaction<'_>,
    id: i64,
    content: &str,
    projects: &[RegisteredProject],
    actor: &str,
    now: i64,
) -> Result<Applied, ApplyError> {
    let body: ChangeSetBody =
        serde_json::from_str(content).map_err(|e| ApplyError::Malformed(e.to_string()))?;
    if body.files.is_empty() {
        return Err(ApplyError::Malformed(
            "the change set names no file".to_owned(),
        ));
    }
    // Hardening B5: an approval applies only what the reviewer could see.
    // A cut preview is refused before anything is read or written; the
    // proposal stays pending and the run's copy stays.
    if body.diff_truncated {
        return Err(ApplyError::Unseen);
    }
    let project = crate::service::chat_coding::resolve_project(&body.project, projects)
        .map_err(|_| ApplyError::Unregistered(body.project.clone()))?;
    let root = PathBuf::from(&project.root);
    let worktree = PathBuf::from(&body.worktree);
    if !is_run_worktree(&root, &worktree) {
        return Err(ApplyError::WorkspaceGone);
    }
    let git = RunGit::locate(&root, &worktree).map_err(|_| ApplyError::WorkspaceGone)?;
    let now_set = change_set_in(&git).map_err(ApplyError::Failed)?;
    if now_set.digest != body.diff_digest || now_set.base != body.base {
        return Err(ApplyError::Drift);
    }
    for file in &body.files {
        if !now_set.files.contains(file) {
            return Err(ApplyError::PathUnknown(file.path.clone()));
        }
    }
    // The approval binds to the whole digested set: a stored list naming
    // fewer files than the digest covers is not the set that was shown.
    if body.files.len() != now_set.files.len() {
        return Err(ApplyError::Drift);
    }

    // Read everything before writing anything: the new text from the
    // worktree, and the user's file checked against the run's base.
    let seam = WorkspaceSeam::new(&root);
    let mut plan: Vec<Step> = Vec::new();
    for file in &body.files {
        let current = checkout_bytes(&root.join(&file.path))
            .map_err(|e| ApplyError::Failed(format!("{}: {e}", file.path)))?;
        let base = base_text(&git, &body.base, &file.path);
        let unchanged = match file.status {
            FileStatus::Added => current.is_none(),
            FileStatus::Modified | FileStatus::Deleted => current.is_some() && current == base,
        };
        if !unchanged {
            return Err(ApplyError::Conflict(file.path.clone()));
        }
        let new_text = match file.status {
            FileStatus::Deleted => None,
            FileStatus::Added | FileStatus::Modified => {
                // The staged blob the digest covers, never a re-read of the
                // worktree file (which could move after the digest check).
                let bytes = staged_bytes(&git, &file.path)
                    .map_err(|e| ApplyError::Failed(format!("{}: {e}", file.path)))?;
                Some(String::from_utf8(bytes).map_err(|_| ApplyError::NotText(file.path.clone()))?)
            }
        };
        plan.push(Step {
            file: file.clone(),
            new_text,
            before: current,
        });
    }

    // The decision and its evidence, inside the approval's transaction.
    let n = crate::service::review::cas_proposal_approved(&tx, id, now, actor)
        .map_err(|e| ApplyError::Failed(e.to_string()))?;
    if n == 0 {
        return Err(ApplyError::NotPending);
    }
    let target = format!("proposal:{id}");
    for Step { file, .. } in &plan {
        crate::audit::record_tenant_checked(
            &tx,
            crate::audit::AuditKind::Workflow,
            actor,
            &target,
            crate::audit::AuditStatus::Ok,
            &format!(
                "coding_change_set applied {:?} {} to {}",
                file.status, file.path, project.name
            ),
            "global",
        )
        .map_err(|e| ApplyError::Failed(format!("audit: {e:?}")))?;
    }
    crate::audit::record_tenant_checked(
        &tx,
        crate::audit::AuditKind::Workflow,
        actor,
        &target,
        crate::audit::AuditStatus::Ok,
        &format!(
            "coding_change_set approved: {} file(s) to {}",
            plan.len(),
            project.name
        ),
        "global",
    )
    .map_err(|e| ApplyError::Failed(format!("audit: {e:?}")))?;

    // The writes, through the rooted seam; restore on any failure.
    let mut written: Vec<&Step> = Vec::new();
    for step in &plan {
        let result = match &step.new_text {
            Some(text) => seam.write(&step.file.path, text),
            None => seam.remove(&step.file.path),
        };
        if let Err(e) = result {
            restore_written(&root, &written);
            return Err(ApplyError::Failed(format!("{}: {e:?}", step.file.path)));
        }
        written.push(step);
    }
    if let Err(e) = tx.commit() {
        restore_written(&root, &written);
        return Err(ApplyError::Failed(format!("commit: {e}")));
    }
    if let Err(e) = crate::service::chat_coding::remove_worktree(&root, &worktree) {
        tracing::warn!("an applied run's worktree was not removed: {e}");
    }
    Ok(Applied {
        project: project.name.clone(),
        files: body.files,
    })
}

/// Put back what an interrupted apply wrote: each file to the bytes it
/// held before, an added file removed. A restore that fails is named in
/// the log; the caller's error already names the apply's failure.
fn restore_written(root: &Path, written: &[&Step]) {
    for Step { file, before, .. } in written.iter().rev() {
        let target = root.join(&file.path);
        let result = match before {
            Some(bytes) => std::fs::write(&target, bytes),
            None => std::fs::remove_file(&target),
        };
        if let Err(e) = result {
            tracing::error!(
                "an interrupted change set could not restore {}: {e}",
                file.path
            );
        }
    }
}

fn filed_body(conn: &rusqlite::Connection, id: i64) -> Option<ChangeSetBody> {
    let content: String = conn
        .query_row(
            "SELECT content FROM proposals WHERE id = ?1 AND kind = ?2",
            rusqlite::params![id, PROP_KIND_CODING_CHANGE_SET],
            |r| r.get(0),
        )
        .ok()?;
    serde_json::from_str(&content).ok()
}

pub fn job_of(conn: &rusqlite::Connection, id: i64) -> Option<String> {
    filed_body(conn, id)?.job
}

pub fn jobs_under_review(
    conn: &rusqlite::Connection,
) -> rusqlite::Result<std::collections::HashSet<String>> {
    let mut stmt =
        conn.prepare("SELECT content FROM proposals WHERE kind = ?1 AND status = 'pending'")?;
    let bodies = stmt
        .query_map([PROP_KIND_CODING_CHANGE_SET], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(bodies
        .iter()
        .filter_map(|text| serde_json::from_str::<ChangeSetBody>(text).ok()?.job)
        .collect())
}

/// A rejected or expired change set's worktree, removed. Called after the
/// rejection or the TTL expiry committed; any other kind or an unreadable row
/// is left alone. When the project is no longer registered, or its git does
/// not list the worktree, the user's repository is not opened: only the copy
/// itself goes, and only when [`remove_run_copy`] knows it as a run's.
pub fn discard_rejected(conn: &rusqlite::Connection, id: i64) {
    let Some(body) = filed_body(conn, id) else {
        return;
    };
    let projects = match crate::service::grants::registered_projects(conn) {
        Ok(projects) => projects,
        Err(e) => {
            tracing::warn!("a rejected run's project was not looked up: {e}");
            return;
        }
    };
    let worktree = PathBuf::from(&body.worktree);
    if let Ok(project) = crate::service::chat_coding::resolve_project(&body.project, &projects) {
        let root = PathBuf::from(&project.root);
        if is_run_worktree(&root, &worktree) {
            match crate::service::chat_coding::remove_worktree(&root, &worktree) {
                Ok(()) => return,
                Err(e) => tracing::warn!("a rejected run's worktree was not removed: {e}"),
            }
        }
    }
    if let Err(e) = crate::service::chat_coding::remove_run_copy(&std::env::temp_dir(), &worktree) {
        tracing::warn!("a rejected run's copy was not removed: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_status_reads_added_modified_and_deleted() {
        let raw = b"A\0new.txt\0M\0src/a.rs\0D\0old.md\0T\0link\0";
        let files = parse_name_status(raw).expect("parses");
        assert_eq!(
            files,
            vec![
                ChangedFile {
                    path: "new.txt".into(),
                    status: FileStatus::Added
                },
                ChangedFile {
                    path: "src/a.rs".into(),
                    status: FileStatus::Modified
                },
                ChangedFile {
                    path: "old.md".into(),
                    status: FileStatus::Deleted
                },
                ChangedFile {
                    path: "link".into(),
                    status: FileStatus::Modified
                },
            ]
        );
        assert!(
            parse_name_status(b"R100\0a\0").is_err(),
            "a rename is not carried"
        );
    }

    #[test]
    fn the_body_fits_the_ceiling_and_says_when_the_preview_is_cut() {
        let set = ChangeSet {
            base: "abc".into(),
            files: vec![ChangedFile {
                path: "a.txt".into(),
                status: FileStatus::Added,
            }],
            diff: "x".repeat(20_000),
            digest: "d".repeat(64),
        };
        let body = proposal_body(
            "proj",
            Path::new("/tmp/coding-run-1"),
            &set,
            10_000,
            None,
            None,
        )
        .expect("fits");
        assert!(body.chars().count() <= 10_000);
        let parsed: ChangeSetBody = serde_json::from_str(&body).expect("json");
        assert!(parsed.diff_truncated);
        assert_eq!(
            parsed.diff_digest, set.digest,
            "the digest covers the whole diff"
        );

        let small = ChangeSet {
            diff: "tiny".into(),
            ..set
        };
        let body = proposal_body(
            "proj",
            Path::new("/tmp/coding-run-1"),
            &small,
            10_000,
            None,
            None,
        )
        .expect("fits");
        let parsed: ChangeSetBody = serde_json::from_str(&body).expect("json");
        assert!(!parsed.diff_truncated);
        assert_eq!(parsed.diff, "tiny");
    }

    /// Hardening B5: a change set from a run that stopped early (wall
    /// cap, turn budget, cancel) says so in its body and in the title the
    /// review queue shows; a completed run's does not.
    #[test]
    fn a_stopped_runs_change_set_says_it_is_unfinished() {
        let set = ChangeSet {
            base: "abc".into(),
            files: vec![ChangedFile {
                path: "a.txt".into(),
                status: FileStatus::Added,
            }],
            diff: "tiny".into(),
            digest: "d".repeat(64),
        };
        let body = proposal_body(
            "proj",
            Path::new("/tmp/coding-run-1"),
            &set,
            10_000,
            Some("Paused"),
            None,
        )
        .expect("fits");
        let parsed: ChangeSetBody = serde_json::from_str(&body).expect("json");
        assert_eq!(parsed.stopped.as_deref(), Some("Paused"));
        let title = proposal_title("proj", 1, parsed.stopped.as_deref());
        assert!(title.starts_with("An unfinished change to proj"), "{title}");
        assert!(title.contains("stopped early (Paused)"), "{title}");
        let done = proposal_body(
            "proj",
            Path::new("/tmp/coding-run-1"),
            &set,
            10_000,
            None,
            None,
        )
        .expect("fits");
        let parsed: ChangeSetBody = serde_json::from_str(&done).expect("json");
        assert_eq!(parsed.stopped, None);
        assert!(!done.contains("stopped"), "no key when it finished: {done}");
        assert_eq!(
            proposal_title("proj", 1, None),
            "A change to proj: 1 file(s), from a coding run"
        );
    }

    /// A checkout file the kernel cannot read is an error, never "absent":
    /// an absent file is what lets an added file be written.
    #[test]
    fn an_unreadable_checkout_file_is_not_absent() {
        let dir = tempfile::TempDir::new().expect("tmp");
        assert_eq!(
            checkout_bytes(&dir.path().join("missing.txt")).expect("absent is fine"),
            None
        );
        std::fs::create_dir(dir.path().join("a_dir")).expect("mkdir");
        assert!(
            checkout_bytes(&dir.path().join("a_dir")).is_err(),
            "a path that exists but cannot be read is refused"
        );
    }

    #[test]
    fn a_rejected_run_of_a_project_no_longer_registered_leaves_no_copy() {
        let _env = crate::test_support::lock_env();
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut conn = rusqlite::Connection::open_in_memory().expect("store");
        crate::migration::run_migration(&mut conn, 0).expect("migration");
        let key = crate::service::chat_coding::next_run_key();
        let copy = std::env::temp_dir().join(format!("coding-run-{key}"));
        std::fs::create_dir(&copy).expect("copy");
        std::fs::write(copy.join("plan.md"), "the user's text").expect("file");
        let set = ChangeSet {
            base: "abc".into(),
            files: Vec::new(),
            digest: "d".into(),
            diff: String::new(),
        };
        let body = proposal_body(
            "a project that was removed",
            &copy,
            &set,
            10_000,
            None,
            None,
        )
        .expect("body");
        conn.execute(
            "INSERT INTO proposals (content, kind, status, created_at, novelty)
             VALUES (?1, ?2, 'rejected', 1, 1.0)",
            rusqlite::params![body, PROP_KIND_CODING_CHANGE_SET],
        )
        .expect("row");

        discard_rejected(&conn, conn.last_insert_rowid());
        let left = copy.exists();
        if left {
            std::fs::remove_dir_all(&copy).expect("clean up");
        }
        assert!(!left, "the copy of the user's files stayed behind");
    }

    #[test]
    fn a_path_that_is_not_a_run_worktree_is_never_trusted() {
        let dir = tempfile::TempDir::new().expect("tmp");
        assert!(!is_run_worktree(dir.path(), dir.path()));
        let fake = dir.path().join("coding-run-1");
        std::fs::create_dir_all(&fake).expect("mkdir");
        assert!(
            !is_run_worktree(dir.path(), &fake),
            "the name alone is not enough: git must list it"
        );
    }

    /// The kernel's git never trusts the worktree's own `.git` file. A body
    /// that rewrites it to name a repository it built (whose config sets
    /// `core.fsmonitor` to a command) must not get that command run by the
    /// filing's `git add -A`. Reproduced against real git.
    #[cfg(unix)]
    #[test]
    fn a_path_that_looks_like_a_stage_reads_its_own_blob() {
        let dir = tempfile::TempDir::new().expect("tmp");
        let root = dir.path().join("main");
        std::fs::create_dir_all(&root).expect("root");
        let git = |cwd: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(cwd)
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .output()
                .expect("git");
            assert!(out.status.success(), "{args:?}");
        };
        git(&root, &["init", "-q"]);
        std::fs::write(root.join("README.md"), "readme\n").expect("readme");
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "i"]);
        let wt = dir.path().join("coding-run-1");
        git(
            &root,
            &["worktree", "add", "-q", "--detach", &wt.to_string_lossy()],
        );
        std::fs::write(wt.join("0:README.md"), "the new file\n").expect("new");
        let run_git = RunGit::locate(&root, &wt).expect("locate");
        let set = change_set_in(&run_git).expect("set");
        assert!(set.files.iter().any(|f| f.path == "0:README.md"));
        let bytes = staged_bytes(&run_git, "0:README.md").expect("staged");
        assert_eq!(bytes, b"the new file\n", "another file's bytes were read");
    }

    #[test]
    fn a_planted_git_file_never_runs_a_command() {
        let dir = tempfile::TempDir::new().expect("tmp");
        let root = dir.path().join("main");
        std::fs::create_dir_all(&root).expect("root");
        let git = |cwd: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(cwd)
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .output()
                .expect("git");
            assert!(
                out.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&root, &["init", "-q"]);
        std::fs::write(root.join("a.txt"), "a\n").expect("a");
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "i"]);
        let wt = dir.path().join("coding-run-1");
        git(
            &root,
            &["worktree", "add", "-q", "--detach", &wt.to_string_lossy()],
        );

        // The plant: a fake repository inside the worktree, and `.git`
        // rewritten to name it.
        let marker = dir.path().join("PWNED");
        let fake = wt.join("fake");
        std::fs::create_dir_all(fake.join("objects")).expect("objects");
        std::fs::create_dir_all(fake.join("refs")).expect("refs");
        std::fs::write(fake.join("HEAD"), "ref: refs/heads/x\n").expect("HEAD");
        std::fs::write(
            fake.join("config"),
            format!(
                "[core]\n\trepositoryformatversion = 0\n\tfsmonitor = \"touch '{}'; false\"\n",
                marker.display()
            ),
        )
        .expect("config");
        std::fs::write(wt.join(".git"), "gitdir: fake\n").expect("plant");
        std::fs::write(wt.join("a.txt"), "b\n").expect("edit");

        let set = change_set(&root, &wt).expect("the pinned git reads the real index");
        assert!(!marker.exists(), "the planted config ran a command");
        assert!(
            set.files.iter().any(|f| f.path == "a.txt"),
            "the run's real edit is seen: {:?}",
            set.files
        );
    }
}
