//! The bench's full-checkout runner (rp8-replan P6): each task runs in a
//! git worktree of the repo at the task's START state (the parent
//! commit), the runner (never the model) applies the commit's hidden
//! tests after the run and runs the checker, and the outcome is scored
//! on the final worktree whatever the run's end reason.
//!
//! Operator tooling only, the same class as the runner's `git show`: the
//! model's envelope stays read + write with no exec; every process
//! here is spawned by the runner after the model's run has ended.

use std::collections::BTreeMap;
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
/// `rev`. A TS task's `shell/node_modules` is a copy of the operator's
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
            // A copy, not a symlink: through a linked node_modules,
            // svelte-check resolves a type exported from a `.svelte` file
            // to the ambient `*.svelte` module and reports it missing, so a
            // correct tree would fail to compile. On macOS `-c` clones the
            // files (copy-on-write), which keeps the copy cheap.
            let copy = shell.join("node_modules");
            let mut cmd = Command::new("cp");
            if cfg!(target_os = "macos") {
                cmd.arg("-c");
            }
            let out = cmd
                .arg("-R")
                .arg(nm)
                .arg(&copy)
                .output()
                .map_err(|e| format!("node_modules copy: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "node_modules copy: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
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

/// How a hidden test file is applied after the run (P6.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HiddenKind {
    /// The commit's whole file replaces the worktree's (a test file).
    Whole,
    /// The worktree's code part is kept; the commit's test module (the
    /// tail from the last top-level `#[cfg(test)] mod tests`) replaces
    /// the worktree's.
    TestModule,
}

/// One hidden test file of a task.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HiddenFile {
    pub path: String,
    pub kind: HiddenKind,
}

/// One `cargo test` invocation of a Rust task's checker.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CargoRun {
    pub package: String,
    /// The target selector: `["--lib"]`, `["--test", "name"]`, ...
    pub target: Vec<String>,
    /// Test-name filters (substring, cargo's own); empty runs the target.
    #[serde(default)]
    pub filters: Vec<String>,
}

/// A task's checker: what the runner runs after applying the hidden tests.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Checker {
    /// Compile and test with cargo; compile state is read from the output.
    Cargo { runs: Vec<CargoRun> },
    /// `svelte-check` is the compile step; vitest runs the files (paths
    /// relative to `shell/`).
    Vitest { files: Vec<String> },
}

/// One test's status as the checker reported it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TestStatus {
    Passed,
    Failed,
    Ignored,
}

/// The checker's result: did it compile, and each test's status by name.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct CheckResult {
    pub compiled: bool,
    pub results: BTreeMap<String, TestStatus>,
    /// The end of the checker's output, for the record.
    pub log_tail: String,
}

/// Split a Rust file into its code part and its test module: the tail
/// from the LAST top-level `#[cfg(test)]` line that is followed (after
/// any attribute lines) by a `mod tests` line. No such module: all code.
pub fn split_test_module(text: &str) -> (&str, &str) {
    let mut starts = Vec::new();
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        starts.push((offset, line));
        offset += line.len();
    }
    let mut found = None;
    for (i, (at, line)) in starts.iter().enumerate() {
        if line.trim_end() != "#[cfg(test)]" {
            continue;
        }
        let mut j = i + 1;
        while j < starts.len() && starts[j].1.starts_with("#[") {
            j += 1;
        }
        if let Some((_, next)) = starts.get(j) {
            let rest = next.strip_prefix("mod tests").unwrap_or("x");
            let ident = rest
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
            if next.starts_with("mod tests") && !ident {
                found = Some(*at);
            }
        }
    }
    match found {
        Some(at) => text.split_at(at),
        None => (text, ""),
    }
}

/// A file's bytes at `rev` in `repo`; `None` when the file is absent there.
fn file_at(repo: &Path, rev: &str, path: &str) -> Result<Option<Vec<u8>>, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["cat-file", "blob", &format!("{rev}:{path}")])
        .output()
        .map_err(|e| format!("git cat-file: {e}"))?;
    if out.status.success() {
        return Ok(Some(out.stdout));
    }
    // Absent at the revision is an answer; anything else is a refusal.
    git(
        repo,
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
    )?;
    Ok(None)
}

