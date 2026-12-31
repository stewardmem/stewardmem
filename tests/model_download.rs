use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "common/bundled_kernel.rs"]
mod bundled_kernel;
#[path = "common/own_port.rs"]
mod own_port;

const FILES: [&str; 3] = ["config.json", "tokenizer.json", "model.safetensors"];
const NAMED: &str = "model_download_not_allowed";

struct Host {
    port: u16,
    asked: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
}

impl Host {
    fn new() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let (asked, stop): (Arc<Mutex<Vec<String>>>, Arc<AtomicBool>) = Default::default();
        let (log, stopped) = (asked.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stopped.load(Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                stream.set_nonblocking(false).expect("blocking");
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .expect("timeout");
                let mut line = String::new();
                BufReader::new((&stream).take(512))
                    .read_line(&mut line)
                    .ok();
                log.lock().expect("log").push(line);
                stream
                    .write_all(b"HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\n\r\n")
                    .ok();
            }
        });
        Host { port, asked, stop }
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().expect("log").clone()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

struct Kernel {
    child: Mutex<Child>,
    port: u16,
}

impl Kernel {
    fn start(root: &Path, host: &Host, switch: Option<&str>) -> Self {
        Kernel::start_with(root, host, switch, None)
    }

    fn start_with(root: &Path, host: &Host, switch: Option<&str>, hub: Option<&Path>) -> Self {
        let port = own_port::own_port();
        let mut command = bundled_kernel::bundled_kernel();
        command
            .env("HOME", root.join("home"))
            .env("BRAIN_DATA_ROOT", root)
            .env("BRAIN_DB_PATH", root.join("brain.db"))
            .env("BIND_PORT", port.to_string())
            .env("ALL_PROXY", format!("http://127.0.0.1:{}", host.port))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(value) = switch {
            command.env("BRAIN_MODEL_DOWNLOAD", value);
        }
        if let Some(hub) = hub {
            command.env("HF_HOME", hub);
        }
        let child = Mutex::new(command.spawn().expect("brain-server starts"));
        Kernel { child, port }
    }

