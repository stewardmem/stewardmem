use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use std::time::{Duration, Instant};

use crate::jobs::{Gate, JobStreamError, Streams, Ticket};

static PINS: Streams = Streams::new();
use crate::mirror::{
    DEBOUNCE, Dirs, Entry, Fetched, HOURLY, Index, Kept, Ledger, Listing, MAX_FILE_BYTES, Nudge,
    Pace, Plan, Seat, Source, Trigger, Wake, Wire, adopt, available, copy_on, follow_changes, load,
    mirror_on_store, plan_sync, record_at, removable, resolve_inside, save, sync,
};
use crate::proof_pins::external;
use crate::sidecar::Kernel;

const OLD: &str = "0b5c8f6e-2d1a-4c3b-9e7f-1a2b3c4d5e6f";
const NEW: &str = "7d9e0f1a-3b4c-4d5e-8f6a-7b8c9d0e1f2a";

fn scratch(name: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "brain-mirror-pins-{name}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::remove_dir_all(&dir).ok();
    fs::create_dir_all(&dir).expect("the pin creates its own fixture dir");
    dir.canonicalize().expect("the fixture dir resolves")
}

fn folder(base: &Path, name: &str) -> String {
    let dir = base.join(name);
    fs::create_dir_all(&dir).expect("fixture folder");
    dir.display().to_string()
}

fn kept(path: &str) -> Kept {
    Kept {
        path: path.to_string(),
        updated: format!("stamp-of-{path}"),
        size: 0,
        modified: 0,
        mode: 0,
    }
}

fn index(grant: &str, root: &str, files: &[(i64, &str)]) -> Index {
    let mut index = Index::fresh(grant, root);
    for (id, path) in files {
        index.files.insert(*id, kept(path));
    }
    index
}

#[derive(Default)]
struct Fake {
    imported: Vec<String>,
    refuse_revoke: &'static [&'static str],
    calls: RefCell<Vec<String>>,
    seen_at_revoke: RefCell<Vec<Vec<String>>>,
    watch: Option<String>,
}

impl Fake {
    fn listing(&self) -> Vec<String> {
        let Some(root) = &self.watch else {
            return Vec::new();
        };
        let mut names: Vec<String> = fs::read_dir(root)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }
}

impl Ledger for Fake {
    fn record(&self, root: &str) -> Result<String, String> {
        self.calls.borrow_mut().push(format!("record {root}"));
        Ok(NEW.to_string())
    }

    fn revoke(&self, id: &str) -> Result<(), String> {
        self.calls.borrow_mut().push(format!("revoke {id}"));
        self.seen_at_revoke.borrow_mut().push(self.listing());
        if self.refuse_revoke.contains(&id) {
            return Err("grant_unreachable".to_string());
        }
        Ok(())
    }

    fn imported(&self) -> Result<Vec<String>, String> {
        Ok(self.imported.clone())
    }

    fn holds(&self, id: &str, _root: &str) -> Result<bool, String> {
        Ok(id != "0f0f0f0f-0f0f-4f0f-8f0f-0f0f0f0f0f0f")
    }
}

fn written(root: &str, names: &[&str]) {
    for name in names {
        fs::write(Path::new(root).join(name), format!("# {name}\n")).expect("fixture file");
    }
}

#[test]
fn a_second_export_grant_revokes_the_first_after_its_files_are_removed() {
    let base = scratch("switch");
    let first = folder(&base, "First");
    let second = folder(&base, "Second");
    written(&first, &["garden-1.md", "plan-2.md", "my-own-notes.md"]);
    let dirs = Dirs::under(&base.join("data"));
    save(
        &dirs.index,
        &index(OLD, &first, &[(1, "garden-1.md"), (2, "plan-2.md")]),
    )
    .expect("the first index is kept");
    let ledger = Fake {
        watch: Some(first.clone()),
        ..Fake::default()
    };

    adopt(&ledger, &dirs, &second).expect("the second folder is adopted");

    assert_eq!(
        ledger.calls.take(),
        [format!("record {second}"), format!("revoke {OLD}")]
    );
    assert_eq!(
        ledger.seen_at_revoke.take(),
        [vec!["my-own-notes.md".to_string()]],
        "the first grant is revoked only once StewardMem's files are gone, and the person's own file stays"
    );
    let now = load(&dirs.index)
        .expect("the index reads")
        .expect("an index is kept");
    assert_eq!(now, Index::fresh(NEW, &second));
    fs::remove_dir_all(&base).ok();
}

#[test]
fn a_first_folder_that_cannot_be_left_keeps_its_grant_and_the_new_one_is_taken_back() {
    let base = scratch("stuck");
    let first = folder(&base, "First");
    let second = folder(&base, "Second");
    written(&first, &["garden-1.md"]);
    let dirs = Dirs::under(&base.join("data"));
    save(&dirs.index, &index(OLD, &first, &[(1, "garden-1.md")])).expect("index");
    let ledger = Fake {
        refuse_revoke: &[OLD],
        ..Fake::default()
    };

    let refused = adopt(&ledger, &dirs, &second).expect_err("the first grant could not be revoked");

    assert_eq!(refused, "grant_unreachable");
    assert_eq!(
        ledger.calls.take(),
        [
            format!("record {second}"),
            format!("revoke {OLD}"),
            format!("revoke {NEW}")
        ]
    );
    let kept = load(&dirs.index).expect("reads").expect("kept");
    assert_eq!(kept.grant_id, OLD);
    assert!(
        kept.files.is_empty(),
        "the removed file left the index: {kept:?}"
    );
    fs::remove_dir_all(&base).ok();
}

