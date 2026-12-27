//! III-3 — the kernel contract on the user's machine: **detect · start · refuse**.
//!
//! This is the ONE module that reverses the shell's fs/process posture
//! (`lib.rs` said "no fs, no shell, no http, no process plugins"). What it
//! adds is exactly two edges — filesystem (the data root, the consent marker,
//! the auth file, the log) and process (`std::process::Command` for the
//! bundled sidecar). It adds **no HTTP client**: the probe is a raw
//! `std::net::TcpStream` speaking `GET /health`, and no Tauri plugin is
//! installed. The webview still holds the typed wire; this module never sends
//! a request on its behalf.
//!
//! The contract, in one place:
//!
//! 1. **Expected** is the sealed provenance's `x_api_version`
//!    (`Contents/Resources/binaries/SIDECAR_PROVENANCE.json`), never the
//!    shell's own version and never a literal. Missing/unparseable is a
//!    refusal (fail closed).
//! 2. **Observed** is the `x-api-version` response header of `GET /health`;
//!    the body's `version` must agree with it. A listener that ANSWERS as
//!    something other than a Brain kernel is `Foreign` and is never killed.
//!    A port that is held but SILENT is `Unanswered`: it refuses at
//!    preflight (a held port is never spawned over) and is waited for inside
//!    the bounded start, because a kernel that has bound the port and is
//!    still booting says nothing at all.
//! 3. **Attach, never double-start.** A matching kernel is adopted. A
//!    mismatch, a foreign listener or an inconsistent answer is refused
//!    without spawning. Only `NotRunning` reaches the start path. A kernel
//!    this app started and left behind (it proves the app's own key, and is
//!    no child of this process) is waited for first: it ends by itself.
//! 4. **Consent before storage.** `consent=false` returns `ConsentRefused`
//!    BEFORE `create_dir_all(data_root)`. The marker lives outside the data
//!    root: `<app_config_dir>/consent-v1.json` (0600); the data root is
//!    `<app_data_dir>/kernel` (0700).
//! 5. **Authentication is mandatory.** The shell's token is resolved through
//!    the existing keychain seam (keychain → the shell's own
//!    `BRAIN_SHELL_TOKEN`); absent, 32 bytes from the OS random device are
//!    hex-encoded and stored through the same seam. The kernel gets
//!    `AUTH_TOKEN_FILE` (0600) and `BRAIN_REQUIRE_AUTH=1`. A keychain failure
//!    refuses; the sidecar never runs unauthenticated. No error, log line or
//!    DTO ever carries the token.
//! 6. **Spawn is an allowlist.** `current_exe().parent()/brain-server`, no
//!    arguments, `env_clear()` + the NINE documented variables and
//!    `BRAIN_PARENT_PID`, by which the kernel ends when this app is gone.
//!    No `sh -c`, no user-controlled input, no inherited `BIND_PUBLIC`. The eighth is
//!    `CORS_ORIGINS`, carrying THIS app's webview origin: without it the
//!    kernel's CORS layer answers the webview's request without
//!    `access-control-allow-origin`, the browser engine blocks the response,
//!    and the webview sees a bare "network failure" for a kernel that is
//!    running and healthy. The shell knows its own origin; the kernel's
//!    default policy is untouched for every other deployment. The ninth is
//!    `BRAIN_CAPACITY_TARGET=desktop`: the kernel's unset default is the
//!    small-device envelope (10,000 documents, a 512 MiB database, a
//!    512 MiB RSS watchdog), which refuses writes on an ordinary Mac
//!    library and logs an error on every watchdog tick once the reranker
//!    is loaded. A Mac runs the desktop envelope (50,000 documents, 2 GiB,
//!    1,024 MiB RSS).
//! 7. **The wait is bounded in Rust** (30 s, or 60 s while reranking is on;
//!    200 ms polls, 300 ms per probe), not in the webview, so the refusal is
//!    enforceable. A child that exits ends the wait at once and the refusal
//!    names its exit. A child still running at the bound is `starting`: it
//!    keeps loading, and the next start waits for it instead of spawning a
//!    second one.
//! 8. **Only a child this process owns is killed.** `shutdown` takes the
//!    managed `Child`; an attached kernel that the shell did not spawn is
//!    left alone.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Mutex;
#[cfg(not(feature = "mas"))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::jobs::{TOKEN_TRIES, Uptake};
#[cfg(any(test, feature = "mas"))]
use crate::proof::Trust;
use crate::proof::{self, Bearer};
use crate::signature::{self, Refusal, Vouch};
use crate::token;

/// The one port the shell's kernel listens on, and the loopback bind it is
/// given explicitly (never inherited).
pub const PORT: u16 = 8765;
pub const BIND: &str = "127.0.0.1";

/// The App Store edition's OWN ports, in order of preference. 8765 belongs to
/// a kernel the user may already run (a login service, the direct edition),
/// and a sandboxed app can neither signal that process nor boot its service
/// out (measured 2026-12-16: EPERM for both). With its own ports the built-in
/// kernel never has to: both run side by side, each on its own store. The
/// list is short and fixed because the webview's CSP names every port
/// (`tauri.appstore.conf.json`; pinned together).
pub const OWN_PORTS: [u16; 3] = [18765, 28765, 38765];

/// Where this app's kernel answers. Moves only in the App Store edition.
static ACTIVE_PORT: AtomicU16 = AtomicU16::new(PORT);

pub fn active_port() -> u16 {
    ACTIVE_PORT.load(Ordering::SeqCst)
}

/// How long a quit waits for the kernel to close its store before killing it.
const STOP_GRACE_MS: u64 = 3_000;
/// How long a start waits for an earlier launch's kernel to leave by itself:
/// its 500 ms parent check plus its 5 s drain cap, with room.
const LEFTOVER_WAIT_MS: u64 = 8_000;
/// The kernel log is moved aside at start once it is past this size.
const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;

/// The WEBVIEW's origin — what the browser engine sends as `Origin`, and what
/// the kernel's CORS layer must be told to allow.
///
/// Measured on the real bundle (2026-10-20): the webview's `GET
/// /workflow/wizard/packs` carried `Origin: tauri://localhost`. macOS's Tauri
/// custom protocol is `tauri://localhost`; on Windows and Linux the same
/// protocol is served from `http://tauri.localhost`.
///
/// The kernel's CORS layer exact-matches the origin string
/// (`AllowOrigin::predicate`), and its default allowlist is loopback
/// dev-ports only (`http://localhost:3000,http://localhost:8080`). A kernel
/// started WITHOUT this origin answers the webview without
/// `access-control-allow-origin`; the browser engine then blocks the response
/// and the webview reports a network failure for a kernel that is running.
pub const APP_ORIGIN: &str = if cfg!(target_os = "macos") {
    "tauri://localhost"
} else {
    "http://tauri.localhost"
};

/// The CORS allowlist the shell gives the kernel it spawns: THIS app's
/// origin, and nothing else. The kernel is loopback-bound and requires a
/// bearer, so the origin is the only thing that decides whether the *webview*
/// may read a response — never who may call it.
pub const SPAWNED_CORS_ORIGINS: &str = APP_ORIGIN;

/// Bounded start: 30 s total (60 s while reranking is on), 200 ms polls,
/// 300 ms per probe (connect + read).
pub const WAIT_MS: u64 = 30_000;
pub const RERANK_WAIT_MS: u64 = 60_000;
pub const POLL_MS: u64 = 200;
pub const PROBE_TIMEOUT_MS: u64 = 300;

/// A health response is small; 16 KiB is the hard read ceiling.
const MAX_RESPONSE_BYTES: usize = 16 * 1024;

/// The resource (relative to `Contents/Resources`) and the auth/log names.
pub const PROVENANCE_REL: &str = "binaries/SIDECAR_PROVENANCE.json";
pub const CONSENT_FILE: &str = "consent-v1.json";
pub const AUTH_FILE: &str = "auth-token";
pub const LOG_FILE: &str = "brain-server.log";
pub const SIDECAR_NAME: &str = "brain-server";

// ── the pure contract types ────────────────────────────────────────────────

/// The sealed manifest, reduced to the two versions the contract reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    pub kernel_version: String,
    pub x_api_version: String,
}

/// A Brain kernel's `/health` answer: both versions, never merged silently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub api_version: String,
    pub body_version: String,
}

/// What a single probe found.
///
/// `NotRunning` is the only state that may start. `Unanswered` (the port is
/// held, but nothing came back inside the timeout) and `Foreign` (something
/// ANSWERED, and it was not a Brain kernel) are two different facts and are
/// kept apart: the plan defines `Foreign` by the shape of the ANSWER, and
/// silence is silence. At preflight both refuse — a held port is never
/// spawned over — but inside the bounded wait only a WRONG answer ends the
/// wait early. A kernel that has bound the port and is still booting says
/// nothing, and a child that died on boot says nothing either; calling both
/// "foreign" would refuse a healthy kernel and misreport a crash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeOutcome {
    NotRunning,
    Unanswered,
    Foreign,
    Inconsistent { header: String, body: String },
    Probe(Probe),
}

/// The version decision. `Display` names both versions on a mismatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Ready,
    Mismatch { expected: String, observed: String },
    Foreign,
    Inconsistent { header: String, body: String },
}

impl std::fmt::Display for Decision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ready => write!(f, "the kernel matches the sealed provenance"),
            Self::Mismatch { expected, observed } => write!(
                f,
                "kernel version mismatch: expected {expected} (sealed sidecar provenance), observed {observed}"
            ),
            Self::Foreign => write!(
                f,
                "the listener on {BIND}:{PORT} did not answer as a Brain kernel"
            ),
            Self::Inconsistent { header, body } => write!(
                f,
                "the kernel disagrees with itself: x-api-version {header}, health body {body}"
            ),
        }
    }
}

/// A refusal. Every variant names its path/value; none carries the token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractError {
    MissingProvenance {
        path: String,
        reason: String,
    },
    MissingSidecar {
        path: String,
    },
    ConsentRefused,
    TokenUnavailable,
    InsecureAuthFile {
        path: String,
        mode: u32,
    },
    Filesystem {
        path: String,
        reason: String,
    },
    ForeignListener {
        port: u16,
    },
    Unanswered {
        port: u16,
    },
    /// Every port in `OWN_PORTS` is held by something that is not this app's
    /// kernel. Nothing was used or stopped.
    NoFreePort,
    InconsistentVersions {
        header: String,
        body: String,
    },
    VersionMismatch {
        expected: String,
        observed: String,
    },
    StartTimeout {
        waited_ms: u64,
        sidecar: String,
        data_root: String,
        last: String,
    },
    KernelExited {
        waited_ms: u64,
        sidecar: String,
        data_root: String,
        exit: String,
        last: String,
    },
    SpawnFailed {
        sidecar: String,
        reason: String,
    },
    Signature(Refusal),
}