    fn ask(&self, method: &str, path: &str, body: &str) -> Option<String> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).ok()?;
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .ok()?;
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nhost: 127.0.0.1:{}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            self.port,
            body.len()
        )
        .ok()?;
        let mut answer = String::new();
        stream.take(1 << 20).read_to_string(&mut answer).ok()?;
        Some(answer)
    }

    fn settled(&self) -> serde_json::Value {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let told = self.ask("GET", "/health/db", "").and_then(|answer| {
                let body = answer.split_once("\r\n\r\n")?.1.to_string();
                serde_json::from_str::<serde_json::Value>(&body).ok()
            });
            if let Some(told) = told.filter(|told| {
                told["model_state"]
                    .as_str()
                    .is_some_and(|state| state != "loading")
            }) {
                return told;
            }
            let left = self.child.lock().expect("child").try_wait().expect("asked");
            assert_eq!(left, None, "the kernel left before it settled");
            assert!(Instant::now() < deadline, "the kernel never settled");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Kernel {
    fn drop(&mut self) {
        let child = self.child.get_mut().expect("child");
        child.kill().ok();
        child.wait().ok();
    }
}

fn snapshot(root: &Path) -> PathBuf {
    root.join("home/.cache/huggingface/hub/models--minishlab--potion-retrieval-32M/snapshots/0a1b")
}

fn on_disk(root: &Path, files: &[&str]) {
    let snapshot = snapshot(root);
    std::fs::create_dir_all(&snapshot).expect("snapshot");
    let refs = snapshot.ancestors().nth(2).expect("repo").join("refs");
    std::fs::create_dir_all(&refs).expect("refs");
    std::fs::write(refs.join("main"), "0a1b").expect("ref");
    let header = r#"{"embeddings":{"dtype":"F32","shape":[3,512],"data_offsets":[0,6144]}}"#;
    let mut weights = (header.len() as u64).to_le_bytes().to_vec();
    weights.extend(header.as_bytes());
    weights.extend((0..3 * 512).flat_map(|at| (at as f32 / 512.0 + 0.1).to_le_bytes()));
    let tokenizer = r#"{"version":"1.0","truncation":null,"padding":null,"added_tokens":[],"normalizer":null,"pre_tokenizer":{"type":"Whitespace"},"post_processor":null,"decoder":null,"model":{"type":"WordLevel","vocab":{"[UNK]":0,"hello":1,"world":2},"unk_token":"[UNK]"}}"#;
    for file in files {
        let bytes: &[u8] = match *file {
            "config.json" => br#"{"normalize":true}"#,
            "tokenizer.json" => tokenizer.as_bytes(),
            _ => &weights,
        };
        std::fs::write(snapshot.join(file), bytes).expect("a model file");
    }
}

const RECORD: &str = r#"{"title":"hello","content":"hello world, a first record"}"#;

const REMEMBER: &str = r#"{"body":{"text":"hello world, kept for later"}}"#;

fn status_of(answer: &str) -> u16 {
    let code = answer.split(' ').nth(1);
    code.and_then(|code| code.parse().ok()).unwrap_or_default()
}

#[test]
fn every_way_to_save_names_the_missing_model_only_while_the_switch_is_why() {
    for (switch, status) in [(Some("off"), 503), (None, 500)] {
        let scratch = tempfile::tempdir().expect("scratch");
        on_disk(scratch.path(), &FILES);
        let host = Host::new();
        let ready = Kernel::start(scratch.path(), &host, switch);
        assert_eq!(ready.settled()["model_state"], "ready");
        let filed = ready
            .ask("POST", "/ingest/proposal", RECORD)
            .expect("filed");
        assert_eq!(status_of(&filed) / 100, 2, "{switch:?}");
        let listed = ready.ask("GET", "/proposals", "").expect("listed");
        let listed = listed.split_once("\r\n\r\n").expect("body").1;
        let digest = listed
            .split_once("\"content_digest\":\"")
            .or_else(|| listed.split_once("\"digest\":\""))
            .and_then(|(_, rest)| rest.split_once('"'))
            .unwrap_or_else(|| panic!("{listed}"))
            .0;
        let approve = format!("/proposals/1/approve?digest={digest}");
        drop(ready);
        std::fs::remove_dir_all(snapshot(scratch.path())).expect("the model goes");

        let kernel = Kernel::start(scratch.path(), &host, switch);
        assert_eq!(kernel.settled()["model_state"], "failed");
        let ways = [
            ("/ingest", RECORD, 503),
            ("/ump/remember", REMEMBER, 503),
            ("/ingest/proposal", RECORD, status),
            (
                "/proposals/1/edit",
                r#"{"content":"hello, edited"}"#,
                status,
            ),
            (&approve, "", status),
        ];
        for (way, (path, body, status)) in ways.into_iter().enumerate() {
            let told = kernel.ask("POST", path, body).expect("an answer");
            assert_eq!(status_of(&told), status, "{switch:?}, way {way}");
            let named = told.contains("model_not_ready");
            assert_eq!(named, status == 503, "{switch:?}, way {way}");
        }
    }
}

fn started(files: &[&str], switch: Option<&str>) -> (Host, serde_json::Value, Option<String>) {
    let scratch = tempfile::tempdir().expect("scratch");
    if !files.is_empty() {
        on_disk(scratch.path(), files);
    }
    let host = Host::new();
    let kernel = Kernel::start(scratch.path(), &host, switch);
    let told = kernel.settled();
    let saved = kernel.ask("POST", "/ingest", RECORD);
    (host, told, saved)
}

#[test]
fn a_forbidden_download_sends_nothing_and_says_so() {
    for files in [&[][..], &FILES[..1], &FILES[..2], &FILES[1..]] {
        let (host, told, saved) = started(files, Some("off"));
        assert_eq!(host.asked(), [""; 0], "{files:?}");
        assert_eq!(told["model_state"], "failed", "{files:?} {told}");
        let error = told["model_error"].as_str().unwrap_or_default();
        assert!(error.contains(NAMED), "{files:?} {error}");
        let saved = saved.expect("an answer");
        assert_eq!(status_of(&saved), 503, "{files:?}");
        assert!(saved.contains("model_not_ready"), "{files:?}");
    }
}

#[test]
fn a_model_that_is_whole_on_disk_loads_with_and_without_the_switch() {
    for switch in [Some("off"), None] {
        let (host, told, saved) = started(&FILES, switch);
        assert_eq!(told["model_state"], "ready", "{switch:?} {told}");
        assert_eq!(host.asked(), [""; 0], "{switch:?}");
        let saved = saved.expect("an answer");
        assert_eq!(status_of(&saved) / 100, 2, "{switch:?}");
    }
}

/// A kernel whose model is on disk, and a second connection to its store.
fn beside_another_writer() -> (tempfile::TempDir, Host, Kernel, rusqlite::Connection) {
    let scratch = tempfile::tempdir().expect("scratch");
    on_disk(scratch.path(), &FILES);
    let host = Host::new();
    let kernel = Kernel::start(scratch.path(), &host, Some("off"));
    assert_eq!(kernel.settled()["model_state"], "ready");
    let other = rusqlite::Connection::open(scratch.path().join("brain.db")).expect("the store");
    other
        .execute_batch("PRAGMA busy_timeout=5000; CREATE TABLE another_writer (at INTEGER)")
        .expect("a table of its own");
    (scratch, host, kernel, other)
}

/// The answer to a request that comes in while the other connection writes.
fn told_during_a_write(
    other: &mut rusqlite::Connection,
    ask: impl FnOnce() -> Option<String> + Send,
) -> String {
    let writing = other
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .expect("the write lock");
    writing
        .execute("INSERT INTO another_writer VALUES (1)", [])
        .expect("a write");
    std::thread::scope(|scope| {
        let asked = scope.spawn(ask);
        std::thread::sleep(Duration::from_millis(600));
        writing.commit().expect("the other write lands");
        asked.join().expect("asked").expect("an answer")
    })
}

/// SQLite does not wait for the write lock on behalf of a transaction that has
/// already read, so a save has to ask for the lock before its first read.
#[test]
fn a_save_waits_for_a_write_that_is_under_way() {
    let (_scratch, _host, kernel, mut other) = beside_another_writer();
    let ways = [
        ("/ingest", RECORD),
        ("/ingest/proposal", RECORD),
        ("/ump/remember", REMEMBER),
    ];
    let mut told = Vec::new();
    for (path, body) in ways {
        let saved = told_during_a_write(&mut other, || kernel.ask("POST", path, body));
        told.push((path, status_of(&saved) / 100));
    }
    assert_eq!(told, ways.map(|(path, _)| (path, 2)));
}

/// The JSON of an answer that has to be a success.
fn done(kernel: &Kernel, path: &str, body: serde_json::Value) -> serde_json::Value {
    let told = kernel
        .ask("POST", path, &body.to_string())
        .expect("an answer");
    assert_eq!(status_of(&told) / 100, 2, "{path}");
    let body = told.split_once("\r\n\r\n").expect("a body").1;
    serde_json::from_str(body).expect("json")
}

/// The same law for every change that first reads what it is about to change.
#[test]
fn a_change_waits_for_a_write_that_is_under_way() {
    use serde_json::json;
    let (_scratch, _host, kernel, mut other) = beside_another_writer();
    let post = |path: &str, body| done(&kernel, path, body);
    let saved = |text: &str, domain: &str| {
        let record =
            json!({"title": text, "content": format!("{text}, in full"), "domain": domain});
        let id = post("/ingest", record)["id"].as_i64();
        id.expect("the id of a record")
    };
    let sourced = |text: &str| {
        let told = kernel.ask("POST", "/ingest/memory", text).expect("told");
        assert!(told.contains("\"entries_added\":1"), "{text}");
        let newest = "SELECT MAX(id) FROM sources";
        let id: Option<i64> = other.query_row(newest, [], |row| row.get(0)).expect("read");
        id.expect("the id of a source")
    };
    let source = sourced("a memory whose source is deleted");
    sourced("a memory whose source is gone from the listing");
    let [forgotten, purged, hidden, erased] =
        ["forgotten", "purged", "hidden", "erased"].map(|text| saved(text, "global"));
    let [held, freed, winner, loser, moved, hers] =
        ["held", "freed", "winner", "loser", "moved", "hers"].map(|text| saved(text, "global"));
    saved("deleted with its domain", "attic");
    other
        .execute("UPDATE knowledge SET owner = 'ana' WHERE id = ?1", [hers])
        .expect("a record of somebody else");
    let hold = post("/legal-hold", json!({"ids": [freed], "reason": "a case"}));
    let hold = &hold["hold_ids"][0];
    let breach = json!({"scope": "a", "description": "b", "severity": "low"});
    let breach = &post("/breach", breach)["breach_id"];
    let client = |name| json!({"name": name, "domain": name, "jurisdiction": "eu"});
    post("/clients", client("leaving"));
    let run = json!({"domain": "global", "kind": "case", "state_json": "{}"});
    let run = &post("/workflow/runs", run)["run_id"];

    // A preview of an erasure writes nothing, so it waits for nobody.
    other.execute_batch("BEGIN IMMEDIATE").expect("the lock");
    let preview = json!({"subject": "ana", "action": "purge", "dry_run": true});
    assert_eq!(post("/dsar", preview)["footprint"]["roots"], 1);
    other
        .execute_batch("COMMIT")
        .expect("the other write lands");

    let link = json!({"from_chunk": winner, "to_chunk": loser, "kind": "supersedes"});
    let ways = [
        ("DELETE", format!("/memory/{forgotten}"), json!({})),
        ("DELETE", format!("/sources/{source}"), json!({})),
        (
            "POST",
            "/sources/reconcile".into(),
            json!({"kind": "manual", "allow_empty": true}),
        ),
        ("POST", "/purge".into(), json!({"ids": [purged]})),
        (
            "POST",
            "/dsar".into(),
            json!({"subject": "ana", "action": "purge"}),
        ),
        (
            "POST",
            "/ump/forget".into(),
            json!({"id": hidden.to_string()}),
        ),
        (
            "POST",
            "/ump/forget".into(),
            json!({"id": erased.to_string(), "hard": true}),
        ),
        (
            "POST",
            "/legal-hold".into(),
            json!({"ids": [held], "reason": "a case"}),
        ),
        ("POST", format!("/legal-hold/{hold}/release"), json!({})),
        (
            "POST",
            "/consolidate/apply".into(),
            json!({"links": [link]}),
        ),
        (
            "POST",
            "/domains/move?confirm=global".into(),
            json!({"ids": [moved], "to": "cellar"}),
        ),
        ("DELETE", "/domains/attic?confirm=attic".into(), json!({})),
        (
            "POST",
            format!("/breach/{breach}/event"),
            json!({"event_type": "note", "body": "seen"}),
        ),
        ("POST", format!("/breach/{breach}/close"), json!({})),
        (
            "POST",
            format!("/workflow/runs/{run}/steering"),
            json!({"message": "look at the pump first"}),
        ),
        ("POST", "/clients".into(), client("joining")),
        (
            "POST",
            "/clients/leaving/end".into(),
            json!({"purge": true}),
        ),
    ];
    let mut refused = Vec::new();
    for (method, path, body) in &ways {
        let body = body.to_string();
        let told = told_during_a_write(&mut other, || kernel.ask(method, path, &body));
        let landed = !path.ends_with("/apply") || told.contains("\"recorded\":1");
        if status_of(&told) / 100 != 2 || !landed {
            refused.push(format!("{method} {path}: {}", status_of(&told)));
        }
    }
    assert!(refused.is_empty(), "{}", refused.join("\n"));
}

/// A revision saves the new text and then retires the old one. The other write
/// starts between the two: after the save's last write, the centroid, and while
/// the revision reads the holds. There are many, so that read takes a while.
#[test]
fn a_revision_waits_for_a_write_that_starts_after_its_save() {
    let (_scratch, _host, kernel, other) = beside_another_writer();
    let old = done(
        &kernel,
        "/ingest",
        serde_json::from_str(RECORD).expect("json"),
    )["id"]
        .clone();
    other
        .execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 300000)
             INSERT INTO legal_holds(knowledge_id, reason, held_at) SELECT -i, 'a case', 1 FROM n",
        )
        .expect("many holds");
    let saved = || -> bool {
        let counted = "SELECT count = 2 FROM domain_centroids WHERE domain = 'global'";
        other
            .query_row(counted, [], |row| row.get(0))
            .expect("read")
    };
    assert!(!saved());
    other.busy_timeout(Duration::ZERO).expect("no waiting");
    let patch = serde_json::json!({
        "id": old.to_string(),
        "patch": {"body": {"text": "hello world, a second text"}},
    })
    .to_string();
    let told = std::thread::scope(|scope| {
        let revise = scope.spawn(|| kernel.ask("POST", "/ump/revise", &patch));
        let writing = loop {
            if saved() && other.execute_batch("BEGIN IMMEDIATE").is_ok() {
                break true;
            }
            if revise.is_finished() {
                break false;
            }
        };
        if writing {
            std::thread::sleep(Duration::from_millis(600));
            other
                .execute_batch("COMMIT")
                .expect("the other write lands");
        }
        revise.join().expect("asked").expect("an answer")
    });
    assert_eq!(status_of(&told) / 100, 2);
    let retired: bool = other
        .query_row(
            "SELECT valid_to IS NOT NULL FROM knowledge WHERE id = ?1",
            [old.as_i64()],
            |row| row.get(0),
        )
        .expect("read");
    assert!(retired);
}

