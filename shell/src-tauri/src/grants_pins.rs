use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::grants::{GrantRow, chosen, mark_own, own_roots, walkable};

fn scratch(name: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "brain-grants-pins-{name}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::remove_dir_all(&dir).ok();
    fs::create_dir_all(&dir).expect("the pin creates its own fixture dir");
    dir
}

fn row(id: &str, root: &str) -> GrantRow {
    GrantRow {
        id: id.to_string(),
        root: root.to_string(),
        kind: "workspace".to_string(),
        via: "panel".to_string(),
        light: None,
        light_errno: None,
    }
}

const OWN: &str = "0b5c8f6e-2d1a-4c3b-9e7f-1a2b3c4d5e6f";
const FOREIGN: &str = "7d9e0f1a-3b4c-4d5e-8f6a-7b8c9d0e1f2a";

#[test]
fn a_cancelled_panel_returns_none_and_records_nothing() {
    let recorded = Cell::new(false);
    let answer = chosen(None, |_| {
        recorded.set(true);
        Ok(OWN.to_string())
    })
    .expect("a cancel is no refusal");
    assert!(answer.is_none());
    assert!(!recorded.get(), "a cancelled panel reached the kernel");
}

#[test]
fn the_recorded_root_is_canonical_before_it_is_sent() {
    let dir = scratch("canonical");
    let real = dir.join("Notes");
    fs::create_dir_all(real.join("inner")).expect("fixture");
    std::os::unix::fs::symlink(&real, dir.join("alias")).expect("fixture link");
    let sent = std::cell::RefCell::new(String::new());
    let picked = dir.join("alias").join("inner").join("..");
    let answer = chosen(Some(picked), |root| {
        sent.replace(root.to_string());
        Ok(OWN.to_string())
    })
    .expect("a real folder is recorded")
    .expect("the panel chose a folder");
    let expected = real.canonicalize().expect("fixture").display().to_string();
    assert_eq!(*sent.borrow(), expected);
    assert_eq!(answer.root, expected);
    assert_eq!(answer.id, OWN);
    assert!(!answer.root.contains("/../") && !answer.root.contains("alias"));

    let gone = dir.join("gone");
    let called = Cell::new(false);
    let refused = chosen(Some(gone), |_| {
        called.set(true);
        Ok(OWN.to_string())
    })
    .expect_err("a folder that is not there is never sent");
    assert_eq!(refused, "grant_root_not_canonical");
    assert!(!called.get());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_grant_row_the_picker_did_not_create_is_never_returned() {
    let dir = scratch("ledger");
    mark_own(&dir, OWN, "/Users/ada/Notes").expect("the ledger takes a row");
    fs::write(dir.join("not-a-uuid.grant"), "/Users/ada").expect("fixture");
    fs::write(dir.join(format!("{FOREIGN}.bookmark")), "/Users/ada").expect("fixture");
    let own = own_roots(&dir);
    assert_eq!(
        own,
        BTreeMap::from([(OWN.to_string(), "/Users/ada/Notes".to_string())])
    );
    let rows = vec![
        row(OWN, "/Users/ada/Notes"),
        row(FOREIGN, "/Users/ada/Secrets"),
        row(OWN, "/Users/ada"),
    ];
    let kept = walkable(rows, &own);
    assert_eq!(kept, vec![row(OWN, "/Users/ada/Notes")]);
    assert!(mark_own(&dir, "../escape", "/Users/ada").is_err());
    assert!(!dir.join("../escape.grant").exists());
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &fs::metadata(dir.join(format!("{OWN}.grant")))
            .expect("the row is a file")
            .permissions(),
    );
    assert_eq!(mode & 0o777, 0o600);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_page_holds_no_dialog_or_file_permission() {
    let capability: serde_json::Value =
        serde_json::from_str(include_str!("../capabilities/main.json")).expect("capability");
    let granted: Vec<&str> = capability["permissions"]
        .as_array()
        .expect("permissions")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert!(granted.contains(&"core:default"), "{granted:?}");
    for permission in &granted {
        assert!(
            !permission.starts_with("dialog:") && !permission.starts_with("fs:"),
            "the page may not open a panel or name a path: {permission}"
        );
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut scanned = 0;
    for entry in fs::read_dir(&src).expect("the shell's sources") {
        let path = entry.expect("entry").path();
        if path.extension().is_some_and(|ext| ext == "rs") && !path.ends_with("grants_pins.rs") {
            scanned += 1;
            let text = fs::read_to_string(&path).expect("source");
            assert!(
                !text.contains("tauri_plugin_fs"),
                "{} registers the file plugin",
                path.display()
            );
        }
    }
    assert!(scanned > 20, "the scan read the shell's sources");
}
