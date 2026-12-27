//! W-1's pins — the service posture's laws, hermetic by construction: every
//! pin drives `install_with_paths` / `uninstall_with_paths` with temp
//! directories, a canned probe, a canned wait, a canned token and a
//! RECORDED launchctl runner. No pin touches this machine's launchd, the
//! login keychain, or port 8765.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::search_model::hub_in;
use crate::search_model_pins::{FILES, on_disk};
use crate::service::{
    APP_BUNDLE_ID, APP_NAME, EnvReload, InstallDecision, InstallDto, LaunchctlResult, POSTURE_FILE,
    PlistRepair, Posture, SERVICE_LABEL, ServiceError, ServicePaths, Started, decide_install,
    enumerate_residue, install_with_paths, kickstart_service, lifecycle_turn, listed_pid,
    listed_status, plist_xml, port_listener, reload_service_env, remove_service_data,
    repair_service_plist, run_launchctl, save_posture, service_command_spec,
    service_command_spec_with_rerank, sole_pid, stops_the_agent, uninstall_with_paths, unreloaded,
};
use crate::sidecar::{
    self, AUTH_FILE, ContractError, KernelState, LOG_FILE, Probe, ProbeOutcome, WaitOutcome,
};

// ── the harness ────────────────────────────────────────────────────────────

fn temp_root(name: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "service-pins-{}-{}-{name}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("temp root");
    dir
}

/// The paths a pin drives: every location under a fresh temp root, so the
/// machine's real LaunchAgents, data roots and keychain are unreachable.
fn pin_paths(root: &Path) -> ServicePaths {
    let home = root.join("home");
    if root.is_dir() {
        on_disk(&hub_in(&home), &FILES);
    }
    ServicePaths {
        service_root: root.join("service"),
        launch_agents_dir: home.join("Library/LaunchAgents"),
        config_dir: root.join("config"),
        sidecar: root.join("StewardMem.app/Contents/MacOS/brain-server"),
        resource_dir: root.join("resources"),
        vouch: crate::signature::kernel,
    }
}

/// The consent marker, as the wizard's gate writes it (presence IS consent).
fn grant_consent(config_dir: &Path) {
    fs::create_dir_all(config_dir).expect("config dir");
    fs::write(
        config_dir.join("consent-v1.json"),
        b"{\"granted\":true,\"version\":1}\n",
    )
    .expect("consent marker");
}

/// A well-formed sealed provenance (the version gate reads it BEFORE any
/// write, so every happy-path pin needs one).
fn seal_provenance(resource_dir: &Path, x_api_version: &str) {
    let dir = resource_dir.join("binaries");
    fs::create_dir_all(&dir).expect("resource dir");
    fs::write(
        dir.join("SIDECAR_PROVENANCE.json"),
        format!("{{\"kernel_version\":\"1.2.3\",\"x_api_version\":\"{x_api_version}\"}}\n"),
    )
    .expect("provenance");
}

/// A launchctl runner that RECORDS every call and answers per verb: the
/// `print` probe (the idempotency check) answers `print_ok`; bootstrap and
/// bootout answer `ok`. The pins assert on the recorded argv — the only
/// thing the real edge is allowed to vary is the outcome, and these pins
/// pin the argv.
#[derive(Debug)]
struct Recorder {
    calls: Vec<Vec<String>>,
    ok: bool,
    print_ok: bool,
    agent: Option<u32>,
}

impl Recorder {
    fn always_ok() -> Self {
        Self {
            calls: Vec::new(),
            ok: true,
            print_ok: false,
            agent: None,
        }
    }

    fn serving() -> Self {
        Self {
            agent: Some(AGENT_PID),
            ..Self::always_ok()
        }
    }

    fn run(&mut self, args: &[String]) -> Result<LaunchctlResult, String> {
        self.calls.push(args.to_vec());
        let ok = if args.first().map(String::as_str) == Some("print") {
            self.print_ok
        } else {
            self.ok
        };
        let stdout = match (args.first().map(String::as_str), self.agent) {
            (Some("list"), Some(pid)) if ok => {
                format!("PID\tStatus\tLabel\n{pid}\t0\t{SERVICE_LABEL}\n")
            }
            _ => String::new(),
        };
        Ok(LaunchctlResult {
            ok,
            stdout,
            stderr: String::new(),
        })
    }
}

const UID: u32 = 501;
const AGENT_PID: u32 = 4_242;
const TOKEN: &str = "pin-token-not-a-secret";

// ── the plist shape ────────────────────────────────────────────────────────

/// The plist's EnvironmentVariables is the spawn allowlist VERBATIM — one
/// allowlist implementation, two consumers (the spawned child and the
/// launchd agent). Drift here would give the service kernel a different
/// contract from the app's own child.
#[test]
fn plist_env_is_the_spawn_allowlist_verbatim() {
    let root = temp_root("env-parity");
    let paths = pin_paths(&root);
    let spec = service_command_spec(&paths.sidecar, &paths.service_root);
    let xml = plist_xml(SERVICE_LABEL, &paths.sidecar, &spec.env, &paths.log_path());

    // The TWELVE documented keys, each with the value command_spec derives.
    let expected: Vec<(&str, String)> = vec![
        ("AUTH_TOKEN_FILE", paths.auth_file().display().to_string()),
        ("BIND_HOST", sidecar::BIND.to_string()),
        ("BIND_PORT", sidecar::PORT.to_string()),
        ("BRAIN_DATA_ROOT", paths.service_root.display().to_string()),
        (
            "BRAIN_DB_PATH",
            paths.service_root.join("brain.db").display().to_string(),
        ),
        ("BRAIN_REQUIRE_AUTH", "1".to_string()),
        ("RUST_LOG", "warn".to_string()),
        ("CORS_ORIGINS", sidecar::SPAWNED_CORS_ORIGINS.to_string()),
        ("BRAIN_CAPACITY_TARGET", "desktop".to_string()),
        (
            "BRAIN_PROOF_KEY_FILE",
            paths.service_root.join("proof-key").display().to_string(),
        ),
        (
            "BRAIN_UMP_KEY_DIR",
            paths.service_root.join("ump").display().to_string(),
        ),
        ("BRAIN_EDITION", crate::channel().to_string()),
    ];
    assert_eq!(spec.env.len(), 12, "the allowlist is twelve keys");
    for (name, value) in expected {
        let pair = format!("<key>{name}</key>\n        <string>{value}</string>");
        assert!(
            xml.contains(&pair),
            "the plist must carry {name} with the allowlist's value"
        );
    }
    fs::remove_dir_all(&root).ok();
}

/// The plist's mechanical shape: the label, the CURRENT sidecar path, the
/// KeepAlive/RunAtLoad the W-0.1 drill measured launchd honoring, the log
/// inside the service root — and no secret anywhere in the file.
#[test]
fn plist_shape_laws_hold() {
    let root = temp_root("plist-shape");
    let paths = pin_paths(&root);
    let spec = service_command_spec(&paths.sidecar, &paths.service_root);
    let xml = plist_xml(SERVICE_LABEL, &paths.sidecar, &spec.env, &paths.log_path());

    assert!(xml.contains(&format!(
        "<key>Label</key>\n    <string>{SERVICE_LABEL}</string>"
    )));
    assert!(xml.contains(&format!("<string>{}</string>", paths.sidecar.display())));
    assert!(xml.contains("<key>KeepAlive</key>\n    <true/>"));
    assert!(xml.contains("<key>RunAtLoad</key>\n    <true/>"));
    assert!(xml.contains(&format!(
        "<key>StandardOutPath</key>\n    <string>{}</string>",
        paths.log_path().display()
    )));
    assert!(xml.contains(&format!(
        "<key>StandardErrorPath</key>\n    <string>{}</string>",
        paths.log_path().display()
    )));
    assert!(xml.starts_with("<?xml"));
    assert!(xml.trim_end().ends_with("</plist>"));
    // No secret rides the file: the token travels by REFERENCE only.
    assert!(!xml.contains(TOKEN), "no token material in the plist");
    fs::remove_dir_all(&root).ok();
}

#[test]
fn the_plist_names_its_app_and_no_other() {
    let root = temp_root("plist-app");
    let paths = pin_paths(&root);
    let spec = service_command_spec(&paths.sidecar, &paths.service_root);
    let xml = plist_xml(SERVICE_LABEL, &paths.sidecar, &spec.env, &paths.log_path());
    assert_eq!(
        xml.matches("<key>AssociatedBundleIdentifiers</key>")
            .count(),
        1
    );
    let named = xml
        .split("<key>AssociatedBundleIdentifiers</key>")
        .nth(1)
        .and_then(|rest| rest.split("</array>").next())
        .unwrap_or_default();
    assert_eq!(
        named,
        "\n    <array>\n        <string>com.stewardmem.shell</string>\n    "
    );
    let conf: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json");
    assert_eq!(conf["identifier"], APP_BUNDLE_ID);
    assert_eq!(APP_BUNDLE_ID, APP_IDENTIFIER);
    fs::remove_dir_all(&root).ok();
}

/// Paths carry XML metacharacters; a plist that interpolates them unescaped
/// is a launchd syntax error waiting for the first user whose home has an
/// ampersand in it.
#[test]
fn plist_escapes_xml_metacharacters() {
    let root = temp_root("plist-escape");
    let tricky = root.join("a&b<c>d\"e");
    let spec = service_command_spec(&tricky.join("brain-server"), &tricky);
    let xml = plist_xml(
        SERVICE_LABEL,
        &tricky.join("brain-server"),
        &spec.env,
        &tricky.join(LOG_FILE),
    );
    assert!(xml.contains("a&amp;b&lt;c&gt;d&quot;e"));
    fs::remove_dir_all(&root).ok();
}

// ── the collision law (the source-scan pin) ────────────────────────────────

/// The install core's source contains NO other service's label — not in a
/// write path, not in a comment, NOWHERE. The constant exists so no caller
/// ever has to name it, and this pin is what keeps it that way.
#[test]
fn the_install_core_never_names_the_operators_service() {
    let source = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/service.rs"));
    assert!(
        !source.contains("com.brain.server"),
        "the install core must never name another service's identity"
    );
    // And the only label it DOES name is the module's own constant.
    assert!(source.contains("com.stewardmem.shell.service"));
}

// ── the port decision ──────────────────────────────────────────────────────

/// Any listener that is not this app's own child refuses posture B — the
/// probe's every non-free outcome, tabled. The holder is NAMED (what the
/// probe found), never guessed at, and posture C is the offered answer.
#[test]
fn install_refuses_every_held_port_that_is_not_our_child() {
    let matching = ProbeOutcome::Probe(Probe {
        api_version: "1.0.0".to_string(),
        body_version: "1.0.0".to_string(),
    });
    let inconsistent = ProbeOutcome::Inconsistent {
        header: "1.0.0".to_string(),
        body: "9.9.9".to_string(),
    };
    for outcome in [
        matching,
        inconsistent,
        ProbeOutcome::Foreign,
        ProbeOutcome::Unanswered,
    ] {
        let decision = decide_install(&outcome, false);
        let InstallDecision::Refuse(ServiceError::PortHeld { holder }) = decision else {
            panic!("a held port must refuse: {outcome:?}");
        };
        assert!(
            holder.contains("not started by this app") || holder.contains("listener"),
            "the holder is named by what the probe found: {holder}"
        );
    }
    // A free port proceeds.
    assert_eq!(
        decide_install(&ProbeOutcome::NotRunning, false),
        InstallDecision::Proceed
    );
    // Our OWN child holding the port is stopped, not refused: that is the
    // A→B transition's first named fact.
    let matching = ProbeOutcome::Probe(Probe {
        api_version: "1.0.0".to_string(),
        body_version: "1.0.0".to_string(),
    });
    assert_eq!(
        decide_install(&matching, true),
        InstallDecision::StopOurChild
    );
    assert_eq!(
        decide_install(&ProbeOutcome::NotRunning, true),
        InstallDecision::StopOurChild,
        "a live child that has not bound its port yet would bind first"
    );
}

