//! The coding run's setup (stage C2 of the coding path in one
//! conversation): resolve the named project among the registered ones and
//! cut a detached git worktree for the run. PURE decisions plus the one
//! `git` spawn the worktree needs; no HTTP, no model, no SQL.
//!
//! THE LAW (note 02 §4, C0's decisions): the run works in a worktree of
//! the project, NEVER in the project's own checkout — the user's files
//! are not the model's working copy, and nothing is applied to them
//! without approval (stage C3). A root that is not a git repository is
//! refused by name. A root that is not registered never gets this far.

use crate::service::chat_route::RegisteredProject;
use std::path::{Path, PathBuf};

/// Why a named project cannot run. Displayed to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// The registry holds no projects at all: the operator has not
    /// registered one (C0-3's fresh-install law).
    NoneRegistered,
    /// The named project is not among the registered ones.
    Unregistered { named: String },
}

impl std::fmt::Display for ResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message())
    }
}

impl ResolveError {
    /// The wire's named code for the refusal (400).
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoneRegistered => "coding_no_projects",
            Self::Unregistered { .. } => "coding_project_unregistered",
        }
    }

    /// The refusal's plain-language message.
    pub fn message(&self) -> String {
        match self {
            Self::NoneRegistered => {
                "no projects are registered for coding; add one in Settings, under Projects StewardMem may change, or the operator registers them with BRAIN_CODING_PROJECTS"
                    .to_owned()
            }
            Self::Unregistered { named } => {
                format!(
                    "{named:?} is not a registered project; add it in Settings, under Projects StewardMem may change, or the operator registers projects with BRAIN_CODING_PROJECTS, or ask from memory instead"
                )
            }
        }
    }
}

/// The named project among the registered ones, case-insensitive.
pub fn resolve_project<'a>(
    name: &str,
    projects: &'a [RegisteredProject],
) -> Result<&'a RegisteredProject, ResolveError> {
    if projects.is_empty() {
        return Err(ResolveError::NoneRegistered);
    }
    projects
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| ResolveError::Unregistered {
            named: name.to_owned(),
        })
}

/// The server variables a `git` child keeps; every other is cleared.
/// Git needs a PATH for its own helpers, HOME for the user's config, and
/// TMPDIR on macOS. No `GIT_*` passes: a stray `GIT_DIR`,
/// `GIT_WORK_TREE` or `GIT_CONFIG_*` would redirect a run's git.
const GIT_ENV_KEPT: [&str; 3] = ["PATH", "HOME", "TMPDIR"];

/// A `git` child for the coding path, with a cleared environment
/// (hardening B7): before, it inherited the server's whole environment,
/// credentials included.
pub(crate) fn git_command() -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    cmd.env_clear();
    for key in GIT_ENV_KEPT {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd
}

/// Make the run's directory: new (a directory already at the name
/// refuses the run, since the name is predictable and the parent is the
/// shared temp dir) and private to the service user.
fn make_run_dir(dir: &Path) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            "the run's directory already exists; nothing was cut".to_owned()
        } else {
            format!("the run's directory could not be made: {}", e.kind())
        }
    })
}

/// The worktree for one run: a DETACHED `git worktree add` of the
/// project's HEAD, under `parent`, named for the run. The checkout the
/// user sees is untouched (worktree add writes `.git/worktrees`
/// metadata and nothing in the working tree). Returned so the run's
/// receipts and stage C3's proposal can name it.
pub fn create_worktree(root: &Path, parent: &Path, run_key: &str) -> Result<PathBuf, String> {
    let dir = parent.join(format!("coding-run-{run_key}"));
    make_run_dir(&dir)?;
    let out = git_command()
        .args([
            "-C",
            &root.to_string_lossy(),
            "worktree",
            "add",
            "--detach",
            &dir.to_string_lossy(),
        ])
        .output()
        .map_err(|e| {
            let _ = std::fs::remove_dir(&dir);
            format!("git worktree: {e}")
        })?;
    if !out.status.success() {
        // The empty directory made above; git wrote nothing into it.
        if let Err(e) = std::fs::remove_dir(&dir) {
            tracing::warn!("the run's empty directory was not removed: {}", e.kind());
        }
        // git's own words carry host paths; they go to the log, and the
        // user gets the cause without them.
        let stderr = String::from_utf8_lossy(&out.stderr);
        let last = stderr.lines().last().unwrap_or("");
        tracing::warn!(
            stderr = %crate::server::router::memory::LogValue::new(last),
            "git worktree add failed"
        );
        if last.contains("not a git repository") {
            return Err(
                "the project's root is not a git repository; a coding run needs one to cut a worktree from"
                    .to_owned(),
            );
        }
        return Err("git could not cut the run's worktree from the project's root".to_owned());
    }
    Ok(dir)
}