#[test]
fn copy_ends_name_the_grant_left_behind() {
    let base = scratch("left-behind");
    let first = folder(&base, "First");
    let second = folder(&base, "Second");
    let dirs = Dirs::under(&base.join("data"));
    save(&dirs.index, &index(OLD, &first, &[])).expect("index");
    let ledger = Fake {
        refuse_revoke: &[OLD, NEW],
        ..Fake::default()
    };

    assert_eq!(
        adopt(&ledger, &dirs, &second),
        Err(format!(
            "mirror_grant_left: id {NEW}, reason grant_unreachable"
        ))
    );
    let kept = load(&dirs.index).expect("reads").expect("kept");
    assert_eq!(kept.grant_id, OLD);

    let shut = PathBuf::from(folder(&base, "shut"));
    let sealed = |mode| fs::set_permissions(&shut, fs::Permissions::from_mode(mode)).expect("mode");
    sealed(0o500);
    let refused = [&[NEW][..], &[]].map(|refuse_revoke| {
        let ledger = Fake {
            refuse_revoke,
            ..Fake::default()
        };
        adopt(&ledger, &Dirs::under(&shut), &second)
    });
    sealed(0o700);
    assert_eq!(
        refused,
        [
            Err(format!(
                "mirror_grant_left: id {NEW}, reason mirror_index_unwritable"
            )),
            Err("mirror_index_unwritable".to_string())
        ],
        "a grant that was taken back is not said to be left"
    );
    fs::remove_dir_all(&base).ok();
}

#[test]
fn choosing_the_same_folder_again_changes_nothing() {
    let base = scratch("same");
    let first = folder(&base, "First");
    written(&first, &["garden-1.md"]);
    let dirs = Dirs::under(&base.join("data"));
    let before = index(OLD, &first, &[(1, "garden-1.md")]);
    save(&dirs.index, &before).expect("index");
    let ledger = Fake::default();

    adopt(&ledger, &dirs, &first).expect("the same folder is no change");

    assert!(ledger.calls.take().is_empty());
    assert_eq!(load(&dirs.index).expect("reads"), Some(before));
    assert!(Path::new(&first).join("garden-1.md").exists());
    fs::remove_dir_all(&base).ok();
}

#[test]
fn a_folder_that_is_imported_is_never_the_copy() {
    let base = scratch("imported");
    let notes = folder(&base, "Notes");
    let inside = folder(&base, "Notes/Copy");
    let outside = folder(&base, "Notes2");
    let dirs = Dirs::under(&base.join("data"));
    let ledger = Fake {
        imported: vec![notes.clone()],
        ..Fake::default()
    };
    for root in [&notes, &inside] {
        assert_eq!(
            adopt(&ledger, &dirs, root),
            Err("mirror_folder_imported".to_string()),
            "{root}"
        );
    }
    let parent = Fake {
        imported: vec![inside.clone()],
        ..Fake::default()
    };
    assert_eq!(
        adopt(&parent, &dirs, &notes),
        Err("mirror_folder_imported".to_string())
    );
    assert!(ledger.calls.take().is_empty() && parent.calls.take().is_empty());
    adopt(&ledger, &dirs, &outside).expect("a sibling with a longer name is not inside");
    fs::remove_dir_all(&base).ok();
}

#[test]
fn only_a_regular_file_in_the_index_and_inside_the_root_is_removable() {
    let base = scratch("removable");
    let root = folder(&base, "Copy");
    let elsewhere = folder(&base, "Elsewhere");
    written(&root, &["garden-1.md"]);
    written(&elsewhere, &["secret.md"]);
    fs::create_dir(Path::new(&root).join("plan-2.md")).expect("a folder at the name");
    std::os::unix::fs::symlink(
        Path::new(&elsewhere).join("secret.md"),
        Path::new(&root).join("link-3.md"),
    )
    .expect("a link at the name");
    let index = index(
        OLD,
        &root,
        &[
            (1, "garden-1.md"),
            (2, "plan-2.md"),
            (3, "link-3.md"),
            (4, "../Elsewhere/secret.md"),
            (5, "gone-5.md"),
        ],
    );

    assert_eq!(
        removable(&index, 1),
        Ok(Some(Path::new(&root).join("garden-1.md")))
    );
    assert_eq!(
        removable(&index, 2),
        Err("mirror_file_not_regular".to_string())
    );
    assert_eq!(removable(&index, 3), Err("mirror_path_escape".to_string()));
    assert_eq!(removable(&index, 4), Err("mirror_path_escape".to_string()));
    assert_eq!(removable(&index, 5), Ok(None));
    assert_eq!(removable(&index, 9), Err("mirror_file_unknown".to_string()));
    assert!(Path::new(&elsewhere).join("secret.md").exists());
    fs::remove_dir_all(&base).ok();
}

#[test]
fn the_index_round_trips_and_a_damaged_one_is_named() {
    let base = scratch("index");
    let dirs = Dirs::under(&base.join("data"));
    assert_eq!(load(&dirs.index), Ok(None));
    let kept = index(
        OLD,
        "/Users/ada/Copy",
        &[(1, "garden-1.md"), (12, "plan-12.md")],
    );
    save(&dirs.index, &kept).expect("saved");
    assert_eq!(load(&dirs.index), Ok(Some(kept)));
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &fs::metadata(&dirs.index).expect("the index").permissions(),
    );
    assert_eq!(mode & 0o777, 0o600);
    assert!(
        !dirs.index.with_extension("json.tmp").exists(),
        "no half index is left beside it"
    );
    for damaged in [
        "{",
        "{\"version\":1}",
        "{\"version\":9,\"grant_id\":\"0b5c8f6e-2d1a-4c3b-9e7f-1a2b3c4d5e6f\",\"root\":\"/a\",\"files\":{}}",
        "{\"version\":1,\"grant_id\":\"../x\",\"root\":\"/a\",\"files\":{}}",
    ] {
        fs::write(&dirs.index, damaged).expect("fixture");
        assert_eq!(
            load(&dirs.index),
            Err("mirror_index_corrupt".to_string()),
            "{damaged}"
        );
    }
    fs::remove_dir_all(&base).ok();
}

fn entries(rows: &[(i64, &str)]) -> Vec<Entry> {
    rows.iter()
        .map(|(id, updated)| Entry {
            id: *id,
            updated: (*updated).to_string(),
        })
        .collect()
}