/// The app's own child, alive but not yet listening, is stopped before the
/// service is started: otherwise it binds first and the install reports the
/// child's answer as the service's.
#[test]
fn an_install_stops_our_live_child_even_before_it_listens() {
    let root = temp_root("install-loading-child");
    let paths = pin_paths(&root);
    grant_consent(&paths.config_dir);
    seal_provenance(&paths.resource_dir, "1.0.0");
    let child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .spawn()
        .expect("sleep");
    let state = KernelState::default();
    *state.child.lock().expect("child") = Some(child);
    let mut probe = || ProbeOutcome::NotRunning;
    let mut wait = |_expected: &str| WaitOutcome::Ready {
        version: "1.0.0".to_string(),
    };
    let mut token = || Ok(TOKEN.to_string());
    let mut recorder = Recorder::serving();
    let dto = install_with_paths(
        &paths,
        &state,
        true,
        &mut probe,
        &mut || Some(AGENT_PID),
        &mut wait,
        &mut token,
        &mut |args: &[String]| recorder.run(args),
        UID,
    );
    let held = state.child.lock().expect("child").take();
    let alive = held.is_some();
    if let Some(mut child) = held {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert!(dto.stopped_app_kernel, "dto: {dto:?}");
    assert!(!alive, "the child is stopped before the service starts");
    assert_eq!(dto.outcome, "installed", "dto: {dto:?}");
}

// ── the install order ──────────────────────────────────────────────────────

/// Consent before storage: no marker, no service root, no plist, no
/// launchctl call — the wizard's gate runs first and stays first.
#[test]
fn install_refuses_before_storage_without_consent() {
    let root = temp_root("no-consent");
    let paths = pin_paths(&root);
    seal_provenance(&paths.resource_dir, "1.0.0");
    let state = KernelState::default();
    let mut probe = || ProbeOutcome::NotRunning;
    let mut wait = |_expected: &str| WaitOutcome::Ready {
        version: "1.0.0".to_string(),
    };
    let mut token = || Ok(TOKEN.to_string());
    let mut recorder = Recorder::always_ok();
    let dto = install_with_paths(
        &paths,
        &state,
        false,
        &mut probe,
        &mut || None,
        &mut wait,
        &mut token,
        &mut |args: &[String]| recorder.run(args),
        UID,
    );
    assert_eq!(dto.kind.as_deref(), Some("consentRefused"));
    assert!(!paths.service_root.exists(), "no root before consent");
    assert!(!paths.plist_path().exists(), "no plist before consent");
    assert!(
        recorder.calls.is_empty(),
        "launchd is never touched before consent"
    );
    fs::remove_dir_all(&root).ok();
}

/// The happy path, in order: root 0700, auth file 0600, plist 0644 under
/// the user's LaunchAgents, ONE bootstrap call with the exact argv, and
/// the served version in the outcome. The A→B child stop rides the DTO.
#[test]
fn install_creates_the_mode_laws_and_bootstraps_our_label_only() {
    let root = temp_root("install-happy");
    let paths = pin_paths(&root);
    grant_consent(&paths.config_dir);
    seal_provenance(&paths.resource_dir, "1.0.0");
    let state = KernelState::default();
    let mut probe = || ProbeOutcome::NotRunning;
    let mut wait = |_expected: &str| WaitOutcome::Ready {
        version: "1.2.3".to_string(),
    };
    let mut token = || Ok(TOKEN.to_string());
    let mut recorder = Recorder::serving();
    let dto = install_with_paths(
        &paths,
        &state,
        true,
        &mut probe,
        &mut || Some(AGENT_PID),
        &mut wait,
        &mut token,
        &mut |args: &[String]| recorder.run(args),
        UID,
    );
    assert_eq!(dto.outcome, "installed", "dto: {dto:?}");
    assert_eq!(dto.expected.as_deref(), Some("1.2.3"));
    assert_eq!(dto.service_label.as_deref(), Some(SERVICE_LABEL));

    // The mode laws inside the service root.
    let root_mode = fs::metadata(&paths.service_root)
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(root_mode & 0o777, 0o700, "the service root is 0700");
    let auth_mode = fs::metadata(paths.auth_file())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(auth_mode & 0o777, 0o600, "the auth file is 0600");
    let plist_mode = fs::metadata(paths.plist_path())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(
        plist_mode & 0o777,
        0o644,
        "the plist follows LaunchAgents convention"
    );

    // THREE launchctl calls: the print probe (idempotency), bootstrap with
    // the gui domain and OUR plist, then the list that names the agent
    // answering on the port.
    assert_eq!(
        recorder.calls.len(),
        3,
        "print + bootstrap + list: {recorder:?}"
    );
    assert_eq!(recorder.calls[2], vec!["list".to_string()]);
    assert_eq!(recorder.calls[0][0], "print");
    assert_eq!(
        recorder.calls[1],
        vec![
            "bootstrap".to_string(),
            format!("gui/{UID}"),
            paths.plist_path().display().to_string(),
        ]
    );
    fs::remove_dir_all(&root).ok();
}

/// The version gate is the belt: the served version against the sealed
/// provenance, BOTH versions named, and the failed agent booted out — a
/// half-install never flaps.
#[test]
fn version_mismatch_names_both_versions_and_boots_the_agent_out() {
    let root = temp_root("version-mismatch");
    let paths = pin_paths(&root);
    grant_consent(&paths.config_dir);
    seal_provenance(&paths.resource_dir, "1.2.3");
    let state = KernelState::default();
    let mut probe = || ProbeOutcome::NotRunning;
    let mut wait = |_expected: &str| {
        WaitOutcome::Refused(ContractError::VersionMismatch {
            expected: "1.2.3".to_string(),
            observed: "9.9.9".to_string(),
        })
    };
    let mut token = || Ok(TOKEN.to_string());
    let mut recorder = Recorder::always_ok();
    let dto = install_with_paths(
        &paths,
        &state,
        true,
        &mut probe,
        &mut || None,
        &mut wait,
        &mut token,
        &mut |args: &[String]| recorder.run(args),
        UID,
    );
    assert_eq!(dto.kind.as_deref(), Some("versionMismatch"));
    assert_eq!(dto.expected.as_deref(), Some("1.2.3"));
    assert_eq!(dto.observed.as_deref(), Some("9.9.9"));
    // The bootout: OUR label only, after the print + bootstrap.
    assert_eq!(recorder.calls.len(), 3);
    assert_eq!(recorder.calls[2][0], "bootout");
    assert_eq!(recorder.calls[2][1], format!("gui/{UID}/{SERVICE_LABEL}"));
    fs::remove_dir_all(&root).ok();
}

/// A service that never answers is refused and booted out — the machine is
/// never left with a launchd agent flapping on a program that cannot run.
#[test]
fn a_silent_service_is_refused_and_booted_out() {
    let root = temp_root("silent-service");
    let paths = pin_paths(&root);
    grant_consent(&paths.config_dir);
    seal_provenance(&paths.resource_dir, "1.0.0");
    let state = KernelState::default();
    let mut probe = || ProbeOutcome::NotRunning;
    let mut wait = |_expected: &str| WaitOutcome::Timeout {
        waited_ms: 1234,
        last: "no response".to_string(),
    };
    let mut token = || Ok(TOKEN.to_string());
    let mut recorder = Recorder::always_ok();
    let dto = install_with_paths(
        &paths,
        &state,
        true,
        &mut probe,
        &mut || None,
        &mut wait,
        &mut token,
        &mut |args: &[String]| recorder.run(args),
        UID,
    );
    assert_eq!(dto.kind.as_deref(), Some("serviceDidNotAnswer"));
    let verbs: Vec<&str> = recorder.calls.iter().map(|call| call[0].as_str()).collect();
    assert_eq!(
        verbs,
        ["print", "bootstrap", "list", "bootout"],
        "launchd lists no running agent, so the silent install is booted out"
    );
    fs::remove_dir_all(&root).ok();
}

/// An agent launchd lists without a pid has exited: the install that started
/// it is refused and boots it out, the same as a version mismatch.
#[test]
fn an_install_whose_agent_exited_is_refused_and_booted_out() {
    let root = temp_root("exited-service");
    let paths = pin_paths(&root);
    grant_consent(&paths.config_dir);
    seal_provenance(&paths.resource_dir, "1.0.0");
    let state = KernelState::default();
    let mut calls: Vec<Vec<String>> = Vec::new();
    let dto = install_with_paths(
        &paths,
        &state,
        true,
        &mut || ProbeOutcome::NotRunning,
        &mut || None,
        &mut |_expected: &str| WaitOutcome::Timeout {
            waited_ms: 60_000,
            last: "no response".to_string(),
        },
        &mut || Ok(TOKEN.to_string()),
        &mut |args: &[String]| {
            calls.push(args.to_vec());
            let verb = args[0].as_str();
            Ok(LaunchctlResult {
                ok: verb != "print",
                stdout: if verb == "list" {
                    format!("PID\tStatus\tLabel\n-\t78\t{SERVICE_LABEL}\n")
                } else {
                    String::new()
                },
                stderr: String::new(),
            })
        },
        UID,
    );
    assert_eq!(dto.outcome, "refused", "{dto:?}");
    assert_eq!(dto.kind.as_deref(), Some("serviceDidNotAnswer"));
    let verbs: Vec<&str> = calls.iter().map(|call| call[0].as_str()).collect();
    assert_eq!(verbs, ["print", "bootstrap", "list", "bootout"]);
    fs::remove_dir_all(&root).ok();
}

/// An install whose agent is still loading when the bound runs out is
/// starting: never a failure, and the agent is never booted out.
#[test]
fn an_install_whose_agent_is_still_loading_is_starting_and_stays_loaded() {
    use std::sync::Mutex;
    let root = temp_root("install-still-loading");
    let paths = pin_paths(&root);
    grant_consent(&paths.config_dir);
    seal_provenance(&paths.resource_dir, "1.0.0");
    let launchd = Mutex::new(FakeLaunchd::unloaded());
    let state = KernelState::default();
    let dto = install_with_paths(
        &paths,
        &state,
        true,
        &mut || ProbeOutcome::NotRunning,
        &mut || None,
        &mut |_expected: &str| WaitOutcome::Timeout {
            waited_ms: 60_000,
            last: "no response".to_string(),
        },
        &mut || Ok(TOKEN.to_string()),
        &mut |args: &[String]| Ok(launchd.lock().expect("launchd").answer("install", args)),
        UID,
    );
    assert_eq!(dto.outcome, "starting", "{dto:?}");
    assert_eq!((dto.kind, dto.error), (None, None));
    assert_eq!(dto.expected.as_deref(), Some("1.0.0"));
    assert_eq!(
        dto.plist_path.as_deref(),
        Some(paths.plist_path().display().to_string().as_str())
    );
    let launchd = launchd.into_inner().expect("launchd");
    let verbs: Vec<&str> = launchd
        .calls
        .iter()
        .map(|(_, call)| call[0].as_str())
        .collect();
    assert_eq!(verbs, ["print", "bootstrap", "list"]);
    assert!(launchd.loaded, "a loading agent must stay loaded");
    fs::remove_dir_all(&root).ok();
}

// ── uninstall + residue ────────────────────────────────────────────────────

/// Uninstall removes OURS (the agent, the plist), OFFERS the data with its
/// exact path, and never touches a sibling in LaunchAgents.
#[test]
fn uninstall_removes_only_ours_and_offers_the_data() {
    let root = temp_root("uninstall-ours");
    let paths = pin_paths(&root);
    fs::create_dir_all(&paths.launch_agents_dir).expect("launch agents");
    fs::create_dir_all(&paths.service_root).expect("service root");
    fs::write(paths.plist_path(), b"<plist/>").expect("plist");
    fs::write(paths.service_root.join(AUTH_FILE), b"token\n").expect("auth file");
    let decoy = paths.launch_agents_dir.join("com.other.service.plist");
    fs::write(&decoy, b"<plist/>").expect("decoy");

    let mut recorder = Recorder::always_ok();
    let dto = uninstall_with_paths(&paths, &mut |args: &[String]| recorder.run(args), UID);
    assert_eq!(dto.outcome, "uninstalled", "dto: {dto:?}");
    assert!(
        dto.removed
            .iter()
            .any(|p| p == &paths.plist_path().display().to_string()),
        "the plist is named as removed"
    );
    assert!(
        dto.removed.iter().any(|p| p.contains(SERVICE_LABEL)),
        "the agent is named as removed"
    );
    assert_eq!(
        dto.offered,
        vec![paths.service_root.display().to_string()],
        "the data root is OFFERED with its exact path"
    );
    assert!(!paths.plist_path().exists(), "our plist is gone");
    assert!(decoy.exists(), "a sibling plist is NEVER touched");
    assert!(
        paths.service_root.exists() && paths.service_root.join(AUTH_FILE).exists(),
        "the data is offered, not silently deleted"
    );
    // The bootout named OUR label and nothing else.
    assert_eq!(recorder.calls.len(), 1);
    assert_eq!(
        recorder.calls[0],
        vec!["bootout".to_string(), format!("gui/{UID}/{SERVICE_LABEL}")]
    );
    fs::remove_dir_all(&root).ok();
}

/// Uninstalling a ghost (nothing installed) is a named no-op, not an error.
#[test]
fn uninstalling_a_ghost_is_a_named_no_op() {
    let root = temp_root("uninstall-ghost");
    let paths = pin_paths(&root);
    fs::create_dir_all(&paths.launch_agents_dir).expect("launch agents");
    let mut recorder = Recorder {
        calls: Vec::new(),
        ok: false,
        print_ok: false,
        agent: None,
    };
    let dto = uninstall_with_paths(&paths, &mut |args: &[String]| recorder.run(args), UID);
    assert_eq!(dto.outcome, "notInstalled");
    assert!(dto.removed.is_empty());
    fs::remove_dir_all(&root).ok();
}

/// The offered data removal is a named act on EXACTLY the service root —
/// a path that is not the service root is refused by shape.
#[test]
fn remove_service_data_is_bound_to_the_service_root() {
    let root = temp_root("remove-data");
    let paths = pin_paths(&root);
    fs::create_dir_all(&paths.service_root).expect("service root");
    fs::write(paths.service_root.join(AUTH_FILE), b"token\n").expect("auth file");

    assert!(remove_service_data(&paths.service_root).is_ok());
    assert!(!paths.service_root.exists(), "the offered removal removes");

    let elsewhere = root.join("elsewhere");
    fs::create_dir_all(&elsewhere).expect("elsewhere");
    let refused = remove_service_data(&elsewhere);
    assert!(
        matches!(refused, Err(ServiceError::Filesystem { .. })),
        "a path that is not the service root is refused by shape"
    );
    assert!(elsewhere.exists(), "the refused path was not touched");
    fs::remove_dir_all(&root).ok();
}

/// The residue enumeration is EXACTLY the fixed set: the plist and the
/// service root. No scan, no discovery — nothing that could ever name
/// another service's paths.
#[test]
fn residue_enumeration_is_the_fixed_set() {
    let root = temp_root("residue");
    let paths = pin_paths(&root);
    fs::create_dir_all(&paths.launch_agents_dir).expect("launch agents");
    assert!(enumerate_residue(&paths).is_empty(), "nothing installed");
    fs::write(paths.plist_path(), b"<plist/>").expect("plist");
    assert_eq!(
        enumerate_residue(&paths),
        vec![paths.plist_path().display().to_string()]
    );
    fs::create_dir_all(&paths.service_root).expect("service root");
    assert_eq!(
        enumerate_residue(&paths),
        vec![
            paths.plist_path().display().to_string(),
            paths.service_root.display().to_string(),
        ]
    );
    fs::remove_dir_all(&root).ok();
}

// ── the posture marker ─────────────────────────────────────────────────────

#[test]
fn the_posture_report_says_what_is_installed_beside_what_was_chosen() {
    let root = temp_root("posture-report");
    let paths = pin_paths(&root);
    let told = || serde_json::to_value(crate::service::report_posture(&paths)).expect("json");
    assert_eq!(
        told(),
        serde_json::json!({"posture": "app", "url": null, "chosen": false, "installed": false})
    );

    fs::create_dir_all(&paths.launch_agents_dir).expect("agents dir");
    fs::write(paths.plist_path(), "<plist/>").expect("our plist");
    save_posture(&paths.config_dir, &crate::service::Posture::AppManaged).expect("save app");
    assert_eq!(
        told(),
        serde_json::json!({"posture": "app", "url": null, "chosen": true, "installed": true})
    );

    fs::remove_file(paths.plist_path()).expect("the plist goes");
    save_posture(
        &paths.config_dir,
        &crate::service::Posture::BackgroundService,
    )
    .expect("save service");
    assert_eq!(told()["posture"], "service");
    assert_eq!(told()["installed"], false);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn every_refusal_has_a_code_the_page_turns_into_a_sentence() {
    let page = include_str!("../../src/lib/shell/service-refusal.ts");
    let named = |code: &str| page.contains(&format!("\n\t{code}: m['"));
    let text = || "in English".to_string();
    for error in [
        ServiceError::ConsentRefused,
        ServiceError::VersionMismatch {
            expected: text(),
            observed: text(),
        },
        ServiceError::ServiceDidNotAnswer {
            waited_ms: 0,
            last: text(),
        },
        ServiceError::Launchctl {
            verb: text(),
            stderr: text(),
        },
        ServiceError::Filesystem {
            path: text(),
            reason: text(),
        },
        ServiceError::Provenance {
            path: text(),
            reason: text(),
        },
        ServiceError::TokenUnavailable,
        ServiceError::AgentStillRunning,
        ServiceError::ForeignProgram { path: text() },
    ] {
        assert!(named(error.kind()), "{}", error.kind());
    }
    for (outcome, code) in [
        (
            ProbeOutcome::Probe(Probe {
                api_version: "1.0.0".to_string(),
                body_version: "1.0.0".to_string(),
            }),
            "kernel",
        ),
        (
            ProbeOutcome::Inconsistent {
                header: "1.0.0".to_string(),
                body: "9.9.9".to_string(),
            },
            "kernel",
        ),
        (ProbeOutcome::Foreign, "foreign"),
        (ProbeOutcome::Unanswered, "unanswered"),
    ] {
        let InstallDecision::Refuse(error) = decide_install(&outcome, false) else {
            panic!("a held port must refuse: {outcome:?}");
        };
        let told = serde_json::to_value(crate::service::InstallDto::refused(error)).expect("json");
        assert_eq!(told["holderKind"], code, "{outcome:?}");
        assert!(named(code), "{code}");
    }
}

/// The posture marker: defaults to AppManaged when absent, round-trips,
/// rides 0600 outside the data root, and the external posture carries a URL
/// and has NOWHERE to put a token (the enum has no token field — structural).
#[test]
fn posture_marker_laws_hold() {
    let root = temp_root("posture");
    let config = root.join("config");

    // Absent is the default posture — the app is fully usable without
    // answering anything.
    let dto = crate::service::load_posture(&config);
    assert_eq!(dto.posture, "app");
    assert!(!config.exists(), "reading the posture creates nothing");

    save_posture(&config, &crate::service::Posture::BackgroundService).expect("save service");
    let dto = crate::service::load_posture(&config);
    assert_eq!(dto.posture, "service");

    let url = "https://kernel.example.com:8765";
    save_posture(
        &config,
        &crate::service::Posture::external(url).expect("valid url"),
    )
    .expect("save external");
    let dto = crate::service::load_posture(&config);
    assert_eq!(dto.posture, "external");
    assert_eq!(dto.url.as_deref(), Some(url));

    // 0600, and the temp file never survives.
    let mode = fs::metadata(config.join(POSTURE_FILE))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "the posture marker is 0600");
    assert!(!config.join(format!(".{POSTURE_FILE}.tmp")).exists());

    // Garbage URLs are refused, never stored.
    assert!(crate::service::Posture::external("not a url").is_err());
    assert!(crate::service::Posture::external("ftp://host").is_err());
    assert!(crate::service::Posture::external("https://").is_err());
    let long = format!("https://{}", "a".repeat(3000));
    assert!(crate::service::Posture::external(&long).is_err());

    // An unknown posture name is refused at parse.
    assert!(crate::service::Posture::parse("daemon", None).is_err());
    fs::remove_dir_all(&root).ok();
}

/// Re-installing over an ALREADY-bootstrapped agent whose plist is already
/// the one this app writes is named as such: the file is left alone, no
/// second bootstrap is attempted and no refusal is invented.
#[test]
fn reinstall_over_a_live_agent_is_already_installed() {
    use std::os::unix::fs::MetadataExt;
    let root = temp_root("already-installed");
    let paths = pin_paths(&root);
    grant_consent(&paths.config_dir);
    seal_provenance(&paths.resource_dir, "1.0.0");
    install_current_plist(&paths);
    let inode = fs::metadata(paths.plist_path()).expect("plist").ino();
    let state = KernelState::default();
    let mut probe = || ProbeOutcome::NotRunning;
    let mut wait = |_expected: &str| WaitOutcome::Ready {
        version: "1.0.0".to_string(),
    };
    let mut token = || Ok(TOKEN.to_string());
    let mut recorder = Recorder {
        calls: Vec::new(),
        ok: true,
        print_ok: true,
        agent: Some(AGENT_PID),
    };
    let dto = install_with_paths(
        &paths,
        &state,
        true,
        &mut probe,
        &mut || Some(AGENT_PID),
        &mut wait,
        &mut token,
        &mut |args: &[String]| recorder.run(args),
        UID,
    );
    assert_eq!(dto.outcome, "alreadyInstalled", "dto: {dto:?}");
    // The identical plist was not rewritten, and the launchctl calls were
    // the print probe and the list that names the agent: never a second
    // bootstrap.
    assert_eq!(
        fs::metadata(paths.plist_path()).expect("plist").ino(),
        inode,
        "an identical plist is left alone"
    );
    assert_eq!(recorder.calls.len(), 2);
    assert_eq!(recorder.calls[0][0], "print");
    assert_eq!(recorder.calls[1], vec!["list".to_string()]);
    fs::remove_dir_all(&root).ok();
}

// ── silence keepers (compile-shape witnesses) ──────────────────────────────

/// The DTO surfaces used above are the ONLY surfaces: a compile-time witness
/// that the named-outcome law holds shape (InstallDto carries the stop fact
/// beside every outcome).
#[test]
fn install_dto_names_the_child_stop_fact() {
    let dto = InstallDto::refused(ServiceError::ConsentRefused);
    assert!(!dto.stopped_app_kernel);
    assert_eq!(dto.outcome, "refused");
}

// ── the machine witness (W-5) ──────────────────────────────────────────────
//
// The pins above are hermetic: temp dirs, canned edges. This witness is the
// OTHER half — the REAL edges on a REAL machine, run explicitly, leg by leg,
// with the operator's say-so at each gate. It proves what the pins cannot:
// launchd actually bootstraps OUR label, the sealed sidecar actually serves
// the port, and the operator's `com.brain.server` is byte-identical before,
// between and after every act — the collision receipt bookending the whole
// witness.
//
// The legs (the operator's windows, EXECUTION_PROMPT_TOOLS_DISTRIBUTION §0.4):
//
//   WITNESS_LEG=1  receipts + the collision leg. No operator act. With 8765
//                  held by the operator's kernel, the REAL install edge
//                  refuses PortHeld { holder }, names the holder, and writes
//                  NOTHING (no plist, no root, no launchctl call).
//   — operator: `launchctl bootout gui/<uid>/com.brain.server` —
//   WITNESS_LEG=2  the happy path. REQUIRES 8765 free (the operator's
//                  bootout IS the gate; a held port refuses leg 2 by name).
//                  The REAL install → Installed, the belt (served == seal),
//                  the mode laws, the attach receipt, then the switch B→A:
//                  the REAL uninstall, the offered data root, the offered
//                  removal — the machine left as found.
//   — operator: `launchctl bootstrap gui/<uid> ~/Library/LaunchAgents/com.brain.server.plist` —
//   WITNESS_LEG=3  the restore receipt: the operator's plist byte-identical,
//                  8765 held again by their kernel, OUR label gone
//                  everywhere.
//
// Consent: passed `true` explicitly — the witness runs BY the operator's
// hand (the consent-before-storage LAW is pinned hermetically above; what
// this witness adds is the machine). Every location below is in the named
// write-set: OUR plist in the user's LaunchAgents, OUR service root under
// the app's own data dir, the witness's seal record in a scratch dir. The
// operator's label is READ (the hash, `launchctl list`) and never written.

/// The recorded collision receipt baseline for the operator's plist —
/// measured 2026-10-31 before any witness act (the round's STATE; the W-0
/// evidence carried the same bytes). The witness refuses to run beside any
/// OTHER com.brain.server.
const OPERATOR_PLIST_BASELINE: &str =
    "9ff0064c368ece5d4bec78168f2f2708877db9f764b6d0849cd3cb8709913cf0";
const OPERATOR_LABEL: &str = "com.brain.server";
/// The app's own identifier (tauri.conf.json) — the app_data_dir the real
/// install resolves through `service_paths` on an AppHandle.
const APP_IDENTIFIER: &str = "com.stewardmem.shell";

/// `shasum -a 256` exec'd directly (argv only, no shell — the same source
/// the §0.4 receipt names).
fn shasum(path: &Path) -> Result<String, String> {
    let output = std::process::Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(path)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string())
}

