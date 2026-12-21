use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;

use crate::lines::{Line, MAX_LINE_BYTES};
use crate::term::{self, Field, Next, REGISTRY, TermError, TermEvent, Terminal};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("term-pins-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn standin(dir: &Path, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("standin.sh");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

fn started(terminal: &Terminal, program: &Path) -> (u64, mpsc::Receiver<TermEvent>) {
    let (tx, rx) = mpsc::channel();
    let run = terminal
        .start("standin", program, &[], move |event| {
            tx.send(event).ok();
        })
        .expect("start");
    (run, rx)
}

fn until_end(rx: &mpsc::Receiver<TermEvent>) -> Vec<TermEvent> {
    let mut events = Vec::new();
    while let Ok(event) = rx.recv_timeout(Duration::from_secs(10)) {
        let last = matches!(event, TermEvent::Exited { .. } | TermEvent::Dead { .. });
        events.push(event);
        if last {
            break;
        }
    }
    events
}

fn text(run: u64, text: &str) -> TermEvent {
    TermEvent::Text {
        run,
        text: text.to_string(),
    }
}

fn begun(run: u64) -> TermEvent {
    TermEvent::Started {
        run,
        command: "standin".to_string(),
    }
}

#[test]
fn an_over_cap_line_is_cut_with_a_named_error() {
    let dir = scratch("over-cap");
    let program = standin(
        &dir,
        &format!(
            "head -c {} /dev/zero | tr '\\0' a; echo; echo after",
            MAX_LINE_BYTES + 1
        ),
    );
    let terminal = Terminal::default();
    let (run, rx) = started(&terminal, &program);
    let events = until_end(&rx);
    assert_eq!(
        events,
        vec![
            begun(run),
            TermEvent::Cut {
                run,
                code: "term_line_over_cap"
            },
            text(run, "after"),
            TermEvent::Exited { run, status: 0 },
        ]
    );
    assert_eq!(
        term::shown(7, Line::OverCap),
        TermEvent::Cut {
            run: 7,
            code: "term_line_over_cap"
        }
    );
    assert_eq!(TermError::LineOverCap.code(), "term_line_over_cap");
    std::fs::remove_dir_all(&dir).expect("clean up");
}

#[test]
fn a_dead_child_names_the_fault_and_the_next_action() {
    let dir = scratch("dead");
    let terminal = Terminal::default();

    let killed = standin(&dir, "echo before; kill -9 $$");
    let (run, rx) = started(&terminal, &killed);
    assert_eq!(
        until_end(&rx),
        vec![
            begun(run),
            text(run, "before"),
            TermEvent::Dead {
                run,
                code: "term_child_dead",
                fault: "signal_9".to_string(),
                next: Next::Reinstall,
            },
        ]
    );

    let crashed = standin(&dir, "kill -TERM $$");
    let (run, rx) = started(&terminal, &crashed);
    assert_eq!(
        until_end(&rx),
        vec![
            begun(run),
            TermEvent::Dead {
                run,
                code: "term_child_dead",
                fault: "signal_15".to_string(),
                next: Next::RunAgain,
            },
        ]
    );

    let answered = standin(&dir, "echo refused; exit 3");
    let (run, rx) = started(&terminal, &answered);
    assert_eq!(
        until_end(&rx),
        vec![
            begun(run),
            text(run, "refused"),
            TermEvent::Exited { run, status: 3 }
        ],
        "a program that answers with its own code is not dead"
    );
    std::fs::remove_dir_all(&dir).expect("clean up");
}

#[test]
fn a_stdin_write_to_a_dead_child_refuses_by_name() {
    let dir = scratch("stdin");
    let terminal = Terminal::default();
    assert_eq!(terminal.send("hello"), Err(TermError::ChildDead));
    assert_eq!(TermError::ChildDead.code(), "term_child_dead");

    let program = standin(&dir, "read line; echo \"got $line\"");
    let (run, rx) = started(&terminal, &program);
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(begun(run)));
    assert_eq!(terminal.send("two\nlines"), Err(TermError::ParamInvalid));
    assert_eq!(
        terminal.send(&"a".repeat(MAX_LINE_BYTES + 1)),
        Err(TermError::LineOverCap)
    );
    assert_eq!(terminal.send("hello"), Ok(()));
    assert_eq!(
        until_end(&rx),
        vec![text(run, "got hello"), TermEvent::Exited { run, status: 0 }]
    );
    assert_eq!(terminal.send("again"), Err(TermError::ChildDead));
    std::fs::remove_dir_all(&dir).expect("clean up");
}