#[test]
fn the_same_manifest_twice_plans_nothing() {
    let manifest = entries(&[(1, "a"), (2, "b")]);
    let mut index = index(OLD, "/Users/ada/Copy", &[]);
    assert_eq!(
        plan_sync(&manifest, &index),
        Plan {
            write: vec![1, 2],
            delete: vec![]
        }
    );
    for (id, updated) in [(1, "a"), (2, "b")] {
        index.files.insert(
            id,
            Kept {
                updated: updated.to_string(),
                ..kept(&format!("r-{id}.md"))
            },
        );
    }
    assert_eq!(plan_sync(&manifest, &index), Plan::default());
    assert_eq!(plan_sync(&manifest, &index), Plan::default());
    assert_eq!(
        plan_sync(&entries(&[(1, "a"), (2, "b2")]), &index),
        Plan {
            write: vec![2],
            delete: vec![]
        },
        "a changed record plans one write"
    );
}

#[test]
fn a_manifest_that_shrank_deletes_exactly_the_difference() {
    let index = index(
        OLD,
        "/Users/ada/Copy",
        &[(1, "a-1.md"), (2, "b-2.md"), (3, "c-3.md")],
    );
    let stamped = |ids: &[i64]| {
        ids.iter()
            .map(|id| Entry {
                id: *id,
                updated: index.files[id].updated.clone(),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        plan_sync(&stamped(&[1, 3]), &index),
        Plan {
            write: vec![],
            delete: vec![2]
        }
    );
    assert_eq!(
        plan_sync(&[], &index),
        Plan {
            write: vec![],
            delete: vec![1, 2, 3]
        }
    );
}

#[test]
fn resolve_inside_refuses_a_parent_an_absolute_path_and_a_linked_part() {
    let base = scratch("inside");
    let root = PathBuf::from(folder(&base, "Copy"));
    let elsewhere = folder(&base, "Elsewhere");
    fs::create_dir(root.join("notes")).expect("fixture");
    std::os::unix::fs::symlink(&elsewhere, root.join("out")).expect("fixture link");
    std::os::unix::fs::symlink(&root, base.join("Alias")).expect("fixture link");

    assert_eq!(
        resolve_inside(&root, "garden-1.md"),
        Ok(root.join("garden-1.md"))
    );
    assert_eq!(
        resolve_inside(&root, "notes/garden-1.md"),
        Ok(root.join("notes/garden-1.md"))
    );
    for relative in [
        "../garden-1.md",
        "/etc/passwd",
        "notes/../../garden-1.md",
        "",
        ".",
        "out",
        "out/garden-1.md",
    ] {
        assert_eq!(
            resolve_inside(&root, relative),
            Err("mirror_path_escape".to_string()),
            "{relative:?}"
        );
    }
    for bad_root in [base.join("Alias"), PathBuf::from("Copy"), root.join("..")] {
        assert_eq!(
            resolve_inside(&bad_root, "garden-1.md"),
            Err("mirror_path_escape".to_string()),
            "{bad_root:?}"
        );
    }
    fs::remove_dir_all(&base).ok();
}

#[derive(Default)]
struct Store {
    records: Mutex<BTreeMap<i64, (String, String)>>,
    withheld: u64,
    asked: Mutex<Vec<i64>>,
}

impl Store {
    fn with(records: &[(i64, &str, &str)]) -> Self {
        let store = Store::default();
        for (id, name, content) in records {
            store.put(*id, name, content);
        }
        store
    }

    fn put(&self, id: i64, name: &str, content: &str) {
        self.records
            .lock()
            .expect("records")
            .insert(id, (name.to_string(), content.to_string()));
    }
}

impl Source for Store {
    fn listing(&self) -> Result<Listing, String> {
        let records = self.records.lock().expect("records");
        Ok(Listing {
            entries: records
                .iter()
                .map(|(id, (_, content))| Entry {
                    id: *id,
                    updated: format!("{}:{content}", content.len()),
                })
                .collect(),
            withheld: self.withheld,
            next_expiry: None,
        })
    }

    fn file(&self, id: i64) -> Result<Fetched, String> {
        self.asked.lock().expect("asked").push(id);
        let records = self.records.lock().expect("records");
        let (name, content) = records
            .get(&id)
            .ok_or_else(|| "record_not_found".to_string())?;
        Ok(Fetched {
            id,
            name: name.clone(),
            content: content.clone(),
        })
    }
}

fn listing(root: &str) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root)
        .expect("the folder lists")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn one_by_one() -> Pace {
    Pace {
        in_flight: 1,
        index_every: 1,
    }
}

#[test]
fn a_file_is_written_beside_then_renamed_into_place_then_indexed() {
    let base = scratch("order");
    let root = folder(&base, "Copy");
    let dirs = Dirs::under(&base.join("data"));
    save(&dirs.index, &Index::fresh(OLD, &root)).expect("index");
    fs::write(Path::new(&root).join("garden-1.md.tmp"), "half a note").expect("a stale tmp");
    fs::create_dir(Path::new(&root).join("plan-2.md.tmp")).expect("a folder at the tmp name");
    let store = Store::with(&[
        (1, "garden-1.md", "# Garden\n\nTomatoes.\n\nurn:ump:1\n"),
        (2, "plan-2.md", "# Plan\n\nurn:ump:2\n"),
        (3, "quarter-3.md", "# Quarter\n\nurn:ump:3\n"),
    ]);
    let seen = RefCell::new(Vec::new());
    let ledger = Fake::default();

    let synced = sync(&ledger, &store, &dirs, one_by_one(), |done, total| {
        let names = listing(&root);
        let indexed = load(&dirs.index).expect("reads").expect("kept").files.len();
        seen.borrow_mut().push((done, total, names, indexed));
    })
    .expect("the sync runs");

    assert_eq!(synced.written, 2);
    assert_eq!(synced.refused, [(2, "mirror_file_unwritable".to_string())]);
    for (done, total, names, indexed) in seen.take() {
        assert_eq!(total, 3);
        assert_eq!(
            indexed,
            names.iter().filter(|name| name.ends_with(".md")).count(),
            "after file {done} the index lists what is in place: {names:?}"
        );
        assert!(
            names
                .iter()
                .all(|name| name.ends_with(".md") || name == "plan-2.md.tmp"),
            "no half file is left beside a placed one: {names:?}"
        );
    }
    assert_eq!(
        listing(&root),
        ["garden-1.md", "plan-2.md.tmp", "quarter-3.md"],
        "the final name is reached only by renaming the file beside it"
    );
    assert_eq!(
        fs::read_to_string(Path::new(&root).join("garden-1.md")).expect("placed"),
        "# Garden\n\nTomatoes.\n\nurn:ump:1\n"
    );
    let index = load(&dirs.index).expect("reads").expect("kept");
    assert_eq!(index.files.keys().copied().collect::<Vec<_>>(), [1, 3]);
    let last = index.last.expect("the sync is noted");
    assert_eq!((last.withheld, last.unwritten), (0, 1));
    fs::remove_dir_all(&base).ok();
}

#[test]
fn a_record_over_one_mebibyte_is_refused_and_counted_never_cut() {
    let base = scratch("cap");
    let root = folder(&base, "Copy");
    let dirs = Dirs::under(&base.join("data"));
    save(&dirs.index, &Index::fresh(OLD, &root)).expect("index");
    let exact = "x".repeat(MAX_FILE_BYTES);
    let over = "x".repeat(MAX_FILE_BYTES + 1);
    let store = Store {
        withheld: 2,
        ..Store::with(&[(1, "big-1.md", &exact), (2, "bigger-2.md", &over)])
    };

    let synced =
        sync(&Fake::default(), &store, &dirs, Pace::default(), |_, _| {}).expect("the sync runs");

    assert_eq!(synced.written, 1);
    assert_eq!(synced.refused, [(2, "mirror_file_too_large".to_string())]);
    assert_eq!(listing(&root), ["big-1.md"]);
    assert_eq!(
        fs::metadata(Path::new(&root).join("big-1.md"))
            .expect("placed")
            .len(),
        MAX_FILE_BYTES as u64
    );
    let last = load(&dirs.index)
        .expect("reads")
        .expect("kept")
        .last
        .expect("noted");
    assert_eq!((last.withheld, last.unwritten), (2, 1));
    fs::remove_dir_all(&base).ok();
}

#[test]
fn a_sync_for_a_grant_that_is_not_live_writes_nothing() {
    let base = scratch("dead");
    let root = folder(&base, "Copy");
    let dirs = Dirs::under(&base.join("data"));
    save(
        &dirs.index,
        &Index::fresh("0f0f0f0f-0f0f-4f0f-8f0f-0f0f0f0f0f0f", &root),
    )
    .expect("index");
    let store = Store::with(&[(1, "garden-1.md", "# Garden\n")]);
    assert_eq!(
        sync(&Fake::default(), &store, &dirs, Pace::default(), |_, _| {}),
        Err("grant_not_live".to_string())
    );
    assert!(listing(&root).is_empty());
    assert!(store.asked.lock().expect("asked").is_empty());
    fs::remove_dir_all(&base).ok();
}

#[test]
fn a_file_the_person_changed_or_removed_is_written_again_and_nothing_else_is() {
    let base = scratch("restore");
    let root = folder(&base, "Copy");
    let dirs = Dirs::under(&base.join("data"));
    save(&dirs.index, &Index::fresh(OLD, &root)).expect("index");
    fs::write(Path::new(&root).join("garden-1.md"), "left by a crash").expect("an unlisted file");
    let store = Store::with(&[
        (1, "garden-1.md", "# Garden\n"),
        (2, "plan-2.md", "# Plan\n"),
        (3, "quarter-3.md", "# Quarter\n"),
    ]);
    let run = || {
        sync(&Fake::default(), &store, &dirs, Pace::default(), |_, _| {}).expect("the sync runs")
    };

    assert_eq!(run().written, 3);
    assert_eq!(
        fs::read_to_string(Path::new(&root).join("garden-1.md")).expect("placed"),
        "# Garden\n"
    );
    fs::write(
        Path::new(&root).join("garden-1.md"),
        "# Garden, edited by hand\n",
    )
    .expect("edit");
    fs::remove_file(Path::new(&root).join("plan-2.md")).expect("remove");
    store.asked.lock().expect("asked").clear();

    assert_eq!(run().written, 2);
    let mut asked = store.asked.lock().expect("asked").clone();
    asked.sort_unstable();
    assert_eq!(
        asked,
        [1, 2],
        "the fetch order under four in flight is not pinned"
    );
    assert_eq!(
        fs::read_to_string(Path::new(&root).join("garden-1.md")).expect("placed"),
        "# Garden\n"
    );
    store.asked.lock().expect("asked").clear();
    assert_eq!(run().written, 0);
    assert!(store.asked.lock().expect("asked").is_empty());
    fs::remove_dir_all(&base).ok();
}

fn mode_of(path: &Path) -> u32 {
    fs::symlink_metadata(path)
        .expect("placed")
        .permissions()
        .mode()
        & 0o777
}

#[test]
fn a_record_file_is_its_owners_alone_and_a_widened_one_is_written_again() {
    let base = scratch("mode");
    let root = folder(&base, "Copy");
    let dirs = Dirs::under(&base.join("data"));
    save(&dirs.index, &Index::fresh(OLD, &root)).expect("index");
    fs::write(Path::new(&root).join("garden-1.md.tmp"), "a stale tmp").expect("fixture");
    fs::set_permissions(
        Path::new(&root).join("garden-1.md.tmp"),
        fs::Permissions::from_mode(0o666),
    )
    .expect("fixture");
    let store = Store::with(&[
        (1, "garden-1.md", "# Garden\n"),
        (2, "plan-2.md", "# Plan\n"),
    ]);
    let run = || {
        sync(&Fake::default(), &store, &dirs, Pace::default(), |_, _| {}).expect("the sync runs")
    };

    assert_eq!(run().written, 2);
    for name in ["garden-1.md", "plan-2.md"] {
        assert_eq!(mode_of(&Path::new(&root).join(name)), 0o600, "{name}");
    }
    let index = load(&dirs.index).expect("reads").expect("kept");
    assert_eq!(
        index
            .files
            .values()
            .map(|kept| kept.mode & 0o777)
            .collect::<Vec<_>>(),
        [0o600, 0o600]
    );

    fs::set_permissions(
        Path::new(&root).join("garden-1.md"),
        fs::Permissions::from_mode(0o644),
    )
    .expect("widen");
    store.asked.lock().expect("asked").clear();
    assert_eq!(run().written, 1);
    assert_eq!(*store.asked.lock().expect("asked"), [1]);
    assert_eq!(mode_of(&Path::new(&root).join("garden-1.md")), 0o600);
    assert_eq!(run().written, 0);
    fs::remove_dir_all(&base).ok();
}

pub(crate) fn stub(
    routes: Vec<(&'static str, String, String)>,
) -> (u16, std::sync::Arc<Mutex<Vec<String>>>) {
    stub_by(move |line| {
        routes
            .iter()
            .find(|(path, _, _)| line.starts_with(&format!("GET {path} ")))
            .map(|(_, status, body)| (status.clone(), body.clone()))
    })
}

fn stub_by(
    answers: impl Fn(&str) -> Option<(String, String)> + Send + 'static,
) -> (u16, std::sync::Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let head = request_head(&mut stream);
            let line = head.lines().next().unwrap_or_default().to_string();
            log.lock().expect("log").push(head);
            let (status, body) =
                answers(&line).unwrap_or(("404 Not Found".to_string(), String::new()));
            let answer = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(answer.as_bytes()).ok();
        }
    });
    (port, seen)
}

