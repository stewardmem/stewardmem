use std::cell::Cell;
use std::fs;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::grants::Store;
use crate::sidecar::SidecarCommand;
use crate::surface::{Minted, ROUTES, bearer, grant_command, mint, store_path};

const TOKEN: &str = "5f0e6c2a9b8d7e1f4a3c2b1d0e9f8a7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d2e1f";

fn scratch(name: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "brain-surface-pins-{name}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::remove_dir_all(&dir).ok();
    fs::create_dir_all(&dir).expect("the pin creates its own fixture dir");
    dir
}

fn written(path: &Path, mode: u32, text: &str) {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()))
        .expect("the pin writes its token");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("mode");
}

fn flag<'a>(command: &'a SidecarCommand, name: &str) -> Option<&'a str> {
    let at = command.args.iter().position(|arg| arg == name)?;
    command.args.get(at + 1).map(String::as_str)
}

#[test]
fn the_grant_is_exactly_the_bundled_kernels_command_line() {
    let command = grant_command(
        Path::new("/Applications/StewardMem.app/Contents/MacOS/brain-server"),
        Path::new("/data/kernel/brain.db"),
        Path::new("/data/surface.token"),
    );
    assert_eq!(
        command.program,
        "/Applications/StewardMem.app/Contents/MacOS/brain-server"
    );
    assert_eq!(
        command.args,
        [
            "--principal-grant",
            "--name",
            "stewardmem-surface",
            "--role",
            "surface",
            "--domain",
            "global",
            "--routes",
            "/health,/ump/recall,/ump/memory/{id},/ump/remember",
            "--out",
            "/data/surface.token",
            "--db",
            "/data/kernel/brain.db",
        ]
    );
    assert!(command.env.is_empty());
    assert_eq!(
        ROUTES,
        [
            "/health",
            "/ump/recall",
            "/ump/memory/{id}",
            "/ump/remember"
        ]
    );
}

#[test]
fn a_token_file_that_exists_is_never_minted_again() {
    let dir = scratch("kept");
    let out = dir.join("surface.token");
    let spawned = Cell::new(0);
    for (case, make) in [
        ("owner-only", 0o600),
        ("world-readable", 0o644),
        ("empty", 0o600),
    ] {
        fs::remove_file(&out).ok();
        written(&out, make, if case == "empty" { "" } else { TOKEN });
        let kept = mint(
            Path::new("/bin/brain-server"),
            &out,
            Ok(dir.join("brain.db")),
            |_| {
                spawned.set(spawned.get() + 1);
                Ok(())
            },
        );
        assert_eq!(kept, Ok(Minted::Kept), "{case}");
    }
    fs::remove_file(&out).ok();
    std::os::unix::fs::symlink(dir.join("elsewhere"), &out).expect("link");
    let kept = mint(
        Path::new("/bin/brain-server"),
        &out,
        Ok(dir.join("brain.db")),
        |_| {
            spawned.set(spawned.get() + 1);
            Ok(())
        },
    );
    assert_eq!(kept, Ok(Minted::Kept));
    assert_eq!(spawned.get(), 0);
}

