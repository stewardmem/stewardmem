use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::mirror::Entry;
use crate::mirror::Nudge;
use crate::mirror::Runner;
use crate::mirror_pins::stub;
use crate::proof_pins::external;
use crate::sidecar::Kernel;
use crate::spotlight::{
    CHANGED, Index, QUOTA, REFRESH_SECONDS, Record, Room, Shelf, Source, Wanted, Wire,
    index_attributes, index_in, load, obey, record_in, sync, withdraw_from, writing,
};
use crate::surface_pins::scratch;

const NOW: i64 = 1_800_000_000;
const TITLES: Wanted = Wanted {
    find: true,
    text: false,
    refresh: false,
};
const TEXT: Wanted = Wanted {
    text: true,
    ..TITLES
};

#[derive(Default)]
struct Library {
    rows: RefCell<BTreeMap<i64, (String, Vec<String>)>>,
    asked: RefCell<Vec<i64>>,
    listed: Cell<usize>,
}

impl Library {
    fn of(rows: impl IntoIterator<Item = i64>) -> Self {
        let library = Library::default();
        for id in rows {
            library.save(id, "first", &["garden"]);
        }
        library
    }

    fn save(&self, id: i64, stamp: &str, topics: &[&str]) {
        let topics = topics.iter().map(|topic| topic.to_string()).collect();
        self.rows.borrow_mut().insert(id, (stamp.into(), topics));
    }

    fn asked(&self) -> Vec<i64> {
        self.asked.take()
    }
}

impl Source for Library {
    fn listing(&self) -> Result<Vec<Entry>, String> {
        self.listed.set(self.listed.get() + 1);
        let entry = |(id, (stamp, _)): (&i64, &(String, Vec<String>))| Entry {
            id: *id,
            updated: stamp.clone(),
        };
        Ok(self.rows.borrow().iter().map(entry).collect())
    }

    fn record(&self, id: i64, text: bool) -> Result<Option<Record>, String> {
        self.asked.borrow_mut().push(id);
        Ok(self.rows.borrow().get(&id).map(|(_, topics)| Record {
            id,
            title: format!("Title {id}"),
            topics: topics.clone(),
            date: None,
            text: text.then(|| format!("Body {id}")),
        }))
    }
}

#[derive(Default)]
struct Shelves {
    held: RefCell<BTreeMap<i64, Value>>,
    acts: RefCell<Vec<String>>,
    most: Cell<Option<usize>>,
    broken: Cell<bool>,
    quits_after: Cell<Option<usize>>,
}

impl Shelves {
    fn acts(&self) -> Vec<String> {
        self.acts.take()
    }

    fn act(&self, act: String) -> Result<(), String> {
        if self.broken.get() {
            return Err("spotlight_unavailable".into());
        }
        self.acts.borrow_mut().push(act);
        Ok(())
    }

    fn shows_text(&self) -> bool {
        self.held
            .borrow()
            .values()
            .any(|row| row["text"].is_string())
    }
}

impl Shelf for Shelves {
    fn put(&self, records: Vec<Value>) -> Result<(), String> {
        let args = json!({ "records": records }).to_string();
        assert!(
            records.len() <= 50 && args.len() <= 64 * 1024,
            "{}",
            args.len()
        );
        let id = |row: &Value| {
            row["id"]
                .as_str()
                .and_then(|id| id.parse().ok())
                .expect("id")
        };
        let ids: Vec<i64> = records.iter().map(id).collect();
        let mut held = self.held.borrow_mut();
        let new = ids.iter().filter(|id| !held.contains_key(id)).count();
        if self.most.get().is_some_and(|most| held.len() + new > most) {
            return Err(QUOTA.into());
        }
        self.act(format!("put {}", ids.len()))?;
        held.extend(ids.into_iter().zip(records));
        let left = self.quits_after.get();
        self.quits_after
            .set(left.map(|left| left.saturating_sub(1)));
        drop(held);
        assert_ne!(left, Some(1), "the app quits here");
        Ok(())
    }