impl ContractError {
    /// Stable machine codes for the webview. The UI maps these to copy; the
    /// diagnostic fields ride beside them, never inside them.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::MissingProvenance { .. } => "missingProvenance",
            Self::MissingSidecar { .. } => "missingSidecar",
            Self::ConsentRefused => "consentRefused",
            Self::TokenUnavailable => "tokenUnavailable",
            Self::InsecureAuthFile { .. } => "insecureAuthFile",
            Self::Filesystem { .. } => "filesystem",
            Self::ForeignListener { .. } => "foreign",
            Self::Unanswered { .. } => "unanswered",
            Self::NoFreePort => "noFreePort",
            Self::InconsistentVersions { .. } => "inconsistent",
            Self::VersionMismatch { .. } => "mismatch",
            Self::StartTimeout { .. } => "startTimeout",
            Self::KernelExited { .. } => "kernelExited",
            Self::SpawnFailed { .. } => "spawnFailed",
            Self::Signature(refusal) => refusal.code("missingSidecar"),
        }
    }
}

impl std::fmt::Display for ContractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingProvenance { path, reason } => {
                write!(
                    f,
                    "kernel provenance missing or unreadable: {path} ({reason})"
                )
            }
            Self::MissingSidecar { path } => {
                write!(f, "bundled kernel binary is missing: {path}")
            }
            Self::ConsentRefused => write!(f, "storage consent was not granted"),
            Self::TokenUnavailable => {
                write!(
                    f,
                    "the login keychain could not supply or store a kernel token"
                )
            }
            Self::InsecureAuthFile { path, mode } => write!(
                f,
                "refusing an auth file readable beyond its owner: {path} is mode {mode:04o}"
            ),
            Self::Filesystem { path, reason } => {
                write!(f, "filesystem refusal at {path}: {reason}")
            }
            Self::ForeignListener { port } => write!(
                f,
                "the listener on {BIND}:{port} is not a Brain kernel; it was not stopped"
            ),
            Self::Unanswered { port } => write!(
                f,
                "the port {BIND}:{port} is held but nothing answered in time; it was not stopped"
            ),
            Self::NoFreePort => write!(
                f,
                "every port this app's kernel may use is taken: {OWN_PORTS:?}; nothing was stopped"
            ),
            Self::InconsistentVersions { header, body } => write!(
                f,
                "the kernel's x-api-version header {header} disagrees with its health body {body}"
            ),
            Self::VersionMismatch { expected, observed } => write!(
                f,
                "kernel version mismatch: expected {expected}, observed {observed}"
            ),
            Self::StartTimeout {
                waited_ms,
                sidecar,
                data_root,
                last,
            } => write!(
                f,
                "the kernel did not answer within {waited_ms} ms (binary {sidecar}, data root {data_root}); last error: {last}"
            ),
            Self::KernelExited {
                waited_ms,
                sidecar,
                data_root,
                exit,
                last,
            } => write!(
                f,
                "the kernel exited with {exit} after {waited_ms} ms, before it answered (binary {sidecar}, data root {data_root}); last error: {last}"
            ),
            Self::SpawnFailed { sidecar, reason } => {
                write!(f, "could not start the bundled kernel {sidecar}: {reason}")
            }
            Self::Signature(refusal) => write!(f, "{refusal}"),
        }
    }
}

/// The pre-spawn decision. `Start` is reachable ONLY from `NotRunning`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preflight {
    Attach { version: String },
    Start,
    Refuse(ContractError),
}

/// The bounded wait's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitOutcome {
    Ready {
        version: String,
    },
    Refused(ContractError),
    Timeout {
        waited_ms: u64,
        last: String,
    },
    Exited {
        waited_ms: u64,
        exit: String,
        last: String,
    },
}

/// The pure command description: no `Command` is built in this type, so a
/// test can assert the allowlist without spawning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// The managed child. `Default` is the idle state.
#[derive(Default)]
pub struct KernelState {
    pub child: Mutex<Option<Child>>,
    watched: AtomicU32,
    #[cfg(not(feature = "mas"))]
    outstayed: AtomicBool,
}

/// What `shutdown` did. A kill error is returned, never swallowed; the wait
/// still runs so the child is reaped.
#[derive(Debug, Default)]
pub struct ShutdownReport {
    pub status: Option<ExitStatus>,
    pub kill_error: Option<String>,
}

/// The wire shape every gate command returns. `state` is the discriminant;
/// the optional fields are the refusal's diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusDto {
    pub state: String,
    pub kind: Option<String>,
    pub expected: Option<String>,
    pub observed: Option<String>,
    pub sidecar: Option<String>,
    pub data_root: Option<String>,
    pub waited_ms: Option<u64>,
    pub last_error: Option<String>,
    pub consent_granted: bool,
    pub version: Option<String>,
    pub pid: Option<u32>,
    /// The origin the webview must use. `None` in the direct edition, whose
    /// wire keeps its own pinned default and posture.
    pub base: Option<String>,
    pub proven: Option<bool>,
}

impl StatusDto {
    fn blank(state: &str, paths: Option<&AppPaths>, consent_granted: bool) -> Self {
        Self {
            state: state.to_string(),
            kind: None,
            expected: None,
            observed: None,
            sidecar: paths.map(|p| p.sidecar.display().to_string()),
            data_root: paths.map(|p| p.data_root.display().to_string()),
            waited_ms: None,
            last_error: None,
            consent_granted,
            version: None,
            pid: None,
            base: cfg!(feature = "mas").then(|| format!("http://{BIND}:{}", active_port())),
            proven: None,
        }
    }

    pub fn told_by(mut self, proves: impl FnOnce() -> bool) -> Self {
        if matches!(self.state.as_str(), "ready" | "alreadyRunning") {
            self.proven = Some(proves());
        }
        self
    }

    /// A matching kernel was found (or the sidecar answered after a start).
    pub fn ready(version: &str, paths: &AppPaths, consent_granted: bool) -> Self {
        let mut dto = Self::blank("ready", Some(paths), consent_granted);
        dto.version = Some(version.to_string());
        dto.expected = Some(version.to_string());
        dto
    }

    pub fn started(version: &str, pid: u32, paths: &AppPaths, consent_granted: bool) -> Self {
        let mut dto = Self::blank("started", Some(paths), consent_granted);
        dto.version = Some(version.to_string());
        dto.expected = Some(version.to_string());
        dto.pid = Some(pid);
        dto
    }

    pub fn already_running(version: &str, paths: &AppPaths, consent_granted: bool) -> Self {
        let mut dto = Self::blank("alreadyRunning", Some(paths), consent_granted);
        dto.version = Some(version.to_string());
        dto.expected = Some(version.to_string());
        dto
    }

    pub fn starting(
        expected: &str,
        pid: u32,
        waited_ms: u64,
        last: &str,
        paths: &AppPaths,
        consent_granted: bool,
    ) -> Self {
        let mut dto = Self::blank("starting", Some(paths), consent_granted);
        dto.expected = Some(expected.to_string());
        dto.pid = Some(pid);
        dto.waited_ms = Some(waited_ms);
        dto.last_error = Some(last.to_string());
        dto
    }

    pub fn not_running(expected: &str, paths: &AppPaths, consent_granted: bool) -> Self {
        let mut dto = Self::blank("notRunning", Some(paths), consent_granted);
        dto.expected = Some(expected.to_string());
        dto
    }

    pub fn refused(error: ContractError, paths: Option<&AppPaths>, consent_granted: bool) -> Self {
        let mut dto = Self::blank("refused", paths, consent_granted);
        dto.kind = Some(error.kind().to_string());
        match &error {
            ContractError::VersionMismatch { expected, observed } => {
                dto.expected = Some(expected.clone());
                dto.observed = Some(observed.clone());
            }
            ContractError::InconsistentVersions { header, body } => {
                dto.expected = Some(header.clone());
                dto.observed = Some(body.clone());
            }
            ContractError::MissingSidecar { path } => dto.sidecar = Some(path.clone()),
            ContractError::MissingProvenance { path, reason } => {
                dto.last_error = Some(format!("{path}: {reason}"));
            }
            ContractError::InsecureAuthFile { path, mode } => {
                dto.last_error = Some(format!("{path} is mode {mode:04o}"));
            }
            ContractError::Filesystem { path, reason } => {
                dto.last_error = Some(format!("{path}: {reason}"));
            }
            ContractError::SpawnFailed { sidecar, reason } => {
                dto.sidecar = Some(sidecar.clone());
                dto.last_error = Some(reason.clone());
            }
            ContractError::StartTimeout {
                waited_ms,
                sidecar,
                data_root,
                last,
            } => {
                dto.waited_ms = Some(*waited_ms);
                dto.sidecar = Some(sidecar.clone());
                dto.data_root = Some(data_root.clone());
                dto.last_error = Some(last.clone());
            }
            ContractError::KernelExited {
                waited_ms,
                sidecar,
                data_root,
                exit,
                last,
            } => {
                dto.waited_ms = Some(*waited_ms);
                dto.sidecar = Some(sidecar.clone());
                dto.data_root = Some(data_root.clone());
                dto.last_error = Some(format!("the sidecar exited with {exit}; {last}"));
            }
            ContractError::ConsentRefused
            | ContractError::TokenUnavailable
            | ContractError::ForeignListener { .. }
            | ContractError::Unanswered { .. }
            | ContractError::NoFreePort
            | ContractError::Signature(_) => {}
        }
        dto
    }
}

// ── manifests and the probe ────────────────────────────────────────────────

