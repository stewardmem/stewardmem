use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::grants::{self, read_capped};
use crate::mirror::{self, Entry, Nudge, Source as _};
use crate::sidecar::Kernel;
use crate::surface::{self, Settings};

const INDEX_FILE: &str = "spotlight_index.json";
const INDEX_VERSION: u32 = 1;
const MAX_INDEX_BYTES: usize = 64 * 1024 * 1024;
const MAX_ANSWER_BYTES: usize = 1024 * 1024;
const MAX_TITLE_BYTES: usize = 512;
const MAX_TOPICS: usize = 5;
const MAX_TOPIC_BYTES: usize = 256;
const MAX_DATE_BYTES: usize = 64;
const MAX_TEXT_BYTES: usize = 8 * 1024;
const BATCH: usize = 50;
const MAX_BATCH_BYTES: usize = 60 * 1024;
const REMOVALS: usize = 500;
const SAVE_EVERY: usize = 1_024;
const KERNEL_TIMEOUT: Duration = Duration::from_secs(30);
const PAUSE: Duration = Duration::from_millis(500);
const REDACTED: &str = "[redacted]";
pub(crate) const REFRESH_SECONDS: i64 = 21 * 24 * 60 * 60;
pub(crate) const AGAIN: Duration = Duration::from_secs(60);
pub(crate) const QUOTA: &str = "spotlight_quota";
pub(crate) const CHANGED: &str = "spotlight_settings_changed";
const UNREADABLE: &str = "spotlight_index_unreadable";
const UNWRITABLE: &str = "spotlight_index_unwritable";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Record {
    pub(crate) id: i64,
    pub(crate) title: String,
    pub(crate) topics: Vec<String>,
    pub(crate) date: Option<String>,
    pub(crate) text: Option<String>,
}

fn capped(text: &str, most: usize) -> &str {
    &text[..text.floor_char_boundary(most)]
}

pub(crate) fn index_attributes(record: &Record, text_on: bool) -> Value {
    let topics: Vec<&str> = record
        .topics
        .iter()
        .take(MAX_TOPICS)
        .map(|topic| capped(topic, MAX_TOPIC_BYTES))
        .collect();
    let mut told = json!({
        "id": record.id.to_string(),
        "title": capped(&record.title, MAX_TITLE_BYTES),
        "topics": topics,
    });
    if let Some(date) = &record.date {
        told["date"] = json!(capped(date, MAX_DATE_BYTES));
    }
    if text_on && let Some(text) = &record.text {
        told["text"] = json!(capped(text, MAX_TEXT_BYTES));
    }
    told
}