fn request_head(stream: &mut TcpStream) -> String {
    let mut raw = Vec::new();
    let mut buf = [0u8; 1024];
    while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buf).expect("read");
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
    }
    String::from_utf8_lossy(&raw).into_owned()
}

#[test]
fn the_wire_pages_the_manifest_and_refuses_a_file_past_its_cap() {
    let ok = "200 OK".to_string();
    let file = |id: i64, name: &str| {
        serde_json::json!({ "id": id, "name": name, "content": "# Note\n" }).to_string()
    };
    let (port, seen) = stub(vec![
        (
            "/ump/manifest?cursor=0&limit=1000&expiry=true",
            ok.clone(),
            r#"{"ids":[{"id":1,"updated":"a"},{"id":2,"updated":"b"}],"withheld":1,"next_cursor":2,"next_expiry":900}"#.to_string(),
        ),
        (
            "/ump/manifest?cursor=2&limit=1000&expiry=true",
            ok.clone(),
            r#"{"ids":[{"id":5,"updated":"c"}],"withheld":0,"next_cursor":null,"next_expiry":600}"#.to_string(),
        ),
        ("/ump/file/1", ok.clone(), file(1, "garden-1.md")),
        (
            "/ump/file/2",
            ok.clone(),
            serde_json::json!({ "id": 2, "name": "big-2.md", "content": "x".repeat(3 * 1024 * 1024) })
                .to_string(),
        ),
        ("/ump/file/3", ok.clone(), file(3, "../escape-3.md")),
        ("/ump/file/4", ok.clone(), file(4, "garden-1.md")),
        (
            "/ump/file/6",
            "403 Forbidden".to_string(),
            r#"{"error":{"code":"record_withheld","message":"held back"}}"#.to_string(),
        ),
    ]);
    let kernel = Kernel {
        port,
        bearer: external("shell-bearer"),
    };
    let wire = Wire { kernel: &kernel };

    let listed = wire.listing().expect("two pages");
    assert_eq!(
        listed
            .entries
            .iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        [1, 2, 5]
    );
    assert_eq!(listed.withheld, 1);
    assert_eq!(listed.next_expiry, Some(600), "the earliest of all pages");
    assert_eq!(
        wire.file(1),
        Ok(Fetched {
            id: 1,
            name: "garden-1.md".to_string(),
            content: "# Note\n".to_string()
        })
    );
    assert_eq!(wire.file(2), Err("mirror_file_too_large".to_string()));
    assert_eq!(wire.file(3), Err("mirror_file_invalid".to_string()));
    assert_eq!(wire.file(4), Err("mirror_file_invalid".to_string()));
    assert_eq!(wire.file(6), Err("record_withheld".to_string()));
    let heads = seen.lock().expect("log");
    assert!(
        heads
            .iter()
            .all(|head| head.contains("Authorization: Bearer shell-bearer\r\n")),
        "every request carries the bearer"
    );
}