/// `x.y.z` with optional `-prerelease`/`+build`; the kernel's version shape.
fn is_semver(value: &str) -> bool {
    let (core, rest) = value
        .split_once('-')
        .map_or((value, None), |(core, rest)| (core, Some(rest)));
    let core = core.split_once('+').map_or(core, |(core, _)| core);
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        return false;
    }
    if !parts
        .iter()
        .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
    {
        return false;
    }
    let Some(prerelease) = rest else {
        return true;
    };
    let prerelease = prerelease
        .split_once('+')
        .map_or(prerelease, |(pre, _)| pre);
    !prerelease.is_empty()
        && prerelease.split('.').all(|identifier| {
            !identifier.is_empty()
                && identifier
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

/// Read the sealed manifest. Every failure is a refusal, never "unknown".
pub fn load_provenance(path: &Path) -> Result<Provenance, ContractError> {
    let bytes = fs::read(path).map_err(|error| ContractError::MissingProvenance {
        path: path.display().to_string(),
        reason: error.to_string(),
    })?;
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|error| ContractError::MissingProvenance {
            path: path.display().to_string(),
            reason: error.to_string(),
        })?;

    let kernel_version = value
        .get("kernel_version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let x_api_version = value
        .get("x_api_version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    let invalid = |reason: String| ContractError::MissingProvenance {
        path: path.display().to_string(),
        reason,
    };
    if kernel_version.is_empty() {
        return Err(invalid("kernel_version is absent or empty".to_string()));
    }
    if x_api_version.is_empty() {
        return Err(invalid("x_api_version is absent or empty".to_string()));
    }
    if !is_semver(&kernel_version) {
        return Err(invalid(format!(
            "kernel_version {kernel_version} is not a semver version"
        )));
    }
    if !is_semver(&x_api_version) {
        return Err(invalid(format!(
            "x_api_version {x_api_version} is not a semver version"
        )));
    }
    // NOT a rule: `kernel_version` and `x_api_version` are sealed from TWO
    // sources (the kernel's Cargo version and the wire's openapi version) and
    // the sealer checks each against its own source, not against the other.
    // A skew between them is a VERSION MISMATCH, and the contract reports
    // that — naming both versions on screen. Calling it a missing record
    // would be false (the file is present, readable and well formed) and it
    // would replace a named mismatch with an opaque sentence.
    Ok(Provenance {
        kernel_version,
        x_api_version,
    })
}

/// One `GET /health` over a raw stream. This function is the whole transport:
/// no client library, no Tauri capability, no second port.
pub fn probe(port: u16, timeout: Duration) -> ProbeOutcome {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&address, timeout) else {
        return ProbeOutcome::NotRunning;
    };
    if stream.set_read_timeout(Some(timeout)).is_err()
        || stream.set_write_timeout(Some(timeout)).is_err()
    {
        return ProbeOutcome::Foreign;
    }

    let request =
        format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        // The connect succeeded, so something holds the port; it just did
        // not speak HTTP. That is SILENCE, not a wrong answer — a child that
        // died on boot looks exactly like this.
        return ProbeOutcome::Unanswered;
    }

    let mut raw = Vec::new();
    let ended = (&mut stream)
        .take(MAX_RESPONSE_BYTES as u64)
        .read_to_end(&mut raw)
        .is_ok();
    if raw.is_empty() || !(ended || whole_answer(&raw)) {
        // Nothing, or an answer cut off by the timeout: silence, not a
        // wrong answer.
        return ProbeOutcome::Unanswered;
    }
    parse_health(&String::from_utf8_lossy(&raw))
}

fn whole_answer(raw: &[u8]) -> bool {
    let text = String::from_utf8_lossy(raw);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    head.split("\r\n")
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .is_some_and(|length| body.len() >= length)
}

fn parse_health(raw: &str) -> ProbeOutcome {
    let Some((head, body)) = raw.split_once("\r\n\r\n") else {
        // No header terminator: the answer never arrived. Not a wrong answer.
        return ProbeOutcome::Unanswered;
    };
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap_or("");
    if status.split_whitespace().nth(1) != Some("200") {
        return ProbeOutcome::Foreign;
    }

    let mut header = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("x-api-version")
        {
            header = Some(value.trim().to_string());
        }
    }
    let Some(header) = header else {
        return ProbeOutcome::Foreign;
    };
    if header.is_empty() {
        return ProbeOutcome::Foreign;
    }

    let Ok(json) = serde_json::from_str::<serde_json::Value>(body.trim()) else {
        return ProbeOutcome::Foreign;
    };
    if json.get("status").and_then(|v| v.as_str()) != Some("ok") {
        return ProbeOutcome::Foreign;
    }
    let Some(body_version) = json.get("version").and_then(|v| v.as_str()) else {
        return ProbeOutcome::Foreign;
    };
    let body_version = body_version.trim().to_string();
    if body_version.is_empty() {
        return ProbeOutcome::Foreign;
    }
    if header != body_version {
        return ProbeOutcome::Inconsistent {
            header,
            body: body_version,
        };
    }
    ProbeOutcome::Probe(Probe {
        api_version: header,
        body_version,
    })
}

/// The pure version decision.
/// What the WEBVIEW can actually do with the running kernel.
///
/// The webview's failures are opaque: a response the browser engine blocked,
/// a rejected bearer and a dead port all reach the renderer as one "network
/// error", and the shell's own copy of that message ("Could not reach the
/// kernel") named none of them. The shell therefore asks the kernel DIRECTLY,
/// over the raw stream that no browser policy constrains, what the webview
/// would experience — and names the fault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireOutcome {
    /// Nothing holds the port.
    Unreachable,
    /// The kernel answers, but NOT to this app's origin: its CORS allowlist
    /// does not include the webview's origin, so the browser engine blocks
    /// the response and the webview sees a bare network failure.
    OriginNotAllowed {
        origin: String,
    },
    /// The kernel answers and allows the origin, but the shell holds no
    /// credential — and the kernel requires one.
    NoCredential,
    /// The kernel answers, allows the origin, and REJECTS this app's bearer.
    Unauthorized,
    /// The wire works: the kernel answers, allows the origin, and accepts the
    /// bearer.
    Reachable,
    Unproven,
    /// The kernel answered with something this shell does not recognise. Not
    /// "reachable" — an unrecognised answer is never a pass.
    Unexpected {
        status: Option<u16>,
    },
}

impl WireOutcome {
    pub(crate) fn told_by(self, proves: impl FnOnce() -> bool) -> Self {
        match self {
            Self::NoCredential if !proves() => Self::Unproven,
            told => told,
        }
    }

    /// The DTO's `kind`: a stable, machine-readable name for the fault.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Unreachable => "unreachable",
            Self::OriginNotAllowed { .. } => "origin_not_allowed",
            Self::NoCredential => "no_credential",
            Self::Unauthorized => "unauthorized",
            Self::Reachable => "ok",
            Self::Unproven => "unproven",
            Self::Unexpected { .. } => "unexpected",
        }
    }
}