#[test]
fn a_model_under_hf_home_is_found_with_and_without_the_switch() {
    for switch in [None, Some("off")] {
        let scratch = tempfile::tempdir().expect("scratch");
        on_disk(scratch.path(), &FILES);
        let moved = scratch.path().join("models");
        std::fs::rename(scratch.path().join("home/.cache/huggingface"), &moved).expect("moved");
        let host = Host::new();
        let kernel = Kernel::start_with(scratch.path(), &host, switch, Some(&moved));
        let told = kernel.settled();
        assert_eq!(told["model_state"], "ready", "{switch:?} {told}");
        assert_eq!(host.asked(), [""; 0], "{switch:?}");
    }
}

#[test]
fn without_the_switch_a_missing_file_is_asked_for_as_before() {
    for (files, switch) in [(&[][..], None), (&FILES[..2], None), (&[][..], Some("on"))] {
        let (host, told, _) = started(files, switch);
        let asked = host.asked();
        assert!(!asked.is_empty(), "{files:?} {switch:?}");
        let hub = "CONNECT huggingface.co:443 ";
        assert!(asked.iter().all(|line| line.starts_with(hub)), "{asked:?}");
        assert_eq!(told["model_state"], "failed", "{files:?} {told}");
        let error = told["model_error"].as_str().unwrap_or_default();
        assert!(!error.contains(NAMED), "{files:?} {error}");
    }
}

