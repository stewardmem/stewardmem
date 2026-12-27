//! III-3 — the kernel contract's pins: detect · start · refuse.
//!
//! Every pin drives the REAL function in `sidecar.rs`:
//!
//!   * the probe pins drive a loopback `TcpListener` stub (no kernel, no
//!     network beyond 127.0.0.1);
//!   * the consent/auth pins drive temp directories (no user data);
//!   * the shutdown pin spawns a sleeper this test owns (no keychain, no
//!     sidecar);
//!   * the manifest/command posture pins read the committed artifacts.
//!
//! No pin constructs the login keychain, starts the real sidecar, binds the
//! real port, or reads the operator's data. The started path's Tauri edge is
//! exercised by the UI pins against an IPC stub; the refusal path it shares
//! is pinned here.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[cfg(not(feature = "mas"))]
use super::jobs::TOKEN_TRIES;
use super::jobs::Uptake;
use super::proof_pins::external;
use super::sidecar::{
    self, BIND, ContractError, Decision, KernelState, PORT, PROVENANCE_REL, Preflight, Probe,
    ProbeOutcome, WaitOutcome,
};

static SCRATCH_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A temp directory removed on drop. No `tempfile` edge was added: the shell
/// crate stays dependency-free for this round.
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let counter = SCRATCH_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "brain-shell-iii3-{label}-{}-{counter}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("scratch directory");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o777
}

/// One-shot loopback HTTP stub. It accepts exactly one connection, reads the
/// request (so the client never sees a reset mid-write), writes the canned
/// response and closes.
fn stub(response: &'static str) -> (u16, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("stub binds loopback");
    let port = listener.local_addr().expect("stub address").port();
    let handle = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(response.as_bytes());
        }
    });
    (port, handle)
}

/// A stub that answers N requests IN ORDER and records what it was asked.
/// The wire probe asks twice (the origin from the auth-EXEMPT `/health`, the
/// credential from the authenticated `/stats`), so the ORDER is part of what
/// the pins hold.
fn stub_capture(
    responses: &'static [&'static str],
) -> (
    u16,
    std::thread::JoinHandle<()>,
    Arc<std::sync::Mutex<Vec<String>>>,
) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("stub binds loopback");
    let port = listener.local_addr().expect("stub address").port();
    let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorder = Arc::clone(&seen);
    let handle = std::thread::spawn(move || {
        for response in responses {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut request = [0u8; 4096];
            let read = stream.read(&mut request).unwrap_or(0);
            recorder
                .lock()
                .expect("recorder lock")
                .push(String::from_utf8_lossy(&request[..read]).to_string());
            let _ = stream.write_all(response.as_bytes());
        }
    });
    (port, handle, seen)
}

// ── P1 ─────────────────────────────────────────────────────────────────────

#[test]
fn a_version_mismatch_names_both_versions() {
    let probe = Probe {
        api_version: "9.9.9".to_string(),
        body_version: "9.9.9".to_string(),
    };
    let decision = sidecar::decide("1.29.23", &probe);
    assert_eq!(
        decision,
        Decision::Mismatch {
            expected: "1.29.23".to_string(),
            observed: "9.9.9".to_string(),
        }
    );
    let text = decision.to_string();
    assert!(
        text.contains("1.29.23"),
        "the expected version is absent: {text}"
    );
    assert!(
        text.contains("9.9.9"),
        "the observed version is absent: {text}"
    );

    // Anti-vacuity: the SAME probe under the matching expectation is Ready,
    // so the pin is not satisfied by a decide that refuses everything.
    assert_eq!(sidecar::decide("9.9.9", &probe), Decision::Ready);
}

// ── P2 ─────────────────────────────────────────────────────────────────────

#[test]
fn a_header_body_disagreement_refuses() {
    let (port, server) = stub(concat!(
        "HTTP/1.1 200 OK\r\n",
        "x-api-version: 1.0.0\r\n",
        "Connection: close\r\n\r\n",
        "{\"status\":\"ok\",\"version\":\"2.0.0\"}"
    ));
    let outcome = sidecar::probe(port, Duration::from_millis(500));
    server.join().expect("stub thread");
    assert_eq!(
        outcome,
        ProbeOutcome::Inconsistent {
            header: "1.0.0".to_string(),
            body: "2.0.0".to_string(),
        }
    );

    // The header name is matched case-insensitively, and an agreeing answer
    // is a Probe (anti-vacuity for the parser).
    let (port, server) = stub(concat!(
        "HTTP/1.1 200 OK\r\n",
        "X-Api-Version: 1.29.23\r\n",
        "Connection: close\r\n\r\n",
        "{\"status\":\"ok\",\"version\":\"1.29.23\"}"
    ));
    let outcome = sidecar::probe(port, Duration::from_millis(500));
    server.join().expect("stub thread");
    assert_eq!(
        outcome,
        ProbeOutcome::Probe(Probe {
            api_version: "1.29.23".to_string(),
            body_version: "1.29.23".to_string(),
        })
    );
}

// ── P3 ─────────────────────────────────────────────────────────────────────

#[test]
fn a_foreign_listener_is_not_adopted() {
    let (port, server) = stub(concat!(
        "HTTP/1.1 200 OK\r\n",
        "Content-Type: application/json\r\n",
        "Connection: close\r\n\r\n",
        "{\"status\":\"ok\",\"version\":\"1.0.0\"}"
    ));
    let outcome = sidecar::probe(port, Duration::from_millis(500));
    server.join().expect("stub thread");
    assert_eq!(outcome, ProbeOutcome::Foreign);

    let scratch = Scratch::new("foreign");
    let present = scratch.path().join("brain-server");
    fs::write(&present, b"stub").expect("write stub binary");

    // A foreign listener refuses BEFORE the sidecar's presence matters: the
    // decision cannot reach a spawn.
    match sidecar::preflight("1.29.23", outcome, &present) {
        Preflight::Refuse(ContractError::ForeignListener { port: seen }) => {
            assert_eq!(seen, PORT);
        }
        other => panic!("a foreign listener must refuse, got {other:?}"),
    }

    // NotRunning is the ONLY start signal, and a missing binary refuses.
    let missing = scratch.path().join("absent");
    assert!(matches!(
        sidecar::preflight("1.29.23", ProbeOutcome::NotRunning, &missing),
        Preflight::Refuse(ContractError::MissingSidecar { .. })
    ));
    assert_eq!(
        sidecar::preflight("1.29.23", ProbeOutcome::NotRunning, &present),
        Preflight::Start
    );

    // A port nobody holds is NotRunning — the anti-vacuity arm for the probe
    // (a probe that always reported Foreign would pass the arms above).
    let closed = TcpListener::bind(("127.0.0.1", 0)).expect("probe bind");
    let closed_port = closed.local_addr().expect("probe addr").port();
    drop(closed);
    assert_eq!(
        sidecar::probe(closed_port, Duration::from_millis(200)),
        ProbeOutcome::NotRunning
    );
}

// ── P4 ─────────────────────────────────────────────────────────────────────

#[test]
fn the_start_wait_is_bounded() {
    let started = Instant::now();
    let outcome = sidecar::wait_bounded(|| ProbeOutcome::NotRunning, "1.29.23", 150, 200);
    let elapsed = started.elapsed();
    match outcome {
        WaitOutcome::Timeout { waited_ms, .. } => {
            assert!(
                (100..1000).contains(&waited_ms),
                "the wait reported {waited_ms} ms outside its 150 ms bound"
            );
        }
        other => panic!("a silent stub must time out, got {other:?}"),
    }
    assert!(
        elapsed < Duration::from_secs(1),
        "the bounded wait took {elapsed:?}"
    );

    // Anti-vacuity: a matching probe leaves the loop immediately.
    let started = Instant::now();
    let outcome = sidecar::wait_bounded(
        || {
            ProbeOutcome::Probe(Probe {
                api_version: "1.29.23".to_string(),
                body_version: "1.29.23".to_string(),
            })
        },
        "1.29.23",
        5_000,
        200,
    );
    assert_eq!(
        outcome,
        WaitOutcome::Ready {
            version: "1.29.23".to_string()
        }
    );
    assert!(started.elapsed() < Duration::from_secs(1));
}

// ── P5 ─────────────────────────────────────────────────────────────────────

#[test]
fn consent_refused_creates_no_data_root() {
    let scratch = Scratch::new("consent-no");
    let config = scratch.path().join("config");
    let data_root = scratch.path().join("kernel");

    assert_eq!(
        sidecar::consent_gate(&config, &data_root, false),
        Err(ContractError::ConsentRefused)
    );
    assert!(
        !config.exists(),
        "a refusal wrote the consent config directory"
    );
    assert!(!data_root.exists(), "a refusal created the data root");
}

// ── P6 ─────────────────────────────────────────────────────────────────────

#[test]
fn consent_granted_creates_a_0700_data_root() {
    let scratch = Scratch::new("consent-yes");
    let config = scratch.path().join("config");
    let data_root = scratch.path().join("kernel");

    let marker = sidecar::consent_gate(&config, &data_root, true).expect("consent writes");
    assert_eq!(mode(&data_root), 0o700, "the data root is not owner-only");
    assert_eq!(
        mode(&config),
        0o700,
        "the config directory is not owner-only"
    );
    assert_eq!(mode(&marker), 0o600, "the consent marker is not 0600");
    assert!(sidecar::consent_granted(&config));
    let body = fs::read_to_string(&marker).expect("marker is readable");
    assert!(body.contains("\"granted\":true"), "marker body: {body}");

    // Idempotent, and an existing looser root is tightened back to 0700.
    fs::set_permissions(&data_root, fs::Permissions::from_mode(0o777)).expect("loosen");
    sidecar::consent_gate(&config, &data_root, true).expect("second consent");
    assert_eq!(mode(&data_root), 0o700);
}

// ── P7 ─────────────────────────────────────────────────────────────────────

#[test]
fn a_world_readable_auth_file_refuses() {
    let scratch = Scratch::new("auth-mode");
    let data_root = scratch.path().join("kernel");
    fs::create_dir_all(&data_root).expect("data root");
    fs::set_permissions(&data_root, fs::Permissions::from_mode(0o700)).expect("root mode");

    let path = data_root.join(sidecar::AUTH_FILE);
    fs::write(&path, "old-token\n").expect("pre-existing auth file");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("loosen auth file");

    match sidecar::prepare_auth_file(&data_root, "new-token") {
        Err(ContractError::InsecureAuthFile {
            path: refused,
            mode: 0o644,
        }) => {
            assert_eq!(refused, path.display().to_string());
        }
        other => panic!("a 0644 auth file must refuse, got {other:?}"),
    }

    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("tighten auth file");
    let written = sidecar::prepare_auth_file(&data_root, "new-token").expect("0600 passes");
    assert_eq!(written, path);
    assert_eq!(
        fs::read_to_string(&path).expect("auth file is readable"),
        "new-token\n"
    );
    assert_eq!(mode(&path), 0o600);

    // A fresh file is created at 0600, which is the normal first-run path.
    let fresh_root = scratch.path().join("fresh");
    let fresh = sidecar::prepare_auth_file(&fresh_root, "fresh-token").expect("fresh auth file");
    assert_eq!(mode(&fresh), 0o600);
}

/// A running kernel may be reading the auth file when an install runs again
/// (login: the agent loads while the app's start check installs). A file
/// that already holds the token is left as it is: not opened for writing,
/// never truncated.
#[test]
fn an_auth_file_that_already_holds_the_token_is_not_written() {
    let scratch = Scratch::new("auth-same");
    let data_root = scratch.path().join("kernel");
    let path = sidecar::prepare_auth_file(&data_root, "same-token").expect("first write");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).expect("read-only");

    let again = sidecar::prepare_auth_file(&data_root, "same-token")
        .expect("the same bytes are not written again");
    assert_eq!(again, path);
    assert_eq!(fs::read_to_string(&path).expect("read"), "same-token\n");

    assert!(
        sidecar::prepare_auth_file(&data_root, "other-token").is_err(),
        "different bytes are written, and a read-only file refuses them"
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("writable");
    sidecar::prepare_auth_file(&data_root, "other-token").expect("rewrite");
    assert_eq!(fs::read_to_string(&path).expect("read"), "other-token\n");
}

