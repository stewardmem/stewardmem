#[path = "common/brain_cli.rs"]
mod brain_cli;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::SystemTime;

use brain_server::audit::{self, AuditKind, AuditStatus};
use rusqlite::Connection;
use tempfile::TempDir;

const KEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const OTHER_KEY: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const KEY_FILE: &str = "audit-chain.key";

struct Stores {
    home: TempDir,
    scratch: TempDir,
}

impl Stores {
    fn new() -> Self {
        let stores = Self {
            home: TempDir::new().expect("home"),
            scratch: TempDir::new().expect("scratch"),
        };
        plant_default(&stores.default_store());
        plant_keyed(&stores.named());
        stores
    }

    fn default_store(&self) -> PathBuf {
        self.home.path().join(".openclaw/workspace/brain.db")
    }

    fn default_folder(&self) -> BTreeMap<String, (Vec<u8>, SystemTime)> {
        std::fs::read_dir(self.default_store().parent().expect("folder"))
            .expect("list the default folder")
            .map(|entry| {
                let path = entry.expect("entry").path();
                let modified = path.metadata().and_then(|m| m.modified()).expect("mtime");
                (
                    path.file_name()
                        .expect("name")
                        .to_string_lossy()
                        .into_owned(),
                    (std::fs::read(&path).expect("read"), modified),
                )
            })
            .collect()
    }

    fn named(&self) -> PathBuf {
        self.scratch.path().join("scratch.db")
    }

    fn command(&self) -> Command {
        let mut cmd = brain_cli::brain(&self.named());
        cmd.env("HOME", self.home.path())
            .env_remove("BRAIN_DB_PATH");
        cmd
    }

    fn brain(&self, args: &[&str]) -> Output {
        self.command().args(args).output().expect("brain runs")
    }
}

fn write_private(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().expect("folder")).expect("mkdir");
    std::fs::write(path, bytes).expect("write");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
}

fn migrated(store: &Path) -> Connection {
    std::fs::create_dir_all(store.parent().expect("folder")).expect("mkdir");
    brain_server::register_sqlite_vec::register_sqlite_vec();
    let mut conn = Connection::open(store).expect("open");
    brain_server::migration::run_migration(&mut conn, 0).expect("migrate");
    conn
}

fn record(conn: &Connection) {
    audit::record(
        conn,
        AuditKind::Auth,
        "pin",
        "target",
        AuditStatus::Ok,
        "first",
    )
    .expect("audit row");
}

fn plant_default(store: &Path) {
    let stage = TempDir::new().expect("stage");
    let staged = stage.path().join("brain.db");
    let conn = migrated(&staged);
    conn.pragma_update(None, "journal_mode", "WAL")
        .expect("wal");
    conn.pragma_update(None, "wal_autocheckpoint", 0)
        .expect("no autocheckpoint");
    record(&conn);
    std::fs::create_dir_all(store.parent().expect("folder")).expect("mkdir");
    std::fs::copy(&staged, store).expect("copy the store");
    let wal = std::fs::copy(
        staged.with_file_name("brain.db-wal"),
        store.with_file_name("brain.db-wal"),
    )
    .expect("copy the wal");
    assert!(wal > 0, "an open that reads must fold this wal");
}

fn plant_keyed(store: &Path) {
    let dir = store.parent().expect("folder");
    write_private(&dir.join(KEY_FILE), KEY.as_bytes());
    let conn = migrated(store);
    audit::init_chain_key(dir).expect("install the key");
    assert!(audit::bootstrap_epoch(&conn), "the chain starts keyed");
    record(&conn);
}

fn chain_holds(store: &Path) -> bool {
    audit::verify_chain(&Connection::open(store).expect("open"))
}

fn count(store: &Path, table: &str) -> i64 {
    Connection::open(store)
        .expect("open")
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .expect("count")
}

