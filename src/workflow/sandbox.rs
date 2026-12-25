//! The OS boundary for the exec path.
//!
//! The ONE process path stays `hostcalls::exec_effect_in` (behind
//! `exec_effect_for`); the selected OS backend (by default the platform's:
//! Seatbelt on macOS, Landlock on Linux) runs the same screened argv under
//! a real confinement boundary instead of the same-user inherited posture,
//! which only an explicit `inherited` knob selects. Three laws shape everything
//! here:
//!
//! 1. **Deny-default, compiled-in.** The Seatbelt profile is a `const` —
//!    deny everything, grant read + process-exec, scope writes to the
//!    realized workdir and the realized temp dir, deny network explicitly.
//!    The operator may SELECT a backend; the operator never supplies
//!    profile text. Allow-default profiles have documented escape vectors
//!    and are forbidden by construction here.
//! 2. **Realized paths.** Seatbelt evaluates canonical paths: a profile
//!    subpath written as `/tmp/...` does not authorize `/private/tmp/...`.
//!    Every subpath therefore comes from `fs::canonicalize`, and paths
//!    carrying profile metacharacters are refused, never rendered.
//! 3. **Fail-closed everywhere.** An unknown knob value is a named refusal,
//!    never a silent inherit; a requested backend that cannot enforce
//!    (landlock reporting partial or absent enforcement) is a named
//!    refusal, never unconfined execution; the worker thread panicking is
//!    a typed refusal, never a poisoned server. The handle's `Drop` kills
//!    and reaps on every path out.
//!
//! What a command may read differs by platform. Seatbelt denies the store,
//! the keys and the usual credential files by name. Landlock only grants:
//! it cannot take a path back out of the read grant on `/`, so on Linux a
//! sandboxed command can read whatever the service user can. There, run the
//! server as a user that owns nothing else.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use brain_engine_sdk::hostcall::CancellationToken;
use brain_engine_sdk::sandbox::{
    Backend, KillReason, SandboxOutcome, SandboxProvider, SandboxSpec, SandboxStatus,
};

use crate::backup::{PrivateFile, unique_name};
use crate::workflow::hostcalls::EFFECT_OUTPUT_CAP;

/// What stops a running command early: the run's cancel, polled by the
/// wait loops every tick. `true` means stop now.
pub(crate) type Stop = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

/// How long a pipe reader may take to finish once the group is dead. A
/// reader that outlives it is detached (its pipe closes when the last
/// holder dies); the call never waits on it.
pub(crate) const READER_JOIN_BOUND: Duration = Duration::from_secs(1);

/// SIGKILL to a whole process group. The exec child leads its own group
/// (`process_group(0)` at spawn), so this reaches what it left behind
/// too. A group already gone is not an error.
// The one FFI call here: std has no group kill, and a process-spawning
// `kill` would not exist on every host (NixOS has no /bin/kill).
#[allow(unsafe_code)]
pub(crate) fn kill_group(pgid: u32) -> std::io::Result<()> {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // Same values on macOS and Linux.
    const SIGKILL: i32 = 9;
    const ESRCH: i32 = 3;
    let Ok(pgid) = i32::try_from(pgid) else {
        return Err(std::io::Error::other("pid out of range"));
    };
    // 0 and 1 would name our own group or every process: never.
    if pgid <= 1 {
        return Err(std::io::Error::other("refusing to signal group 0 or 1"));
    }
    // SAFETY: kill(2) takes two integers and touches no memory of ours;
    // the argument is a negated child pid checked above to be > 1.
    let rc = unsafe { kill(-pgid, SIGKILL) };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(ESRCH) {
        Ok(())
    } else {
        Err(err)
    }
}

/// Kill the child's group and reap the child. Every outcome is logged:
/// a failure here leaves a process behind, and that must be visible.
pub(crate) fn end_group(child: &mut std::process::Child, why: &str) {
    if let Err(e) = kill_group(child.id()) {
        tracing::warn!(error = %e, why, "exec: the process-group kill failed");
    }
    if let Err(e) = child.wait() {
        tracing::warn!(error = %e, why, "exec: reaping the child failed");
    }
}