    fn remove(&self, ids: &[i64]) -> Result<(), String> {
        self.act(format!("remove {ids:?}"))?;
        self.held.borrow_mut().retain(|id, _| !ids.contains(id));
        Ok(())
    }

    fn clear(&self) -> Result<(), String> {
        self.act("clear".into())?;
        self.held.borrow_mut().clear();
        Ok(())
    }
}

fn run(
    library: &Library,
    shelves: &Shelves,
    data: &Path,
    wanted: Wanted,
    now: i64,
) -> Result<Index, String> {
    sync(library, shelves, data, wanted, now, Duration::ZERO, &|| {
        true
    })
}

fn cut_short(library: &Library, shelves: &Shelves, data: &Path, wanted: Wanted) {
    shelves.quits_after.set(Some(2));
    let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(library, shelves, data, wanted, NOW)
    }));
    assert!(cut.is_err(), "the run was not cut short");
    assert_eq!(shelves.held.borrow().len(), 100);
    shelves.quits_after.set(None);
    shelves.acts();
}

#[test]
fn a_run_that_was_cut_short_is_cleaned_up_by_the_next_one() {
    for wanted in [TITLES, TEXT] {
        let (library, shelves, data) = (
            Library::of(1..=120),
            Shelves::default(),
            scratch("cut-short"),
        );
        cut_short(&library, &shelves, &data, wanted);
        library.rows.borrow_mut().remove(&3);
        library.rows.borrow_mut().remove(&77);
        let index = run(&library, &shelves, &data, wanted, NOW + 1).expect("next");
        assert!(shelves.acts().iter().any(|act| act.starts_with("remove")));
        assert_eq!(index.records.len(), 118);
        let held: Vec<i64> = shelves.held.borrow().keys().copied().collect();
        assert_eq!(held, index.records.keys().copied().collect::<Vec<_>>());
    }
    for next in [
        TITLES,
        Wanted {
            find: false,
            ..TEXT
        },
    ] {
        let (library, shelves, data) = (
            Library::of(1..=120),
            Shelves::default(),
            scratch("cut-text"),
        );
        cut_short(&library, &shelves, &data, TEXT);
        run(&library, &shelves, &data, next, NOW + 1).expect("next");
        assert_eq!(shelves.acts()[0], "clear");
        assert!(!shelves.shows_text());
        assert_eq!(shelves.held.borrow().is_empty(), !next.find);
    }
}

#[test]
fn a_run_stops_at_the_next_record_when_the_person_changes_the_settings() {
    let (library, shelves, data) = (Library::of(1..=120), Shelves::default(), scratch("moved"));
    let still = || shelves.held.borrow().is_empty();
    let stopped = sync(&library, &shelves, &data, TEXT, NOW, Duration::ZERO, &still);
    assert_eq!(stopped, Err(CHANGED.into()));
    assert_eq!(shelves.acts(), ["put 50"]);
    assert!(library.asked().len() <= 51);
    run(&library, &shelves, &data, TITLES, NOW + 1).expect("next");
    assert_eq!(shelves.acts()[0], "clear");
    assert!(!shelves.shows_text());
}