#[test]
fn a_manifest_that_does_not_move_forward_is_refused() {
    let ok = "200 OK".to_string();
    for (first, second) in [
        (
            r#"{"ids":[{"id":3,"updated":"a"}],"withheld":0,"next_cursor":3}"#,
            r#"{"ids":[{"id":3,"updated":"a"}],"withheld":0,"next_cursor":null}"#,
        ),
        (
            r#"{"ids":[{"id":3,"updated":"a"}],"withheld":0,"next_cursor":3}"#,
            r#"{"ids":[],"withheld":0,"next_cursor":3}"#,
        ),
        (
            r#"{"ids":[{"id":3,"updated":"a"}],"withheld":0,"next_cursor":0}"#,
            r#"{"ids":[],"withheld":0,"next_cursor":null}"#,
        ),
    ] {
        let (port, _) = stub(vec![
            (
                "/ump/manifest?cursor=0&limit=1000&expiry=true",
                ok.clone(),
                first.to_string(),
            ),
            (
                "/ump/manifest?cursor=3&limit=1000&expiry=true",
                ok.clone(),
                second.to_string(),
            ),
        ]);
        let kernel = Kernel {
            port,
            bearer: external("shell-bearer"),
        };
        assert_eq!(
            Wire { kernel: &kernel }.listing(),
            Err("mirror_manifest_invalid".to_string()),
            "{first} then {second}"
        );
    }
}

#[test]
fn the_mirror_module_opens_no_mirrored_file_for_reading() {
    let source = include_str!("mirror.rs");
    for token in [
        "File::open",
        "fs::read",
        "read_to_string",
        "read_to_end",
        ".read(",
        "BufReader",
        "io::Read",
        "Read}",
        "Read,",
    ] {
        assert!(!source.contains(token), "mirror.rs names {token}");
    }
    assert_eq!(source.matches("read_capped(").count(), 1);
    assert!(source.contains("grants::read_capped(path, MAX_INDEX_BYTES)"));
    for (at, _) in source.match_indices("load(") {
        let before = &source[at.saturating_sub(7)..at];
        let after = &source[at..(at + 18).min(source.len())];
        assert!(
            before.ends_with("pub fn ") || after.starts_with("load(&dirs.index)"),
            "every read of the index names the app data dir's index: {after}"
        );
    }
}