/// Apply the task's hidden tests over the worktree (P6.2), after the run.
pub fn apply_hidden(
    repo: &Path,
    commit: &str,
    worktree: &Path,
    hidden: &[HiddenFile],
) -> Result<(), String> {
    for h in hidden {
        let target = worktree.join(&h.path);
        let reference = file_at(repo, commit, &h.path)?;
        let bytes = match (h.kind, reference) {
            (HiddenKind::Whole, Some(r)) => r,
            (HiddenKind::Whole, None) => {
                if target.exists() {
                    std::fs::remove_file(&target).map_err(|e| format!("{}: {e}", h.path))?;
                }
                continue;
            }
            (HiddenKind::TestModule, Some(r)) => {
                let theirs = String::from_utf8(r).map_err(|_| format!("{}: not UTF-8", h.path))?;
                let ours = std::fs::read_to_string(&target).unwrap_or_default();
                let (code, _) = split_test_module(&ours);
                let (_, test) = split_test_module(&theirs);
                if test.is_empty() {
                    return Err(format!("{}: the commit has no test module", h.path));
                }
                let mut joined = code.to_string();
                if !joined.is_empty() && !joined.ends_with('\n') {
                    joined.push('\n');
                }
                joined.push_str(test);
                joined.into_bytes()
            }
            (HiddenKind::TestModule, None) => {
                return Err(format!("{}: absent at the commit", h.path));
            }
        };
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", h.path))?;
        }
        std::fs::write(&target, bytes).map_err(|e| format!("{}: {e}", h.path))?;
    }
    Ok(())
}

/// cargo test's output as (compiled, per-test statuses).
pub fn parse_cargo(out: &str) -> (bool, BTreeMap<String, TestStatus>) {
    let compiled = !out.contains("error[E") && !out.contains("could not compile");
    let mut results = BTreeMap::new();
    for line in out.lines() {
        let Some(rest) = line.strip_prefix("test ") else {
            continue;
        };
        let Some((name, status)) = rest.rsplit_once(" ... ") else {
            continue;
        };
        let status = match status.trim() {
            "ok" => TestStatus::Passed,
            "FAILED" => TestStatus::Failed,
            s if s.starts_with("ignored") => TestStatus::Ignored,
            _ => continue,
        };
        results.insert(name.trim().to_string(), status);
    }
    (compiled, results)
}

/// vitest's JSON report as `file > full name` statuses; `None` when the
/// report is not one (vitest crashed before writing it).
pub fn parse_vitest(report: &str) -> Option<BTreeMap<String, TestStatus>> {
    let v: serde_json::Value = serde_json::from_str(report).ok()?;
    let mut results = BTreeMap::new();
    for file in v.get("testResults")?.as_array()? {
        let name = file
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or_default();
        let base = name.rsplit('/').next().unwrap_or(name);
        for a in file
            .get("assertionResults")
            .and_then(|a| a.as_array())
            .into_iter()
            .flatten()
        {
            let full = a
                .get("fullName")
                .and_then(|n| n.as_str())
                .unwrap_or_default();
            let status = match a.get("status").and_then(|s| s.as_str()) {
                Some("passed") => TestStatus::Passed,
                Some("failed") => TestStatus::Failed,
                _ => TestStatus::Ignored,
            };
            results.insert(format!("{base} > {full}"), status);
        }
    }
    Some(results)
}

/// Run a command with its output in a scratch file and a wall cap; the
/// process is killed at the cap. Returns (exit success, output).
fn run_capped(
    mut cmd: Command,
    cap: std::time::Duration,
    log: &Path,
) -> Result<(bool, String), String> {
    let file = std::fs::File::create(log).map_err(|e| format!("checker log: {e}"))?;
    let err = file.try_clone().map_err(|e| format!("checker log: {e}"))?;
    let mut child = cmd
        .stdout(file)
        .stderr(err)
        .stdin(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("checker spawn: {e}"))?;
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| format!("checker wait: {e}"))? {
            break Some(status);
        }
        if started.elapsed() > cap {
            child.kill().map_err(|e| format!("checker kill: {e}"))?;
            child.wait().map_err(|e| format!("checker wait: {e}"))?;
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    };
    let mut out = String::from_utf8_lossy(&std::fs::read(log).unwrap_or_default()).into_owned();
    if status.is_none() {
        out.push_str(&format!(
            "\n[the checker passed its {}s cap and was killed]\n",
            cap.as_secs()
        ));
    }
    Ok((status.is_some_and(|s| s.success()), out))
}

