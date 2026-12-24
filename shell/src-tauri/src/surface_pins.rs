use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::json;

use crate::grants::Store;
use crate::proof::{self, ProofKey, Trust};
use crate::sidecar::{self, KernelState, SidecarCommand};
use crate::sidecar_pins::held_child;
use crate::spotlight::{Record, index_attributes};
use crate::surface::{
    Access, INDEX, INDEX_ROUTES, Minted, Place, READING, ROUTES, Roster, Settings, TEXT,
    TEXT_ROUTES, access, adopt, bearer, come_to, for_the_kit, grant_command, hand_over,
    holds_command, is_owed, kernel_lost, kernel_stopped, mint, revoke_command, save, settings_in,
    settle, store_path, titles_bearer, turn,
};

const TOKEN: &str = "5f0e6c2a9b8d7e1f4a3c2b1d0e9f8a7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d2e1f";

pub(crate) fn scratch(name: &str) -> PathBuf {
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
        &READING,
        Path::new("/Applications/StewardMem.app/Contents/MacOS/brain-server"),
        Path::new("/data/kernel/brain.db"),
        "stewardmem-surface",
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
fn the_kit_hears_only_of_a_kernel_whose_store_the_app_names() {
    let data = scratch("access");
    let store = Ok(PathBuf::from("/data/kernel/brain.db"));
    let unknown = Err("surface_store_unknown".to_string());
    let unreadable = Err("surface_token_unreadable".to_string());
    assert_eq!(access(&store, Some(8765), &data, &data), unreadable);
    let token = data.join("stewardmem-surface.token");
    written(&token, 0o600, TOKEN);
    let told = access(&store, Some(8765), &data, &data)
        .expect("told")
        .expect("on");
    assert_eq!((told.port, told.bearer.as_str()), (8765, TOKEN));
    assert_eq!(access(&store, None, &data, &data), unknown);
    let nameless = Err("surface_store_unknown".to_string());
    assert_eq!(access(&nameless, Some(8765), &data, &data), unknown);
    fs::set_permissions(&token, fs::Permissions::from_mode(0o640)).expect("mode");
    assert_eq!(access(&store, Some(8765), &data, &data), unreadable);
}

#[test]
fn the_kit_is_never_configured_without_a_key_to_prove_its_kernel() {
    for named in [Store::Service, Store::Kernel] {
        let data = scratch("keys");
        let (app, service) = (data.join("kernel"), data.join("service"));
        for root in [&app, &service] {
            fs::create_dir_all(root).expect("root");
            written(&root.join("stewardmem-surface.token"), 0o600, TOKEN);
        }
        let (own, other) = match named {
            Store::Kernel => (&app, &service),
            Store::Service => (&service, &app),
        };
        let store = Ok(own.join("brain.db"));
        let key = |trust: &Trust| {
            for_the_kit(&store, Some(8765), &data, own, trust).map(|told| told.map(|(_, key)| key))
        };
        let ours = || Trust::of_roots(&[&app, &service]);
        assert_eq!(key(&ours()), Ok(None), "no key, so the kit is off");
        proof::prepare_key(other).expect("the other store's key");
        assert_eq!(key(&ours()), Ok(None), "{named:?}: only the other's key");
        proof::prepare_key(own).expect("the key its own kernel holds");
        let (held, others) = (ProofKey::read(own), ProofKey::read(other));
        assert!(held.is_some() && held != others);
        assert_eq!(key(&ours()), Ok(held), "{named:?}: its own key, never both");
        assert_eq!(
            key(&Trust::External),
            Err("surface_store_unknown".to_string()),
            "the run mode changed after the store was named"
        );
    }
}

#[cfg(not(feature = "mas"))]
#[test]
fn a_finished_service_install_tells_the_kit_again() {
    let install = include_str!("lib.rs")
        .split("async fn service_install(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("the command");
    let done = install
        .split("if matches!(installed.outcome.as_str(), \"installed\" | \"alreadyInstalled\") {")
        .nth(1)
        .and_then(|rest| rest.split('}').next())
        .expect("what follows a finished install");
    assert!(done.contains("rejoin_jobs(&app);"), "{done}");
    assert!(done.contains("surface::follow(&app, \"ready\");"), "{done}");
}

fn next_child(state: &KernelState) -> u32 {
    let (next, pid) = held_child("exec /bin/sleep 30");
    let next = next.child.lock().expect("next").take();
    let old = std::mem::replace(&mut *state.child.lock().expect("child"), next);
    if let Some(mut old) = old {
        old.kill().and_then(|()| old.wait()).expect("the old child");
    }
    pid
}

fn lose(state: &KernelState) {
    let mut held = state.child.lock().expect("child");
    let child = held.as_mut().expect("held");
    child.kill().and_then(|()| child.wait()).expect("lost");
}

#[test]
fn kit_credential_follows_the_kernel() {
    let kit = Cell::new(None);
    let tell = |held| {
        let kit = &kit;
        move || {
            kit.set(held);
            Ok(())
        }
    };
    let configure = |pid| tell(Some(pid));
    let forget = tell(None);
    let holds = || kit.get();
    let down = Err("surface_kernel_down".to_string());

    let (state, first) = held_child("exec /bin/sleep 30");
    assert_eq!(
        hand_over(Some(Store::Kernel), &state, configure(first)),
        Ok(())
    );
    lose(&state);
    sidecar::watch_child(&state, first, |_| {
        assert_eq!(kernel_lost(&state, first, forget), Ok(()));
    });
    assert_eq!(holds(), None, "a reported loss withdraws it");
    assert_eq!(
        hand_over(Some(Store::Kernel), &state, configure(first)),
        down
    );
    assert_eq!(holds(), None, "a hand-over that was still on its way");

    let second = next_child(&state);
    assert_eq!(
        hand_over(Some(Store::Kernel), &state, configure(second)),
        Ok(())
    );
    assert_eq!(holds(), Some(second), "a reported start hands it again");
    assert_eq!(kernel_lost(&state, first, forget), Ok(()));
    assert_eq!(holds(), Some(second), "a loss reported late");

    sidecar::shutdown(&state);
    assert_eq!(
        hand_over(Some(Store::Kernel), &state, configure(second)),
        down
    );
    let service = 1;
    assert_eq!(
        hand_over(Some(Store::Service), &state, configure(service)),
        Ok(())
    );
    assert_eq!(kernel_lost(&state, second, forget), Ok(()));
    assert_eq!(holds(), Some(service), "the background service's");
}

#[test]
fn kit_credential_goes_with_a_kernel_that_is_stopped_on_purpose() {
    let kit = Cell::new(None);
    let tell = |held| {
        let kit = &kit;
        move || {
            kit.set(held);
            Ok(())
        }
    };
    let (state, pid) = held_child("exec /bin/sleep 30");
    let handed = || hand_over(Some(Store::Kernel), &state, tell(Some(pid)));
    assert_eq!(handed(), Ok(()));
    let report = sidecar::shutdown_then(&state, || kernel_stopped(tell(None)));
    assert!(report.status.is_some(), "{report:?}");
    assert_eq!(kit.get(), None, "no start follows, and it is gone");
    assert_eq!(handed(), Err("surface_kernel_down".to_string()));
    assert_eq!(kit.get(), None);

    kit.set(Some(pid));
    sidecar::shutdown_then(&state, || kernel_stopped(tell(None)));
    assert_eq!(kit.get(), Some(pid), "nothing was stopped");

    let source = include_str!("sidecar.rs");
    let stop = source.split_once("pub fn shutdown(").expect("the stop").1;
    let stop = stop.split_once("\n}\n").expect("its end").0;
    let forgets = "crate::surface::kernel_stopped(brain_shell_native::surface_forget);";
    assert!(stop.contains(forgets), "{stop}");
}

#[test]
fn kit_credential_comes_back_each_time_a_kernel_answers() {
    let opened = include_str!("jobs.rs")
        .split_once("crate::activity::opened(&app, ")
        .and_then(|(_, rest)| rest.split_once("},"))
        .map(|(rest, _)| rest)
        .expect("what an opened stream does");
    let follows = "crate::surface::follow(&app, \"ready\");";
    assert!(opened.contains(follows), "{opened}");
}

#[test]
fn kit_credential_is_not_handed_out_while_the_last_one_is_withdrawn() {
    let (state, first) = held_child("exit 0");
    while sidecar::child_alive(&state) {
        std::thread::sleep(Duration::from_millis(1));
    }
    let said = Mutex::new(Vec::new());
    let say = |word| said.lock().expect("said").push(word);
    std::thread::scope(|scope| {
        let forgotten = kernel_lost(&state, first, || {
            next_child(&state);
            scope.spawn(|| {
                hand_over(Some(Store::Kernel), &state, || {
                    say("handed over");
                    Ok(())
                })
                .expect("the next kernel is held");
            });
            std::thread::sleep(Duration::from_millis(100));
            say("forgotten");
            Err("native_unavailable".into())
        });
        assert_eq!(forgotten, Err("native_unavailable".to_string()));
    });
    sidecar::shutdown(&state);
    assert_eq!(
        said.into_inner().expect("said"),
        ["forgotten", "handed over"]
    );
}

#[test]
fn kit_credential_goes_before_the_page_is_told_and_comes_back_with_a_start() {
    let after = |source: &'static str, name: &str| {
        source
            .split_once(name)
            .and_then(|(_, rest)| rest.split_once("\n}\n"))
            .map_or_else(|| panic!("{name}"), |(body, _)| body)
    };
    let watch = after(include_str!("resident.rs"), "pub fn watch_kernel(");
    let forget = "if let Err(code) = surface::kernel_lost(state.inner(), pid, surface_forget) {\n                    eprintln!(";
    let told = watch.split_once(forget).map(|(_, rest)| rest);
    let told = told.unwrap_or_else(|| panic!("{watch}"));
    let (said, emitted) = told.split_once("app.emit(LOST, exit)").expect("the page");
    assert!(said.contains(");\n                }\n"), "{said}");
    assert!(!said.contains("return"), "{said}");
    assert!(!emitted.contains("surface"), "{emitted}");
    let start = after(include_str!("lib.rs"), "async fn kernel_start(");
    assert!(start.contains("surface::follow(&app, &started.state);"));
    let seam = after(include_str!("../../native/src/lib.rs"), "surface_forget()");
    assert!(seam.contains("call(\"surface.forget\", "), "{seam}");
    assert!(include_str!("surface.rs").contains(
        "hand_over(self.runs, kernel, || {\n            brain_shell_native::surface_configure("
    ));
}

#[test]
fn the_kit_reads_text_only_while_full_answers_are_on() {
    let data = scratch("access-text");
    let store = Ok(PathBuf::from("/data/kernel/brain.db"));
    let text = data.join("stewardmem-surface-text-00ff.token");
    let reader = TOKEN.replace('5', "6");
    written(&data.join("stewardmem-surface.token"), 0o600, TOKEN);
    written(&text, 0o600, &reader);
    let told =
        || access(&store, Some(8765), &data, &data).map(|access| access.expect("on").text_bearer);
    assert_eq!(told(), Ok(None));
    for (searched, full_answers) in [(true, false), (false, true), (true, true), (false, false)] {
        let wanted = Settings {
            intents: true,
            find: true,
            text: searched,
            full_answers,
        };
        assert_eq!(save(&data, wanted), Ok(()));
        let expected = full_answers.then(|| reader.clone());
        assert_eq!(told(), Ok(expected), "{wanted:?}");
    }
    let full = Settings {
        intents: true,
        find: true,
        text: false,
        full_answers: true,
    };
    assert_eq!(save(&data, full), Ok(()));
    fs::set_permissions(&text, fs::Permissions::from_mode(0o644)).expect("mode");
    assert_eq!(told(), Ok(None));
    fs::remove_file(&text).expect("the pin removes its token");
    assert_eq!(told(), Ok(None));
}

#[test]
fn the_index_never_carries_a_body_while_text_is_off() {
    let record = Record {
        id: 42,
        title: "Garden plan".into(),
        topics: vec!["beans".into(), "spring".into()],
        date: Some("2026-12-02T09:30:00Z".into()),
        text: Some("The gate code is 4711.".into()),
    };
    let mut told = json!({
        "id": "42",
        "title": "Garden plan",
        "topics": ["beans", "spring"],
        "date": "2026-12-02T09:30:00Z",
    });
    assert_eq!(index_attributes(&record, false), told);
    told["text"] = json!("The gate code is 4711.");
    assert_eq!(index_attributes(&record, true), told);
}

#[test]
fn the_text_grant_and_its_revoke_are_exactly_these_command_lines() {
    let command = grant_command(
        &TEXT,
        Path::new("/A/Contents/MacOS/brain-server"),
        Path::new("/data/kernel/brain.db"),
        "stewardmem-surface-text-00ff",
        Path::new("/data/stewardmem-surface-text-00ff.token"),
    );
    assert_eq!(
        command.args,
        [
            "--principal-grant",
            "--name",
            "stewardmem-surface-text-00ff",
            "--role",
            "surface-text",
            "--domain",
            "global",
            "--manages",
            "loopback",
            "--routes",
            "/ump/recall,/ump/memory/{id}",
            "--out",
            "/data/stewardmem-surface-text-00ff.token",
            "--db",
            "/data/kernel/brain.db",
        ]
    );
    assert_eq!(TEXT_ROUTES, ["/ump/recall", "/ump/memory/{id}"]);
    let command = revoke_command(
        Path::new("/A/Contents/MacOS/brain-server"),
        Path::new("/data/kernel/brain.db"),
        "stewardmem-surface-text-00ff",
    );
    assert_eq!(
        command.args,
        [
            "--principal-revoke",
            "--name",
            "stewardmem-surface-text-00ff",
            "--db",
            "/data/kernel/brain.db",
        ]
    );
    assert!(command.env.is_empty());
}

struct Kernel {
    asked: std::cell::RefCell<Vec<(String, String)>>,
    refuses: Cell<bool>,
    names: Cell<u32>,
}

impl Kernel {
    fn new() -> Self {
        Kernel {
            asked: Default::default(),
            refuses: Cell::new(false),
            names: Cell::new(0),
        }
    }

    fn settle(&self, dir: &Path, wanted: bool) -> Result<(), String> {
        settle(
            &TEXT,
            Path::new("/bin/brain-server"),
            dir,
            &Ok(dir.join("brain.db")),
            wanted,
            || {
                self.names.set(self.names.get() + 1);
                Ok(format!("{:016x}", self.names.get()))
            },
            |command| {
                let name = flag(command, "--name").expect("name").to_string();
                self.asked
                    .borrow_mut()
                    .push((command.args[0].clone(), name));
                assert!(flag(command, "--db").is_some());
                if self.refuses.get() {
                    return Err("stubbed".to_string());
                }
                if let Some(out) = flag(command, "--out") {
                    written(Path::new(out), 0o600, TOKEN);
                }
                Ok(())
            },
        )
    }

    fn asked(&self) -> Vec<(String, String)> {
        self.asked.take()
    }
}

fn act(verb: &str, name: u32) -> (String, String) {
    (
        format!("--principal-{verb}"),
        format!("stewardmem-surface-text-{name:016x}"),
    )
}

#[test]
fn the_text_credential_exists_only_while_a_setting_wants_it() {
    let dir = scratch("text");
    written(&dir.join("stewardmem-surface.token"), 0o600, TOKEN);
    let kernel = Kernel::new();
    assert_eq!(kernel.settle(&dir, false), Ok(()));
    assert_eq!(kernel.asked(), []);
    assert_eq!(TEXT.token(&dir), None);

    assert_eq!(kernel.settle(&dir, true), Ok(()));
    assert_eq!(kernel.settle(&dir, true), Ok(()));
    assert_eq!(kernel.asked(), [act("grant", 1)]);
    let held = TEXT.token(&dir).expect("held");
    assert_eq!(bearer(&held).as_deref(), Ok(TOKEN));

    assert_eq!(kernel.settle(&dir, false), Ok(()));
    assert_eq!(kernel.asked(), [act("revoke", 1)]);
    assert_eq!(TEXT.token(&dir), None);

    assert_eq!(kernel.settle(&dir, true), Ok(()));
    assert_eq!(kernel.asked(), [act("grant", 2)]);
    assert_eq!(kernel.settle(&dir, false), Ok(()));
    let left: Vec<_> = fs::read_dir(&dir)
        .expect("dir")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(left, ["stewardmem-surface.token"]);
}

#[test]
fn a_revoke_that_fails_leaves_no_usable_token_and_is_tried_again() {
    let dir = scratch("revoke");
    let kernel = Kernel::new();
    assert_eq!(kernel.settle(&dir, true), Ok(()));
    kernel.refuses.set(true);
    assert_eq!(kernel.settle(&dir, false), Err("stubbed".to_string()));
    assert_eq!(TEXT.token(&dir), None);
    kernel.asked();
    kernel.refuses.set(false);
    assert_eq!(kernel.settle(&dir, true), Ok(()));
    assert_eq!(kernel.asked(), [act("revoke", 1), act("grant", 2)]);
    assert!(
        TEXT.token(&dir)
            .is_some_and(|path| path.ends_with(format!("{}.token", act("", 2).1)))
    );
}

#[test]
fn a_text_credential_that_cannot_be_read_is_replaced() {
    let dir = scratch("text-unreadable");
    let kernel = Kernel::new();
    assert_eq!(kernel.settle(&dir, true), Ok(()));
    kernel.asked();
    let held = TEXT.token(&dir).unwrap_or_default();
    fs::set_permissions(&held, fs::Permissions::from_mode(0o644)).expect("mode");
    assert_eq!(kernel.settle(&dir, true), Ok(()));
    assert_eq!(kernel.asked(), [act("revoke", 1), act("grant", 2)]);
    assert!(TEXT.token(&dir).is_some_and(|path| bearer(&path).is_ok()));
}

#[test]
fn turning_off_empties_the_index_whatever_the_revoke_says() {
    let dir = scratch("turn");
    let at = |find, text, full_answers| Settings {
        intents: true,
        find,
        text,
        full_answers,
    };
    let acts = std::cell::RefCell::new(Vec::new());
    let settled = Cell::new(Ok(()));
    let turned = |wanted, settle: Result<(), &'static str>, shed: Result<(), &'static str>| {
        settled.set(settle);
        turn(
            &dir,
            wanted,
            || panic!("nothing turns the actions on here"),
            |on| {
                acts.borrow_mut().push(format!("settle {on}"));
                settled.get().map_err(str::to_string)
            },
            || {
                acts.borrow_mut()
                    .push(format!("shed under {:?}", settings_in(&dir) == wanted));
                shed.map_err(str::to_string)
            },
        )
    };
    let stuck = Err("surface_text_not_revoked".to_string());
    assert_eq!(turned(at(true, true, false), Ok(()), Ok(())), Ok(()));
    assert_eq!(acts.take(), ["settle true", "shed under true"]);

    let off = at(true, false, false);
    assert_eq!(turned(off, Err("surface_text_not_revoked"), Ok(())), stuck);
    assert_eq!(acts.take(), ["shed under true", "settle false"]);
    assert_eq!(settings_in(&dir), off);

    let refused = Err("surface_token_unreadable".to_string());
    let on = at(true, true, true);
    assert_eq!(turned(on, Err("surface_token_unreadable"), Ok(())), refused);
    assert_eq!(acts.take(), ["settle true"]);
    assert_eq!(settings_in(&dir), off, "nothing is turned on by halves");

    assert_eq!(turned(on, Ok(()), Ok(())), Ok(()));
    for less in [at(true, false, true), at(false, false, true)] {
        acts.take();
        assert_eq!(
            turned(less, Err("surface_token_unreadable"), Ok(())),
            refused
        );
        assert_eq!(acts.take(), ["shed under true", "settle true"]);
        assert_eq!(settings_in(&dir), less);
    }
    assert_eq!(
        turned(
            at(false, false, false),
            Err("surface_text_not_revoked"),
            Err("spotlight_unavailable")
        ),
        stuck
    );
    assert_eq!(
        turned(
            at(false, false, false),
            Ok(()),
            Err("spotlight_unavailable")
        ),
        Err("spotlight_unavailable".to_string())
    );
}

#[test]
fn no_text_credential_is_minted_or_revoked_without_its_store() {
    let dir = scratch("text-store");
    let ran = Cell::new(false);
    let unknown = Err("surface_store_unknown".to_string());
    let settle = |wanted| {
        settle(
            &TEXT,
            Path::new("/bin/brain-server"),
            &dir,
            &unknown,
            wanted,
            || Ok("00ff".to_string()),
            |_| {
                ran.set(true);
                Ok(())
            },
        )
    };
    assert_eq!(settle(true), Err("surface_store_unknown".to_string()));
    written(
        &dir.join("stewardmem-surface-text-00ff.token"),
        0o600,
        TOKEN,
    );
    assert_eq!(settle(false), Err("surface_store_unknown".to_string()));
    assert_eq!(TEXT.token(&dir), None);
    assert!(!ran.get());
}

#[test]
fn the_settings_show_no_text_until_the_person_says_so() {
    let dir = scratch("settings");
    let first = Settings {
        intents: true,
        find: true,
        text: false,
        full_answers: false,
    };
    assert_eq!(settings_in(&dir), first);
    assert!(!first.reads_text());
    for (text, full_answers) in [(true, false), (false, true), (true, true)] {
        let wanted = Settings {
            intents: true,
            find: false,
            text,
            full_answers,
        };
        assert_eq!(save(&dir, wanted), Ok(()));
        assert_eq!(settings_in(&dir), wanted);
        assert!(wanted.reads_text());
    }
    let file = dir.join("surface.json");
    let mode = fs::metadata(&file).expect("settings").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    for wrong in [
        "{",
        r#"{"find":true,"text":true,"full_answers":true}"#,
        r#"{"intents":false,"find":true,"text":true,"full_answers":true,"more":1}"#,
        &format!(
            "{{\"intents\":false,\"find\":true,\"text\":true,\"full_answers\":true}}{}",
            " ".repeat(4096)
        ),
    ] {
        fs::write(&file, wrong).expect("spoil");
        assert_eq!(settings_in(&dir), first, "{wrong}");
    }
}

fn fresh() -> Result<String, String> {
    Ok("00ff".to_string())
}

const ON: Settings = Settings {
    intents: true,
    find: true,
    text: false,
    full_answers: false,
};

#[test]
fn intents_off_mints_no_credential() {
    let dir = scratch("intents-off");
    let out = dir.join("stewardmem-surface-00ff.token");
    let store = Ok(dir.join("brain.db"));
    let off = Settings {
        intents: false,
        full_answers: true,
        ..ON
    };
    assert!(!off.reads_text(), "nobody is left to answer in full");
    assert!(Settings { text: true, ..off }.reads_text());
    let asked = Cell::new(0);
    let minted = |settings| {
        mint(
            Path::new("/bin/brain-server"),
            &dir,
            store.clone(),
            settings,
            fresh,
            |_| {
                asked.set(asked.get() + 1);
                written(&out, 0o600, TOKEN);
                Ok(())
            },
        )
    };
    assert_eq!(save(&dir, off), Ok(()));
    assert_eq!(minted(off), Ok(Minted::Kept));
    assert_eq!((asked.get(), out.exists()), (0, false));

    assert_eq!(minted(ON), Ok(Minted::Minted));
    let text = dir.join("stewardmem-surface-text-00ff.token");
    written(&text, 0o600, TOKEN);
    assert_eq!(access(&store, Some(8765), &dir, &dir), Ok(None));
    let nameless = Err("surface_store_unknown".to_string());
    assert_eq!(
        access(&nameless, None, &dir, &dir),
        Ok(None),
        "off needs no kernel"
    );
    assert_eq!(save(&dir, ON), Ok(()));
    assert!(access(&store, Some(8765), &dir, &dir).is_ok_and(|told| told.is_some()));
}

#[test]
fn turning_the_actions_on_mints_first_and_off_never_does() {
    let dir = scratch("intents-turn");
    let off = Settings {
        intents: false,
        ..ON
    };
    let acts = std::cell::RefCell::new(Vec::new());
    let turned = |wanted, minted: Result<(), &'static str>| {
        let done = turn(
            &dir,
            wanted,
            || {
                acts.borrow_mut().push("mint".to_string());
                minted.map_err(str::to_string)
            },
            |on| {
                acts.borrow_mut().push(format!("settle {on}"));
                Ok(())
            },
            || Ok(()),
        );
        (done, acts.take())
    };
    let full = Settings {
        full_answers: true,
        ..off
    };
    assert_eq!(turned(off, Ok(())), (Ok(()), vec!["settle false".into()]));
    assert_eq!(turned(full, Ok(())), (Ok(()), vec!["settle false".into()]));
    let refused = Err("surface_token_unreadable".to_string());
    let on = Settings {
        intents: true,
        ..full
    };
    assert_eq!(
        turned(on, Err("surface_token_unreadable")),
        (refused, vec!["mint".into()])
    );
    assert_eq!(settings_in(&dir), full, "a refused turn changes nothing");
    let both = vec!["mint".to_string(), "settle true".to_string()];
    assert_eq!(turned(on, Ok(())), (Ok(()), both));
    assert_eq!(turned(full, Ok(())), (Ok(()), vec!["settle false".into()]));
}