/// Join a pipe reader, waiting at most [`READER_JOIN_BOUND`]. A reader
/// still running then is detached and its output dropped.
pub(crate) fn join_bounded(reader: std::thread::JoinHandle<Vec<u8>>) -> Vec<u8> {
    let until = Instant::now() + READER_JOIN_BOUND;
    while !reader.is_finished() {
        if Instant::now() >= until {
            tracing::warn!("exec: a pipe reader outlived the bound; detached");
            return Vec::new();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    reader.join().unwrap_or_default()
}

// ── selection ────────────────────────────────────────────────────────────

/// The operator knob: which backend the exec path wraps its spawns in.
/// Unset → the platform's OS backend on every profile (hardening A1:
/// macOS `sandbox-exec`, Linux `landlock`). `inherited` stays available
/// and keeps its meaning: screened, same-user, no OS boundary. An unknown
/// value is a named refusal, never a silent inherit — the operator asked
/// for something this build does not name.
pub(crate) fn selected_backend_for_exec() -> Result<Backend, String> {
    match std::env::var("BRAIN_ENGINE_SANDBOX_BACKEND") {
        Ok(raw) if !raw.trim().is_empty() => Backend::from_knob(&raw)
            .ok_or_else(|| format!("BRAIN_ENGINE_SANDBOX_BACKEND names no known backend: '{raw}'")),
        _ => Ok(Backend::platform_default()),
    }
}

/// The backend a coding run's exec runs under, or the reason it has none.
/// A coding run never execs unconfined: the inherited posture, or a
/// backend this platform does not build, refuses by name, and the prompt
/// then does not offer the tool.
pub(crate) fn exec_boundary() -> Result<Backend, String> {
    match selected_backend_for_exec()? {
        Backend::Inherited => Err("exec needs an OS boundary; \
             BRAIN_ENGINE_SANDBOX_BACKEND=inherited runs commands without one, so a \
             coding run does not offer exec. Unset it to use the platform's sandbox"
            .into()),
        Backend::Landlock if !cfg!(target_os = "linux") => Err("exec needs an OS boundary; \
             the landlock backend is not built on this platform"
            .into()),
        Backend::SandboxExec if !cfg!(target_os = "macos") => Err("exec needs an OS boundary; \
             the sandbox-exec backend is not built on this platform"
            .into()),
        backend => Ok(backend),
    }
}

/// The effective wall-clock budget for a sandboxed spawn: the caller's spec
/// budget intersected with the exec handler's ceiling (whose value is the
/// SDK `Budget::effective_timeout()` default). Whichever is smaller kills.
#[cfg(test)]
pub(crate) fn effective_budget(spec_budget: Duration, handler_budget: Duration) -> Duration {
    spec_budget.min(handler_budget)
}

// ── the deny-default Seatbelt profile ────────────────────────────────────

/// The compiled-in profile. Deny default; read everywhere; exec allowed;
/// writes scoped to the two realized subpaths rendered by
/// [`seatbelt_profile`]; network denied explicitly (defense against
/// allow-creep — a future grant can never silently re-open it).
///
/// Measured 2026-12-08 against a real `cargo build` and `cargo test`
/// (hardening A1): without `process-fork` nothing that spawns a child
/// runs (`fork: Operation not permitted`), without `sysctl-read` a Rust
/// test binary aborts at start, the rustup proxy writes `/dev/null`, and
/// build tools signal their own children (scoped to this sandbox).
const SEATBELT_PROFILE: &str = r#"(version 1)
(deny default)
(allow file-read*)
(allow process-exec)
(allow process-fork)
(allow signal (target same-sandbox))
(allow sysctl-read)
(allow file-write-data (literal "/dev/null"))
(allow file-write* (subpath "{WORKDIR}"))
(allow file-write* (subpath "{TMPDIR}"))
(deny network*)
"#;

/// Characters that would let a path carry profile syntax. A canonicalized
/// path containing any of them is a named refusal, never a rendered profile.
const PROFILE_METACHARACTERS: &str = "{}()\"\\#\n";

fn realized(path: &Path) -> Result<PathBuf, String> {
    std::fs::canonicalize(path).map_err(|e| format!("path not canonicalizable: {e}"))
}

pub(crate) fn check_profile_safe(path: &Path) -> Result<(), String> {
    let text = path.to_string_lossy();
    if let Some(c) = text.chars().find(|c| PROFILE_METACHARACTERS.contains(*c)) {
        return Err(format!(
            "workdir carries a profile metacharacter ({c}); refusing to render a profile from it"
        ));
    }
    Ok(())
}

/// What under the service user's home holds keys, tokens and passwords: the
/// server's own (`docs/configuration.md`), and those of the tools people
/// commonly have installed. A sandboxed command has no reason to read them.
const SECRET_PATHS: [&str; 24] = [
    ".ssh",
    ".config/brain-server",
    "Library/Application Support/com.stewardmem.shell",
    "Library/Keychains",
    ".aws",
    ".azure",
    ".config/gcloud",
    ".config/gh",
    ".config/op",
    ".config/git/credentials",
    ".gnupg",
    ".password-store",
    ".kube",
    ".docker/config.json",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".pgpass",
    ".git-credentials",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".gem/credentials",
    ".claude/.credentials.json",
    ".codex/auth.json",
];

/// The realized paths of [`SECRET_PATHS`] under `home` (hardening A1, part
/// 3). A path that exists is canonicalized, so a symlinked `.ssh` denies its
/// target; one that does not is denied at its textual path. A path carrying
/// a profile metacharacter, or no known home, is a refusal: the profile is
/// never rendered without its deny list.
pub(crate) fn secret_read_denies(home: Option<&Path>) -> Result<Vec<PathBuf>, String> {
    let home = home.ok_or_else(|| {
        "HOME is not set; the sandbox cannot name the secret directories to deny".to_string()
    })?;
    let home = realized(home)?;
    SECRET_PATHS
        .iter()
        .map(|rel| deniable(home.join(rel)))
        .collect()
}

/// `path` as the profile names it: realized as far as it exists.
fn deniable(path: PathBuf) -> Result<PathBuf, String> {
    let named = match (path.parent(), path.file_name()) {
        _ if path.exists() => realized(&path)?,
        (Some(parent), Some(name)) if parent.exists() => realized(parent)?.join(name),
        _ => path,
    };
    check_profile_safe(&named)?;
    Ok(named)
}

/// Whether this environment variable names a file or folder of the server's
/// own secrets. By shape, so that a setting added later is covered.
fn names_a_secret(variable: &str) -> bool {
    matches!(variable, "AUTH_TOKEN_FILE" | "AGENT_TOKEN_FILE")
        || (variable.starts_with("BRAIN_")
            && ["_FILE", "_SECRET_ROOT", "_KEY_DIR", "_CONNECTOR_CONFIG_DIR"]
                .iter()
                .any(|shape| variable.ends_with(shape)))
}

/// What a sandboxed command may not open: whole paths, and the file names of
/// a store wherever one lives.
#[derive(Default)]
struct Denied {
    paths: Vec<PathBuf>,
    patterns: Vec<String>,
}

/// The store this server serves and the one it would serve by default, with
/// every journal, backup and key beside them. Named by file, not by folder:
/// a coding run's worktree may live in the same folder.
fn store_denies(home: &Path, denied: &mut Denied) -> Result<(), String> {
    let db = crate::config::brain_db_path();
    let mut roots = vec![home.join(".openclaw/workspace")];
    roots.extend(db.parent().map(Path::to_path_buf));
    if let Ok(layout) = crate::storage_layout::StorageLayout::detect() {
        roots.push(layout.root().to_path_buf());
    }
    let mut roots = roots
        .into_iter()
        .filter(|root| root.is_absolute())
        .map(deniable)
        .collect::<Result<Vec<_>, _>>()?;
    roots.sort();
    roots.dedup();
    for root in roots {
        let folder = pattern_literal(&root.to_string_lossy());
        // brain.db, brain-<domain>.db, global.db, registry.db, and whatever
        // follows the name: -wal, -shm, a snapshot's suffix.
        denied
            .patterns
            .push(format!("^{folder}/(brain(-[^/]*)?|global|registry)\\.db"));
        denied.paths.push(root.join("backups"));
        denied.paths.push(root.join("audit-chain.key"));
    }
    if db.is_absolute() {
        let db = deniable(db)?;
        denied
            .patterns
            .push(format!("^{}", pattern_literal(&db.to_string_lossy())));
    }
    Ok(())
}

/// `text` as a pattern that matches only itself. The characters a profile
/// cannot carry are refused by [`check_profile_safe`] before this.
fn pattern_literal(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            let special = ".+*?[]^$|".contains(c);
            special.then_some('\\').into_iter().chain([c])
        })
        .collect()
}

fn all_denies(home: Option<&Path>) -> Result<Denied, String> {
    let mut denied = Denied {
        paths: secret_read_denies(home)?,
        patterns: Vec::new(),
    };
    for (name, value) in std::env::vars_os() {
        let path = PathBuf::from(value);
        if names_a_secret(&name.to_string_lossy()) && path.is_absolute() {
            denied.paths.push(deniable(path)?);
        }
    }
    if let Some(home) = home {
        store_denies(home, &mut denied)?;
    }
    Ok(denied)
}

/// Render the profile: the compiled-in text, then one deny line per secret.
/// Seatbelt applies the last matching rule, so the denies come after the
/// read-everywhere grant and win over it.
fn seatbelt_profile(workdir_real: &Path, tmpdir_real: &Path, denied: &Denied) -> String {
    let mut profile = SEATBELT_PROFILE
        .replace("{WORKDIR}", &workdir_real.to_string_lossy())
        .replace("{TMPDIR}", &tmpdir_real.to_string_lossy());
    for path in &denied.paths {
        profile.push_str(&format!(
            "(deny file-read* file-write* (subpath \"{}\"))\n",
            path.to_string_lossy()
        ));
    }
    for pattern in &denied.patterns {
        profile.push_str(&format!(
            "(deny file-read* file-write* (regex #\"{pattern}\"))\n"
        ));
    }
    profile
}

// ── the handle: RAII kill + reap on every path out ───────────────────────

pub(crate) struct SandboxHandle {
    child: std::process::Child,
    out_reader: Option<std::thread::JoinHandle<Vec<u8>>>,
    err_reader: Option<std::thread::JoinHandle<Vec<u8>>>,
    _profile: Option<PrivateFile>,
}

impl SandboxHandle {
    fn spawn(
        command: &mut std::process::Command,
        profile: Option<PrivateFile>,
    ) -> Result<SandboxHandle, String> {
        use std::os::unix::process::CommandExt;
        let mut child = command
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("spawn failed: {e}"))?;
        let out_reader = drain(child.stdout.take(), EFFECT_OUTPUT_CAP);
        let err_reader = drain(child.stderr.take(), EFFECT_OUTPUT_CAP);
        Ok(SandboxHandle {
            child,
            out_reader: Some(out_reader),
            err_reader: Some(err_reader),
            _profile: profile,
        })
    }

    /// Kill + reap + collect. Every terminal path goes through here so the
    /// deadbolt law holds: no exit from the wait loop leaves a live child.
    fn collect(mut self, why: &str) -> (Vec<u8>, Vec<u8>) {
        end_group(&mut self.child, why);
        let out = take_drain(&mut self.out_reader);
        let err = take_drain(&mut self.err_reader);
        (out, err)
    }
}