/// The tail of a log, at most `max` bytes, on a char boundary.
fn tail(text: &str, max: usize) -> String {
    let mut start = text.len().saturating_sub(max);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_string()
}

/// Where the checker runs and with what (P6.1's shared caches).
#[derive(Debug, Clone)]
pub struct CheckerEnv {
    /// Rust tasks share one cargo target dir.
    pub cargo_target_dir: PathBuf,
    /// The wall cap for each checker command.
    pub cap: std::time::Duration,
    /// Scratch dir for logs and reports (outside the worktree).
    pub scratch: PathBuf,
}

/// The cargo features the worktree's root manifest offers among the ones
/// the suite runs with (`bench`, `migrate`).
fn suite_features(worktree: &Path) -> Vec<&'static str> {
    let toml = std::fs::read_to_string(worktree.join("Cargo.toml")).unwrap_or_default();
    ["bench", "migrate"]
        .into_iter()
        .filter(|f| {
            toml.lines().any(|l| {
                l.trim_start().starts_with(&format!("{f} ="))
                    || l.trim_start().starts_with(&format!("{f}="))
            })
        })
        .collect()
}

/// The TS compile step, in order (each run with `npx` in `shell/`):
/// SvelteKit's generated types, paraglide's messages (what the vite
/// plugin would build), then svelte-check. All must pass.
fn ts_compile_steps() -> Vec<Vec<&'static str>> {
    vec![
        vec!["svelte-kit", "sync"],
        vec![
            "paraglide-js",
            "compile",
            "--project",
            "./project.inlang",
            "--outdir",
            "./src/paraglide",
        ],
        vec![
            "svelte-check",
            "--tsgo",
            "--tsconfig",
            "./tsconfig.json",
            "--output",
            "machine",
        ],
    ]
}

/// Run the task's checker in the worktree (P6.2): the compile step, then
/// the tests. A Rust compile failure leaves no test results.
pub fn run_checker(
    worktree: &Path,
    checker: &Checker,
    env: &CheckerEnv,
) -> Result<CheckResult, String> {
    std::fs::create_dir_all(&env.scratch).map_err(|e| format!("scratch: {e}"))?;
    let log = env.scratch.join("checker.log");
    match checker {
        Checker::Cargo { runs } => {
            let mut result = CheckResult {
                compiled: true,
                ..Default::default()
            };
            let mut logs = String::new();
            let features = suite_features(worktree);
            for run in runs {
                let mut cmd = Command::new("cargo");
                cmd.current_dir(worktree)
                    .env("CARGO_TARGET_DIR", &env.cargo_target_dir)
                    .args(["test", "-p", &run.package]);
                if run.package == "brain-server" && !features.is_empty() {
                    cmd.args(["--features", &features.join(",")]);
                }
                cmd.args(&run.target).arg("--").args(&run.filters);
                let (_, out) = run_capped(cmd, env.cap, &log)?;
                let (compiled, results) = parse_cargo(&out);
                result.compiled &= compiled && !out.contains("[the checker passed its");
                result.results.extend(results);
                logs.push_str(&out);
            }
            result.log_tail = tail(&logs, 4000);
            Ok(result)
        }
        Checker::Vitest { files } => {
            let shell = worktree.join("shell");
            let mut compiled = true;
            let mut compile_out = String::new();
            for step in ts_compile_steps() {
                let mut cmd = Command::new("npx");
                cmd.current_dir(&shell).args(step);
                let (ok, out) = run_capped(cmd, env.cap, &log)?;
                compiled &= ok;
                compile_out.push_str(&out);
            }
            let report = env.scratch.join("vitest.json");
            if report.exists() {
                std::fs::remove_file(&report).map_err(|e| format!("vitest report: {e}"))?;
            }
            let mut vitest = Command::new("npx");
            vitest
                .current_dir(&shell)
                .args(["vitest", "run"])
                .args(files)
                .arg("--reporter=json")
                .arg(format!("--outputFile={}", report.display()));
            let (_, test_out) = run_capped(vitest, env.cap, &log)?;
            let results = std::fs::read_to_string(&report)
                .ok()
                .and_then(|r| parse_vitest(&r))
                .unwrap_or_default();
            Ok(CheckResult {
                compiled,
                results,
                log_tail: tail(&format!("{compile_out}{test_out}"), 4000),
            })
        }
    }
}

