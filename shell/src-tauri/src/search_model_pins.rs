use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};

use crate::choice::{self, Outcome};
use crate::search_model::{
    MARKER, MODEL_BYTES, MODEL_HOST, REPO, SWITCH, allow, hold_back, hub_in, is_whole, needs_a_yes,
    status_of,
};
use crate::sidecar::{SidecarCommand, command_spec};
use crate::surface_pins::scratch;

pub(crate) const FILES: [&str; 3] = ["config.json", "tokenizer.json", "model.safetensors"];

pub(crate) fn on_disk(hub: &Path, files: &[&str]) {
    let repo = hub.join("models--minishlab--potion-retrieval-32M");
    let snapshot = repo.join("snapshots/0a1b");
    fs::create_dir_all(&snapshot).expect("snapshot");
    fs::create_dir_all(repo.join("refs")).expect("refs");
    fs::write(repo.join("refs/main"), "0a1b").expect("ref");
    for file in files {
        fs::write(snapshot.join(file), "x").expect("a model file");
    }
}

fn plain() -> SidecarCommand {
    command_spec(
        Path::new("/A/brain-server"),
        Path::new("/d"),
        Path::new("/d/auth-token"),
    )
}

fn added(config: &Path, hub: &Path) -> Vec<(String, String)> {
    let (before, spec) = (plain(), hold_back(plain(), config, Some(hub)));
    assert_eq!(spec.env[..before.env.len()], before.env[..], "nothing else");
    spec.env[before.env.len()..].to_vec()
}

fn off() -> Vec<(String, String)> {
    vec![("BRAIN_MODEL_DOWNLOAD".to_string(), "off".to_string())]
}

#[test]
fn the_kernel_may_download_only_after_a_yes() {
    let config = scratch("search-config");
    let hub = hub_in(&scratch("search-home"));
    assert_eq!(added(&config, &hub), off(), "nobody was asked yet");
    for unclear in ["", "yes", r#"{"enabled":false}"#, r#"{"enabled":"true"}"#] {
        fs::write(config.join(MARKER), unclear).expect("marker");
        assert_eq!(added(&config, &hub), off(), "{unclear:?} is no yes");
    }
    choice::store(&config.join(MARKER), true).expect("yes");
    assert_eq!(added(&config, &hub), []);
}

#[test]
fn a_mac_with_the_whole_model_is_never_asked() {
    let config = scratch("search-whole-config");
    for files in [&[][..], &FILES[..1], &FILES[..2], &FILES[1..]] {
        let hub = hub_in(&scratch("search-part"));
        on_disk(&hub, files);
        assert!(!is_whole(&hub), "{files:?}");
        assert!(status_of("app", &config, Some(&hub)).asks, "{files:?}");
    }
    let hub = hub_in(&scratch("search-whole"));
    on_disk(&hub, &FILES);
    for posture in ["app", "service", "external"] {
        assert!(!status_of(posture, &config, Some(&hub)).asks, "{posture}");
    }
    assert_eq!(added(&config, &hub), [], "and its kernel starts as before");
    assert!(needs_a_yes(&config, None), "no home folder is no model");
}

#[test]
fn the_external_run_mode_is_never_asked_and_never_touched() {
    let config = scratch("search-external");
    let hub = hub_in(&scratch("search-external-home"));
    let status = status_of("external", &config, Some(&hub));
    assert_eq!((status.asks, status.owned), (false, false));
    let restarted = Cell::new(false);
    let outcome = allow("external", &config, || {
        restarted.set(true);
        done("restarted")
    });
    assert_eq!(outcome.outcome, "refused");
    assert!(!restarted.get() && !config.join(MARKER).exists());
}

fn done(outcome: &str) -> Outcome {
    Outcome {
        outcome: outcome.to_string(),
        posture: None,
        detail: None,
        error: None,
    }
}

#[test]
fn a_yes_is_kept_before_the_restart_and_after_a_failed_one() {
    let config = scratch("search-yes");
    let hub = hub_in(&scratch("search-yes-home"));
    for posture in ["app", "service"] {
        fs::remove_file(config.join(MARKER)).ok();
        assert!(status_of(posture, &config, Some(&hub)).asks);
        let outcome = allow(posture, &config, || {
            assert!(choice::read(&config.join(MARKER)), "kept first");
            done("failed")
        });
        assert_eq!(outcome.outcome, "failed");
        assert!(
            !status_of(posture, &config, Some(&hub)).asks,
            "no second question"
        );
        let again = allow(posture, &config, || done("restarted"));
        assert_eq!(again.outcome, "restarted", "the button starts it again");
    }
    let nowhere = config.join("missing");
    let outcome = allow("app", &nowhere, || panic!("nothing was kept"));
    assert_eq!(outcome.outcome, "failed");
    assert!(outcome.error.is_some());
}

#[test]
fn both_run_modes_and_both_editions_hold_the_download_back() {
    let spawn = include_str!("sidecar.rs")
        .split("fn spawn_kernel(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("the spawn");
    let at = |part: &str| spawn.find(part).unwrap_or_else(|| panic!("{part}"));
    let held = at("hold_back(spec, &paths.config_dir, hub.as_deref())");
    assert!(held < at("on_own_port("), "the store edition's kernel too");
    assert!(held < at("open_log("), "before the kernel starts");
    let status = status_of("app", &PathBuf::from("/nowhere"), None);
    assert_eq!((status.bytes, status.host), (MODEL_BYTES, MODEL_HOST));
    let expected = if cfg!(feature = "mas") {
        PathBuf::from("/d/models/huggingface/hub")
    } else {
        hub_in(&std::env::home_dir().expect("home"))
    };
    let hub = crate::search_model::hub_of_the_apps_kernel(Path::new("/d"));
    assert_eq!(hub, Some(expected));
}

#[test]
fn the_documents_name_the_size_the_app_names() {
    let size = format!("about {} MB", (MODEL_BYTES + 500_000) / 1_000_000);
    for document in [
        include_str!("../../../docs/APP_STORE_REVIEW.md"),
        include_str!("../../../docs/shell.md"),
    ] {
        assert!(document.contains(&size) && document.contains(MODEL_HOST));
    }
    let receipt = include_str!("../privacy/permission-receipt.json");
    assert!(
        receipt.contains(MARKER),
        "the marker is one of its settings"
    );
}

#[test]
fn the_kernel_and_the_app_mean_the_same_switch_and_the_same_model() {
    let kernel = include_str!("../../../src/embed.rs");
    let config = include_str!("../../../src/config.rs");
    let switch = format!("DOWNLOAD_SWITCH: &str = \"{}\"", SWITCH.0);
    assert!(kernel.contains(&switch));
    let list = kernel
        .split("STATIC_MODEL_FILES")
        .nth(1)
        .and_then(|rest| rest.split(';').nth(1))
        .expect("the kernel's list");
    for file in FILES {
        assert!(list.contains(&format!("\"{file}\"")), "{file}");
    }
    let id = REPO.trim_start_matches("models--").replace("--", "/");
    assert!(config.contains(&format!("MODEL_ID: &str = \"{id}\"")));
    let section = include_str!("../../src/lib/components/settings/model-section.svelte");
    let named = "model_download_not_allowed";
    assert!(kernel.contains(named) && section.contains(named));
}