// ── P8 ─────────────────────────────────────────────────────────────────────

#[test]
fn the_sidecar_command_is_loopback_and_carries_the_paths() {
    let scratch = Scratch::new("command");
    let sidecar_path = scratch
        .path()
        .join("Contents")
        .join("MacOS")
        .join("brain-server");
    let data_root = scratch.path().join("kernel");
    let auth_file = data_root.join(sidecar::AUTH_FILE);

    let spec = sidecar::command_spec(&sidecar_path, &data_root, &auth_file);
    assert_eq!(spec.program, sidecar_path.display().to_string());
    assert!(
        spec.args.is_empty(),
        "the kernel takes no argv: {:?}",
        spec.args
    );
    assert!(
        !spec.program.ends_with("/sh"),
        "the command is the sidecar, not a shell: {}",
        spec.program
    );

    let env: std::collections::BTreeMap<String, String> = spec.env.into_iter().collect();
    assert_eq!(env.len(), 12, "the env allowlist is exactly twelve keys");
    // The twelfth: which build this app is. The kernel cannot know it, and
    // without it names this machine as every chat turn's ceiling.
    assert_eq!(
        env.get("BRAIN_EDITION").map(String::as_str),
        Some(crate::channel())
    );
    assert_eq!(
        env.get("BRAIN_PROOF_KEY_FILE").map(String::as_str),
        data_root.join("proof-key").to_str()
    );
    assert_eq!(env.get("BIND_HOST").map(String::as_str), Some(BIND));
    assert_eq!(env.get("BIND_PORT").map(String::as_str), Some("8765"));
    // The eighth key is this app's webview origin: without it the kernel's
    // CORS layer answers the webview without `access-control-allow-origin`,
    // the browser engine blocks the response, and the app reports "could not
    // reach the kernel" for a kernel that is running and healthy.
    assert_eq!(
        env.get("CORS_ORIGINS").map(String::as_str),
        Some(sidecar::APP_ORIGIN),
        "the spawned kernel must allow this app's own origin"
    );
    assert_eq!(
        env.get("BRAIN_CAPACITY_TARGET").map(String::as_str),
        Some("desktop"),
        "the app's kernel runs the desktop capacity envelope, not the Jetson default"
    );
    assert_eq!(
        env.get("BRAIN_DATA_ROOT").map(String::as_str),
        data_root.to_str()
    );
    assert_eq!(
        env.get("BRAIN_DB_PATH").map(String::as_str),
        data_root.join("brain.db").to_str()
    );
    assert_eq!(
        env.get("AUTH_TOKEN_FILE").map(String::as_str),
        auth_file.to_str()
    );
    assert_eq!(env.get("BRAIN_REQUIRE_AUTH").map(String::as_str), Some("1"));
    assert_eq!(env.get("RUST_LOG").map(String::as_str), Some("warn"));

    // No inherited loopback escape hatch, no operator credential, no PATH.
    assert!(!env.contains_key("BIND_PUBLIC"));
    assert!(!env.contains_key("AUTH_TOKEN"));
    assert!(!env.contains_key("BRAIN_TOKEN_FILE"));
    assert!(!env.contains_key("PATH"));
}

// ── P9 ─────────────────────────────────────────────────────────────────────

#[test]
fn the_sidecar_path_is_the_bundle_macos_path() {
    let path = sidecar::resolve_sidecar_path(Path::new(
        "/Applications/StewardMem.app/Contents/MacOS/brain-shell",
    ));
    assert_eq!(
        path,
        PathBuf::from("/Applications/StewardMem.app/Contents/MacOS/brain-server")
    );
    assert!(path.ends_with("Contents/MacOS/brain-server"));
}

// ── P10 ────────────────────────────────────────────────────────────────────

#[test]
fn shutdown_kills_the_child_it_owns() {
    let state = KernelState::default();
    let child = std::process::Command::new("sleep")
        .arg("5")
        .spawn()
        .expect("spawn a sleeper this test owns");
    let pid = child.id();
    *state.child.lock().expect("child lock") = Some(child);

    // The kill is the subject: a shutdown that only waited would return after
    // the sleeper's own five seconds. The bound is what tells them apart.
    let started = Instant::now();
    let report = sidecar::shutdown(&state);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "shutdown waited {elapsed:?}; the child was not killed"
    );
    assert!(
        report.status.is_some(),
        "the child was not reaped: {report:?}"
    );
    assert!(report.kill_error.is_none(), "kill failed: {report:?}");
    assert!(state.child.lock().expect("child lock").is_none());

    let alive = std::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .status()
        .expect("run kill -0");
    assert!(
        !alive.success(),
        "the child {pid} is still alive after shutdown"
    );

    // Idempotent: a second shutdown holds nothing and does nothing.
    let again = sidecar::shutdown(&state);
    assert!(again.status.is_none());
    assert!(again.kill_error.is_none());
}

// ── S1 ─────────────────────────────────────────────────────────────────────

#[test]
fn the_expected_version_is_the_sealed_provenance() {
    let scratch = Scratch::new("manifest");
    let manifest = scratch.path().join("SIDECAR_PROVENANCE.json");
    fs::write(
        &manifest,
        r#"{"schema":1,"kernel_version":"9.9.9","x_api_version":"9.9.9","kernel_commit":"deadbeef","source_dirty":false}"#,
    )
    .expect("write manifest fixture");
    let provenance = sidecar::load_provenance(&manifest).expect("the record parses");
    assert_eq!(provenance.x_api_version, "9.9.9");
    assert_eq!(provenance.kernel_version, "9.9.9");

    // A prerelease is a valid kernel version shape.
    fs::write(
        &manifest,
        r#"{"kernel_version":"1.29.23-rc.1","x_api_version":"1.29.23-rc.1"}"#,
    )
    .expect("write prerelease fixture");
    assert!(sidecar::load_provenance(&manifest).is_ok());

    // Every malformed shape refuses.
    for body in [
        r#"{"kernel_version":"1.29.23","x_api_version":""}"#,
        r#"{"kernel_version":"1.29","x_api_version":"1.29"}"#,
        r#"{"kernel_version":"  ","x_api_version":"1.29.23"}"#,
    ] {
        fs::write(&manifest, body).expect("write malformed fixture");
        assert!(
            matches!(
                sidecar::load_provenance(&manifest),
                Err(ContractError::MissingProvenance { .. })
            ),
            "the malformed record passed: {body}"
        );
    }
    assert!(matches!(
        sidecar::load_provenance(&scratch.path().join("absent.json")),
        Err(ContractError::MissingProvenance { .. })
    ));

    // A record whose two sealed fields DISAGREE is not a broken record. The
    // sealer checks `kernel_version` against the kernel's Cargo version and
    // `x_api_version` against the wire's openapi version, each against its own
    // source — it does not require the two to be equal. So the shell reads
    // the record, takes `x_api_version` as the expectation, and lets the
    // contract report the skew as the NAMED mismatch it is.
    fs::write(
        &manifest,
        r#"{"kernel_version":"1.29.23","x_api_version":"9.9.9"}"#,
    )
    .expect("write skewed fixture");
    let skewed = sidecar::load_provenance(&manifest).expect("a skewed record still parses");
    assert_eq!(skewed.kernel_version, "1.29.23");
    assert_eq!(skewed.x_api_version, "9.9.9");
    let decision = sidecar::decide(
        &skewed.x_api_version,
        &Probe {
            api_version: "1.29.23".to_string(),
            body_version: "1.29.23".to_string(),
        },
    );
    match &decision {
        Decision::Mismatch { expected, observed } => {
            assert_eq!(expected, "9.9.9");
            assert_eq!(observed, "1.29.23");
            let text = decision.to_string();
            assert!(text.contains("9.9.9") && text.contains("1.29.23"));
        }
        other => panic!("a skewed record must be a named mismatch, got {other:?}"),
    }

    // The expected version's source is the MANIFEST, never the shell's own
    // package.json. The needle is assembled so the scan cannot match itself.
    let source = include_str!("sidecar.rs");
    let package_json = ["package", ".json"].concat();
    assert!(
        !source.contains(&package_json),
        "sidecar.rs must not read {package_json}"
    );
    assert_eq!(PROVENANCE_REL, "binaries/SIDECAR_PROVENANCE.json");
    let macos_overlay = include_str!("../tauri.macos.conf.json");
    assert!(
        macos_overlay.contains(PROVENANCE_REL),
        "the bundle must ship the sealed provenance at {PROVENANCE_REL}"
    );
}

// ── S2 ─────────────────────────────────────────────────────────────────────

#[test]
fn the_shell_has_no_shell_plugin() {
    let manifest = include_str!("../Cargo.toml");
    assert!(
        !manifest.contains("tauri-plugin-shell"),
        "the shell plugin must not be a dependency"
    );

    let capabilities: serde_json::Value =
        serde_json::from_str(include_str!("../capabilities/main.json"))
            .expect("capabilities/main.json parses");
    let permissions = capabilities
        .get("permissions")
        .and_then(|value| value.as_array())
        .expect("the capability declares permissions");
    // The S-4 named act (2026-10-30): core:window:allow-start-dragging is
    // granted EXPLICITLY — core:window:default does not carry it, and without
    // it the overlay titlebar's drag regions are silently denied (measured on
    // the clean VM: neither the window nor the dialog could move). The law is
    // the EXACT two-permission set: a third permission — or a swap — is a new
    // named act, never a drift. M27-2 added deny entries only, every one of
    // them the tray's (`resident_pins` holds that set).
    let (denied, mut granted): (Vec<&str>, Vec<&str>) = permissions
        .iter()
        .map(|value| value.as_str().expect("a permission is a string"))
        .partition(|name| name.contains(":deny-"));
    granted.sort_unstable();
    assert!(
        denied
            .iter()
            .all(|name| name.starts_with("core:tray:deny-")),
        "{denied:?}"
    );
    assert_eq!(
        granted,
        vec!["core:default", "core:window:allow-start-dragging"],
        "the main capability is EXACTLY core:default + the S-4 drag grant"
    );
    for permission in permissions {
        let name = permission.as_str().expect("a permission is a string");
        for family in ["shell:", "process:", "fs:", "http:"] {
            assert!(
                !name.starts_with(family),
                "the capability must not grant {family} ({name})"
            );
        }
    }
}

// ── S3 ─────────────────────────────────────────────────────────────────────

#[test]
fn the_shell_adds_no_http_client() {
    let manifest = include_str!("../Cargo.toml");
    for dependency in ["reqwest", "ureq", "hyper", "isahc", "attohttpc", "curl"] {
        assert!(
            !manifest.contains(dependency),
            "an HTTP client edge was added: {dependency}"
        );
    }

    // The probe is the raw stream; the source names no client library.
    let source = include_str!("sidecar.rs");
    assert!(source.contains("TcpStream"), "the probe is a raw stream");
    for dependency in ["reqwest", "ureq", "hyper"] {
        assert!(!source.contains(dependency));
    }
}

// ── the second pass: silence, attach, and the refusals that write nothing ──