/// The wire diagnosis the renderer renders: the fault, named.
#[derive(Debug, Clone, Serialize)]
pub struct WireDto {
    pub kind: String,
    pub origin: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unsent {
    Unreachable,
    Unproven,
}

/// One raw HTTP GET over the loopback stream, returning the whole response
/// as text. `Unreachable` means the peer said nothing at all.
fn raw_get(
    port: u16,
    timeout: Duration,
    path: &str,
    origin: &str,
    bearer: Option<&Bearer>,
) -> Result<String, Unsent> {
    raw_request(port, timeout, &format!("GET {path}"), origin, bearer, None)
}

pub(crate) fn raw_request(
    port: u16,
    timeout: Duration,
    line: &str,
    origin: &str,
    bearer: Option<&Bearer>,
    json: Option<&str>,
) -> Result<String, Unsent> {
    raw_bytes(
        port,
        timeout,
        line,
        origin,
        bearer,
        json,
        MAX_RESPONSE_BYTES,
    )
    .map(|raw| String::from_utf8_lossy(&raw).into_owned())
}

pub(crate) struct Answer {
    pub status: u16,
    pub body: String,
    pub whole: bool,
}

pub(crate) fn exchange(
    port: u16,
    timeout: Duration,
    line: &str,
    bearer: &Bearer,
    json: Option<&str>,
    cap: usize,
) -> Option<Answer> {
    let raw = raw_bytes(port, timeout, line, APP_ORIGIN, Some(bearer), json, cap).ok()?;
    let whole = raw.len() < cap;
    let raw = String::from_utf8_lossy(&raw);
    let status = response_status(&raw).unwrap_or(0);
    let body = raw
        .split_once("\r\n\r\n")
        .map_or_else(String::new, |(_, body)| body.to_string());
    Some(Answer {
        status,
        body,
        whole,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kernel {
    pub port: u16,
    pub bearer: Bearer,
}

impl Kernel {
    pub fn app() -> Option<Self> {
        own_bearer().map(|bearer| Kernel {
            port: active_port(),
            bearer,
        })
    }

    pub(crate) fn exchange(
        &self,
        timeout: Duration,
        line: &str,
        json: Option<&str>,
        cap: usize,
    ) -> Option<Answer> {
        exchange(self.port, timeout, line, &self.bearer, json, cap)
    }
}

pub(crate) fn own_bearer() -> Option<Bearer> {
    token::resolve_platform(std::env::var("BRAIN_SHELL_TOKEN").ok()).map(Bearer::of_the_app)
}

fn raw_bytes(
    port: u16,
    timeout: Duration,
    line: &str,
    origin: &str,
    bearer: Option<&Bearer>,
    json: Option<&str>,
    cap: usize,
) -> Result<Vec<u8>, Unsent> {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream =
        TcpStream::connect_timeout(&address, timeout).map_err(|_| Unsent::Unreachable)?;
    stream
        .set_read_timeout(Some(timeout))
        .and_then(|()| stream.set_write_timeout(Some(timeout)))
        .map_err(|_| Unsent::Unreachable)?;

    let mut request = format!("{line} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {origin}\r\n");
    if let Some(bearer) = bearer {
        // The bearer travels on the loopback stream and NEVER leaves this
        // function: no DTO, no log line, no error message carries it.
        let shown = bearer
            .shown_on(&mut stream, port, timeout)
            .ok_or(Unsent::Unproven)?;
        request.push_str(&format!("Authorization: Bearer {shown}\r\n"));
    }
    if let Some(json) = json {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            json.len()
        ));
    }
    request.push_str("Connection: close\r\n\r\n");
    request.push_str(json.unwrap_or_default());
    stream
        .write_all(request.as_bytes())
        .map_err(|_| Unsent::Unreachable)?;

    let mut raw = Vec::new();
    (&mut stream)
        .take(cap as u64)
        .read_to_end(&mut raw)
        .map(drop)
        .or_else(|error| if raw.is_empty() { Err(error) } else { Ok(()) })
        .map_err(|_| Unsent::Unreachable)?;
    if raw.is_empty() {
        return Err(Unsent::Unreachable);
    }
    Ok(raw)
}

/// The status code in a raw response's status line.
pub fn response_status(raw: &str) -> Option<u16> {
    let status = raw.split_whitespace().nth(1)?;
    status.parse::<u16>().ok()
}

/// Whether a raw response allows the given origin — the fact the browser
/// engine acts on. The CORS layer adds `access-control-allow-origin` when
/// (and only when) the origin is allowed.
pub fn allows_origin(raw: &str, origin: &str) -> bool {
    let Some((head, _body)) = raw.split_once("\r\n\r\n") else {
        return false;
    };
    for line in head.split("\r\n") {
        if let Some((name, value)) = line.split_once(':')
            && name
                .trim()
                .eq_ignore_ascii_case("access-control-allow-origin")
        {
            let value = value.trim();
            return value == "*" || value.eq_ignore_ascii_case(origin);
        }
    }
    false
}

/// Ask the running kernel what the WEBVIEW would experience.
///
/// Two requests, in this order, and the order is the point:
///
/// 1. The **origin** fact is read from `/health`, which the auth layer
///    EXEMPTS (`/health`, `/ready`, `/version`, `/openapi.yaml`) — so the
///    request reaches the CORS layer and the response carries (or lacks) the
///    allow-origin. A 401 would NOT: the auth middleware sits OUTSIDE the
///    CORS layer, so a rejected bearer produces a response with no
///    allow-origin at all, and reading the origin off a 401 would blame CORS
///    for an authorization fault.
/// 2. The **credential** fact is read from `/stats`, an authenticated route:
///    200 is a working wire, 401/403 is a rejected bearer.
pub fn probe_wire(
    port: u16,
    timeout: Duration,
    origin: &str,
    bearer: Option<&Bearer>,
) -> WireOutcome {
    let Ok(health) = raw_get(port, timeout, "/health", origin, None) else {
        return WireOutcome::Unreachable;
    };
    if !allows_origin(&health, origin) {
        return WireOutcome::OriginNotAllowed {
            origin: origin.to_string(),
        };
    }
    let Some(bearer) = bearer else {
        return WireOutcome::NoCredential;
    };
    let stats = match raw_get(port, timeout, "/stats", origin, Some(bearer)) {
        Ok(stats) => stats,
        Err(Unsent::Unreachable) => return WireOutcome::Unreachable,
        Err(Unsent::Unproven) => return WireOutcome::Unproven,
    };
    match response_status(&stats) {
        Some(code) if (200..300).contains(&code) => WireOutcome::Reachable,
        Some(401) | Some(403) => WireOutcome::Unauthorized,
        other => WireOutcome::Unexpected { status: other },
    }
}

/// Whether the kernel on `port` accepts `bearer` on an authenticated route.
/// The store edition's ownership proof: only a kernel this app started was
/// handed this app's token (its own keychain entry, its own auth file in the
/// container), so acceptance means "ours", including a kernel left running
/// by a crash of this app. No bearer is never ours.
pub fn kernel_accepts_bearer(port: u16, timeout: Duration, bearer: Option<&Bearer>) -> bool {
    let Some(bearer) = bearer else {
        return false;
    };
    let Ok(stats) = raw_get(port, timeout, "/stats", APP_ORIGIN, Some(bearer)) else {
        return false;
    };
    matches!(response_status(&stats), Some(code) if (200..300).contains(&code))
}

/// The wire diagnosis, read from the live kernel. Read-only: it never
/// resolves, generates or stores a credential (a diagnostic must not mutate
/// the keychain), so an absent credential is reported as absent.
pub fn wire_status(port: u16) -> WireDto {
    let outcome = probe_wire(
        port,
        Duration::from_millis(PROBE_TIMEOUT_MS),
        APP_ORIGIN,
        own_bearer().as_ref(),
    )
    .told_by(|| proof::Trust::Posture.proves(port, Duration::from_millis(PROBE_TIMEOUT_MS)));
    WireDto {
        kind: outcome.kind().to_string(),
        origin: APP_ORIGIN.to_string(),
    }
}

pub fn decide(expected: &str, probe: &Probe) -> Decision {
    if probe.api_version != probe.body_version {
        return Decision::Inconsistent {
            header: probe.api_version.clone(),
            body: probe.body_version.clone(),
        };
    }
    if probe.api_version != expected {
        return Decision::Mismatch {
            expected: expected.to_string(),
            observed: probe.api_version.clone(),
        };
    }
    Decision::Ready
}

/// Semver ordering for the version gates: numeric components, left to
/// right, missing components are zero; when the cores are equal a
/// pre-release loses to its release — the same convention the kernel's own
/// version gate holds. Lives HERE (not in `detect`) because the preflight's
/// adopt-newer policy consumes it and `sidecar` compiles in every build
/// configuration, including the one where `detect` is excised.
pub fn version_order(a: &str, b: &str) -> std::cmp::Ordering {
    fn components(version: &str) -> Vec<u64> {
        let core = version.split(['-', '+']).next().unwrap_or(version);
        core.split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect()
    }
    fn is_prerelease(version: &str) -> bool {
        version.split_once('-').is_some()
    }
    let (left, right) = (components(a), components(b));
    let width = left.len().max(right.len());
    for index in 0..width {
        let l = left.get(index).copied().unwrap_or(0);
        let r = right.get(index).copied().unwrap_or(0);
        match l.cmp(&r) {
            std::cmp::Ordering::Equal => continue,
            other => return other,
        }
    }
    match (is_prerelease(a), is_prerelease(b)) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => std::cmp::Ordering::Equal,
    }
}

/// Detect before start. `Start` exists only on `NotRunning` + a present binary.
///
/// A MISMATCH is read by DIRECTION, not by difference alone: a NEWER running
/// kernel is adopted (attached), an OLDER one is refused naming both versions.
/// The wire contract is additive by law — a newer kernel serves everything an
/// older build of this shell asks of it — so the newest kernel on the port is
/// the one to use. An older kernel may lack fields this shell's typed client
/// consumes, so it is never adopted; the updater (or the operator) brings the
/// kernel forward. The pure `decide` above stays exact — the direction policy
/// lives HERE, at the preflight, and `wait_bounded` still requires EXACT for
/// a kernel this process spawned itself (a fresh child answering another
/// version is a sealing defect, not an upgrade).
pub const PROBE_ATTEMPTS: usize = 3;

pub fn probe_until_answered(mut probe_once: impl FnMut() -> ProbeOutcome) -> ProbeOutcome {
    let mut outcome = probe_once();
    for _ in 1..PROBE_ATTEMPTS {
        if outcome != ProbeOutcome::Unanswered {
            break;
        }
        outcome = probe_once();
    }
    outcome
}

pub fn preflight(expected: &str, outcome: ProbeOutcome, sidecar: &Path) -> Preflight {
    match outcome {
        ProbeOutcome::Probe(probe) => match decide(expected, &probe) {
            Decision::Ready => Preflight::Attach {
                version: probe.api_version,
            },
            Decision::Mismatch { expected, observed } => {
                if version_order(&expected, &observed) == std::cmp::Ordering::Less {
                    Preflight::Attach { version: observed }
                } else {
                    Preflight::Refuse(ContractError::VersionMismatch { expected, observed })
                }
            }
            Decision::Foreign => Preflight::Refuse(ContractError::ForeignListener { port: PORT }),
            Decision::Inconsistent { header, body } => {
                Preflight::Refuse(ContractError::InconsistentVersions { header, body })
            }
        },
        ProbeOutcome::Foreign => Preflight::Refuse(ContractError::ForeignListener { port: PORT }),
        ProbeOutcome::Unanswered => {
            // A held port is never spawned over, whatever is holding it. A
            // port that stays silent is named as silent, not as foreign: a
            // kernel still loading looks exactly like this.
            Preflight::Refuse(ContractError::Unanswered { port: PORT })
        }
        ProbeOutcome::Inconsistent { header, body } => {
            Preflight::Refuse(ContractError::InconsistentVersions { header, body })
        }
        ProbeOutcome::NotRunning => {
            if sidecar.is_file() {
                Preflight::Start
            } else {
                Preflight::Refuse(ContractError::MissingSidecar {
                    path: sidecar.display().to_string(),
                })
            }
        }
    }
}

// ── consent, auth and the command allowlist ────────────────────────────────

/// The consent gate is the FIRST thing that may create the data root. With
/// `granted == false` it returns before any `create_dir_all`, so Cancel leaves
/// no directory to clean up. The marker lives in `config_dir`, outside the
/// data root, and is itself 0600.
pub fn consent_gate(
    config_dir: &Path,
    data_root: &Path,
    granted: bool,
) -> Result<PathBuf, ContractError> {
    if !granted {
        return Err(ContractError::ConsentRefused);
    }
    fs::create_dir_all(config_dir).map_err(|error| ContractError::Filesystem {
        path: config_dir.display().to_string(),
        reason: error.to_string(),
    })?;
    fs::set_permissions(config_dir, fs::Permissions::from_mode(0o700)).map_err(|error| {
        ContractError::Filesystem {
            path: config_dir.display().to_string(),
            reason: error.to_string(),
        }
    })?;

    let marker = config_dir.join(CONSENT_FILE);
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&marker)
        .map_err(|error| ContractError::Filesystem {
            path: marker.display().to_string(),
            reason: error.to_string(),
        })?;
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o600)).map_err(|error| {
        ContractError::Filesystem {
            path: marker.display().to_string(),
            reason: error.to_string(),
        }
    })?;
    file.write_all(b"{\"granted\":true,\"version\":1}\n")
        .and_then(|()| file.sync_all())
        .map_err(|error| ContractError::Filesystem {
            path: marker.display().to_string(),
            reason: error.to_string(),
        })?;

    fs::create_dir_all(data_root).map_err(|error| ContractError::Filesystem {
        path: data_root.display().to_string(),
        reason: error.to_string(),
    })?;
    fs::set_permissions(data_root, fs::Permissions::from_mode(0o700)).map_err(|error| {
        ContractError::Filesystem {
            path: data_root.display().to_string(),
            reason: error.to_string(),
        }
    })?;
    Ok(marker)
}

/// The marker is the "consent already given" witness; its absence is the
/// first-run state. A marker is never read for content — presence is consent.
pub fn consent_granted(config_dir: &Path) -> bool {
    config_dir.join(CONSENT_FILE).is_file()
}

/// Write `<data_root>/auth-token` at 0600, mirroring the kernel's
/// `read_owner_only_token` law BEFORE and AFTER the write. A pre-existing
/// group/world-readable file is refused, not silently chmodded: the kernel
/// would refuse to read it, and starting a sidecar that cannot authenticate
/// is the failure this check exists to prevent.
fn holds_exactly(path: &Path, wanted: &[u8]) -> bool {
    let mut held = Vec::with_capacity(wanted.len() + 1);
    File::open(path)
        .and_then(|file| file.take(wanted.len() as u64 + 1).read_to_end(&mut held))
        .is_ok()
        && held == wanted
}

pub fn prepare_auth_file(data_root: &Path, token: &str) -> Result<PathBuf, ContractError> {
    fs::create_dir_all(data_root).map_err(|error| ContractError::Filesystem {
        path: data_root.display().to_string(),
        reason: error.to_string(),
    })?;
    let path = data_root.join(AUTH_FILE);

    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            if !metadata.file_type().is_file() {
                return Err(ContractError::Filesystem {
                    path: path.display().to_string(),
                    reason: "auth-token is not a regular file".to_string(),
                });
            }
            let mode = metadata.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                return Err(ContractError::InsecureAuthFile {
                    path: path.display().to_string(),
                    mode,
                });
            }
            if holds_exactly(&path, format!("{token}\n").as_bytes()) {
                return Ok(path);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(ContractError::Filesystem {
                path: path.display().to_string(),
                reason: error.to_string(),
            });
        }
    }

    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .map_err(|error| ContractError::Filesystem {
            path: path.display().to_string(),
            reason: error.to_string(),
        })?;
    file.write_all(format!("{token}\n").as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|error| ContractError::Filesystem {
            path: path.display().to_string(),
            reason: error.to_string(),
        })?;

    let mode = fs::metadata(&path)
        .map_err(|error| ContractError::Filesystem {
            path: path.display().to_string(),
            reason: error.to_string(),
        })?
        .permissions()
        .mode()
        & 0o777;
    if mode & 0o077 != 0 {
        return Err(ContractError::InsecureAuthFile {
            path: path.display().to_string(),
            mode,
        });
    }
    Ok(path)
}