fn said(out: &Output) -> String {
    format!(
        "{:?}\n{}\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

const RULE: [&str; 14] = [
    "rules",
    "insert",
    "--jurisdiction",
    "ph",
    "--subject",
    "tickets",
    "--rule-key",
    "retention",
    "--body",
    "keep one year",
    "--source-ref",
    "pin",
    "--revision",
    "1",
];

#[test]
fn a_named_store_leaves_the_default_store_unopened() {
    let stores = Stores::new();
    let named = stores.named();
    Connection::open(&named)
        .expect("open")
        .execute(
            "DELETE FROM schema_meta WHERE key = ?1",
            [audit::GENESIS_PIN_META_KEY],
        )
        .expect("drop the genesis pin");
    let before = stores.default_folder();

    let out = stores
        .command()
        .args(RULE)
        .arg("--db")
        .arg(&named)
        .output()
        .expect("brain runs");

    assert!(out.status.success(), "{}", said(&out));
    let after = stores.default_folder();
    assert_eq!(
        after.keys().collect::<Vec<_>>(),
        before.keys().collect::<Vec<_>>(),
        "files came or went beside the default store"
    );
    assert!(after == before, "the default store's bytes or times moved");
    assert_eq!(count(&named, "rules"), 1);
    assert_eq!(count(&named, "audit_events"), 2);
    let conn = Connection::open(&named).expect("open");
    assert!(
        audit::read_genesis_pin(&conn).is_some(),
        "the named store's pins were not upgraded"
    );
    assert!(
        audit::verify_chain(&conn),
        "the row was not keyed with the key beside the named store"
    );
}

#[test]
fn every_command_that_takes_a_store_uses_that_one_alone() {
    let stores = Stores::new();
    let named = stores.named();
    let default_key = stores.default_store().with_file_name(KEY_FILE);
    write_private(&default_key, OTHER_KEY.as_bytes());
    let ump = stores.home.path().join(".config/brain-server/ump");
    write_private(
        &ump.join(brain_server::handlers::ump::OPERATOR_KEY_FILE),
        &[7u8; 32],
    );
    let at = |name: &str| stores.scratch.path().join(name).display().to_string();
    let workdir = at("work");
    std::fs::create_dir(&workdir).expect("workdir");
    std::fs::write(Path::new(&workdir).join("hello.txt"), "hello").expect("hello");
    let (pass, image, follower) = (at("pass"), at("image"), at("follower"));
    write_private(Path::new(&pass), b"a passphrase for this pin");
    let before = stores.default_folder();

    let commands: [&[&str]; 21] = [
        &RULE,
        &["rules", "list"],
        &["principal", "list"],
        &["plugin", "list"],
        &["policy-anchor", "verify"],
        &["watch", "list"],
        &["verify-governance"],
        &["anchor"],
        &["disproof"],
        &["census"],
        &["entity-collisions"],
        &["doctor"],
        &["route", "--domain", "support", "--class", "technology"],
        &["run", "crank", "--all"],
        &[
            "coder",
            "run",
            "--objective",
            "read hello.txt",
            "--workdir",
            &workdir,
        ],
        &["shred", "--yes"],
        &["backup", &image, "--passphrase-file", &pass],
        &[
            "standby",
            "ship",
            "--to",
            &follower,
            "--passphrase-file",
            &pass,
        ],
        &[
            "standby",
            "promote-check",
            "--from",
            &follower,
            "--passphrase-file",
            &pass,
        ],
        &["restore", &image, "--yes", "--passphrase-file", &pass],
        &["anchor"],
    ];
    for args in commands {
        let out = stores
            .command()
            .args(args)
            .arg("--db")
            .arg(&named)
            .output()
            .expect("brain runs");
        assert!(out.status.success(), "{args:?}: {}", said(&out));
        assert!(
            stores.default_folder() == before,
            "{args:?} touched the default store"
        );
        assert!(
            chain_holds(&named),
            "{args:?} broke the named store's chain"
        );
    }
}

#[test]
fn a_command_that_needs_no_store_opens_none() {
    let stores = Stores::new();
    let before = stores.default_folder();
    let commands: [&[&str]; 9] = [
        &["--version"],
        &["help"],
        &["no-such-command"],
        &["status"],
        &["get", "1"],
        &["shred"],
        &["rules", "insert"],
        &["entity-collisions"],
        &["census", "--print-baseline"],
    ];
    for args in commands {
        let out = stores.brain(args);
        assert!(
            stores.default_folder() == before,
            "{args:?} touched the default store: {}",
            said(&out)
        );
    }
}

#[test]
fn a_store_flag_without_a_path_is_refused() {
    let stores = Stores::new();
    let before = stores.default_folder();
    let commands: [&[&str]; 3] = [
        &["shred", "--db", "--yes"],
        &["shred", "--yes", "--db"],
        &["shred", "--yes", "--db="],
    ];
    for args in commands {
        let out = stores.brain(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", said(&out));
        assert!(said(&out).contains("--db needs a path"), "{}", said(&out));
        assert!(stores.default_folder() == before, "{args:?}");
    }
}

#[test]
fn a_keyed_store_without_its_key_takes_no_write_and_gets_no_new_key() {
    let stores = Stores::new();
    let named = stores.named();
    let key = named.with_file_name(KEY_FILE);
    std::fs::remove_file(&key).expect("take the key away");
    let on_named = |args: &[&str]| {
        stores
            .command()
            .args(args)
            .arg("--db")
            .arg(&named)
            .output()
            .expect("brain runs")
    };

    let writers: [&[&str]; 3] = [&RULE, &["shred", "--yes"], &["census"]];
    for args in writers {
        let out = on_named(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {}", said(&out));
        assert!(said(&out).contains(KEY_FILE), "{args:?}: {}", said(&out));
    }
    let list = on_named(&["rules", "list"]);
    assert!(
        list.status.success(),
        "a read needs no key: {}",
        said(&list)
    );

    assert!(!key.exists(), "a new key cannot continue this chain");
    assert_eq!(count(&named, "audit_events"), 1);
    assert_eq!(count(&named, "rules"), 0);
    assert!(chain_holds(&named));
}

#[test]
fn a_linked_store_is_shredded_with_the_key_beside_the_link() {
    let stores = Stores::new();
    let named = stores.named();
    let link = stores.scratch.path().join("linked/brain.db");
    write_private(&link.with_file_name(KEY_FILE), KEY.as_bytes());
    std::os::unix::fs::symlink(&named, &link).expect("link");
    std::fs::remove_file(named.with_file_name(KEY_FILE)).expect("one key, beside the link");

    let out = stores
        .command()
        .args(["shred", "--yes", "--db"])
        .arg(&link)
        .output()
        .expect("brain runs");

    assert!(out.status.success(), "{}", said(&out));
    assert_eq!(count(&named, "audit_events"), 2);
    assert!(chain_holds(&named));
}

#[test]
fn kb_build_writes_the_published_articles_of_a_migrated_store() {
    let stores = Stores::new();
    let named = stores.named();
    let before = stores.default_folder();
    Connection::open(&named)
        .expect("open")
        .execute(
            "INSERT INTO knowledge(content, title, source, content_hash, domain, kcs_state, public_slug)
             VALUES ('Hold the reset button.', 'Reset the meter', 'pin', 'pin-hash', 'support',
                     'published', 'reset-the-meter')",
            [],
        )
        .expect("publish an article");
    let site = stores.scratch.path().join("site");

    let out = stores
        .command()
        .args(["kb", "build", "--domain", "support", "--out"])
        .arg(&site)
        .arg("--db")
        .arg(&named)
        .output()
        .expect("brain runs");

    assert!(out.status.success(), "{}", said(&out));
    let page = std::fs::read_to_string(site.join("articles/reset-the-meter.html"))
        .expect("the article page");
    assert!(page.contains("Hold the reset button."), "{page}");
    assert!(stores.default_folder() == before);
}

struct OperatorKey(PathBuf);

impl OperatorKey {
    fn plant(stores: &Stores) -> Self {
        let key = Self(stores.scratch.path().join("ump"));
        write_private(&key.current(), &[7u8; 32]);
        key
    }

    fn current(&self) -> PathBuf {
        self.0.join(brain_server::handlers::ump::OPERATOR_KEY_FILE)
    }

    fn previous(&self) -> PathBuf {
        self.0
            .join(brain_server::handlers::ump::OPERATOR_KEY_PREV_FILE)
    }

    fn rotate(&self, stores: &Stores, stray: &[&str]) -> Output {
        stores
            .command()
            .env("BRAIN_UMP_KEY_DIR", &self.0)
            .args(["key", "rotate"])
            .args(stray)
            .arg("--db")
            .arg(stores.named())
            .output()
            .expect("brain runs")
    }
}

#[test]
fn key_rotate_works_as_documented() {
    let stores = Stores::new();
    let named = stores.named();
    let before = stores.default_folder();
    let key = OperatorKey::plant(&stores);

    let out = key.rotate(&stores, &[]);

    assert!(out.status.success(), "{}", said(&out));
    assert_eq!(std::fs::read(key.previous()).expect("previous"), [7u8; 32]);
    let current = std::fs::read(key.current()).expect("current");
    assert_eq!(current.len(), 32);
    assert_ne!(current, [7u8; 32]);
    let mode = key.current().metadata().expect("mode").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(count(&named, "audit_events"), 2);
    assert!(chain_holds(&named));
    assert!(stores.default_folder() == before);
}

#[test]
fn key_rotate_refuses_a_stray_word_and_moves_no_key() {
    let stores = Stores::new();
    let key = OperatorKey::plant(&stores);
    for stray in [["rotate"], ["now"]] {
        let out = key.rotate(&stores, &stray);
        assert_eq!(out.status.code(), Some(2), "{stray:?}: {}", said(&out));
        assert!(
            said(&out).contains("usage: brain key rotate [--db PATH]"),
            "{stray:?}: {}",
            said(&out)
        );
        assert_eq!(std::fs::read(key.current()).expect("current"), [7u8; 32]);
        assert!(!key.previous().exists(), "{stray:?}");
    }
    assert_eq!(count(&stores.named(), "audit_events"), 1);
}

fn assert_nothing_rotated(stores: &Stores, key: &OperatorKey) {
    assert_eq!(std::fs::read(key.current()).expect("current"), [7u8; 32]);
    assert!(!key.previous().exists());
    let named = stores.named();
    assert_eq!(count(&named, "audit_events"), 1);
    assert_eq!(
        count(&named, "schema_meta WHERE key = 'operator_key_generation'"),
        0
    );
    assert!(chain_holds(&named));
}

fn refuse_the_rotation(refusal: &str) {
    let stores = Stores::new();
    let key = OperatorKey::plant(&stores);
    Connection::open(stores.named())
        .expect("open")
        .execute_batch(refusal)
        .expect("plant the refusal");
    let out = key.rotate(&stores, &[]);
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert_nothing_rotated(&stores, &key);
}

#[test]
fn a_key_rotation_that_cannot_be_audited_moves_no_key() {
    refuse_the_rotation(
        "CREATE TRIGGER refuse_audit BEFORE INSERT ON audit_events
         BEGIN SELECT RAISE(ABORT, 'refused by the pin'); END;",
    );
}

#[test]
fn a_key_rotation_that_cannot_commit_puts_the_old_key_back() {
    refuse_the_rotation(
        "CREATE TABLE owed(id INTEGER REFERENCES knowledge(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER refuse_commit AFTER INSERT ON audit_events
         BEGIN INSERT INTO owed VALUES (-1); END;",
    );
}

#[test]
fn a_key_rotation_that_cannot_move_the_key_records_nothing() {
    let stores = Stores::new();
    let key = OperatorKey::plant(&stores);
    let mode = |bits| {
        std::fs::set_permissions(&key.0, std::fs::Permissions::from_mode(bits)).expect("chmod")
    };
    mode(0o500);
    let out = key.rotate(&stores, &[]);
    mode(0o700);
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert_nothing_rotated(&stores, &key);
}

#[test]
fn a_key_rotation_without_a_store_moves_the_key_and_says_what_it_skipped() {
    let stores = Stores::new();
    let key = OperatorKey::plant(&stores);
    std::fs::remove_file(stores.named()).expect("take the store away");
    let out = key.rotate(&stores, &[]);
    assert!(out.status.success(), "{}", said(&out));
    assert!(
        said(&out).contains("generation/audit bookkeeping skipped"),
        "{}",
        said(&out)
    );
    assert_eq!(std::fs::read(key.previous()).expect("previous"), [7u8; 32]);
    assert_ne!(std::fs::read(key.current()).expect("current"), [7u8; 32]);
    assert!(!stores.named().exists());
}

#[test]
fn brain_key_alone_names_every_subcommand() {
    let stores = Stores::new();
    let out = stores.brain(&["key"]);
    assert!(
        said(&out).contains("generate|list|prune|rotate"),
        "{}",
        said(&out)
    );
}

#[test]
fn an_answer_is_bound_with_the_served_stores_key() {
    let stores = Stores::new();
    write_private(
        &stores.default_store().with_file_name(KEY_FILE),
        KEY.as_bytes(),
    );
    let before = stores.default_folder();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    let served = std::thread::spawn(move || {
        [
            r#"{"state_json":"{\"pending_question\":\"which site?\"}"}"#,
            r#"{"ok":true,"revision":2}"#,
        ]
        .map(|reply| {
            let (stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream);
            let mut length = 0;
            let mut line = String::new();
            while reader.read_line(&mut line).expect("header") > 2 {
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().expect("length");
                }
                line.clear();
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).expect("body");
            write!(
                reader.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .expect("reply");
            String::from_utf8(body).expect("utf8")
        })
    });

    let out = stores
        .command()
        .env("BRAIN_URL", url)
        .args(["workflow", "answer", "7", "the north one"])
        .output()
        .expect("brain runs");

    assert!(out.status.success(), "{}", said(&out));
    let [_, posted] = served.join().expect("served");
    let posted: serde_json::Value = serde_json::from_str(&posted).expect("json");
    assert_eq!(posted["question_digest"], audit::hash("which site?"));
    assert!(stores.default_folder() == before);
}

#[test]
fn tests_run_the_cli_only_through_the_helper_that_names_a_store() {
    let needle = ["CARGO_BIN_EXE_", "brain\""].concat();
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut folders = vec![tests.clone()];
    let mut found = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).expect("list") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e == "rs")
                && std::fs::read_to_string(&path)
                    .expect("read")
                    .contains(&needle)
            {
                found.push(path.strip_prefix(&tests).expect("inside").to_path_buf());
            }
        }
    }
    assert_eq!(found, [PathBuf::from("common/brain_cli.rs")]);
}