/// A reader, joined with the bound: a process the command left holding
/// the pipe cannot hold the call.
fn take_drain(slot: &mut Option<std::thread::JoinHandle<Vec<u8>>>) -> Vec<u8> {
    slot.take().map(join_bounded).unwrap_or_default()
}

impl Drop for SandboxHandle {
    fn drop(&mut self) {
        end_group(&mut self.child, "handle drop");
        // The drain threads hit EOF once the child dies and finish on their
        // own; detaching them here costs nothing and cannot hang the drop.
    }
}

fn drain<R: Read + Send + 'static>(
    pipe: Option<R>,
    cap: usize,
) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = pipe {
            let mut chunk = [0u8; 8192];
            loop {
                match p.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let take = n.min(cap.saturating_sub(buf.len()));
                        buf.extend_from_slice(&chunk[..take]);
                        // Past the cap: keep draining so the child cannot
                        // block, but record nothing more.
                    }
                }
            }
        }
        buf
    })
}

// ── the wait loop: budget, cancellation, deadbolt ────────────────────────

fn wait_for_child(
    handle: SandboxHandle,
    budget: Duration,
    stop: &dyn Fn() -> bool,
) -> SandboxOutcome {
    let deadline = Instant::now() + budget;
    let mut handle = handle;
    loop {
        match handle.child.try_wait() {
            Ok(Some(status)) => {
                let code = status.code().unwrap_or(-1);
                // The command is done; what it left in its group is not
                // allowed to outlive the call or hold its pipes.
                if let Err(e) = kill_group(handle.child.id()) {
                    tracing::warn!(error = %e, "exec: the leftover-group kill failed");
                }
                let out = take_drain(&mut handle.out_reader);
                let err = take_drain(&mut handle.err_reader);
                return SandboxOutcome {
                    status: SandboxStatus::Exited { code },
                    stdout: out,
                    stderr: err,
                };
            }
            Ok(None) => {
                if stop() {
                    let (out, err) = handle.collect("cancelled");
                    return SandboxOutcome {
                        status: SandboxStatus::Killed {
                            reason: KillReason::Cancelled,
                        },
                        stdout: out,
                        stderr: err,
                    };
                }
                if Instant::now() >= deadline {
                    let (out, err) = handle.collect("deadline");
                    return SandboxOutcome {
                        status: SandboxStatus::Killed {
                            reason: KillReason::Deadline,
                        },
                        stdout: out,
                        stderr: err,
                    };
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let (out, err) = handle.collect("wait failed");
                return SandboxOutcome {
                    status: SandboxStatus::Refused {
                        reason: format!("wait failed: {e}"),
                    },
                    stdout: out,
                    stderr: err,
                };
            }
        }
    }
}

// ── the minimal child environment (the secret law) ───────────────────────

/// The child gets the same minimal environment as the inherited posture:
/// never the server's env, only what a sane tool needs. Secrets and
/// configuration cannot be exfiltrated by any allowlisted program that
/// prints its environment.
fn minimial_child_env(command: &mut std::process::Command, workdir: &Path, tmpdir: &Path) {
    command.env_clear();
    command.env("PATH", crate::workflow::hostcalls::child_path());
    command.env("HOME", workdir);
    command.env("TMPDIR", tmpdir);
}

// ── the sandbox-exec (Seatbelt) worker ───────────────────────────────────

/// A spawned-but-not-yet-waited child, for the handle laws' tests.
pub(crate) struct RunningSandbox {
    pub(crate) handle: SandboxHandle,
    #[cfg_attr(
        not(all(test, target_os = "macos")),
        allow(dead_code, reason = "read by the handle-law pins, which run on macOS")
    )]
    pub(crate) budget: Duration,
}

struct PreparedSeatbelt {
    command: std::process::Command,
    profile: PrivateFile,
    budget: Duration,
}

fn prepare_seatbelt(spec: &SandboxSpec) -> Result<PreparedSeatbelt, SandboxOutcome> {
    let refuse = |reason: String| SandboxOutcome::refused(reason);
    let workdir_real = realized(&spec.workdir).map_err(refuse)?;
    let tmpdir = std::env::temp_dir();
    let tmpdir_real = realized(&tmpdir).map_err(refuse)?;
    check_profile_safe(&workdir_real).map_err(refuse)?;
    check_profile_safe(&tmpdir_real).map_err(refuse)?;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let denied = all_denies(home.as_deref()).map_err(refuse)?;
    let rules = seatbelt_profile(&workdir_real, &tmpdir_real, &denied);
    let profile = PrivateFile::create(tmpdir_real.join(unique_name("brain-sbx-", ".sb")))
        .map_err(|e| refuse(format!("profile file: {e:#}")))?;
    std::fs::write(profile.path(), rules).map_err(|e| refuse(format!("profile file: {e}")))?;

    if spec.argv.is_empty() {
        return Err(refuse("exec requires a non-empty argv".into()));
    }
    let mut command = std::process::Command::new("/usr/bin/sandbox-exec");
    command.arg("-f").arg(profile.path());
    command.args(&spec.argv);
    command.current_dir(&spec.workdir);
    minimial_child_env(&mut command, &spec.workdir, &tmpdir);
    Ok(PreparedSeatbelt {
        command,
        profile,
        budget: spec.budget,
    })
}

fn spawn_seatbelt(spec: SandboxSpec) -> Result<RunningSandbox, SandboxOutcome> {
    let mut prepared = prepare_seatbelt(&spec)?;
    let handle = SandboxHandle::spawn(&mut prepared.command, Some(prepared.profile))
        .map_err(SandboxOutcome::refused)?;
    Ok(RunningSandbox {
        handle,
        budget: prepared.budget,
    })
}

fn seatbelt_run(spec: SandboxSpec, stop: Stop) -> SandboxOutcome {
    let budget = spec.budget;
    spawn_seatbelt(spec)
        .map(|running| wait_for_child(running.handle, budget, &*stop))
        .unwrap_or_else(std::convert::identity)
}

// ── the landlock worker (Linux, target-gated) ────────────────────────────

/// The closed enforcement vocabulary the fail-closed refusal law speaks.
/// The Linux worker feeds the real `RulesetStatus` into this mapping; the
/// law itself is platform-independent and pinned on every platform.
#[cfg(any(test, target_os = "linux"))]
pub(crate) enum Enforcement {
    Fully,
    Partially,
    Not,
}

/// Enforcement honesty: a requested boundary that the kernel cannot fully
/// enforce is a named refusal, never unconfined execution.
/// What the running kernel says about Landlock, for the refusal text.
#[cfg(any(test, target_os = "linux"))]
pub(crate) enum KernelLandlock {
    /// Not built into the kernel (`ENOSYS`).
    Missing,
    /// Built but not enabled (`EOPNOTSUPP`).
    Disabled,
    /// Available at this ABI version.
    Abi(i32),
}

/// The Landlock ABI exec needs: `ABI_V` in the Linux worker (ABI 6,
/// mainline Linux 6.12). Keep the two in step.
#[cfg(any(test, target_os = "linux"))]
pub(crate) const LANDLOCK_ABI_FLOOR: i32 = 6;

/// The refusal when the kernel cannot fully enforce the ruleset: it names
/// the kernel's ABI and the one exec needs, and states what the inherited
/// knob does (a fact, not a recommendation).
#[cfg(any(test, target_os = "linux"))]
pub(crate) fn landlock_refusal(kernel: KernelLandlock) -> String {
    let floor = LANDLOCK_ABI_FLOOR;
    let found = match kernel {
        KernelLandlock::Missing => "Landlock is not in this kernel".to_string(),
        KernelLandlock::Disabled => {
            "this kernel has Landlock but it is not enabled (the lsm= boot list)".to_string()
        }
        KernelLandlock::Abi(n) if n < floor => format!("this kernel's Landlock ABI is {n}"),
        KernelLandlock::Abi(n) => {
            return format!(
                "sandbox unavailable: landlock not fully enforced at this kernel's ABI {n}"
            );
        }
    };
    format!(
        "sandbox unavailable: {found}; exec needs {floor} (Linux 6.12). \
         BRAIN_ENGINE_SANDBOX_BACKEND=inherited runs commands without an OS boundary."
    )
}