/// What a token rotation did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthSync {
    /// There is no data root yet (no consent): nothing was written. A
    /// rotation NEVER creates the data root — the consent gate owns that.
    NoDataRoot,
    /// The kernel's token file was rewritten.
    Rotated { path: PathBuf },
}

/// The rotation's outcome in the shape the Settings panel states plainly.
/// `error` is a stable code (never the token) and means the keychain holds
/// the new token while the RUNNING kernel still holds the old one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RotationDto {
    /// The RUNNING kernel was asked with the new token and accepted it.
    pub kernel_synced: bool,
    /// There is no data root yet: the next start writes the token itself.
    pub data_root_missing: bool,
    /// A stable code when the rotation failed.
    pub error: Option<String>,
    /// Every token file the rotation wrote, NAMED — the posture fact the
    /// boundary law requires on the wire ("the shell writes the operator's
    /// declared credential file because the operator's own rotation asked
    /// it to — never a background write, never without the posture fact
    /// named"). Empty when nothing was written. Additive wire law: a field
    /// added, nothing renamed, nothing removed.
    pub files_written: Vec<RotationFileOutcome>,
}

/// One token file the rotation wrote: its absolute path (never the token)
/// and which posture's file it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RotationFileOutcome {
    /// The written file's absolute path.
    pub path: String,
    /// `dataRoot`: the file of the app's or the service's own kernel;
    /// `declared`: the external operator kernel's D1-declared
    /// `AUTH_TOKEN_FILE`.
    pub role: String,
}

/// The Settings rotation path (plan §4.7).
///
/// The keychain is the SHELL's bearer. A RUNNING kernel reads its bearer from
/// the `auth-token` of its own data root, and its `TokenStore` reloads that file
/// when the path's mtime advances. A rotation that only wrote the keychain
/// therefore left the running kernel on the OLD token until the app
/// restarted — which is why the first pass recorded the sync as OWED.
///
/// The write is ATOMIC: a sibling temp file at 0600, fsynced, then renamed
/// over the target. The kernel watches the PATH's mtime, so the rename is
/// seen; and because a rename is atomic, a reader can never observe a
/// half-written token — which an in-place truncate would.
pub fn rotate_auth_file(data_root: &Path, token: &str) -> Result<AuthSync, ContractError> {
    if !data_root.is_dir() {
        return Ok(AuthSync::NoDataRoot);
    }
    let path = data_root.join(AUTH_FILE);
    atomic_token_write(&path, token)?;
    Ok(AuthSync::Rotated { path })
}

/// The ONE atomic 0600 token-file write, shared by both rotation targets
/// (the data-root file and the D1-declared external file): the mode pre-check
/// (a group/world-readable token file is refused — never read, never silently
/// tightened), a sibling temp file at 0600, fsync, rename over the target,
/// and the mode re-verified on the renamed file. A missing target is legal
/// (the kernel's reader treats an absent file as "no tokens"); anything
/// non-regular is refused.
fn atomic_token_write(path: &Path, token: &str) -> Result<(), ContractError> {
    let parent = path
        .parent()
        .ok_or_else(|| ContractError::Filesystem {
            path: path.display().to_string(),
            reason: "auth-token path has no parent directory".to_string(),
        })?
        .to_path_buf();

    // The mode law, before the write: a group/world-readable token file is
    // refused, not read and not silently tightened.
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.file_type().is_file() {
                return Err(ContractError::Filesystem {
                    path: path.display().to_string(),
                    reason: "auth-token is not a regular file".to_string(),
                });
            }
            let mode = metadata.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                return Err(ContractError::InsecureAuthFile {
                    path: path.display().to_string(),
                    mode,
                });
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(ContractError::Filesystem {
                path: path.display().to_string(),
                reason: error.to_string(),
            });
        }
    }

    let temp = parent.join(format!(
        ".{}.rotate",
        path.file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| ContractError::Filesystem {
                path: path.display().to_string(),
                reason: "auth-token path has no file name".to_string(),
            })?
    ));
    let written = (|| -> Result<(), ContractError> {
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|error| ContractError::Filesystem {
                path: temp.display().to_string(),
                reason: error.to_string(),
            })?;
        file.write_all(format!("{token}\n").as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|error| ContractError::Filesystem {
                path: temp.display().to_string(),
                reason: error.to_string(),
            })?;
        drop(file);
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o600)).map_err(|error| {
            ContractError::Filesystem {
                path: temp.display().to_string(),
                reason: error.to_string(),
            }
        })?;
        fs::rename(&temp, path).map_err(|error| ContractError::Filesystem {
            path: path.display().to_string(),
            reason: error.to_string(),
        })?;
        Ok(())
    })();
    if written.is_err() {
        // The temp file never outlives a failed rotation.
        fs::remove_file(&temp).ok();
    }
    written?;

    let mode = fs::metadata(path)
        .map_err(|error| ContractError::Filesystem {
            path: path.display().to_string(),
            reason: error.to_string(),
        })?
        .permissions()
        .mode()
        & 0o777;
    if mode & 0o077 != 0 {
        return Err(ContractError::InsecureAuthFile {
            path: path.display().to_string(),
            mode,
        });
    }
    Ok(())
}

/// What one rotation wrote, before the wire DTO flattens it. The rich form
/// the pins drive: our root's outcome and the declared external file's,
/// each named.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RotationOutcome {
    /// `<data_root>/auth-token` was rewritten. A rotation NEVER creates the
    /// data root — the consent gate owns that.
    pub data_root_written: bool,
    /// There is no data root yet (no consent): nothing was written there.
    pub data_root_missing: bool,
    /// The D1-declared external kernel's `AUTH_TOKEN_FILE` was ALSO
    /// rewritten (the same token, the same atomic law). `None` when no
    /// external posture declared a DIFFERENT file — a self-spawned kernel
    /// reads our root, and equal paths are one file, written once.
    pub declared_written: Option<PathBuf>,
    /// The declared write's stable refusal code when it failed AFTER our
    /// root was written: the keychain and our root hold the new token but
    /// the RUNNING external kernel does not — the honest false, never a
    /// saved-and-live claim. Never carries the token.
    pub declared_error: Option<String>,
}

