use std::collections::BTreeSet;

use super::resident::{Close, close_policy, quit_label, resident_default, tray_items};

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