/// Every row of every ordinary table of a store, by table. SQLite's own change
/// counter will not do: the check at start empties the write-ahead file, and
/// that moves the counter while no row changes.
fn contents(store: &rusqlite::Connection) -> std::collections::BTreeMap<String, Vec<String>> {
    let names =
        "SELECT name FROM sqlite_master WHERE type='table' AND sql NOT LIKE 'CREATE VIRTUAL%'";
    let mut names = store.prepare(names).expect("the tables");
    let names = names.query_map([], |row| row.get::<_, String>(0));
    names
        .expect("the names")
        .map(|name| {
            let name = name.expect("a name");
            let mut all = store
                .prepare(&format!("SELECT * FROM \"{name}\""))
                .expect("a table");
            let wide = all.column_count();
            let rows = all.query_map([], |row| {
                let cells = (0..wide).map(|at| row.get_ref(at).map(|cell| format!("{cell:?}")));
                cells.collect::<rusqlite::Result<Vec<_>>>()
            });
            let rows = rows.expect("the rows");
            let rows = rows.map(|row| row.expect("a row").join(" ")).collect();
            (name, rows)
        })
        .collect()
}

/// A store with a keyed log takes no change while the key cannot be read:
/// what is saved then would have no entry in the log. Reading goes on.
#[test]
fn nothing_is_changed_while_the_log_key_cannot_be_read() {
    let scratch = tempfile::tempdir().expect("scratch");
    on_disk(scratch.path(), &FILES);
    let host = Host::new();
    let start = || {
        let kernel = Kernel::start(scratch.path(), &host, Some("off"));
        assert_eq!(kernel.settled()["model_state"], "ready");
        kernel
    };
    let first = start();
    for path in ["/ingest", "/ingest/proposal"] {
        let saved = first.ask("POST", path, RECORD).expect("an answer");
        assert_eq!(status_of(&saved) / 100, 2, "{path}");
    }
    drop(first);
    let key = scratch.path().join("audit-chain.key");
    let good = std::fs::read(&key).expect("the key");
    std::fs::write(&key, "not a key").expect("a broken key");

    let kernel = start();
    let store = rusqlite::Connection::open(scratch.path().join("brain.db")).expect("the store");
    let before = contents(&store);
    let memory = r#"{"title":"later","content":"hello world, saved without a log"}"#;
    let ways = [
        ("POST", "/ingest", memory),
        ("POST", "/ingest/memory", memory),
        ("POST", "/ingest/proposal", memory),
        ("POST", "/ump/remember", REMEMBER),
        ("POST", "/proposals/1/approve", ""),
        ("POST", "/clients", r#"{"name":"heron"}"#),
        ("POST", "/purge", r#"{"ids":[1]}"#),
        ("DELETE", "/memory/1", ""),
    ];
    let told = ways.map(|(method, path, body)| {
        let told = kernel.ask(method, path, body).expect("an answer");
        let named = told.contains("audit_key_unavailable");
        (method, path, status_of(&told), named)
    });
    assert_eq!(
        told,
        ways.map(|(method, path, _)| (method, path, 503, true))
    );
    // Its path is one that may be read, so only the store refuses this one.
    let card = r#"{"domain":"global","principal":"heron","name":"heron"}"#;
    let card = kernel.ask("POST", "/ops/agents/cards", card);
    assert_ne!(status_of(&card.expect("an answer")) / 100, 2);
    let found = kernel.ask("POST", "/recall", r#"{"v":1,"query":"hello world"}"#);
    let found = found.expect("an answer");
    assert_eq!(status_of(&found), 200);
    assert!(found.contains("a first record"), "reading goes on");
    let after = contents(&store);
    let changed: Vec<_> = after
        .keys()
        .filter(|&table| after.get(table) != before.get(table))
        .collect();
    assert!(changed.is_empty(), "written to: {changed:?}");
    assert_eq!(after.len(), before.len(), "a table is gone");
    let copy = scratch.path().join("brain.db.pre-0.9.0.bak");
    assert!(
        copy.is_file(),
        "the copy before a schema change is still made"
    );
    drop(kernel);

    std::fs::write(&key, good).expect("the key is back");
    let kernel = start();
    let saved = kernel.ask("POST", "/ingest/memory", memory);
    assert_eq!(status_of(&saved.expect("an answer")), 200);
    assert_ne!(contents(&store), before, "a change that is let in shows");
    let checked = kernel.ask("GET", "/audit/verify", "").expect("an answer");
    assert!(checked.contains(r#""ok":true"#), "the log is whole again");
}
