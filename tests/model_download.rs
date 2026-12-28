use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "common/bundled_kernel.rs"]
mod bundled_kernel;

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
    child: Child,
    port: u16,
}

impl Kernel {
    fn start(root: &Path, host: &Host, switch: Option<&str>) -> Self {
        Kernel::start_with(root, host, switch, None)
    }

    fn start_with(root: &Path, host: &Host, switch: Option<&str>, hub: Option<&Path>) -> Self {
        let port = TcpListener::bind(("127.0.0.1", 0))
            .and_then(|free| free.local_addr())
            .expect("a free port")
            .port();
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
        let child = command.spawn().expect("brain-server starts");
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
            assert!(Instant::now() < deadline, "the kernel never settled");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Kernel {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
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

/// SQLite does not wait for the write lock on behalf of a transaction that has
/// already read, so a save has to ask for the lock before its first read.
#[test]
fn a_save_waits_for_a_write_that_is_under_way() {
    let scratch = tempfile::tempdir().expect("scratch");
    on_disk(scratch.path(), &FILES);
    let host = Host::new();
    let kernel = Kernel::start(scratch.path(), &host, Some("off"));
    assert_eq!(kernel.settled()["model_state"], "ready");
    let mut other = rusqlite::Connection::open(scratch.path().join("brain.db")).expect("the store");
    other
        .execute_batch("PRAGMA busy_timeout=5000; CREATE TABLE another_writer (at INTEGER)")
        .expect("a table of its own");
    let ways = [
        ("/ingest", RECORD),
        ("/ingest/proposal", RECORD),
        ("/ump/remember", REMEMBER),
    ];
    let mut told = Vec::new();
    for (path, body) in ways {
        let writing = other
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .expect("the write lock");
        writing
            .execute("INSERT INTO another_writer VALUES (1)", [])
            .expect("a write");
        let saved = std::thread::scope(|scope| {
            let save = scope.spawn(|| kernel.ask("POST", path, body));
            std::thread::sleep(Duration::from_millis(600));
            writing.commit().expect("the other write lands");
            save.join().expect("asked").expect("an answer")
        });
        told.push((path, status_of(&saved) / 100));
    }
    assert_eq!(told, ways.map(|(path, _)| (path, 2)));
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