/// P13 — a kernel that binds the port BEFORE it can answer is still a kernel.
/// The probe's 300 ms timeout sees an empty socket, which is silence, not a
/// wrong answer: the bounded wait must keep waiting for it instead of
/// refusing it as a foreign listener and killing the child it just spawned.
#[test]
fn a_kernel_that_answers_after_the_probe_timeout_is_waited_for() {
    const ANSWER: &str = concat!(
        "HTTP/1.1 200 OK\r\n",
        "x-api-version: 1.29.23\r\n",
        "Connection: close\r\n\r\n",
        "{\"status\":\"ok\",\"version\":\"1.29.23\"}"
    );

    // The stub accepts the first connection and holds it silent past the
    // probe's timeout (the boot), then answers every later request.
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("stub binds loopback");
    listener
        .set_nonblocking(true)
        .expect("the stub listens without blocking");
    let port = listener.local_addr().expect("stub address").port();
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = stop.clone();
    let server = std::thread::spawn(move || {
        let stop = server_stop;
        let mut first = true;
        while !stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let mut request = [0u8; 1024];
                    let _ = stream.read(&mut request);
                    if first {
                        first = false;
                        std::thread::sleep(Duration::from_millis(600));
                        continue;
                    }
                    let _ = stream.write_all(ANSWER.as_bytes());
                }
                Err(ref error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return,
            }
        }
    });

    let outcome = sidecar::wait_bounded(
        || sidecar::probe(port, Duration::from_millis(300)),
        "1.29.23",
        5_000,
        200,
    );
    stop.store(true, Ordering::Relaxed);
    server.join().ok();
    match outcome {
        WaitOutcome::Ready { version } => assert_eq!(version, "1.29.23"),
        other => panic!("a late answer must be waited for, got {other:?}"),
    }

    // Anti-vacuity: a WRONG answer still ends the wait at once. Silence is
    // the only thing that is waited through.
    let (port, server) = stub(concat!(
        "HTTP/1.1 200 OK\r\n",
        "x-api-version: 9.9.9\r\n",
        "Connection: close\r\n\r\n",
        "{\"status\":\"ok\",\"version\":\"9.9.9\"}"
    ));
    let started = Instant::now();
    let outcome = sidecar::wait_bounded(
        || sidecar::probe(port, Duration::from_millis(300)),
        "1.29.23",
        5_000,
        200,
    );
    server.join().expect("stub thread");
    assert!(
        matches!(
            outcome,
            WaitOutcome::Refused(ContractError::VersionMismatch { .. })
        ),
        "a wrong answer must refuse, got {outcome:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
}

/// P14 — a port that is held but SILENT is never spawned over. The refusal is
/// the same shape as a foreign listener's, because from outside the contract
/// a port that does not answer as a Brain kernel is not ours to touch.
#[test]
fn a_silent_listener_is_refused_before_any_start() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("stub binds loopback");
    listener
        .set_nonblocking(true)
        .expect("the stub listens without blocking");
    let port = listener.local_addr().expect("stub address").port();
    let stop = Arc::new(AtomicBool::new(false));
    let silent_stop = stop.clone();
    let silent = std::thread::spawn(move || {
        let stop = silent_stop;
        let mut held = Vec::new();
        while !stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => held.push(stream),
                Err(ref error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return,
            }
        }
    });

    let outcome = sidecar::probe(port, Duration::from_millis(200));
    assert_eq!(outcome, ProbeOutcome::Unanswered);
    stop.store(true, Ordering::Relaxed);
    silent.join().ok();

    let scratch = Scratch::new("silent");
    let present = scratch.path().join("brain-server");
    fs::write(&present, b"stub").expect("write stub binary");
    match sidecar::preflight("1.29.23", outcome, &present) {
        Preflight::Refuse(ContractError::Unanswered { port: seen }) => {
            assert_eq!(seen, PORT);
        }
        other => panic!("a held port that is silent must refuse as unanswered, got {other:?}"),
    }
}

/// P15 — attach, never double-start. A matching running kernel is adopted
/// even when the bundled binary is absent (the shell does not need the bundle
/// to attach). The version gate reads DIRECTION, not mere difference: a NEWER
/// kernel is adopted (the wire is additive; the newest kernel on the port is
/// the one to use), an OLDER one is refused naming both versions, and an
/// exact match attaches. A mere difference is NOT the refusal class it once
/// was — the 9.9.9-vs-1.29.23 case is an ADOPT now, and this file's earlier
/// form used it as the refusal fixture. Restated as a named act with the
/// direction law; the refusal fixture is an older kernel.
#[test]
fn a_matching_kernel_is_attached_and_never_respawned() {
    let scratch = Scratch::new("attach");
    let absent = scratch.path().join("absent");

    match sidecar::preflight(
        "1.29.23",
        ProbeOutcome::Probe(Probe {
            api_version: "1.29.23".to_string(),
            body_version: "1.29.23".to_string(),
        }),
        &absent,
    ) {
        Preflight::Attach { version } => assert_eq!(version, "1.29.23"),
        other => panic!("a matching kernel must be attached, got {other:?}"),
    }

    // An OLDER running kernel is refused, naming both versions.
    match sidecar::preflight(
        "1.29.23",
        ProbeOutcome::Probe(Probe {
            api_version: "1.22.0".to_string(),
            body_version: "1.22.0".to_string(),
        }),
        &absent,
    ) {
        Preflight::Refuse(ContractError::VersionMismatch { expected, observed }) => {
            assert_eq!(expected, "1.29.23");
            assert_eq!(observed, "1.22.0");
        }
        other => panic!("an older kernel must refuse, got {other:?}"),
    }
}

/// The direction law: a NEWER running kernel is ADOPTED — the shell serves
/// the best kernel on the machine instead of refusing it (the wire contract
/// is additive by law, so a newer kernel answers everything this shell
/// asks). A semver boundary case rides the same rule: 1.29.9 < 1.29.10
/// (numeric, not lexicographic), and a pre-release loses to its release.
#[test]
fn a_newer_running_kernel_is_attached_not_refused() {
    let scratch = Scratch::new("adopt-newer");
    let absent = scratch.path().join("absent");

    match sidecar::preflight(
        "1.29.38",
        ProbeOutcome::Probe(Probe {
            api_version: "1.29.39".to_string(),
            body_version: "1.29.39".to_string(),
        }),
        &absent,
    ) {
        Preflight::Attach { version } => {
            assert_eq!(version, "1.29.39", "the ADOPTED version is the one served")
        }
        other => panic!("a newer kernel must be attached, got {other:?}"),
    }

    // The numeric-order trap: 1.29.9 < 1.29.10 — lexicographic order would
    // read 9 > 1 and refuse the newer kernel.
    match sidecar::preflight(
        "1.29.9",
        ProbeOutcome::Probe(Probe {
            api_version: "1.29.10".to_string(),
            body_version: "1.29.10".to_string(),
        }),
        &absent,
    ) {
        Preflight::Attach { version } => assert_eq!(version, "1.29.10"),
        other => panic!("1.29.10 is NEWER than 1.29.9; it must attach, got {other:?}"),
    }

    // A pre-release never outranks its release.
    match sidecar::preflight(
        "1.30.0",
        ProbeOutcome::Probe(Probe {
            api_version: "1.30.0-beta.1".to_string(),
            body_version: "1.30.0-beta.1".to_string(),
        }),
        &absent,
    ) {
        Preflight::Refuse(ContractError::VersionMismatch { expected, observed }) => {
            assert_eq!(expected, "1.30.0");
            assert_eq!(observed, "1.30.0-beta.1");
        }
        other => panic!("a pre-release must not be adopted over its release, got {other:?}"),
    }
}

/// P16 — a refusal writes NOTHING. The start path reads the sealed manifest
/// before it creates anything, so a missing record leaves no data root, no
/// consent marker and no child.
#[test]
fn a_refused_start_creates_no_data_root_and_spawns_nothing() {
    let scratch = Scratch::new("start-refusal");
    let paths = sidecar::AppPaths {
        // No manifest inside: the resource dir is empty.
        resource_dir: scratch.path().join("resources"),
        data_root: scratch.path().join("kernel"),
        config_dir: scratch.path().join("config"),
        sidecar: scratch.path().join("brain-server"),
        vouch: crate::signature::kernel,
    };
    let state = KernelState::default();

    let dto = sidecar::start_with_paths(&paths, &state, true, 200);
    assert_eq!(dto.state, "refused");
    assert_eq!(dto.kind.as_deref(), Some("missingProvenance"));
    assert!(!paths.data_root.exists(), "a refusal created the data root");
    assert!(
        !paths.config_dir.exists(),
        "a refusal wrote the consent config directory"
    );
    assert!(
        state.child.lock().expect("child lock").is_none(),
        "a refusal spawned a child"
    );
}

// ── the Settings rotation (plan §4.7) ──────────────────────────────────────

/// P17 — the rotation writes the RUNNING kernel's token file, at 0600, with
/// the token the keychain now holds.
#[test]
fn a_rotation_writes_the_running_kernels_auth_file() {
    let scratch = Scratch::new("rotate");
    let data_root = scratch.path().join("kernel");
    fs::create_dir_all(&data_root).expect("data root");
    fs::set_permissions(&data_root, fs::Permissions::from_mode(0o700)).expect("root mode");

    match sidecar::rotate_auth_file(&data_root, "rotated-token") {
        Ok(sidecar::AuthSync::Rotated { path }) => {
            assert_eq!(path, data_root.join(sidecar::AUTH_FILE));
        }
        other => panic!("the rotation must write the kernel's token file, got {other:?}"),
    }
    let path = data_root.join(sidecar::AUTH_FILE);
    assert_eq!(fs::read_to_string(&path).expect("read"), "rotated-token\n");
    assert_eq!(mode(&path), 0o600);
}

/// P18 — a rotation before the consent gate creates NOTHING. The data root
/// belongs to the consent gate; a token write must not conjure it.
#[test]
fn a_rotation_before_consent_creates_nothing() {
    let scratch = Scratch::new("rotate-no-consent");
    let data_root = scratch.path().join("kernel");
    assert_eq!(
        sidecar::rotate_auth_file(&data_root, "token"),
        Ok(sidecar::AuthSync::NoDataRoot)
    );
    assert!(!data_root.exists(), "a rotation created the data root");
}

/// P19 — the rotation obeys the mode law: a group/world-readable token file
/// is refused, not read, not silently tightened, and not overwritten.
#[test]
fn a_rotation_refuses_a_world_readable_auth_file() {
    let scratch = Scratch::new("rotate-insecure");
    let data_root = scratch.path().join("kernel");
    fs::create_dir_all(&data_root).expect("data root");
    fs::set_permissions(&data_root, fs::Permissions::from_mode(0o700)).expect("root mode");
    let path = data_root.join(sidecar::AUTH_FILE);
    fs::write(&path, "old\n").expect("pre-existing auth file");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("loosen");

    match sidecar::rotate_auth_file(&data_root, "new-token") {
        Err(ContractError::InsecureAuthFile {
            path: refused,
            mode: 0o644,
        }) => {
            assert_eq!(refused, path.display().to_string());
        }
        other => panic!("a 0644 auth file must refuse the rotation, got {other:?}"),
    }
    // The refused rotation changed nothing.
    assert_eq!(fs::read_to_string(&path).expect("read"), "old\n");
}