/// Remove a run's worktree (the refusal paths, and stage C3's cleanup).
/// Git's failure is returned (its exit status is checked) for the caller
/// to log; a worktree that cannot be removed is left for `git worktree
/// prune`, never a reason to fail a refusal.
pub fn remove_worktree(root: &Path, worktree: &Path) -> Result<(), String> {
    git_command()
        .args([
            "-C",
            &root.to_string_lossy(),
            "worktree",
            "remove",
            "--force",
            &worktree.to_string_lossy(),
        ])
        .output()
        .map_err(|e| format!("git worktree remove: {e}"))
        .and_then(|out| {
            if out.status.success() {
                Ok(())
            } else {
                Err(format!(
                    "git worktree remove: {}",
                    String::from_utf8_lossy(&out.stderr)
                        .lines()
                        .last()
                        .unwrap_or("failed")
                ))
            }
        })
}

pub fn remove_run_copy(parent: &Path, copy: &Path) -> Result<(), String> {
    let named = copy
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("coding-run-"))
        .is_some_and(|key| !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit()));
    let placed = match (copy.parent().map(Path::canonicalize), parent.canonicalize()) {
        (Some(Ok(holds)), Ok(expected)) => holds == expected,
        _ => false,
    };
    if !named || !placed {
        return Err("the path is not a run's copy".to_owned());
    }
    match std::fs::symlink_metadata(copy) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(copy)
            .map_err(|e| format!("the run's copy could not be removed: {}", e.kind())),
        Ok(_) => Err("the path is not a run's copy".to_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("the run's copy could not be read: {}", e.kind())),
    }
}

/// How many coding runs the server drives at once, across all projects.
/// Each run holds a worktree, an engine stream and up to an hour of wall
/// time; a small cap keeps one host from being swamped.
pub const MAX_CONCURRENT_CODING_RUNS: usize = 2;

/// Why a coding run could not take a slot. Displayed to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotRefusal {
    /// This project already has a run in progress (409).
    ProjectBusy,
    /// The server is at its concurrent-run cap (429).
    AtCapacity,
}

impl SlotRefusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::ProjectBusy => "coding_run_in_progress",
            Self::AtCapacity => "coding_runs_at_capacity",
        }
    }

    pub fn message(self) -> String {
        match self {
            Self::ProjectBusy => {
                "this project already has a coding run in progress; wait for it to end".to_owned()
            }
            Self::AtCapacity => format!(
                "the server is already running {MAX_CONCURRENT_CODING_RUNS} coding runs; try again when one ends"
            ),
        }
    }
}

static ACTIVE_RUNS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// A held coding-run slot. Dropping it frees the slot.
#[derive(Debug)]
pub struct RunSlot {
    project: String,
}

impl Drop for RunSlot {
    fn drop(&mut self) {
        let mut active = ACTIVE_RUNS.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(at) = active.iter().position(|p| *p == self.project) {
            active.swap_remove(at);
        }
    }
}

/// Take the run slot for `project` (case-insensitive): one run per project,
/// [`MAX_CONCURRENT_CODING_RUNS`] in all.
pub fn acquire_run_slot(project: &str) -> Result<RunSlot, SlotRefusal> {
    let key = project.to_lowercase();
    let mut active = ACTIVE_RUNS.lock().unwrap_or_else(|p| p.into_inner());
    if active.contains(&key) {
        return Err(SlotRefusal::ProjectBusy);
    }
    if active.len() >= MAX_CONCURRENT_CODING_RUNS {
        return Err(SlotRefusal::AtCapacity);
    }
    active.push(key.clone());
    Ok(RunSlot { project: key })
}

/// A unique, increasing run key: the wall clock in milliseconds, moved
/// past the last key handed out so two runs in one millisecond never share
/// a worktree name or a run id.
pub fn next_run_key() -> i64 {
    use std::sync::atomic::{AtomicI64, Ordering};
    static LAST: AtomicI64 = AtomicI64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let mut last = LAST.load(Ordering::Relaxed);
    loop {
        let next = now.max(last.saturating_add(1));
        match LAST.compare_exchange_weak(last, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(seen) => last = seen,
        }
    }
}