#[cfg(any(test, target_os = "linux"))]
pub(crate) fn enforcement_decision(
    enforced: Enforcement,
    kernel: KernelLandlock,
) -> Result<(), String> {
    match enforced {
        Enforcement::Fully => Ok(()),
        Enforcement::Partially | Enforcement::Not => Err(landlock_refusal(kernel)),
    }
}

#[cfg(target_os = "linux")]
mod landlock {
    use super::*;

    // The leading `::` pins the extern crate: the module's own name is in
    // scope through the glob above, and an unqualified `landlock::...` here
    // would be ambiguous with it.
    use ::landlock::{
        ABI, Access, AccessFs, AccessNet, BitFlags, LandlockStatus, PathBeneath, PathFd, Ruleset,
        RulesetAttr, RulesetCreated, RulesetCreatedAttr, RulesetStatus,
    };

    // Newest fixed ABI: on older kernels the crate degrades best-effort and
    // the enforcement refusal above fires — honest, never half-confined.
    // Kept in step with LANDLOCK_ABI_FLOOR, which the refusal names.
    const ABI_V: ABI = ABI::V6;

    /// The kernel's own report, for the refusal text. `ABI` is
    /// non-exhaustive, so its number is read from its `Display`.
    fn kernel_landlock(status: LandlockStatus) -> KernelLandlock {
        match status {
            LandlockStatus::Available {
                effective_abi,
                kernel_abi,
            } => KernelLandlock::Abi(
                kernel_abi.unwrap_or_else(|| effective_abi.to_string().parse().unwrap_or(0)),
            ),
            LandlockStatus::NotEnabled => KernelLandlock::Disabled,
            LandlockStatus::NotImplemented => KernelLandlock::Missing,
        }
    }

    fn add_path_rule(
        created: RulesetCreated,
        path: &Path,
        access: BitFlags<AccessFs>,
    ) -> Result<RulesetCreated, String> {
        let fd = PathFd::new(path).map_err(|e| format!("landlock rule: {e}"))?;
        created
            .add_rule(PathBeneath::new(fd, access))
            .map_err(|e| format!("landlock rule: {e}"))
    }

    pub(super) fn run_landlocked(spec: SandboxSpec, stop: Stop) -> SandboxOutcome {
        super::run_isolated(move || {
            let workdir_real = match realized(&spec.workdir) {
                Ok(p) => p,
                Err(reason) => return SandboxOutcome::refused(reason),
            };
            let tmpdir_real = match realized(&std::env::temp_dir()) {
                Ok(p) => p,
                Err(reason) => return SandboxOutcome::refused(reason),
            };

            let abi = ABI_V;
            let read_everywhere = AccessFs::from_read(abi) | AccessFs::Execute;
            let opened = Ruleset::default()
                .handle_access(AccessFs::from_all(abi))
                .and_then(|rs| rs.handle_access(AccessNet::from_all(abi)))
                .and_then(|rs| rs.create());
            let created = match opened {
                Ok(rs) => rs,
                Err(e) => return SandboxOutcome::refused(format!("landlock ruleset: {e}")),
            };
            let granted = add_path_rule(created, Path::new("/"), read_everywhere)
                .and_then(|rs| add_path_rule(rs, &workdir_real, AccessFs::from_write(abi)))
                .and_then(|rs| add_path_rule(rs, &tmpdir_real, AccessFs::from_write(abi)));
            let created = match granted {
                Ok(rs) => rs,
                Err(reason) => return SandboxOutcome::refused(reason),
            };
            let status = match created.restrict_self() {
                Ok(s) => s,
                Err(e) => return SandboxOutcome::refused(format!("landlock restrict: {e}")),
            };
            // Restrict-then-spawn: the refusal fires BEFORE any child exists,
            // so a refused run cannot leave a confined orphan. Children
            // created on this (now restricted) thread inherit the
            // restriction; the thread dies after reaping.
            if let Err(reason) = enforcement_decision(
                match status.ruleset {
                    RulesetStatus::FullyEnforced => Enforcement::Fully,
                    RulesetStatus::PartiallyEnforced => Enforcement::Partially,
                    RulesetStatus::NotEnforced => Enforcement::Not,
                },
                kernel_landlock(status.landlock),
            ) {
                return SandboxOutcome::refused(reason);
            }

            let mut argv = spec.argv.iter();
            let argv0 = match argv.next() {
                Some(a) => a.clone(),
                None => return SandboxOutcome::refused("exec requires a non-empty argv"),
            };
            let mut command = std::process::Command::new(&argv0);
            command.args(argv);
            command.current_dir(&spec.workdir);
            minimial_child_env(&mut command, &spec.workdir, &tmpdir_real);
            let handle = match SandboxHandle::spawn(&mut command, None) {
                Ok(h) => h,
                Err(reason) => return SandboxOutcome::refused(reason),
            };
            wait_for_child(handle, spec.budget, &*stop)
        })
    }

    // The tests below execute ONLY on the operator's Linux CI (kernel with
    // Landlock fully enforced); this darwin host cannot compile, let alone
    // run them — the named ceiling, mirroring the fuzz named gate.
    #[cfg(test)]
    mod linux_ci {
        use super::*;

        fn scratch(tag: &str) -> PathBuf {
            let dir = std::env::temp_dir().join(format!("ll-{}-{}", std::process::id(), tag));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("scratch dir");
            dir
        }

        fn spec(argv: &[&str], workdir: &Path) -> SandboxSpec {
            SandboxSpec {
                argv: argv.iter().map(|s| s.to_string()).collect(),
                workdir: workdir.to_path_buf(),
                budget: Duration::from_secs(10),
            }
        }

        #[test]
        fn landlock_write_inside_workdir_succeeds() {
            let workdir = scratch("in");
            let inside = workdir.join("inside.txt");
            let outcome = OsBackendProvider {
                backend: Backend::Landlock,
            }
            .run(spec(
                &[
                    "/bin/sh",
                    "-c",
                    &format!("echo inside > {}", inside.display()),
                ],
                &workdir,
            ));
            assert!(
                matches!(outcome.status, SandboxStatus::Exited { code: 0 }),
                "write inside must succeed under full enforcement: {:?} / {}",
                outcome.status,
                String::from_utf8_lossy(&outcome.stderr)
            );
            let _ = std::fs::remove_dir_all(&workdir);
        }

        #[test]
        fn landlock_write_outside_workdir_fails() {
            let workdir = scratch("out");
            // The probe must target NEITHER granted write scope: the workdir
            // above AND the realized temp dir both hold write rules, and on
            // FHS Linux /tmp IS the temp dir — a /tmp probe would be inside a
            // grant. /var/tmp is distinct from /tmp and world-writable, so a
            // denial here can only come from the ruleset itself.
            let outside =
                PathBuf::from("/var/tmp").join(format!("ll-escape-{}.txt", std::process::id()));
            let outcome = OsBackendProvider {
                backend: Backend::Landlock,
            }
            .run(spec(
                &[
                    "/bin/sh",
                    "-c",
                    &format!("echo pwned > {}", outside.display()),
                ],
                &workdir,
            ));
            assert!(
                !matches!(outcome.status, SandboxStatus::Exited { code: 0 }),
                "write outside must fail under full enforcement: {:?}",
                outcome.status
            );
            let _ = std::fs::remove_dir_all(&workdir);
            let _ = std::fs::remove_file(&outside);
        }
    }
}

// ── the worker-thread island: panic containment ──────────────────────────