#[test]
fn what_the_settings_no_longer_allow_leaves_the_index_without_a_kernel() {
    let (library, shelves, data) = (Library::of([1, 2]), Shelves::default(), scratch("obey"));
    assert_eq!(obey(&shelves, &data, TITLES), Ok(()));
    run(&library, &shelves, &data, TEXT, NOW).expect("text");
    shelves.acts();
    assert_eq!(obey(&shelves, &data, TEXT), Ok(()));
    assert!(shelves.acts().is_empty());
    shelves.broken.set(true);
    let stuck = obey(&shelves, &data, TITLES);
    assert_eq!(stuck, Err("spotlight_unavailable".into()));
    assert!(load(&data).expect("readable").expect("kept").text);
    shelves.broken.set(false);
    assert_eq!(obey(&shelves, &data, TITLES), Ok(()));
    assert_eq!(shelves.acts(), ["clear"]);
    assert_eq!(obey(&shelves, &data, TITLES), Ok(()));
    assert!(shelves.acts().is_empty());
    run(&library, &shelves, &data, TITLES, NOW + 1).expect("titles");
    let off = Wanted {
        find: false,
        ..TITLES
    };
    for _ in 0..2 {
        assert_eq!(obey(&shelves, &data, off), Ok(()));
    }
    assert_eq!(shelves.acts(), ["put 2", "clear"]);
    std::fs::write(index_in(&data), "{\"version\":9}").expect("write");
    assert_eq!(obey(&shelves, &data, TITLES), Ok(()));
    assert_eq!(shelves.acts(), ["clear"]);
    assert_eq!(load(&data), Ok(Some(Index::default())));
}

#[test]
fn a_nudge_carries_the_kernel_that_runs_now() {
    let (tx, rx) = std::sync::mpsc::channel();
    let kernel = |port| Kernel {
        port,
        bearer: external("app-bearer"),
    };
    let mut runner = Runner {
        tx,
        kernel: kernel(8765),
        root: "/data/kernel".into(),
        ticket: crate::jobs::Ticket::now(&crate::jobs::STREAMS),
    };
    let (app, service) = (Path::new("/data/kernel"), Path::new("/data/service"));
    assert!(runner.tell(kernel(8765), app, false));
    assert!(rx.try_recv().is_err(), "the same kernel is no news");
    assert!(runner.tell(kernel(8765), app, true));
    assert_eq!(rx.try_recv(), Ok(Nudge::Launch));
    assert!(runner.tell(kernel(8766), app, false));
    assert_eq!(rx.try_recv(), Ok(Nudge::Launch));
    assert_eq!(runner.kernel, kernel(8766));
    assert!(runner.tell(kernel(8766), service, false));
    assert_eq!(rx.try_recv(), Ok(Nudge::Launch), "the other store");
    assert_eq!(runner.root, service);
    drop(rx);
    assert!(
        !runner.tell(kernel(8767), app, false),
        "a runner that is gone"
    );
}

#[test]
fn the_index_follows_the_records_that_are_current() {
    let (library, shelves, data) = (
        Library::of([1, 2, 3]),
        Shelves::default(),
        scratch("follow"),
    );
    run(&library, &shelves, &data, TITLES, NOW).expect("first");
    assert_eq!(shelves.acts(), ["put 3"]);
    assert_eq!(library.asked(), [1, 2, 3]);
    run(&library, &shelves, &data, TITLES, NOW + 5).expect("same");
    assert!(shelves.acts().is_empty() && library.asked().is_empty());
    library.rows.borrow_mut().remove(&2);
    library.save(3, "second", &["garden"]);
    let index = run(&library, &shelves, &data, TITLES, NOW + 9).expect("moved");
    assert_eq!(shelves.acts(), ["remove [2]", "put 1"]);
    assert_eq!(library.asked(), [3]);
    assert_eq!(index.records.keys().copied().collect::<Vec<_>>(), [1, 3]);
    assert_eq!(load(&data).expect("readable"), Some(index));
}

#[test]
fn text_leaves_the_index_before_anything_else_happens() {
    let (library, shelves, data) = (Library::of([1, 2]), Shelves::default(), scratch("text"));
    run(&library, &shelves, &data, TEXT, NOW).expect("text");
    assert!(shelves.shows_text());
    shelves.acts();
    shelves.broken.set(true);
    let stuck = run(&library, &shelves, &data, TITLES, NOW + 1);
    assert_eq!(stuck, Err("spotlight_unavailable".into()));
    let kept = load(&data).expect("readable").expect("kept");
    assert!(kept.text && kept.records.len() == 2, "it is tried again");
    shelves.broken.set(false);
    let index = run(&library, &shelves, &data, TITLES, NOW + 2).expect("titles");
    assert_eq!(shelves.acts(), ["clear", "put 2"]);
    assert!(!shelves.shows_text() && !index.text);
}