/// One task's scores. The end reason is recorded beside
/// these, never folded into them: the final worktree is scored whatever
/// the run's end.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Score {
    /// A touched file differs from the start state.
    pub changed: bool,
    /// compile@1: the checker compiled AND a touched file changed.
    pub compile: bool,
    /// test@1: compiled, every test the checker ran is green (at least
    /// one passed), AND a touched file changed.
    pub tests: bool,
    /// resolve@1: compiled, every FAIL_TO_PASS and PASS_TO_PASS test
    /// reported passed.
    pub resolve: bool,
    /// The listed tests that did not pass (failed or never reported).
    pub f2p_missed: Vec<String>,
    pub p2p_missed: Vec<String>,
}

/// Score one checker result against the task's lists.
pub fn score(check: &CheckResult, f2p: &[String], p2p: &[String], changed: bool) -> Score {
    let missed = |names: &[String]| -> Vec<String> {
        names
            .iter()
            .filter(|n| check.results.get(*n) != Some(&TestStatus::Passed))
            .cloned()
            .collect()
    };
    let f2p_missed = missed(f2p);
    let p2p_missed = missed(p2p);
    let all_green = check.results.values().all(|s| *s != TestStatus::Failed)
        && check.results.values().any(|s| *s == TestStatus::Passed);
    Score {
        changed,
        compile: check.compiled && changed,
        tests: check.compiled && all_green && changed,
        resolve: check.compiled
            && !f2p.is_empty()
            && f2p_missed.is_empty()
            && p2p_missed.is_empty(),
        f2p_missed,
        p2p_missed,
    }
}

/// Whether any touched file in the worktree differs from `start`
/// (created, deleted, or different bytes).
pub fn touched_changed(
    repo: &Path,
    start: &str,
    worktree: &Path,
    files: &[String],
) -> Result<bool, String> {
    for f in files {
        let before = file_at(repo, start, f)?;
        let after = match std::fs::read(worktree.join(f)) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("{f}: {e}")),
        };
        if before != after {
            return Ok(true);
        }
    }
    Ok(false)
}

/// SHA-256 as lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest(bytes))
}

/// Each touched file's end state as SHA-256 hex, or "absent" (P6.4).
pub fn end_state_digests(
    worktree: &Path,
    files: &[String],
) -> Result<Vec<(String, String)>, String> {
    files
        .iter()
        .map(|f| match std::fs::read(worktree.join(f)) {
            Ok(b) => Ok((f.clone(), sha256_hex(&b))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((f.clone(), "absent".into())),
            Err(e) => Err(format!("{f}: {e}")),
        })
        .collect()
}

/// The agent's whole diff against the start state (every path, new files
/// included; the copied node_modules excluded) and its SHA-256 (P6.4).
/// Read before the hidden tests are applied.
pub fn agent_diff(worktree: &Path) -> Result<(String, String), String> {
    // Add everything, then unstage the link: an exclude pathspec naming a
    // path the repo's .gitignore already ignores is refused by git.
    git(worktree, &["add", "-A"])?;
    git(
        worktree,
        &[
            "rm",
            "--cached",
            "-q",
            "--ignore-unmatch",
            "--",
            "shell/node_modules",
        ],
    )?;
    let diff = git(
        worktree,
        &[
            "diff",
            "--cached",
            "--binary",
            "--no-ext-diff",
            "--no-color",
            "HEAD",
        ],
    )?;
    let digest = sha256_hex(diff.as_bytes());
    Ok((diff, digest))
}

/// Keep a task's trajectory under `dir` as JSON lines: the run's own
/// lines, then `{"type":"outcome","outcome":...}` (P6.4).
pub fn write_trajectory(
    dir: &Path,
    task_id: &str,
    lines: &[String],
    outcome: &serde_json::Value,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("trajectory dir: {e}"))?;
    let path = dir.join(format!("{task_id}.jsonl"));
    let mut text = String::new();
    for l in lines {
        text.push_str(l);
        text.push('\n');
    }
    text.push_str(&serde_json::json!({"type": "outcome", "outcome": outcome}).to_string());
    text.push('\n');
    std::fs::write(&path, text).map_err(|e| format!("trajectory: {e}"))?;
    Ok(path)
}

/// A full-checkout task's check spec (P6, P7.1): the corpus row's
/// `check` object.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TaskCheck {
    /// The start state (the commit's first parent).
    pub parent: String,
    pub hidden: Vec<HiddenFile>,
    pub checker: Checker,
    pub fail_to_pass: Vec<String>,
    /// Fixed by the control rows (P6.5); empty until then.
    #[serde(default)]
    pub pass_to_pass: Vec<String>,
}

