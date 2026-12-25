use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::grants::{
    FolderKit, GrantRow, Kind, Note, chosen, forget_own, keep_bookmark, mark_own, offered,
    open_kept, own_roots, pick_kept, revoke_line, sync_access, walkable,
};

#[test]
fn the_store_edition_refuses_a_project_before_the_panel_opens() {
    let refused = Err("not_in_this_edition".to_string());
    assert_eq!(offered(Kind::Coding, "mas"), refused);
    assert_eq!(offered(Kind::Coding, "direct"), Ok(Kind::Coding));
    for kind in [Kind::Workspace, Kind::Export] {
        for channel in ["mas", "direct"] {
            assert_eq!(offered(kind, channel), Ok(kind), "{channel}");
        }
    }
    let pick = include_str!("grants.rs")
        .split("pub async fn pick_folder(")
        .nth(1)
        .expect("the command");
    let at = |part: &str| pick.find(part).unwrap_or_else(|| panic!("{part}"));
    let asked = at("offered(kind_named(&kind)?, crate::channel())?;");
    assert!(asked < at("spawn_blocking("), "nothing opens before it");
}

fn note(root: &str) -> Note {
    Note::new(root, Kind::Workspace, "panel")
}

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
    mark_own(&dir, OWN, &note("/Users/ada/Notes")).expect("the ledger takes a row");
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
    assert!(mark_own(&dir, "../escape", &note("/Users/ada")).is_err());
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
    mark_own(&dir, OWN, &note("/Users/ada/Notes")).expect("the ledger takes a row");
    mark_own(&dir, FOREIGN, &note("/Users/ada/Code")).expect("the ledger takes a row");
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
        mark_own(&dir, id, &note(root)).expect("the ledger takes a row");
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
    let start = |row: &GrantRow, bookmark: &str| {
        let id = row.id.as_str();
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

struct ToldKit {
    calls: RefCell<Vec<String>>,
    opens: String,
    stale: bool,
}

impl ToldKit {
    fn opening(folder: &Path) -> Self {
        ToldKit {
            calls: RefCell::default(),
            opens: folder.display().to_string(),
            stale: false,
        }
    }
}

impl FolderKit for ToldKit {
    fn bookmark(&self, root: &str, read_only: bool) -> Result<String, String> {
        assert_eq!(root, self.opens);
        let access = if read_only { "reading" } else { "changing" };
        self.calls.borrow_mut().push(format!("bookmark {access}"));
        Ok(format!("made-for-{access}"))
    }

    fn start(&self, id: &str, bookmark: &str) -> Result<(String, bool), String> {
        assert_eq!(id, OWN);
        self.calls.borrow_mut().push(format!("start {bookmark}"));
        Ok((self.opens.clone(), self.stale))
    }

    fn give_back(&self, picked: &Path) {
        assert!(picked.ends_with("picked"), "{}", picked.display());
        self.calls.borrow_mut().push("give back".to_string());
    }
}

fn picked_folder(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let dir = scratch(name);
    let real = dir.join("Notes");
    fs::create_dir_all(&real).expect("fixture");
    std::os::unix::fs::symlink(&real, dir.join("picked")).expect("fixture link");
    let picked = dir.join("picked");
    (
        dir.join("ledger"),
        real.canonicalize().expect("fixture"),
        picked,
    )
}

fn kept_text(ledger: &Path) -> String {
    fs::read_to_string(ledger.join(format!("{OWN}.bookmark"))).expect("the bookmark is kept")
}

#[test]
fn read_only_grant_is_stored_read_only() {
    for (kind, access) in [
        (Kind::Workspace, "reading"),
        (Kind::Export, "changing"),
        (Kind::Coding, "changing"),
    ] {
        let (ledger, real, picked) = picked_folder("read-only");
        let kit = ToldKit::opening(&real);
        let root = real.display().to_string();
        let mut held = row(OWN, &root);
        held.kind = kind.as_str().to_string();
        let answer = pick_kept(&kit, &ledger, Some(picked), kind, |sent| {
            assert_eq!(sent, root);
            Ok(held.clone())
        })
        .expect("the folder is recorded")
        .expect("the panel chose a folder");
        assert_eq!((answer.id.as_str(), &answer.root), (OWN, &root));
        assert_eq!(
            kit.calls.take(),
            [
                format!("bookmark {access}"),
                "give back".to_string(),
                format!("start made-for-{access}"),
            ],
            "{kind:?}"
        );

        assert_eq!(
            open_kept(&kit, &ledger, &held, &kept_text(&ledger)),
            Ok(root)
        );
        assert_eq!(
            kit.calls.take(),
            [format!("start made-for-{access}")],
            "{kind:?} after a relaunch"
        );
        fs::remove_dir_all(ledger.parent().expect("the fixture dir")).ok();
    }
}

#[test]
fn read_only_grant_with_a_bookmark_from_before_starts_and_keeps_only_reading() {
    for (kind, then) in [
        (
            Kind::Workspace,
            vec![
                "start from-before",
                "bookmark reading",
                "start made-for-reading",
            ],
        ),
        (Kind::Export, vec!["start from-before"]),
        (Kind::Coding, vec!["start from-before"]),
    ] {
        let (ledger, real, _) = picked_folder("from-before");
        let kit = ToldKit::opening(&real);
        let root = real.display().to_string();
        let mut held = row(OWN, &root);
        held.kind = kind.as_str().to_string();
        keep_bookmark(&ledger, OWN, "from-before").expect("the bookmark is kept");
        let open = |kit: &ToldKit| open_kept(kit, &ledger, &held, &kept_text(&ledger));
        assert_eq!(open(&kit), Ok(root.clone()), "{kind:?}");
        assert_eq!(kit.calls.take(), then, "{kind:?}");
        assert_eq!(open(&kit), Ok(root.clone()), "{kind:?}");
        assert_eq!(kit.calls.take(), then[then.len() - 1..], "{kind:?} again");

        let renewed = ToldKit {
            stale: true,
            ..ToldKit::opening(&real)
        };
        assert_eq!(open(&renewed), Ok(root), "{kind:?}");
        let access = if kind == Kind::Workspace {
            "reading"
        } else {
            "changing"
        };
        assert_eq!(
            renewed.calls.take()[1..],
            [format!("bookmark {access}")],
            "{kind:?}: a stale bookmark is renewed with the same access"
        );
        fs::remove_dir_all(ledger.parent().expect("the fixture dir")).ok();
    }
}

#[test]
fn a_pick_the_kernel_refuses_gives_the_panels_access_back() {
    let (ledger, real, picked) = picked_folder("refused");
    let kit = ToldKit::opening(&real);
    let refused = |picked| {
        pick_kept(&kit, &ledger, picked, Kind::Coding, |_| {
            Err("grant_already_held".to_string())
        })
    };
    assert_eq!(refused(Some(picked)), Err("grant_already_held".to_string()));
    assert_eq!(kit.calls.take(), ["give back"]);
    assert!(!ledger.exists(), "a refused pick keeps no bookmark");
    assert_eq!(refused(None), Ok(None));
    assert!(kit.calls.take().is_empty(), "a closed panel gave nothing");
    fs::remove_dir_all(ledger.parent().expect("the fixture dir")).ok();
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
    fn the_folder_import_runs_the_kernel_binary_in_client_mode_with_three_variables() {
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
                (
                    "BRAIN_PROOF_KEY_FILE".to_string(),
                    "/Users/someone/Library/Application Support/app/kernel/proof-key".to_string()
                ),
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

#[cfg(not(feature = "mas"))]
#[test]
fn a_kernel_start_answers_after_its_folders_followed() {
    let start = include_str!("lib.rs")
        .split("\nasync fn kernel_start(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("the start command");
    assert!(start.contains("grants::follow_now(&app, &started.state);"));
    assert!(!start.contains("grants::follow("));
    let followed = include_str!("grants.rs")
        .split("pub(crate) fn follow_now(")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .expect("the reconcile of a start");
    assert!(followed.contains("tell(&followed(app))"));
    assert!(!followed.contains("spawn"));
}

#[cfg(not(feature = "mas"))]
mod follow {
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::path::{Path, PathBuf};

    use serde_json::json;

    use super::scratch;
    use crate::grants::run_mode::{follow_in, owned_store, reconcile};
    use crate::grants::{
        GrantRoutes, GrantRow, Kind, Reconciled, Store, forget_own, held, held_of, keep_bookmark,
        ledger_in, own_roots, record, revoke,
    };

    fn grant_row(id: &str, root: &str, kind: &str, via: &str) -> GrantRow {
        GrantRow {
            id: id.to_string(),
            root: root.to_string(),
            kind: kind.to_string(),
            via: via.to_string(),
            light: None,
            light_errno: None,
        }
    }

    struct Fake {
        tag: u32,
        rows: RefCell<Vec<GrantRow>>,
        calls: RefCell<Vec<String>>,
        made: Cell<u32>,
        loses: Option<PathBuf>,
        keeps: bool,
    }

    impl Fake {
        fn new(tag: u32) -> Self {
            Fake::holding(tag, &[])
        }

        fn holding(tag: u32, rows: &[(&str, &str, &str)]) -> Self {
            Fake {
                tag,
                rows: RefCell::new(
                    rows.iter()
                        .map(|(id, root, kind)| grant_row(id, root, kind, "panel"))
                        .collect(),
                ),
                calls: RefCell::new(Vec::new()),
                made: Cell::new(0),
                loses: None,
                keeps: false,
            }
        }

        fn losing(self, ledger: &Path, keeps: bool) -> Self {
            Fake {
                loses: Some(ledger.to_path_buf()),
                keeps,
                ..self
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.take()
        }

        fn id_of(&self, root: &str) -> String {
            self.rows
                .borrow()
                .iter()
                .find(|row| row.root == root)
                .map(|row| row.id.clone())
                .expect("the store holds that root")
        }

        fn held(&self) -> BTreeSet<(String, String, String)> {
            self.rows
                .borrow()
                .iter()
                .map(|row| (row.root.clone(), row.kind.clone(), row.via.clone()))
                .collect()
        }
    }

    impl GrantRoutes for Fake {
        fn list_grants(&self, kind: Option<Kind>) -> Result<Vec<GrantRow>, String> {
            self.calls.borrow_mut().push("GET".to_string());
            Ok(self
                .rows
                .borrow()
                .iter()
                .filter(|row| kind.is_none_or(|kind| row.kind == kind.as_str()))
                .cloned()
                .collect())
        }

        fn post_grant(&self, root: &str, kind: Kind, via: &str) -> Result<GrantRow, String> {
            self.calls
                .borrow_mut()
                .push(format!("POST {root} {} {via}", kind.as_str()));
            if self
                .rows
                .borrow()
                .iter()
                .any(|row| row.root == root && row.kind == kind.as_str())
            {
                return Err("grant_already_held".to_string());
            }
            self.made.set(self.made.get() + 1);
            let id = format!("{:08x}-0000-4000-8000-{:012x}", self.tag, self.made.get());
            let row = grant_row(&id, root, kind.as_str(), via);
            self.rows.borrow_mut().push(row.clone());
            if let Some(ledger) = &self.loses {
                fs::remove_dir_all(ledger).ok();
                fs::write(ledger, "").expect("a file where the ledger was");
            }
            Ok(row)
        }

        fn delete_grant(&self, id: &str) -> Result<(), String> {
            self.calls.borrow_mut().push(format!("DELETE {id}"));
            if self.keeps {
                return Err("grant_unreachable".to_string());
            }
            let mut rows = self.rows.borrow_mut();
            let at = rows
                .iter()
                .position(|row| row.id == id)
                .ok_or_else(|| "not_found".to_string())?;
            rows.remove(at);
            Ok(())
        }
    }

    fn note_of(ledger: &Path, id: &str) -> serde_json::Value {
        let text = fs::read_to_string(ledger.join(format!("{id}.grant"))).expect("the note");
        serde_json::from_str(&text).expect("a note is one JSON object")
    }

    fn files(ledger: &Path) -> BTreeMap<String, Vec<u8>> {
        fs::read_dir(ledger)
            .expect("the ledger")
            .map(|entry| entry.expect("entry").path())
            .map(|path| {
                let name = path
                    .file_name()
                    .expect("a name")
                    .to_string_lossy()
                    .to_string();
                (name, fs::read(&path).expect("a file"))
            })
            .collect()
    }

    #[test]
    fn a_grant_the_app_cannot_note_is_taken_back_and_named_when_that_fails_too() {
        for keeps in [false, true] {
            let ledger = scratch("unnoted");
            let app = Fake::new(0xa).losing(&ledger, keeps);
            let refused = record(
                &app,
                &ledger,
                Some(Store::Kernel),
                "/Users/ada/Notes",
                Kind::Workspace,
                "panel",
            )
            .expect_err("the note could not be written");
            let id = "0000000a-0000-4000-8000-000000000001";
            let named = format!("grant_left: id {id}, reason grant_ledger_unwritable");
            let plain = "grant_ledger_unwritable".to_string();
            assert_eq!(refused, if keeps { named } else { plain });
            assert_eq!(
                app.calls(),
                [
                    "POST /Users/ada/Notes workspace panel".to_string(),
                    format!("DELETE {id}")
                ]
            );
            assert_eq!(app.held().is_empty(), !keeps);
            fs::remove_file(&ledger).ok();
        }
    }

    #[test]
    fn a_grant_that_follows_a_switch_and_cannot_be_noted_is_taken_back_too() {
        for keeps in [false, true] {
            let ledger = scratch("unnoted-switch");
            let first = record(
                &Fake::new(0xa),
                &ledger,
                Some(Store::Kernel),
                "/Users/ada/Notes",
                Kind::Workspace,
                "panel",
            )
            .expect("granted under the app posture");
            let service = Fake::new(0xb).losing(&ledger, keeps);
            let done = reconcile(&service, &ledger, Store::Service).expect("the service answers");
            let id = "0000000b-0000-4000-8000-000000000001";
            let named = format!("grant_left: id {id}, reason grant_ledger_unwritable");
            let plain = "grant_ledger_unwritable".to_string();
            assert_eq!(
                done,
                Reconciled {
                    recorded: Vec::new(),
                    revoked: Vec::new(),
                    refused: vec![(first.id, if keeps { named } else { plain })],
                }
            );
            assert_eq!(service.calls().last(), Some(&format!("DELETE {id}")));
            assert_eq!(service.held().is_empty(), !keeps);
            fs::remove_file(&ledger).ok();
        }
    }

    #[test]
    fn a_folder_granted_under_the_app_posture_is_live_in_the_service_store_after_the_switch() {
        let ledger = scratch("follow-switch");
        let app = Fake::new(0xa);
        let service = Fake::new(0xb);
        let notes = record(
            &app,
            &ledger,
            Some(Store::Kernel),
            "/Users/ada/Notes",
            Kind::Workspace,
            "panel",
        )
        .expect("granted under the app posture");
        let code = record(
            &app,
            &ledger,
            Some(Store::Kernel),
            "/Users/ada/Code",
            Kind::Coding,
            "panel",
        )
        .expect("granted under the app posture");
        app.calls();

        let done = reconcile(&service, &ledger, Store::Service).expect("the service answers");
        assert_eq!(
            service.calls(),
            [
                "GET",
                "POST /Users/ada/Notes workspace panel",
                "POST /Users/ada/Code coding panel"
            ]
        );
        assert!(app.calls().is_empty(), "the other store is not asked");
        assert_eq!(service.held(), app.held());
        let moved = service.id_of("/Users/ada/Notes");
        assert_ne!(moved, notes.id);
        assert_eq!(
            done,
            Reconciled {
                recorded: vec![moved.clone(), service.id_of("/Users/ada/Code")],
                revoked: Vec::new(),
                refused: Vec::new(),
            }
        );
        let kept = note_of(&ledger, &notes.id);
        assert_eq!(
            kept,
            json!({
                "root": "/Users/ada/Notes",
                "kind": "workspace",
                "via": "panel",
                "ids": { "kernel": notes.id, "service": moved },
                "removed": false,
            })
        );
        assert_eq!(
            note_of(&ledger, &code.id)["ids"],
            json!({ "kernel": code.id, "service": service.id_of("/Users/ada/Code") })
        );
        let walked: Vec<String> = held(&service, &ledger, Kind::Workspace)
            .expect("listed")
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(walked, std::slice::from_ref(&moved));
        assert_eq!(
            held_of(&service, &ledger, Kind::Workspace, &notes.id)
                .expect("listed")
                .map(|row| row.id),
            Some(moved.clone())
        );
        assert_eq!(
            held_of(&app, &ledger, Kind::Workspace, &moved)
                .expect("listed")
                .map(|row| row.id),
            Some(notes.id.clone())
        );
        fs::remove_dir_all(&ledger).ok();
    }

    #[test]
    fn a_folder_removed_under_the_service_posture_is_revoked_in_the_app_store_at_the_next_app_start()
     {
        let ledger = scratch("follow-removed");
        let app = Fake::new(0xa);
        let service = Fake::new(0xb);
        let first = record(
            &app,
            &ledger,
            Some(Store::Kernel),
            "/Users/ada/Notes",
            Kind::Workspace,
            "panel",
        )
        .expect("granted under the app posture");
        keep_bookmark(&ledger, &first.id, "bookmark").expect("the bookmark is kept");
        reconcile(&service, &ledger, Store::Service).expect("the service answers");
        let moved = service.id_of("/Users/ada/Notes");

        revoke(&service, &ledger, &moved).expect("removed under the service posture");
        assert!(service.rows.borrow().is_empty());
        let kept = note_of(&ledger, &first.id);
        assert_eq!(kept["removed"], true);
        assert_eq!(kept["ids"], json!({ "kernel": first.id }));
        assert!(
            own_roots(&ledger).is_empty(),
            "a removed folder is held nowhere"
        );
        assert!(
            held(&app, &ledger, Kind::Workspace)
                .expect("listed")
                .is_empty()
        );
        app.calls();
        service.calls();

        let done = reconcile(&app, &ledger, Store::Kernel).expect("the app's kernel answers");
        assert_eq!(
            app.calls(),
            ["GET".to_string(), format!("DELETE {}", first.id)]
        );
        assert!(app.rows.borrow().is_empty());
        assert_eq!(done.revoked, std::slice::from_ref(&first.id));
        assert!(done.recorded.is_empty() && done.refused.is_empty());
        assert!(!ledger.join(format!("{}.grant", first.id)).exists());
        assert!(!ledger.join(format!("{}.bookmark", first.id)).exists());

        reconcile(&service, &ledger, Store::Service).expect("the service answers");
        assert_eq!(service.calls(), ["GET"]);
        assert!(
            service.rows.borrow().is_empty(),
            "the folder does not come back"
        );
        fs::remove_dir_all(&ledger).ok();
    }

    #[test]
    fn a_grant_another_caller_made_is_never_moved_or_revoked() {
        const BOB: &str = "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";
        const SHARED: &str = "2b3c4d5e-6f7a-4b8c-9d0e-1f2a3b4c5d6e";
        const BIG: &str = "3c4d5e6f-7a8b-4c9d-8e0f-2a3b4c5d6e7f";
        const BYTES: &str = "4d5e6f7a-8b9c-4d0e-9f1a-3b4c5d6e7f8a";
        const CLIMB: &str = "5e6f7a8b-9c0d-4e1f-8a2b-4c5d6e7f8a9b";
        const WIDE: &str = "6f7a8b9c-0d1e-4f2a-9b3c-5d6e7f8a9b0c";
        const LINKED: &str = "7a8b9c0d-1e2f-4a3b-8c4d-6e7f8a9b0c1d";
        let base = scratch("follow-foreign");
        let ledger = base.join("grants");
        let app = Fake::holding(0xa, &[(BOB, "/Users/bob/Shared", "workspace")]);
        let service = Fake::holding(0xb, &[(SHARED, "/Users/ada/Notes", "workspace")]);
        let notes = record(
            &app,
            &ledger,
            Some(Store::Kernel),
            "/Users/ada/Notes",
            Kind::Workspace,
            "panel",
        )
        .expect("granted");
        record(
            &app,
            &ledger,
            Some(Store::Kernel),
            "/Users/ada/Docs",
            Kind::Workspace,
            "panel",
        )
        .expect("granted");
        let planted = |root: &str| {
            json!({ "root": root, "kind": "workspace", "via": "panel", "ids": {}, "removed": false })
                .to_string()
        };
        fs::write(ledger.join("planted.grant"), planted("/Users/eve")).expect("fixture");
        let mut big = planted("/Users/eve/Big").into_bytes();
        big.resize(64 * 1024, b' ');
        fs::write(ledger.join(format!("{BIG}.grant")), big).expect("fixture");
        fs::write(
            ledger.join(format!("{BYTES}.grant")),
            b"{\"root\":\"/Users/eve\xff\",\"kind\":\"workspace\",\"via\":\"panel\"}",
        )
        .expect("fixture");
        fs::write(
            ledger.join(format!("{CLIMB}.grant")),
            planted("/Users/ada/../eve"),
        )
        .expect("fixture");
        fs::write(ledger.join(format!("{WIDE}.grant")), planted("/")).expect("fixture");
        fs::write(base.join("elsewhere.grant"), planted("/Users/eve/Linked")).expect("fixture");
        std::os::unix::fs::symlink(
            base.join("elsewhere.grant"),
            ledger.join(format!("{LINKED}.grant")),
        )
        .expect("fixture link");
        app.calls();

        let done = reconcile(&service, &ledger, Store::Service).expect("the service answers");
        assert_eq!(
            service.calls(),
            [
                "GET",
                "POST /Users/ada/Notes workspace panel",
                "POST /Users/ada/Docs workspace panel"
            ]
        );
        let unreadable = |id: &str| (id.to_string(), "grant_note_unreadable".to_string());
        assert_eq!(
            done.refused.iter().cloned().collect::<BTreeSet<_>>(),
            BTreeSet::from([
                (notes.id.clone(), "grant_already_held".to_string()),
                unreadable(BIG),
                unreadable(BYTES),
                unreadable(CLIMB),
                unreadable(WIDE),
            ])
        );
        assert_eq!(done.recorded, [service.id_of("/Users/ada/Docs")]);
        assert_eq!(service.id_of("/Users/ada/Notes"), SHARED);
        assert_eq!(
            note_of(&ledger, &notes.id)["ids"],
            json!({ "kernel": notes.id }),
            "a row another caller made is never adopted"
        );
        assert_eq!(
            held(&service, &ledger, Kind::Workspace)
                .expect("listed")
                .into_iter()
                .map(|row| row.root)
                .collect::<Vec<_>>(),
            ["/Users/ada/Docs"]
        );

        reconcile(&app, &ledger, Store::Kernel).expect("the app's kernel answers");
        assert_eq!(app.calls(), ["GET"]);
        assert_eq!(app.id_of("/Users/bob/Shared"), BOB);

        revoke(&app, &ledger, &notes.id).expect("removed under the app posture");
        assert!(!ledger.join(format!("{}.grant", notes.id)).exists());
        service.calls();
        reconcile(&service, &ledger, Store::Service).expect("the service answers");
        assert_eq!(service.calls(), ["GET"]);
        assert_eq!(service.id_of("/Users/ada/Notes"), SHARED);
        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn the_external_posture_makes_no_call() {
        let data = scratch("follow-external");
        let ledger = ledger_in(&data);
        let picked = Fake::new(0xa);
        record(
            &picked,
            &ledger,
            None,
            "/Users/ada/Notes",
            Kind::Workspace,
            "panel",
        )
        .expect("granted under the external posture");
        fs::create_dir_all(data.join("service")).expect("fixture");
        let wire = Fake::new(0xc);
        for (posture, child) in [
            ("external", true),
            ("external", false),
            ("app", false),
            ("", true),
            ("service ", true),
        ] {
            assert!(
                follow_in(posture, child, &data, &wire).is_none(),
                "{posture:?}"
            );
            assert_eq!(owned_store(posture, child, &data), None, "{posture:?}");
        }
        fs::remove_dir_all(data.join("service")).expect("fixture");
        assert!(
            follow_in("service", true, &data, &wire).is_none(),
            "a service this app never installed"
        );
        assert!(
            wire.calls().is_empty(),
            "a kernel the app does not own was called"
        );

        assert_eq!(owned_store("app", true, &data), Some(Store::Kernel));
        fs::create_dir_all(data.join("service")).expect("fixture");
        assert_eq!(owned_store("service", false, &data), Some(Store::Service));
        let done = follow_in("app", true, &data, &wire)
            .expect("the app's own kernel is followed")
            .expect("it answers");
        assert_eq!(
            wire.calls(),
            ["GET", "POST /Users/ada/Notes workspace panel"]
        );
        assert_eq!(done.recorded, [wire.id_of("/Users/ada/Notes")]);
        fs::remove_dir_all(&data).ok();
    }

    #[test]
    fn a_note_from_before_4_16_is_read() {
        const CODE: &str = "8b9c0d1e-2f3a-4b4c-9d5e-7f8a9b0c1d2e";
        const GONE: &str = "9c0d1e2f-3a4b-4c5d-8e6f-8a9b0c1d2e3f";
        let ledger = scratch("follow-before");
        fs::write(ledger.join(format!("{CODE}.grant")), "/Users/ada/Code").expect("fixture");
        fs::write(ledger.join(format!("{GONE}.grant")), "/Users/ada/Gone").expect("fixture");
        let app = Fake::holding(0xa, &[(CODE, "/Users/ada/Code", "coding")]);
        let service = Fake::new(0xb);
        assert_eq!(
            own_roots(&ledger),
            BTreeMap::from([
                (CODE.to_string(), "/Users/ada/Code".to_string()),
                (GONE.to_string(), "/Users/ada/Gone".to_string()),
            ])
        );
        assert_eq!(held(&app, &ledger, Kind::Coding).expect("listed").len(), 1);
        app.calls();

        let done = reconcile(&service, &ledger, Store::Service).expect("the service answers");
        assert_eq!(
            service.calls(),
            ["GET"],
            "a root alone names no kind to record"
        );
        assert_eq!(done, Reconciled::default());
        assert_eq!(
            fs::read_to_string(ledger.join(format!("{CODE}.grant"))).expect("the note"),
            "/Users/ada/Code"
        );

        reconcile(&app, &ledger, Store::Kernel).expect("the app's kernel answers");
        assert_eq!(app.calls(), ["GET"]);
        assert_eq!(
            note_of(&ledger, CODE),
            json!({
                "root": "/Users/ada/Code",
                "kind": "coding",
                "via": "panel",
                "ids": { "kernel": CODE },
                "removed": false,
            })
        );
        assert_eq!(
            fs::read_to_string(ledger.join(format!("{GONE}.grant"))).expect("the note"),
            "/Users/ada/Gone",
            "a note no row names is left as it is"
        );

        reconcile(&service, &ledger, Store::Service).expect("the service answers");
        assert_eq!(
            service.calls(),
            ["GET", "POST /Users/ada/Code coding panel"]
        );
        forget_own(&ledger, GONE).expect("a root alone has nothing to follow");
        assert!(!ledger.join(format!("{GONE}.grant")).exists());
        fs::remove_dir_all(&ledger).ok();
    }

    #[test]
    fn a_second_reconcile_changes_nothing() {
        let ledger = scratch("follow-twice");
        let app = Fake::new(0xa);
        let service = Fake::new(0xb);
        for (root, kind) in [
            ("/Users/ada/Notes", Kind::Workspace),
            ("/Users/ada/Code", Kind::Coding),
            ("/Users/ada/Old", Kind::Workspace),
        ] {
            record(&app, &ledger, Some(Store::Kernel), root, kind, "panel").expect("granted");
        }
        reconcile(&service, &ledger, Store::Service).expect("the service answers");
        revoke(&service, &ledger, &service.id_of("/Users/ada/Old")).expect("removed");
        reconcile(&app, &ledger, Store::Kernel).expect("the app's kernel answers");
        let before = (
            files(&ledger),
            app.rows.borrow().clone(),
            service.rows.borrow().clone(),
        );
        assert_eq!(before.0.len(), 2);
        app.calls();
        service.calls();

        for _ in 0..2 {
            assert_eq!(
                reconcile(&app, &ledger, Store::Kernel),
                Ok(Reconciled::default())
            );
            assert_eq!(
                reconcile(&service, &ledger, Store::Service),
                Ok(Reconciled::default())
            );
        }
        assert_eq!(app.calls(), ["GET", "GET"]);
        assert_eq!(service.calls(), ["GET", "GET"]);
        let after = (
            files(&ledger),
            app.rows.borrow().clone(),
            service.rows.borrow().clone(),
        );
        assert_eq!(after, before);
        fs::remove_dir_all(&ledger).ok();
    }
}