#[test]
fn the_token_is_read_only_from_an_owner_only_file() {
    let dir = scratch("mode");
    let out = dir.join("surface.token");
    let minted = mint(
        Path::new("/bin/brain-server"),
        &out,
        Ok(dir.join("brain.db")),
        |command| {
            written(
                Path::new(flag(command, "--out").expect("out")),
                0o600,
                &format!("{TOKEN}\n"),
            );
            Ok(())
        },
    );
    assert_eq!(minted, Ok(Minted::Minted));
    assert_eq!(
        fs::metadata(&out).expect("token").permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(bearer(&out).as_deref(), Ok(TOKEN));

    let loose = dir.join("loose.token");
    let refused = mint(
        Path::new("/bin/brain-server"),
        &loose,
        Ok(dir.join("brain.db")),
        |command| {
            written(
                Path::new(flag(command, "--out").expect("out")),
                0o644,
                TOKEN,
            );
            Ok(())
        },
    );
    assert_eq!(refused, Err("surface_token_unreadable".to_string()));

    let failed = mint(
        Path::new("/bin/brain-server"),
        &dir.join("none.token"),
        Ok(dir.join("brain.db")),
        |_| Err("surface_token_unreadable: the grant ended with exit status: 1".to_string()),
    );
    assert!(failed.is_err_and(|code| code.starts_with("surface_token_unreadable")));

    let linked = dir.join("linked.token");
    std::os::unix::fs::symlink(&out, &linked).expect("link");
    let oversized = dir.join("oversized.token");
    written(&oversized, 0o600, &"a".repeat(4097));
    let blank = dir.join("blank.token");
    written(&blank, 0o600, " \n");
    for path in [linked, oversized, blank, dir.join("absent.token")] {
        assert_eq!(
            bearer(&path),
            Err("surface_token_unreadable".to_string()),
            "{path:?}"
        );
    }
}

#[test]
fn every_grant_names_its_store_and_none_runs_without_one() {
    let dir = scratch("store");
    let store = dir.join("kernel").join("brain.db");
    let mut asked = None;
    let minted = mint(
        Path::new("/bin/brain-server"),
        &dir.join("surface.token"),
        Ok(store.clone()),
        |command| {
            asked = Some(command.clone());
            Err("surface_token_unreadable: stubbed".to_string())
        },
    );
    assert!(minted.is_err());
    let asked = asked.expect("the grant ran");
    assert_eq!(flag(&asked, "--db"), Some(store.to_str().expect("utf-8")));
    assert_eq!(asked.args.iter().filter(|arg| *arg == "--db").count(), 1);

    let spawned = Cell::new(false);
    let refused = mint(
        Path::new("/bin/brain-server"),
        &dir.join("surface.token"),
        Err("surface_store_unknown".to_string()),
        |_| {
            spawned.set(true);
            Ok(())
        },
    );
    assert_eq!(refused, Err("surface_store_unknown".to_string()));
    assert!(!spawned.get());
    assert!(!dir.join("surface.token").exists());
}

#[test]
fn the_store_is_the_run_modes_own() {
    let data = Path::new("/data/kernel");
    let asked = Cell::new(0);
    let plist = |answer: Option<&str>| {
        let answer = answer.map(PathBuf::from);
        let asked = &asked;
        move || {
            asked.set(asked.get() + 1);
            answer
        }
    };
    assert_eq!(
        store_path(
            Some(Store::Kernel),
            data,
            plist(Some("/elsewhere/brain.db"))
        ),
        Ok(PathBuf::from("/data/kernel/brain.db"))
    );
    assert_eq!(asked.get(), 0);
    assert_eq!(
        store_path(
            Some(Store::Service),
            data,
            plist(Some("/data/service/brain.db"))
        ),
        Ok(PathBuf::from("/data/service/brain.db"))
    );
    for answer in [None, Some("service/brain.db")] {
        assert_eq!(
            store_path(Some(Store::Service), data, plist(answer)),
            Err("surface_store_unknown".to_string()),
            "{answer:?}"
        );
    }
    assert_eq!(
        store_path(None, data, plist(Some("/data/service/brain.db"))),
        Err("surface_store_unknown".to_string())
    );
    assert_eq!(asked.get(), 3);
}

#[cfg(not(feature = "mas"))]
#[test]
fn the_service_plist_names_the_store_the_grant_writes() {
    use crate::service::{plist_env, plist_xml, service_command_spec};
    let root = Path::new("/Users/someone/Library/Application Support/StewardMem & Co/service");
    let spec = service_command_spec(
        Path::new("/Applications/StewardMem.app/Contents/MacOS/brain-server"),
        root,
    );
    let xml = plist_xml(
        "com.stewardmem.shell.service",
        Path::new(&spec.program),
        &spec.env,
        &root.join("brain-server.log"),
    );
    assert_eq!(
        plist_env(&xml, "BRAIN_DB_PATH").map(PathBuf::from),
        Some(root.join("brain.db"))
    );
    assert_eq!(plist_env(&xml, "NO_SUCH_KEY"), None);
    assert_eq!(plist_env("<plist></plist>", "BRAIN_DB_PATH"), None);
}