/// P20 — the rotation REPLACES the token file rather than rewriting it in
/// place. The kernel's `TokenStore` watches the path's mtime, and a reader
/// must never observe a half-written token: a rename gives both.
#[test]
fn a_rotation_replaces_the_token_file_atomically() {
    use std::os::unix::fs::MetadataExt;

    let scratch = Scratch::new("rotate-atomic");
    let data_root = scratch.path().join("kernel");
    fs::create_dir_all(&data_root).expect("data root");
    fs::set_permissions(&data_root, fs::Permissions::from_mode(0o700)).expect("root mode");
    let path = data_root.join(sidecar::AUTH_FILE);

    assert!(matches!(
        sidecar::rotate_auth_file(&data_root, "first"),
        Ok(sidecar::AuthSync::Rotated { .. })
    ));
    let first = fs::metadata(&path).expect("metadata").ino();

    assert!(matches!(
        sidecar::rotate_auth_file(&data_root, "second"),
        Ok(sidecar::AuthSync::Rotated { .. })
    ));
    let second = fs::metadata(&path).expect("metadata").ino();
    assert_ne!(
        first, second,
        "the token file was rewritten in place; a reader could see a partial token"
    );
    assert_eq!(fs::read_to_string(&path).expect("read"), "second\n");
    assert_eq!(mode(&path), 0o600);

    // No temp file is left behind.
    let leftovers: Vec<String> = fs::read_dir(&data_root)
        .expect("read dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name != sidecar::AUTH_FILE)
        .collect();
    assert!(
        leftovers.is_empty(),
        "the rotation left files behind: {leftovers:?}"
    );
}

// ── the rotation-target decision (the operator's recorded yes) ─────────────
//
// Under an EXTERNAL operator kernel (the D1-declared `AUTH_TOKEN_FILE`), the
// old rotation wrote only `<data_root>/auth-token` and reported
// `kernel_synced: true` — a lie twice over: the kernel never saw the token,
// and the credential self-heal then silently adopted the kernel's OLD token
// back. The operator chose the boundary-crossing fix: the rotation writes
// BOTH files, the declared one through the same atomic 0600 law, because
// the operator's own rotation asked it to — never a background write, never
// without the posture fact named in the outcome.

/// The external-kernel rotation writes BOTH files the postures read — our
/// root AND the D1-declared file — each at 0600, each carrying the new
/// token.
#[test]
fn a_rotation_under_an_external_kernel_writes_both_files() {
    let scratch = Scratch::new("rotate-external");
    let data_root = scratch.path().join("kernel");
    let declared_dir = scratch.path().join("operator-declared");
    fs::create_dir_all(&data_root).expect("data root");
    fs::create_dir_all(&declared_dir).expect("declared dir");
    for dir in [&data_root, &declared_dir] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).expect("dir mode");
    }
    let declared = declared_dir.join("auth-token");

    let outcome = sidecar::rotate_auth_files(&data_root, Some(&declared), "rotated-token")
        .expect("the external rotation writes both files");
    assert!(outcome.data_root_written);
    assert_eq!(
        outcome.declared_written.as_deref(),
        Some(declared.as_path())
    );
    assert!(outcome.declared_error.is_none());

    for path in [data_root.join(sidecar::AUTH_FILE), declared] {
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            "rotated-token\n",
            "{}: the new token",
            path.display()
        );
        assert_eq!(mode(&path), 0o600, "{}: owner-only", path.display());
    }
}

/// A rotation under a SELF-SPAWNED kernel is unchanged: no declared file,
/// one write, the same truth as every round before this one.
#[test]
fn a_rotation_under_a_self_spawned_kernel_is_unchanged() {
    let scratch = Scratch::new("rotate-self");
    let data_root = scratch.path().join("kernel");
    fs::create_dir_all(&data_root).expect("data root");
    fs::set_permissions(&data_root, fs::Permissions::from_mode(0o700)).expect("root mode");

    let outcome = sidecar::rotate_auth_files(&data_root, None, "rotated-token")
        .expect("the self-spawned rotation");
    assert!(outcome.data_root_written);
    assert!(outcome.declared_written.is_none());
    assert!(outcome.declared_error.is_none());
    assert_eq!(
        fs::read_to_string(data_root.join(sidecar::AUTH_FILE)).expect("read"),
        "rotated-token\n"
    );
}

#[cfg(not(feature = "mas"))]
struct Kernels {
    _scratch: Scratch,
    data: PathBuf,
    declared: PathBuf,
    home: PathBuf,
}

#[cfg(not(feature = "mas"))]
impl Kernels {
    fn new(name: &str, operator_port: Option<&str>) -> Self {
        let scratch = Scratch::new(name);
        let (data, home) = (scratch.path().join("data"), scratch.path().join("home"));
        let declared = scratch.path().join("operator").join("auth-token");
        for file in [
            data.join("kernel").join(sidecar::AUTH_FILE),
            data.join("service").join(sidecar::AUTH_FILE),
            declared.clone(),
        ] {
            let folder = file.parent().expect("its folder");
            fs::create_dir_all(folder).expect("the folder");
            fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).expect("mode");
            fs::write(&file, "old-token\n").expect("the old token");
            fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).expect("mode");
        }
        let agents = home.join("Library").join("LaunchAgents");
        fs::create_dir_all(&agents).expect("agents");
        let port = operator_port.map_or_else(String::new, |port| {
            format!("<key>BIND_PORT</key><string>{port}</string>")
        });
        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict>\
             <key>EnvironmentVariables</key><dict>{port}\
             <key>AUTH_TOKEN_FILE</key><string>{}</string></dict></dict></plist>",
            declared.display()
        );
        fs::write(agents.join("com.brain.server.plist"), plist).expect("the plist");
        Kernels {
            _scratch: scratch,
            data,
            declared,
            home,
        }
    }

    fn reader(&self, mode: &str, url: Option<&str>, runs: Option<&str>) -> sidecar::TokenReader {
        let posture = crate::service::PostureDto {
            posture: mode.to_string(),
            url: url.map(str::to_string),
            chosen: true,
        };
        let proven = runs.map(|name| self.data.join(name));
        sidecar::reader_in(&posture, &self.data, &self.home, &|root| {
            proven.as_deref() == Some(root)
        })
    }

    fn holds(&self) -> [bool; 3] {
        let new = |path: PathBuf| fs::read_to_string(path).expect("a token file") == "new-token\n";
        [
            new(self.data.join("kernel").join(sidecar::AUTH_FILE)),
            new(self.data.join("service").join(sidecar::AUTH_FILE)),
            new(self.declared.clone()),
        ]
    }
}

#[cfg(not(feature = "mas"))]
#[test]
fn a_new_token_goes_to_the_file_of_the_kernel_that_runs() {
    for (mode, runs, holds) in [
        ("app", Some("kernel"), [true, false, false]),
        ("app", None, [true, false, false]),
        ("service", Some("service"), [false, true, false]),
        ("service", None, [false, true, false]),
        ("service", Some("kernel"), [true, false, false]),
        ("app", Some("service"), [false, true, false]),
    ] {
        let kernels = Kernels::new("rotate-mode", None);
        let reader = kernels.reader(mode, None, runs);
        let mut asked = None;
        assert!(reader.port.is_some(), "{mode}");
        let dto = reader.take("new-token", |port, tries| {
            asked = Some((port, tries, kernels.holds()));
            Uptake::Accepted
        });
        assert_eq!(
            asked,
            Some((reader.port, TOKEN_TRIES, holds)),
            "{mode} with {runs:?}: the kernel is asked after its file is written"
        );
        assert!(dto.kernel_synced && dto.error.is_none(), "{mode}: {dto:?}");
        assert_eq!(dto.files_written.len(), 1, "{mode}: {dto:?}");
    }
}

#[cfg(not(feature = "mas"))]
#[test]
fn an_external_kernel_gets_the_token_only_in_the_file_it_declares() {
    let url = Some("http://127.0.0.1:8765");
    for (declares, url, tries, declared) in [
        (None, url, TOKEN_TRIES, true),
        (Some("8765"), url, TOKEN_TRIES, true),
        (Some("9000"), url, 1, false),
        (None, Some("http://127.0.0.1:9000"), 1, false),
        (None, None, 1, false),
    ] {
        let kernels = Kernels::new("rotate-external", declares);
        let reader = kernels.reader("external", url, Some("kernel"));
        let mut asked = None;
        let dto = reader.take("new-token", |_, tries| {
            asked = Some(tries);
            Uptake::Refused
        });
        let told = format!("{declares:?} at {url:?}: {dto:?}");
        assert_eq!(asked, Some(tries), "{told}");
        assert_eq!(kernels.holds()[2], declared, "{told}");
        assert!(!dto.kernel_synced, "{told}");
        assert_eq!(
            dto.error.as_deref(),
            declared.then_some("tokenNotTakenUp"),
            "{told}"
        );
    }
}

#[test]
fn a_rotation_reports_the_truth() {
    let scratch = Scratch::new("rotate-truth");
    let data_root = scratch.path().join("kernel");
    let declared_dir = scratch.path().join("operator-declared");
    for dir in [&data_root, &declared_dir] {
        fs::create_dir_all(dir).expect("dir");
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).expect("dir mode");
    }
    let insecure = declared_dir.join("insecure");
    fs::write(&insecure, "old\n").expect("pre-existing declared file");
    fs::set_permissions(&insecure, fs::Permissions::from_mode(0o644)).expect("loosen");
    let reader = |root: &Path, declared: Option<&Path>| sidecar::TokenReader {
        root: root.to_path_buf(),
        declared: declared.map(Path::to_path_buf),
        port: Some(1),
        ours: declared.is_none(),
    };
    let told = |reader: &sidecar::TokenReader, uptake| {
        let dto = reader.take("rotated-token", |_, _| uptake);
        let roles: Vec<String> = dto.files_written.iter().map(|f| f.role.clone()).collect();
        (dto.kernel_synced, dto.error, roles.join(" "))
    };
    let line = |synced: bool, error: Option<&str>, roles: &str| {
        (synced, error.map(str::to_string), roles.to_string())
    };

    let own = reader(&data_root, None);
    assert_eq!(told(&own, Uptake::Accepted), line(true, None, "dataRoot"));
    assert_eq!(told(&own, Uptake::Absent), line(false, None, "dataRoot"));
    assert_eq!(told(&own, Uptake::Stopped), line(false, None, "dataRoot"));
    assert_eq!(
        told(&own, Uptake::Refused),
        line(false, Some("tokenNotTakenUp"), "dataRoot")
    );

    let declared = declared_dir.join("auth-token");
    assert_eq!(
        told(&reader(&data_root, Some(&declared)), Uptake::Accepted),
        line(true, None, "dataRoot declared")
    );
    assert_eq!(
        told(&reader(&data_root, Some(&insecure)), Uptake::Refused),
        line(false, Some("insecureAuthFile"), "dataRoot")
    );
    assert_eq!(fs::read_to_string(&insecure).expect("read"), "old\n");
    assert_eq!(mode(&insecure), 0o644);

    let missing = scratch.path().join("none");
    let absent = |ours: bool| {
        let mut reader = reader(&missing, None);
        reader.ours = ours;
        let dto = reader.take("rotated-token", |_, tries| {
            assert_eq!(tries, 1, "no file was written, so nothing is waited for");
            Uptake::Refused
        });
        (dto.kernel_synced, dto.data_root_missing, dto.error)
    };
    assert_eq!(absent(true), (false, true, None));
    assert_eq!(absent(false), (false, false, None));
}

