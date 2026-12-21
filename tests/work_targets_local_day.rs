use brain_server::pool::SqliteConnectionManager;
use brain_server::service::chat_sessions::OwnerScope;
use brain_server::service::work_entries::{self, EntryDraft};
use brain_server::service::work_targets::{self, TargetDraft};

fn instant(rfc3339: &str) -> i64 {
    rfc3339
        .parse::<jiff::Timestamp>()
        .expect("instant")
        .as_second()
}

fn file(conn: &mut rusqlite::Connection, scope: &OwnerScope, day: &str, at: i64) {
    work_entries::insert_entry(
        conn,
        scope,
        "alice",
        &EntryDraft {
            day,
            kind: "ticket",
            text: "the work itself",
            client: "acme",
            ref_: "INC-4821",
            minutes: Some(30),
            link: None,
        },
        at,
    )
    .expect("entry files");
}

#[test]
fn a_count_target_opens_on_the_local_day_it_was_set() {
    unsafe { std::env::set_var("TZ", "Asia/Manila") };
    let dir = tempfile::TempDir::new().expect("temp dir");
    brain_server::register_sqlite_vec::register_sqlite_vec();
    let mgr = SqliteConnectionManager::file(dir.path().join("brain.db"));
    let pool: brain_server::Pool = r2d2::Pool::builder().max_size(1).build(mgr).expect("pool");
    let mut conn = pool.get().expect("conn");
    brain_server::migration::run_migration(&mut conn, brain_server::config::DB_MMAP_SIZE_MIB)
        .expect("migration");
    let scope = OwnerScope::narrowed(vec!["alice".to_owned()]);

    file(
        &mut conn,
        &scope,
        "2026-12-20",
        instant("2026-12-20T09:00:00Z"),
    );
    work_targets::create_target(
        &mut conn,
        &scope,
        "alice",
        &TargetDraft {
            kind: "count",
            label: "Handle 20 tickets",
            due_day: "2026-12-24",
            count_target: Some(20),
            entry_kind: "ticket",
            entry_client: "acme",
        },
        instant("2026-12-20T23:30:00Z"),
    )
    .expect("target sets");
    file(
        &mut conn,
        &scope,
        "2026-12-21",
        instant("2026-12-20T23:40:00Z"),
    );

    let targets = work_targets::list_targets(&conn, &scope, Some("2026-12-21"), Some("open"))
        .expect("targets list");
    assert_eq!(targets.len(), 1, "one open target");
    assert_eq!(
        targets[0].1.current, 1,
        "a target set at 07:30 on 2026-12-21 in Manila counts that day's entry, not the one filed on 2026-12-20"
    );
}