/// The rotation's core (the write side of the operator's recorded decision):
/// the token file(s) the RUNNING kernel actually reads. Under a self-spawned
/// kernel that is `<data_root>/auth-token` alone (`declared: None`); under an
/// external operator kernel it is ALSO the D1-declared `AUTH_TOKEN_FILE`
/// (`declared: Some(path)`) — written because the operator's own rotation
/// asked it to, never a background write, never without the posture fact
/// named in the outcome. The kernel's live mtime watcher
/// (`reload_picks_up_new_token`, pinned kernel-side) takes the new token
/// without a restart.
pub fn rotate_auth_files(
    data_root: &Path,
    declared: Option<&Path>,
    token: &str,
) -> Result<RotationOutcome, ContractError> {
    let mut outcome = match rotate_auth_file(data_root, token)? {
        AuthSync::Rotated { .. } => RotationOutcome {
            data_root_written: true,
            data_root_missing: false,
            declared_written: None,
            declared_error: None,
        },
        AuthSync::NoDataRoot => RotationOutcome {
            data_root_written: false,
            data_root_missing: true,
            declared_written: None,
            declared_error: None,
        },
    };
    if let Some(declared) = declared {
        let our_path = data_root.join(AUTH_FILE);
        if declared != our_path {
            // A refused declared write is CARRIED, not fatal: the data-root
            // fact survives in the outcome, and the DTO reports the honest
            // false with the REAL error's stable kind named.
            let written = atomic_token_write(declared, token);
            outcome.declared_written = written.is_ok().then(|| declared.to_path_buf());
            outcome.declared_error = written.err().map(|error| error.kind().to_string());
        }
    }
    Ok(outcome)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenReader {
    pub root: PathBuf,
    pub declared: Option<PathBuf>,
    pub port: Option<u16>,
    pub ours: bool,
}

impl TokenReader {
    fn holds_it(&self, outcome: &RotationOutcome) -> bool {
        if self.ours {
            outcome.data_root_written
        } else {
            outcome.declared_written.is_some()
        }
    }

    pub fn take(
        &self,
        token: &str,
        settle: impl FnOnce(Option<u16>, usize) -> Uptake,
    ) -> RotationDto {
        let written = rotate_auth_files(&self.root, self.declared.as_deref(), token);
        let held = written.as_ref().is_ok_and(|outcome| self.holds_it(outcome));
        let uptake = settle(self.port, if held { TOKEN_TRIES } else { 1 });
        let accepted = uptake == Uptake::Accepted;
        let (outcome, refused) = match written {
            Ok(outcome) => {
                let told = outcome.declared_error.clone();
                let ignored = held && uptake == Uptake::Refused;
                (
                    outcome,
                    told.or_else(|| ignored.then(|| NOT_TAKEN_UP.to_string())),
                )
            }
            Err(error) => (RotationOutcome::default(), Some(error.kind().to_string())),
        };
        RotationDto {
            kernel_synced: accepted,
            data_root_missing: self.ours && outcome.data_root_missing,
            error: refused.filter(|_| !accepted),
            files_written: self.files(&outcome),
        }
    }

    fn files(&self, outcome: &RotationOutcome) -> Vec<RotationFileOutcome> {
        let own = outcome
            .data_root_written
            .then(|| (self.root.join(AUTH_FILE), "dataRoot"));
        let declared = outcome
            .declared_written
            .clone()
            .map(|path| (path, "declared"));
        own.into_iter()
            .chain(declared)
            .map(|(path, role)| RotationFileOutcome {
                path: path.display().to_string(),
                role: role.to_string(),
            })
            .collect()
    }
}

const NOT_TAKEN_UP: &str = "tokenNotTakenUp";

#[cfg(not(feature = "mas"))]
pub fn reader_in(
    posture: &crate::service::PostureDto,
    data: &Path,
    home: &Path,
    proves: &dyn Fn(&Path) -> bool,
) -> TokenReader {
    let (app, service) = (data.join("kernel"), data.join("service"));
    if posture.posture == "external" {
        let port = posture
            .url
            .as_deref()
            .and_then(|url| tauri::Url::parse(url).ok())
            .and_then(|url| url.port_or_known_default());
        return TokenReader {
            root: app,
            declared: port.and_then(|port| crate::detect::operator_token_file_on(home, port)),
            port,
            ours: false,
        };
    }
    let (chosen, other) = if posture.posture == "service" {
        (service, app)
    } else {
        (app, service)
    };
    let other_runs = !proves(&chosen) && proves(&other);
    TokenReader {
        root: if other_runs { other } else { chosen },
        declared: None,
        port: Some(active_port()),
        ours: true,
    }
}

#[cfg(not(feature = "mas"))]
fn token_reader(app: &AppHandle) -> Result<TokenReader, ContractError> {
    let folder = |name: &str, found: tauri::Result<PathBuf>| {
        found.map_err(|error| ContractError::Filesystem {
            path: name.to_string(),
            reason: error.to_string(),
        })
    };
    let data = folder("app_data_dir", app.path().app_data_dir())?;
    let home = folder("home_dir", app.path().home_dir())?;
    let posture = crate::service::posture_load(app);
    Ok(reader_in(&posture, &data, &home, &|root| {
        proof::Trust::of_roots(&[root]).proves(active_port(), proof::PAGE_WAIT)
    }))
}

#[cfg(feature = "mas")]
fn token_reader(app: &AppHandle) -> Result<TokenReader, ContractError> {
    app_paths(app).map(|paths| TokenReader {
        root: paths.data_root,
        declared: None,
        port: Some(active_port()),
        ours: true,
    })
}

/// The Tauri edge for the rotation: resolve whose file the running kernel
/// reads, rotate it, then ask that kernel. A refusal is stated, never
/// swallowed.
pub fn rotate_running_auth(
    app: &AppHandle,
    token: &str,
    settle: impl FnOnce(Option<u16>, usize) -> Uptake,
) -> RotationDto {
    token_reader(app).map_or_else(
        |error| RotationDto {
            kernel_synced: false,
            data_root_missing: false,
            error: Some(error.kind().to_string()),
            files_written: Vec::new(),
        },
        |reader| reader.take(token, settle),
    )
}

/// 32 bytes from the OS random device, lowercase hex (64 chars).
pub fn generate_token() -> Result<String, ContractError> {
    let mut bytes = [0u8; 32];
    let mut source = File::open("/dev/urandom").map_err(|_| ContractError::TokenUnavailable)?;
    source
        .read_exact(&mut bytes)
        .map_err(|_| ContractError::TokenUnavailable)?;
    Ok(hex_32(&bytes))
}

/// The pure encoder — tests never touch `/dev/urandom`.
pub fn hex_32(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// The command allowlist. Args are empty by construction; the environment is
/// exactly the twelve documented keys, and `BIND_HOST` is the loopback
/// literal. The rerank extension lives in [`command_spec_with_rerank`].
pub fn command_spec(sidecar: &Path, data_root: &Path, auth_file: &Path) -> SidecarCommand {
    SidecarCommand {
        program: sidecar.display().to_string(),
        args: Vec::new(),
        env: vec![
            (
                "AUTH_TOKEN_FILE".to_string(),
                auth_file.display().to_string(),
            ),
            ("BIND_HOST".to_string(), BIND.to_string()),
            ("BIND_PORT".to_string(), PORT.to_string()),
            (
                "BRAIN_DATA_ROOT".to_string(),
                data_root.display().to_string(),
            ),
            (
                "BRAIN_DB_PATH".to_string(),
                data_root.join("brain.db").display().to_string(),
            ),
            ("BRAIN_REQUIRE_AUTH".to_string(), "1".to_string()),
            ("RUST_LOG".to_string(), "warn".to_string()),
            // The eighth key: this app's webview origin, so the kernel's CORS
            // layer answers the webview with `access-control-allow-origin`.
            // Without it the webview's request is blocked by the browser
            // engine and the app reports "could not reach the kernel" for a
            // kernel that is running and healthy (measured 2026-10-20).
            ("CORS_ORIGINS".to_string(), SPAWNED_CORS_ORIGINS.to_string()),
            ("BRAIN_CAPACITY_TARGET".to_string(), "desktop".to_string()),
            (
                "BRAIN_PROOF_KEY_FILE".to_string(),
                data_root.join(proof::KEY_FILE).display().to_string(),
            ),
            (
                "BRAIN_UMP_KEY_DIR".to_string(),
                data_root.join("ump").display().to_string(),
            ),
            // Which build this app is. The kernel cannot know it, and one that
            // is not told names this machine as every chat turn's ceiling.
            ("BRAIN_EDITION".to_string(), crate::channel().to_string()),
        ],
    }
}

/// CG-12: the rerank tier's spawn-env extension — IFF the choice marker says
/// on, the spec carries EXACTLY two more keys appended after the twelve
/// (P-2); `None` is the historical shape, byte-identical (P-1). The
/// extension stays on the ONE allowlist implementation: both consumers (the
/// app-spawned child here, the service plist in `service.rs`) read the same
/// marker and go through this one constructor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RerankEnv {
    /// The ABSOLUTE model dir — the kernel refuses a CWD-relative dir (the
    /// writable-CWD model-swap law), so this is always absolute by
    /// construction (`rerank.rs` builds it from the data root).
    pub model_dir: PathBuf,
}

pub fn command_spec_with_rerank(
    sidecar: &Path,
    data_root: &Path,
    auth_file: &Path,
    rerank: Option<&RerankEnv>,
) -> SidecarCommand {
    let mut spec = command_spec(sidecar, data_root, auth_file);
    if let Some(env) = rerank {
        spec.env
            .push(("BRAIN_RERANK_ENABLED".to_string(), "1".to_string()));
        spec.env.push((
            "BRAIN_RERANK_MODEL_DIR".to_string(),
            env.model_dir.display().to_string(),
        ));
    }
    spec
}

/// Build the process from the allowlist: `env_clear` first, then exactly the
/// spec's variables. No `sh`, no `-c`, no inherited `BIND_PUBLIC`.
pub fn build_command(spec: &SidecarCommand) -> Command {
    let mut command = Command::new(&spec.program);
    command.args(&spec.args).env_clear();
    for (name, value) in &spec.env {
        command.env(name, value);
    }
    command
}

/// The parent of the running executable + `brain-server`. In the bundle this
/// is `Contents/MacOS/brain-server`; the pin feeds the fake bundle path.
pub fn resolve_sidecar_path(exe: &Path) -> PathBuf {
    exe.parent()
        .unwrap_or_else(|| Path::new(""))
        .join(SIDECAR_NAME)
}

// ── the bounded wait and lifecycle ─────────────────────────────────────────

pub fn boot_wait_ms(rerank: bool) -> u64 {
    if rerank { RERANK_WAIT_MS } else { WAIT_MS }
}

/// Poll the probe until the expected kernel answers or the deadline passes.
/// The deadline is checked BEFORE each sleep, so `wait_ms` shorter than the
/// poll interval still returns in bounded time. A refusal during the wait is
/// returned immediately (a stale sidecar may boot and answer wrongly).
pub fn wait_bounded<F>(probe_once: F, expected: &str, wait_ms: u64, poll_ms: u64) -> WaitOutcome
where
    F: FnMut() -> ProbeOutcome,
{
    wait_bounded_while(probe_once, || None, expected, wait_ms, poll_ms)
}

/// The bounded wait for a process this app holds: `exited` names the exit
/// once the process is gone, and that ends the wait at once.
pub fn wait_bounded_while<F, G>(
    mut probe_once: F,
    mut exited: G,
    expected: &str,
    wait_ms: u64,
    poll_ms: u64,
) -> WaitOutcome
where
    F: FnMut() -> ProbeOutcome,
    G: FnMut() -> Option<String>,
{
    let port = active_port();
    let started = Instant::now();
    let deadline = started + Duration::from_millis(wait_ms);
    let mut last = format!("no response on {BIND}:{port}");
    loop {
        let heard = probe_once();
        if let Some(exit) = exited() {
            return WaitOutcome::Exited {
                waited_ms: started.elapsed().as_millis() as u64,
                exit,
                last,
            };
        }
        match heard {
            ProbeOutcome::Probe(probe) => match decide(expected, &probe) {
                Decision::Ready => {
                    return WaitOutcome::Ready {
                        version: probe.api_version,
                    };
                }
                Decision::Mismatch { expected, observed } => {
                    return WaitOutcome::Refused(ContractError::VersionMismatch {
                        expected,
                        observed,
                    });
                }
                Decision::Inconsistent { header, body } => {
                    return WaitOutcome::Refused(ContractError::InconsistentVersions {
                        header,
                        body,
                    });
                }
                Decision::Foreign => {
                    return WaitOutcome::Refused(ContractError::ForeignListener { port });
                }
            },
            ProbeOutcome::Foreign => {
                return WaitOutcome::Refused(ContractError::ForeignListener { port });
            }
            ProbeOutcome::Unanswered => {
                // SILENCE is not a verdict: the child we spawned may still be
                // booting (it binds the port before it can answer a cold
                // start), and a child that died on boot says nothing either.
                // Neither is "that is not a Brain kernel": the exit check
                // above names a dead child, and a live one keeps the wait.
                last = format!("the port {BIND}:{port} is held but nothing answered");
            }
            ProbeOutcome::Inconsistent { header, body } => {
                return WaitOutcome::Refused(ContractError::InconsistentVersions { header, body });
            }
            ProbeOutcome::NotRunning => {
                last = format!("no response on {BIND}:{port}");
            }
        }

        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let remaining = deadline - now;
        std::thread::sleep(remaining.min(Duration::from_millis(poll_ms)));
    }
    WaitOutcome::Timeout {
        waited_ms: started.elapsed().as_millis() as u64,
        last,
    }
}

/// Stop and reap the child this process holds: SIGTERM first, so the kernel
/// drains and checkpoints its store, then SIGKILL after `STOP_GRACE_MS`.
/// Idempotent: a second call does nothing. An attached kernel (no held child)
/// is never touched.
pub fn shutdown(state: &KernelState) -> ShutdownReport {
    crate::jobs::stop_streams();
    shutdown_then(state, || {
        crate::surface::kernel_stopped(brain_shell_native::surface_forget);
    })
}

pub(crate) fn shutdown_then(state: &KernelState, stopped: impl FnOnce()) -> ShutdownReport {
    let mut guard = state
        .child
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(mut child) = guard.take() else {
        return ShutdownReport::default();
    };
    let left = stop_gently(&mut child, Duration::from_millis(STOP_GRACE_MS));
    let report = if left.is_some() {
        ShutdownReport {
            status: left,
            kill_error: None,
        }
    } else {
        let kill_error = child.kill().err().map(|error| error.to_string());
        let status = child.wait().ok();
        ShutdownReport { status, kill_error }
    };
    drop(guard);
    stopped();
    report
}

/// Ask the child to leave and wait for it. `None`: it did not, so the caller
/// kills it.
fn stop_gently(child: &mut Child, grace: Duration) -> Option<ExitStatus> {
    use rustix::process::{Pid, Signal, kill_process};

    // A child that already exited is reaped here, never signalled.
    if let Ok(Some(status)) = child.try_wait() {
        return Some(status);
    }
    kill_process(Pid::from_child(child), Signal::TERM).ok()?;
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// The `RunEvent::Exit` edge. Only the child this process spawned is held in
/// the managed state; an attached kernel has no entry and is never touched.
/// A kill failure is returned so the caller can say it out loud.
pub fn shutdown_app(app: &AppHandle) -> Option<String> {
    let state = app.state::<KernelState>();
    shutdown(state.inner()).kill_error
}

/// True when the child this process spawned is still alive — a start still
/// booting, or a running app-managed kernel the service posture must stop
/// before it can take the port. A dead child answers false and stays held:
/// only a stop on purpose lets it go, which is how a loss is told from one.
pub fn child_pid(state: &KernelState) -> Option<u32> {
    let mut guard = state
        .child
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match guard.as_mut().map(Child::try_wait) {
        Some(Ok(None)) => guard.as_ref().map(Child::id),
        _ => None,
    }
}

pub fn child_alive(state: &KernelState) -> bool {
    child_pid(state).is_some()
}

pub(crate) fn lost_child(state: &KernelState, pid: u32) -> Option<ExitStatus> {
    state
        .child
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_mut()
        .filter(|child| child.id() == pid)
        .and_then(|child| child.try_wait().ok().flatten())
}

pub fn watch_child(state: &KernelState, pid: u32, lost: impl FnOnce(&str)) {
    if state.watched.swap(pid, Ordering::SeqCst) == pid {
        return;
    }
    while child_pid(state) == Some(pid) {
        std::thread::sleep(Duration::from_millis(POLL_MS));
    }
    let ended = lost_child(state, pid);
    state
        .watched
        .compare_exchange(pid, 0, Ordering::SeqCst, Ordering::SeqCst)
        .ok();
    if let Some(exit) = ended {
        lost(&exit.to_string());
    }
}

// ── the Tauri edges ────────────────────────────────────────────────────────

/// Every path the contract needs, resolved once.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub resource_dir: PathBuf,
    pub data_root: PathBuf,
    pub config_dir: PathBuf,
    pub sidecar: PathBuf,
    pub vouch: Vouch,
}

pub(crate) fn app_paths(app: &AppHandle) -> Result<AppPaths, ContractError> {
    let resource_dir =
        app.path()
            .resource_dir()
            .map_err(|error| ContractError::MissingProvenance {
                path: PROVENANCE_REL.to_string(),
                reason: error.to_string(),
            })?;
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| ContractError::Filesystem {
            path: "app_data_dir".to_string(),
            reason: error.to_string(),
        })?;
    let config_dir = app
        .path()
        .app_config_dir()
        .map_err(|error| ContractError::Filesystem {
            path: "app_config_dir".to_string(),
            reason: error.to_string(),
        })?;
    let executable = std::env::current_exe().map_err(|error| ContractError::Filesystem {
        path: "current_exe".to_string(),
        reason: error.to_string(),
    })?;
    Ok(AppPaths {
        resource_dir,
        data_root: data_dir.join("kernel"),
        config_dir,
        sidecar: resolve_sidecar_path(&executable),
        vouch: signature::kernel,
    })
}