/// The assistant tier a coding run's persisted turn carries: how the
/// kernel tells, on the next message, that the conversation's last turn
/// was a coding run (the classifier's follow-up law).
pub const CODING_TURN_TIER: &str = "coding";

/// The persisted grounding JSON of a coding turn: the project the run
/// worked on and, when the run filed one, its change-set proposal. No
/// path rides it: the root stays in the operator's registry.
pub fn coding_turn_grounding(project: &str, proposal_id: Option<i64>) -> String {
    serde_json::json!({
        "coding": { "project": project, "proposal_id": proposal_id },
        "hits": [],
    })
    .to_string()
}

/// The project of the session's last turn when that turn was a coding
/// run, read through the SAME owner fence every session read rides. A
/// session whose last assistant turn was a memory answer, a foreign or
/// unknown session, or a failed read all answer `None`: the follow-up law
/// then falls back to the message alone (recall is the default).
pub fn prior_coding_project(
    conn: &rusqlite::Connection,
    scope: &crate::service::chat_sessions::OwnerScope,
    session: &str,
) -> Option<String> {
    let (_, total) = crate::service::chat_sessions::list_turns(conn, scope, session, 1, 0).ok()?;
    if total == 0 {
        return None;
    }
    let (turns, _) =
        crate::service::chat_sessions::list_turns(conn, scope, session, 1, total - 1).ok()?;
    let last = turns.last()?;
    if last.role != "assistant" || last.tier.as_deref() != Some(CODING_TURN_TIER) {
        return None;
    }
    let grounding: serde_json::Value =
        serde_json::from_str(last.grounding_json.as_deref()?).ok()?;
    grounding["coding"]["project"].as_str().map(str::to_owned)
}

