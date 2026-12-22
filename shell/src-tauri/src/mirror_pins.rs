use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::mirror::{Dirs, Index, Kept, Ledger, adopt, load, removable, save};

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
    refuse_revoke: bool,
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
        if self.refuse_revoke && id == OLD {
            return Err("grant_unreachable".to_string());
        }
        Ok(())
    }

    fn imported(&self) -> Result<Vec<String>, String> {
        Ok(self.imported.clone())
    }

    fn holds(&self, _id: &str, _root: &str) -> Result<bool, String> {
        Ok(true)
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
        refuse_revoke: true,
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