pub(crate) fn record_in(answer: &Value, id: i64) -> Option<Record> {
    let card = answer.get("card").filter(|card| card["id"] == id)?;
    let record = &answer["record"];
    let said = |value: &Value| value.as_str().map(str::to_string);
    Some(Record {
        id,
        title: said(&record["body"]["structured"]["title"]).unwrap_or_default(),
        topics: card["topics"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(said)
            .collect(),
        date: said(&record["time"]["observed"]).or_else(|| said(&record["time"]["created"])),
        text: said(&record["body"]["text"]).filter(|text| text != REDACTED),
    })
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Room {
    #[default]
    Any,
    Titles,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Kept {
    pub(crate) updated: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) again: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Index {
    pub(crate) version: u32,
    pub(crate) text: bool,
    pub(crate) room: Room,
    pub(crate) refreshed: i64,
    pub(crate) records: BTreeMap<i64, Kept>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) coming: BTreeSet<i64>,
}

impl Default for Index {
    fn default() -> Self {
        Index {
            version: INDEX_VERSION,
            text: false,
            room: Room::Any,
            refreshed: 0,
            records: BTreeMap::new(),
            coming: BTreeSet::new(),
        }
    }
}

impl Index {
    pub(crate) fn is_full(&self) -> bool {
        self.room != Room::Any
    }

    fn holds_more_than(&self, wanted: Wanted) -> bool {
        *self != Index::default() && (!wanted.find || self.text && !wanted.text)
    }
}

pub(crate) fn index_in(data: &Path) -> PathBuf {
    data.join(INDEX_FILE)
}

pub(crate) fn load(data: &Path) -> Result<Option<Index>, String> {
    let path = index_in(data);
    if std::fs::symlink_metadata(&path).is_err() {
        return Ok(None);
    }
    read_capped(&path, MAX_INDEX_BYTES)
        .and_then(|text| serde_json::from_str::<Index>(&text).ok())
        .filter(|index| index.version == INDEX_VERSION)
        .map(Some)
        .ok_or_else(|| UNREADABLE.to_string())
}

fn save(data: &Path, index: &Index) -> Result<(), String> {
    serde_json::to_vec(index)
        .map_err(std::io::Error::from)
        .and_then(|json| mirror::place(data, INDEX_FILE, &json, 0o600))
        .map(drop)
        .map_err(|_| UNWRITABLE.to_string())
}

pub(crate) trait Source {
    fn listing(&self) -> Result<Vec<Entry>, String>;
    fn record(&self, id: i64, text: bool) -> Result<Option<Record>, String>;
}

pub(crate) trait Shelf {
    fn put(&self, records: Vec<Value>) -> Result<(), String>;
    fn remove(&self, ids: &[i64]) -> Result<(), String>;
    fn clear(&self) -> Result<(), String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub(crate) find: bool,
    pub(crate) text: bool,
    pub(crate) refresh: bool,
}

struct Run<'a, S, H> {
    source: &'a S,
    shelf: &'a H,
    data: &'a Path,
    now: i64,
    pause: Duration,
    still: &'a dyn Fn() -> bool,
    index: Index,
    on_disk: Index,
    announced: bool,
}

impl<S: Source, H: Shelf> Run<'_, S, H> {
    fn save(&mut self) -> Result<(), String> {
        save(self.data, &self.index)?;
        self.on_disk = self.index.clone();
        Ok(())
    }

    fn keep(&mut self) -> Result<(), String> {
        if self.index == self.on_disk {
            return Ok(());
        }
        self.save()
    }

    fn empty(&mut self, next: Index) -> Result<(), String> {
        self.shelf.clear()?;
        self.announced = false;
        self.index = next;
        self.save()
    }

    fn announce(&mut self, listing: &[Entry]) -> Result<(), String> {
        if self.announced {
            return Ok(());
        }
        let known = &self.index.records;
        let new = listing.iter().map(|entry| entry.id);
        self.index
            .coming
            .extend(new.filter(|id| !known.contains_key(id)));
        self.keep()?;
        self.announced = true;
        Ok(())
    }

    fn remove(&mut self, current: &BTreeSet<i64>) -> Result<bool, String> {
        let written = self.index.records.len();
        let held = self.index.records.keys().chain(&self.index.coming);
        let gone: Vec<i64> = held.filter(|id| !current.contains(id)).copied().collect();
        for ids in gone.chunks(REMOVALS) {
            self.shelf.remove(ids)?;
            for id in ids {
                self.index.records.remove(id);
                self.index.coming.remove(id);
            }
        }
        Ok(self.index.records.len() < written)
    }

    fn put(
        &mut self,
        listing: &[Entry],
        batch: &mut Vec<(Value, i64, Kept)>,
    ) -> Result<(), String> {
        if batch.is_empty() {
            return Ok(());
        }
        self.announce(listing)?;
        self.go_on()?;
        let (told, kept): (Vec<Value>, Vec<(i64, Kept)>) = batch
            .drain(..)
            .map(|(value, id, kept)| (value, (id, kept)))
            .unzip();
        self.shelf.put(told)?;
        for (id, kept) in kept {
            self.index.coming.remove(&id);
            self.index.records.insert(id, kept);
        }
        std::thread::sleep(self.pause);
        Ok(())
    }

    fn go_on(&self) -> Result<(), String> {
        if (self.still)() {
            Ok(())
        } else {
            Err(CHANGED.to_string())
        }
    }

    fn write(&mut self, listing: &[Entry], settled: bool) -> Result<(), String> {
        let text = self.index.text && self.index.room == Room::Any;
        let mut batch = Vec::new();
        let mut bytes = 0;
        let mut unsaved = 0;
        for entry in listing {
            let kept = self.index.records.get(&entry.id);
            let same = kept.is_some_and(|kept| kept.updated == entry.updated);
            if same
                && kept
                    .and_then(|kept| kept.again)
                    .is_none_or(|at| at > self.now)
            {
                continue;
            }
            self.go_on()?;
            let Some(record) = self.source.record(entry.id, text)? else {
                if let Some(kept) = self.index.records.get_mut(&entry.id) {
                    kept.again = None;
                }
                continue;
            };
            let value = index_attributes(&record, text);
            let size = value.to_string().len();
            if batch.len() == BATCH || bytes + size > MAX_BATCH_BYTES {
                unsaved += batch.len();
                self.put(listing, &mut batch)?;
                bytes = 0;
                if unsaved >= SAVE_EVERY {
                    self.save()?;
                    unsaved = 0;
                }
            }
            bytes += size;
            let wait = settled && !same && record.topics.is_empty();
            let kept = Kept {
                updated: entry.updated.clone(),
                again: wait.then_some(self.now + AGAIN.as_secs().cast_signed()),
            };
            batch.push((value, entry.id, kept));
        }
        self.put(listing, &mut batch)?;
        self.index.coming.clear();
        Ok(())
    }

    fn settle(&mut self, wanted: Wanted) -> Result<(), String> {
        if self.index.holds_more_than(wanted) {
            self.empty(Index::default())?;
        }
        if !wanted.find {
            return Ok(());
        }
        let turned = self.index.text != wanted.text;
        let due = wanted.refresh || self.now - self.index.refreshed >= REFRESH_SECONDS;
        let mut settled = self.index.refreshed > 0 && !turned && !due;
        self.index.text = wanted.text;
        if turned || due {
            self.index.room = Room::Any;
            for kept in self.index.records.values_mut() {
                kept.updated.clear();
            }
        }
        if due {
            self.index.refreshed = self.now;
        }
        let listing = self.source.listing()?;
        let current = listing.iter().map(|entry| entry.id).collect();
        let freed = self.remove(&current)?;
        if self.index.room == Room::None && !freed {
            return Ok(());
        }
        loop {
            let with_text = self.index.text && self.index.room == Room::Any;
            match self.write(&listing, settled) {
                Err(code) if code == QUOTA && with_text => {
                    settled = false;
                    self.empty(Index {
                        text: true,
                        room: Room::Titles,
                        refreshed: self.index.refreshed,
                        ..Index::default()
                    })?;
                }
                Err(code) if code == QUOTA => {
                    self.index.room = Room::None;
                    for kept in self.index.records.values_mut() {
                        kept.again = None;
                    }
                    return Ok(());
                }
                Ok(()) if self.index.room == Room::None => {
                    self.index.room = if self.index.text {
                        Room::Titles
                    } else {
                        Room::Any
                    };
                    return Ok(());
                }
                done => return done,
            }
        }
    }
}