#[test]
fn turning_text_on_writes_every_record_again() {
    let (library, shelves, data) = (Library::of([1, 2]), Shelves::default(), scratch("text-on"));
    run(&library, &shelves, &data, TITLES, NOW).expect("titles");
    shelves.acts();
    run(&library, &shelves, &data, TEXT, NOW + 1).expect("text");
    assert_eq!(shelves.acts(), ["put 2"]);
    assert!(shelves.shows_text());
}

#[test]
fn turned_off_the_index_is_emptied_once_and_the_kernel_is_not_asked() {
    let (library, shelves, data) = (Library::of([1]), Shelves::default(), scratch("off"));
    let off = Wanted {
        find: false,
        ..TEXT
    };
    run(&library, &shelves, &data, off, NOW).expect("never on");
    assert!(shelves.acts().is_empty());
    run(&library, &shelves, &data, TITLES, NOW).expect("on");
    shelves.acts();
    library.listed.set(0);
    for at in 1..4 {
        run(&library, &shelves, &data, off, NOW + at).expect("off");
    }
    assert_eq!(shelves.acts(), ["clear"]);
    assert_eq!(library.listed.get(), 0);
}

#[test]
fn a_full_index_keeps_what_it_holds_and_stops() {
    let (library, shelves, data) = (Library::of(1..=120), Shelves::default(), scratch("full"));
    shelves.most.set(Some(100));
    let index = run(&library, &shelves, &data, TITLES, NOW).expect("full is not a failure");
    assert_eq!((index.room, index.records.len()), (Room::None, 100));
    assert_eq!(shelves.acts(), ["put 50", "put 50"]);
    library.asked();
    run(&library, &shelves, &data, TITLES, NOW + 60).expect("still full");
    assert!(shelves.acts().is_empty() && library.asked().is_empty());
    library.rows.borrow_mut().retain(|id, _| *id > 30);
    let index = run(&library, &shelves, &data, TITLES, NOW + 90).expect("room again");
    assert_eq!((index.room, index.records.len()), (Room::Any, 90));
}

#[test]
fn text_makes_way_for_titles_when_the_index_is_full() {
    let (library, shelves, data) = (
        Library::of(1..=60),
        Shelves::default(),
        scratch("full-text"),
    );
    shelves.most.set(Some(55));
    let index = run(&library, &shelves, &data, TEXT, NOW).expect("full");
    assert_eq!(shelves.acts(), ["put 50", "clear", "put 50"]);
    assert_eq!((index.room, index.records.len()), (Room::None, 50));
    assert!(!shelves.shows_text());
    shelves.most.set(None);
    library.rows.borrow_mut().remove(&1);
    run(&library, &shelves, &data, TEXT, NOW + 1).expect("a record left");
    assert!(
        !shelves.shows_text(),
        "text stays out until the setting is set again"
    );
}

#[test]
fn every_record_is_written_again_after_three_weeks_or_when_the_system_asks() {
    let (library, shelves, data) = (Library::of([1, 2]), Shelves::default(), scratch("refresh"));
    run(&library, &shelves, &data, TITLES, NOW).expect("first");
    shelves.acts();
    run(&library, &shelves, &data, TITLES, NOW + REFRESH_SECONDS - 1).expect("early");
    assert!(shelves.acts().is_empty());
    run(&library, &shelves, &data, TITLES, NOW + REFRESH_SECONDS).expect("due");
    assert_eq!(shelves.acts(), ["put 2"]);
    let asked = Wanted {
        refresh: true,
        ..TITLES
    };
    run(&library, &shelves, &data, asked, NOW + REFRESH_SECONDS + 1).expect("asked");
    assert_eq!(shelves.acts(), ["put 2"]);
}