#[test]
fn the_lane_driver_never_dials_the_live_kernel_or_the_apps_own() {
    let lane = include_str!("../examples/mirror_lane.rs");
    assert!(lane.contains(".filter(|port| *port != PORT && !OWN_PORTS.contains(port))"));
    for absent in [
        "Kernel::app",
        "app_kernel",
        "resolve_platform",
        "active_port",
    ] {
        assert!(!lane.contains(absent), "the lane driver names {absent}");
    }
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn a_burst_of_changes_is_one_sync() {
    let t0 = Instant::now();
    let mut trigger = Trigger::new(t0);
    for at in [0, 500, 1_000, 1_900] {
        trigger.nudge(Nudge::Change, t0 + ms(at));
    }
    assert!(!trigger.fire(t0 + DEBOUNCE - ms(1)));
    assert!(trigger.fire(t0 + DEBOUNCE));
    assert!(!trigger.fire(t0 + DEBOUNCE + ms(100)));
    assert_eq!(trigger.wait(t0 + DEBOUNCE), HOURLY);

    trigger.nudge(Nudge::Change, t0 + ms(2_500));
    assert_eq!(trigger.wait(t0 + ms(2_500)), DEBOUNCE);
    assert!(!trigger.fire(t0 + ms(2_500) + DEBOUNCE - ms(1)));
    assert!(trigger.fire(t0 + ms(2_500) + DEBOUNCE));
}

#[test]
fn a_reconnect_plans_one_sync_at_once() {
    let t0 = Instant::now();
    let mut trigger = Trigger::new(t0);
    trigger.nudge(Nudge::Connected, t0);
    assert_eq!(trigger.wait(t0), Duration::ZERO);
    assert!(trigger.fire(t0));
    assert!(!trigger.fire(t0));

    trigger.nudge(Nudge::Change, t0 + ms(1_000));
    trigger.nudge(Nudge::Connected, t0 + ms(1_500));
    assert!(trigger.fire(t0 + ms(1_500)));
    assert!(
        !trigger.fire(t0 + ms(3_100)),
        "the change already waiting rode the reconnect's sync"
    );

    trigger.nudge(Nudge::Launch, t0 + ms(4_000));
    assert!(trigger.fire(t0 + ms(4_000)));
}

#[test]
fn an_hour_without_news_plans_one_sync() {
    let t0 = Instant::now();
    let mut trigger = Trigger::new(t0);
    assert_eq!(trigger.wait(t0), HOURLY);
    assert!(!trigger.fire(t0 + HOURLY - ms(1)));
    assert!(trigger.fire(t0 + HOURLY));
    assert!(!trigger.fire(t0 + HOURLY + ms(1)));
    assert_eq!(trigger.wait(t0 + HOURLY), HOURLY);
}

fn sse(frames: &'static str) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let head = request_head(&mut stream);
        assert!(
            head.starts_with("GET /ump/subscribe HTTP/1.1\r\n"),
            "{head}"
        );
        let mut answer =
            b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n"
                .to_vec();
        for frame in frames.split_inclusive("\n\n") {
            answer.extend_from_slice(format!("{:x}\r\n{frame}\r\n", frame.len()).as_bytes());
        }
        stream.write_all(&answer).ok();
        std::thread::sleep(ms(200));
    });
    port
}

#[test]
fn the_change_stream_nudges_on_its_prelude_and_each_change_and_ends_on_a_denial() {
    let kernel = |port| Kernel {
        port,
        bearer: external("shell-bearer"),
    };
    let mut heard = Vec::new();
    let end = follow_changes(
        &kernel(sse(concat!(
            "event: pending\ndata: {\"ump\":\"1.0\"}\n\n",
            "event: change\ndata: {\"kind\":\"remember\",\"id\":7}\n\n",
            ": keep-alive\n\n",
            "event: change\ndata: {\"kind\":\"forget\",\"id\":3}\n\n",
            "event: error\ndata: Forbidden\n\n",
            "event: change\ndata: {\"kind\":\"forget\",\"id\":4}\n\n",
        ))),
        Ticket::now(&PINS),
        |nudge| {
            heard.push(nudge);
            true
        },
    );
    assert_eq!(end, JobStreamError::Refused);
    assert_eq!(heard, [Nudge::Connected, Nudge::Change, Nudge::Change]);

    let mut heard = Vec::new();
    let end = follow_changes(
        &kernel(sse(concat!(
            "event: pending\ndata: {}\n\n",
            "event: revoked\ndata: {\"revoked\":true,\"at\":1}\n\n",
        ))),
        Ticket::now(&PINS),
        |nudge| {
            heard.push(nudge);
            true
        },
    );
    assert_eq!(end, JobStreamError::Unauthorized);
    assert_eq!(heard, [Nudge::Connected]);

    let end = follow_changes(
        &kernel(sse(
            "event: pending\ndata: {}\n\nevent: change\ndata: {}\n\n",
        )),
        Ticket::now(&PINS),
        |_| false,
    );
    assert_eq!(
        end,
        JobStreamError::Closed,
        "a runner that is gone ends the stream"
    );
}

#[test]
fn a_follower_acts_on_the_kernel_that_runs_now_and_ends_with_it() {
    let kernel = |port| Kernel {
        port,
        bearer: external("shell-bearer"),
    };
    let denied = sse("event: revoked\ndata: {\"revoked\":true,\"at\":1}\n\n");
    let held = std::sync::Arc::new(Mutex::new(Some(kernel(denied))));
    let next = kernel(sse("event: pending\ndata: {}\n\n"));
    let (tx, rx) = std::sync::mpsc::channel();
    let (acted, acts) = std::sync::mpsc::channel();
    let current = held.clone();
    let nudges = tx.clone();
    let follower = std::thread::spawn(move || {
        crate::mirror::follow_while(
            move || current.lock().expect("kernel").clone(),
            Gate::new(Ticket::now(&PINS), |_| true),
            tx,
            &rx,
            |kernel| {
                acted.send(kernel.port).ok();
                None
            },
        );
    });
    let wait = std::time::Duration::from_secs(20);
    assert_eq!(acts.recv_timeout(wait), Ok(denied));
    let port = next.port;
    *held.lock().expect("kernel") = Some(next);
    nudges.send(Nudge::Launch).expect("a runner");
    assert_eq!(acts.recv_timeout(wait), Ok(port));
    assert_eq!(acts.recv_timeout(wait), Ok(port), "its own change stream");
    *held.lock().expect("kernel") = None;
    nudges.send(Nudge::Launch).expect("a runner");
    follower.join().expect("the follower ends");
    assert!(acts.try_recv().is_err());
}