fn run_isolated(worker: impl FnOnce() -> SandboxOutcome + Send + 'static) -> SandboxOutcome {
    let spawned = std::thread::Builder::new()
        .name("sandbox-worker".into())
        .spawn(worker)
        .map(|handle| {
            handle.join().unwrap_or_else(|_| {
                SandboxOutcome::refused(
                    "sandbox worker panicked; the child was killed and reaped by the handle's drop",
                )
            })
        })
        .map_err(|e| SandboxOutcome::refused(format!("sandbox worker could not start: {e}")));
    spawned.unwrap_or_else(std::convert::identity)
}

// ── the provider seam ────────────────────────────────────────────────────

/// Runs one spec under a named OS backend. The inherited posture is NOT a
/// provider backend: this provider refuses it rather than silently
/// reproducing an unconfined spawn — the inherited path lives in the exec
/// handler and stays byte-for-byte today's behavior.
pub(crate) struct OsBackendProvider {
    pub(crate) backend: Backend,
}

impl SandboxProvider for OsBackendProvider {
    fn run(&self, spec: SandboxSpec) -> SandboxOutcome {
        self.run_cancellable(spec, &CancellationToken::default())
    }

    fn run_cancellable(&self, spec: SandboxSpec, cancel: &CancellationToken) -> SandboxOutcome {
        let cancel = cancel.clone();
        self.run_until(spec, std::sync::Arc::new(move || cancel.is_cancelled()))
    }
}

impl OsBackendProvider {
    /// [`SandboxProvider::run_cancellable`] with any stop signal, not only
    /// an SDK token: the exec handler passes the run's own cancel.
    fn run_until(&self, spec: SandboxSpec, stop: Stop) -> SandboxOutcome {
        match self.backend {
            Backend::Inherited => SandboxOutcome::refused(
                "the inherited posture is not an OS boundary; select a backend",
            ),
            Backend::SandboxExec => run_isolated(move || seatbelt_run(spec, stop)),
            #[cfg(target_os = "linux")]
            Backend::Landlock => landlock::run_landlocked(spec, stop),
            #[cfg(not(target_os = "linux"))]
            Backend::Landlock => SandboxOutcome::refused(
                "sandbox unavailable: landlock backend is not built on this platform",
            ),
        }
    }
}

/// The exec handler's entry into this module: one spec under one selected
/// backend, on the worker island.
/// The run's stop signal reaches the wait loop (hardening A2; it used to
/// pass a default token that nothing ever cancelled).
pub(crate) fn exec_sandboxed(
    spec: SandboxSpec,
    backend: Backend,
    stop: Option<Stop>,
) -> SandboxOutcome {
    let stop = stop.unwrap_or_else(|| std::sync::Arc::new(|| false));
    OsBackendProvider { backend }.run_until(spec, stop)
}