#[test]
fn a_new_record_without_topics_is_read_once_more() {
    let (library, shelves, data) = (Library::default(), Shelves::default(), scratch("topics"));
    library.save(1, "first", &[]);
    let index = run(&library, &shelves, &data, TITLES, NOW).expect("first fill");
    assert_eq!(
        index.records[&1].again, None,
        "an old record is not waited for"
    );
    library.save(2, "first", &[]);
    let index = run(&library, &shelves, &data, TITLES, NOW + 10).expect("new");
    assert_eq!(index.records[&2].again, Some(NOW + 70));
    library.asked();
    run(&library, &shelves, &data, TITLES, NOW + 69).expect("not yet");
    assert!(library.asked().is_empty());
    library.save(2, "first", &["beans"]);
    let index = run(&library, &shelves, &data, TITLES, NOW + 70).expect("again");
    assert_eq!(library.asked(), [2]);
    assert_eq!(index.records[&2].again, None);
    assert_eq!(shelves.held.borrow()[&2]["topics"], json!(["beans"]));
}

#[test]
fn a_file_that_cannot_be_read_starts_the_index_over() {
    let (library, shelves, data) = (Library::of([1]), Shelves::default(), scratch("damaged"));
    std::fs::write(index_in(&data), "{\"version\":9}").expect("write");
    run(&library, &shelves, &data, TITLES, NOW).expect("started over");
    assert_eq!(shelves.acts(), ["clear", "put 1"]);
}

#[test]
fn the_longest_record_fits_the_kits_argument_limit() {
    let worst = "\u{1}".repeat(100_000);
    let record = Record {
        id: i64::MAX,
        title: worst.clone(),
        topics: vec![worst.clone(); 9],
        date: Some(worst.clone()),
        text: Some(worst),
    };
    let told = json!({ "records": [index_attributes(&record, true)] });
    assert!(
        told.to_string().len() <= 64 * 1024,
        "{}",
        told.to_string().len()
    );
}

#[test]
fn a_record_is_taken_only_from_the_answer_that_names_it() {
    let answer = json!({
        "record": {
            "body": { "text": "[redacted]", "structured": { "title": "Garden plan" } },
            "time": { "created": "2026-12-01T10:00:00+00:00", "observed": null },
        },
        "card": { "id": 7, "topics": ["beans", 4] },
    });
    let record = record_in(&answer, 7).expect("named");
    assert_eq!((record.title.as_str(), record.text), ("Garden plan", None));
    assert_eq!(record.topics, ["beans"]);
    assert_eq!(record.date.as_deref(), Some("2026-12-01T10:00:00+00:00"));
    assert_eq!(record_in(&answer, 8), None);
    assert_eq!(record_in(&json!({ "record": answer["record"] }), 7), None);
}

#[test]
fn text_is_read_with_the_text_credential_and_the_rest_with_the_first() {
    let answer = |id: i64, text: &str| {
        json!({
            "record": { "body": { "text": text, "structured": { "title": "Garden plan" } } },
            "card": { "id": id, "topics": ["beans"] },
        })
        .to_string()
    };
    let withheld = json!({ "record": { "body": { "text": "[redacted]" } } }).to_string();
    let (port, seen) = stub(vec![
        (
            "/ump/memory/1",
            "200 OK".into(),
            answer(1, "Plant the beans."),
        ),
        ("/ump/memory/2", "200 OK".into(), withheld),
        ("/ump/memory/3", "403 Forbidden".into(), String::new()),
    ]);
    let data = scratch("wire");
    let app = Kernel {
        port,
        bearer: external("app-bearer"),
    };
    let refused = Wire::of(&app, &data).record(1, false);
    assert_eq!(refused, Err("surface_token_unreadable".into()));
    token(&data.join("stewardmem-surface.token"), "titles-bearer");
    let names = "stewardmem-surface-text-00ff.token";
    let wire = Wire::of(&app, &data);
    assert_eq!(wire.record(1, true), Err("surface_token_unreadable".into()));
    token(&data.join(names), "text-bearer");
    let wire = Wire::of(&app, &data);
    let first = wire.record(1, true).expect("read").expect("held");
    assert_eq!(first.text.as_deref(), Some("Plant the beans."));
    assert_eq!(wire.record(2, true), Ok(None));
    assert!(wire.record(1, false).expect("read").is_some());
    assert_eq!(wire.record(9, false), Ok(None));
    assert_eq!(wire.record(3, false), Err("surface_refused".into()));
    let asked: Vec<String> = seen
        .lock()
        .expect("log")
        .iter()
        .map(|head| {
            let path = head.split(' ').nth(1).unwrap_or_default().to_string();
            let who = ["app", "titles", "text"]
                .into_iter()
                .find(|who| head.contains(&format!("Bearer {who}-bearer")));
            format!("{path} {}", who.unwrap_or("nobody"))
        })
        .collect();
    assert_eq!(
        asked,
        [
            "/ump/memory/1 text",
            "/ump/memory/2 text",
            "/ump/memory/2 titles",
            "/ump/memory/1 titles",
            "/ump/memory/9 titles",
            "/ump/memory/3 titles",
        ]
    );
}

