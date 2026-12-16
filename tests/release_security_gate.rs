//! The pre-tag security check (`scripts/release-security-check.sh`).
//!
//! `pnpm audit` and CodeQL run on a push to main and never on a tag, and the
//! publish step reads "no run for this tag" as a paths-filtered skip, so
//! neither could stop a release. The check closes that before the tag exists.
//!
//! These arms RUN the script in a scratch repository with a fake `gh`,
//! `cargo`, `pnpm` and `npm` on `PATH`. The law they hold: an answer GitHub
//! did not give, a scan that failed, or a scan of different code is never a
//! pass.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const RUST: &str = "/language:rust";
const TYPESCRIPT: &str = "/language:javascript-typescript";

fn source(path: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).expect("source readable")
}

/// A scratch repository holding the real script and the real workflow.
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("brain-security-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let s = Scratch { dir };
        for sub in ["scripts", ".github/workflows", "shell", "plugin", "bin"] {
            fs::create_dir_all(s.dir.join(sub)).expect("mkdir");
        }
        for path in [
            "scripts/release-security-check.sh",
            ".github/workflows/codeql.yml",
        ] {
            s.write(path, &source(path));
        }
        s.write(".gitignore", "/bin/\n/gh-*\n");
        s.write("Cargo.lock", "");
        for tool in ["cargo", "cargo-audit", "pnpm", "npm"] {
            s.tool(tool, "exit 0");
        }
        // Each endpoint answers from its own file; a missing file is an API
        // failure, which is how the unreachable arm is driven.
        s.tool(
            "gh",
            r#"case "$*" in
  *actions/workflows*) cat gh-runs ;;
  *analyses*) cat gh-analyses ;;
  *alerts*) cat gh-alerts ;;
  *) exit 9 ;;
esac"#,
        );
        s.git(&["init", "-q"]);
        s.commit();
        s.write("gh-runs", "completed\n");
        s.write("gh-alerts", "");
        s.scanned(&s.head(), "");
        s
    }

    fn write(&self, path: &str, body: &str) {
        fs::write(self.dir.join(path), body).expect("write");
    }

    fn tool(&self, name: &str, body: &str) {
        let path = self.dir.join("bin").join(name);
        fs::write(&path, format!("#!/usr/bin/env bash\n{body}\n")).expect("write the fake tool");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .current_dir(&self.dir)
            .output()
            .expect("spawn git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "c"]);
    }

    fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    /// Both languages analysed at `sha`; the Rust one carries `error`.
    fn scanned(&self, sha: &str, error: &str) {
        self.write(
            "gh-analyses",
            &format!("{sha}\t{RUST}\t{error}\n{sha}\t{TYPESCRIPT}\t\n"),
        );
    }

    fn check(&self) -> (Option<i32>, String) {
        let path = std::env::var("PATH").unwrap_or_default();
        let out: Output = Command::new("bash")
            .args(["scripts/release-security-check.sh", "o/r", "2", "0"])
            .current_dir(&self.dir)
            .env("PATH", format!("{}:{path}", self.dir.join("bin").display()))
            .output()
            .expect("spawn the security check");
        let text = [out.stdout, out.stderr].concat();
        (
            out.status.code(),
            String::from_utf8_lossy(&text).into_owned(),
        )
    }

    fn refuses(&self, code: i32, says: &str) {
        let (status, text) = self.check();
        assert_eq!(status, Some(code), "{text}");
        assert!(text.contains(says), "must say {says:?}: {text}");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_clean_scan_of_head_passes_and_an_open_alert_refuses() {
    let s = Scratch::new("head");
    let (status, text) = s.check();
    assert_eq!(status, Some(0), "{text}");
    s.write("gh-alerts", "#117 rust/unsafe-deserialization src/a.rs:1\n");
    s.refuses(1, "#117 rust/unsafe-deserialization");
}

/// A failed analysis is listed beside the good ones, with zero results.
#[test]
fn a_failed_or_partial_or_missing_scan_is_never_a_pass() {
    let s = Scratch::new("failed");
    s.scanned(&s.head(), "unsuccessful execution");
    s.refuses(1, "no usable CodeQL scan");
    s.write("gh-analyses", &format!("{}\t{RUST}\t\n", s.head()));
    s.refuses(1, "no usable CodeQL scan");
    s.write("gh-analyses", "");
    s.write("gh-runs", "");
    s.refuses(1, "no usable CodeQL scan");
}

#[test]
fn a_running_scan_is_waited_for_and_then_refused() {
    let s = Scratch::new("running");
    s.write("gh-analyses", "");
    s.write("gh-runs", "in_progress\n");
    s.refuses(1, "has not finished");
}

/// The workflow skips docs-only pushes, so an older scan stands for those and
/// for nothing else.
#[test]
fn an_older_scan_stands_only_for_a_docs_only_difference() {
    let s = Scratch::new("docs");
    fs::create_dir_all(s.dir.join("docs/deep")).expect("mkdir");
    s.write("docs/deep/a.txt", "x");
    s.write("README.md", "x");
    s.write("plugin/README.md", "x");
    s.commit();
    let (status, text) = s.check();
    assert_eq!(status, Some(0), "{text}");
    s.write("plugin/index.ts", "x");
    s.commit();
    s.refuses(1, "no usable CodeQL scan");
}

#[test]
fn an_unanswered_question_refuses() {
    for endpoint in ["gh-runs", "gh-analyses", "gh-alerts"] {
        let s = Scratch::new(&format!("silent-{endpoint}"));
        fs::remove_file(s.dir.join(endpoint)).expect("remove");
        s.refuses(3, "GitHub did not answer");
    }
}

#[test]
fn each_failing_audit_refuses_by_name() {
    for (tool, says) in [
        ("cargo", "audit failed: cargo Cargo.lock"),
        ("pnpm", "audit failed: pnpm shell"),
        ("npm", "audit failed: npm plugin"),
    ] {
        let s = Scratch::new(&format!("audit-{tool}"));
        s.tool(tool, "echo CVE-0000-0000; exit 1");
        s.refuses(1, says);
        s.refuses(1, "CVE-0000-0000");
    }
}

/// The check counts only if the release runs it, before the tag exists.
#[test]
fn the_release_script_runs_the_security_check_before_it_tags() {
    let script = source("scripts/release.sh");
    let check = script
        .find("if ! bash \"$(dirname \"${BASH_SOURCE[0]}\")/release-security-check.sh\"")
        .expect("release.sh must refuse when the security check does not pass");
    let tag = script
        .find("git tag -a \"$TAG\"")
        .expect("release.sh must still create the annotated tag");
    assert!(check < tag, "the security check must run before the tag");
}