/// Spawns without waiting — the handle laws' test seam (macOS-only tests).
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn spawn_sandboxed(
    spec: SandboxSpec,
    backend: Backend,
) -> Result<RunningSandbox, SandboxOutcome> {
    match backend {
        Backend::SandboxExec => spawn_seatbelt(spec),
        _ => Err(SandboxOutcome::refused(
            "spawn_sandboxed is the sandbox-exec test seam",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serializes every test that touches process-global env vars: the
    /// crate-wide lock, so these cannot race the exec pins in hostcalls
    /// (a private lock here let them set the allowlist mid-test there).
    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        crate::test_support::lock_env()
    }

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sbx-test-{}-{}", std::process::id(), tag));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn spec(argv: &[&str], workdir: &Path, budget: Duration) -> SandboxSpec {
        SandboxSpec {
            argv: argv.iter().map(|s| s.to_string()).collect(),
            workdir: workdir.to_path_buf(),
            budget,
        }
    }

    #[cfg(target_os = "macos")]
    fn profiles_of(workdir: &Path) -> usize {
        let named = realized(workdir).expect("the workdir");
        std::fs::read_dir(std::env::temp_dir())
            .expect("the temp dir")
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| path.extension().is_some_and(|kind| kind == "sb"))
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .filter(|rules| rules.contains(&*named.to_string_lossy()))
            .count()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_command_that_never_starts_leaves_no_profile() {
        let workdir = scratch_dir("never-starts");
        for argv in [&[][..], &["/usr/bin/true\0"]] {
            let outcome = seatbelt().run(spec(argv, &workdir, Duration::from_secs(1)));
            assert!(
                matches!(outcome.status, SandboxStatus::Refused { .. }),
                "{outcome:?}"
            );
            assert_eq!(profiles_of(&workdir), 0);
        }
        let _ = std::fs::remove_dir_all(&workdir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_command_that_ends_leaves_no_profile() {
        let workdir = scratch_dir("ends");
        let outcome = seatbelt().run(spec(&["/usr/bin/true"], &workdir, Duration::from_secs(10)));
        assert!(
            matches!(outcome.status, SandboxStatus::Exited { .. }),
            "{outcome:?}"
        );
        assert_eq!(profiles_of(&workdir), 0);
        let _ = std::fs::remove_dir_all(&workdir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_command_that_is_stopped_keeps_its_profile_until_then() {
        let workdir = scratch_dir("stopped");
        for (budget, cancelled, reason) in [
            (Duration::from_secs(30), true, KillReason::Cancelled),
            (Duration::from_millis(300), false, KillReason::Deadline),
        ] {
            let asked = spec(&["/bin/sleep", "30"], &workdir, budget);
            let running = spawn_sandboxed(asked, Backend::SandboxExec).expect("spawned");
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(profiles_of(&workdir), 1);
            let outcome = wait_for_child(running.handle, running.budget, &|| cancelled);
            assert_eq!(outcome.status, SandboxStatus::Killed { reason });
            assert_eq!(profiles_of(&workdir), 0);
        }
        let _ = std::fs::remove_dir_all(&workdir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn commands_prepared_at_once_each_keep_a_profile_of_their_own() {
        let _env = env_lock();
        let workdir = scratch_dir("at-once");
        let start = std::sync::Barrier::new(16);
        let own = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|threads| {
            for _ in 0..16 {
                threads.spawn(|| {
                    for _ in 0..8 {
                        let asked = spec(&["/usr/bin/true"], &workdir, Duration::from_secs(1));
                        start.wait();
                        let ready = prepare_seatbelt(&asked);
                        start.wait();
                        if let Ok(ready) = ready
                            && let Some(profile) = ready.command.get_args().nth(1)
                            && std::fs::remove_file(profile).is_ok()
                        {
                            own.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                });
            }
        });
        assert_eq!(own.into_inner(), 16 * 8);
        let _ = std::fs::remove_dir_all(&workdir);
    }

    #[cfg(target_os = "macos")]
    fn seatbelt() -> OsBackendProvider {
        OsBackendProvider {
            backend: Backend::SandboxExec,
        }
    }

    #[test]
    fn knob_vocabulary_is_closed_and_never_silently_inherits() {
        let _g = env_lock();
        unsafe {
            std::env::remove_var("BRAIN_ENGINE_SANDBOX_BACKEND");
        }
        // Hardening A1: unset selects the platform's OS backend on every
        // profile (macOS: sandbox-exec; Linux: landlock), never inherited.
        assert_eq!(selected_backend_for_exec(), Ok(Backend::platform_default()));
        #[cfg(target_os = "macos")]
        assert_eq!(selected_backend_for_exec(), Ok(Backend::SandboxExec));

        for named in ["inherited", "sandbox-exec", "landlock"] {
            unsafe { std::env::set_var("BRAIN_ENGINE_SANDBOX_BACKEND", named) };
            assert_eq!(
                selected_backend_for_exec(),
                Ok(Backend::from_knob(named).unwrap())
            );
        }
        for unnamed in ["gvisor", "allow-everything", "sandbox exec"] {
            unsafe { std::env::set_var("BRAIN_ENGINE_SANDBOX_BACKEND", unnamed) };
            let err = selected_backend_for_exec()
                .expect_err("an unnamed backend must refuse, never inherit");
            assert!(err.contains("names no known backend"), "{err}");
        }
        unsafe {
            std::env::remove_var("BRAIN_ENGINE_SANDBOX_BACKEND");
        }
    }

    #[test]
    fn enterprise_profile_defaults_to_the_platform_backend() {
        let _g = env_lock();
        unsafe {
            std::env::remove_var("BRAIN_ENGINE_SANDBOX_BACKEND");
            std::env::set_var("MODEL_PROFILE", "enterprise");
        }
        let selected =
            selected_backend_for_exec().expect("enterprise selects the platform backend");
        assert_eq!(selected, Backend::platform_default());
        unsafe {
            std::env::set_var("BRAIN_ENGINE_SANDBOX_BACKEND", "sandbox-exec");
        }
        assert_eq!(
            selected_backend_for_exec(),
            Ok(Backend::SandboxExec),
            "an explicit knob outranks the profile default"
        );
        unsafe {
            std::env::remove_var("BRAIN_ENGINE_SANDBOX_BACKEND");
            std::env::remove_var("MODEL_PROFILE");
        }
    }

    /// Hardening A1: the inherited knob is not an OS boundary, and the
    /// coding path's check says so by name. Landlock off Linux is named too.
    #[test]
    fn exec_boundary_refuses_the_inherited_posture_by_name() {
        let _g = env_lock();
        unsafe { std::env::set_var("BRAIN_ENGINE_SANDBOX_BACKEND", "inherited") };
        let err = exec_boundary().expect_err("inherited is not a boundary");
        assert!(err.contains("exec needs an OS boundary"), "{err}");
        assert!(err.contains("BRAIN_ENGINE_SANDBOX_BACKEND"), "{err}");
        unsafe { std::env::remove_var("BRAIN_ENGINE_SANDBOX_BACKEND") };
        assert_eq!(exec_boundary(), Ok(Backend::platform_default()));
        #[cfg(not(target_os = "linux"))]
        {
            unsafe { std::env::set_var("BRAIN_ENGINE_SANDBOX_BACKEND", "landlock") };
            let err = exec_boundary().expect_err("no landlock off Linux");
            assert!(err.contains("not built on this platform"), "{err}");
            unsafe { std::env::remove_var("BRAIN_ENGINE_SANDBOX_BACKEND") };
        }
    }

    /// Hardening A1: a Landlock refusal names the kernel's ABI and the one
    /// exec needs, and says what the inherited knob does.
    #[test]
    fn a_landlock_refusal_names_the_kernels_abi() {
        let old = landlock_refusal(KernelLandlock::Abi(4));
        assert!(old.contains("this kernel's Landlock ABI is 4"), "{old}");
        assert!(old.contains("exec needs 6 (Linux 6.12)"), "{old}");
        assert!(
            old.contains(
                "BRAIN_ENGINE_SANDBOX_BACKEND=inherited runs commands without an OS boundary"
            ),
            "{old}"
        );
        assert!(landlock_refusal(KernelLandlock::Missing).contains("not in this kernel"));
        assert!(landlock_refusal(KernelLandlock::Disabled).contains("not enabled"));
    }

    /// Hardening A1, part 3: the read-deny list is `$HOME/.ssh` and
    /// `$HOME/.config/brain-server`, refused (never rendered) when a path
    /// carries a profile metacharacter, and refused when HOME is unknown.
    #[test]
    fn the_secret_read_denies_come_from_home() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".ssh")).unwrap();
        let real = home.path().canonicalize().unwrap();
        let denied = secret_read_denies(Some(home.path())).unwrap();
        assert_eq!(
            denied,
            SECRET_PATHS.map(|rel| real.join(rel)).to_vec(),
            "every listed path, under the realized home"
        );
        for law in [".ssh", ".config/brain-server", ".aws", ".config/gh"] {
            assert!(denied.contains(&real.join(law)), "{law}");
        }
        let bad = home.path().join("we(ird");
        std::fs::create_dir_all(&bad).unwrap();
        let err = secret_read_denies(Some(&bad)).expect_err("metacharacter");
        assert!(err.contains("profile metacharacter"), "{err}");
        assert!(secret_read_denies(None).is_err());
    }

    /// Hardening A1: the rendered profile, pinned whole (as gjc's is).
    #[test]
    fn the_confinement_profile_is_pinned() {
        let rendered = seatbelt_profile(
            Path::new("/w"),
            Path::new("/t"),
            &Denied {
                paths: vec![
                    PathBuf::from("/h/.ssh"),
                    PathBuf::from("/h/.config/brain-server"),
                ],
                patterns: vec![format!("^{}/x", pattern_literal("/d.1"))],
            },
        );
        assert_eq!(
            rendered,
            "(version 1)\n\
             (deny default)\n\
             (allow file-read*)\n\
             (allow process-exec)\n\
             (allow process-fork)\n\
             (allow signal (target same-sandbox))\n\
             (allow sysctl-read)\n\
             (allow file-write-data (literal \"/dev/null\"))\n\
             (allow file-write* (subpath \"/w\"))\n\
             (allow file-write* (subpath \"/t\"))\n\
             (deny network*)\n\
             (deny file-read* file-write* (subpath \"/h/.ssh\"))\n\
             (deny file-read* file-write* (subpath \"/h/.config/brain-server\"))\n\
             (deny file-read* file-write* (regex #\"^/d\\.1/x\"))\n"
        );
    }

    /// Hardening A1, part 3, run for real: under Seatbelt a command cannot
    /// read a file planted in a denied subpath, and can read the worktree.
    #[test]
    #[cfg(target_os = "macos")]
    fn seatbelt_denies_reading_the_secret_dirs() {
        let _g = env_lock();
        let home = scratch_dir("deny-home");
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(home.join(".ssh/id_test"), "SECRET-KEY").unwrap();
        let workdir = scratch_dir("deny-work");
        std::fs::write(workdir.join("ok.txt"), "WORKTREE-TEXT").unwrap();
        let saved = std::env::var_os("HOME");
        unsafe { std::env::set_var("HOME", &home) };
        let secret = seatbelt().run(spec(
            &["/bin/cat", &home.join(".ssh/id_test").to_string_lossy()],
            &workdir,
            Duration::from_secs(10),
        ));
        let open = seatbelt().run(spec(
            &["/bin/cat", "ok.txt"],
            &workdir,
            Duration::from_secs(10),
        ));
        // SAFETY: the crate-wide env lock is held.
        unsafe {
            if let Some(h) = saved {
                std::env::set_var("HOME", h);
            } else {
                std::env::remove_var("HOME");
            }
        }
        assert!(
            !String::from_utf8_lossy(&secret.stdout).contains("SECRET-KEY"),
            "the denied file was read: {:?}",
            secret.status
        );
        assert!(!matches!(secret.status, SandboxStatus::Exited { code: 0 }));
        assert_eq!(String::from_utf8_lossy(&open.stdout), "WORKTREE-TEXT");
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&workdir);
    }

    /// The store, its journals and backups, the audit key and the usual
    /// credential files are out of a sandboxed command's reach, and the
    /// worktree beside the store still builds.
    #[test]
    #[cfg(target_os = "macos")]
    fn seatbelt_keeps_the_store_and_the_credentials_out_of_reach() {
        let _g = env_lock();
        let home = scratch_dir("store-home");
        let root = home.join("data.d");
        let tokens = scratch_dir("store-tokens");
        let work = root.join("brain-project");
        std::fs::create_dir_all(work.join("src")).unwrap();
        let secrets = [
            root.join("brain.db"),
            root.join("brain.db-wal"),
            root.join("brain.db-shm"),
            root.join("brain.db.pre-migrate"),
            root.join("brain-tenant.db"),
            root.join("brain-tenant.db-wal"),
            root.join("global.db"),
            root.join("registry.db"),
            root.join("backups/one.age"),
            root.join("audit-chain.key"),
            tokens.join("operator-token"),
            home.join(".aws/credentials"),
            home.join(".config/gh/hosts.yml"),
            home.join(".netrc"),
            home.join(".git-credentials"),
            home.join(".kube/config"),
            home.join("Library/Keychains/login.keychain-db"),
        ];
        for path in &secrets {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "SECRET-KEY").unwrap();
        }
        std::fs::write(work.join("brain.db"), "WORKTREE-FIXTURE").unwrap();
        std::fs::write(work.join("src/main.rs"), "fn main() {}").unwrap();
        let names = [
            "HOME",
            "BRAIN_DB_PATH",
            "BRAIN_DATA_ROOT",
            "AUTH_TOKEN_FILE",
        ];
        let saved = names.map(std::env::var_os);
        // SAFETY: the crate-wide env lock is held.
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("BRAIN_DB_PATH", root.join("brain.db"));
            std::env::remove_var("BRAIN_DATA_ROOT");
            std::env::set_var("AUTH_TOKEN_FILE", tokens.join("operator-token"));
        }
        let run = |argv: &[&str]| seatbelt().run(spec(argv, &work, Duration::from_secs(20)));
        let read: Vec<PathBuf> = secrets
            .iter()
            .filter(|path| {
                let out = run(&["/bin/cat", &path.to_string_lossy()]);
                String::from_utf8_lossy(&out.stdout).contains("SECRET-KEY")
            })
            .cloned()
            .collect();
        let overwrite = run(&[
            "/bin/sh",
            "-c",
            &format!("echo gone > '{}'", secrets[0].display()),
        ]);
        let fixture = run(&["/bin/cat", "brain.db"]);
        let build = run(&[
            "/bin/sh",
            "-c",
            "mkdir -p target && cp src/main.rs target/out && cat target/out",
        ]);
        // SAFETY: as above.
        unsafe {
            for (name, value) in names.iter().zip(saved) {
                match value {
                    Some(value) => std::env::set_var(name, value),
                    None => std::env::remove_var(name),
                }
            }
        }
        let kept = std::fs::read_to_string(&secrets[0]).unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&tokens);
        assert_eq!(read, Vec::<PathBuf>::new(), "read from inside the sandbox");
        assert_eq!(kept, "SECRET-KEY", "{:?}", overwrite.status);
        assert_eq!(
            String::from_utf8_lossy(&fixture.stdout),
            "WORKTREE-FIXTURE",
            "a file of the same name in the worktree is the worktree's own"
        );
        assert_eq!(String::from_utf8_lossy(&build.stdout), "fn main() {}");
    }

    #[test]
    fn profile_is_deny_default_by_construction() {
        let rendered = seatbelt_profile(
            Path::new("/somewhere"),
            Path::new("/tmp-elsewhere"),
            &Denied::default(),
        );
        assert!(rendered.starts_with("(version 1)"));
        assert!(rendered.contains("(deny default)"));
        assert!(rendered.contains("(deny network*)"));
        assert!(!rendered.contains("(allow network"));
        assert!(rendered.contains("(allow file-read*)"));
        assert!(rendered.contains("(allow process-exec)"));
        // Writes are scoped: the grants name the two realized subpaths.
        let scope_lines: Vec<&str> = rendered
            .lines()
            .filter(|l| l.contains("file-write*"))
            .collect();
        assert_eq!(scope_lines.len(), 2, "exactly the two write scopes");
        assert!(scope_lines.iter().all(|l| l.contains("subpath")));
        assert!(rendered.contains("/somewhere") && rendered.contains("/tmp-elsewhere"));
    }

    #[test]
    fn profile_render_refuses_metacharacter_paths() {
        let hostile = Path::new("/tmp/evil)(allow file-write* (subpath \"/\"))");
        let err = check_profile_safe(hostile).expect_err("metacharacters must refuse");
        assert!(err.contains("metacharacter"), "{err}");
        let clean = scratch_dir("clean");
        check_profile_safe(&realized(&clean).expect("realized")).expect("clean paths render");
        let _ = std::fs::remove_dir_all(&clean);
    }

    #[test]
    fn realized_paths_law_pinned_against_symlinked_temp() {
        // The law: every profile subpath is the REALIZED path. Seatbelt
        // evaluates canonical paths — a subpath written through a symlink does
        // not authorize the path that symlink points at.
        //
        // The alias is CONSTRUCTED here, never inherited from the ambient
        // TMPDIR. The previous version of this pin ASSUMED macOS's
        // `/var` → `/private/var` symlink would always appear in the temp
        // path, so the realized form must differ from the alias. That is true
        // on a stock shell and FALSE wherever TMPDIR is already canonical —
        // a sandboxed terminal, a container, a CI runner exporting an absolute
        // real path. There the two forms coincide and the pin failed on the
        // ENVIRONMENT, never on the code.
        //
        // Building the symlink explicitly makes the law deterministic on every
        // host, and is STRICTLY STRONGER than the old form: the old pin proved
        // nothing at all on any machine whose TMPDIR was canonical.
        let root = scratch_dir("realized");
        let through_alias = root.join("alias").join("child");
        #[cfg(unix)]
        {
            let real = root.join("real");
            let alias = root.join("alias");
            std::fs::create_dir_all(&real).expect("real dir");
            std::os::unix::fs::symlink(&real, &alias).expect("alias symlink");
            std::fs::create_dir_all(&through_alias).expect("child under the alias");

            // THE LAW: the alias component is gone, whatever TMPDIR looked like.
            let realized_dir = realized(&through_alias).expect("realized");
            assert_ne!(
                realized_dir, through_alias,
                "a symlinked path component must not survive realization"
            );
            assert!(
                !realized_dir.to_string_lossy().contains("/alias/"),
                "the alias must be REPLACED by its target, not merely resolved around: \
                 {realized_dir:?}"
            );
            assert!(
                realized_dir.starts_with(real.canonicalize().expect("target canonicalizes")),
                "realization must land under the symlink's TARGET: {realized_dir:?}"
            );
            // Idempotent: realizing a realized path is a fixed point, so the
            // value handed to the profile renderer is stable.
            assert_eq!(
                realized(&realized_dir).expect("re-realized"),
                realized_dir,
                "realization must be a fixed point"
            );
            // What the renderer receives is the realized form, never the alias.
            let rendered = seatbelt_profile(&realized_dir, &realized_dir, &Denied::default());
            assert!(rendered.contains(&realized_dir.to_string_lossy().to_string()));
            assert!(
                !rendered.contains("/alias/"),
                "the rendered profile must not carry the alias: {rendered}"
            );
        }
        // Unconditional half: an ordinary path still realizes to an absolute
        // one.
        let plain = realized(&root).expect("realized");
        assert!(plain.is_absolute());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn enforcement_decision_refuses_partial_and_absent_enforcement() {
        assert_eq!(
            enforcement_decision(Enforcement::Fully, KernelLandlock::Abi(6)),
            Ok(())
        );
        for refused in [Enforcement::Partially, Enforcement::Not] {
            let err = enforcement_decision(refused, KernelLandlock::Abi(4))
                .expect_err("a requested boundary that cannot enforce must refuse");
            assert_eq!(err, landlock_refusal(KernelLandlock::Abi(4)));
        }
    }

    #[test]
    fn worker_thread_panic_is_contained_as_a_typed_refusal() {
        let outcome = run_isolated(|| std::panic::panic_any("worker blew up mid-run"));
        match outcome.status {
            SandboxStatus::Refused { reason } => {
                assert!(reason.contains("panicked"), "{reason}");
                assert!(reason.contains("killed and reaped"), "{reason}");
            }
            other => assert!(
                matches!(other, SandboxStatus::Refused { .. }),
                "a contained panic must be a typed refusal, got {other:?}"
            ),
        }
        // A well-behaved worker passes through untouched.
        let ok = run_isolated(|| SandboxOutcome {
            status: SandboxStatus::Exited { code: 0 },
            stdout: b"fine".to_vec(),
            stderr: Vec::new(),
        });
        assert!(matches!(ok.status, SandboxStatus::Exited { code: 0 }));
    }

    #[test]
    fn effective_budget_intersects_and_the_default_is_the_sdk_manager_ceiling() {
        use brain_engine_sdk::hostcall::Budget;
        // The handler ceiling IS the SDK Budget default's effective timeout.
        assert_eq!(
            Budget::default().effective_timeout(),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            effective_budget(Duration::from_secs(100), Duration::from_millis(250)),
            Duration::from_millis(250)
        );
        assert_eq!(
            effective_budget(Duration::from_millis(50), Duration::from_secs(100)),
            Duration::from_millis(50)
        );
    }

    #[test]
    fn the_provider_refuses_the_inherited_posture_instead_of_faking_it() {
        let provider = OsBackendProvider {
            backend: Backend::Inherited,
        };
        let outcome = provider.run(spec(
            &["/bin/echo", "x"],
            Path::new("/"),
            Duration::from_secs(1),
        ));
        match outcome.status {
            SandboxStatus::Refused { reason } => {
                assert!(reason.contains("not an OS boundary"), "{reason}");
            }
            other => assert!(
                matches!(other, SandboxStatus::Refused { .. }),
                "inherited must never ride the OS provider: {other:?}"
            ),
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn exec_route_wraps_the_sandbox_when_selected() {
        let _g = env_lock();
        unsafe {
            std::env::set_var("BRAIN_ENGINE_SANDBOX_BACKEND", "sandbox-exec");
            std::env::set_var("BRAIN_ENGINE_EXEC_ALLOWLIST", "/bin/echo");
        }
        let out = crate::workflow::hostcalls::exec_effect_for(
            r#"{"argv":["/bin/echo","sandboxed-hello"]}"#,
            Duration::from_secs(10),
        )
        .expect("the allowlisted echo must run under the selected backend");
        assert_eq!(out.exit_code, 0);
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("sandboxed-hello"), "{text}");
        unsafe {
            std::env::remove_var("BRAIN_ENGINE_SANDBOX_BACKEND");
            std::env::remove_var("BRAIN_ENGINE_EXEC_ALLOWLIST");
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn escape_is_process_not_thread() {
        let workdir = scratch_dir("escape-in");
        let inside = workdir.join("inside.txt");
        let outside = PathBuf::from(format!("/var/tmp/sbx-escape-{}.txt", std::process::id()));
        let provider = seatbelt();

        // Inside the workdir: the identical write succeeds.
        let ok = provider.run(spec(
            &[
                "/bin/sh",
                "-c",
                &format!("echo inside > {}", inside.display()),
            ],
            &workdir,
            Duration::from_secs(10),
        ));
        assert!(
            matches!(ok.status, SandboxStatus::Exited { code: 0 }),
            "write inside the realized workdir must succeed: {:?} / {}",
            ok.status,
            String::from_utf8_lossy(&ok.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(&inside).unwrap_or_default(),
            "inside\n"
        );

        // Outside (a path outside BOTH scopes): the identical write is
        // refused by the OS, and no file is created.
        let deny = provider.run(spec(
            &[
                "/bin/sh",
                "-c",
                &format!("echo pwned > {}", outside.display()),
            ],
            &workdir,
            Duration::from_secs(10),
        ));
        assert!(
            !matches!(deny.status, SandboxStatus::Exited { code: 0 }),
            "write outside must fail under the backend: {:?}",
            deny.status
        );
        assert!(
            !outside.exists(),
            "the refused write must not create the file"
        );

        // The control: the same outside write through the INHERITED posture
        // succeeds — today's same-user posture has no OS boundary. This is
        // the boundary the backend adds, demonstrated on one machine.
        let inherited = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("echo pwned > {}", outside.display()))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .expect("inherited control spawn");
        assert!(
            inherited.status.success(),
            "the inherited posture permits the same write (the red): {:?}",
            inherited.status
        );
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&workdir);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn sandboxed_network_is_denied() {
        let workdir = scratch_dir("escape-net");
        let outcome = seatbelt().run(spec(
            &["/usr/bin/curl", "--max-time", "3", "http://example.com/"],
            &workdir,
            Duration::from_secs(10),
        ));
        match outcome.status {
            SandboxStatus::Exited { code } => {
                assert_ne!(code, 0, "network must be denied under the profile");
            }
            other => assert!(
                matches!(other, SandboxStatus::Exited { .. }),
                "curl must exit, not be killed: {other:?}"
            ),
        }
        assert!(outcome.stdout.is_empty(), "no body may arrive");
        let _ = std::fs::remove_dir_all(&workdir);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn secret_not_in_hostcall_payload() {
        let _g = env_lock();
        const KEY_MATERIAL: &str =
            "a7f3c1e9d4b25806fa2ce91b7d304c5581ee6b0aa1f2c3d4e5f60718293a4b5c";
        unsafe { std::env::set_var("BRAIN_AUDIT_CHAIN_KEY", KEY_MATERIAL) };
        let workdir = scratch_dir("escape-secret");
        let outcome = seatbelt().run(spec(&["/usr/bin/env"], &workdir, Duration::from_secs(10)));
        unsafe { std::env::remove_var("BRAIN_AUDIT_CHAIN_KEY") };
        assert!(
            matches!(outcome.status, SandboxStatus::Exited { code: 0 }),
            "env must run: {:?}",
            outcome.status
        );
        let text = String::from_utf8_lossy(&outcome.stdout);
        assert!(
            text.contains("PATH="),
            "the child must have printed its env: {text}"
        );
        assert!(
            !text.contains(KEY_MATERIAL),
            "the key must never cross the boundary: {text}"
        );
        let _ = std::fs::remove_dir_all(&workdir);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn harness_kill_within_budget() {
        let workdir = scratch_dir("kill-budget");
        let started = Instant::now();
        let outcome = seatbelt()
            .run(spec(&["/bin/sleep", "30"], &workdir, Duration::from_millis(250)).clone());
        let elapsed = started.elapsed();
        assert_eq!(
            outcome.status,
            SandboxStatus::Killed {
                reason: KillReason::Deadline
            }
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "the child must be killed at the budget, not awaited: {elapsed:?}"
        );
        let _ = std::fs::remove_dir_all(&workdir);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn sandbox_cancel_mid_run_kills_cancelled() {
        let workdir = scratch_dir("cancel-mid");
        let cancel = CancellationToken::default();
        let running = spawn_sandboxed(
            spec(&["/bin/sleep", "30"], &workdir, Duration::from_secs(10)),
            Backend::SandboxExec,
        )
        .expect("the sleep must spawn");
        std::thread::sleep(Duration::from_millis(300));
        cancel.cancel();
        let outcome = wait_for_child(running.handle, running.budget, &|| cancel.is_cancelled());
        assert_eq!(
            outcome.status,
            SandboxStatus::Killed {
                reason: KillReason::Cancelled
            }
        );
        let _ = std::fs::remove_dir_all(&workdir);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn sandbox_handle_drop_kills_and_reaps_mid_run() {
        let workdir = scratch_dir("drop-mid");
        let started = Instant::now();
        {
            let _running = spawn_sandboxed(
                spec(&["/bin/sleep", "30"], &workdir, Duration::from_secs(30)),
                Backend::SandboxExec,
            )
            .expect("the sleep must spawn");
            // Dropping mid-run: RAII kills + reaps; the block cannot outlive
            // the child.
        }
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(5),
            "the drop must kill + reap promptly, not await the child: {elapsed:?}"
        );
        let _ = std::fs::remove_dir_all(&workdir);
    }
}