#[test]
fn the_index_is_woken_when_the_next_record_expires() {
    let (port, _) = stub(vec![(
        "/ump/manifest?cursor=0&limit=1000&expiry=true",
        "200 OK".into(),
        r#"{"ids":[{"id":1,"updated":"a"}],"withheld":0,"next_cursor":null,"next_expiry":900}"#
            .into(),
    )]);
    let app = Kernel {
        port,
        bearer: external("app-bearer"),
    };
    let wire = Wire::of(&app, &scratch("expiry"));
    assert_eq!(wire.next_expiry.get(), None);
    assert_eq!(wire.listing().expect("listed").len(), 1);
    assert_eq!(wire.next_expiry.get(), Some(900));

    let source = include_str!("spotlight.rs");
    let run = source.split_once("fn sync_now(").expect("the run").1;
    let run = run.split_once("\n}\n").expect("its end").0;
    let synced = run.find("sync(").expect("the sync");
    let woken = run.find("wake.at(wire.next_expiry.get());");
    let judged = run.find("match done");
    assert!(
        Some(synced) < woken && woken < judged,
        "a run that failed after the listing is woken too"
    );
}

fn token(path: &Path, bearer: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, bearer).expect("token");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("mode");
}

#[test]
fn a_start_with_nothing_to_withdraw_never_waits_for_a_running_fill() {
    let dir = scratch("spotlight-running");
    let library = Library::of(1..=120);
    let shelves = Shelves::default();
    let start = |wanted| {
        let (tx, rx) = mpsc::channel();
        let dir = dir.clone();
        std::thread::spawn(move || {
            let mac = Shelves::default();
            let done = withdraw_from(&mac, &dir, wanted);
            tx.send((done, mac.acts())).ok();
        });
        rx
    };
    let leaving = Cell::new(None);
    let still = || {
        if shelves.acts.borrow().is_empty() {
            return true;
        }
        let same = start(TEXT).recv_timeout(Duration::from_secs(5));
        assert_eq!(same, Ok((Ok(()), Vec::new())), "a start waits for the fill");
        let less = start(TITLES);
        let early = less.recv_timeout(Duration::from_millis(200));
        assert!(early.is_err(), "text may be in the index");
        leaving.set(Some(less));
        false
    };
    let fill = writing();
    let done = sync(&library, &shelves, &dir, TEXT, NOW, Duration::ZERO, &still);
    assert_eq!(done.err().as_deref(), Some(CHANGED));
    assert!(shelves.shows_text());
    drop(fill);
    let less = leaving.take().expect("the fill was asked to stop");
    let told = less.recv_timeout(Duration::from_secs(5));
    assert_eq!(told, Ok((Ok(()), vec!["clear".to_string()])));
    assert_eq!(load(&dir), Ok(Some(Index::default())));
}
