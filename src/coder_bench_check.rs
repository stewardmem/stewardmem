//! The bench's full-checkout runner (rp8-replan P6): each task runs in a
//! git worktree of the repo at the task's START state (the parent
//! commit), the runner (never the model) applies the commit's hidden
//! tests after the run and runs the checker, and the outcome is scored
//! on the final worktree whatever the run's end reason (D5).
//!
//! Operator tooling only, the same class as the runner's `git show`: the
//! model's envelope stays read + write with no exec (D6); every process
//! here is spawned by the runner after the model's run has ended.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Run one git command in `dir`; its stdout, or the refusal named.
fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| format!("git {}: {e}", args.join(" ")))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "git {} refused: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// A task's full checkout (P6.1): a detached `git worktree` of `repo` at
/// `rev`. A TS task's `shell/node_modules` links to the operator's
/// installed one. `remove` takes the worktree away (the runner calls it
/// after scoring); a worktree left behind is pruned on the next `add` at
/// the same path, so a crash never wedges the next task.
#[derive(Debug)]
pub struct TaskWorktree {
    repo: PathBuf,
    path: PathBuf,
}

impl TaskWorktree {
    /// Add the worktree at `path` (a fixed path per language keeps
    /// cargo's fingerprints stable across tasks sharing one target dir).
    pub fn add(
        repo: &Path,
        rev: &str,
        path: &Path,
        node_modules: Option<&Path>,
    ) -> Result<Self, String> {
        if path.exists() {
            // A stale worktree is removed by git when it is one; a plain
            // directory is removed below. Either way the path ends empty.
            if let Err(e) = git(
                repo,
                &["worktree", "remove", "--force", &path.to_string_lossy()],
            ) {
                tracing::debug!(error = %e, "coder bench: no worktree at the stale path");
            }
            if path.exists() {
                std::fs::remove_dir_all(path).map_err(|e| format!("stale worktree: {e}"))?;
            }
        }
        git(repo, &["worktree", "prune"])?;
        git(
            repo,
            &[
                "worktree",
                "add",
                "--detach",
                "--force",
                &path.to_string_lossy(),
                rev,
            ],
        )?;
        let wt = Self {
            repo: repo.to_path_buf(),
            path: path.to_path_buf(),
        };
        if let Some(nm) = node_modules {
            let shell = path.join("shell");
            std::fs::create_dir_all(&shell).map_err(|e| format!("shell dir: {e}"))?;
            let link = shell.join("node_modules");
            #[cfg(unix)]
            std::os::unix::fs::symlink(nm, &link).map_err(|e| format!("node_modules link: {e}"))?;
        }
        Ok(wt)
    }

    /// The worktree's root (the model's seam root).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Remove the worktree and its directory.
    pub fn remove(self) -> Result<(), String> {
        git(
            &self.repo,
            &[
                "worktree",
                "remove",
                "--force",
                &self.path.to_string_lossy(),
            ],
        )?;
        if self.path.exists() {
            std::fs::remove_dir_all(&self.path).map_err(|e| format!("worktree dir: {e}"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A scratch repo with two commits: `a.txt` "one" then "two", and a
    /// test file the second commit adds. Returns (repo, parent, commit).
    pub(crate) fn scratch_repo(tag: &str) -> (PathBuf, String, String) {
        let repo = std::env::temp_dir().join(format!(
            "coder-bench-repo-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&repo).expect("repo dir");
        let run = |args: &[&str]| {
            git(&repo, args).expect("git");
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "bench@example.invalid"]);
        run(&["config", "user.name", "bench"]);
        run(&["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.join("a.txt"), "one\n").expect("a");
        run(&["add", "-A"]);
        run(&["commit", "-qm", "parent"]);
        let parent = git(&repo, &["rev-parse", "HEAD"])
            .expect("rev")
            .trim()
            .to_string();
        std::fs::write(repo.join("a.txt"), "two\n").expect("a");
        std::fs::create_dir_all(repo.join("tests")).expect("tests");
        std::fs::write(repo.join("tests/t.rs"), "#[test] fn t() {}\n").expect("t");
        run(&["add", "-A"]);
        run(&["commit", "-qm", "commit"]);
        let commit = git(&repo, &["rev-parse", "HEAD"])
            .expect("rev")
            .trim()
            .to_string();
        (repo, parent, commit)
    }

    /// P6.1: the task runs in a full checkout at the parent commit (the
    /// commit's own files and tests absent), a TS task sees the linked
    /// node_modules, and removal leaves neither the directory nor a git
    /// worktree entry. A stale directory at the path does not wedge it.
    #[test]
    fn a_task_worktree_is_the_parent_checkout_and_is_removed_after() {
        let (repo, parent, _commit) = scratch_repo("wt");
        let nm = repo.join("nm-source");
        std::fs::create_dir_all(&nm).expect("nm");
        let path = repo.with_extension("wt");
        std::fs::create_dir_all(&path).expect("stale dir");
        std::fs::write(path.join("stale"), "x").expect("stale");
        let wt = TaskWorktree::add(&repo, &parent, &path, None).expect("add");
        assert_eq!(
            std::fs::read_to_string(wt.path().join("a.txt")).expect("a"),
            "one\n"
        );
        assert!(
            !wt.path().join("tests/t.rs").exists(),
            "the commit's test is not there"
        );
        assert!(!wt.path().join("stale").exists());
        wt.remove().expect("remove");
        assert!(!path.exists());
        let list = git(&repo, &["worktree", "list"]).expect("list");
        assert!(!list.contains(&*path.to_string_lossy()), "{list}");

        let wt = TaskWorktree::add(&repo, &parent, &path, Some(&nm)).expect("add ts");
        let link = wt.path().join("shell/node_modules");
        assert_eq!(std::fs::read_link(&link).expect("link"), nm);
        wt.remove().expect("remove");
        std::fs::remove_dir_all(&repo).ok();
    }
}
