#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;

#[path = "common/bundled_kernel.rs"]
mod bundled_kernel;

const NAMED: &str = r#"BRAIN_PARENT_PID=$$ "$KERNEL" >/dev/null 2>&1 & echo $!; wait"#;
const UNNAMED: &str = r#""$KERNEL" >/dev/null 2>&1 & echo $!; wait"#;

fn within(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while !done() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

struct Started {
    app: Child,
    kernel: String,
    port: u16,
    root: tempfile::TempDir,
}

impl Started {
    fn new(script: &str, converter: Option<&str>) -> Self {
        let root = tempfile::tempdir().expect("scratch");
        let port = TcpListener::bind(("127.0.0.1", 0))
            .and_then(|free| free.local_addr())
            .expect("a free port")
            .port();
        let mut kernel = bundled_kernel::bundled_kernel();
        kernel
            .env("HOME", root.path().join("home"))
            .env("BRAIN_DATA_ROOT", root.path())
            .env("BRAIN_DB_PATH", root.path().join("brain.db"))
            .env("BRAIN_MODEL_DOWNLOAD", "off")
            .env("BIND_PORT", port.to_string());
        if let Some(converter) = converter {
            let path = root.path().join("converter");
            std::fs::write(&path, converter).expect("the converter");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("its mode");
            kernel.env("BRAIN_DOCLING_PATH", path);
        }
        let mut app = Command::new("/bin/sh");
        app.args(["-c", script])
            .env_clear()
            .env("KERNEL", kernel.get_program())
            .envs(
                kernel
                    .get_envs()
                    .filter_map(|(name, value)| Some((name, value?))),
            )
            .stdout(Stdio::piped());
        let mut app = app.spawn().expect("the app starts");
        let mut told = String::new();
        BufReader::new(app.stdout.take().expect("its output"))
            .read_line(&mut told)
            .expect("the kernel's pid");
        let started = Started {
            app,
            kernel: told.trim().to_string(),
            port,
            root,
        };
        assert!(
            within(Duration::from_secs(60), || started.answers()),
            "the kernel never answered"
        );
        started
    }

    fn answers(&self) -> bool {
        let Ok(mut stream) = TcpStream::connect(("127.0.0.1", self.port)) else {
            return false;
        };
        let asked = format!(
            "GET /health HTTP/1.1\r\nhost: 127.0.0.1:{}\r\nconnection: close\r\n\r\n",
            self.port
        );
        let mut answer = String::new();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .and_then(|()| stream.write_all(asked.as_bytes()))
            .and_then(|()| stream.read_to_string(&mut answer))
            .is_ok()
            && answer.starts_with("HTTP/1.1 200")
    }

    fn listens(&self) -> bool {
        TcpStream::connect(("127.0.0.1", self.port)).is_ok()
    }

    fn runs(&self) -> bool {
        signal("-0", &self.kernel)
    }

    fn store(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.root.path().join("brain.db")).expect("the store")
    }

    fn unwritten(&self) -> u64 {
        size(&self.root.path().join("brain.db-wal"))
    }

    fn app_is_killed(&mut self) {
        self.app.kill().expect("SIGKILL");
        self.app.wait().expect("reaped");
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        self.app.kill().ok();
        self.app.wait().ok();
        if self.runs() {
            signal("-9", &self.kernel);
        }
    }
}

fn signal(which: &str, pid: &str) -> bool {
    Command::new("/bin/kill")
        .args([which, pid])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|told| told.success())
}

fn size(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |file| file.len())
}

#[test]
fn a_kernel_ends_cleanly_when_the_app_that_started_it_is_killed() {
    let mut started = Started::new(NAMED, None);
    std::thread::sleep(Duration::from_millis(1200));
    assert!(started.answers(), "it stays while its app runs");
    started
        .store()
        .execute_batch("CREATE TABLE kept(line TEXT); INSERT INTO kept VALUES ('a line');")
        .expect("written");
    assert!(started.unwritten() > 0, "there is something to close");
    started.app_is_killed();
    assert!(
        within(Duration::from_secs(5), || !started.runs()),
        "the kernel outlived its app"
    );
    assert!(!started.listens());
    assert_eq!(started.unwritten(), 0, "its database was closed cleanly");
    let kept = |ask: &str| {
        started
            .store()
            .query_row(ask, [], |row| row.get::<_, String>(0))
            .expect("read")
    };
    assert_eq!(kept("PRAGMA quick_check"), "ok");
    assert_eq!(kept("SELECT line FROM kept"), "a line");
}

#[test]
fn a_kernel_with_no_app_named_is_never_ended_by_this() {
    let mut started = Started::new(UNNAMED, None);
    started.app_is_killed();
    std::thread::sleep(Duration::from_secs(2));
    assert!(started.runs() && started.answers());
}

#[test]
fn work_that_is_still_going_on_does_not_keep_the_kernel() {
    let mut started = Started::new(
        NAMED,
        Some("#!/bin/sh\necho $$ > \"$0.runs\"\nexec /bin/sleep 25\n"),
    );
    let pdf = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/documents/two-column.pdf"
    );
    let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(pdf).expect("a pdf"));
    let body = serde_json::json!({ "data": data, "title": "slow", "tier": "docling" }).to_string();
    let mut asking = TcpStream::connect(("127.0.0.1", started.port)).expect("connect");
    write!(
        asking,
        "POST /ingest/document HTTP/1.1\r\nhost: 127.0.0.1:{}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        started.port,
        body.len()
    )
    .expect("asked");
    let marker = started.root.path().join("converter.runs");
    assert!(
        within(Duration::from_secs(20), || size(&marker) > 0),
        "the converter never ran"
    );
    drop(asking);
    started.app_is_killed();
    let ended = within(Duration::from_secs(9), || !started.runs());
    let converter = std::fs::read_to_string(&marker).expect("its pid");
    signal("-9", converter.trim());
    assert!(ended, "the kernel waited for the converter");
}