#[test]
fn the_copy_goes_on_with_a_kernel_on_another_port_and_with_another_token() {
    static COPY: Seat = Seat::empty();
    let base = scratch("moved-kernel");
    let root = folder(&base, "Copy");
    let dirs = Dirs::under(&base.join("data"));
    save(&dirs.index, &Index::fresh(OLD, &root)).expect("index");
    let refuses = || {
        let everything = ["/ump/subscribe", "/ump/mirror/manifest", "/grants"];
        stub(
            everything
                .map(|path| (path, "401 Unauthorized".to_string(), String::new()))
                .to_vec(),
        )
    };
    let ((before, first), (after, second)) = (refuses(), refuses());
    let streams: &'static Streams = Box::leak(Box::new(Streams::new()));
    let ticket = Ticket::now(streams);
    let (told, tells) = std::sync::mpsc::channel();
    let runs = |port, bearer: &str| {
        let told = told.clone();
        let kernel = Kernel {
            port,
            bearer: external(bearer),
        };
        copy_on(
            &COPY,
            kernel,
            Dirs::under(&base.join("data")),
            Gate::new(ticket, |_| true),
            false,
            move || told.send(()).expect("told"),
        );
    };
    let asked = |seen: &Mutex<Vec<String>>, bearer: &str| {
        let bearer = format!("Bearer {bearer}\r\n");
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            let heads = seen.lock().expect("heads").clone();
            if heads.iter().any(|head| head.contains(&bearer)) {
                return true;
            }
            std::thread::sleep(ms(20));
        }
        false
    };
    runs(before, "one");
    assert!(asked(&first, "one"), "the copy starts");
    runs(after, "one");
    assert!(asked(&second, "one"), "another port");
    runs(after, "two");
    assert!(asked(&second, "two"), "another token");
    assert!(tells.try_recv().is_err(), "a refused sync is not told");
    streams.stop();
    fs::remove_dir_all(&base).ok();
}

fn granted(base: &Path) -> (Dirs, String, String) {
    let root = folder(base, "Copy");
    let dirs = Dirs::under(&base.join("data"));
    save(&dirs.index, &Index::fresh(OLD, &root)).expect("index");
    fs::create_dir_all(&dirs.ledger).expect("ledger");
    fs::write(dirs.ledger.join(format!("{OLD}.grant")), &root).expect("the note");
    let grant = serde_json::json!({ "id": OLD, "root": root, "kind": "export", "via": "panel" });
    let grants = serde_json::json!({ "grants": [grant] }).to_string();
    (dirs, root, grants)
}

#[test]
fn the_page_is_told_of_a_sync_that_had_nothing_to_write() {
    static COPY: Seat = Seat::empty();
    let base = scratch("told");
    let (dirs, _, grants) = granted(&base);
    let ok = || "200 OK".to_string();
    let (port, seen) = stub(vec![
        ("/grants?kind=export", ok(), grants),
        (
            "/ump/manifest?cursor=0&limit=1000&expiry=true",
            ok(),
            r#"{"ids":[],"withheld":0,"next_cursor":null}"#.to_string(),
        ),
    ]);
    let streams: &'static Streams = Box::leak(Box::new(Streams::new()));
    let (told, tells) = std::sync::mpsc::channel();
    let index = dirs.index.clone();
    copy_on(
        &COPY,
        Kernel {
            port,
            bearer: external("one"),
        },
        dirs,
        Gate::new(Ticket::now(streams), |_| true),
        false,
        move || {
            let synced = load(&index).ok().flatten().and_then(|index| index.last);
            told.send(synced.is_some()).ok();
        },
    );
    let heard = tells.recv_timeout(Duration::from_secs(20));
    streams.stop();
    assert_eq!(heard, Ok(true), "told once the time is on disk");
    let heads = seen.lock().expect("heads").clone();
    assert!(
        heads.iter().all(|head| !head.starts_with("POST ")),
        "no job is reported for it: {heads:?}"
    );
    fs::remove_dir_all(&base).ok();
}

#[test]
fn a_note_that_expires_takes_its_file_with_it_and_nothing_is_asked_before_or_after() {
    static COPY: Seat = Seat::empty();
    let base = scratch("expires");
    let (dirs, root, grants) = granted(&base);
    let clock = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("a clock")
    };
    let expires = clock().as_secs() + 3;
    let (port, seen) = stub_by(move |line| {
        let path = line.strip_prefix("GET ")?.split(' ').next()?;
        let listed = clock().as_secs() <= expires;
        let body = match path {
            "/grants?kind=export" => grants.clone(),
            "/ump/manifest?cursor=0&limit=1000&expiry=true" if listed => serde_json::json!({
                "ids": [{ "id": 1, "updated": "a" }, { "id": 2, "updated": "b" }],
                "withheld": 0,
                "next_cursor": null,
                "next_expiry": expires,
            })
            .to_string(),
            "/ump/manifest?cursor=0&limit=1000&expiry=true" => serde_json::json!({
                "ids": [{ "id": 2, "updated": "b" }],
                "withheld": 0,
                "next_cursor": null,
                "next_expiry": null,
            })
            .to_string(),
            "/ump/file/1" => r##"{"id":1,"name":"brief-1.md","content":"# Brief\n"}"##.to_string(),
            "/ump/file/2" => {
                r##"{"id":2,"name":"garden-2.md","content":"# Garden\n"}"##.to_string()
            }
            _ => return None,
        };
        Some(("200 OK".to_string(), body))
    });
    let streams: &'static Streams = Box::leak(Box::new(Streams::new()));
    let (told, tells) = std::sync::mpsc::channel();
    copy_on(
        &COPY,
        Kernel {
            port,
            bearer: external("one"),
        },
        dirs,
        Gate::new(Ticket::now(streams), |_| true),
        false,
        move || {
            told.send(()).ok();
        },
    );
    tells
        .recv_timeout(Duration::from_secs(20))
        .expect("the first sync");
    assert_eq!(listing(&root), ["brief-1.md", "garden-2.md"]);
    tells
        .recv_timeout(Duration::from_secs(20))
        .expect("the sync after the expiry");
    assert_eq!(listing(&root), ["garden-2.md"]);
    let quiet = tells.recv_timeout(Duration::from_secs(4));
    streams.stop();
    assert!(quiet.is_err(), "nothing is left that expires");
    let heads = seen.lock().expect("heads").clone();
    let asked = heads.iter().filter(|head| head.contains("/ump/manifest"));
    assert_eq!(asked.count(), 2, "one at the start, one after the expiry");
    fs::remove_dir_all(&base).ok();
}

