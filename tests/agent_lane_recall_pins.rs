//! The agent lane's recall was empty on an upgraded store (2026-12-14).
//!
//! The shipped `agent` preset reads the shared pool (`owner_filter: "all"` +
//! the `shared_pool` capability). The roles migration seeded presets with
//! `INSERT OR IGNORE`, so a store first migrated before a preset changed kept
//! the OLD grant forever. On the served store the `agent` row was the
//! 2026-10-07 grant (`can: ["read","write","reject"]`, no `shared_pool`):
//! `effective_filter` narrowed it to `owner IN ('agent@loopback')`, no row
//! carries that owner (agent writes are proposals; approval stamps the
//! approver), and every agent-token client had write-only memory. The same
//! row still held `reject`, which the shipped preset had removed.
//!
//! These pins drive the REAL migration and the REAL record gate:
//! a stored preset whose grant equals one an earlier release shipped is moved
//! to the current grant on the next boot, audited; a grant no release ever
//! shipped is an operator edit and is left exactly as stored.

use brain_server::auth::Principal;
use brain_server::pool::SqliteConnectionManager;

/// The `agent` row as it sat in the served store on 2026-12-14: the grant
/// shipped at `1d8849ac` (2026-10-07) with a hand-edited description.
const STALE_AGENT: &str = r#"{"name":"agent","description":"Front-line worker: reads and writes across the shared memory pool (no Admin, no approve), the gateway speaker","scopes":["private","domain","team"],"owner_filter":"all","can":["read","write","reject"],"panels_default":["overview","ingest","recall","health"],"panels_hidden":["audit","subjects"],"tools_allowed":["ump.recall","ump.get","ump.feedback"]}"#;

/// A grant no release ever shipped for `agent`: an operator's deliberate
/// own-rows-only narrowing.
const OPERATOR_EDITED_AGENT: &str = r#"{"name":"agent","description":"ours","scopes":["private"],"owner_filter":"self","can":["read"],"tools_allowed":["ump.recall"]}"#;

fn migrated_pool() -> (tempfile::NamedTempFile, brain_server::Pool) {
    brain_server::register_sqlite_vec::register_sqlite_vec();
    let tmp = tempfile::NamedTempFile::new().expect("temp file");
    let mgr = SqliteConnectionManager::file(tmp.path());
    let pool: brain_server::Pool = r2d2::Pool::builder().max_size(2).build(mgr).expect("pool");
    remigrate(&pool);
    (tmp, pool)
}

/// A boot of the next release over the same store.
fn remigrate(pool: &brain_server::Pool) {
    brain_server::migration::run_migration(
        &mut pool.get().unwrap(),
        brain_server::config::DB_MMAP_SIZE_MIB,
    )
    .expect("migration");
}

fn set_stored(pool: &brain_server::Pool, name: &str, json: &str) {
    pool.get()
        .unwrap()
        .execute(
            "UPDATE roles SET json = ?2 WHERE name = ?1",
            rusqlite::params![name, json],
        )
        .unwrap();
}

fn stored(pool: &brain_server::Pool, name: &str) -> String {
    pool.get()
        .unwrap()
        .query_row("SELECT json FROM roles WHERE name = ?1", [name], |r| {
            r.get(0)
        })
        .unwrap()
}

fn reconcile_audits(pool: &brain_server::Pool) -> i64 {
    pool.get()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM audit_events WHERE kind = 'reconcile' AND actor = ?1",
            [brain_server::role::PRESET_RECONCILE_ACTOR],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn the_agent_lane_reads_the_shared_pool_after_an_upgrade_boot() {
    let (_tmp, pool) = migrated_pool();
    set_stored(&pool, "agent", STALE_AGENT);

    // Before the next boot the stale grant narrows the agent to its own
    // subject: the empty recall measured on the live kernel.
    let agent = Some(Principal::agent_loopback());
    let before = brain_server::handlers::gate::record_read_gate(&agent, &pool);
    assert_eq!(
        before.owner_in.as_deref(),
        Some(&["agent@loopback".to_string()][..]),
        "the stale grant is the bug's shape"
    );

    remigrate(&pool);

    let gate = brain_server::handlers::gate::record_read_gate(&agent, &pool);
    assert_eq!(
        gate.owner_in, None,
        "the agent preset's shared-pool read reaches an upgraded store"
    );
    assert!(
        gate.admits(&None, &Some("private".to_string())),
        "an unowned (legacy operator) private row is readable"
    );
    assert!(
        gate.admits(&Some("loopback".to_string()), &Some("private".to_string())),
        "an operator-stamped private row is readable"
    );
    let conn = pool.get().unwrap();
    let role = brain_server::role::load(&conn, "agent").unwrap().unwrap();
    assert!(
        !role.can("reject"),
        "the stale grant's `reject` leaves with it: the queue is not the agent's to prune"
    );
    assert!(!role.can("approve") && !role.can("admin"));
}

#[test]
fn an_upgrade_is_audited_once_and_the_next_boot_is_a_no_op() {
    let (_tmp, pool) = migrated_pool();
    let fresh = reconcile_audits(&pool);
    assert_eq!(
        fresh, 0,
        "a fresh store seeds the current grants: nothing to reconcile"
    );

    set_stored(&pool, "agent", STALE_AGENT);
    remigrate(&pool);
    assert_eq!(
        reconcile_audits(&pool),
        1,
        "one audited reconcile for one stale preset"
    );

    remigrate(&pool);
    assert_eq!(reconcile_audits(&pool), 1, "reconcile is idempotent");
}

#[test]
fn an_operator_edited_preset_survives_the_upgrade_boot() {
    let (_tmp, pool) = migrated_pool();
    set_stored(&pool, "agent", OPERATOR_EDITED_AGENT);
    remigrate(&pool);
    assert_eq!(
        stored(&pool, "agent"),
        OPERATOR_EDITED_AGENT,
        "a grant no release shipped is the operator's: byte-identical after boot"
    );
    assert_eq!(reconcile_audits(&pool), 0);
}

#[test]
fn a_description_only_edit_of_the_current_grant_is_kept() {
    let (_tmp, pool) = migrated_pool();
    let current = brain_server::role::PRESETS_RAW
        .iter()
        .find(|(n, _)| *n == "agent")
        .unwrap()
        .1;
    let relabelled = current.replace("the gateway's standing identity", "our gateway");
    assert_ne!(relabelled, current);
    set_stored(&pool, "agent", &relabelled);
    remigrate(&pool);
    assert_eq!(stored(&pool, "agent"), relabelled, "a label is not a grant");
    assert_eq!(reconcile_audits(&pool), 0);
}
