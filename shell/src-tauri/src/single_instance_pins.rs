use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::Path;

use super::deep_link::DeepLink;
use super::single_instance::{argv_to_deep_link, socket_is_ours, socket_path};

const BINARY: &str = "/Applications/StewardMem.app/Contents/MacOS/brain-shell";

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|arg| (*arg).to_owned()).collect()
}

#[test]
fn one_link_in_the_arguments_is_handed_over() {
    assert_eq!(
        argv_to_deep_link(&args(&[BINARY, "stewardmem://record/7"])),
        Some(DeepLink::Record { id: "7".into() })
    );
}

#[test]
fn arguments_without_a_link_hand_over_nothing() {
    assert_eq!(argv_to_deep_link(&[]), None);
    assert_eq!(argv_to_deep_link(&args(&[BINARY])), None);
    assert_eq!(
        argv_to_deep_link(&args(&[BINARY, "--flag", "https://example.com/record/7"])),
        None
    );
    assert!(argv_to_deep_link(&args(&[BINARY, "--flag", "stewardmem://record/7"])).is_some());
}

#[test]
fn an_argument_that_is_not_utf8_hands_over_nothing() {
    let raw = OsString::from_vec(b"stewardmem://record/7\xff".to_vec());
    let lossy = raw.to_string_lossy().into_owned();
    assert_eq!(argv_to_deep_link(&[BINARY.to_owned(), lossy]), None);
    let clean = OsString::from_vec(b"stewardmem://record/7".to_vec());
    let clean = clean.to_string_lossy().into_owned();
    assert!(argv_to_deep_link(&[BINARY.to_owned(), clean]).is_some());
}

#[test]
fn of_two_links_only_the_first_that_parses_is_used() {
    assert_eq!(
        argv_to_deep_link(&args(&[
            BINARY,
            "stewardmem://record/1",
            "stewardmem://record/2"
        ])),
        Some(DeepLink::Record { id: "1".into() })
    );
    assert_eq!(
        argv_to_deep_link(&args(&[
            BINARY,
            "stewardmem://delete/1",
            "stewardmem://settings/import"
        ])),
        Some(DeepLink::Settings {
            section: "import".into()
        })
    );
}

#[test]
fn a_socket_of_another_account_leaves_the_plugin_out() {
    assert!(socket_is_ours(None, 501));
    assert!(socket_is_ours(Some(501), 501));
    assert!(!socket_is_ours(Some(0), 501));
    assert!(!socket_is_ours(Some(502), 501));
}

#[test]
fn the_socket_path_is_the_plugins_own() {
    assert_eq!(
        socket_path("com.stewardmem.shell"),
        Path::new("/tmp/com_stewardmem_shell_si.sock")
    );
    assert_eq!(
        socket_path("com.stewardmem.shell.mas"),
        Path::new("/tmp/com_stewardmem_shell_mas_si.sock")
    );
    assert_eq!(socket_path("a-b.c"), Path::new("/tmp/a_b_c_si.sock"));
}

#[test]
fn the_plugin_is_pinned_to_the_version_whose_path_was_read() {
    let manifest = include_str!("../Cargo.toml");
    assert!(
        manifest
            .lines()
            .any(|line| line == r#"tauri-plugin-single-instance = "=2.5.5""#),
        "the socket path is copied from 2.5.5; a new version is read again first"
    );
    assert!(!manifest.contains("tauri-plugin-deep-link"));
}

#[test]
fn the_plugin_is_registered_before_every_other() {
    let source = include_str!("lib.rs");
    let run = &source[source.find("pub fn run()").expect("run")..];
    let first = run.find(".plugin(").expect("a plugin");
    assert!(
        run[first..].starts_with(".plugin(tauri_plugin_single_instance::init("),
        "{}",
        &run[first..first + 80]
    );
}