#[test]
fn a_token_file_that_exists_is_never_minted_again() {
    let dir = scratch("kept");
    let out = dir.join("stewardmem-surface.token");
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
            &dir,
            Ok(dir.join("brain.db")),
            ON,
            fresh,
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
        &dir,
        Ok(dir.join("brain.db")),
        ON,
        fresh,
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
    let out = dir.join("stewardmem-surface-00ff.token");
    let minted = mint(
        Path::new("/bin/brain-server"),
        &dir,
        Ok(dir.join("brain.db")),
        ON,
        fresh,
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

    let loose = scratch("loose");
    let refused = mint(
        Path::new("/bin/brain-server"),
        &loose,
        Ok(dir.join("brain.db")),
        ON,
        fresh,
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
        &scratch("none"),
        Ok(dir.join("brain.db")),
        ON,
        fresh,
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
        &dir,
        Ok(store.clone()),
        ON,
        fresh,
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
        &dir,
        Err("surface_store_unknown".to_string()),
        ON,
        fresh,
        |_| {
            spawned.set(true);
            Ok(())
        },
    );
    assert_eq!(refused, Err("surface_store_unknown".to_string()));
    assert!(!spawned.get());
    assert_eq!(READING.token(&dir), None);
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

#[derive(Default)]
struct Mac {
    data: PathBuf,
    rosters: RefCell<BTreeMap<PathBuf, Vec<(String, String)>>>,
    said: RefCell<Vec<String>>,
    names: Cell<u32>,
    mute: Cell<bool>,
}

impl Mac {
    fn new(name: &str) -> Self {
        let mac = Mac {
            data: scratch(name),
            ..Mac::default()
        };
        for store in [Store::Kernel, Store::Service] {
            let root = store.root(&mac.data);
            fs::create_dir_all(&root).expect("root");
            fs::write(root.join("brain.db"), "").expect("store");
            proof::prepare_key(&root).expect("key");
        }
        mac
    }

    fn knows(&self, store: Store, name: &str, token: &str) {
        let db = store.root(&self.data).join("brain.db");
        let row = (name.to_string(), token.to_string());
        self.rosters.borrow_mut().entry(db).or_default().push(row);
    }

    fn accepts(&self, store: Store, token: &str) -> bool {
        let rosters = self.rosters.borrow();
        let roster = rosters.get(&store.root(&self.data).join("brain.db"));
        roster.is_some_and(|rows| rows.iter().any(|(_, held)| held == token))
    }

    fn place(&self, runs: Option<Store>) -> Place {
        Place {
            runs,
            sidecar: PathBuf::from("/bin/brain-server"),
            data: self.data.clone(),
            store: store_path(runs, &Store::Kernel.root(&self.data), || {
                Some(Store::Service.root(&self.data).join("brain.db"))
            }),
        }
    }

    fn said(&self) -> Vec<String> {
        self.said.take()
    }

    fn kit(&self, store: Store) -> Option<(Access, ProofKey)> {
        let place = self.place(Some(store));
        let (app, service) = (Store::Kernel, Store::Service);
        let trust = Trust::of_roots(&[&app.root(&self.data), &service.root(&self.data)]);
        for_the_kit(&place.store, Some(8765), &self.data, &place.root(), &trust).expect("told")
    }
}

impl Roster for Mac {
    fn act(&self, command: &SidecarCommand) -> Result<(), String> {
        let db = PathBuf::from(flag(command, "--db").expect("--db"));
        let root = db.parent().expect("root").to_path_buf();
        let store = root.file_name().and_then(|name| name.to_str());
        let store = store.expect("store");
        let verb = command.args[0].trim_start_matches("--principal-");
        let name = flag(command, "--name").unwrap_or_default().to_string();
        let said = format!("{store} {verb} {name}").trim_end().to_string();
        self.said.borrow_mut().push(said);
        if self.mute.get() {
            return Err("the kernel did not start".to_string());
        }
        let mut rosters = self.rosters.borrow_mut();
        let rows = rosters.entry(db).or_default();
        let unknown = Err("principal_unknown: no".to_string());
        match verb {
            "grant" => {
                let token = format!("{store}-{name}");
                let out = PathBuf::from(flag(command, "--out").expect("--out"));
                assert_eq!(out.parent(), Some(root.as_path()));
                written(&out, 0o600, &token);
                rows.push((name, token));
                Ok(())
            }
            "revoke" => {
                let held = rows.len();
                rows.retain(|(row, _)| *row != name);
                if rows.len() < held { Ok(()) } else { unknown }
            }
            _ => {
                let token = flag(command, "--token").expect("--token");
                let token = bearer(Path::new(token)).expect("the kernel reads it");
                let known = rows.iter().any(|(_, held)| *held == token);
                if known { Ok(()) } else { unknown }
            }
        }
    }

    fn fresh(&self) -> Result<String, String> {
        self.names.set(self.names.get() + 1);
        Ok(format!("{:04x}", self.names.get()))
    }
}

const FULL: Settings = Settings {
    full_answers: true,
    ..ON
};
const OFF: Settings = Settings {
    intents: false,
    find: false,
    text: false,
    full_answers: false,
};

#[test]
fn after_a_switch_the_kit_holds_only_the_new_stores_credential_and_key() {
    let mac = Mac::new("told-again");
    save(&mac.data, FULL).expect("settings");
    let (last, kit) = (Mutex::new(None), RefCell::new(None));
    let start = |runs: Store| {
        let settled = come_to(
            &last,
            Some(runs),
            || {
                kit.replace(None);
                Ok(())
            },
            || {
                assert_eq!(*kit.borrow(), None, "{runs:?}: nothing in between");
                mac.place(Some(runs)).arrive(FULL, &mac)
            },
        );
        kit.replace(mac.kit(runs));
        settled
    };
    let (app, service) = (Store::Kernel, Store::Service);
    let mut minted = Vec::new();
    for runs in [app, app, service, service, app, service] {
        minted.push(start(runs).expect("settled"));
        let held = kit.borrow();
        let (told, key) = held.as_ref().expect("told");
        assert_eq!(Some(key), ProofKey::read(&runs.root(&mac.data)).as_ref());
        let other = if runs == app { service } else { app };
        for token in [&told.bearer, told.text_bearer.as_ref().expect("text")] {
            assert!(mac.accepts(runs, token), "{runs:?} {token}");
            assert!(!mac.accepts(other, token), "{other:?} {token}");
        }
    }
    let (new, kept) = (Minted::Minted, Minted::Kept);
    assert_eq!(minted, [new, kept, new, kept, kept, kept]);
    assert_eq!(
        mac.said(),
        [
            "kernel grant stewardmem-surface-text-0001",
            "kernel grant stewardmem-surface-0002",
            "service grant stewardmem-surface-text-0003",
            "service grant stewardmem-surface-0004",
        ],
        "once for each store"
    );
    assert!(!is_owed(&mac.data));
}

#[test]
fn a_kernel_the_app_does_not_name_leaves_the_kit_with_nothing() {
    let (last, forgot) = (Mutex::new(Some(Store::Service)), Cell::new(0));
    let to = |runs, answer: Result<(), &'static str>| {
        come_to(
            &last,
            runs,
            || {
                forgot.set(forgot.get() + 1);
                answer.map_err(Into::into)
            },
            || Ok(Minted::Minted),
        )
    };
    assert_eq!(to(Some(Store::Service), Ok(())), Ok(Minted::Kept));
    assert_eq!(forgot.get(), 0, "no switch");
    assert_eq!(to(None, Ok(())), Ok(Minted::Kept));
    assert_eq!(forgot.get(), 1);
    assert_eq!(
        to(Some(Store::Service), Err("native_out_invalid")),
        Err("native_out_invalid".to_string()),
        "a kit that did not forget is said"
    );
    let follow = include_str!("surface.rs")
        .split("pub(crate) fn follow(")
        .nth(1)
        .expect("follow");
    let at = |part: &str| follow.find(part).unwrap_or_else(|| panic!("{part}"));
    assert!(at("brain_shell_native::surface_forget,") < at("place.tell_the_kit("));
}

#[test]
fn an_earlier_builds_files_are_kept_by_the_store_that_accepts_them() {
    let mac = Mac::new("adopted");
    let text = "stewardmem-surface-text-0a0b";
    let left = "stewardmem-surface-text-0c0d";
    written(&mac.data.join("surface.token"), 0o600, "first");
    written(&mac.data.join(format!("{text}.token")), 0o600, "second");
    written(&mac.data.join(format!("{left}.leaving")), 0o600, "third");
    mac.knows(Store::Service, "stewardmem-surface", "first");
    mac.knows(Store::Service, text, "second");
    mac.knows(Store::Kernel, left, "third");
    save(&mac.data, FULL).expect("settings");
    assert!(is_owed(&mac.data));

    let minted = mac.place(Some(Store::Kernel)).arrive(FULL, &mac);
    assert_eq!(minted, Ok(Minted::Minted));
    let (told, _) = mac.kit(Store::Kernel).expect("on");
    assert!(mac.accepts(Store::Kernel, &told.bearer));
    assert!(!mac.accepts(Store::Kernel, "third"), "revoked where it was");
    let (told, _) = mac.kit(Store::Service).expect("on");
    assert_eq!(
        (told.bearer.as_str(), told.text_bearer.as_deref()),
        ("first", Some("second"))
    );
    assert!(!is_owed(&mac.data));
    mac.said();
    let kept = mac.place(Some(Store::Service)).arrive(FULL, &mac);
    assert_eq!(kept, Ok(Minted::Kept));
    assert_eq!(mac.said(), [""; 0]);
}

#[test]
fn an_earlier_file_no_store_accepts_goes_and_one_nobody_can_judge_stays_unused() {
    let mac = Mac::new("orphan");
    let file = mac.data.join("surface.token");
    let ask = || {
        adopt(Path::new("/bin/brain-server"), &mac.data, |command| {
            mac.act(command)
        })
    };
    written(&file, 0o600, "first");
    mac.mute.set(true);
    assert_eq!(ask(), Err("the kernel did not start".to_string()));
    assert!(file.exists() && is_owed(&mac.data));
    for store in [Store::Kernel, Store::Service] {
        assert_eq!(READING.token(&store.root(&mac.data)), None);
    }
    mac.mute.set(false);
    mac.said();
    assert_eq!(ask(), Ok(()));
    assert_eq!(mac.said(), ["kernel holds", "service holds"]);
    assert!(!file.exists() && !is_owed(&mac.data));

    mac.knows(Store::Service, "stewardmem-surface", "first");
    written(&file, 0o644, "first");
    assert_eq!(ask(), Ok(()));
    let service = Store::Service.root(&mac.data);
    assert_eq!(READING.token(&service), None, "others could read it");
    assert!(service.join("stewardmem-surface.leaving").exists());
}

#[test]
fn off_is_off_in_both_stores_and_what_is_owed_is_shown_until_it_is_done() {
    let mac = Mac::new("off");
    save(&mac.data, FULL).expect("settings");
    for runs in [Store::Kernel, Store::Service] {
        mac.place(Some(runs)).arrive(FULL, &mac).expect("settled");
    }
    let (app, service) = (Store::Kernel, Store::Service);
    let (app, service) = (app.root(&mac.data), service.root(&mac.data));
    mac.said();
    save(&mac.data, OFF).expect("settings");
    let place = mac.place(Some(Store::Service));
    assert_eq!(place.settle(&TEXT, false, &mac), Ok(()));
    assert_eq!(place.settle_the_rest(OFF, &mac), Ok(()));
    assert_eq!(
        mac.said(),
        [
            "service revoke stewardmem-surface-text-0003",
            "service revoke stewardmem-surface-0004",
        ]
    );
    for root in [&app, &service] {
        assert_eq!((READING.token(root), TEXT.token(root)), (None, None));
    }
    assert_eq!(mac.kit(Store::Service), None);
    assert!(is_owed(&mac.data));
    let owed = app.join("stewardmem-surface-0002.leaving");
    assert_eq!(fs::read(&owed).expect("the note"), b"", "no token is kept");
    let mode = fs::metadata(&owed).expect("note").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    save(&mac.data, FULL).expect("settings");
    let place = mac.place(Some(Store::Kernel));
    assert_eq!(place.arrive(FULL, &mac), Ok(Minted::Minted));
    let said = mac.said();
    let verbs: Vec<_> = said
        .iter()
        .filter_map(|line| line.split(' ').nth(1))
        .collect();
    assert_eq!(verbs, ["revoke", "revoke", "grant", "grant"], "{said:?}");
    assert!(!is_owed(&mac.data));
    let (told, _) = mac.kit(Store::Kernel).expect("on");
    assert!(mac.accepts(Store::Kernel, &told.bearer));
}

#[test]
fn turned_off_without_a_named_store_every_store_owes() {
    let mac = Mac::new("off-nameless");
    let arrived = mac.place(Some(Store::Kernel)).arrive(FULL, &mac);
    assert_eq!(arrived, Ok(Minted::Minted));
    mac.said();
    let place = mac.place(None);
    assert_eq!(place.settle(&TEXT, false, &mac), Ok(()));
    assert_eq!(place.settle_the_rest(OFF, &mac), Ok(()));
    assert_eq!(mac.said(), [""; 0], "nothing runs without a store");
    let root = Store::Kernel.root(&mac.data);
    assert_eq!((READING.token(&root), TEXT.token(&root)), (None, None));
    assert!(is_owed(&mac.data));
}

#[test]
fn a_store_that_forgot_a_credential_owes_nothing() {
    let mac = Mac::new("forgot");
    let place = mac.place(Some(Store::Kernel));
    assert_eq!(place.arrive(ON, &mac), Ok(Minted::Minted));
    mac.rosters.borrow_mut().clear();
    assert_eq!(place.settle_the_rest(OFF, &mac), Ok(()));
    assert!(!is_owed(&mac.data));
}

#[test]
fn spotlight_keeps_one_route_of_its_own_while_the_actions_are_off() {
    let mac = Mac::new("index");
    let place = mac.place(Some(Store::Kernel));
    place.arrive(ON, &mac).expect("settled");
    let root = place.root();
    let first = titles_bearer(&root).expect("titles");
    mac.said();
    let find = Settings {
        intents: false,
        ..ON
    };
    save(&mac.data, find).expect("settings");
    assert_eq!(place.settle_the_rest(find, &mac), Ok(()));
    assert_eq!(
        mac.said(),
        [
            "kernel revoke stewardmem-surface-0001",
            "kernel grant stewardmem-surface-index-0002",
        ]
    );
    let second = titles_bearer(&root).expect("titles");
    assert!(mac.accepts(Store::Kernel, &second) && !mac.accepts(Store::Kernel, &first));
    assert_eq!(mac.kit(Store::Kernel), None, "the actions get nothing");
    assert_eq!(INDEX_ROUTES, ["/ump/memory/{id}"]);

    save(&mac.data, ON).expect("settings");
    assert_eq!(place.mint(ON, &mac), Ok(Minted::Minted));
    assert_eq!(place.settle_the_rest(ON, &mac), Ok(()));
    assert_eq!(INDEX.token(&root), None);
    assert_ne!(titles_bearer(&root), Ok(second));
}

#[test]
fn a_store_is_asked_about_a_credential_by_the_files_name_alone() {
    let command = holds_command(
        Path::new("/A/Contents/MacOS/brain-server"),
        Path::new("/data/service/brain.db"),
        Path::new("/data/surface.token"),
    );
    assert_eq!(
        command.args,
        [
            "--principal-holds",
            "--token",
            "/data/surface.token",
            "--db",
            "/data/service/brain.db",
        ]
    );
    assert!(command.env.is_empty());
}