/// The machine witness for the declared-file write, run BY LEG with the
/// operator present (their recorded yes is the round note's boundary
/// signature). Each leg restores the operator's credential exactly.
///
///   WITNESS_LEG=1 — the pre-drill receipt: the declared file's path, mode,
///     byte count and sha256, printed for the round note.
///   WITNESS_LEG=2 — the rotation leg: the shipped
///     `rotate_auth_files` core writes a DRILL token to the declared file;
///     the LIVE kernel's watcher answers the NEW token on the next request
///     (no restart); the shell's current bearer is left untouched.
///   WITNESS_LEG=3 — the restore leg: the pre-drill bytes (saved by leg 1)
///     go back through the same atomic write, sha256-verified, and the
///     LIVE kernel answers the ORIGINAL token again.
// Direct edition only: it reads the operator kernel through `detect`, which
// the `mas` build compiles out.
#[cfg(not(feature = "mas"))]
#[test]
#[ignore = "the machine witness: run explicitly, one operator-gated leg at a time"]
fn rotation_target_machine_witness() {
    let leg = match std::env::var("WITNESS_LEG").as_deref() {
        Ok("1") | Ok("2") | Ok("3") => std::env::var("WITNESS_LEG").expect("checked above"),
        Ok(other) => panic!("WITNESS_LEG={other} is not a leg (1|2|3)"),
        Err(_) => panic!(
            "the rotation witness runs BY LEG, operator-gated: WITNESS_LEG=1 \
             (the pre-drill receipt) → WITNESS_LEG=2 (the declared-file \
             rotation; the live kernel takes the new token) → WITNESS_LEG=3 \
             (the restore receipt)"
        ),
    };
    let home = PathBuf::from(std::env::var("HOME").expect("HOME"));
    let declared = crate::detect::operator_auth_token_file(&home).expect(
        "the operator's D1-declared AUTH_TOKEN_FILE (this witness is for the external posture)",
    );
    // The witness's state survives across legs (separate test invocations),
    // so it lives at a FIXED path, like the service witness's.
    let witness_dir = std::env::temp_dir().join("r147-rotation-witness");
    fs::create_dir_all(&witness_dir).expect("witness dir");
    fs::set_permissions(&witness_dir, fs::Permissions::from_mode(0o700)).expect("dir mode");
    let receipt = witness_dir.join("pre-drill-auth-token");
    let drill_token_file = witness_dir.join("drill-token");
    let drill_root = witness_dir.join("kernel");
    fs::create_dir_all(&drill_root).expect("drill data root");
    fs::set_permissions(&drill_root, fs::Permissions::from_mode(0o700)).expect("root mode");

    match leg.as_str() {
        "1" => {
            let bytes = fs::read(&declared).expect("read the declared file");
            let meta = fs::metadata(&declared).expect("metadata");
            assert_eq!(
                meta.permissions().mode() & 0o077,
                0,
                "the declared file must already be owner-only"
            );
            fs::write(&receipt, &bytes).expect("save the pre-drill bytes");
            fs::set_permissions(&receipt, fs::Permissions::from_mode(0o600)).expect("receipt mode");
            println!(
                "receipt: declared file {} — mode {:o}, {} bytes, sha256 {}; pre-drill copy at {}",
                declared.display(),
                meta.permissions().mode() & 0o777,
                bytes.len(),
                shasum256(&bytes),
                receipt.display()
            );
        }
        "2" => {
            // The DRILL token: 32 bytes from the OS random device, the same
            // shape the shell's own rotation mints.
            let mut bytes = [0u8; 32];
            fs::File::open("/dev/urandom")
                .expect("urandom")
                .read_exact(&mut bytes)
                .expect("read urandom");
            let drill_token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            // THE SHIPPED CORE, exactly as the Settings rotation drives it:
            // a witness-owned data root, the REAL declared file as the
            // posture fact.
            let outcome = sidecar::rotate_auth_files(&drill_root, Some(&declared), &drill_token)
                .expect("the declared-file rotation");
            assert_eq!(
                outcome.declared_written.as_deref(),
                Some(declared.as_path())
            );
            assert!(outcome.declared_error.is_none());
            // The drill token travels to the leg-2 prover via a 0600 file —
            // never on a command line, never in a log.
            fs::write(&drill_token_file, format!("{drill_token}\n"))
                .expect("stage the drill token");
            fs::set_permissions(&drill_token_file, fs::Permissions::from_mode(0o600))
                .expect("token file mode");
            println!(
                "receipt: the declared file now holds the drill token ({} bytes at {:o}); \
                 prove the live kernel took it with the leg-2 curl (bearer = {}), then WITNESS_LEG=3",
                fs::metadata(&declared).expect("metadata").len(),
                fs::metadata(&declared)
                    .expect("metadata")
                    .permissions()
                    .mode()
                    & 0o777,
                drill_token_file.display()
            );
        }
        _ => {
            let pre = fs::read(&receipt).expect("the pre-drill copy (run leg 1 first)");
            let bytes = fs::read(&declared).expect("read the (drilled) declared file");
            assert_ne!(
                &pre, &bytes,
                "leg 3 witnesses a RESTORE; the declared file still matches the pre-drill copy — run leg 2 first"
            );
            // The restore goes through the SAME shipped atomic 0600 write
            // the rotation used — the operator's file is never rewritten in
            // place.
            let pre_str = String::from_utf8(pre.clone()).expect("the pre-drill bytes are utf-8");
            let token = pre_str.trim_end_matches('\n').to_string();
            let outcome = sidecar::rotate_auth_files(&drill_root, Some(&declared), &token)
                .expect("the restore write");
            assert_eq!(
                outcome.declared_written.as_deref(),
                Some(declared.as_path())
            );
            let now = fs::read(&declared).expect("read the restored file");
            assert_eq!(
                shasum256(&now),
                shasum256(&pre),
                "the restore is byte-exact"
            );
            println!(
                "receipt: the declared file is RESTORED — sha256 {} matches the pre-drill copy",
                shasum256(&now)
            );
        }
    }
}

/// sha256 over the machine's own `shasum` — no hand-rolled crypto and no
/// new dependency in the shell crate. Used only by the direct-edition witness.
#[cfg(not(feature = "mas"))]
fn shasum256(bytes: &[u8]) -> String {
    use std::io::Write as _;
    use std::process::Stdio;
    let mut child = std::process::Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("shasum");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(bytes)
        .expect("write bytes");
    let out = child.wait_with_output().expect("shasum output");
    let line = String::from_utf8(out.stdout).expect("utf-8");
    line.split_whitespace()
        .next()
        .expect("a digest")
        .to_string()
}

// ── D5's token law ─────────────────────────────────────────────────────────

#[test]
fn the_generated_token_is_hex_and_the_module_has_no_log_sink() {
    assert_eq!(sidecar::hex_32(&[0x00; 32]), "0".repeat(64));
    assert_eq!(sidecar::hex_32(&[0xab; 32]), "ab".repeat(32));

    // There is no sink in which a token (or anything else) could be logged,
    // and the token file write is the only place the value is emitted.
    let source = include_str!("sidecar.rs");
    for sink in ["println!", "eprintln!", "dbg!", "log::", "tracing::"] {
        assert!(
            !source.contains(sink),
            "the contract module must carry no log sink: {sink}"
        );
    }
}

// ── III-4 · the wire the webview can actually use ───────────────────────────
//
// Three facts, measured on the real bundle on 2026-10-20 and pinned here:
//
//  1. The webview's request carries `Origin: tauri://localhost`.
//  2. A kernel that does not allow that origin answers WITHOUT
//     `access-control-allow-origin`; the browser engine then blocks the
//     response and the renderer sees a bare network failure.
//  3. The auth middleware sits OUTSIDE the CORS layer, so a 401 carries no
//     allow-origin at all. The origin fact must therefore be read from the
//     auth-EXEMPT `/health`, and the credential fact from an authenticated
//     route — the order is the design, and it is pinned.

const ORIGIN: &str = "tauri://localhost";

/// A health answer that DOES allow the webview's origin.
const HEALTH_ALLOWED: &str = concat!(
    "HTTP/1.1 200 OK\r\n",
    "x-api-version: 1.29.23\r\n",
    "access-control-allow-origin: tauri://localhost\r\n",
    "Content-Length: 2\r\n",
    "Connection: close\r\n\r\n{}"
);

/// A health answer from a kernel that does NOT allow the webview's origin.
const HEALTH_REFUSED: &str = concat!(
    "HTTP/1.1 200 OK\r\n",
    "x-api-version: 1.29.23\r\n",
    "vary: origin\r\n",
    "Content-Length: 2\r\n",
    "Connection: close\r\n\r\n{}"
);

#[test]
fn the_spawned_kernel_allows_this_apps_own_origin() {
    // The app's origin is platform-shaped: macOS serves the Tauri custom
    // protocol from `tauri://localhost`, Windows and Linux from
    // `http://tauri.localhost`. The Ubuntu lane builds this crate too, so the
    // expectation is platform-derived, never hard-coded to one.
    let expected = if cfg!(target_os = "macos") {
        "tauri://localhost"
    } else {
        "http://tauri.localhost"
    };
    assert_eq!(sidecar::APP_ORIGIN, expected);
    // And the spawned kernel is told exactly that origin — no wildcard, no
    // second origin: the allowlist is the app's own.
    assert_eq!(sidecar::SPAWNED_CORS_ORIGINS, sidecar::APP_ORIGIN);
    assert!(!sidecar::SPAWNED_CORS_ORIGINS.contains('*'));
    assert!(!sidecar::SPAWNED_CORS_ORIGINS.contains(','));
}

#[test]
fn a_response_without_the_allow_origin_is_not_allowed() {
    // The fact the browser engine acts on, read off a raw response.
    assert!(!sidecar::allows_origin(HEALTH_REFUSED, ORIGIN));
    assert!(sidecar::allows_origin(HEALTH_ALLOWED, ORIGIN));
    // A wildcard allows it; a FOREIGN origin does not.
    assert!(sidecar::allows_origin(
        "HTTP/1.1 200 OK\r\naccess-control-allow-origin: *\r\n\r\n{}",
        ORIGIN
    ));
    assert!(!sidecar::allows_origin(
        "HTTP/1.1 200 OK\r\naccess-control-allow-origin: http://evil.example\r\n\r\n{}",
        ORIGIN
    ));
    // And a response with no header block at all allows nothing.
    assert!(!sidecar::allows_origin("", ORIGIN));
}

#[test]
fn a_kernel_that_does_not_allow_this_apps_origin_is_named() {
    // The kernel answers, and the answer carries no allow-origin: the
    // webview would be blocked, so the fault is named, not guessed.
    let (port, server, _seen) = stub_capture(&[HEALTH_REFUSED]);
    let outcome = sidecar::probe_wire(
        port,
        Duration::from_millis(500),
        ORIGIN,
        Some(&external("a-bearer")),
    );
    server.join().expect("stub thread");
    assert_eq!(
        outcome,
        sidecar::WireOutcome::OriginNotAllowed {
            origin: ORIGIN.to_string()
        }
    );
    assert_eq!(outcome.kind(), "origin_not_allowed");

    // ANTI-VACUITY: the same probe against a kernel that DOES allow the
    // origin is not blamed on CORS — it goes on to the credential.
    let (port, server, _seen) = stub_capture(&[
        HEALTH_ALLOWED,
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}",
    ]);
    let outcome = sidecar::probe_wire(
        port,
        Duration::from_millis(500),
        ORIGIN,
        Some(&external("a-bearer")),
    );
    server.join().expect("stub thread");
    assert_eq!(outcome, sidecar::WireOutcome::Reachable);
}

#[test]
fn the_wire_probe_names_a_rejected_bearer() {
    // The origin is allowed, so the credential is the next fact: a 401 is
    // an authorization fault, NOT a CORS fault.
    let (port, server, _seen) = stub_capture(&[
        HEALTH_ALLOWED,
        "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n",
    ]);
    let outcome = sidecar::probe_wire(
        port,
        Duration::from_millis(500),
        ORIGIN,
        Some(&external("the-wrong-bearer")),
    );
    server.join().expect("stub thread");
    assert_eq!(outcome, sidecar::WireOutcome::Unauthorized);
    assert_eq!(outcome.kind(), "unauthorized");

    // And with NO credential at all, the fault is "none configured" — the
    // kernel requires one, so every call would be rejected.
    let (port, server, _seen) = stub_capture(&[HEALTH_ALLOWED]);
    let outcome = sidecar::probe_wire(port, Duration::from_millis(500), ORIGIN, None);
    server.join().expect("stub thread");
    assert_eq!(outcome, sidecar::WireOutcome::NoCredential);
    assert_eq!(outcome.kind(), "no_credential");
}

#[test]
fn the_wire_probe_says_unreachable_when_nothing_answers() {
    // A port that was bound and released: nothing holds it.
    let port = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        listener.local_addr().expect("addr").port()
    };
    let outcome = sidecar::probe_wire(
        port,
        Duration::from_millis(200),
        ORIGIN,
        Some(&external("a-bearer")),
    );
    assert_eq!(outcome, sidecar::WireOutcome::Unreachable);
    assert_eq!(outcome.kind(), "unreachable");
}