/// `kernel_status`: load the expected version, probe, decide. No spawn, no
/// directory creation.
pub fn status(app: &AppHandle) -> StatusDto {
    let paths = match app_paths(app) {
        Ok(paths) => paths,
        Err(error) => return StatusDto::refused(error, None, false),
    };
    let consent = consent_granted(&paths.config_dir);
    let manifest = paths.resource_dir.join(PROVENANCE_REL);
    let provenance = match load_provenance(&manifest) {
        Ok(provenance) => provenance,
        Err(error) => return StatusDto::refused(error, Some(&paths), consent),
    };
    // The store edition's kernel is the child this process holds. Anything
    // else on any port is somebody else's, so it is not even a refusal.
    #[cfg(feature = "mas")]
    let outcome = if child_alive(app.state::<KernelState>().inner()) {
        match probe(active_port(), Duration::from_millis(PROBE_TIMEOUT_MS)) {
            // Our own child, still booting: the start path waits for it.
            ProbeOutcome::Unanswered => ProbeOutcome::NotRunning,
            answered => answered,
        }
    } else {
        ProbeOutcome::NotRunning
    };
    #[cfg(not(feature = "mas"))]
    let outcome = past_leftover(
        &paths.data_root,
        app.state::<KernelState>().inner(),
        active_port(),
        Duration::from_millis(LEFTOVER_WAIT_MS),
    );
    match preflight(&provenance.x_api_version, outcome, &paths.sidecar) {
        Preflight::Attach { version } => {
            StatusDto::ready(&version, &paths, consent).told_by(own_kernel_answers)
        }
        Preflight::Start => StatusDto::not_running(&provenance.x_api_version, &paths, consent),
        Preflight::Refuse(error) => StatusDto::refused(error, Some(&paths), consent),
    }
}

/// `kernel_start`: signature → consent → token → auth file → spawn → bounded wait. The
/// only creator of the data root, and the only caller of `Command::spawn`.
pub fn start(app: &AppHandle, state: &KernelState, consent: bool) -> StatusDto {
    let paths = match app_paths(app) {
        Ok(paths) => paths,
        Err(error) => return StatusDto::refused(error, None, false),
    };
    #[cfg(not(feature = "mas"))]
    let wait_ms = crate::rerank::boot_wait_ms(&paths.config_dir, &paths.data_root);
    #[cfg(feature = "mas")]
    let wait_ms = boot_wait_ms(false);
    let started = start_with_paths(&paths, state, consent, wait_ms).told_by(own_kernel_answers);
    if let Some(pid) = started.pid {
        crate::resident::watch_kernel(app, pid);
    }
    started
}

fn own_kernel_answers() -> bool {
    proof::Trust::Posture.proves(active_port(), proof::PAGE_WAIT)
}

/// The start path with the paths already resolved. The Tauri edge above is
/// the only part that knows about `AppHandle`; this is the half a pin can
/// drive with temp directories — and the half where the ORDER of the
/// refusals is observable: a refusal creates no data root and spawns no
/// child, because the manifest is read before anything is written.
pub fn start_with_paths(
    paths: &AppPaths,
    state: &KernelState,
    consent: bool,
    wait_ms: u64,
) -> StatusDto {
    let manifest = paths.resource_dir.join(PROVENANCE_REL);
    let provenance = match load_provenance(&manifest) {
        Ok(provenance) => provenance,
        Err(error) => {
            return StatusDto::refused(error, Some(paths), consent_granted(&paths.config_dir));
        }
    };
    let consent = consent_granted(&paths.config_dir) || consent;

    #[cfg(feature = "mas")]
    return start_own(paths, state, &provenance, consent, wait_ms, &OWN_PORTS);

    #[cfg(not(feature = "mas"))]
    start_on(
        paths,
        state,
        &provenance,
        consent,
        wait_ms,
        PORT,
        &mut resolve_token,
    )
}

#[cfg(not(feature = "mas"))]
pub(crate) fn start_on(
    paths: &AppPaths,
    state: &KernelState,
    provenance: &Provenance,
    consent: bool,
    wait_ms: u64,
    port: u16,
    resolve: &mut dyn FnMut() -> Result<String, ContractError>,
) -> StatusDto {
    ACTIVE_PORT.store(port, Ordering::SeqCst);
    let outcome = past_leftover(
        &paths.data_root,
        state,
        port,
        Duration::from_millis(LEFTOVER_WAIT_MS),
    );
    match preflight(&provenance.x_api_version, outcome, &paths.sidecar) {
        Preflight::Attach { version } => {
            StatusDto::already_running(&version, paths, consent_granted(&paths.config_dir))
        }
        Preflight::Refuse(error) => {
            StatusDto::refused(error, Some(paths), consent_granted(&paths.config_dir))
        }
        Preflight::Start => {
            let mut dto = None;
            if !child_alive(state) {
                dto = prepare_start(paths, consent, resolve)
                    .and_then(|auth_file| spawn_kernel(paths, state, &auth_file, None))
                    .err();
            }
            // A held child that is still alive means a previous start is
            // still booting: wait for it, never spawn a second process.
            dto.map_or_else(
                || wait_for_child(paths, state, provenance, wait_ms),
                |error| StatusDto::refused(error, Some(paths), consent_granted(&paths.config_dir)),
            )
        }
    }
}

#[cfg(not(feature = "mas"))]
pub(crate) fn past_leftover(
    data_root: &Path,
    state: &KernelState,
    port: u16,
    wait: Duration,
) -> ProbeOutcome {
    let own = proof::Trust::of_roots(&[data_root]);
    let deadline = Instant::now() + wait;
    while !child_alive(state)
        && !state.outstayed.load(Ordering::SeqCst)
        && own.proves(port, proof::PAGE_WAIT)
    {
        if Instant::now() >= deadline {
            state.outstayed.store(true, Ordering::SeqCst);
        }
        std::thread::sleep(Duration::from_millis(POLL_MS));
    }
    probe_until_answered(|| probe(port, Duration::from_millis(PROBE_TIMEOUT_MS)))
}

/// Signature → consent → token → auth file. Nothing is spawned here.
pub(crate) fn prepare_start(
    paths: &AppPaths,
    consent: bool,
    resolve: &mut dyn FnMut() -> Result<String, ContractError>,
) -> Result<PathBuf, ContractError> {
    (paths.vouch)(&paths.sidecar).map_err(ContractError::Signature)?;
    consent_gate(&paths.config_dir, &paths.data_root, consent)?;
    let token = resolve()?;
    proof::prepare_key(&paths.data_root)?;
    prepare_auth_file(&paths.data_root, &token)
}

/// Spawn the bundled kernel and hold the child. `own_port` is the store
/// edition's port; `None` keeps the direct edition's port and model cache.
/// Both editions name themselves as the parent the kernel must not outlive.
fn spawn_kernel(
    paths: &AppPaths,
    state: &KernelState,
    auth_file: &Path,
    own_port: Option<u16>,
) -> Result<(), ContractError> {
    // CG-12: the rerank choice rides the spawn IFF the choice marker says
    // on. In the `mas` build no marker reader exists — `None` is the
    // store edition's PERMANENT answer (nothing can arm the tier there, so
    // no reranker download can ever occur in MAS — P-4 by construction).
    #[cfg(feature = "mas")]
    let rerank = None::<RerankEnv>;
    #[cfg(not(feature = "mas"))]
    let rerank = crate::rerank::spawn_env(&paths.config_dir, &paths.data_root);
    let mut spec =
        command_spec_with_rerank(&paths.sidecar, &paths.data_root, auth_file, rerank.as_ref());
    let hub = crate::search_model::hub_of_the_apps_kernel(&paths.data_root);
    spec = crate::search_model::hold_back(spec, &paths.config_dir, hub.as_deref());
    spec = if let Some(port) = own_port {
        on_own_port(spec, port)
    } else {
        bound_to(spec, active_port())
    };
    spec = tied_to(spec, std::process::id());
    // Both streams: the kernel's tracing goes to STDOUT, and the one line
    // that says whether Private Cloud Compute works is a tracing line.
    let log = open_log(&paths.data_root)?;
    let spawn_failed = |error: std::io::Error| ContractError::SpawnFailed {
        sidecar: spec.program.clone(),
        reason: error.to_string(),
    };
    let child = build_command(&spec)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone().map_err(spawn_failed)?))
        .stderr(Stdio::from(log))
        .spawn()
        .map_err(spawn_failed)?;
    *state
        .child
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(child);
    Ok(())
}

