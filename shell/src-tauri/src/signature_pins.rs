use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use brain_shell_native::Signature;

use crate::sidecar::{self, AppPaths, KernelState, SIDECAR_NAME};
use crate::signature::{self, PROGRAMS, Refusal, Refused};
use crate::talk::HELPER;

const STORE: bool = cfg!(feature = "mas");

pub(crate) fn swapped(_: &Path) -> Result<(), Refusal> {
    Err(Refusal::Mismatch {
        artifact: SIDECAR_NAME,
    })
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sig-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("scratch");
        Self(dir)
    }

    fn hold(&self, place: &str) -> PathBuf {
        let path = self.0.join(place);
        fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
        fs::write(&path, "#!/bin/sh\n").expect("program");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

#[test]
fn a_same_version_swap_trips_the_signature_gate() {
    let scratch = Scratch::new("swap");
    let paths = AppPaths {
        resource_dir: scratch.0.join("resources"),
        data_root: scratch.0.join("kernel"),
        config_dir: scratch.0.join("config"),
        sidecar: scratch.hold(SIDECAR_NAME),
        vouch: swapped,
    };
    let sealed = sidecar::Provenance {
        kernel_version: "1.0.0".to_string(),
        x_api_version: "1.0.0".to_string(),
    };
    let state = KernelState::default();
    let mut token = || panic!("a refused start asks for no token");
    let refused = sidecar::prepare_start(&paths, true, &mut token).expect_err("a swapped kernel");
    assert_eq!(refused.kind(), "sidecar_signature_mismatch");
    let dto = sidecar::start_own_with(&paths, &state, &sealed, true, 200, &[], &mut token);
    assert_eq!(dto.state, "refused");
    assert_eq!(dto.kind.as_deref(), Some("sidecar_signature_mismatch"));
    let told = refused.to_string();
    assert!(
        told.contains(SIDECAR_NAME) && told.contains("install the app again"),
        "{told}"
    );
    assert!(!sidecar::child_alive(&state));
    assert!(!paths.data_root.exists() && !paths.config_dir.exists());
    assert!(paths.sidecar.is_file(), "a refusal removes nothing");
}

#[test]
fn every_answer_of_the_kit_is_one_outcome() {
    let artifact = "shell-talk";
    for (answer, outcome) in [
        (Ok(Signature::Valid), Ok(())),
        (Ok(Signature::NoTeam), Ok(())),
        (Ok(Signature::Wrong), Err(Refusal::Mismatch { artifact })),
        (
            Ok(Signature::Unreadable),
            Err(Refusal::Unreadable { artifact }),
        ),
        (
            Err("native_unavailable".into()),
            Err(Refusal::Unreadable { artifact }),
        ),
        (Err("unsupported_platform".into()), Ok(())),
    ] {
        assert_eq!(
            signature::judged(artifact, answer.clone()),
            outcome,
            "{answer:?}"
        );
    }
    assert_eq!(
        Refusal::Missing.code("talk_unavailable"),
        "talk_unavailable"
    );
    let unreadable = Refusal::Unreadable { artifact };
    assert_eq!(
        unreadable.code("talk_unavailable"),
        "sidecar_signature_unreadable"
    );
    assert!(unreadable.to_string().contains(artifact));
}

#[test]
fn an_app_no_team_signed_starts() {
    let scratch = Scratch::new("no-team");
    assert_eq!(signature::kernel(&scratch.hold(SIDECAR_NAME)), Ok(()));
    #[cfg(target_os = "macos")]
    assert_eq!(
        brain_shell_native::signature_check("/bin/ls", "com.apple.ls"),
        Ok(Signature::NoTeam)
    );
}

#[test]
fn a_helper_is_checked_once_and_a_refused_one_every_time() {
    let used = Mutex::new(Vec::new());
    let asked = Cell::new(0);
    let ask = |name, answer| {
        signature::once(&used, name, || {
            asked.set(asked.get() + 1);
            answer
        })
    };
    let refused = Err(Refusal::Mismatch { artifact: HELPER });
    assert_eq!(ask(HELPER, refused), refused);
    assert_eq!(ask(HELPER, refused), refused);
    assert_eq!(asked.get(), 2);
    assert_eq!(ask(HELPER, Ok(())), Ok(()));
    assert_eq!(ask(HELPER, refused), Ok(()));
    assert_eq!(asked.get(), 3);
    assert_eq!(ask(SIDECAR_NAME, refused), refused);
}

#[test]
fn each_refused_program_is_named_after_a_start() {
    let scratch = Scratch::new("named");
    let app = scratch.0.join("Contents/MacOS");
    let afm = if STORE {
        "Contents/Helpers/brain-afm.app/Contents/MacOS/brain-afm"
    } else {
        "Contents/MacOS/brain-afm"
    };
    for place in [
        "Contents/MacOS/brain-server",
        "Contents/MacOS/shell-talk",
        afm,
    ] {
        scratch.hold(place);
    }
    let asked = RefCell::new(Vec::new());
    let refused = signature::refused_in(&app, &|path, signed| {
        assert!(Path::new(path).is_file(), "{path}");
        asked.borrow_mut().push(signed.to_string());
        Ok(match signed {
            "shell-talk" => Signature::Unreadable,
            SIDECAR_NAME => Signature::Valid,
            _ => Signature::Wrong,
        })
    });
    asked.borrow_mut().sort();
    let afm = if STORE {
        "com.stewardmem.shell.mas.afm"
    } else {
        "brain-afm"
    };
    let mut expected = [SIDECAR_NAME, afm, "shell-talk"];
    expected.sort_unstable();
    assert_eq!(*asked.borrow(), expected);
    let told = |program, code| Refused { program, code };
    assert_eq!(refused.len(), 2);
    assert!(refused.contains(&told("shell-talk", "sidecar_signature_unreadable")));
    assert!(refused.contains(&told("brain-afm", "sidecar_signature_mismatch")));
}

#[test]
fn the_names_are_the_ones_the_signing_lanes_write() {
    let names: Vec<_> = PROGRAMS.iter().map(|program| program.name).collect();
    let bundle: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.macos.conf.json")).expect("json");
    let bundled = bundle["bundle"]["externalBin"].as_array().expect("a list");
    let store = include_str!("../../../scripts/release-app-store.sh");
    let mut shipped: Vec<_> = bundled
        .iter()
        .filter_map(|path| path.as_str()?.strip_prefix("binaries/"))
        .filter(|name| !STORE || !store.contains(&format!("rm -f \"$APP/Contents/MacOS/{name}\"")))
        .collect();
    shipped.sort_unstable();
    let mut named = names.clone();
    named.sort_unstable();
    assert_eq!(named, shipped);
    for program in PROGRAMS {
        let moved = STORE && program.name == "brain-afm";
        assert_eq!(program.signed == program.name, !moved, "{}", program.name);
        assert_eq!(program.place == program.name, !moved, "{}", program.name);
        if moved {
            assert!(store.contains(&format!("HELPER_BUNDLE_ID=\"{}\"", program.signed)));
            assert!(store.contains("HELPER=\"$APP/Contents/Helpers/brain-afm.app\""));
        }
    }
    let seal = include_str!("../../../scripts/seal-talk-in-app.sh");
    for lane in [store, seal] {
        let renames = lane
            .lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .any(|line| line.contains("--identifier") || line.contains("--prefix"));
        assert!(!renames, "a lane signs a program under a name of its own");
    }
}

#[test]
fn every_bundled_program_is_started_through_one_check() {
    let source = |file: &str| {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file);
        fs::read_to_string(path).expect("source")
    };
    let mut starts = Vec::new();
    let mut finds = Vec::new();
    for entry in fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("src")).expect("src") {
        let file = entry
            .expect("entry")
            .file_name()
            .into_string()
            .expect("name");
        if !file.ends_with(".rs") || file.ends_with("_pins.rs") {
            continue;
        }
        let text = source(&file);
        let code = text
            .split("#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or_default();
        let count = |what: &str| code.matches(what).count();
        if count("Command::new(") > 0 {
            starts.push((file.clone(), count("Command::new(")));
        }
        if count("env::current_exe()") > 0 {
            finds.push((file, count("env::current_exe()")));
        }
    }
    starts.sort();
    finds.sort();
    let listed = |files: &[(&str, usize)]| -> Vec<(String, usize)> {
        files
            .iter()
            .map(|(file, count)| (file.to_string(), *count))
            .collect()
    };
    assert_eq!(
        starts,
        listed(&[
            ("capabilities.rs", 1),
            ("detect.rs", 1),
            ("import.rs", 1),
            ("rerank.rs", 2),
            ("service.rs", 3),
            ("sidecar.rs", 1),
            ("talk.rs", 1),
            ("term.rs", 1),
        ])
    );
    assert_eq!(
        finds,
        listed(&[("service.rs", 1), ("sidecar.rs", 1), ("signature.rs", 1)])
    );
    for (file, asked) in [
        ("import.rs", "signature::program(sidecar::SIDECAR_NAME)"),
        ("lib.rs", "signature::program(sidecar::SIDECAR_NAME)"),
        ("service.rs", "vouch: signature::kernel,"),
        ("sidecar.rs", "vouch: signature::kernel,"),
        ("talk.rs", "signature::program(HELPER)"),
        ("term.rs", "signature::program(entry.program)"),
    ] {
        assert_eq!(source(file).matches(asked).count(), 1, "{file}");
    }
}