#[test]
fn a_moment_is_waited_for_once() {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut wake = Wake::new(&tx);
    wake.at(None);
    assert!(rx.recv_timeout(ms(300)).is_err(), "nothing expires");
    for _ in 0..3 {
        wake.at(Some(7));
    }
    assert_eq!(rx.recv_timeout(Duration::from_secs(20)), Ok(Nudge::Change));
    assert!(rx.recv_timeout(ms(500)).is_err(), "one wake-up");
    wake.at(Some(8));
    assert_eq!(rx.recv_timeout(Duration::from_secs(20)), Ok(Nudge::Change));
    wake.at(Some(i64::MAX));
    assert!(rx.recv_timeout(ms(300)).is_err(), "no end in sight");
}

#[test]
fn a_new_token_reaches_what_follows_the_kernel() {
    let lib = include_str!("lib.rs");
    for (name, changed, followed) in [
        (
            "async fn rotate_kernel(",
            "keep()?",
            "jobs::settle_token(ticket, port, tries, Some(&bearer), || rejoin_jobs(&app))",
        ),
        (
            "async fn kernel_heal_credential(",
            "heal_running(",
            "jobs::follow_new_token(build_channel(), move || rejoin_jobs(&app));",
        ),
    ] {
        let body = lib.split_once(name).expect(name).1;
        let body = body.split_once("\n}\n").expect("its end").0;
        let changed = body.find(changed);
        assert!(changed.is_some() && changed < body.find(followed), "{name}");
    }
}

#[test]
fn an_index_of_three_and_a_manifest_of_two_removes_exactly_one_file_and_never_to_the_trash() {
    let base = scratch("erase");
    let root = folder(&base, "Copy");
    let dirs = Dirs::under(&base.join("data"));
    save(&dirs.index, &Index::fresh(OLD, &root)).expect("index");
    let store = Store::with(&[
        (1, "garden-1.md", "# Garden\n"),
        (2, "plan-2.md", "# Plan\n"),
        (3, "quarter-3.md", "# Quarter\n"),
    ]);
    let run = || {
        sync(&Fake::default(), &store, &dirs, Pace::default(), |_, _| {}).expect("the sync runs")
    };
    assert_eq!(run().written, 3);
    fs::write(Path::new(&root).join("mine.md"), "the person's own").expect("fixture");

    store.records.lock().expect("records").remove(&2);
    let synced = run();

    assert_eq!((synced.written, synced.deleted), (0, 1));
    assert_eq!(listing(&root), ["garden-1.md", "mine.md", "quarter-3.md"]);
    assert_eq!(
        load(&dirs.index)
            .expect("reads")
            .expect("kept")
            .files
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        [1, 3]
    );
    let source = include_str!("mirror.rs").to_lowercase();
    for word in ["trash", "recycle", "nsworkspace", "filemanager"] {
        assert!(!source.contains(word), "mirror.rs names {word}");
    }
    fs::remove_dir_all(&base).ok();
}

#[test]
fn a_file_the_index_does_not_name_opens_nothing() {
    let index = index(
        OLD,
        "/Users/ada/Copy",
        &[(7, "garden-7.md"), (9, "plan-9.md")],
    );
    assert_eq!(
        record_at(Some(&index), Path::new("/Users/ada/Copy/garden-7.md")),
        Ok(7)
    );
    for path in [
        "/Users/ada/Copy/notes-8.md",
        "/Users/ada/Copy/garden-7.md.tmp",
        "/Users/ada/Copy",
        "/Users/ada/Other/garden-7.md",
        "/Users/ada/Copy/../Copy/garden-7.md",
        "/Users/ada/Copyist/garden-7.md",
        "garden-7.md",
    ] {
        assert_eq!(
            record_at(Some(&index), Path::new(path)),
            Err("mirror_file_unknown".to_string()),
            "{path}"
        );
    }
    assert_eq!(
        record_at(None, Path::new("/Users/ada/Copy/garden-7.md")),
        Err("mirror_file_unknown".to_string())
    );
}

#[test]
fn the_mirror_module_makes_no_spotlight_call() {
    let source = include_str!("mirror.rs").to_lowercase();
    for word in [
        "corespotlight",
        "cssearchable",
        "spotlight",
        "mditem",
        "mdimport",
        "mdutil",
    ] {
        assert!(!source.contains(word), "mirror.rs names {word}");
    }
}

#[test]
fn the_mirror_module_writes_no_extended_attribute() {
    let source = include_str!("mirror.rs").to_lowercase();
    for word in [
        "xattr",
        "com.apple.metadata",
        "kmditemusertags",
        "setattrlist",
        "finderinfo",
    ] {
        assert!(!source.contains(word), "mirror.rs names {word}");
    }
}

#[test]
fn the_store_lane_keeps_the_copy_off_until_its_probe_passes() {
    assert!(!mirror_on_store());
    assert_eq!(available(), cfg!(not(feature = "mas")) || mirror_on_store());
    if cfg!(feature = "mas") {
        assert!(!available());
    }
}
