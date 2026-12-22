use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::grants::{
    GrantRow, chosen, forget_own, keep_bookmark, mark_own, own_roots, revoke_line, sync_access,
    walkable,
};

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
fn a_revoke_names_one_grant_and_drops_only_its_note() {
    assert_eq!(revoke_line(OWN), Ok(format!("DELETE /grants/{OWN}")));
    for id in [
        "",
        "../grants",
        "0b5c8f6e-2d1a-4c3b-9e7f-1a2b3c4d5e6f HTTP/1.1\r\nX: y",
        "0b5c8f6e-2d1a-4c3b-9e7f-1a2b3c4d5e6f/report",
    ] {
        assert_eq!(revoke_line(id), Err("grant_unknown".to_string()), "{id:?}");
    }
    let dir = scratch("revoke");
    mark_own(&dir, OWN, "/Users/ada/Notes").expect("the ledger takes a row");
    mark_own(&dir, FOREIGN, "/Users/ada/Code").expect("the ledger takes a row");
    forget_own(&dir, OWN).expect("the note goes");
    forget_own(&dir, OWN).expect("a second forget finds nothing and is no fault");
    assert_eq!(
        own_roots(&dir),
        BTreeMap::from([(FOREIGN.to_string(), "/Users/ada/Code".to_string())])
    );
    assert_eq!(
        forget_own(&dir, "../escape"),
        Err("grant_unknown".to_string())
    );
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_revoked_grant_loses_its_bookmark_and_the_next_sync_starts_no_access() {
    const MOVED: &str = "3c4d5e6f-7a8b-4c9d-8e0f-1a2b3c4d5e6f";
    let dir = scratch("bookmarks");
    for (id, root) in [
        (OWN, "/Users/ada/Notes"),
        (FOREIGN, "/Users/ada/Code"),
        (MOVED, "/Users/ada/Moved"),
    ] {
        mark_own(&dir, id, root).expect("the ledger takes a row");
        keep_bookmark(&dir, id, &format!("bookmark-of-{id}")).expect("the bookmark is kept");
    }
    let mode = fs::metadata(dir.join(format!("{OWN}.bookmark")))
        .expect("the bookmark file")
        .permissions();
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
        0o600
    );
    let calls = std::cell::RefCell::new(Vec::new());
    let start = |id: &str, bookmark: &str| {
        calls.borrow_mut().push(format!("start {id}"));
        assert_eq!(bookmark, format!("bookmark-of-{id}"));
        Ok(if id == MOVED {
            "/Users/ada/Elsewhere".to_string()
        } else {
            own_roots(&dir)[id].clone()
        })
    };
    let stop = |id: &str| calls.borrow_mut().push(format!("stop {id}"));
    let live = |ids: &[&str]| {
        let own = own_roots(&dir);
        ids.iter()
            .map(|id| row(id, own.get(*id).map_or("/Users/ada/Notes", String::as_str)))
            .collect::<Vec<_>>()
    };
    let mut started = std::collections::BTreeSet::new();
    let refused = sync_access(
        &dir,
        &live(&[OWN, FOREIGN, MOVED]),
        &mut started,
        start,
        stop,
    );
    assert_eq!(
        calls.take(),
        [
            format!("start {OWN}"),
            format!("start {FOREIGN}"),
            format!("start {MOVED}"),
            format!("stop {MOVED}")
        ]
    );
    assert_eq!(
        refused,
        [(MOVED.to_string(), "grant_bookmark_stale".to_string())]
    );
    assert_eq!(started, [OWN, FOREIGN].map(str::to_string).into());

    forget_own(&dir, OWN).expect("the note and the bookmark go");
    assert!(!dir.join(format!("{OWN}.bookmark")).exists());
    assert!(!dir.join(format!("{OWN}.grant")).exists());
    assert!(dir.join(format!("{FOREIGN}.bookmark")).exists());

    let refused = sync_access(&dir, &live(&[FOREIGN]), &mut started, start, stop);
    assert_eq!(calls.take(), [format!("stop {OWN}")]);
    assert!(refused.is_empty());
    assert_eq!(started, [FOREIGN].map(str::to_string).into());

    let mut relaunched = std::collections::BTreeSet::new();
    let refused = sync_access(&dir, &live(&[OWN, FOREIGN]), &mut relaunched, start, stop);
    assert_eq!(calls.take(), [format!("start {FOREIGN}")]);
    assert_eq!(
        refused,
        [(OWN.to_string(), "grant_bookmark_stale".to_string())]
    );
    assert_eq!(
        keep_bookmark(&dir, "../escape", "x"),
        Err("grant_ledger_unwritable".to_string())
    );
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

#[cfg(not(feature = "mas"))]
mod legacy {
    use std::cell::Cell;
    use std::fs;

    use super::scratch;
    use crate::import::{admit_source, first_use};

    #[test]
    fn the_three_source_refusals_still_fire() {
        let dir = scratch("refusals");
        let workspace = dir.join("workspace");
        fs::create_dir_all(workspace.join("nested")).expect("fixture");
        fs::write(dir.join("outside.db"), b"x").expect("fixture");
        let roots = [workspace.canonicalize().expect("fixture")];
        let refused = |source: &str| admit_source(source, &roots).expect_err("refused");
        assert_eq!(refused("relative/brain.db"), "import_source_not_absolute");
        assert_eq!(
            refused(&dir.join("outside.db").display().to_string()),
            "import_source_outside_workspace"
        );
        assert_eq!(
            refused(&workspace.join("nested").display().to_string()),
            "import_source_not_a_file"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_file_inside_a_second_picked_grant_is_accepted_and_one_beside_it_is_not() {
        let dir = scratch("second");
        let workspace = dir.join("workspace");
        let picked = dir.join("Picked");
        let twin = dir.join("Picked2");
        for folder in [&workspace, &picked, &twin] {
            fs::create_dir_all(folder).expect("fixture");
        }
        fs::write(picked.join("notes.db"), b"x").expect("fixture");
        fs::write(twin.join("notes.db"), b"x").expect("fixture");
        fs::write(dir.join("beside.db"), b"x").expect("fixture");
        let roots = [
            workspace.canonicalize().expect("fixture"),
            picked.canonicalize().expect("fixture"),
        ];
        let inside = picked.join("notes.db");
        assert_eq!(
            admit_source(&inside.display().to_string(), &roots).expect("inside a grant"),
            inside.canonicalize().expect("fixture")
        );
        for beside in [twin.join("notes.db"), dir.join("beside.db")] {
            assert_eq!(
                admit_source(&beside.display().to_string(), &roots).expect_err("beside"),
                "import_source_outside_workspace"
            );
        }
        let climbing = picked.join("..").join("beside.db");
        assert_eq!(
            admit_source(&climbing.display().to_string(), &roots).expect_err("climbing"),
            "import_source_outside_workspace"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_legacy_workspace_is_recorded_on_first_use_only() {
        let ledger = scratch("first-use");
        let calls = Cell::new(0);
        let record = |root: &str| {
            assert_eq!(root, "/Users/ada/.openclaw/workspace");
            calls.set(calls.get() + 1);
            Ok(())
        };
        first_use(&ledger, None, record).expect("no workspace: nothing to record");
        assert_eq!(calls.get(), 0);
        let root = || Some("/Users/ada/.openclaw/workspace".to_string());
        first_use(&ledger, root(), record).expect("the first use records");
        first_use(&ledger, root(), record).expect("a later use records nothing");
        assert_eq!(calls.get(), 1);
        let failing = scratch("first-use-down");
        let down = |_: &str| Err("grant_unreachable".to_string());
        assert_eq!(
            first_use(&failing, root(), down).expect_err("the kernel did not answer"),
            "grant_unreachable"
        );
        first_use(&failing, root(), record).expect("the next use records");
        assert_eq!(calls.get(), 2);
        fs::remove_dir_all(&ledger).ok();
        fs::remove_dir_all(&failing).ok();
    }
}

#[cfg(not(feature = "mas"))]
mod folder {
    use std::cell::Cell;
    use std::path::Path;

    use super::{FOREIGN, OWN, row};
    use crate::import::{self, folder_command, folder_run};

    #[test]
    fn the_core_refuses_to_spawn_for_a_root_that_is_not_a_live_grant() {
        let ran = Cell::new(false);
        let live = vec![row(OWN, "/Users/someone/Notes")];
        for id in [FOREIGN, "not-a-grant", ""] {
            let outcome = folder_run(&live, id, |_| {
                ran.set(true);
                Err::<(), _>("spawned".to_string())
            });
            assert_eq!(outcome.err().as_deref(), Some("grant_not_live"), "{id}");
        }
        assert!(!ran.get());
        let outcome = folder_run(&live, OWN, |root| {
            assert_eq!(root, Path::new("/Users/someone/Notes"));
            Err::<(), _>("spawned".to_string())
        });
        assert_eq!(outcome.err().as_deref(), Some("spawned"));
    }

    #[test]
    fn the_folder_import_runs_the_kernel_binary_in_client_mode_with_two_variables() {
        let spec = folder_command(
            Path::new("/Applications/StewardMem.app/Contents/MacOS/brain-server"),
            Path::new("/Users/someone/Notes"),
            8765,
            Path::new("/Users/someone/Library/Application Support/app/kernel/auth-token"),
        );
        assert_eq!(
            spec.program,
            "/Applications/StewardMem.app/Contents/MacOS/brain-server"
        );
        assert_eq!(
            spec.args,
            [
                "--ingest-dir",
                "/Users/someone/Notes",
                "--progress",
                "jsonl"
            ]
        );
        assert_eq!(
            spec.env,
            [
                (
                    "AUTH_TOKEN_FILE".to_string(),
                    "/Users/someone/Library/Application Support/app/kernel/auth-token".to_string()
                ),
                ("BIND_PORT".to_string(), "8765".to_string()),
            ]
        );
        assert_eq!(
            import::kernel_root("external", Path::new("/data"))
                .err()
                .map(|e| e.starts_with("import_target_unresolved")),
            Some(true)
        );
        assert_eq!(
            import::kernel_root("app", Path::new("/data")).ok(),
            Some(Path::new("/data/kernel").to_path_buf())
        );
    }
}

#[cfg(not(feature = "mas"))]
mod light {
    use std::cell::Cell;
    use std::fs;
    use std::io;
    use std::os::unix::fs::PermissionsExt;

    use super::scratch;
    use crate::grants::GrantRow;
    use crate::grants::sighting::{FirstRead, Light, Pending, first_reads, light, light_of};

    #[test]
    fn no_light_is_set_without_a_read() {
        let dir = scratch("light");
        fs::write(dir.join("note.md"), b"# a note\n").expect("fixture");
        assert_eq!(light(&dir), Ok((Light::Reading, None)));
        let shut = dir.join("shut");
        fs::create_dir_all(&shut).expect("fixture");
        fs::write(shut.join("note.md"), b"# a note\n").expect("fixture");
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o000)).expect("fixture mode");
        let blocked = light(&shut);
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o700)).expect("restore");
        assert_eq!(blocked, Ok((Light::Blocked, Some(13))));
        fs::set_permissions(shut.join("note.md"), fs::Permissions::from_mode(0o000))
            .expect("fixture mode");
        assert_eq!(light(&shut), Ok((Light::Blocked, Some(13))));
        assert_eq!(
            light(&dir.join("gone")),
            Err("grant_light_unreadable".to_string())
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn eperm_and_eacces_are_named_apart() {
        assert_eq!(light_of(Ok(())), Ok((Light::Reading, None)));
        assert_eq!(
            light_of(Err(io::Error::from_raw_os_error(1))),
            Ok((Light::Asking, Some(1)))
        );
        assert_eq!(
            light_of(Err(io::Error::from_raw_os_error(13))),
            Ok((Light::Blocked, Some(13)))
        );
        for errno in [2, 20, 35] {
            assert_eq!(
                light_of(Err(io::Error::from_raw_os_error(errno))),
                Err("grant_light_unreadable".to_string())
            );
        }
        assert_eq!(
            light_of(Err(io::Error::other("no errno"))),
            Err("grant_light_unreadable".to_string())
        );
    }

    #[test]
    fn the_first_read_lights_each_held_folder_once_and_names_the_rest() {
        let dir = scratch("first-read");
        let open = dir.join("open");
        let shut = dir.join("shut");
        for folder in [&open, &shut] {
            fs::create_dir_all(folder).expect("fixture");
            fs::write(folder.join("note.md"), b"# a note\n").expect("fixture");
        }
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o000)).expect("fixture mode");
        let row = |id: &str, root: &std::path::Path, kind: &str| GrantRow {
            id: id.to_string(),
            root: root.display().to_string(),
            kind: kind.to_string(),
            via: "panel".to_string(),
            light: None,
            light_errno: None,
        };
        let rows = vec![
            row("open", &open, "workspace"),
            row("shut", &shut, "coding"),
            row("gone", &dir.join("gone"), "workspace"),
        ];
        let told = std::cell::RefCell::new(Vec::new());
        let pending = Pending::default();
        let read = first_reads(
            rows,
            |id, light, errno| {
                told.borrow_mut().push((id.to_string(), light, errno));
                if id == "shut" {
                    return Err("grant_unreachable".to_string());
                }
                Ok(())
            },
            &pending,
        );
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o700)).expect("restore");
        let first = |id: &str, light, unreported: Option<&str>| FirstRead {
            id: id.to_string(),
            light,
            unreported: unreported.map(str::to_string),
        };
        assert_eq!(
            read,
            vec![
                first("open", Some(Light::Reading), None),
                first("shut", Some(Light::Blocked), Some("grant_unreachable")),
                first("gone", None, None),
            ]
        );
        assert_eq!(
            told.into_inner(),
            vec![
                ("open".to_string(), Light::Reading, None),
                ("shut".to_string(), Light::Blocked, Some(13)),
            ]
        );
        let ok = || Ok(());
        assert_eq!(pending.restart_once(&["open".to_string()], ok), Ok(false));
        assert_eq!(pending.restart_once(&["shut".to_string()], ok), Ok(true));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_second_restart_for_one_approval_is_a_no_op() {
        let pending = Pending::default();
        let restarts = Cell::new(0);
        let restart = || {
            restarts.set(restarts.get() + 1);
            Ok(())
        };
        let ids = |list: &[&str]| list.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        assert_eq!(pending.restart_once(&ids(&["a"]), restart), Ok(false));
        pending.ask("a");
        pending.ask("b");
        assert_eq!(pending.restart_once(&ids(&["a", "b"]), restart), Ok(true));
        assert_eq!(pending.restart_once(&ids(&["a", "b"]), restart), Ok(false));
        assert_eq!(pending.restart_once(&ids(&["b"]), restart), Ok(false));
        assert_eq!(restarts.get(), 1);
        pending.ask("a");
        assert_eq!(
            pending.restart_once(&ids(&["a"]), || Err("kickstart_failed".to_string())),
            Err("kickstart_failed".to_string())
        );
        assert_eq!(pending.restart_once(&ids(&["a"]), restart), Ok(true));
        for at in 0..200 {
            pending.ask(&format!("id-{at}"));
        }
        assert_eq!(pending.restart_once(&ids(&["id-0"]), restart), Ok(false));
        assert_eq!(pending.restart_once(&ids(&["id-199"]), restart), Ok(true));
    }
}