/// Where the store edition's kernel keeps downloaded models, under its own
/// data root.
pub(crate) const STORE_MODEL_CACHE_REL: &str = "models/huggingface";

/// The store edition's two changes to the spawn environment: its own port and
/// a model cache it may write. Without `HF_HOME` the cleared environment sends the model hub to the
/// account's real `~/.cache/huggingface`, which the App Sandbox refuses.
pub fn on_own_port(spec: SidecarCommand, port: u16) -> SidecarCommand {
    let mut spec = bound_to(spec, port);
    let model_cache = spec
        .env
        .iter()
        .find(|(name, _)| name == "BRAIN_DATA_ROOT")
        .map(|(_, root)| Path::new(root).join(STORE_MODEL_CACHE_REL));
    if let Some(cache) = model_cache {
        spec.env
            .push(("HF_HOME".to_string(), cache.display().to_string()));
    }
    spec
}

fn bound_to(mut spec: SidecarCommand, port: u16) -> SidecarCommand {
    for (name, value) in &mut spec.env {
        if name == "BIND_PORT" {
            *value = port.to_string();
        }
    }
    spec
}

pub fn tied_to(mut spec: SidecarCommand, parent: u32) -> SidecarCommand {
    spec.env
        .push(("BRAIN_PARENT_PID".to_string(), parent.to_string()));
    spec
}

/// Wait for the held child to answer. A child still loading at the bound is
/// `starting` and keeps running; every other ending that is not "answered
/// as the sealed version" stops the child and names why.
fn wait_for_child(
    paths: &AppPaths,
    state: &KernelState,
    provenance: &Provenance,
    wait_ms: u64,
) -> StatusDto {
    let port = active_port();
    wait_for_child_with(paths, state, provenance, wait_ms, &mut || {
        probe(port, Duration::from_millis(PROBE_TIMEOUT_MS))
    })
}

pub(crate) fn wait_for_child_with(
    paths: &AppPaths,
    state: &KernelState,
    provenance: &Provenance,
    wait_ms: u64,
    probe_once: &mut dyn FnMut() -> ProbeOutcome,
) -> StatusDto {
    let pid = state
        .child
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .map_or(0, Child::id);
    let consent = consent_granted(&paths.config_dir);
    let exited = |waited_ms, exit, last| ContractError::KernelExited {
        waited_ms,
        sidecar: paths.sidecar.display().to_string(),
        data_root: paths.data_root.display().to_string(),
        exit,
        last,
    };
    let error = match wait_bounded_while(
        probe_once,
        || child_gone(state),
        &provenance.x_api_version,
        wait_ms,
        POLL_MS,
    ) {
        WaitOutcome::Ready { version } => {
            return StatusDto::started(&version, pid, paths, consent);
        }
        WaitOutcome::Refused(error) => error,
        WaitOutcome::Exited {
            waited_ms,
            exit,
            last,
        } => exited(waited_ms, exit, last),
        WaitOutcome::Timeout { waited_ms, last } => match child_gone(state) {
            Some(exit) => exited(waited_ms, exit, last),
            None => {
                return StatusDto::starting(
                    &provenance.x_api_version,
                    pid,
                    waited_ms,
                    &last,
                    paths,
                    consent,
                );
            }
        },
    };
    let report = shutdown(state);
    let mut dto = StatusDto::refused(error, Some(paths), consent);
    append_kill_error(&mut dto, &report);
    dto
}

/// What the store edition found on its own ports.
#[cfg(any(test, feature = "mas"))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct OwnPorts {
    /// A kernel an earlier launch of this app left behind.
    pub leftover: Option<u16>,
    /// The ports nothing listens on, in order of preference.
    pub free: Vec<u16>,
}

#[cfg(any(test, feature = "mas"))]
pub(crate) fn survey_own_ports(ports: &[u16], bearer: Option<&Bearer>) -> OwnPorts {
    let timeout = Duration::from_millis(PROBE_TIMEOUT_MS);
    let mut found = OwnPorts {
        leftover: None,
        free: Vec::new(),
    };
    for &port in ports {
        match probe(port, timeout) {
            ProbeOutcome::NotRunning => found.free.push(port),
            // Only a Brain kernel is ever shown the bearer.
            ProbeOutcome::Probe(_) | ProbeOutcome::Inconsistent { .. }
                if kernel_accepts_bearer(port, timeout, bearer) =>
            {
                found.leftover = Some(port);
            }
            ProbeOutcome::Probe(_) | ProbeOutcome::Inconsistent { .. }
                if probe(port, timeout) == ProbeOutcome::NotRunning =>
            {
                found.free.push(port);
            }
            _ => {}
        }
    }
    found
}

/// The store edition's start: always the built-in kernel, on a port of its
/// own, whatever else runs on this Mac. A port lost to another program
/// between the survey and the bind costs one more try, not the start.
#[cfg(feature = "mas")]
fn start_own(
    paths: &AppPaths,
    state: &KernelState,
    provenance: &Provenance,
    consent: bool,
    wait_ms: u64,
    ports: &[u16],
) -> StatusDto {
    start_own_with(
        paths,
        state,
        provenance,
        consent,
        wait_ms,
        ports,
        &mut resolve_token,
    )
}

#[cfg(any(test, feature = "mas"))]
pub(crate) fn start_own_with(
    paths: &AppPaths,
    state: &KernelState,
    provenance: &Provenance,
    consent: bool,
    wait_ms: u64,
    ports: &[u16],
    resolve: &mut dyn FnMut() -> Result<String, ContractError>,
) -> StatusDto {
    let refused =
        |error| StatusDto::refused(error, Some(paths), consent_granted(&paths.config_dir));
    if child_alive(state) {
        return wait_for_child(paths, state, provenance, wait_ms);
    }
    if !paths.sidecar.is_file() {
        return refused(ContractError::MissingSidecar {
            path: paths.sidecar.display().to_string(),
        });
    }
    let mut held = None;
    let auth_file = match prepare_start(paths, consent, &mut || {
        let token = resolve()?;
        held = Some(token.clone());
        Ok(token)
    }) {
        Ok(path) => path,
        Err(error) => return refused(error),
    };
    let bearer = held.map(|token| Bearer::new(token, Trust::of_roots(&[&paths.data_root])));

    // Two kernels must never share one store: an earlier launch's kernel
    // leaves by itself (BRAIN_PARENT_PID), and the start waits for that.
    let deadline = Instant::now() + Duration::from_millis(LEFTOVER_WAIT_MS);
    let mut survey = survey_own_ports(ports, bearer.as_ref());
    while let Some(port) = survey.leftover {
        if Instant::now() >= deadline {
            return refused(ContractError::StartTimeout {
                waited_ms: LEFTOVER_WAIT_MS,
                sidecar: paths.sidecar.display().to_string(),
                data_root: paths.data_root.display().to_string(),
                last: format!("an earlier kernel of this app is still running on {BIND}:{port}"),
            });
        }
        std::thread::sleep(Duration::from_millis(POLL_MS));
        survey = survey_own_ports(ports, bearer.as_ref());
    }

    let mut last = ContractError::NoFreePort;
    for port in survey.free {
        ACTIVE_PORT.store(port, Ordering::SeqCst);
        if let Err(error) = spawn_kernel(paths, state, &auth_file, Some(port)) {
            return refused(error);
        }
        let dto = wait_for_child(paths, state, provenance, wait_ms);
        if dto.state == "starting" {
            return dto;
        }
        let started = dto.state == "started";
        // A cold kernel may be slow on its first authenticated answer, so
        // this proof waits longer than a probe.
        if started && kernel_accepts_bearer(port, Duration::from_secs(5), bearer.as_ref()) {
            return dto;
        }
        // Whatever answers there is not our child: the port was lost.
        shutdown(state);
        let timeout = Duration::from_millis(PROBE_TIMEOUT_MS);
        if !started && probe(port, timeout) == ProbeOutcome::NotRunning {
            return dto;
        }
        last = ContractError::ForeignListener { port };
    }
    refused(last)
}

/// The token resolution the start path and the service posture share
/// (one custody implementation, two consumers): keychain → the shell's own
/// env → a generated 32-byte token stored back into the keychain.
pub(crate) fn resolve_token() -> Result<String, ContractError> {
    if let Some(token) = token::resolve_platform(std::env::var("BRAIN_SHELL_TOKEN").ok()) {
        return Ok(token);
    }
    new_token(token::write_platform)
}

pub(crate) fn new_token(
    keep: impl FnOnce(&str) -> Result<(), token::TokenError>,
) -> Result<String, ContractError> {
    let token = generate_token()?;
    keep(&token).map_err(|_| ContractError::TokenUnavailable)?;
    Ok(token)
}

fn open_log(data_root: &Path) -> Result<File, ContractError> {
    let path = data_root.join(LOG_FILE);
    if fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_LOG_BYTES) {
        // One older log is kept. A failed move only means a longer log, so it
        // never refuses the start.
        fs::rename(&path, data_root.join(format!("{LOG_FILE}.1"))).ok();
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&path)
        .map_err(|error| ContractError::Filesystem {
            path: path.display().to_string(),
            reason: error.to_string(),
        })?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).map_err(|error| {
        ContractError::Filesystem {
            path: path.display().to_string(),
            reason: error.to_string(),
        }
    })?;
    Ok(file)
}

fn child_gone(state: &KernelState) -> Option<String> {
    let mut guard = state
        .child
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.as_mut().map_or_else(
        || Some("no kernel process is held".to_string()),
        |child| {
            child
                .try_wait()
                .ok()
                .flatten()
                .map(|status| status.to_string())
        },
    )
}

/// Append a kill failure to the refusal's diagnostic. The refusal's own
/// cause stays first; a failed-kill note is never substituted for it.
fn append_kill_error(dto: &mut StatusDto, report: &ShutdownReport) {
    let Some(kill) = &report.kill_error else {
        return;
    };
    dto.last_error = Some(match dto.last_error.take() {
        Some(last) => format!("{last}; the spawned sidecar could not be killed: {kill}"),
        None => format!("the spawned sidecar could not be killed: {kill}"),
    });
}
