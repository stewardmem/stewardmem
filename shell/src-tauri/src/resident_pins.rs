use std::collections::BTreeSet;

use super::resident::{Close, close_policy, job_line, quit_label, resident_default, tray_items};
use crate::jobs::Job;

#[test]
fn the_store_channel_hides_and_says_so_the_first_time() {
    assert_eq!(close_policy("mas", true, false), Close::Tell);
    assert_eq!(close_policy("mas", true, true), Close::Hide);
    assert_eq!(close_policy("mas", false, false), Close::Quit);
    assert_eq!(close_policy("mas", false, true), Close::Quit);
}

#[test]
fn the_direct_channel_hides_without_a_sentence() {
    assert_eq!(close_policy("direct", true, false), Close::Hide);
    assert_eq!(close_policy("direct", true, true), Close::Hide);
    assert_eq!(close_policy("direct", false, false), Close::Quit);
    assert_eq!(close_policy("direct", false, true), Close::Quit);
}

#[test]
fn a_channel_it_does_not_know_quits() {
    assert_eq!(close_policy("direct", true, true), Close::Hide);
    assert_eq!(close_policy("linux", true, false), Close::Quit);
    assert_eq!(close_policy("", true, true), Close::Quit);
}

#[test]
fn resident_is_the_default_on_both_channels_only() {
    assert!(resident_default("mas"));
    assert!(resident_default("direct"));
    assert!(!resident_default("linux"));
    assert!(!resident_default(""));
}

#[test]
fn the_tray_holds_exactly_four_items_and_none_writes() {
    for holds in [true, false] {
        let items = tray_items(holds);
        let ids: Vec<&str> = items.iter().map(|item| item.id).collect();
        assert_eq!(ids, ["show", "job", "settings", "quit"]);
        let enabled: Vec<bool> = items.iter().map(|item| item.enabled).collect();
        assert_eq!(enabled, [true, false, true, true]);
        assert_eq!(items[1].label, "No activity");
        assert_eq!(items[3].label, quit_label(holds));
    }
}

fn running(kind: &str, state: &str, phase: &str, total: u64) -> Job {
    Job {
        id: "3f2c8a91-5b7e-4d0a-9c16-2e8f4b7a0d53".to_string(),
        kind: kind.to_string(),
        state: state.to_string(),
        phase: phase.to_string(),
        done: 12,
        total,
        message: "Plant the beans in May.".to_string(),
        source: "shell".to_string(),
        error: String::new(),
        created_at: 1,
        updated_at: 1,
        finished_at: None,
    }
}

#[test]
fn the_tray_says_what_the_page_says_and_nothing_a_record_holds() {
    assert_eq!(job_line(None), "No activity");
    for (kind, state, phase, total, line) in [
        (
            "import",
            "running",
            "knowledge",
            40,
            "Import · knowledge: 12 of 40",
        ),
        ("reindex", "running", "embedding", 0, "Reindex · embedding"),
        ("coding", "running", "", 40, "Coding · Running"),
        (
            "coding",
            "running",
            "Plant the beans",
            40,
            "Coding · Running",
        ),
        ("import", "queued", "knowledge", 40, "Import · Queued"),
        (
            "coding",
            "waiting_approval",
            "working",
            40,
            "Coding · Waiting for approval",
        ),
    ] {
        assert_eq!(job_line(Some(&running(kind, state, phase, total))), line);
    }
}

#[test]
fn the_tray_uses_the_words_of_the_page() {
    let words: serde_json::Value =
        serde_json::from_str(include_str!("../../src/lib/i18n/en.json")).expect("the catalog");
    let word = |key: String| words[key.as_str()].as_str().expect("a word").to_owned();
    for kind in ["import", "reindex", "coding"] {
        for state in ["queued", "running", "waiting_approval"] {
            let line = job_line(Some(&running(kind, state, "", 0)));
            let kind = word(format!("jobs.kind.{kind}"));
            let state = word(format!("jobs.state.{state}"));
            assert_eq!(line, format!("{kind} · {state}"));
        }
    }
    let progress = word("jobs.progress".to_owned())
        .replace("{phase}", "knowledge")
        .replace("{done}", "12")
        .replace("{total}", "40");
    let line = job_line(Some(&running("import", "running", "knowledge", 40)));
    assert_eq!(line, format!("Import · {progress}"));
}

#[test]
fn quit_says_whether_the_memory_stops() {
    assert_eq!(quit_label(true), "Quit and Stop Memory");
    assert_eq!(quit_label(false), "Quit (Memory Keeps Running)");
}

fn command_body(name: &str) -> &'static str {
    let lib: &'static str = include_str!("lib.rs");
    let start = lib
        .find(&format!("async fn {name}("))
        .unwrap_or_else(|| panic!("{name} is not a command in lib.rs"));
    let rest = &lib[start..];
    let end = rest
        .find("\n}\n")
        .unwrap_or_else(|| panic!("{name} has no end in lib.rs"));
    &rest[..end]
}

#[test]
fn every_command_that_moves_the_kernel_refreshes_the_quit_label() {
    for name in [
        "kernel_status",
        "kernel_start",
        "service_install",
        "service_uninstall",
    ] {
        assert!(
            command_body(name).contains("resident::refresh_quit(&app)"),
            "{name} changes who holds the kernel, so it refreshes the tray's Quit label"
        );
    }
}

#[test]
fn the_page_can_make_no_tray_item() {
    let manifests: serde_json::Value =
        serde_json::from_str(include_str!("../gen/schemas/acl-manifests.json")).expect("acl");
    let commands: BTreeSet<String> = manifests["core:tray"]["default_permission"]["permissions"]
        .as_array()
        .expect("the tray's default set")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(|allow| format!("core:tray:{}", allow.replacen("allow-", "deny-", 1)))
        .collect();
    assert!(commands.len() >= 16, "{commands:?}");
    let capability: serde_json::Value =
        serde_json::from_str(include_str!("../capabilities/main.json")).expect("capability");
    let granted: Vec<&str> = capability["permissions"]
        .as_array()
        .expect("permissions")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    let denied: BTreeSet<String> = granted
        .iter()
        .filter(|permission| permission.starts_with("core:tray:"))
        .map(|permission| (*permission).to_owned())
        .collect();
    assert_eq!(denied, commands);
}
