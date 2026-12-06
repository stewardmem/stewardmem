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
                "no projects are registered for coding; register one in settings first".to_owned()
            }
            Self::Unregistered { named } => {
                format!(
                    "{named:?} is not a registered project; register it in settings, or ask from memory instead"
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

/// The worktree for one run: a DETACHED `git worktree add` of the
/// project's HEAD, under `parent`, named for the run. The checkout the
/// user sees is untouched (worktree add writes `.git/worktrees`
/// metadata and nothing in the working tree). Returned so the run's
/// receipts and stage C3's proposal can name it.
pub fn create_worktree(root: &Path, parent: &Path, run_key: &str) -> Result<PathBuf, String> {
    let dir = parent.join(format!("coding-run-{run_key}"));
    let out = std::process::Command::new("git")
        .args([
            "-C",
            &root.to_string_lossy(),
            "worktree",
            "add",
            "--detach",
            &dir.to_string_lossy(),
        ])
        .output()
        .map_err(|e| format!("git worktree: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = stderr.lines().last().unwrap_or("git worktree add failed");
        if msg.contains("not a git repository") {
            return Err(format!(
                "the project root {} is not a git repository; a coding run needs one to cut a worktree from",
                root.display()
            ));
        }
        return Err(msg.to_owned());
    }
    Ok(dir)
}

/// Remove a run's worktree (the refusal paths, and stage C3's cleanup).
/// Best effort: a worktree that cannot be removed is left for `git
/// worktree prune`, never a reason to fail a refusal.
pub fn remove_worktree(root: &Path, worktree: &Path) -> Result<(), String> {
    std::process::Command::new("git")
        .args([
            "-C",
            &root.to_string_lossy(),
            "worktree",
            "remove",
            "--force",
            &worktree.to_string_lossy(),
        ])
        .output()
        .map(|_| ())
        .map_err(|e| format!("git worktree remove: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(err.message().contains("register one in settings"));
    }

    #[test]
    fn an_unregistered_name_is_refused_with_the_name() {
        let err = resolve_project("velodrome", &projects()).expect_err("unregistered");
        assert_eq!(err.code(), "coding_project_unregistered");
        assert!(err.message().contains("velodrome"));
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
    }
}