/// One task's control row (P6.5).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ControlRow {
    pub id: String,
    /// The untouched start, hidden tests applied, passes no FAIL_TO_PASS.
    pub start_fails: bool,
    /// Each reference run compiled and passed every FAIL_TO_PASS.
    pub reference_passes: [bool; 2],
    /// Passed in both reference runs, FAIL_TO_PASS excluded.
    pub pass_to_pass: Vec<String>,
    /// The rule a task failed; `None` keeps it.
    pub excluded: Option<String>,
    /// The start check's and the reference checks' log tails.
    pub logs: [String; 3],
}

/// Judge one task's control runs (P6.5).
pub fn judge_control(
    id: &str,
    f2p: &[String],
    start: &CheckResult,
    reference: &CheckResult,
    again: &CheckResult,
) -> ControlRow {
    let passed = |c: &CheckResult, n: &String| c.results.get(n) == Some(&TestStatus::Passed);
    let start_passes: Vec<&String> = f2p.iter().filter(|n| passed(start, n)).collect();
    let run_ok = |c: &CheckResult| c.compiled && f2p.iter().all(|n| passed(c, n));
    let reference_passes = [run_ok(reference), run_ok(again)];
    let pass_to_pass: Vec<String> = reference
        .results
        .iter()
        .filter(|(n, s)| **s == TestStatus::Passed && passed(again, n) && !f2p.contains(n))
        .map(|(n, _)| n.clone())
        .collect();
    let missed = |c: &CheckResult| -> String {
        let m: Vec<&str> = f2p
            .iter()
            .filter(|n| !passed(c, n))
            .map(String::as_str)
            .collect();
        if !c.compiled {
            "did not compile".into()
        } else {
            format!("missed: {}", m.join(", "))
        }
    };
    let excluded = if f2p.is_empty() {
        Some("no FAIL_TO_PASS test".to_string())
    } else if !start_passes.is_empty() {
        Some(format!(
            "the untouched start passes a FAIL_TO_PASS test: {}",
            start_passes
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))
    } else if !reference_passes[0] {
        Some(format!(
            "the reference did not pass twice (run 1 {})",
            missed(reference)
        ))
    } else if !reference_passes[1] {
        Some(format!(
            "the reference did not pass twice (run 2 {})",
            missed(again)
        ))
    } else {
        None
    };
    ControlRow {
        id: id.to_string(),
        start_fails: start_passes.is_empty(),
        reference_passes,
        pass_to_pass,
        excluded,
        logs: [
            start.log_tail.clone(),
            reference.log_tail.clone(),
            again.log_tail.clone(),
        ],
    }
}