#[test]
fn the_wire_probe_asks_the_origin_from_the_auth_exempt_route() {
    // The ORDER is the design, and the measurement forced it: the auth
    // middleware sits OUTSIDE the CORS layer, so a 401 carries no
    // allow-origin. The origin must therefore be read from the auth-EXEMPT
    // `/health`, and the credential from an authenticated route.
    let (port, server, seen) = stub_capture(&[
        HEALTH_ALLOWED,
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}",
    ]);
    let outcome = sidecar::probe_wire(
        port,
        Duration::from_millis(500),
        ORIGIN,
        Some(&external("a-bearer")),
    );
    server.join().expect("stub thread");
    assert_eq!(outcome, sidecar::WireOutcome::Reachable);

    let requests = seen.lock().expect("recorder lock").clone();
    assert_eq!(requests.len(), 2, "the probe asks twice: {requests:?}");
    assert!(
        requests[0].starts_with("GET /health HTTP/1.1"),
        "the origin is read from the auth-exempt route: {}",
        requests[0]
    );
    assert!(
        requests[1].starts_with("GET /stats HTTP/1.1"),
        "the credential is read from an authenticated route: {}",
        requests[1]
    );
    // BOTH carry the webview's origin — that is the header the kernel's CORS
    // layer answers.
    for request in &requests {
        assert!(
            request.contains(&format!("Origin: {ORIGIN}")),
            "every probe request carries the app's origin: {request}"
        );
    }
    // The credential rides ONLY on the authenticated request.
    assert!(
        !requests[0].contains("Authorization:"),
        "the origin request is unauthenticated: {}",
        requests[0]
    );
    assert!(
        requests[1].contains("Authorization: Bearer a-bearer"),
        "the credential request carries the bearer: {}",
        requests[1]
    );
}

// ── the MAS fork: sandboxed, updater-free, Signal-free, guideline-shaped ───
// (PLAN_MAS_FORK_APP_STORE_2026-10-30; the pins hold the boundary so it
// cannot silently close. The AGPL-absence arm is §1 rule 3 — a CI pin, so
// the licence boundary between the app and the gateway stack is enforced,
// not surveyed.)

/// §1 rule 3 — the AGPL-ABSENCE PIN. The gateway stack (presage →
/// libsignal-service-rs → libsignal, and the gateway itself) is AGPL-3.0;
/// Apple's MAS terms conflict with the GPL family, so the store edition's
/// dependency closure must carry ZERO of its names — in BOTH lockfiles, the
/// kernel's and the shell core's. The arm asserts its own population first:
/// a lockfile that lost its known dependencies would pass an absence scan
/// vacuously, and a vacuous green is the one failure this family exists to
/// prevent.
#[test]
fn the_bundle_dependency_closure_stays_agpl_free() {
    for (name, lockfile) in [
        ("kernel", include_str!("../../../Cargo.lock")),
        ("shell", include_str!("../Cargo.lock")),
    ] {
        assert!(
            lockfile.contains("name = \"serde\""),
            "the {name} lockfile lost its population — the absence scan below would be vacuous"
        );
        for stack in ["presage", "libsignal", "signal-gateway", "zkgroup"] {
            assert!(
                !lockfile.contains(stack),
                "the {name} lockfile carries the AGPL stack's `{stack}` — no Signal-bearing shell ever ships to the store (LICENSES.md rule 3)"
            );
        }
    }
}

/// §3 — the MAS OVERLAY: the distinct bundle id, the sandbox entitlements,
/// and the privacy manifest placement. The updater's code leaves with the
/// `mas` cargo feature and its address with the overlay's `"plugins": null`,
/// so the overlay's law is: it adds NOTHING updater-shaped, and everything
/// store-shaped.
#[test]
fn the_mas_overlay_is_the_sandboxed_store_edition() {
    let overlay = include_str!("../tauri.appstore.conf.json");
    assert!(
        overlay.contains("com.stewardmem.shell.mas"),
        "the store edition carries the DISTINCT bundle id — store/DMG update paths never cross, and the id must NOT end in .app (the Tauri CLI's own warning: it conflicts with the bundle extension convention)"
    );
    assert!(
        !overlay.contains("com.stewardmem.shell\""),
        "the overlay must not collapse onto the direct channel's identifier"
    );
    assert!(
        !overlay.contains("updater"),
        "the overlay must add nothing updater-shaped (the excision is the mas feature)"
    );
    assert!(
        overlay.contains("./Entitlements.plist")
            && overlay.contains("Resources/PrivacyInfo.xcprivacy"),
        "the overlay must reference the entitlements and place the privacy manifest"
    );

    let entitlements = include_str!("../Entitlements.plist");
    for required in [
        "com.apple.security.app-sandbox",
        "com.apple.security.network.server",
        "com.apple.security.network.client",
        // 2026-12-22: a file or folder the person picks, read and written
        // (exports), and one bookmark per folder grant past a relaunch.
        "com.apple.security.files.user-selected.read-write",
        "com.apple.security.files.bookmarks.app-scope",
        // 2026-12-17: Talk's listener records from the microphone.
        "com.apple.security.device.audio-input",
        "JHB4UNPL3G.com.stewardmem.shell.mas",
        "JHB4UNPL3G",
    ] {
        assert!(
            entitlements.contains(required),
            "the store entitlements must carry {required}"
        );
    }
    for forbidden in [
        "updater",
        "com.apple.security.cs.allow",
        "com.apple.vm",
        // Only the one picked-item key: read-only would be a second.
        "com.apple.security.files.user-selected.read-only",
        // Only app-scoped bookmarks; never a document-scoped one.
        "com.apple.security.files.bookmarks.document-scope",
        // Talk needs the microphone only.
        "com.apple.security.device.camera",
    ] {
        assert!(
            !entitlements.contains(forbidden),
            "the store entitlements must not carry {forbidden} — the v1 set is the plan's sanctioned set"
        );
    }
}

#[test]
fn the_meta_policy_and_the_config_policy_agree() {
    let script = include_str!("../../scripts/inject-csp.mjs");
    let between = |from: &str, to: &str| {
        let (_, rest) = script.split_once(from).expect(from);
        rest.split_once(to).expect(to).0
    };
    let default_ports = between("process.env.SHELL_KERNEL_PORTS || '", "'");
    let origin = between("kernelPorts.map((port) => `", "${port}`");
    let own_scripts = between("const scriptSrc = [\"", "\"");
    let directives = between("const directives = [", "].join('; ')");

    let base: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.conf.json")).expect("config JSON");
    let store: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.appstore.conf.json")).expect("overlay JSON");
    let command = |config: &serde_json::Value| {
        config["build"]["beforeBuildCommand"]
            .as_str()
            .expect("a build command")
            .to_string()
    };
    let policy = |config: &serde_json::Value| {
        config["app"]["security"]["csp"]
            .as_object()
            .expect("a policy")
            .clone()
    };
    let mut store_policy = policy(&base);
    store_policy.extend(policy(&store));

    for (channel, command, config) in [
        ("direct", command(&base), policy(&base)),
        ("store", command(&store), store_policy),
    ] {
        let origins: Vec<String> = command
            .split_whitespace()
            .find_map(|word| word.strip_prefix("SHELL_KERNEL_PORTS="))
            .unwrap_or(default_ports)
            .split(',')
            .map(|port| format!("{origin}{port}"))
            .collect();
        let meta: std::collections::BTreeMap<String, String> = directives
            .lines()
            .map(|line| line.trim().trim_end_matches(',').trim_matches(['"', '`']))
            .filter(|directive| !directive.is_empty())
            .map(|directive| {
                let (name, sources) = directive.split_once(' ').expect("a name and its sources");
                let sources = sources
                    .replace("${kernelOrigins}", &origins.join(" "))
                    .replace("${scriptSrc}", own_scripts);
                (name.to_string(), sources)
            })
            .collect();
        let config: std::collections::BTreeMap<String, String> = config
            .into_iter()
            .map(|(name, sources)| {
                let sources = sources.as_str().expect("sources");
                (name, sources.replace(" ipc: http://ipc.localhost", ""))
            })
            .collect();
        assert_eq!(meta, config, "{channel}");
        assert!(
            meta["connect-src"].ends_with(&origins.join(" ")),
            "{channel}"
        );
    }
}

/// §2 row 9 — the PRIVACY MANIFEST: tracking false, nothing collected, and
/// the required-reason rows for the APIs the app bundle's own processes
/// call (C617.1: the size, mode and date of files in the app container).
/// brain-afm's codes live in its helper app's own manifest. Apple's
/// ITMS-91053 refuses an upload whose manifest misses a category the binary
/// uses — this pin is the pre-upload witness.
#[test]
fn the_privacy_manifest_declares_the_required_reason_apis() {
    let manifest = include_str!("../privacy/PrivacyInfo.xcprivacy");
    assert!(
        manifest.contains("NSPrivacyTracking</key>\n\t<false"),
        "the manifest must declare NSPrivacyTracking false"
    );
    assert!(
        manifest.contains("NSPrivacyCollectedDataTypes</key>\n\t<array/>"),
        "'Data Not Collected' is the posture — the collected-types array stays empty"
    );
    let categories = ["NSPrivacyAccessedAPICategoryFileTimestamp"];
    for category in categories {
        assert!(
            manifest.contains(category),
            "the manifest must declare {category} (the kernel's measured usage)"
        );
    }
    let mut reasons: Vec<&str> = manifest
        .split("<key>NSPrivacyAccessedAPITypeReasons</key>")
        .skip(1)
        .flat_map(|row| {
            let list = row.split("</array>").next().unwrap_or_default();
            list.split("<string>")
                .skip(1)
                .filter_map(|item| item.split("</string>").next())
        })
        .collect();
    reasons.sort_unstable();
    assert_eq!(
        reasons,
        ["C617.1"],
        "every declared reason must match Apple's text and a use of a process the app bundle holds: C617.1 for the metadata of files in the app container; brain-afm's E174.1 belongs to its helper's manifest"
    );
    for undeclared in ["SystemBootTime", "ActiveKeyboard", "UserDefaults"] {
        assert!(
            !manifest.contains(undeclared),
            "no shipped code path calls the {undeclared} APIs — declaring it would be a lie"
        );
    }
}

/// §3 — the channel-neutral compliance keys (the export-compliance answer
/// and the ASC category) ride the auto-merged Info.plist. Both are true for
/// BOTH channels, which is why they are here and not in an overlay.
#[test]
fn the_info_plist_carries_the_channel_neutral_compliance_keys() {
    let plist = include_str!("../Info.plist");
    assert!(
        plist.contains("ITSAppUsesNonExemptEncryption"),
        "the export-compliance answer must ride the built Info.plist"
    );
    assert!(
        plist.contains("LSApplicationCategoryType"),
        "the ASC category must ride the built Info.plist"
    );
}

/// §3 — the EXCISION, structurally: under the `mas` feature the updater
/// module, its pins, its two commands and its plugin registration are all
/// compiled out. The source-scan arms name each site; the post-build
/// witness (strings on the binary) lives in scripts/release-app-store.sh.
/// OWED, named: the behavioral conversion is the MAS lane's own step-5
/// verification, which runs on every operator submission.
#[test]
fn the_mas_feature_excises_the_updater_at_every_registration_site() {
    let lib = include_str!("lib.rs");
    let sites = [
        "#[cfg(not(feature = \"mas\"))]\npub mod updater;",
        "#[cfg(all(test, not(feature = \"mas\")))]\nmod updater_pins;",
        "#[cfg(not(feature = \"mas\"))]\n#[tauri::command]\nasync fn update_check",
        "#[cfg(not(feature = \"mas\"))]\n#[tauri::command]\nasync fn update_install",
        "#[cfg(not(feature = \"mas\"))]\n    let builder = builder.plugin(tauri_plugin_updater::Builder::new().build());",
    ];
    for site in sites {
        assert!(
            lib.contains(site),
            "an updater registration site lost its mas gate: {site:?}"
        );
    }
    // And the channel answer + the detect-only gateway probe are
    // UNCONDITIONAL: both channels carry them (the store edition must be
    // able to say what it is and whether a module is running).
    assert!(
        lib.contains("fn build_channel") && lib.contains("fn signal_gateway_status"),
        "the channel + gateway-detect commands must be unconditional"
    );
}

// ── CG-12: the rerank spawn-env extension (P-1, P-2) ──────────────────────

/// The pins' scratch root (no `tempfile` edge exists in this crate — the
/// service_pins temp_root pattern).
fn rerank_pin_scratch(tag: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("sidecar-pins-{}-rerank-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch root");
    dir
}