pub(crate) fn sync(
    source: &impl Source,
    shelf: &impl Shelf,
    data: &Path,
    wanted: Wanted,
    now: i64,
    pause: Duration,
    still: &dyn Fn() -> bool,
) -> Result<Index, String> {
    let held = load(data);
    let lost = held.is_err();
    let index = held.ok().flatten().unwrap_or_default();
    let mut run = Run {
        source,
        shelf,
        data,
        now,
        pause,
        still,
        on_disk: index.clone(),
        index,
        announced: false,
    };
    if lost {
        run.empty(Index::default())?;
    }
    let done = run.settle(wanted);
    run.keep()?;
    done.map(|()| run.index)
}

fn may_hold_more(data: &Path, wanted: Wanted) -> bool {
    load(data).map_or(true, |held| {
        held.is_some_and(|index| index.holds_more_than(wanted))
    })
}

pub(crate) fn obey(shelf: &impl Shelf, data: &Path, wanted: Wanted) -> Result<(), String> {
    if !may_hold_more(data, wanted) {
        return Ok(());
    }
    shelf.clear()?;
    save(data, &Index::default())
}

pub(crate) struct Wire {
    app: Kernel,
    titles: Result<Kernel, String>,
    text: Result<Kernel, String>,
}

impl Wire {
    pub(crate) fn of(app: &Kernel, root: &Path) -> Self {
        let with = |bearer: Result<String, String>| {
            bearer.map(|bearer| Kernel {
                port: app.port,
                bearer: app.bearer.beside(bearer).within(root),
            })
        };
        Wire {
            app: app.clone(),
            titles: with(surface::titles_bearer(root)),
            text: with(surface::text_bearer(root)),
        }
    }
}

fn read(kernel: &Kernel, id: i64) -> Result<Option<Record>, String> {
    let line = format!("GET /ump/memory/{id}");
    let answer = kernel
        .exchange(KERNEL_TIMEOUT, &line, None, MAX_ANSWER_BYTES)
        .ok_or(surface::KERNEL_DOWN)?;
    match answer.status {
        200 if answer.whole => {}
        404 => return Ok(None),
        _ => return Err(grants::refusal_or(&answer, surface::REFUSED)),
    }
    serde_json::from_str(&answer.body)
        .map(|told| record_in(&told, id))
        .map_err(|_| surface::REFUSED.to_string())
}

impl Source for Wire {
    fn listing(&self) -> Result<Vec<Entry>, String> {
        mirror::Wire { kernel: &self.app }
            .listing()
            .map(|listing| listing.entries)
    }