#[test]
fn the_registry_refuses_an_unnamed_command() {
    for name in [
        "",
        "sh",
        "/bin/sh",
        "bash -c ls",
        "gjc",
        "brain-afm",
        "brain-server",
        "kernel_version; rm -rf ~",
        "KERNEL_VERSION",
    ] {
        assert_eq!(
            term::entry(name).map(|entry| entry.name),
            Err(TermError::CommandUnknown),
            "{name}"
        );
    }
    assert_eq!(TermError::CommandUnknown.code(), "term_command_unknown");

    let version = term::entry("kernel_version").expect("kernel_version");
    assert_eq!(version.argv(""), Ok(vec!["--version".to_string()]));
    for param in ["--import", "x", "--re-embed potion"] {
        assert_eq!(version.argv(param), Err(TermError::ParamInvalid), "{param}");
    }

    let speech = term::entry("speech_status").expect("speech_status");
    assert_eq!(
        speech.argv("nl-NL"),
        Ok(vec![
            "status".to_string(),
            "--locale".to_string(),
            "nl-NL".to_string()
        ])
    );
    for param in ["", "--file", "en;rm", "en US", "-en"] {
        assert_eq!(speech.argv(param), Err(TermError::ParamInvalid), "{param}");
    }
    assert_eq!(
        speech.argv("listen").map(|argv| argv[..2].to_vec()),
        Ok(vec!["status".to_string(), "--locale".to_string()]),
        "a parameter is the language's value and never moves the subcommand"
    );
    assert_eq!(TermError::ParamInvalid.code(), "term_param_invalid");
}

#[test]
fn a_json_body_renders_its_fields_not_its_raw_line() {
    let dir = scratch("json");
    let program = standin(
        &dir,
        r#"echo '{"phase":"knowledge","count":3,"error":""}'; echo plain"#,
    );
    let terminal = Terminal::default();
    let (run, rx) = started(&terminal, &program);
    let field = |name: &str, value: &str| Field {
        name: name.to_string(),
        value: value.to_string(),
    };
    assert_eq!(
        until_end(&rx),
        vec![
            begun(run),
            TermEvent::Fields {
                run,
                fields: vec![
                    field("count", "3"),
                    field("error", ""),
                    field("phase", "knowledge")
                ],
            },
            text(run, "plain"),
            TermEvent::Exited { run, status: 0 },
        ]
    );
    assert_eq!(
        term::shown(1, Line::Text("[1,2]".to_string())),
        text(1, "[1,2]"),
        "only an object has fields"
    );
    std::fs::remove_dir_all(&dir).expect("clean up");
}

fn external_bins(config: &str) -> Vec<String> {
    let config: Value = serde_json::from_str(config).expect("config");
    config["bundle"]["externalBin"]
        .as_array()
        .expect("externalBin")
        .iter()
        .map(|bin| bin.as_str().expect("bin").to_string())
        .collect()
}

#[test]
fn the_registry_runs_only_what_the_bundle_ships_in_both_channels() {
    let direct = external_bins(include_str!("../tauri.macos.conf.json"));
    let store = external_bins(include_str!("../tauri.appstore.conf.json"));
    let store_release = include_str!("../../../scripts/release-app-store.sh");
    assert!(!REGISTRY.is_empty());
    for entry in &REGISTRY {
        let bin = format!("binaries/{}", entry.program);
        assert!(
            direct.contains(&bin),
            "{} ships in the direct app",
            entry.name
        );
        assert!(
            store.contains(&bin),
            "{} ships in the store app",
            entry.name
        );
        assert!(
            !store_release.contains(&format!("mv \"$APP/Contents/MacOS/{}\"", entry.program)),
            "{} stays beside the app's executable in the store app",
            entry.name
        );
        assert_ne!(entry.program, "gjc", "the package is losing gjc");
    }
}

#[test]
fn the_program_gets_none_of_the_app_environment() {
    assert!(std::env::var("HOME").is_ok(), "the test process has a HOME");
    let dir = scratch("env");
    let program = standin(&dir, "echo \"home=${HOME:-none}\"");
    let terminal = Terminal::default();
    let (run, rx) = started(&terminal, &program);
    assert!(until_end(&rx).contains(&text(run, "home=none")));
    std::fs::remove_dir_all(&dir).expect("clean up");
}

#[test]
fn a_stopped_run_says_nothing_more_and_a_new_run_stops_the_last() {
    let dir = scratch("stop");
    let program = standin(&dir, "echo first; exec sleep 5");
    let terminal = Terminal::default();

    let (run, rx) = started(&terminal, &program);
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(begun(run)));
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)),
        Ok(text(run, "first"))
    );
    assert_eq!(terminal.stop(), Some(run));
    assert!(
        rx.recv_timeout(Duration::from_secs(1)).is_err(),
        "nothing after a stop"
    );
    assert_eq!(terminal.send("late"), Err(TermError::ChildDead));
    assert_eq!(terminal.stop(), None);

    let (first, _first_events) = started(&terminal, &program);
    let (second, rx) = started(&terminal, &program);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)),
        Ok(TermEvent::Stopped { run: first })
    );
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(begun(second)));
    assert_eq!(terminal.stop(), Some(second));
    std::fs::remove_dir_all(&dir).expect("clean up");
}