#[test]
fn the_key_folder_is_the_data_roots_never_home() {
    let scratch = Scratch::new("key-folder");
    let home = PathBuf::from(std::env::var("HOME").expect("HOME"));
    for root in ["kernel", "service"] {
        let data_root = scratch.path().join(root);
        let spec = sidecar::command_spec(
            &scratch.path().join("brain-server"),
            &data_root,
            &data_root.join(sidecar::AUTH_FILE),
        );
        let named: Vec<&str> = spec
            .env
            .iter()
            .filter(|(name, _)| name == "BRAIN_UMP_KEY_DIR")
            .map(|(_, value)| value.as_str())
            .collect();
        assert_eq!(named, vec![data_root.join("ump").to_str().expect("utf-8")]);
        assert!(!Path::new(named[0]).starts_with(home.join(".config")));
    }
}

/// P-1: OFF = the twelve allowlist keys, in the pinned ORDER — the
/// plist iterates the env in order, so "byte-identical" is an ordered law.
/// RED against an always-carry mutant (damage-proofed in the evidence: the
/// wrapper pushing the two keys unconditionally REDS here).
#[test]
fn rerank_off_spec_is_the_twelve_allowlist_keys_in_order() {
    let scratch = rerank_pin_scratch("off-shape");
    let sidecar_path = scratch.join("Contents").join("MacOS").join("brain-server");
    let data_root = scratch.join("kernel");
    let auth_file = data_root.join(sidecar::AUTH_FILE);

    let spec = sidecar::command_spec_with_rerank(&sidecar_path, &data_root, &auth_file, None);
    let names: Vec<&str> = spec.env.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "AUTH_TOKEN_FILE",
            "BIND_HOST",
            "BIND_PORT",
            "BRAIN_DATA_ROOT",
            "BRAIN_DB_PATH",
            "BRAIN_REQUIRE_AUTH",
            "RUST_LOG",
            "CORS_ORIGINS",
            "BRAIN_CAPACITY_TARGET",
            "BRAIN_PROOF_KEY_FILE",
            "BRAIN_UMP_KEY_DIR",
            "BRAIN_EDITION",
        ],
        "OFF is the twelve allowlist keys, byte-identical and in order"
    );
}

/// P-2: ON = the twelve + EXACTLY the two rerank keys, appended in the pinned
/// order; the model dir value is ABSOLUTE (the kernel's writable-CWD refusal
/// makes a relative dir a silent no-op — the env must never carry one).
#[test]
fn rerank_on_spec_is_twelve_plus_exactly_two_keys_in_order() {
    let scratch = rerank_pin_scratch("on-shape");
    let sidecar_path = scratch.join("Contents").join("MacOS").join("brain-server");
    let data_root = scratch.join("kernel");
    let auth_file = data_root.join(sidecar::AUTH_FILE);
    let env = sidecar::RerankEnv {
        model_dir: data_root.join("models").join("mxbai-rerank-large-v1"),
    };

    let spec = sidecar::command_spec_with_rerank(&sidecar_path, &data_root, &auth_file, Some(&env));
    let names: Vec<&str> = spec.env.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "AUTH_TOKEN_FILE",
            "BIND_HOST",
            "BIND_PORT",
            "BRAIN_DATA_ROOT",
            "BRAIN_DB_PATH",
            "BRAIN_REQUIRE_AUTH",
            "RUST_LOG",
            "CORS_ORIGINS",
            "BRAIN_CAPACITY_TARGET",
            "BRAIN_PROOF_KEY_FILE",
            "BRAIN_UMP_KEY_DIR",
            "BRAIN_EDITION",
            "BRAIN_RERANK_ENABLED",
            "BRAIN_RERANK_MODEL_DIR",
        ],
        "ON is the twelve + exactly the two rerank keys, in the pinned order"
    );
    let values: std::collections::BTreeMap<String, String> = spec.env.into_iter().collect();
    assert_eq!(values["BRAIN_RERANK_ENABLED"], "1");
    let model_dir = &values["BRAIN_RERANK_MODEL_DIR"];
    assert!(
        std::path::Path::new(model_dir).is_absolute(),
        "the model dir rides ABSOLUTE (the kernel refuses a CWD-relative dir): {model_dir}"
    );
    assert_eq!(
        model_dir.as_str(),
        data_root
            .join("models")
            .join("mxbai-rerank-large-v1")
            .display()
            .to_string()
    );
}

/// The store edition's ownership proof: a kernel is "ours" only when it
/// accepts this app's bearer on an authenticated route. Measured 2026-12-14:
/// without it, a fresh store app attached to the operator's kernel and showed
/// its chat history without the consent screen.
#[test]
fn only_a_kernel_that_accepts_this_apps_bearer_is_ours() {
    let (port, server, seen) = stub_capture(&["HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}"]);
    assert!(sidecar::kernel_accepts_bearer(
        port,
        Duration::from_millis(500),
        Some(&external("our-bearer"))
    ));
    server.join().expect("stub thread");
    let request = seen.lock().expect("seen").join("\n");
    assert!(
        request.contains("GET /stats"),
        "the proof uses an authenticated route: {request}"
    );
    assert!(
        request.contains("our-bearer"),
        "the proof carries this app's bearer"
    );

    // ANTI-VACUITY: a kernel that rejects the bearer is not ours.
    let (port, server, _seen) =
        stub_capture(&["HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n"]);
    assert!(!sidecar::kernel_accepts_bearer(
        port,
        Duration::from_millis(500),
        Some(&external("our-bearer"))
    ));
    server.join().expect("stub thread");

    // No bearer is never ours, and nothing is dialed for it.
    let unbound = TcpListener::bind((BIND, 0))
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port();
    assert!(!sidecar::kernel_accepts_bearer(
        unbound,
        Duration::from_millis(200),
        None
    ));
}

/// The store edition's ports never include 8765, and the webview's policy in
/// the store overlay names exactly those ports: a port the CSP does not name
/// is a kernel the app cannot reach.
#[test]
fn the_store_ports_avoid_8765_and_match_the_webviews_policy() {
    assert!(!sidecar::OWN_PORTS.contains(&PORT));
    let overlay: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.appstore.conf.json")).expect("overlay JSON");
    let connect = overlay["app"]["security"]["csp"]["connect-src"]
        .as_str()
        .expect("the store overlay sets connect-src");
    let named: Vec<u16> = connect
        .split_whitespace()
        .filter_map(|source| source.strip_prefix("http://127.0.0.1:"))
        .map(|port| port.parse().expect("a port"))
        .collect();
    assert_eq!(named, sidecar::OWN_PORTS);
    let list = sidecar::OWN_PORTS.map(|port| port.to_string()).join(",");
    assert!(
        overlay["build"]["beforeBuildCommand"]
            .as_str()
            .expect("the store overlay builds its own CSP meta")
            .contains(&format!("SHELL_KERNEL_PORTS={list} ")),
        "the page's CSP meta must name the same ports"
    );
}

/// Another program on a port is passed over; a kernel that accepts this
/// app's bearer is a leftover, never a free port and never attached.
#[test]
fn the_port_survey_skips_strangers_and_finds_a_leftover() {
    const HEALTH: &str =
        "HTTP/1.1 200 OK\r\nx-api-version: 1.0.0\r\n\r\n{\"status\":\"ok\",\"version\":\"1.0.0\"}";
    const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
    const DENIED: &str = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n";
    let free = TcpListener::bind((BIND, 0))
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port();

    let (program, program_thread, seen) = stub_capture(&["HTTP/1.1 404 Not Found\r\n\r\n"]);
    let (other_kernel, other_thread, _) = stub_capture(&[HEALTH, DENIED, HEALTH]);
    let found = sidecar::survey_own_ports(
        &[program, other_kernel, free],
        Some(&external("our-bearer")),
    );
    assert_eq!(found.leftover, None);
    assert_eq!(found.free, vec![free]);
    program_thread.join().expect("stub");
    other_thread.join().expect("stub");
    assert!(
        !seen.lock().expect("seen").join("").contains("our-bearer"),
        "a program that is not a kernel is never shown the bearer"
    );

    let (leftover, thread, _) = stub_capture(&[HEALTH, OK]);
    let found = sidecar::survey_own_ports(&[leftover, free], Some(&external("our-bearer")));
    assert_eq!(found.leftover, Some(leftover));
    thread.join().expect("stub");
}

/// The store kernel's model cache stays inside the app's container. The spawn
/// clears the environment, so without `HF_HOME` the model hub falls back to
/// the account's real `~/.cache/huggingface`, which the sandbox refuses
/// (measured 2026-12-17: the retrieval model never loaded in the store app).
#[test]
fn the_store_kernel_caches_models_in_its_own_data_root() {
    let data_root = Path::new("/container/Application Support/kernel");
    let base = sidecar::command_spec(Path::new("/k"), data_root, Path::new("/d/a"));
    assert!(
        !base.env.iter().any(|(name, _)| name == "HF_HOME"),
        "the direct build keeps the account's shared cache"
    );
    let store = sidecar::on_own_port(base, 18765);
    let homes: Vec<&str> = store
        .env
        .iter()
        .filter(|(name, _)| name == "HF_HOME")
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(
        homes,
        vec!["/container/Application Support/kernel/models/huggingface"]
    );
}

/// The store edition changes the port and the model cache, every kernel the
/// app starts is told its parent, and the rest of the allowlist stays.
#[test]
fn the_store_spawn_moves_the_port_and_names_the_parent() {
    let base = sidecar::command_spec(Path::new("/k"), Path::new("/d"), Path::new("/d/a"));
    let own = sidecar::tied_to(sidecar::on_own_port(base.clone(), 18765), 4242);
    let mut expected = base;
    for (name, value) in &mut expected.env {
        if name == "BIND_PORT" {
            *value = "18765".to_string();
        }
    }
    expected
        .env
        .push(("HF_HOME".to_string(), "/d/models/huggingface".to_string()));
    expected
        .env
        .push(("BRAIN_PARENT_PID".to_string(), "4242".to_string()));
    assert_eq!(own, expected);
}

/// A quit asks first: the child that handles SIGTERM exits by itself, and
/// one that ignores it is still killed within the grace period.
#[test]
fn a_quit_asks_the_kernel_to_leave_before_it_kills() {
    use std::os::unix::process::ExitStatusExt;

    let stop = |script: &str| {
        let child = std::process::Command::new("/bin/sh")
            .args(["-c", script])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("sh");
        let state = KernelState::default();
        *state.child.lock().expect("child") = Some(child);
        std::thread::sleep(Duration::from_millis(300));
        sidecar::shutdown(&state).status.expect("reaped")
    };
    let clean = stop("trap 'exit 7' TERM; while :; do sleep 0.05; done");
    assert_eq!(clean.code(), Some(7), "the kernel was not asked first");
    let stubborn = stop("trap '' TERM; while :; do sleep 0.05; done");
    assert_eq!(stubborn.signal(), Some(9));
}

fn loading_paths(scratch: &Scratch) -> sidecar::AppPaths {
    sidecar::AppPaths {
        resource_dir: scratch.path().join("resources"),
        data_root: scratch.path().join("kernel"),
        config_dir: scratch.path().join("config"),
        sidecar: scratch.path().join("brain-server"),
        vouch: crate::signature::kernel,
    }
}

pub(crate) fn held_child(script: &str) -> (KernelState, u32) {
    let child = std::process::Command::new("/bin/sh")
        .args(["-c", script])
        .spawn()
        .expect("sh");
    let pid = child.id();
    let state = KernelState::default();
    *state.child.lock().expect("child") = Some(child);
    (state, pid)
}

fn sealed(version: &str) -> sidecar::Provenance {
    sidecar::Provenance {
        kernel_version: version.to_string(),
        x_api_version: version.to_string(),
    }
}