    fn record(&self, id: i64, text: bool) -> Result<Option<Record>, String> {
        if text && let Some(record) = read(self.text.as_ref().map_err(String::clone)?, id)? {
            return Ok(Some(record));
        }
        read(self.titles.as_ref().map_err(String::clone)?, id)
    }
}

struct Mac;

impl Shelf for Mac {
    fn put(&self, records: Vec<Value>) -> Result<(), String> {
        brain_shell_native::index_record(records).map_err(|error| error.code)
    }

    fn remove(&self, ids: &[i64]) -> Result<(), String> {
        brain_shell_native::index_remove(ids).map_err(|error| error.code)
    }

    fn clear(&self) -> Result<(), String> {
        brain_shell_native::index_clear().map_err(|error| error.code)
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}

fn wanted_in(settings: Settings) -> Wanted {
    Wanted {
        find: settings.find,
        text: settings.text,
        refresh: false,
    }
}

static WRITING: Mutex<()> = Mutex::new(());

pub(crate) fn writing() -> MutexGuard<'static, ()> {
    WRITING.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn withdraw_from(shelf: &impl Shelf, data: &Path, wanted: Wanted) -> Result<(), String> {
    if !may_hold_more(data, wanted) {
        return Ok(());
    }
    let _held = writing();
    obey(shelf, data, wanted)
}

pub(crate) fn withdraw(data: &Path, settings: Settings) -> Result<(), String> {
    withdraw_from(&Mac, data, wanted_in(settings))
}

fn sync_now(app: &Kernel, data: &Path) -> Result<Option<Duration>, String> {
    let Some(root) = running_store() else {
        return Ok(None);
    };
    let _held = writing();
    let asked = wanted_in(surface::settings_in(data));
    let wanted = Wanted {
        refresh: brain_shell_native::index_state().map_err(|error| error.code)?,
        ..asked
    };
    let still = || {
        wanted_in(surface::settings_in(data)) == asked
            && running().is_some_and(|kernel| kernel == *app)
            && running_store().is_some_and(|running| running == root)
    };
    match sync(
        &Wire::of(app, &root),
        &Mac,
        data,
        wanted,
        now(),
        PAUSE,
        &still,
    ) {
        Ok(index) => {
            let waiting = index.records.values().any(|kept| kept.again.is_some());
            Ok(waiting.then_some(AGAIN))
        }
        Err(code) if code == CHANGED => Ok(Some(Duration::ZERO)),
        Err(code) => Err(code),
    }
}

pub(crate) struct Runner {
    pub(crate) tx: Sender<Nudge>,
    pub(crate) kernel: Kernel,
    pub(crate) root: PathBuf,
    pub(crate) ticket: crate::jobs::Ticket,
}

impl Runner {
    pub(crate) fn tell(&mut self, kernel: Kernel, root: &Path, changed: bool) -> bool {
        let news = changed || self.kernel != kernel || self.root != root;
        self.kernel = kernel;
        self.root = root.to_path_buf();
        !news || self.tx.send(Nudge::Launch).is_ok()
    }
}

static RUNNER: Mutex<Option<Runner>> = Mutex::new(None);

fn runner() -> MutexGuard<'static, Option<Runner>> {
    RUNNER.lock().unwrap_or_else(PoisonError::into_inner)
}

fn running() -> Option<Kernel> {
    runner().as_ref().map(|runner| runner.kernel.clone())
}

fn running_store() -> Option<PathBuf> {
    runner().as_ref().map(|runner| runner.root.clone())
}

pub(crate) fn follow(
    kernel: Kernel,
    data: PathBuf,
    root: PathBuf,
    changed: bool,
    gate: crate::jobs::Gate,
) {
    let mut held = runner();
    if let Some(runner) = held.as_mut()
        && !runner.ticket.stopped()
        && runner.tell(kernel.clone(), &root, changed)
    {
        return;
    }
    let ticket = gate.ticket;
    let (tx, rx) = mpsc::channel();
    *held = Some(Runner {
        tx: tx.clone(),
        kernel,
        root,
        ticket,
    });
    std::thread::spawn(move || {
        mirror::follow_while(running, gate, tx, &rx, |kernel| {
            match sync_now(kernel, &data) {
                Ok(again) => again,
                Err(code) => {
                    eprintln!("brain-shell: the Spotlight index was not synced: {code}");
                    None
                }
            }
        });
        let mut held = runner();
        if held.as_ref().is_some_and(|kept| kept.ticket.same(&ticket)) {
            *held = None;
        }
    });
}