/// The kernel's one plain sentence for a route outcome, in the transcript.
/// `None` for recall: the memory path speaks for itself.
pub fn route_message(route: &crate::service::chat_route::ChatRoute) -> Option<String> {
    use crate::service::chat_route::ChatRoute;
    match route {
        ChatRoute::Recall => None,
        ChatRoute::Coding { project } => Some(format!(
            "This asks for a change to {}. I will work on a copy of it; nothing in your files changes until you approve.",
            project.name
        )),
        ChatRoute::Ask { candidates } => {
            let names: Vec<&str> = candidates.iter().map(|p| p.name.as_str()).collect();
            Some(format!(
                "Should I change files in {}, or answer from memory?",
                names.join(" or ")
            ))
        }
        ChatRoute::Interview => Some(
            "This is a problem to work through with questions. This version cannot do that yet, so nothing was started. I can answer from memory instead."
                .to_owned(),
        ),
        ChatRoute::Unregistered { named } => Some(format!(
            "{named} is not a registered project, so I will not touch it. Add it in Settings, under Projects StewardMem may change, or the operator registers projects with BRAIN_CODING_PROJECTS; or ask me to answer from memory."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::chat_route::ChatRoute;

    #[cfg(unix)]
    #[test]
    fn only_a_folder_a_run_made_is_removed_without_its_project() {
        let parent = tempfile::TempDir::new().expect("tmp");
        let kept = parent.path().join("kept");
        std::fs::create_dir_all(kept.join("coding-run-7")).expect("elsewhere");
        for other in ["notes", "coding-run-", "coding-run-7x"] {
            std::fs::create_dir(parent.path().join(other)).expect("other");
        }
        std::os::unix::fs::symlink(&kept, parent.path().join("coding-run-8")).expect("link");
        for path in [
            parent.path().join("notes"),
            parent.path().join("coding-run-"),
            parent.path().join("coding-run-7x"),
            parent.path().join("coding-run-8"),
            kept.join("coding-run-7"),
            parent.path().join("kept/../notes/../coding-run-7x"),
        ] {
            assert!(remove_run_copy(parent.path(), &path).is_err(), "{path:?}");
            assert!(path.exists(), "{path:?} was removed");
        }

        let copy = parent.path().join("coding-run-9");
        std::fs::create_dir_all(copy.join("src")).expect("copy");
        std::os::unix::fs::symlink(&kept, copy.join("link")).expect("link inside");
        remove_run_copy(parent.path(), &copy).expect("removed");
        assert!(!copy.exists());
        assert!(kept.join("coding-run-7").exists(), "a link was followed");
        remove_run_copy(parent.path(), &copy).expect("already gone");
    }

    #[test]
    fn the_route_message_says_nothing_changes_without_a_yes() {
        let coding = ChatRoute::Coding {
            project: RegisteredProject {
                name: "garden log".to_owned(),
                root: "/Users/op/Sites/garden-log".to_owned(),
            },
        };
        let text = route_message(&coding).expect("a coding outcome speaks");
        assert!(text.contains("garden log") && text.contains("until you approve"));
        assert!(
            !text.contains("/Users/op"),
            "the root never reaches the transcript: {text}"
        );
        assert_eq!(route_message(&ChatRoute::Recall), None);
    }

    #[test]
    fn a_coding_turns_grounding_names_the_project_and_no_hits() {
        let raw = coding_turn_grounding("garden log", Some(7));
        let v: serde_json::Value = serde_json::from_str(&raw).expect("json");
        assert_eq!(v["coding"]["project"], "garden log");
        assert_eq!(v["coding"]["proposal_id"], 7);
        assert_eq!(v["hits"], serde_json::json!([]), "nothing to carry forward");
    }

    fn projects() -> Vec<RegisteredProject> {
        vec![RegisteredProject {
            name: "garden log".to_owned(),
            root: "/Users/op/Sites/garden-log".to_owned(),
        }]
    }

    #[test]
    fn an_empty_registry_refuses_before_the_name_is_consulted() {
        let err = resolve_project("anything", &[]).expect_err("empty registry refuses");
        assert_eq!(err.code(), "coding_no_projects");
        assert!(err.message().contains("BRAIN_CODING_PROJECTS"));
    }

    /// loops-harden item 8: every refusal names the registrations that
    /// exist: the Settings row and the operator's `BRAIN_CODING_PROJECTS`.
    #[test]
    fn the_refusals_name_the_real_registration() {
        let none = resolve_project("x", &[]).expect_err("none");
        let unreg = resolve_project("velodrome", &projects()).expect_err("unregistered");
        let named = route_message(&ChatRoute::Unregistered {
            named: "velodrome".to_owned(),
        })
        .expect("speaks");
        for text in [none.message(), unreg.message(), named] {
            assert!(text.contains("BRAIN_CODING_PROJECTS"), "{text}");
            assert!(
                text.contains("Settings, under Projects StewardMem may change"),
                "{text}"
            );
        }
    }

    #[test]
    fn an_unregistered_name_is_refused_with_the_name() {
        let err = resolve_project("velodrome", &projects()).expect_err("unregistered");
        assert_eq!(err.code(), "coding_project_unregistered");
        assert!(err.message().contains("velodrome"));
    }

    /// loops-harden item 6: one run per project and a small global cap,
    /// each refused by name; a slot frees when its holder drops.
    #[test]
    fn coding_runs_take_a_slot_per_project_under_a_global_cap() {
        let a = acquire_run_slot("cap-test-a").expect("first");
        assert_eq!(
            acquire_run_slot("CAP-TEST-A").err(),
            Some(SlotRefusal::ProjectBusy)
        );
        let mut held = vec![a];
        for i in 1..MAX_CONCURRENT_CODING_RUNS {
            held.push(acquire_run_slot(&format!("cap-test-{i}")).expect("under the cap"));
        }
        assert_eq!(
            acquire_run_slot("cap-test-over").err(),
            Some(SlotRefusal::AtCapacity)
        );
        assert_eq!(SlotRefusal::ProjectBusy.code(), "coding_run_in_progress");
        assert_eq!(SlotRefusal::AtCapacity.code(), "coding_runs_at_capacity");
        drop(held);
        acquire_run_slot("cap-test-a").expect("freed on drop");
    }

    /// Run keys are unique and increasing, even within one millisecond.
    #[test]
    fn run_keys_never_collide() {
        let keys: Vec<i64> = (0..1_000).map(|_| next_run_key()).collect();
        assert!(keys.windows(2).all(|w| w[0] < w[1]), "strictly increasing");
    }

    #[test]
    fn the_registered_name_resolves_case_insensitively() {
        let registered = projects();
        let p = resolve_project("GARDEN LOG", &registered).expect("resolves");
        assert_eq!(p.root, "/Users/op/Sites/garden-log");
    }

    #[test]
    fn a_root_that_is_not_a_repository_is_refused_by_name() {
        let dir = tempfile::TempDir::new().expect("tmp");
        let parent = tempfile::TempDir::new().expect("tmp");
        let err =
            create_worktree(dir.path(), parent.path(), "run-1").expect_err("not a repository");
        assert!(
            err.contains("not a git repository"),
            "the refusal names the cause: {err}"
        );
        assert!(
            !err.contains(&dir.path().to_string_lossy().into_owned()),
            "the refusal names no host path: {err}"
        );
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::TempDir::new().expect("tmp");
        for args in [
            &["init", "-q"][..],
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "i",
            ],
        ] {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .env_remove("GIT_DIR")
                .output()
                .expect("git");
            assert!(out.status.success(), "{args:?}");
        }
        dir
    }

    /// Hardening B7: a git child gets PATH, HOME and TMPDIR from the
    /// server, nothing else. A planted variable does not reach it, so a
    /// stray `GIT_DIR` or a credential in the server's environment cannot
    /// redirect or ride a run's git. (A planted `GIT_DIR` itself is not
    /// set here: it would break the raw git fixtures of tests running in
    /// parallel. Every other variable the child shows with the server's
    /// own value is checked instead.)
    #[test]
    fn a_planted_env_var_does_not_reach_a_git_child() {
        let _env = crate::test_support::lock_env();
        let dir = repo();
        // SAFETY: the crate-wide env lock is held.
        unsafe {
            std::env::set_var("BRAIN_PLANTED_FOR_GIT", "leaked");
        }
        let dumped = git_command()
            .arg("-C")
            .arg(dir.path())
            .args(["-c", "alias.envdump=!env", "envdump"])
            .output();
        let parent = tempfile::TempDir::new().expect("tmp");
        let cut = create_worktree(dir.path(), parent.path(), "env-1");
        // SAFETY: as above.
        unsafe {
            std::env::remove_var("BRAIN_PLANTED_FOR_GIT");
        }
        let out = String::from_utf8_lossy(&dumped.expect("git ran").stdout).into_owned();
        assert!(out.contains("PATH="), "the child has a PATH: {out}");
        assert!(
            !out.contains("BRAIN_PLANTED_FOR_GIT"),
            "planted var leaked: {out}"
        );
        // A variable the child carries with the server's own value, other
        // than the kept ones, leaked. Names git, its shell or Apple's
        // xcrun shim set themselves (SDKROOT, CPATH, ...) carry their own
        // values and do not count.
        let leaked: Vec<&str> = out
            .lines()
            .filter_map(|l| l.split_once('='))
            .filter(|(k, v)| {
                // macOS sets `__CF_*` in every process, the same value.
                !GIT_ENV_KEPT.contains(k)
                    && !k.starts_with("__CF_")
                    && std::env::var(k).is_ok_and(|parent| parent == *v)
            })
            .map(|(k, _)| k)
            .collect();
        assert!(
            leaked.is_empty(),
            "the server's variables leaked: {leaked:?}"
        );
        cut.expect("the worktree is cut with the cleared environment");
    }

    /// Hardening B7: the run's directory is made first, private, and a
    /// directory already at that name refuses the run (the name is
    /// predictable, and the parent is the shared temp dir).
    #[test]
    fn the_run_directory_is_new_and_private() {
        let _env = crate::test_support::lock_env();
        let dir = repo();
        let parent = tempfile::TempDir::new().expect("tmp");
        std::fs::create_dir(parent.path().join("coding-run-taken")).expect("plant");
        let err = create_worktree(dir.path(), parent.path(), "taken").expect_err("exists");
        assert!(err.contains("already exists"), "{err}");
        let cut = create_worktree(dir.path(), parent.path(), "fresh").expect("cut");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&cut).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{mode:o}");
        }
        assert!(cut.join(".git").exists(), "the worktree landed in it");
    }

    /// A worktree git refuses to remove is an error, not a silent success.
    #[test]
    fn a_failed_worktree_removal_is_reported() {
        let dir = tempfile::TempDir::new().expect("tmp");
        let err = remove_worktree(dir.path(), &dir.path().join("coding-run-9"))
            .expect_err("git refuses: not a repository");
        assert!(err.contains("git worktree remove"), "{err}");
    }
}