/// `git -C <root> …`, exec'd directly. The seal record's truth fields.
fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new("/usr/bin/git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// The machine's uid, the same source `service::uid` execs.
fn machine_uid() -> Result<u32, String> {
    let output = std::process::Command::new("/usr/bin/id")
        .arg("-u")
        .output()
        .map_err(|error| error.to_string())?;
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<u32>()
        .map_err(|_| "the uid was not a number".to_string())
}

fn launchctl_list() -> Result<String, String> {
    let output = std::process::Command::new("/bin/launchctl")
        .arg("list")
        .output()
        .map_err(|error| error.to_string())?;
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// The `launchctl list` line for one label: `PID\tStatus\tLabel`.
fn list_line(list: &str, label: &str) -> Option<String> {
    list.lines()
        .find(|line| line.split_whitespace().nth(2) == Some(label))
        .map(str::to_string)
}

/// The kernel's Cargo version — the sealer's source, read the sealer's way.
fn cargo_kernel_version(root: &Path) -> Result<String, String> {
    let text = fs::read_to_string(root.join("Cargo.toml")).map_err(|e| e.to_string())?;
    let mut in_package = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[package]";
            continue;
        }
        if in_package && let Some(rest) = trimmed.strip_prefix("version = \"") {
            let end = rest.find('"').ok_or("unterminated version")?;
            return Ok(rest[..end].to_string());
        }
    }
    Err("Cargo.toml [package] has no version".to_string())
}

/// The wire's x-api-version — the sealer's second source, read the same way.
fn openapi_x_api_version(root: &Path) -> Result<String, String> {
    let text = fs::read_to_string(root.join("openapi.yaml")).map_err(|e| e.to_string())?;
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("x-api-version: \"") {
            let end = rest.find('"').ok_or("unterminated x-api-version")?;
            return Ok(rest[..end].to_string());
        }
    }
    Err("openapi.yaml has no x-api-version".to_string())
}

/// The REAL paths the service posture resolves on this machine: the user's
/// LaunchAgents, the app's own data dir (the identifier at
/// tauri.conf.json:5), the kernel binary this tree builds.
fn witness_paths(home: &Path, sidecar: &Path, resource_dir: &Path) -> ServicePaths {
    let app_dir = home
        .join("Library/Application Support")
        .join(APP_IDENTIFIER);
    ServicePaths {
        service_root: app_dir.join("service"),
        launch_agents_dir: home.join("Library/LaunchAgents"),
        config_dir: app_dir,
        sidecar: sidecar.to_path_buf(),
        resource_dir: resource_dir.to_path_buf(),
        vouch: crate::signature::kernel,
    }
}

/// The collision receipt, asserted: the operator's plist must hash to the
/// recorded baseline, or the witness refuses to run beside an unrecognized
/// com.brain.server. Returns the live hash for the receipt.
fn assert_operator_receipt(home: &Path) -> String {
    let plist = home
        .join("Library/LaunchAgents")
        .join(format!("{OPERATOR_LABEL}.plist"));
    let hash = shasum(&plist).expect("the operator's com.brain.server.plist must exist");
    assert_eq!(
        hash, OPERATOR_PLIST_BASELINE,
        "the operator's plist is NOT the witnessed baseline — refusing to run beside an unrecognized com.brain.server (live {hash})"
    );
    hash
}

