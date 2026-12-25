//! G-3 — the rules door's pins (C1's `the_rules_insert_door_is_missing`).
//!
//! The library law (natural-key revisions, audit-per-insert, the C1 fixture
//! rows as fixtures) lives in `src/service/rules.rs`. This file holds the
//! pin that lesson `daebe7fe` paid for: **a pin that constructs its own
//! input cannot see the door.** The verb's own documented flags must PARSE
//! through the real binary — `VALUE_FLAGS` is a closed vocabulary, and a
//! library round-trip never reads it.

#[path = "common/brain_cli.rs"]
mod brain_cli;

fn run(db: &std::path::Path, args: &[&str]) -> (i32, String, String) {
    let out = brain_cli::brain(db)
        .args(args)
        .arg("--db")
        .arg(db)
        .output()
        .expect("the brain binary runs");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn migrated_db(dir: &std::path::Path) -> std::path::PathBuf {
    brain_server::register_sqlite_vec::register_sqlite_vec();
    let db = dir.join("rules-pin.db");
    let mut conn = rusqlite::Connection::open(&db).expect("open fixture db");
    brain_server::migration::run_migration(&mut conn, 512).expect("migrate fixture db");
    db
}

/// C1's fixture rows, verbatim in data (plans repo
/// `c1-support-fixture/sql/rules-support.sql`) — the register sentence
/// honored: they are the door's first regression fixtures, landed through
/// the DOOR (the real binary), not by the direct SQL C1 had to settle for.
const C1_ROWS: [&str; 3] = ["ticket_retention", "breach_posture", "dsar_clock"];

fn insert_args(rule_key: &str, revision: &str) -> Vec<String> {
    vec![
        "rules".into(),
        "insert".into(),
        "--jurisdiction".into(),
        "ph".into(),
        "--subject".into(),
        "support-tickets".into(),
        "--rule-key".into(),
        rule_key.into(),
        "--body".into(),
        format!("the {rule_key} rule body (fixture data, see rules-support.sql)"),
        "--source-ref".into(),
        "c1-support-fixture/packs/support-escalation-pack.json".into(),
        "--revision".into(),
        revision.into(),
    ]
}

#[test]
fn the_c1_fixture_rows_land_through_the_real_binary_and_the_replay_refuses() {
    let dir = std::env::temp_dir().join(format!("brain-rules-door-{}", std::process::id()));
    // pid reuse across runs is real (measured 2026-11-08: a reused pid found
    // a stale db and the fixture replay refused it); the dir is THIS run's.
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let db = migrated_db(&dir);

    for key in C1_ROWS {
        let args = insert_args(key, "1");
        let argrefs: Vec<&str> = args.iter().map(String::as_str).collect();
        let (code, stdout, stderr) = run(&db, &argrefs);
        assert_eq!(code, 0, "the fixture row {key} lands: {stderr}");
        assert!(stdout.contains("landed as row"), "{stdout}");
    }

    // the door's list carries all three
    let (code, stdout, _stderr) = run(&db, &["rules", "list"]);
    assert_eq!(code, 0);
    for key in C1_ROWS {
        assert!(stdout.contains(key), "the list shows {key}: {stdout}");
    }

    // a replay of the same revision REFUSES — the C1 fixture's idempotency
    // law, enforced by the door instead of the operator's WHERE NOT EXISTS
    let args = insert_args("ticket_retention", "1");
    let argrefs: Vec<&str> = args.iter().map(String::as_str).collect();
    let (code, _stdout, stderr) = run(&db, &argrefs);
    assert_eq!(code, 1, "a replay is a runtime refusal, not a usage error");
    assert!(
        stderr.contains("already present at revision 1"),
        "the refusal names the law: {stderr}"
    );

    // and the three acts are on the chain, kind-attributable
    let conn = rusqlite::Connection::open(&db).unwrap();
    let audited: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE kind='rules'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(audited, 3, "one audit row per insert act");
}

#[test]
fn a_rule_whose_audit_row_cannot_land_is_not_written() {
    let dir = tempfile::TempDir::new().expect("temp dir");
    let db = migrated_db(dir.path());
    let insert = |rule_key: &str, revision: &str| {
        let args = insert_args(rule_key, revision);
        run(&db, &args.iter().map(String::as_str).collect::<Vec<_>>())
    };
    let (code, _, stderr) = insert("ticket_retention", "1");
    assert_eq!(code, 0, "{stderr}");
    let conn = rusqlite::Connection::open(&db).expect("open");
    conn.execute_batch(
        "CREATE TRIGGER refuse_rules_audit BEFORE INSERT ON audit_events
         WHEN NEW.kind = 'rules' BEGIN SELECT RAISE(ABORT, 'refused by the pin'); END;",
    )
    .expect("trigger");

    for (rule_key, revision) in [("ticket_retention", "2"), ("breach_posture", "1")] {
        let (code, stdout, stderr) = insert(rule_key, revision);
        assert_eq!(code, 1, "{rule_key} r{revision}: {stdout}{stderr}");
        assert!(stderr.contains("not audited"), "{stderr}");
    }

    let rules: Vec<(String, i64)> = conn
        .prepare("SELECT rule_key, revision FROM rules ORDER BY id")
        .expect("prepare")
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    assert_eq!(rules, [("ticket_retention".to_string(), 1)]);
}

#[test]
fn a_missing_documented_flag_is_a_usage_error_naming_the_vocabulary() {
    // the daebe7fe lesson, held as a pin: if `--subject` ever leaves the
    // VALUE_FLAGS vocabulary again, THIS is the red that names it — the
    // binary's own refusal, not a library call that never parses.
    let dir = std::env::temp_dir().join(format!("brain-rules-vocab-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let db = migrated_db(&dir);

    let out = brain_cli::brain(&db)
        .args(["rules", "insert", "--jurisdiction", "ph"])
        .arg("--db")
        .arg(&db)
        .output()
        .expect("the brain binary runs");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "missing required flags are usage errors"
    );
    assert!(stderr.contains("--subject is required"), "{stderr}");
}