/// Run one task's control rows (P6.5): the start state with the hidden
/// tests applied, then the reference commit twice. Each in its own
/// worktree at `wt_path`, removed after.
pub fn control_task(
    repo: &Path,
    id: &str,
    commit: &str,
    check: &TaskCheck,
    wt_path: &Path,
    node_modules: Option<&Path>,
    env: &CheckerEnv,
) -> Result<ControlRow, String> {
    let run_at = |rev: &str| -> Result<CheckResult, String> {
        let wt = TaskWorktree::add(repo, rev, wt_path, node_modules)?;
        let result = apply_hidden(repo, commit, wt.path(), &check.hidden)
            .and_then(|()| run_checker(wt.path(), &check.checker, env));
        wt.remove()?;
        result
    };
    let start = run_at(&check.parent)?;
    let reference = run_at(commit)?;
    let again = run_at(commit)?;
    Ok(judge_control(
        id,
        &check.fail_to_pass,
        &start,
        &reference,
        &again,
    ))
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

    /// P6.2: the test module is the file's tail from its LAST top-level
    /// `#[cfg(test)]` (attributes allowed between) `mod tests`; a file
    /// without one is all code. The P7.0 count used the same rule.
    #[test]
    fn the_test_module_is_the_tail_from_the_last_cfg_test_mod_tests() {
        let text = "fn a() {}\n#[cfg(test)]\nmod tests_util {}\n#[cfg(test)]\n#[allow(dead_code)]\nmod tests {\n    #[test]\n    fn t() {}\n}\n";
        let (code, test) = split_test_module(text);
        assert_eq!(code, "fn a() {}\n#[cfg(test)]\nmod tests_util {}\n");
        assert!(test.starts_with("#[cfg(test)]\n#[allow(dead_code)]\nmod tests {"));
        assert_eq!(format!("{code}{test}"), text);
        assert_eq!(split_test_module("fn a() {}\n"), ("fn a() {}\n", ""));
        // An indented one is not top level.
        assert_eq!(
            split_test_module("    #[cfg(test)]\n    mod tests {}\n").1,
            ""
        );
    }

    /// P6.2: after the run the runner applies the hidden tests: a `whole`
    /// file becomes the commit's file; a `test_module` file keeps the
    /// agent's code and takes the commit's test module.
    #[test]
    fn the_hidden_tests_are_applied_over_the_agents_files() {
        let (repo, parent, _commit) = scratch_repo("hidden");
        std::fs::write(
            repo.join("lib.rs"),
            "fn reference() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn new_test() {}\n}\n",
        )
        .expect("lib");
        git(&repo, &["add", "-A"]).expect("add");
        git(&repo, &["commit", "-qm", "lib"]).expect("commit");
        let commit2 = git(&repo, &["rev-parse", "HEAD"])
            .expect("rev")
            .trim()
            .to_string();
        let path = repo.with_extension("wt");
        let wt = TaskWorktree::add(&repo, &parent, &path, None).expect("add");
        std::fs::write(
            wt.path().join("lib.rs"),
            "fn agent() {}\n#[cfg(test)]\nmod tests {\n    fn agents_own() {}\n}\n",
        )
        .expect("agent");
        std::fs::create_dir_all(wt.path().join("tests")).expect("dir");
        std::fs::write(wt.path().join("tests/t.rs"), "agent edit\n").expect("agent t");
        let hidden = vec![
            HiddenFile {
                path: "tests/t.rs".into(),
                kind: HiddenKind::Whole,
            },
            HiddenFile {
                path: "lib.rs".into(),
                kind: HiddenKind::TestModule,
            },
        ];
        apply_hidden(&repo, &commit2, wt.path(), &hidden).expect("apply");
        assert_eq!(
            std::fs::read_to_string(wt.path().join("tests/t.rs")).expect("t"),
            "#[test] fn t() {}\n"
        );
        assert_eq!(
            std::fs::read_to_string(wt.path().join("lib.rs")).expect("lib"),
            "fn agent() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn new_test() {}\n}\n"
        );
        wt.remove().expect("remove");
        std::fs::remove_dir_all(&repo).ok();
    }

    /// P6.2: cargo's output reads as per-test statuses; a compile error
    /// marks the check not compiled.
    #[test]
    fn cargo_output_reads_as_statuses_and_compile_state() {
        let out =
            "running 3 tests\ntest a::tests::x ... ok\ntest b ... FAILED\ntest c ... ignored\n";
        let (compiled, results) = parse_cargo(out);
        assert!(compiled);
        assert_eq!(results["a::tests::x"], TestStatus::Passed);
        assert_eq!(results["b"], TestStatus::Failed);
        assert_eq!(results["c"], TestStatus::Ignored);
        let (compiled, results) =
            parse_cargo("error[E0425]: cannot find function\nerror: could not compile `x`\n");
        assert!(!compiled);
        assert!(results.is_empty());
    }

    /// P6.2: vitest's JSON report reads as `file > full name` statuses,
    /// the shape the corpus names its TS tests in.
    #[test]
    fn the_vitest_report_reads_as_file_and_full_name() {
        let report = r#"{"testResults":[{"name":"/w/shell/tests/a.test.ts","assertionResults":[
            {"fullName":"group one_test","status":"passed"},
            {"fullName":"two","status":"failed"},
            {"fullName":"three","status":"skipped"}]}]}"#;
        let results = parse_vitest(report).expect("report");
        assert_eq!(results["a.test.ts > group one_test"], TestStatus::Passed);
        assert_eq!(results["a.test.ts > two"], TestStatus::Failed);
        assert_eq!(results["a.test.ts > three"], TestStatus::Ignored);
        assert!(parse_vitest("not json").is_none());
    }

    fn check(compiled: bool, rows: &[(&str, TestStatus)]) -> CheckResult {
        CheckResult {
            compiled,
            results: rows.iter().map(|(n, s)| (n.to_string(), *s)).collect(),
            log_tail: String::new(),
        }
    }

    /// P6.3 (D5): compile@1 and test@1 need a changed touched file, so a
    /// no-op fails them; resolve@1 is FAIL_TO_PASS and PASS_TO_PASS green
    /// on a compiled tree; a listed test the checker never reported is
    /// a miss, named.
    #[test]
    fn scoring_follows_d5() {
        use TestStatus::*;
        let f2p = vec!["new".to_string()];
        let p2p = vec!["old".to_string()];
        let green = check(
            true,
            &[("new", Passed), ("old", Passed), ("other", Ignored)],
        );
        let s = score(&green, &f2p, &p2p, true);
        assert!(s.compile && s.tests && s.resolve, "{s:?}");

        let s = score(&green, &f2p, &p2p, false);
        assert!(!s.compile && !s.tests, "a no-op fails compile@1 and test@1");

        let red = check(true, &[("new", Failed), ("old", Passed)]);
        let s = score(&red, &f2p, &p2p, true);
        assert!(s.compile && !s.tests && !s.resolve);
        assert_eq!(s.f2p_missed, vec!["new".to_string()]);

        let missing = check(true, &[("old", Passed)]);
        let s = score(&missing, &f2p, &p2p, true);
        assert!(!s.resolve);
        assert_eq!(s.f2p_missed, vec!["new".to_string()]);

        let broken = check(false, &[]);
        let s = score(&broken, &f2p, &p2p, true);
        assert!(!s.compile && !s.tests && !s.resolve);
        assert_eq!(s.p2p_missed, vec!["old".to_string()]);
    }

    /// P6.3: "changed" compares each touched file's bytes in the worktree
    /// with the start state; a file created or deleted is a change.
    #[test]
    fn a_touched_file_changed_is_read_against_the_start_state() {
        let (repo, parent, _commit) = scratch_repo("changed");
        let path = repo.with_extension("wt");
        let wt = TaskWorktree::add(&repo, &parent, &path, None).expect("add");
        let files = vec!["a.txt".to_string(), "new.txt".to_string()];
        assert!(!touched_changed(&repo, &parent, wt.path(), &files).expect("same"));
        std::fs::write(wt.path().join("new.txt"), "x").expect("new");
        assert!(touched_changed(&repo, &parent, wt.path(), &files).expect("new"));
        std::fs::remove_file(wt.path().join("new.txt")).expect("rm");
        std::fs::remove_file(wt.path().join("a.txt")).expect("rm a");
        assert!(touched_changed(&repo, &parent, wt.path(), &files).expect("deleted"));
        wt.remove().expect("remove");
        std::fs::remove_dir_all(&repo).ok();
    }

    /// P6.4: each touched file's end state is a SHA-256 (or "absent"),
    /// the agent's whole diff against the start is kept with its SHA-256,
    /// and the copied node_modules never enters the diff.
    #[test]
    fn the_end_state_and_the_diff_are_digested() {
        let (repo, parent, _commit) = scratch_repo("digest");
        let nm = repo.join("nm-source");
        std::fs::create_dir_all(&nm).expect("nm");
        let path = repo.with_extension("wt");
        let wt = TaskWorktree::add(&repo, &parent, &path, Some(&nm)).expect("add");
        std::fs::write(wt.path().join("a.txt"), "three\n").expect("a");
        std::fs::write(wt.path().join("b.txt"), "new\n").expect("b");
        // The repo ignores node_modules (as brain-server's .gitignore does):
        // the diff step must not trip over the ignored link.
        std::fs::write(wt.path().join(".gitignore"), "node_modules\n").expect("ignore");
        let files = vec!["a.txt".to_string(), "gone.txt".to_string()];
        let digests = end_state_digests(wt.path(), &files).expect("digests");
        assert_eq!(
            digests,
            vec![
                // sha256 of "three\n"
                (
                    "a.txt".to_string(),
                    "f6936912184481f5edd4c304ce27c5a1a827804fc7f329f43d273b8621870776".to_string()
                ),
                ("gone.txt".to_string(), "absent".to_string()),
            ]
        );
        let (diff, digest) = agent_diff(wt.path()).expect("diff");
        assert!(diff.contains("+three"), "{diff}");
        assert!(diff.contains("b.txt"), "{diff}");
        assert!(!diff.contains("shell/node_modules"), "{diff}");
        assert_eq!(digest, sha256_hex(diff.as_bytes()));
        let (again, _) = agent_diff(wt.path()).expect("again");
        assert_eq!(again, diff, "digesting twice reads the same diff");
        wt.remove().expect("remove");
        std::fs::remove_dir_all(&repo).ok();
    }

    /// P6.4: the trajectory is kept as JSON lines under the store: the
    /// run's own lines, then one outcome line.
    #[test]
    fn the_trajectory_is_json_lines_under_the_store() {
        let dir = std::env::temp_dir().join(format!("coder-bench-traj-{}", std::process::id()));
        let lines = vec![r#"{"type":"turn_start"}"#.to_string()];
        let outcome = serde_json::json!({"id": "t1", "resolve": false});
        let path = write_trajectory(&dir, "t1", &lines, &outcome).expect("write");
        assert_eq!(path, dir.join("t1.jsonl"));
        let text = std::fs::read_to_string(&path).expect("read");
        let rows: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).expect("a JSON line"))
            .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["type"], "outcome");
        assert_eq!(rows[1]["outcome"]["id"], "t1");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// P6.5: a task is kept only when the untouched start fails every
    /// FAIL_TO_PASS test and the reference passes them all twice on a
    /// compiled tree; PASS_TO_PASS is what passed in both reference runs,
    /// FAIL_TO_PASS excluded. Each exclusion names its rule.
    #[test]
    fn the_control_rows_keep_or_exclude_by_rule() {
        use TestStatus::*;
        let f2p = vec!["new".to_string()];
        let start = check(false, &[]);
        let r1 = check(true, &[("new", Passed), ("old", Passed), ("flaky", Passed)]);
        let r2 = check(true, &[("new", Passed), ("old", Passed), ("flaky", Failed)]);
        let row = judge_control("t", &f2p, &start, &r1, &r2);
        assert_eq!(row.excluded, None);
        assert_eq!(row.pass_to_pass, vec!["old".to_string()]);
        assert!(row.start_fails && row.reference_passes == [true, true]);

        let passing_start = check(true, &[("new", Passed)]);
        let row = judge_control("t", &f2p, &passing_start, &r1, &r2);
        assert_eq!(
            row.excluded.as_deref(),
            Some("the untouched start passes a FAIL_TO_PASS test: new")
        );

        let once = check(true, &[("new", Failed)]);
        let row = judge_control("t", &f2p, &start, &r1, &once);
        assert_eq!(
            row.excluded.as_deref(),
            Some("the reference did not pass twice (run 2 missed: new)")
        );

        let row = judge_control("t", &[], &start, &r1, &r2);
        assert_eq!(row.excluded.as_deref(), Some("no FAIL_TO_PASS test"));
    }

    /// P6.2: the TS compile step generates paraglide's messages before
    /// svelte-check reads them (a fresh worktree has none; the vite plugin
    /// only builds them when vitest starts), and every step must pass.
    #[test]
    fn the_ts_compile_steps_build_paraglide_before_svelte_check() {
        let steps = ts_compile_steps();
        let at = |tool: &str| steps.iter().position(|s| s[0] == tool).expect(tool);
        assert!(at("svelte-kit") < at("svelte-check"));
        assert!(at("paraglide-js") < at("svelte-check"));
        let paraglide = &steps[at("paraglide-js")];
        assert!(
            paraglide
                .windows(2)
                .any(|w| w == ["--outdir", "./src/paraglide"])
        );
        assert!(
            paraglide
                .windows(2)
                .any(|w| w == ["--project", "./project.inlang"])
        );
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

        std::fs::create_dir_all(nm.join("pkg")).expect("nm pkg");
        std::fs::write(nm.join("pkg/index.js"), "export {};\n").expect("nm file");
        let wt = TaskWorktree::add(&repo, &parent, &path, Some(&nm)).expect("add ts");
        let copy = wt.path().join("shell/node_modules");
        // A copy, not a symlink: svelte-check resolves `.svelte` type
        // exports wrongly through a linked node_modules.
        assert!(
            !std::fs::symlink_metadata(&copy)
                .expect("node_modules")
                .file_type()
                .is_symlink(),
            "node_modules must be a real directory"
        );
        assert_eq!(
            std::fs::read_to_string(copy.join("pkg/index.js")).expect("copied file"),
            "export {};\n"
        );
        wt.remove().expect("remove");
        assert!(nm.join("pkg/index.js").exists(), "the source is untouched");
        std::fs::remove_dir_all(&repo).ok();
    }
}