/// Our label must be UNREGISTERED from launchd: nothing under
/// com.stewardmem.shell.service is installed before or after a witness leg.
/// The registration check is `launchctl print` — the same probe the install's
/// idempotency step uses — because `launchctl list` keeps a dying, pid-less
/// row for a bootout'ed label for a few seconds (measured on this machine,
/// for both labels); a retried print is the definitive registration fact.
fn assert_our_label_absent(uid: u32) {
    let domain = format!("gui/{uid}/{SERVICE_LABEL}");
    for attempt in 0..5 {
        let registered = std::process::Command::new("/bin/launchctl")
            .args(["print", &domain])
            .output()
            .map(|output| output.status.success())
            .unwrap_or(true);
        if !registered {
            return;
        }
        if attempt == 4 {
            panic!(
                "OUR label is still registered in launchd — the witness refuses to run over an existing install"
            );
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Our label must be REGISTERED (the installed state), quoted with its pid.
fn assert_our_label_registered(uid: u32) -> String {
    let domain = format!("gui/{uid}/{SERVICE_LABEL}");
    let output = std::process::Command::new("/bin/launchctl")
        .args(["print", &domain])
        .output()
        .expect("launchctl print");
    assert!(
        output.status.success(),
        "our agent must be registered while installed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let list = launchctl_list().expect("launchctl list");
    list_line(&list, SERVICE_LABEL).expect("the registered agent carries a pid in launchctl list")
}

/// The witness's own artifacts must be absent (the machine as found).
fn assert_no_witness_artifacts(paths: &ServicePaths) {
    assert!(
        !paths.plist_path().exists(),
        "our plist already exists — remove the stray install before witnessing"
    );
    assert!(
        !paths.service_root.exists(),
        "our service root already exists — remove the stray install before witnessing"
    );
}

/// Seal the provenance record the belt reads, from the SAME sources the
/// release sealer reads (Cargo.toml [package] version, openapi.yaml
/// x-api-version, the tree state, the artifact bytes) — the truthful record
/// for THIS tree and THIS binary, written into the witness's scratch
/// resource dir. The release sealer writes ISO-8601 `built_at` and refuses a
/// dirty tree; the witness records the epoch and the dirty bit truthfully —
/// the belt reads only the two sealed versions.
fn seal_the_witness_record(root: &Path, sidecar: &Path, resource_dir: &Path) -> String {
    let kernel_version = cargo_kernel_version(root).expect("the kernel's Cargo version");
    let x_api_version = openapi_x_api_version(root).expect("the wire's x-api-version");
    assert_eq!(
        kernel_version, x_api_version,
        "version lockstep broken: Cargo.toml {kernel_version} != openapi.yaml {x_api_version}"
    );
    let commit = git(root, &["rev-parse", "HEAD"]).expect("git rev-parse");
    let describe = git(root, &["describe", "--tags", "--always"]).expect("git describe");
    let dirty = !git(root, &["status", "--porcelain"])
        .expect("git status")
        .is_empty();
    let digest = shasum(sidecar).expect("the kernel binary must exist");
    let size = fs::metadata(sidecar).expect("the kernel binary").len();
    let record = serde_json::json!({
        "schema": 1,
        "kernel_commit": commit,
        "kernel_describe": describe,
        "kernel_version": kernel_version,
        "x_api_version": x_api_version,
        "source_dirty": dirty,
        "built_at": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_secs(),
        "artifacts": [{
            "name": "brain-server",
            "target": "arm64-apple-darwin",
            "sha256": digest,
            "size": size,
            "archs": ["arm64"],
        }],
    });
    let dir = resource_dir.join("binaries");
    fs::create_dir_all(&dir).expect("the witness resource dir");
    fs::write(
        dir.join("SIDECAR_PROVENANCE.json"),
        serde_json::to_string_pretty(&record).expect("the seal record serializes"),
    )
    .expect("the seal record writes");
    x_api_version
}

fn real_probe() -> ProbeOutcome {
    sidecar::probe(
        sidecar::PORT,
        Duration::from_millis(sidecar::PROBE_TIMEOUT_MS),
    )
}

#[test]
#[ignore = "the machine witness: run explicitly, one operator-gated leg at a time"]
fn service_machine_witness() {
    let leg = match std::env::var("WITNESS_LEG").as_deref() {
        Ok("1") | Ok("2") | Ok("3") => std::env::var("WITNESS_LEG").expect("checked above"),
        Ok(other) => panic!("WITNESS_LEG={other} is not a leg (1|2|3)"),
        Err(_) => panic!(
            "the machine witness runs BY LEG, operator-gated: WITNESS_LEG=1 \
             (receipts + the collision leg; no operator act) → the operator \
             bootouts com.brain.server → WITNESS_LEG=2 (the happy path: \
             install, the belt, the mode laws, the attach, the B→A switch) → \
             the operator re-bootstraps com.brain.server → WITNESS_LEG=3 \
             (the restore receipt)"
        ),
    };
    let home = PathBuf::from(std::env::var("HOME").expect("HOME"));
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the repo root above shell/src-tauri")
        .to_path_buf();
    let sidecar_bin = repo_root.join("target/release/brain-server");
    let resource_dir = std::env::temp_dir().join("w5-machine-witness");
    let uid = machine_uid().expect("the machine uid");

    match leg.as_str() {
        "1" => leg_one(&home, &sidecar_bin, uid),
        "2" => leg_two(&home, &repo_root, &sidecar_bin, &resource_dir, uid),
        _ => leg_three(&home, uid),
    }
}

/// LEG 1 — receipts first, then the collision leg: the REAL install edge
/// against a port the operator's kernel holds. The refusal IS the proof.
fn leg_one(home: &Path, sidecar_bin: &Path, uid: u32) {
    println!("── LEG 1: receipts + the collision leg ──");
    let hash = assert_operator_receipt(home);
    println!("receipt: com.brain.server.plist sha256 = {hash}");
    let list = launchctl_list().expect("launchctl list");
    let line = list_line(&list, OPERATOR_LABEL)
        .expect("the operator's label must be present in launchd for leg 1");
    println!("receipt: launchctl list → {line}");
    let outcome = real_probe();
    assert!(
        matches!(outcome, ProbeOutcome::Probe(_)),
        "leg 1 witnesses a machine whose 8765 is held by the operator's Brain kernel; the probe saw {outcome:?}"
    );
    println!("receipt: the 8765 probe → {outcome:?}");
    let paths = witness_paths(home, sidecar_bin, Path::new(""));
    assert_no_witness_artifacts(&paths);
    assert_our_label_absent(uid);

    // The REAL edge: real probe, real wait, real token custody, real
    // launchctl, real uid — a wrong step here would REALLY bootstrap. That
    // is the point.
    let state = KernelState::default();
    let mut probe_once = real_probe;
    let mut wait = |expected: &str| {
        sidecar::wait_bounded(real_probe, expected, sidecar::WAIT_MS, sidecar::POLL_MS)
    };
    let dto = install_with_paths(
        &paths,
        &state,
        true, // the operator's say-so: the witness runs by their hand
        &mut probe_once,
        &mut port_listener,
        &mut wait,
        &mut sidecar::resolve_token,
        &mut run_launchctl,
        uid,
    );
    println!("the REAL install edge answered: {dto:?}");
    // PortHeld { holder } is the ServiceError variant: the DTO carries it as
    // the refused outcome with kind "portHeld" — the shape the hermetic pin
    // and the wizard's copy both key on.
    assert_eq!(dto.outcome, "refused", "dto: {dto:?}");
    assert_eq!(dto.kind.as_deref(), Some("portHeld"), "dto: {dto:?}");
    assert_eq!(
        dto.holder.as_deref(),
        Some("a kernel that answers as a Brain kernel, not started by this app"),
        "the holder sentence must name what the probe found, verbatim"
    );
    assert!(!dto.stopped_app_kernel, "dto: {dto:?}");

    // Nothing written: no plist, no service root, no launchd registration —
    // and the operator's bytes untouched.
    assert_no_witness_artifacts(&paths);
    assert_our_label_absent(uid);
    let after = assert_operator_receipt(home);
    assert_eq!(hash, after, "the collision receipt must be byte-identical");

    println!("LEG 1 COMPLETE — the refusal is the proof.");
    println!(
        "OPERATOR, for the happy-path window: launchctl bootout gui/{uid}/{OPERATOR_LABEL} \
         — then re-run with WITNESS_LEG=2"
    );
}

/// LEG 2 — the happy path (the operator's bootout is the gate), the belt,
/// the mode laws, the attach receipt, and the switch B→A. The machine is
/// left as found.
fn leg_two(home: &Path, repo_root: &Path, sidecar_bin: &Path, resource_dir: &Path, uid: u32) {
    println!("── LEG 2: the happy path + the switch B→A ──");
    let hash = assert_operator_receipt(home);
    println!(
        "receipt: com.brain.server.plist sha256 = {hash} (the service is STOPPED, the bytes stay)"
    );
    let outcome = real_probe();
    assert_eq!(
        outcome,
        ProbeOutcome::NotRunning,
        "leg 2 requires 8765 FREE — the operator's bootout is the gate; the probe saw {outcome:?}"
    );
    let paths = witness_paths(home, sidecar_bin, resource_dir);
    assert_no_witness_artifacts(&paths);
    assert_our_label_absent(uid);

    let sealed = seal_the_witness_record(repo_root, sidecar_bin, resource_dir);
    println!(
        "receipt: the seal, from the tree's own sources — x_api_version {sealed}, \
         artifact {}",
        sidecar_bin.display()
    );

    let state = KernelState::default();
    let mut probe_once = real_probe;
    let mut wait = |expected: &str| {
        sidecar::wait_bounded(real_probe, expected, sidecar::WAIT_MS, sidecar::POLL_MS)
    };
    let dto = install_with_paths(
        &paths,
        &state,
        true, // the operator's say-so: the witness runs by their hand
        &mut probe_once,
        &mut port_listener,
        &mut wait,
        &mut sidecar::resolve_token,
        &mut run_launchctl,
        uid,
    );
    println!("the REAL install edge answered: {dto:?}");
    assert_eq!(dto.outcome, "installed", "dto: {dto:?}");
    assert_eq!(dto.service_label.as_deref(), Some(SERVICE_LABEL));
    assert_eq!(
        dto.plist_path.as_deref(),
        Some(paths.plist_path().display().to_string()).as_deref()
    );
    // The belt: the SERVED version == the sealed provenance, both named.
    assert_eq!(
        dto.expected.as_deref(),
        Some(sealed.as_str()),
        "dto: {dto:?}"
    );
    assert_eq!(
        dto.observed.as_deref(),
        Some(sealed.as_str()),
        "dto: {dto:?}"
    );

    // The mode laws, witnessed on the REAL root.
    let root_mode = fs::metadata(&paths.service_root)
        .expect("the service root")
        .permissions()
        .mode()
        & 0o7777;
    let auth_mode = fs::metadata(paths.auth_file())
        .expect("the auth file")
        .permissions()
        .mode()
        & 0o7777;
    let plist_mode = fs::metadata(paths.plist_path())
        .expect("the plist")
        .permissions()
        .mode()
        & 0o7777;
    println!(
        "receipt: ls -le — {} mode {:o} · {} mode {:o} · {} mode {:o}",
        paths.service_root.display(),
        root_mode,
        paths.auth_file().display(),
        auth_mode,
        paths.plist_path().display(),
        plist_mode,
    );
    assert_eq!(root_mode, 0o700, "the service root is 0700");
    assert_eq!(auth_mode, 0o600, "the auth file is 0600");
    assert_eq!(
        plist_mode, 0o644,
        "the plist follows the directory convention"
    );

    // Attach, never double-start: the app's own wire — origin + the SHARED
    // bearer from token custody — reaches the launchd-served kernel, and
    // launchd holds exactly ONE brain-server agent (ours; the operator's is
    // bootout'ed, and no app child exists to double-start).
    let wire = sidecar::wire_status(sidecar::PORT);
    println!("receipt: the wire, aimed at the served kernel → {wire:?}");
    assert_eq!(
        wire.kind, "ok",
        "the app's wire must reach the launchd-served kernel with the shared bearer"
    );
    let served = real_probe();
    assert!(
        matches!(served, ProbeOutcome::Probe(_)),
        "the served kernel answers as a Brain kernel; the probe saw {served:?}"
    );
    println!("receipt: the served kernel → {served:?}");
    let ours = assert_our_label_registered(uid);
    println!("receipt: launchctl list → {ours}");
    let list = launchctl_list().expect("launchctl list");
    assert!(list_line(&list, OPERATOR_LABEL).is_none());

    // The switch B→A: the REAL uninstall. The removal is enumerated, the
    // data root is OFFERED — and then the offered act runs, named, so the
    // machine is left as found.
    let dto = uninstall_with_paths(&paths, &mut run_launchctl, uid);
    println!("the REAL uninstall edge answered: {dto:?}");
    assert_eq!(dto.outcome, "uninstalled", "dto: {dto:?}");
    assert_eq!(dto.removed.len(), 2, "dto: {dto:?}");
    assert!(dto.removed[0].contains(SERVICE_LABEL), "dto: {dto:?}");
    assert_eq!(
        dto.removed[1],
        paths.plist_path().display().to_string(),
        "dto: {dto:?}"
    );
    assert_eq!(
        dto.offered,
        vec![paths.service_root.display().to_string()],
        "the offer names the exact data root"
    );
    assert_eq!(
        dto.residue,
        vec![paths.service_root.display().to_string()],
        "the residue enumeration names exactly the offered root"
    );
    remove_service_data(&paths.service_root).expect("the offered removal, named and bounded");
    assert!(
        enumerate_residue(&paths).is_empty(),
        "after the offered removal the fixed enumeration is empty"
    );

    // The machine as found: no agent, no plist, no root, a free port — and
    // the operator's bytes untouched through the WHOLE window.
    assert_our_label_absent(uid);
    assert_no_witness_artifacts(&paths);
    let outcome = real_probe();
    assert_eq!(outcome, ProbeOutcome::NotRunning, "the port is free again");
    let after = assert_operator_receipt(home);
    assert_eq!(
        hash, after,
        "the collision receipt must be byte-identical across the whole happy-path window"
    );

    println!("LEG 2 COMPLETE — the machine is as found.");
    println!(
        "OPERATOR, to restore: launchctl bootstrap gui/{uid} ~/Library/LaunchAgents/{OPERATOR_LABEL}.plist \
         — then re-run with WITNESS_LEG=3"
    );
}

/// LEG 3 — the restore receipt: the operator's service is back, their bytes
/// byte-identical, our label gone everywhere. The restore IS part of the
/// evidence.
fn leg_three(home: &Path, uid: u32) {
    println!("── LEG 3: the restore receipt ──");
    let hash = assert_operator_receipt(home);
    println!("receipt: com.brain.server.plist sha256 = {hash} — BYTE-IDENTICAL to the baseline");
    let list = launchctl_list().expect("launchctl list");
    let line = list_line(&list, OPERATOR_LABEL)
        .expect("the operator's label must be back in launchd after the restore");
    println!("receipt: launchctl list → {line}");
    let outcome = real_probe();
    assert!(
        matches!(outcome, ProbeOutcome::Probe(_)),
        "8765 must be held again by the operator's Brain kernel; the probe saw {outcome:?}"
    );
    println!("receipt: the 8765 probe → {outcome:?}");
    assert_our_label_absent(uid);
    let paths = witness_paths(home, Path::new(""), Path::new(""));
    assert_no_witness_artifacts(&paths);

    println!("WITNESS CLOSED — the machine is as found; every receipt is in the round record.");
    println!("(uid context for the operator's commands: gui/{uid})");
}

// ── CG-12: the rerank extension rides BOTH consumers (P-3) ────────────────

/// P-3: the service plist's EnvironmentVariables is the spec's output
/// byte-for-byte, ON and OFF — one allowlist, two consumers; the flip moves
/// BOTH. The OFF leg also proves the repair path rewrites the plist with
/// the historical shape (the `AlreadyInstalled` idempotency, R143).
#[test]
fn rerank_plist_environment_is_the_spec_output_on_and_off() {
    let root = temp_root("rerank-env-parity");
    let paths = pin_paths(&root);

    // ON: the marker-aware spec (the same constructor the install edge
    // calls), the rerank keys present in the plist with the spec's values.
    let config_dir = root.join("config");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(config_dir.join("rerank-v1.json"), "{\"enabled\": true}").unwrap();
    let spec = service_command_spec_with_rerank(&paths.sidecar, &paths.service_root, &config_dir);
    assert_eq!(
        spec.env.len(),
        14,
        "ON: the twelve + exactly the two rerank keys"
    );
    let xml = plist_xml(SERVICE_LABEL, &paths.sidecar, &spec.env, &paths.log_path());
    for (name, value) in &spec.env {
        let pair = format!("<key>{name}</key>\n        <string>{value}</string>");
        assert!(
            xml.contains(&pair),
            "the ON plist must carry {name} with the allowlist's value"
        );
    }

    // OFF: no marker → the twelve allowlist keys, byte-identical plist shape.
    let off_dir = root.join("config-off");
    fs::create_dir_all(&off_dir).unwrap();
    let spec_off = service_command_spec_with_rerank(&paths.sidecar, &paths.service_root, &off_dir);
    assert_eq!(spec_off.env.len(), 12, "OFF: the twelve allowlist keys");
    let historical = service_command_spec(&paths.sidecar, &paths.service_root);
    assert_eq!(
        spec_off.env, historical.env,
        "OFF is byte-identical to the historical spec (one allowlist, two consumers)"
    );
    let xml_off = plist_xml(
        SERVICE_LABEL,
        &paths.sidecar,
        &spec_off.env,
        &paths.log_path(),
    );
    assert!(
        !xml_off.contains("BRAIN_RERANK"),
        "the OFF plist carries NO rerank key"
    );

    fs::remove_dir_all(&root).ok();
}

fn install_current_plist(paths: &ServicePaths) -> Vec<u8> {
    fs::create_dir_all(&paths.launch_agents_dir).expect("launch agents dir");
    fs::write(paths.plist_path(), current_plist(paths)).expect("plist");
    crate::proof::prepare_key(&paths.service_root).expect("the proof key");
    fs::read(paths.plist_path()).expect("plist bytes")
}

/// Any byte that differs from the plist this app would write is drift: a
/// changed rerank choice, or a plist written before the capacity key. The
/// plist is rewritten and the agent reloaded, so launchd runs what the file
/// says.
#[test]
fn a_plist_that_differs_in_any_byte_is_rewritten_and_the_agent_reloaded() {
    for case in ["rerank", "capacity"] {
        let root = temp_root(&format!("plist-drift-{case}"));
        let paths = pin_paths(&root);
        save_posture(&paths.config_dir, &Posture::BackgroundService).expect("posture");
        if case == "rerank" {
            rerank_on(&paths, true);
            install_plist(&paths, &paths.sidecar);
        } else {
            let spec = service_command_spec(&paths.sidecar, &paths.service_root);
            let before: Vec<(String, String)> = spec
                .env
                .into_iter()
                .filter(|(name, _)| name != "BRAIN_CAPACITY_TARGET")
                .collect();
            fs::create_dir_all(&paths.launch_agents_dir).expect("launch agents dir");
            fs::write(
                paths.plist_path(),
                plist_xml(SERVICE_LABEL, &paths.sidecar, &before, &paths.log_path()),
            )
            .expect("plist");
        }
        let mut recorder = Recorder::always_ok();
        let repaired = repair_service_plist(
            &paths,
            &mut |args: &[String]| recorder.run(args),
            &mut || Ok(UID),
        );
        let sidecar = paths.sidecar.display().to_string();
        assert_eq!(
            repaired,
            Ok(PlistRepair::Reloaded {
                from: sidecar.clone(),
                to: sidecar,
            }),
            "{case}"
        );
        assert_eq!(
            fs::read_to_string(paths.plist_path()).expect("plist"),
            current_plist(&paths),
            "{case}"
        );
        assert_eq!(recorder.calls, reload_calls(&paths), "{case}");
        fs::remove_dir_all(&root).ok();
    }
}

fn install_plist(paths: &ServicePaths, program: &Path) -> Vec<u8> {
    let spec = service_command_spec(program, &paths.service_root);
    let xml = plist_xml(SERVICE_LABEL, program, &spec.env, &paths.log_path());
    fs::create_dir_all(&paths.launch_agents_dir).expect("launch agents dir");
    fs::write(paths.plist_path(), xml).expect("plist");
    fs::read(paths.plist_path()).expect("plist bytes")
}

#[test]
fn a_moved_app_repairs_the_plist_to_its_own_sidecar() {
    let root = temp_root("moved-app");
    let paths = pin_paths(&root);
    save_posture(&paths.config_dir, &Posture::BackgroundService).expect("posture");
    let old = root.join("a&b/Applications/StewardMem.app/Contents/MacOS/brain-server");
    install_plist(&paths, &old);
    let mut recorder = Recorder::always_ok();
    let mut uid_calls = 0;
    let repaired = repair_service_plist(
        &paths,
        &mut |args: &[String]| recorder.run(args),
        &mut || {
            uid_calls += 1;
            Ok(UID)
        },
    );
    assert_eq!(
        repaired,
        Ok(PlistRepair::Reloaded {
            from: old.display().to_string(),
            to: paths.sidecar.display().to_string(),
        })
    );
    let spec =
        service_command_spec_with_rerank(&paths.sidecar, &paths.service_root, &paths.config_dir);
    let expected = plist_xml(SERVICE_LABEL, &paths.sidecar, &spec.env, &paths.log_path());
    assert_eq!(
        fs::read_to_string(paths.plist_path()).expect("plist"),
        expected
    );
    let agent = format!("gui/{UID}/{SERVICE_LABEL}");
    assert_eq!(
        recorder.calls,
        vec![
            vec!["bootout".to_string(), agent.clone()],
            vec!["print".to_string(), agent],
            vec![
                "bootstrap".to_string(),
                format!("gui/{UID}"),
                paths.plist_path().display().to_string(),
            ],
        ]
    );
    assert_eq!(uid_calls, 1);
    let conf: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json");
    assert_eq!(conf["productName"], APP_NAME);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_plist_naming_this_sidecar_is_left_byte_identical() {
    let root = temp_root("current-app");
    let paths = pin_paths(&root);
    save_posture(&paths.config_dir, &Posture::BackgroundService).expect("posture");
    fs::write(
        paths.config_dir.join("rerank-v1.json"),
        "{\"enabled\": true}",
    )
    .expect("rerank marker");
    let before = install_current_plist(&paths);
    let mut recorder = Recorder::always_ok();
    let repaired = repair_service_plist(
        &paths,
        &mut |args: &[String]| recorder.run(args),
        &mut || Ok(UID),
    );
    assert_eq!(repaired, Ok(PlistRepair::Current));
    assert_eq!(fs::read(paths.plist_path()).expect("plist"), before);
    assert!(recorder.calls.is_empty(), "calls: {:?}", recorder.calls);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn an_agent_without_a_key_to_prove_itself_is_given_one_and_reloaded_once() {
    use crate::proof::{KEY_FILE, ProofKey};
    let root = temp_root("agent-key");
    let paths = pin_paths(&root);
    save_posture(&paths.config_dir, &Posture::BackgroundService).expect("posture");
    let current = install_current_plist(&paths);
    let key = paths.service_root.join(KEY_FILE);
    let repair = || {
        let mut recorder = Recorder::always_ok();
        let repaired = repair_service_plist(
            &paths,
            &mut |args: &[String]| recorder.run(args),
            &mut || Ok(UID),
        );
        (repaired.expect("repaired"), recorder.calls.len())
    };
    let named = String::from_utf8(current.clone()).expect("text");
    let older = named.replace(
        &format!(
            "        <key>BRAIN_PROOF_KEY_FILE</key>\n        <string>{}</string>\n",
            key.display()
        ),
        "",
    );
    assert_ne!(older, named);
    for (installed, held) in [
        (older.as_bytes(), false),
        (&current, false),
        (&current, true),
    ] {
        fs::write(paths.plist_path(), installed).expect("plist");
        fs::remove_file(&key).expect("the key was there");
        if held {
            fs::write(&key, "readable by others").expect("key");
            fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).expect("mode");
        }
        let (repaired, calls) = repair();
        assert!(
            matches!(repaired, PlistRepair::Reloaded { .. }),
            "{repaired:?}"
        );
        assert!(calls > 0);
        assert!(ProofKey::read(&paths.service_root).is_some());
        assert_eq!(fs::read(paths.plist_path()).expect("plist"), current);
        assert_eq!(repair(), (PlistRepair::Current, 0));
    }
    let text = fs::read_to_string(&key).expect("key");
    assert!(
        !named.contains(text.trim()),
        "the plist names the key by path"
    );
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_plist_naming_a_program_outside_a_stewardmem_bundle_is_refused_and_left_alone() {
    let root = temp_root("foreign-program");
    let paths = pin_paths(&root);
    save_posture(&paths.config_dir, &Posture::BackgroundService).expect("posture");
    for program in [
        PathBuf::from("/usr/local/bin/brain-server"),
        root.join("bin/brain-server"),
        root.join("Other.app/Contents/MacOS/brain-server"),
        root.join("Applications/StewardMem.app/Contents/MacOS/kernel"),
        root.join("Applications/StewardMem.app/Contents/MacOS/../../../bin/brain-server"),
        PathBuf::from("StewardMem.app/Contents/MacOS/brain-server"),
    ] {
        let before = install_plist(&paths, &program);
        let mut recorder = Recorder::always_ok();
        let repaired = repair_service_plist(
            &paths,
            &mut |args: &[String]| recorder.run(args),
            &mut || Ok(UID),
        );
        assert_eq!(
            repaired,
            Err(ServiceError::ForeignProgram {
                path: program.display().to_string(),
            }),
            "program: {}",
            program.display()
        );
        assert_eq!(fs::read(paths.plist_path()).expect("plist"), before);
        assert!(recorder.calls.is_empty(), "calls: {:?}", recorder.calls);
    }
    let refusal = ServiceError::ForeignProgram {
        path: "/usr/local/bin/brain-server".to_string(),
    };
    assert_eq!(refusal.kind(), "foreignProgram");
    assert!(refusal.to_string().contains("/usr/local/bin/brain-server"));
    fs::remove_dir_all(&root).ok();
}

#[test]
fn an_app_run_outside_a_bundle_never_repoints_the_service() {
    let root = temp_root("unbundled-app");
    let mut paths = pin_paths(&root);
    paths.sidecar = root.join("target/debug/brain-server");
    save_posture(&paths.config_dir, &Posture::BackgroundService).expect("posture");
    let installed = root.join("Applications/StewardMem.app/Contents/MacOS/brain-server");
    let before = install_plist(&paths, &installed);
    let mut recorder = Recorder::always_ok();
    let repaired = repair_service_plist(
        &paths,
        &mut |args: &[String]| recorder.run(args),
        &mut || Ok(UID),
    );
    assert_eq!(
        repaired,
        Err(ServiceError::ForeignProgram {
            path: paths.sidecar.display().to_string(),
        })
    );
    assert_eq!(fs::read(paths.plist_path()).expect("plist"), before);
    assert!(recorder.calls.is_empty(), "calls: {:?}", recorder.calls);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn no_repair_runs_in_the_app_posture() {
    let root = temp_root("app-posture");
    let paths = pin_paths(&root);
    let old = root.join("Applications/StewardMem.app/Contents/MacOS/brain-server");
    let before = install_plist(&paths, &old);
    for posture in [
        None,
        Some(Posture::AppManaged),
        Some(Posture::External {
            url: "http://127.0.0.1:9000".to_string(),
        }),
    ] {
        if let Some(posture) = &posture {
            save_posture(&paths.config_dir, posture).expect("posture");
        }
        let mut recorder = Recorder::always_ok();
        let mut uid_calls = 0;
        let repaired = repair_service_plist(
            &paths,
            &mut |args: &[String]| recorder.run(args),
            &mut || {
                uid_calls += 1;
                Ok(UID)
            },
        );
        assert_eq!(repaired, Ok(PlistRepair::NotService), "{posture:?}");
        assert_eq!(fs::read(paths.plist_path()).expect("plist"), before);
        assert!(recorder.calls.is_empty(), "calls: {:?}", recorder.calls);
        assert_eq!(uid_calls, 0);
    }
    fs::remove_dir_all(&root).ok();
}

#[test]
fn the_install_refuses_the_port_the_service_kernel_holds_and_leaves_the_plist_alone() {
    let root = temp_root("rerank-port-held");
    let paths = pin_paths(&root);
    grant_consent(&paths.config_dir);
    seal_provenance(&paths.resource_dir, "1.0.0");
    save_posture(&paths.config_dir, &Posture::BackgroundService).expect("posture");
    let before = install_plist(&paths, &paths.sidecar);
    fs::write(
        paths.config_dir.join("rerank-v1.json"),
        "{\"enabled\": true}",
    )
    .expect("rerank marker");
    let state = KernelState::default();
    let mut probe = || {
        ProbeOutcome::Probe(Probe {
            api_version: "1.0.0".to_string(),
            body_version: "1.0.0".to_string(),
        })
    };
    let mut wait = |_expected: &str| WaitOutcome::Ready {
        version: "1.0.0".to_string(),
    };
    let mut token = || Ok(TOKEN.to_string());
    let mut recorder = Recorder::always_ok();
    let dto = install_with_paths(
        &paths,
        &state,
        true,
        &mut probe,
        &mut || None,
        &mut wait,
        &mut token,
        &mut |args: &[String]| recorder.run(args),
        UID,
    );
    assert_eq!(dto.outcome, "refused", "dto: {dto:?}");
    assert_eq!(dto.kind.as_deref(), Some("portHeld"));
    assert_eq!(fs::read(paths.plist_path()).expect("plist"), before);
    assert!(!String::from_utf8_lossy(&before).contains("BRAIN_RERANK"));
    assert!(recorder.calls.is_empty(), "calls: {:?}", recorder.calls);
    fs::remove_dir_all(&root).ok();
}

fn rerank_on(paths: &ServicePaths, enabled: bool) {
    fs::write(
        paths.config_dir.join("rerank-v1.json"),
        format!("{{\"enabled\": {enabled}}}"),
    )
    .expect("rerank marker");
}

fn reload_calls(paths: &ServicePaths) -> Vec<Vec<String>> {
    let agent = format!("gui/{UID}/{SERVICE_LABEL}");
    vec![
        vec!["bootout".to_string(), agent.clone()],
        vec!["print".to_string(), agent],
        vec![
            "bootstrap".to_string(),
            format!("gui/{UID}"),
            paths.plist_path().display().to_string(),
        ],
    ]
}

fn service_with_plist(name: &str) -> (PathBuf, ServicePaths) {
    let root = temp_root(name);
    let paths = pin_paths(&root);
    grant_consent(&paths.config_dir);
    seal_provenance(&paths.resource_dir, "1.0.0");
    save_posture(&paths.config_dir, &Posture::BackgroundService).expect("posture");
    install_plist(&paths, &paths.sidecar);
    (root, paths)
}

#[test]
fn a_rerank_restart_rewrites_the_plist_and_reloads_the_agent() {
    let (root, paths) = service_with_plist("rerank-reload");
    for enabled in [true, false] {
        rerank_on(&paths, enabled);
        let mut recorder = Recorder::serving();
        let mut uid_calls = 0;
        let mut expected_versions = Vec::new();
        let reload = reload_service_env(
            &paths,
            &mut || Some(AGENT_PID),
            &mut |args: &[String]| recorder.run(args),
            &mut || {
                uid_calls += 1;
                Ok(UID)
            },
            &mut |expected: &str| {
                expected_versions.push(expected.to_string());
                WaitOutcome::Ready {
                    version: "1.0.0".to_string(),
                }
            },
        );
        assert_eq!(
            reload,
            EnvReload::Answered {
                version: "1.0.0".to_string()
            }
        );
        let spec = service_command_spec_with_rerank(
            &paths.sidecar,
            &paths.service_root,
            &paths.config_dir,
        );
        let plist = fs::read_to_string(paths.plist_path()).expect("plist");
        assert_eq!(
            plist,
            plist_xml(SERVICE_LABEL, &paths.sidecar, &spec.env, &paths.log_path())
        );
        assert_eq!(plist.contains("BRAIN_RERANK_ENABLED"), enabled);
        let mut expected_calls = reload_calls(&paths);
        expected_calls.push(vec!["list".to_string()]);
        assert_eq!(recorder.calls, expected_calls);
        assert_eq!(uid_calls, 1);
        assert_eq!(expected_versions, ["1.0.0"]);
    }
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_rerank_restart_without_an_installed_plist_writes_nothing() {
    let root = temp_root("rerank-not-installed");
    let paths = pin_paths(&root);
    grant_consent(&paths.config_dir);
    seal_provenance(&paths.resource_dir, "1.0.0");
    save_posture(&paths.config_dir, &Posture::BackgroundService).expect("posture");
    rerank_on(&paths, true);
    let mut recorder = Recorder::always_ok();
    let mut uid_calls = 0;
    let mut waits = 0;
    let reload = reload_service_env(
        &paths,
        &mut || Some(AGENT_PID),
        &mut |args: &[String]| recorder.run(args),
        &mut || {
            uid_calls += 1;
            Ok(UID)
        },
        &mut |_expected: &str| {
            waits += 1;
            WaitOutcome::Ready {
                version: "1.0.0".to_string(),
            }
        },
    );
    assert_eq!(reload, EnvReload::NotInstalled);
    assert!(!paths.plist_path().exists());
    assert!(recorder.calls.is_empty(), "calls: {:?}", recorder.calls);
    assert_eq!((uid_calls, waits), (0, 0));
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_rerank_restart_refused_before_the_write_leaves_the_plist_and_the_agent_alone() {
    let (root, paths) = service_with_plist("rerank-unchanged");
    rerank_on(&paths, true);
    let before = fs::read(paths.plist_path()).expect("plist");
    let manifest = paths.resource_dir.join(sidecar::PROVENANCE_REL);
    let unsealed = root.join("unsealed");
    let foreign = PathBuf::from("/usr/local/bin/brain-server");
    let cases: Vec<(&str, ServiceError)> = vec![
        (
            "provenance",
            ServiceError::Provenance {
                path: manifest.display().to_string(),
                reason: String::new(),
            },
        ),
        (
            "uid",
            ServiceError::Launchctl {
                verb: "id -u".to_string(),
                stderr: "pin".to_string(),
            },
        ),
        (
            "foreign",
            ServiceError::ForeignProgram {
                path: foreign.display().to_string(),
            },
        ),
    ];
    for (case, expected) in cases {
        let mut case_paths = paths.clone();
        if case == "provenance" {
            case_paths.resource_dir = unsealed.clone();
        }
        if case == "foreign" {
            install_plist(&paths, &foreign);
        }
        let installed = fs::read(paths.plist_path()).expect("plist");
        let mut recorder = Recorder::always_ok();
        let mut waits = 0;
        let reload = reload_service_env(
            &case_paths,
            &mut || Some(AGENT_PID),
            &mut |args: &[String]| recorder.run(args),
            &mut || {
                if case == "uid" {
                    Err(ServiceError::Launchctl {
                        verb: "id -u".to_string(),
                        stderr: "pin".to_string(),
                    })
                } else {
                    Ok(UID)
                }
            },
            &mut |_expected: &str| {
                waits += 1;
                WaitOutcome::Ready {
                    version: "1.0.0".to_string(),
                }
            },
        );
        let EnvReload::Unchanged(error) = reload else {
            panic!("{case}: {reload:?}");
        };
        assert_eq!(error.kind(), expected.kind(), "{case}: {error}");
        if case != "provenance" {
            assert_eq!(error, expected, "{case}");
        }
        assert_eq!(fs::read(paths.plist_path()).expect("plist"), installed);
        assert!(recorder.calls.is_empty(), "{case}: {:?}", recorder.calls);
        assert_eq!(waits, 0, "{case}");
    }
    assert!(!String::from_utf8_lossy(&before).contains("BRAIN_RERANK"));
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_rerank_restart_names_an_agent_that_was_not_reloaded() {
    let (root, paths) = service_with_plist("rerank-not-reloaded");
    rerank_on(&paths, true);
    let mut calls: Vec<Vec<String>> = Vec::new();
    let reload = reload_service_env(
        &paths,
        &mut || Some(AGENT_PID),
        &mut |args: &[String]| {
            calls.push(args.to_vec());
            Err("could not exec /bin/launchctl".to_string())
        },
        &mut || Ok(UID),
        &mut |_expected: &str| WaitOutcome::Ready {
            version: "1.0.0".to_string(),
        },
    );
    assert_eq!(
        reload,
        EnvReload::NotReloaded(ServiceError::Launchctl {
            verb: "bootout".to_string(),
            stderr: "could not exec /bin/launchctl".to_string(),
        })
    );
    assert!(
        fs::read_to_string(paths.plist_path())
            .expect("plist")
            .contains("BRAIN_RERANK_ENABLED")
    );
    assert_eq!(calls, reload_calls(&paths)[..1]);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_rerank_restart_names_an_agent_that_did_not_start_again() {
    let (root, paths) = service_with_plist("rerank-stopped");
    rerank_on(&paths, true);
    let mut recorder = Recorder {
        calls: Vec::new(),
        ok: false,
        print_ok: false,
        agent: None,
    };
    let mut waits = 0;
    let reload = reload_service_env(
        &paths,
        &mut || Some(AGENT_PID),
        &mut |args: &[String]| recorder.run(args),
        &mut || Ok(UID),
        &mut |_expected: &str| {
            waits += 1;
            WaitOutcome::Ready {
                version: "1.0.0".to_string(),
            }
        },
    );
    let EnvReload::Stopped(ServiceError::Launchctl { verb, .. }) = &reload else {
        panic!("{reload:?}");
    };
    assert_eq!(verb, "bootstrap");
    assert_eq!(recorder.calls, reload_calls(&paths));
    assert_eq!(waits, 0);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_rerank_restart_names_a_service_that_did_not_answer_and_leaves_it_loaded() {
    let (root, paths) = service_with_plist("rerank-unanswered");
    rerank_on(&paths, true);
    let mut listed = reload_calls(&paths);
    listed.push(vec!["list".to_string()]);
    let outcomes = [
        (
            WaitOutcome::Timeout {
                waited_ms: 60_000,
                last: "no response".to_string(),
            },
            ServiceError::ServiceDidNotAnswer {
                waited_ms: 60_000,
                last: "no response".to_string(),
            },
            listed,
        ),
        (
            WaitOutcome::Refused(ContractError::VersionMismatch {
                expected: "1.0.0".to_string(),
                observed: "9.9.9".to_string(),
            }),
            ServiceError::VersionMismatch {
                expected: "1.0.0".to_string(),
                observed: "9.9.9".to_string(),
            },
            reload_calls(&paths),
        ),
    ];
    for (outcome, expected, calls) in outcomes {
        let mut recorder = Recorder::always_ok();
        let mut outcome = Some(outcome);
        let reload = reload_service_env(
            &paths,
            &mut || Some(AGENT_PID),
            &mut |args: &[String]| recorder.run(args),
            &mut || Ok(UID),
            &mut |_expected: &str| outcome.take().expect("one wait"),
        );
        assert_eq!(reload, EnvReload::Unanswered(expected));
        assert_eq!(recorder.calls, calls);
    }
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_rerank_restart_whose_agent_is_still_loading_is_starting() {
    let (root, paths) = service_with_plist("rerank-still-loading");
    rerank_on(&paths, true);
    let mut launchd = FakeLaunchd::loaded();
    let reload = reload_service_env(
        &paths,
        &mut || Some(AGENT_PID),
        &mut |args: &[String]| Ok(launchd.answer("reload", args)),
        &mut || Ok(UID),
        &mut |_expected: &str| WaitOutcome::Timeout {
            waited_ms: 60_000,
            last: "no response".to_string(),
        },
    );
    assert_eq!(reload, EnvReload::Starting { waited_ms: 60_000 });
    let mut expected = reload_calls(&paths);
    expected.push(vec!["list".to_string()]);
    let calls: Vec<Vec<String>> = launchd.calls.iter().map(|(_, call)| call.clone()).collect();
    assert_eq!(calls, expected);
    assert!(launchd.loaded, "a loading agent must stay loaded");
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_launchctl_act_that_stops_the_agent_withdraws_the_kits_credential() {
    let ran = |ok| LaunchctlResult {
        ok,
        stdout: String::new(),
        stderr: String::new(),
    };
    let act = |verb: &str| vec![verb.to_string(), format!("gui/501/{SERVICE_LABEL}")];
    for (args, stops) in [
        (act("bootout"), true),
        (kickstart_call(), true),
        (act("bootstrap"), false),
        (act("list"), false),
        (Vec::new(), false),
    ] {
        assert_eq!(stops_the_agent(&args, &ran(true)), stops, "{args:?}");
        assert!(!stops_the_agent(&args, &ran(false)), "{args:?} was refused");
    }
    let source = include_str!("service.rs");
    let edge = source
        .split_once("pub fn run_launchctl(")
        .expect("the edge")
        .1;
    let edge = edge.split_once("\n}\n").expect("its end").0;
    let forgets = "if stops_the_agent(args, &ran) {\n        crate::surface::kernel_stopped(brain_shell_native::surface_forget);";
    assert!(edge.contains(forgets), "{edge}");
}

fn kickstart_call() -> Vec<String> {
    vec![
        "kickstart".to_string(),
        "-k".to_string(),
        format!("gui/{UID}/{SERVICE_LABEL}"),
    ]
}

#[test]
fn a_kickstart_restarts_our_agent_and_waits_for_the_sealed_version() {
    let (root, paths) = service_with_plist("kickstart-ok");
    let before = fs::read(paths.plist_path()).expect("plist");
    let mut recorder = Recorder::serving();
    let mut expected_versions = Vec::new();
    let restarted = kickstart_service(
        &paths,
        &mut || Some(AGENT_PID),
        &mut |args: &[String]| recorder.run(args),
        &mut || Ok(UID),
        &mut |expected: &str| {
            expected_versions.push(expected.to_string());
            WaitOutcome::Ready {
                version: "1.0.0".to_string(),
            }
        },
    );
    assert_eq!(
        restarted,
        Ok(Started::Answered {
            version: "1.0.0".to_string()
        })
    );
    assert_eq!(
        recorder.calls,
        vec![kickstart_call(), vec!["list".to_string()]]
    );
    assert_eq!(expected_versions, ["1.0.0"]);
    assert_eq!(fs::read(paths.plist_path()).expect("plist"), before);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_failed_kickstart_is_an_error_that_names_launchctls_stderr() {
    let (root, paths) = service_with_plist("kickstart-refused");
    let stderr =
        "Could not find service \"com.stewardmem.shell.service\" in domain for user gui: 501";
    let mut calls: Vec<Vec<String>> = Vec::new();
    let mut waits = 0;
    let restarted = kickstart_service(
        &paths,
        &mut || Some(AGENT_PID),
        &mut |args: &[String]| {
            calls.push(args.to_vec());
            Ok(LaunchctlResult {
                ok: false,
                stdout: String::new(),
                stderr: stderr.to_string(),
            })
        },
        &mut || Ok(UID),
        &mut |_expected: &str| {
            waits += 1;
            WaitOutcome::Ready {
                version: "1.0.0".to_string(),
            }
        },
    );
    let refused = ServiceError::Launchctl {
        verb: "kickstart".to_string(),
        stderr: stderr.to_string(),
    };
    assert_eq!(restarted, Err(refused.clone()));
    assert_eq!(
        refused.to_string(),
        format!("launchctl kickstart failed: {stderr}")
    );
    assert_eq!(calls, vec![kickstart_call()]);
    assert_eq!(waits, 0);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_kickstart_that_cannot_exec_launchctl_is_an_error() {
    let (root, paths) = service_with_plist("kickstart-no-exec");
    let mut waits = 0;
    let restarted = kickstart_service(
        &paths,
        &mut || Some(AGENT_PID),
        &mut |_args: &[String]| Err("could not exec /bin/launchctl".to_string()),
        &mut || Ok(UID),
        &mut |_expected: &str| {
            waits += 1;
            WaitOutcome::Ready {
                version: "1.0.0".to_string(),
            }
        },
    );
    assert_eq!(
        restarted,
        Err(ServiceError::Launchctl {
            verb: "kickstart".to_string(),
            stderr: "could not exec /bin/launchctl".to_string(),
        })
    );
    assert_eq!(waits, 0);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_kickstart_without_a_uid_or_a_seal_runs_no_launchctl() {
    let (root, paths) = service_with_plist("kickstart-unready");
    let mut unsealed = paths.clone();
    unsealed.resource_dir = root.join("unsealed");
    for (case, case_paths, uid_fails) in [("uid", &paths, true), ("seal", &unsealed, false)] {
        let mut recorder = Recorder::always_ok();
        let mut waits = 0;
        let restarted = kickstart_service(
            case_paths,
            &mut || Some(AGENT_PID),
            &mut |args: &[String]| recorder.run(args),
            &mut || {
                if uid_fails {
                    Err(ServiceError::Launchctl {
                        verb: "id -u".to_string(),
                        stderr: "pin".to_string(),
                    })
                } else {
                    Ok(UID)
                }
            },
            &mut |_expected: &str| {
                waits += 1;
                WaitOutcome::Ready {
                    version: "1.0.0".to_string(),
                }
            },
        );
        let error = restarted.expect_err(case);
        let kind = if uid_fails {
            "launchctl"
        } else {
            "provenanceMissing"
        };
        assert_eq!(error.kind(), kind, "{case}: {error}");
        assert!(recorder.calls.is_empty(), "{case}: {:?}", recorder.calls);
        assert_eq!(waits, 0, "{case}");
    }
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_kickstarted_service_that_does_not_answer_is_named() {
    let (root, paths) = service_with_plist("kickstart-unanswered");
    let mut recorder = Recorder::always_ok();
    let restarted = kickstart_service(
        &paths,
        &mut || Some(AGENT_PID),
        &mut |args: &[String]| recorder.run(args),
        &mut || Ok(UID),
        &mut |_expected: &str| WaitOutcome::Timeout {
            waited_ms: 10_000,
            last: "no response".to_string(),
        },
    );
    assert_eq!(
        restarted,
        Err(ServiceError::ServiceDidNotAnswer {
            waited_ms: 10_000,
            last: "no response".to_string(),
        })
    );
    assert_eq!(
        recorder.calls,
        vec![kickstart_call(), vec!["list".to_string()]]
    );
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_kickstarted_service_still_loading_is_starting() {
    let (root, paths) = service_with_plist("kickstart-still-loading");
    let mut launchd = FakeLaunchd::loaded();
    let restarted = kickstart_service(
        &paths,
        &mut || Some(AGENT_PID),
        &mut |args: &[String]| Ok(launchd.answer("kickstart", args)),
        &mut || Ok(UID),
        &mut |_expected: &str| WaitOutcome::Timeout {
            waited_ms: 60_000,
            last: "no response".to_string(),
        },
    );
    assert_eq!(restarted, Ok(Started::Starting { waited_ms: 60_000 }));
    let calls: Vec<Vec<String>> = launchd.calls.iter().map(|(_, call)| call.clone()).collect();
    assert_eq!(calls, vec![kickstart_call(), vec!["list".to_string()]]);
    fs::remove_dir_all(&root).ok();
}

struct FakeLaunchd {
    loaded: bool,
    pid: u32,
    calls: Vec<(&'static str, Vec<String>)>,
}

impl FakeLaunchd {
    fn loaded() -> Self {
        Self {
            loaded: true,
            pid: 4_242,
            calls: Vec::new(),
        }
    }

    fn unloaded() -> Self {
        Self {
            loaded: false,
            ..Self::loaded()
        }
    }

    fn answer(&mut self, who: &'static str, args: &[String]) -> LaunchctlResult {
        self.calls.push((who, args.to_vec()));
        let mut stdout = String::new();
        let refusal = match args.first().map(String::as_str) {
            Some("bootout") if self.loaded => {
                self.loaded = false;
                None
            }
            Some("bootstrap") if !self.loaded => {
                self.loaded = true;
                self.pid += 1;
                None
            }
            Some("kickstart") if self.loaded => {
                self.pid += 1;
                None
            }
            Some("print") if self.loaded => None,
            Some("list") => {
                stdout = "PID\tStatus\tLabel\n".to_string();
                if self.loaded {
                    stdout.push_str(&format!("{}\t0\t{SERVICE_LABEL}\n", self.pid));
                }
                None
            }
            Some(verb) => Some(format!("{verb} refused by the fake launchd")),
            None => Some("no verb".to_string()),
        };
        LaunchctlResult {
            ok: refusal.is_none(),
            stdout,
            stderr: refusal.unwrap_or_default(),
        }
    }

    fn probe(&self) -> ProbeOutcome {
        if self.loaded {
            ProbeOutcome::Probe(Probe {
                api_version: "1.0.0".to_string(),
                body_version: "1.0.0".to_string(),
            })
        } else {
            ProbeOutcome::NotRunning
        }
    }

    fn listener(&self) -> Option<u32> {
        self.loaded.then_some(self.pid)
    }

    fn wait(&self) -> WaitOutcome {
        if self.loaded {
            WaitOutcome::Ready {
                version: "1.0.0".to_string(),
            }
        } else {
            WaitOutcome::Timeout {
                waited_ms: 10_000,
                last: "no response".to_string(),
            }
        }
    }
}

fn agent_target() -> String {
    format!("gui/{UID}/{SERVICE_LABEL}")
}

fn current_plist(paths: &ServicePaths) -> String {
    let spec =
        service_command_spec_with_rerank(&paths.sidecar, &paths.service_root, &paths.config_dir);
    plist_xml(SERVICE_LABEL, &paths.sidecar, &spec.env, &paths.log_path())
}

#[test]
fn an_install_that_lands_during_a_reload_waits_its_turn_and_names_our_running_service() {
    use std::sync::{Arc, Barrier, Mutex, mpsc};
    let (root, paths) = service_with_plist("race-reload-install");
    rerank_on(&paths, true);
    let launchd = Arc::new(Mutex::new(FakeLaunchd::loaded()));
    let window = Arc::new(Barrier::new(2));
    let (told, heard) = mpsc::channel::<()>();

    let reload = {
        let (launchd, window, paths) = (Arc::clone(&launchd), Arc::clone(&window), paths.clone());
        std::thread::spawn(move || {
            let mut in_window = Some(heard);
            reload_service_env(
                &paths,
                &mut || launchd.lock().expect("launchd").listener(),
                &mut |args: &[String]| {
                    let answer = launchd.lock().expect("launchd").answer("reload", args);
                    if args[0] == "bootout"
                        && let Some(heard) = in_window.take()
                    {
                        window.wait();
                        heard.recv_timeout(Duration::from_millis(500)).ok();
                    }
                    Ok(answer)
                },
                &mut || Ok(UID),
                &mut |_expected: &str| launchd.lock().expect("launchd").wait(),
            )
        })
    };
    let install = {
        let (launchd, paths) = (Arc::clone(&launchd), paths.clone());
        std::thread::spawn(move || {
            window.wait();
            let state = KernelState::default();
            let mut told = Some(told);
            install_with_paths(
                &paths,
                &state,
                true,
                &mut || launchd.lock().expect("launchd").probe(),
                &mut || launchd.lock().expect("launchd").listener(),
                &mut |_expected: &str| launchd.lock().expect("launchd").wait(),
                &mut || Ok(TOKEN.to_string()),
                &mut |args: &[String]| {
                    let answer = launchd.lock().expect("launchd").answer("install", args);
                    if let Some(told) = told.take() {
                        told.send(()).ok();
                    }
                    Ok(answer)
                },
                UID,
            )
        })
    };
    let reload = reload.join().expect("reload thread");
    let install = install.join().expect("install thread");

    assert_eq!(
        reload,
        EnvReload::Answered {
            version: "1.0.0".to_string()
        }
    );
    assert_eq!(install.outcome, "alreadyInstalled", "install: {install:?}");
    assert_eq!(install.kind, None);
    let calls = launchd.lock().expect("launchd").calls.clone();
    assert_eq!(
        calls,
        vec![
            ("reload", vec!["bootout".to_string(), agent_target()]),
            ("reload", vec!["print".to_string(), agent_target()]),
            (
                "reload",
                vec![
                    "bootstrap".to_string(),
                    format!("gui/{UID}"),
                    paths.plist_path().display().to_string(),
                ]
            ),
            ("reload", vec!["list".to_string()]),
            ("install", vec!["list".to_string()]),
            ("install", vec!["print".to_string(), agent_target()]),
            ("install", vec!["list".to_string()]),
        ]
    );
    let plist = fs::read_to_string(paths.plist_path()).expect("plist");
    assert_eq!(plist, current_plist(&paths));
    assert!(plist.contains("BRAIN_RERANK_ENABLED"));
    fs::remove_dir_all(&root).ok();
}

fn turn_runner(
    name: &'static str,
    sender: std::sync::mpsc::Sender<&'static str>,
) -> impl FnMut(&[String]) -> Result<LaunchctlResult, String> {
    move |args: &[String]| {
        sender.send(name).ok();
        Ok(LaunchctlResult {
            ok: args.first().map(String::as_str) != Some("print"),
            stdout: String::new(),
            stderr: String::new(),
        })
    }
}

#[test]
fn every_lifecycle_call_waits_for_the_one_in_progress() {
    use std::collections::BTreeSet;
    use std::sync::mpsc;
    let ready = || WaitOutcome::Ready {
        version: "1.0.0".to_string(),
    };
    let (sender, heard) = mpsc::channel::<&'static str>();
    let mut roots = Vec::new();
    let mut workers = Vec::new();
    let turn = lifecycle_turn();

    let (root, paths) = service_with_plist("turn-reload");
    roots.push(root);
    let mut run = turn_runner("reload", sender.clone());
    workers.push(std::thread::spawn(move || {
        drop(reload_service_env(
            &paths,
            &mut || Some(AGENT_PID),
            &mut run,
            &mut || Ok(UID),
            &mut |_expected: &str| ready(),
        ));
    }));

    let root = temp_root("turn-install");
    let paths = pin_paths(&root);
    grant_consent(&paths.config_dir);
    seal_provenance(&paths.resource_dir, "1.0.0");
    roots.push(root);
    let mut run = turn_runner("install", sender.clone());
    workers.push(std::thread::spawn(move || {
        let state = KernelState::default();
        drop(install_with_paths(
            &paths,
            &state,
            true,
            &mut || ProbeOutcome::NotRunning,
            &mut || None,
            &mut |_expected: &str| ready(),
            &mut || Ok(TOKEN.to_string()),
            &mut run,
            UID,
        ));
    }));

    let (root, paths) = service_with_plist("turn-uninstall");
    roots.push(root);
    let mut run = turn_runner("uninstall", sender.clone());
    workers.push(std::thread::spawn(move || {
        drop(uninstall_with_paths(&paths, &mut run, UID));
    }));

    let (root, paths) = service_with_plist("turn-kickstart");
    roots.push(root);
    let mut run = turn_runner("kickstart", sender.clone());
    workers.push(std::thread::spawn(move || {
        drop(kickstart_service(
            &paths,
            &mut || Some(AGENT_PID),
            &mut run,
            &mut || Ok(UID),
            &mut |_expected: &str| ready(),
        ));
    }));

    let root = temp_root("turn-repair");
    let paths = pin_paths(&root);
    save_posture(&paths.config_dir, &Posture::BackgroundService).expect("posture");
    install_plist(
        &paths,
        &root.join("Old/StewardMem.app/Contents/MacOS/brain-server"),
    );
    roots.push(root);
    let mut run = turn_runner("repair", sender);
    workers.push(std::thread::spawn(move || {
        drop(repair_service_plist(&paths, &mut run, &mut || Ok(UID)));
    }));

    std::thread::sleep(Duration::from_millis(300));
    let early: Vec<&str> = heard.try_iter().collect();
    drop(turn);
    for worker in workers {
        worker.join().expect("lifecycle worker");
    }
    assert!(
        early.is_empty(),
        "launchctl ran while another lifecycle call held its turn: {early:?}"
    );
    let ran: BTreeSet<&str> = heard.try_iter().collect();
    assert_eq!(
        ran,
        BTreeSet::from(["install", "kickstart", "reload", "repair", "uninstall"])
    );
    for root in roots {
        fs::remove_dir_all(&root).ok();
    }
}

#[test]
fn an_install_over_the_service_our_agent_runs_is_already_installed() {
    use std::sync::Mutex;
    let (root, paths) = service_with_plist("install-over-our-service");
    rerank_on(&paths, true);
    install_current_plist(&paths);
    let launchd = Mutex::new(FakeLaunchd::loaded());
    let state = KernelState::default();
    let dto = install_with_paths(
        &paths,
        &state,
        true,
        &mut || launchd.lock().expect("launchd").probe(),
        &mut || launchd.lock().expect("launchd").listener(),
        &mut |_expected: &str| launchd.lock().expect("launchd").wait(),
        &mut || Ok(TOKEN.to_string()),
        &mut |args: &[String]| Ok(launchd.lock().expect("launchd").answer("install", args)),
        UID,
    );
    assert_eq!(dto.outcome, "alreadyInstalled", "dto: {dto:?}");
    assert_eq!((dto.kind, dto.holder), (None, None));
    assert!(!dto.stopped_app_kernel);
    assert_eq!(
        launchd.lock().expect("launchd").calls,
        vec![
            ("install", vec!["list".to_string()]),
            ("install", vec!["print".to_string(), agent_target()]),
            ("install", vec!["list".to_string()]),
        ]
    );
    assert_eq!(
        fs::read_to_string(paths.plist_path()).expect("plist"),
        current_plist(&paths)
    );
    fs::remove_dir_all(&root).ok();
}

#[test]
fn an_install_refuses_a_listener_our_agent_does_not_own() {
    let listed = |rows: &str| format!("PID\tStatus\tLabel\n{rows}");
    let cases: Vec<(&str, Option<u32>, bool, String)> = vec![
        (
            "listener unknown",
            None,
            true,
            listed(&format!("7\t0\t{SERVICE_LABEL}\n")),
        ),
        (
            "agent not running",
            Some(7),
            true,
            listed(&format!("-\t0\t{SERVICE_LABEL}\n")),
        ),
        (
            "another pid",
            Some(7),
            true,
            listed(&format!("8\t0\t{SERVICE_LABEL}\n")),
        ),
        (
            "another label",
            Some(7),
            true,
            listed("7\t0\tcom.brain.server\n"),
        ),
        (
            "a longer label",
            Some(7),
            true,
            listed(&format!("7\t0\t{SERVICE_LABEL}.extra\n")),
        ),
        ("list refused", Some(7), false, String::new()),
    ];
    for (case, listener, list_ok, stdout) in cases {
        let (root, paths) = service_with_plist("install-not-ours");
        let before = fs::read(paths.plist_path()).expect("plist");
        let state = KernelState::default();
        let mut calls: Vec<Vec<String>> = Vec::new();
        let mut waits = 0;
        let dto = install_with_paths(
            &paths,
            &state,
            true,
            &mut || {
                ProbeOutcome::Probe(Probe {
                    api_version: "1.0.0".to_string(),
                    body_version: "1.0.0".to_string(),
                })
            },
            &mut || listener,
            &mut |_expected: &str| {
                waits += 1;
                WaitOutcome::Ready {
                    version: "1.0.0".to_string(),
                }
            },
            &mut || Ok(TOKEN.to_string()),
            &mut |args: &[String]| {
                calls.push(args.to_vec());
                Ok(LaunchctlResult {
                    ok: list_ok,
                    stdout: stdout.clone(),
                    stderr: String::new(),
                })
            },
            UID,
        );
        assert_eq!(dto.outcome, "refused", "{case}: {dto:?}");
        assert_eq!(dto.kind.as_deref(), Some("portHeld"), "{case}");
        assert!(
            dto.holder
                .as_deref()
                .is_some_and(|holder| holder.contains("not started by this app")),
            "{case}: {dto:?}"
        );
        assert_eq!(
            fs::read(paths.plist_path()).expect("plist"),
            before,
            "{case}"
        );
        assert!(!paths.service_root.join(AUTH_FILE).exists(), "{case}");
        let expected: Vec<Vec<String>> = if listener.is_some() {
            vec![vec!["list".to_string()]]
        } else {
            Vec::new()
        };
        assert_eq!(calls, expected, "{case}");
        assert_eq!(waits, 0, "{case}");
        fs::remove_dir_all(&root).ok();
    }
}

#[test]
fn an_install_that_finds_our_agent_loaded_waits_for_it_to_answer() {
    let outcomes = [
        (
            WaitOutcome::Timeout {
                waited_ms: 30_000,
                last: "no response".to_string(),
            },
            "serviceDidNotAnswer",
        ),
        (
            WaitOutcome::Refused(ContractError::VersionMismatch {
                expected: "1.0.0".to_string(),
                observed: "0.9.0".to_string(),
            }),
            "versionMismatch",
        ),
    ];
    for (outcome, kind) in outcomes {
        let root = temp_root("install-loaded-silent");
        let paths = pin_paths(&root);
        grant_consent(&paths.config_dir);
        seal_provenance(&paths.resource_dir, "1.0.0");
        fs::create_dir_all(&paths.launch_agents_dir).expect("launch agents dir");
        fs::write(paths.plist_path(), current_plist(&paths)).expect("plist");
        crate::proof::prepare_key(&paths.service_root).expect("the proof key");
        let state = KernelState::default();
        let mut recorder = Recorder {
            calls: Vec::new(),
            ok: true,
            print_ok: true,
            agent: None,
        };
        let mut outcome = Some(outcome);
        let mut expected_versions = Vec::new();
        let dto = install_with_paths(
            &paths,
            &state,
            true,
            &mut || ProbeOutcome::NotRunning,
            &mut || None,
            &mut |expected: &str| {
                expected_versions.push(expected.to_string());
                outcome.take().expect("one wait")
            },
            &mut || Ok(TOKEN.to_string()),
            &mut |args: &[String]| recorder.run(args),
            UID,
        );
        assert_eq!(dto.outcome, "refused", "{kind}: {dto:?}");
        assert_eq!(dto.kind.as_deref(), Some(kind));
        assert_eq!(expected_versions, ["1.0.0"], "{kind}");
        let mut expected_calls = vec![vec!["print".to_string(), agent_target()]];
        if kind == "serviceDidNotAnswer" {
            expected_calls.push(vec!["list".to_string()]);
        }
        assert_eq!(
            recorder.calls, expected_calls,
            "{kind}: an agent this call did not start is never booted out"
        );
        if kind == "versionMismatch" {
            assert_eq!(dto.expected.as_deref(), Some("1.0.0"));
            assert_eq!(dto.observed.as_deref(), Some("0.9.0"));
        }
        fs::remove_dir_all(&root).ok();
    }
}

#[test]
fn an_install_that_finds_our_agent_still_loading_is_starting() {
    let root = temp_root("install-loaded-loading");
    let paths = pin_paths(&root);
    grant_consent(&paths.config_dir);
    seal_provenance(&paths.resource_dir, "1.0.0");
    fs::create_dir_all(&paths.launch_agents_dir).expect("launch agents dir");
    fs::write(paths.plist_path(), current_plist(&paths)).expect("plist");
    crate::proof::prepare_key(&paths.service_root).expect("the proof key");
    let state = KernelState::default();
    let mut launchd = FakeLaunchd::loaded();
    let dto = install_with_paths(
        &paths,
        &state,
        true,
        &mut || ProbeOutcome::NotRunning,
        &mut || None,
        &mut |_expected: &str| WaitOutcome::Timeout {
            waited_ms: 60_000,
            last: "no response".to_string(),
        },
        &mut || Ok(TOKEN.to_string()),
        &mut |args: &[String]| Ok(launchd.answer("install", args)),
        UID,
    );
    assert_eq!(dto.outcome, "starting", "{dto:?}");
    assert_eq!((dto.kind, dto.error), (None, None));
    let calls: Vec<Vec<String>> = launchd.calls.iter().map(|(_, call)| call.clone()).collect();
    assert_eq!(
        calls,
        vec![
            vec!["print".to_string(), agent_target()],
            vec!["list".to_string()]
        ]
    );
    assert!(launchd.loaded);
    fs::remove_dir_all(&root).ok();
}

fn install_over_a_changed_plist(name: &str, wait: WaitOutcome) -> (InstallDto, Vec<String>) {
    let (root, paths) = service_with_plist(name);
    rerank_on(&paths, true);
    let launchd = std::sync::Mutex::new(FakeLaunchd::loaded());
    let probe = launchd.lock().expect("launchd").probe();
    let mut wait = Some(wait);
    let state = KernelState::default();
    let dto = install_with_paths(
        &paths,
        &state,
        true,
        &mut || probe.clone(),
        &mut || launchd.lock().expect("launchd").listener(),
        &mut |_expected: &str| wait.take().expect("one wait"),
        &mut || Ok(TOKEN.to_string()),
        &mut |args: &[String]| Ok(launchd.lock().expect("launchd").answer("install", args)),
        UID,
    );
    assert_eq!(
        fs::read_to_string(paths.plist_path()).expect("plist"),
        current_plist(&paths),
        "{name}"
    );
    fs::remove_dir_all(&root).ok();
    let verbs = launchd
        .into_inner()
        .expect("launchd")
        .calls
        .iter()
        .map(|(_, call)| call[0].clone())
        .collect();
    (dto, verbs)
}

/// An install over our running service whose plist differs from the one
/// this app writes rewrites it and reloads the agent, so the new settings
/// run instead of waiting for a reboot.
#[test]
fn an_install_over_our_running_service_with_a_changed_plist_reloads_it() {
    let (dto, verbs) = install_over_a_changed_plist(
        "install-drift",
        WaitOutcome::Ready {
            version: "1.0.0".to_string(),
        },
    );
    assert_eq!(dto.outcome, "alreadyInstalled", "{dto:?}");
    assert_eq!(
        verbs,
        ["list", "print", "bootout", "print", "bootstrap", "list"]
    );
}

/// The reload is this call's own start, so a reloaded agent that serves
/// another version is booted out, as a fresh install's would be.
#[test]
fn an_install_whose_reloaded_agent_serves_another_version_boots_it_out() {
    let (dto, verbs) = install_over_a_changed_plist(
        "install-drift-mismatch",
        WaitOutcome::Refused(ContractError::VersionMismatch {
            expected: "1.0.0".to_string(),
            observed: "0.9.0".to_string(),
        }),
    );
    assert_eq!(dto.kind.as_deref(), Some("versionMismatch"), "{dto:?}");
    assert_eq!(
        verbs,
        ["list", "print", "bootout", "print", "bootstrap", "bootout"]
    );
}

/// Every install answer names the service's own data folder, so a refusal
/// shown in the service posture points at `.../service`, never at the app
/// kernel's folder.
#[test]
fn every_install_answer_names_the_service_data_folder() {
    let waits = [
        Some(WaitOutcome::Ready {
            version: "1.0.0".to_string(),
        }),
        Some(WaitOutcome::Timeout {
            waited_ms: 60_000,
            last: "no response".to_string(),
        }),
        None,
    ];
    for wait in waits {
        let root = temp_root("install-data-root");
        let paths = pin_paths(&root);
        let consent = wait.is_some();
        grant_consent(&paths.config_dir);
        seal_provenance(&paths.resource_dir, "1.0.0");
        let state = KernelState::default();
        let mut launchd = FakeLaunchd::unloaded();
        let mut wait = wait;
        let dto = install_with_paths(
            &paths,
            &state,
            consent,
            &mut || ProbeOutcome::NotRunning,
            &mut || None,
            &mut |_expected: &str| wait.take().expect("one wait"),
            &mut || Ok(TOKEN.to_string()),
            &mut |args: &[String]| Ok(launchd.answer("install", args)),
            UID,
        );
        assert_eq!(
            dto.data_root.as_deref(),
            Some(paths.service_root.display().to_string().as_str()),
            "{dto:?}"
        );
        fs::remove_dir_all(&root).ok();
    }
}

#[test]
fn the_pid_readers_take_exactly_one_answer_and_stay_bounded() {
    assert_eq!(sole_pid("4242\n"), Some(4242));
    assert_eq!(sole_pid("4242\n4242\n"), Some(4242));
    assert_eq!(sole_pid(""), None);
    assert_eq!(sole_pid("4242\n4243\n"), None);
    assert_eq!(sole_pid("4242\nnot a pid\n"), None);
    assert_eq!(sole_pid("-1\n"), None);
    assert_eq!(sole_pid(&"4242\n".repeat(20_000)), None);

    let row = |pid: &str, label: &str| {
        format!("PID\tStatus\tLabel\n1\t0\tcom.apple.other\n{pid}\t-15\t{label}\n")
    };
    assert_eq!(
        listed_pid(&row("4242", SERVICE_LABEL), SERVICE_LABEL),
        Some(4242)
    );
    assert_eq!(listed_pid(&row("-", SERVICE_LABEL), SERVICE_LABEL), None);
    assert_eq!(
        listed_pid(&row("4242", "com.brain.server"), SERVICE_LABEL),
        None
    );
    assert_eq!(
        listed_pid(
            &row("4242", &format!("{SERVICE_LABEL} extra")),
            SERVICE_LABEL
        ),
        None
    );
    assert_eq!(
        listed_pid(&row("4242", &format!("x{SERVICE_LABEL}")), SERVICE_LABEL),
        None
    );
    assert_eq!(listed_pid("", SERVICE_LABEL), None);
    let long = format!(
        "{}4242\t0\t{SERVICE_LABEL}\n",
        "1\t0\tcom.apple.other\n".repeat(20_000)
    );
    assert_eq!(listed_pid(&long, SERVICE_LABEL), None);
}

/// The kernel drains until its last connection closes, and the app's own
/// event stream is one, so a bootout can take longer than a few seconds.
/// The reload waits it out and starts the agent again instead of leaving
/// no service behind.
#[test]
fn a_rerank_restart_waits_out_a_slow_bootout_and_starts_the_agent_again() {
    let (root, paths) = service_with_plist("slow-bootout");
    rerank_on(&paths, true);
    let mut loaded = true;
    let mut draining = 30;
    let mut verbs = Vec::new();
    let reload = reload_service_env(
        &paths,
        &mut || Some(AGENT_PID),
        &mut |args: &[String]| {
            let verb = args.first().cloned().unwrap_or_default();
            verbs.push(verb.clone());
            let ok = match verb.as_str() {
                "print" if loaded && draining > 0 => {
                    draining -= 1;
                    true
                }
                "print" => false,
                "bootstrap" => {
                    loaded = true;
                    true
                }
                _ => true,
            };
            let stdout = if verb == "list" {
                format!("PID\tStatus\tLabel\n{AGENT_PID}\t0\t{SERVICE_LABEL}\n")
            } else {
                String::new()
            };
            Ok(LaunchctlResult {
                ok,
                stdout,
                stderr: String::new(),
            })
        },
        &mut || Ok(UID),
        &mut |_expected: &str| WaitOutcome::Ready {
            version: "1.0.0".to_string(),
        },
    );
    assert_eq!(
        reload,
        EnvReload::Answered {
            version: "1.0.0".to_string()
        }
    );
    assert_eq!(verbs.iter().filter(|verb| *verb == "bootstrap").count(), 1);
    fs::remove_dir_all(&root).ok();
}

/// A bootout launchd accepted still completes after the wait gives up, and
/// nothing starts the agent again: that is a stopped service, never a saved
/// choice with the old service still running. A bootout that never ran
/// leaves the old service as it was.
#[test]
fn a_reload_whose_bootout_outlasts_the_wait_is_stopped_not_saved() {
    assert_eq!(
        unreloaded(ServiceError::AgentStillRunning),
        EnvReload::Stopped(ServiceError::AgentStillRunning)
    );
    let refused = ServiceError::Launchctl {
        verb: "bootout".to_string(),
        stderr: "could not exec /bin/launchctl".to_string(),
    };
    assert_eq!(unreloaded(refused.clone()), EnvReload::NotReloaded(refused));
}

const OTHER_KERNEL_PID: u32 = 999;

fn ready() -> WaitOutcome {
    WaitOutcome::Ready {
        version: "1.0.0".to_string(),
    }
}

fn names_another_process(error: &ServiceError) {
    let ServiceError::PortHeld { holder } = error else {
        panic!("another process answering is a held port: {error:?}");
    };
    assert!(holder.contains("999"), "the holder is named: {holder}");
}

/// Another kernel of the sealed version on the port (an operator's own
/// service, say) is not our agent answering. The folder restart says so
/// instead of reporting a restart that did not happen.
#[test]
fn a_kickstart_answered_by_another_process_is_not_a_restart() {
    let (root, paths) = service_with_plist("kickstart-other-kernel");
    let mut launchd = FakeLaunchd::loaded();
    let restarted = kickstart_service(
        &paths,
        &mut || Some(OTHER_KERNEL_PID),
        &mut |args: &[String]| Ok(launchd.answer("kickstart", args)),
        &mut || Ok(UID),
        &mut |_expected: &str| ready(),
    );
    names_another_process(&restarted.expect_err("not our agent"));
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_rerank_restart_answered_by_another_process_is_not_applied() {
    let (root, paths) = service_with_plist("reload-other-kernel");
    rerank_on(&paths, true);
    let mut launchd = FakeLaunchd::loaded();
    let reload = reload_service_env(
        &paths,
        &mut || Some(OTHER_KERNEL_PID),
        &mut |args: &[String]| Ok(launchd.answer("reload", args)),
        &mut || Ok(UID),
        &mut |_expected: &str| ready(),
    );
    let EnvReload::Unanswered(error) = reload else {
        panic!("not our agent: {reload:?}");
    };
    names_another_process(&error);
    assert!(launchd.loaded, "our agent is left loaded");
    fs::remove_dir_all(&root).ok();
}

#[test]
fn an_install_answered_by_another_process_is_refused_and_leaves_our_agent() {
    let root = temp_root("install-other-kernel");
    let paths = pin_paths(&root);
    grant_consent(&paths.config_dir);
    seal_provenance(&paths.resource_dir, "1.0.0");
    let state = KernelState::default();
    let mut launchd = FakeLaunchd::unloaded();
    let mut token = || Ok(TOKEN.to_string());
    let dto = install_with_paths(
        &paths,
        &state,
        true,
        &mut || ProbeOutcome::NotRunning,
        &mut || Some(OTHER_KERNEL_PID),
        &mut |_expected: &str| ready(),
        &mut token,
        &mut |args: &[String]| Ok(launchd.answer("install", args)),
        UID,
    );
    assert_eq!(dto.outcome, "refused", "dto: {dto:?}");
    assert_eq!(dto.kind.as_deref(), Some("portHeld"), "dto: {dto:?}");
    assert!(
        dto.holder
            .as_deref()
            .is_some_and(|holder| holder.contains("999")),
        "dto: {dto:?}"
    );
    let verbs: Vec<&str> = launchd
        .calls
        .iter()
        .filter_map(|(_, call)| call.first().map(String::as_str))
        .collect();
    assert!(!verbs.contains(&"bootout"), "calls: {verbs:?}");
    fs::remove_dir_all(&root).ok();
}

fn timed_out() -> WaitOutcome {
    WaitOutcome::Timeout {
        waited_ms: 60_000,
        last: "no response".to_string(),
    }
}

fn listing(row: String) -> impl FnMut(&[String]) -> Result<LaunchctlResult, String> {
    move |args: &[String]| {
        let stdout = if args.first().map(String::as_str) == Some("list") {
            format!("PID\tStatus\tLabel\n{row}\n")
        } else {
            String::new()
        };
        Ok(LaunchctlResult {
            ok: args.first().map(String::as_str) != Some("print"),
            stdout,
            stderr: String::new(),
        })
    }
}

/// An agent in a crash loop, caught at a moment when launchd has started it
/// again, has a pid beside the last run's failed exit (an error exit, or an
/// abort). That is not a kernel that is still loading. A pid beside 0 (it
/// never exited) or beside our own stop or kickstart (-15, -9) is.
#[test]
fn an_agent_in_a_crash_loop_is_not_starting() {
    let (root, paths) = service_with_plist("crash-loop");
    for status in ["1", "-6", "78"] {
        let row = format!("{AGENT_PID}\t{status}\t{SERVICE_LABEL}");
        let restarted = kickstart_service(
            &paths,
            &mut || None,
            &mut listing(row.clone()),
            &mut || Ok(UID),
            &mut |_expected: &str| timed_out(),
        );
        assert!(
            !matches!(restarted, Ok(Started::Starting { .. })),
            "status {status}: {restarted:?}"
        );
        let reload = reload_service_env(
            &paths,
            &mut || None,
            &mut listing(row),
            &mut || Ok(UID),
            &mut |_expected: &str| timed_out(),
        );
        assert!(
            matches!(reload, EnvReload::Unanswered(_)),
            "status {status}: {reload:?}"
        );
    }
    for status in ["0", "-9", "-15"] {
        let row = format!("{AGENT_PID}\t{status}\t{SERVICE_LABEL}");
        let restarted = kickstart_service(
            &paths,
            &mut || None,
            &mut listing(row),
            &mut || Ok(UID),
            &mut |_expected: &str| timed_out(),
        );
        assert_eq!(
            restarted,
            Ok(Started::Starting { waited_ms: 60_000 }),
            "status {status}"
        );
    }
    fs::remove_dir_all(&root).ok();
}

/// `launchctl list` on macOS 27.3, as a VM printed it: the app's own row
/// (`application.com.stewardmem.shell.<n>.<n>`) shares the prefix with the
/// service's label. Only the exact third column names our agent.
#[test]
fn the_apps_own_launchctl_row_never_names_the_service() {
    let app_row = "455\t0\tapplication.com.stewardmem.shell.113602.113620";
    let ours = "543\t0\tcom.stewardmem.shell.service";
    let both = format!("PID\tStatus\tLabel\n{app_row}\n{ours}\n");
    assert_eq!(listed_pid(&both, SERVICE_LABEL), Some(543));
    assert_eq!(listed_status(&both, SERVICE_LABEL), Some(0));
    let app_only = format!("PID\tStatus\tLabel\n{app_row}\n");
    assert_eq!(listed_pid(&app_only, SERVICE_LABEL), None);
    assert_eq!(listed_status(&app_only, SERVICE_LABEL), None);
    let app_after = format!(
        "PID\tStatus\tLabel\n{ours}\n967\t0\tapplication.com.stewardmem.shell.113602.113620\n"
    );
    assert_eq!(listed_pid(&app_after, SERVICE_LABEL), Some(543));
}

#[test]
fn no_swapped_kernel_is_given_to_the_background_service() {
    let (root, sealed) = service_with_plist("swapped-kernel");
    let paths = ServicePaths {
        vouch: crate::signature_pins::swapped,
        ..sealed
    };
    let before = fs::read(paths.plist_path()).expect("plist");
    let mismatch = "sidecar_signature_mismatch";
    let mut recorder = Recorder::serving();
    let mut run = |args: &[String]| recorder.run(args);
    let mut uid = || panic!("a refused kernel needs no uid");
    let mut wait = |_: &str| panic!("a refused kernel is not waited for");
    let state = crate::sidecar_pins::held_child("sleep 30").0;
    let dto = install_with_paths(
        &paths,
        &state,
        true,
        &mut || ProbeOutcome::NotRunning,
        &mut || None,
        &mut wait,
        &mut || panic!("a refused kernel gets no token"),
        &mut run,
        UID,
    );
    assert_eq!(dto.outcome, "refused");
    assert_eq!(dto.kind.as_deref(), Some(mismatch));
    let told = dto.error.expect("a reason");
    assert!(told.contains("brain-server"), "{told}");
    assert!(
        sidecar::child_alive(&state),
        "the app's own kernel keeps running"
    );
    let kind = |error: ServiceError| error.kind();
    assert_eq!(
        repair_service_plist(&paths, &mut run, &mut uid).map_err(kind),
        Err(mismatch)
    );
    assert_eq!(
        kickstart_service(&paths, &mut || None, &mut run, &mut uid, &mut wait).map_err(kind),
        Err(mismatch)
    );
    let reloaded = reload_service_env(&paths, &mut || None, &mut run, &mut uid, &mut wait);
    let EnvReload::Unchanged(error) = reloaded else {
        panic!("a refused kernel is not reloaded: {reloaded:?}");
    };
    assert_eq!(error.kind(), mismatch);
    sidecar::shutdown(&state);
    assert!(recorder.calls.is_empty(), "calls: {:?}", recorder.calls);
    assert_eq!(fs::read(paths.plist_path()).expect("plist"), before);
    assert!(!paths.service_root.exists());
    fs::remove_dir_all(&root).ok();
}

#[test]
fn the_search_models_answer_reloads_a_service_once_and_only_when_it_must() {
    for whole in [true, false] {
        let root = temp_root("search-model-plist");
        let paths = pin_paths(&root);
        if !whole {
            fs::remove_dir_all(hub_in(&root.join("home"))).expect("no model");
        }
        save_posture(&paths.config_dir, &Posture::BackgroundService).expect("posture");
        crate::proof::prepare_key(&paths.service_root).expect("key");
        let earlier = install_plist(&paths, &paths.sidecar);
        let launch = || {
            let mut recorder = Recorder::always_ok();
            let repaired = repair_service_plist(
                &paths,
                &mut |args: &[String]| recorder.run(args),
                &mut || Ok(UID),
            );
            let held = fs::read_to_string(paths.plist_path())
                .expect("plist")
                .contains("<key>BRAIN_MODEL_DOWNLOAD</key>\n        <string>off</string>");
            let reloads = recorder
                .calls
                .iter()
                .filter(|call| call.first().is_some_and(|verb| verb == "bootstrap"))
                .count();
            (matches!(repaired, Ok(PlistRepair::Current)), reloads, held)
        };
        if whole {
            assert_eq!(launch(), (true, 0, false), "it works, so it is left alone");
            assert_eq!(fs::read(paths.plist_path()).expect("plist"), earlier);
        } else {
            assert_eq!(launch(), (false, 1, true), "the key goes in once");
            assert_eq!(launch(), (true, 0, true));
        }
        let marker = paths.config_dir.join(crate::search_model::MARKER);
        crate::choice::store(&marker, true).expect("yes");
        assert_eq!(launch(), (whole, usize::from(!whole), false), "{whole}");
        assert_eq!(launch(), (true, 0, false), "{whole}");
        fs::remove_dir_all(&root).ok();
    }
}
