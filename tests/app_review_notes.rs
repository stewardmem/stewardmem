use std::path::Path;

use serde_json::Value;

const NOTES: &str = "docs/APP_STORE_REVIEW.md";
const CLAUSES: [&str; 7] = [
    "2.4.5 (iii)",
    "2.5.2",
    "2.5.14",
    "5.1.1 (i)",
    "5.1.1 (iii)",
    "5.1.1 (iv)",
    "5.1.2 (i)",
];

fn read(path: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path))
        .unwrap_or_else(|error| panic!("{path}: {error}"))
}

fn json(path: &str) -> Value {
    serde_json::from_str(&read(path)).unwrap_or_else(|error| panic!("{path}: {error}"))
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn section(clause: &str) -> String {
    let notes = read(NOTES);
    let found: Vec<&str> = notes
        .split("\n## ")
        .skip(1)
        .filter(|part| part.starts_with(&format!("{clause}: ")))
        .collect();
    assert_eq!(found.len(), 1, "one section for {clause}");
    one_line(found[0])
}

fn says(clause: &str, sentence: &str) {
    assert!(
        section(clause).contains(sentence),
        "{clause} does not say: {sentence}"
    );
}

fn strings() -> serde_json::Map<String, Value> {
    match json("shell/src/lib/i18n/en.json") {
        Value::Object(strings) => strings,
        other => panic!("the catalog is no object: {other}"),
    }
}

fn string(key: &str) -> String {
    strings()[key].as_str().expect("a string").to_string()
}

#[test]
fn each_clause_has_its_section_in_order() {
    let notes = read(NOTES);
    let named: Vec<&str> = notes
        .lines()
        .filter_map(|line| line.strip_prefix("## "))
        .filter(|title| title.starts_with(|first: char| first.is_ascii_digit()))
        .filter_map(|title| title.split_once(": "))
        .map(|(clause, _)| clause)
        .collect();
    assert_eq!(named, CLAUSES);
    assert!(read("docs/SUMMARY.md").contains("](APP_STORE_REVIEW.md)"));
}

#[test]
fn the_resident_app_is_told_as_the_app_tells_it() {
    let clause = "2.4.5 (iii)";
    says(clause, "Nothing starts at login");
    says(clause, &format!("**{}**", string("settings.menubar.label")));
    says(clause, &format!("\"{}\"", string("resident.notice.title")));
    says(clause, &format!("\"{}\"", string("resident.notice.body")));
    says(clause, "\"Quit and Stop Memory\"");
    says(clause, "keeps it in the login keychain");
    says(clause, &format!("**{}**", string("settings.token.rotate")));
    says(clause, "forget it when the memory service stops");
}

#[test]
fn a_picked_folder_is_described_with_the_access_its_bookmark_gives() {
    let kit = read("shell-macos/Sources/ShellNativeKit/Bookmarks.swift");
    let core = one_line(&read("shell/src-tauri/src/grants.rs"));
    let clause = "2.5.2";
    says(clause, "a project's bookmark allows reading and writing");
    assert_eq!(
        section(clause).contains("a folder picked only for reading allows only reading"),
        kit.contains("securityScopeAllowOnlyReadAccess")
            && core.contains("root, kind == Kind::Workspace)")
    );
    assert_eq!(
        section(clause).contains("gives back the wider access that came with the panel"),
        core.contains("kit.give_back(&panel)")
    );
    let page = read("shell/src/lib/components/settings/privacy-section.svelte");
    assert_eq!(
        section(clause).contains("This edition asks for no such folder today"),
        page.contains("add={channel === 'direct' ? 'workspace' : null}")
    );
    says(
        clause,
        &format!("**{}**", string("settings.projects.heading")),
    );
    let projects = read("shell/src/lib/components/settings/projects-section.svelte");
    assert_eq!(
        section(clause).contains("No place in this edition asks for a folder to keep"),
        projects.contains("add={channel === 'direct' ? 'coding' : null}")
            && page.contains("add={channel === 'direct' ? 'workspace' : null}")
            && core.contains("offered(kind_named(&kind)?, crate::channel())?")
    );
    says(clause, "asks macOS whether");
    let cards = json("shell/src-tauri/tauri.appstore.conf.json");
    let programs = cards["bundle"]["externalBin"].as_array().expect("programs");
    assert!(programs.iter().all(|program| program != "binaries/gjc"));
    says(clause, "carries no coding engine");
}

#[test]
fn the_controls_are_named_as_settings_names_them() {
    for key in [
        "settings.surfaces.intents",
        "settings.surfaces.find",
        "settings.surfaces.text",
        "settings.surfaces.full",
        "settings.menubar.label",
        "settings.cloud.label",
    ] {
        says("5.1.1 (iv)", &format!("**{}**", string(key)));
    }
    let switch = "System Settings › Menu Bar › Live Activities";
    assert!(string("settings.privacy.liveActivities").contains(switch));
    says("5.1.1 (iv)", &format!("{switch}, one switch for each app"));
    says("5.1.1 (iii)", "ask for an unlocked Mac");
    says(
        "5.1.2 (i)",
        &format!("\"{}\"", string("chat.disclosure.ai_interaction")),
    );
}

#[test]
fn the_cloud_is_told_as_the_app_asks_it() {
    let clause = "5.1.2 (i)";
    says(clause, &format!("\"{}\"", string("cloud.question.title")));
    let asked = string("cloud.question.body");
    let sent = asked.split(" Apple says").next().expect("what is sent");
    says(clause, &format!("\"{sent}\""));
    for key in [
        "cloud.question.yes",
        "cloud.question.no",
        "settings.cloud.label",
    ] {
        says(clause, &format!("**{}**", string(key)));
    }
}

#[test]
fn the_policy_is_the_one_the_app_links() {
    let page = read("shell/src/lib/components/settings/privacy-section.svelte");
    let address = page
        .split_once("PRIVACY_POLICY_URL = '")
        .and_then(|(_, rest)| rest.split_once('\''))
        .map(|(address, _)| address)
        .expect("the app's constant");
    says("5.1.1 (i)", &format!("<{address}>"));
    says(
        "5.1.1 (i)",
        &format!("**{}**", string("settings.privacy.policy")),
    );
}

#[test]
fn every_quoted_word_is_the_apps_own() {
    let catalog: Vec<String> = strings()
        .values()
        .filter_map(|value| value.as_str().map(str::to_string))
        .collect();
    let native = read("shell/src-tauri/src/resident.rs") + &read("shell/src-tauri/Info.plist");
    let notes = one_line(&read(NOTES));
    let mut quoted = 0;
    for text in notes.split('"').skip(1).step_by(2) {
        quoted += 1;
        assert!(
            native.contains(text) || catalog.iter().any(|value| value.contains(text)),
            "the app does not say: {text}"
        );
    }
    assert!(quoted > 5, "the scan reads the quotes: {quoted}");
}

fn store_rows() -> Vec<String> {
    let receipt = json("shell/src-tauri/privacy/permission-receipt.json");
    let mut rows = Vec::new();
    for row in receipt["rows"].as_array().expect("rows") {
        let posture = row["posture"].as_str().expect("a posture");
        if posture.contains("direct channel") {
            continue;
        }
        let process = row["process"].as_str().expect("a process");
        let before = rows.len();
        for (list, does) in [
            ("reads", "reads"),
            ("writes", "writes"),
            ("connects", "connects to"),
            ("privacy_api", "asks macOS for"),
        ] {
            for item in row[list].as_array().expect("a list") {
                let item = item.as_str().expect("a text");
                if !item.starts_with("direct channel: ") {
                    let item = item.strip_prefix("store channel: ").unwrap_or(item);
                    let item = item.replace('<', "\\<");
                    rows.push(format!("| {process} | {does} | {item} |"));
                }
            }
        }
        if rows.len() == before {
            rows.push(format!("| {process} | | nothing |"));
        }
    }
    rows
}

#[test]
fn the_table_is_the_receipt() {
    let notes = read(NOTES);
    let table: Vec<&str> = notes
        .lines()
        .filter(|line| line.starts_with("| "))
        .skip(1)
        .collect();
    assert_eq!(table, store_rows());
}

#[test]
fn no_section_names_a_permission_the_receipt_does_not_hold() {
    let receipt = read("shell/src-tauri/privacy/permission-receipt.json").to_lowercase();
    let notes = one_line(&read(NOTES)).to_lowercase();
    let mut held = 0;
    for permission in [
        "microphone",
        "keychain",
        "speech recognizer",
        "camera",
        "location",
        "contacts",
        "calendar",
        "reminders",
        "photo",
        "screen recording",
        "full disk access",
        "accessibility",
        "input monitoring",
        "automation",
        "bluetooth",
        "local network",
        "notifications",
        "apple events",
    ] {
        if notes.contains(permission) {
            assert!(
                receipt.contains(permission),
                "the receipt holds no {permission}"
            );
            held += 1;
        }
    }
    assert!(held >= 2, "the scan reads the notes: {held}");
}