/// A kernel that dies while it loads ends the wait at once, and the refusal
/// names how it exited instead of a timeout that never was.
#[test]
fn a_kernel_that_exits_while_loading_ends_the_wait_and_names_its_exit() {
    let scratch = Scratch::new("child-exits");
    let paths = loading_paths(&scratch);
    let (state, _) = held_child("exit 3");
    let started = Instant::now();

    let dto = sidecar::wait_for_child_with(&paths, &state, &sealed("1.29.56"), 5_000, &mut || {
        ProbeOutcome::NotRunning
    });

    assert!(
        started.elapsed() < Duration::from_millis(2_500),
        "the wait outlived its child: {:?}",
        started.elapsed()
    );
    assert_eq!(dto.state, "refused", "{dto:?}");
    assert_eq!(dto.kind.as_deref(), Some("kernelExited"), "{dto:?}");
    assert!(
        dto.last_error
            .as_deref()
            .is_some_and(|last| last.contains("exit status: 3")),
        "the refusal must name the exit: {dto:?}"
    );
    assert!(
        dto.waited_ms.is_some_and(|waited| waited < 5_000),
        "{dto:?}"
    );
}

/// A kernel still loading when the bound runs out is starting, not failed:
/// it keeps running and the next start waits for it again.
#[test]
fn a_kernel_still_loading_at_the_bound_is_starting_and_keeps_running() {
    let scratch = Scratch::new("child-loading");
    let paths = loading_paths(&scratch);
    let (state, pid) = held_child("exec /bin/sleep 30");

    let dto = sidecar::wait_for_child_with(&paths, &state, &sealed("1.29.56"), 300, &mut || {
        ProbeOutcome::Unanswered
    });

    let running = state
        .child
        .lock()
        .expect("child")
        .as_mut()
        .is_some_and(|child| matches!(child.try_wait(), Ok(None)));
    sidecar::shutdown(&state);
    assert_eq!(dto.state, "starting", "{dto:?}");
    assert_eq!(dto.kind, None, "{dto:?}");
    assert_eq!(dto.pid, Some(pid), "{dto:?}");
    assert_eq!(dto.expected.as_deref(), Some("1.29.56"), "{dto:?}");
    assert!(dto.waited_ms.is_some_and(|waited| waited >= 300), "{dto:?}");
    assert!(running, "a kernel still loading must not be stopped");
}

fn told_while(
    state: &KernelState,
    pid: u32,
    watchers: usize,
    act: impl FnOnce(&dyn Fn() -> usize),
) -> Vec<String> {
    let told = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..watchers {
            scope.spawn(|| {
                sidecar::watch_child(state, pid, |exit| {
                    told.lock().expect("told").push(exit.to_string())
                });
            });
        }
        act(&|| {
            std::thread::sleep(Duration::from_millis(3 * sidecar::POLL_MS));
            told.lock().expect("told").len()
        });
        sidecar::shutdown(state);
    });
    told.into_inner().expect("told")
}

#[test]
fn a_dead_child_is_reported_once() {
    let (state, pid) = held_child("exec /bin/sleep 30");
    let told = told_while(&state, pid, 3, |told_so_far| {
        assert_eq!(told_so_far(), 0, "a kernel that lives is not a lost one");
        let killed = std::process::Command::new("/bin/kill")
            .args(["-9", &pid.to_string()])
            .status();
        assert!(killed.expect("kill").success());
        while sidecar::child_alive(&state) {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(told_so_far(), 1);
    });
    assert_eq!(told, ["signal: 9 (SIGKILL)"]);

    let (state, pid) = held_child("exit 3");
    let told = told_while(&state, pid, 1, |told_so_far| assert_eq!(told_so_far(), 1));
    assert_eq!(told, ["exit status: 3"]);
}

#[test]
fn a_child_stopped_or_replaced_on_purpose_is_not_a_lost_one() {
    let (state, pid) = held_child("exec /bin/sleep 30");
    let told = told_while(&state, pid, 1, |told_so_far| {
        assert_eq!(told_so_far(), 0);
        sidecar::shutdown(&state);
        assert_eq!(told_so_far(), 0, "a stop is not a loss");
    });
    assert!(told.is_empty(), "{told:?}");

    let (state, pid) = held_child("exec /bin/sleep 30");
    let (next, _) = held_child("exit 3");
    while sidecar::child_alive(&next) {
        std::thread::sleep(Duration::from_millis(1));
    }
    let told = told_while(&state, pid, 1, |told_so_far| {
        assert_eq!(told_so_far(), 0);
        let next = next.child.lock().expect("next").take().expect("held");
        let old = KernelState::default();
        *old.child.lock().expect("old") = state.child.lock().expect("child").replace(next);
        sidecar::shutdown(&old);
        assert_eq!(
            told_so_far(),
            0,
            "the next kernel's end is its own watcher's"
        );
    });
    assert!(told.is_empty(), "{told:?}");
}

#[test]
fn every_kernel_the_app_starts_is_watched_and_its_loss_told_to_the_page() {
    let body = |source: &'static str, name: &str| {
        source
            .split_once(name)
            .and_then(|(_, rest)| rest.split_once("\n}\n"))
            .map_or_else(|| panic!("{name}"), |(body, _)| body)
    };
    let start = body(
        include_str!("sidecar.rs"),
        "pub fn start(app: &AppHandle, state: &KernelState, consent: bool)",
    );
    let watched =
        "if let Some(pid) = started.pid {\n        crate::resident::watch_kernel(app, pid);";
    assert!(start.contains(watched), "{start}");
    let watch = body(
        include_str!("resident.rs"),
        "pub fn watch_kernel(app: &AppHandle, pid: u32) {",
    );
    for told in [
        "sidecar::watch_child(",
        "refresh_quit(&app);",
        "app.emit(LOST, exit)",
    ] {
        assert!(watch.contains(told), "{told}: {watch}");
    }
    let sources = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    for entry in fs::read_dir(sources).expect("src").flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let text = fs::read_to_string(entry.path()).unwrap_or_default();
        assert!(
            name.ends_with("_pins.rs")
                || name == "sidecar.rs"
                || !text.contains("start_with_paths("),
            "{name} starts a kernel unwatched"
        );
    }
}

/// The store edition keeps a kernel that is still loading, too: its port
/// loop returns the starting answer before anything is shut down.
#[test]
fn the_store_start_keeps_a_kernel_that_is_still_loading() {
    let source = include_str!("sidecar.rs");
    let body = source
        .split_once("pub(crate) fn start_own_with(")
        .map(|(_, rest)| rest)
        .and_then(|rest| rest.split_once("\n}\n").map(|(body, _)| body))
        .expect("start_own_with");
    let starting = body
        .find("\"starting\"")
        .expect("the store start names starting");
    let first_stop = body
        .find("shutdown(state)")
        .expect("the store start stops a child");
    assert!(
        starting < first_stop,
        "a starting kernel must be returned before any shutdown"
    );
}

/// The real kernel, driven through the store edition's start. Run with
/// WITNESS_KERNEL=<a built brain-server>. It uses temp data and test ports.
#[test]
#[ignore = "needs a built kernel: WITNESS_KERNEL=<path>"]
fn own_port_machine_witness() {
    let kernel = PathBuf::from(std::env::var("WITNESS_KERNEL").expect("WITNESS_KERNEL"));
    let scratch = Scratch::new("own-port");
    let paths = sidecar::AppPaths {
        resource_dir: scratch.path().join("resources"),
        data_root: scratch.path().join("kernel"),
        config_dir: scratch.path().join("config"),
        sidecar: kernel,
        vouch: crate::signature::kernel,
    };
    let version = std::env::var("WITNESS_VERSION").expect("WITNESS_VERSION");
    let provenance = sidecar::Provenance {
        kernel_version: version.clone(),
        x_api_version: version,
    };
    // The first port is held by another program for the whole test.
    let held = TcpListener::bind((BIND, 0)).expect("bind");
    let taken = held.local_addr().expect("addr").port();
    let free = TcpListener::bind((BIND, 0))
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port();
    let state = KernelState::default();
    let start = || {
        sidecar::start_own_with(
            &paths,
            &state,
            &provenance,
            true,
            30_000,
            &[taken, free],
            &mut || Ok("witness-token-0123456789abcdef0123456789abcdef".to_string()),
        )
    };
    for round in 0..2 {
        let dto = start();
        assert_eq!(dto.state, "started", "round {round}: {dto:?}");
        assert_eq!(sidecar::active_port(), free);
        let report = sidecar::shutdown(&state);
        assert_eq!(
            report.status.and_then(|status| status.code()),
            Some(0),
            "round {round}: the kernel did not leave cleanly: {report:?}"
        );
    }
    let log = fs::read_to_string(paths.data_root.join(sidecar::LOG_FILE)).expect("log");
    assert!(
        log.contains("Starting Brain Server"),
        "tracing is in the log"
    );
    assert!(log.contains("Checkpointing WAL"), "the store was closed");
}

/// A child that died is not started because someone else answered on the
/// port: the exit is checked before any answer is taken.
#[test]
fn a_dead_child_is_not_started_by_another_kernels_answer() {
    let outcome = sidecar::wait_bounded_while(
        || {
            ProbeOutcome::Probe(Probe {
                api_version: "1.0.0".to_string(),
                body_version: "1.0.0".to_string(),
            })
        },
        || Some("exit status: 1".to_string()),
        "1.0.0",
        1_000,
        10,
    );
    let WaitOutcome::Exited { exit, .. } = outcome else {
        panic!("the dead child is named: {outcome:?}");
    };
    assert_eq!(exit, "exit status: 1");
}

fn answering(reply: &'static [u8], hold: Duration) -> (u16, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let server = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut request = [0_u8; 1024];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(reply);
            std::thread::sleep(hold);
        }
    });
    (port, server)
}

/// A kernel busy enough to send its head but not its body within the probe's
/// window gave a cut-off body, and the cut-off body read as "not a Brain
/// kernel". An answer that never finished is silence.
#[test]
fn a_cut_off_health_answer_is_unanswered_not_foreign() {
    let (port, server) = answering(
        b"HTTP/1.1 200 OK\r\nx-api-version: 1.0.0\r\ncontent-length: 40\r\n\r\n{\"status\":\"ok\"",
        Duration::from_millis(600),
    );
    assert_eq!(
        sidecar::probe(port, Duration::from_millis(200)),
        ProbeOutcome::Unanswered
    );
    server.join().ok();
}

/// A complete answer from a server that keeps the connection open is still
/// judged on what it said.
#[test]
fn a_complete_answer_on_a_kept_connection_is_still_judged() {
    let (port, server) = answering(
        b"HTTP/1.1 200 OK\r\nx-api-version: 1.0.0\r\ncontent-length: 33\r\n\r\n{\"status\":\"ok\",\"version\":\"1.0.0\"}",
        Duration::from_millis(600),
    );
    assert_eq!(
        sidecar::probe(port, Duration::from_millis(200)),
        ProbeOutcome::Probe(Probe {
            api_version: "1.0.0".to_string(),
            body_version: "1.0.0".to_string(),
        })
    );
    server.join().ok();
}

/// The start check asks again while the port is held but silent, and stops
/// at the first real answer.
#[test]
fn the_start_check_asks_a_silent_port_three_times() {
    let mut answers = vec![
        ProbeOutcome::Unanswered,
        ProbeOutcome::Unanswered,
        ProbeOutcome::Probe(Probe {
            api_version: "1.0.0".to_string(),
            body_version: "1.0.0".to_string(),
        }),
    ]
    .into_iter();
    let mut asked = 0;
    let outcome = sidecar::probe_until_answered(|| {
        asked += 1;
        answers.next().expect("an answer")
    });
    assert!(matches!(outcome, ProbeOutcome::Probe(_)));
    assert_eq!(asked, 3);

    let mut asked = 0;
    let outcome = sidecar::probe_until_answered(|| {
        asked += 1;
        ProbeOutcome::Unanswered
    });
    assert_eq!((outcome, asked), (ProbeOutcome::Unanswered, 3));

    let mut asked = 0;
    let outcome = sidecar::probe_until_answered(|| {
        asked += 1;
        ProbeOutcome::NotRunning
    });
    assert_eq!((outcome, asked), (ProbeOutcome::NotRunning, 1));
    assert_eq!(
        ContractError::Unanswered { port: PORT }.kind(),
        "unanswered"
    );
}
