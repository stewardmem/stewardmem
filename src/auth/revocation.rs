//! Token revocation + refresh-chain reuse detection.
//!
//! Two tables, one cognitive model:
//!   - `revoked_tokens` — the `(jti, iss)` denylist. Logout adds a row here;
//!     every authenticated request checks it.
//!   - `refresh_chains` — the family tracker. Each refresh-token family has
//!     a chain id; the current (most-recently-issued) token is the only one
//!     that may legitimately be presented to `/auth/refresh`. Presenting an
//!     older one is reuse → revoke the whole family (OWASP pattern).
//!
//! Schema is created by `migration::run_migration` (additive — only adds
//! tables that don't exist). Lookups are SQL, parameterized (no injection
//! surface). Every check hits SQL (one indexed `EXISTS`): there is no
//! negative cache, so a revoke is visible on the very next request on every
//! process sharing the database — no eventual-consistency window by design.
//!
//! ponytail ceiling: cross-HOST revocation still needs a shared backing
//! store. Distributed revocation (Redis pub/sub, PostgreSQL LISTEN/NOTIFY)
//! is the v2.1 upgrade path.

use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};

use crate::audit::{AuditKind, AuditStatus, AuditWriteError, DEFAULT_TENANT};

/// Purge cadence for `revoked_tokens` rows past their `exp`. Runs every 5 min
/// from a background task in main.rs. Keeps the table bounded by active
/// token lifetime, not by total tokens ever issued.
pub const PURGE_INTERVAL_SECS: u64 = 300;

/// Revocation-check handle. Stateless: every `is_revoked` call runs one
/// indexed SQL `EXISTS` (no cache, no staleness window). Kept as a struct
/// so call sites and tests keep a stable handle.
#[derive(Default)]
pub struct RevocationCache;

impl RevocationCache {
    pub fn new() -> Self {
        Self
    }

    /// Is `(jti, iss)` revoked? One indexed SQL lookup, every call.
    pub fn is_revoked(
        &self,
        conn: &Connection,
        jti: &str,
        iss: &str,
    ) -> Result<bool, rusqlite::Error> {
        // Single path: SQL lookup. Parameterized — jti/iss come from a verified
        // JWT but we treat them as untrusted at the storage layer too. Use
        // `SELECT EXISTS(...)` so a missing row is a clean `false` (not an
        // error) — `query_row` with `LIMIT 1` returns QueryReturnedNoRows
        // which we'd have to map; EXISTS always returns exactly one row.
        let revoked: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM revoked_tokens WHERE jti = ?1 AND iss = ?2)",
            rusqlite::params![jti, iss],
            |r| r.get(0),
        )?;
        Ok(revoked)
    }
}

/// Revoke a single access token by `(jti, iss)`. Idempotent: revoking an
/// already-revoked token is a no-op (PK conflict → ignore). `expires_at` is
/// the token's `exp` claim — we keep the row until then so the purge job
/// can drop it once it's meaningless (the token would be expired anyway).
pub fn revoke(
    conn: &Connection,
    jti: &str,
    iss: &str,
    sub: Option<&str>,
    expires_at: u64,
    revoked_by: Option<&str>,
    reason: &str,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT OR IGNORE INTO revoked_tokens
            (jti, iss, sub, expires_at, revoked_at, revoked_by, reason)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        rusqlite::params![
            jti,
            iss,
            sub,
            expires_at as i64,
            now_unix() as i64,
            revoked_by,
            reason,
        ],
    )?;
    Ok(())
}

/// Delete every revoked row past its `exp`, and every refresh family whose
/// newest token is past the longest life a token can have. Safe to run any
/// time: both name only tokens that would be rejected anyway. Returns the
/// number of rows purged.
pub fn purge_expired(conn: &Connection) -> Result<usize, rusqlite::Error> {
    let now = now_unix() as i64;
    let tokens = conn.execute("DELETE FROM revoked_tokens WHERE expires_at < ?1", [now])?;
    // Each rotation adds a row, so a live family always has a fresh one. The
    // hour covers clock leeway.
    let oldest_live = now - super::jwt::MAX_TOKEN_LIFETIME_SECS as i64 - 3600;
    let families = conn.execute(
        "DELETE FROM refresh_chains WHERE first_seen < ?1",
        [oldest_live],
    )?;
    Ok(tokens + families)
}

/// End one token because somebody asked: its denylist row, the refresh family
/// it ever headed, and the audit row that names who asked. All of it lands or
/// none of it does.
///
/// The family goes too because the caller names a jti from a log, and by then
/// the holder may have rotated past it: the successor is the live token.
pub fn revoke_on_request(
    conn: &Connection,
    jti: &str,
    iss: &str,
    sub: Option<&str>,
    expires_at: u64,
    actor: &str,
    reason: &str,
) -> Result<(), RefreshError> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    revoke(&tx, jti, iss, sub, expires_at, Some(actor), reason)?;
    let family: Option<String> = tx
        .query_row(
            "SELECT chain_id FROM refresh_chains
             WHERE current_jti = ?1 AND iss = ?2 ORDER BY id DESC LIMIT 1",
            rusqlite::params![jti, iss],
            |r| r.get(0),
        )
        .optional()?;
    let detail = match &family {
        Some(chain) => {
            revoke_chain(&tx, chain, iss, Some(actor), reason)?;
            "token_revoked_with_family"
        }
        None => "token_revoked",
    };
    record_auth(&tx, actor, jti, AuditStatus::Ok, detail)?;
    tx.commit()?;
    Ok(())
}

fn record_auth(
    tx: &Connection,
    actor: &str,
    target: &str,
    status: AuditStatus,
    detail: &str,
) -> Result<(), AuditWriteError> {
    crate::audit::record_tenant_checked(
        tx,
        AuditKind::Auth,
        actor,
        target,
        status,
        detail,
        DEFAULT_TENANT,
    )
    .map(|_| ())
}

/// Revoke every token in a refresh chain (the OWASP refresh-reuse pattern).
/// Used when `/auth/refresh` detects reuse: the entire family is burned and
/// the legitimate user must re-authenticate. Returns the chain id burned.
///
/// Implementation note: the `refresh_chains` table tracks only `current_jti`
/// (the latest token). Prior tokens in the chain were already revoked by
/// `rotate_chain` at each rotation step. So burning the chain = revoke the
/// current jti + mark the chain burned so any future presentation is rejected.
pub fn revoke_chain(
    conn: &Connection,
    chain_id: &str,
    iss: &str,
    revoked_by: Option<&str>,
    reason: &str,
) -> Result<usize, rusqlite::Error> {
    let now = now_unix() as i64;
    // Far-future exp so the revoke row survives until the chain is fully dead.
    let far_future = now + 10 * 365 * 24 * 3600;
    // Revoke the current jti (the only live token in the chain).
    let n = conn.execute(
        "INSERT OR IGNORE INTO revoked_tokens (jti, iss, sub, expires_at, revoked_at, revoked_by, reason)
         SELECT current_jti, iss, NULL, ?3, ?4, ?5, ?6 FROM refresh_chains
         WHERE chain_id = ?1 AND iss = ?2 AND state = 'active'
         ORDER BY id DESC LIMIT 1",
        rusqlite::params![chain_id, iss, far_future, now, revoked_by, reason],
    )?;
    // Mark the chain as burned so `/auth/refresh` rejects any future presentation.
    conn.execute(
        "UPDATE refresh_chains SET state = 'burned', burned_at = ?3
         WHERE chain_id = ?1 AND iss = ?2",
        rusqlite::params![chain_id, iss, now],
    )?;
    Ok(n)
}

/// Record a refresh-token presentation: track which jti is "current" for the
/// family. If `current != presented`, that's reuse → caller revokes the chain.
/// Returns `Ok(())` if this is the current token, `Err(ReuseDetected)` if not.
pub fn record_refresh_use(
    conn: &Connection,
    chain_id: &str,
    iss: &str,
    presented_jti: &str,
) -> Result<(), RefreshError> {
    // Load the chain state.
    let row: Option<(String, String, i64)> = conn
        .query_row(
            "SELECT chain_id, current_jti, burned_at FROM refresh_chains
             WHERE chain_id = ?1 AND iss = ?2
             ORDER BY id DESC LIMIT 1",
            rusqlite::params![chain_id, iss],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                ))
            },
        )
        .optional()?;
    match row {
        None => {
            // No prior chain record — first use. Insert.
            conn.execute(
                "INSERT INTO refresh_chains (chain_id, iss, current_jti, state, first_seen)
                 VALUES (?1, ?2, ?3, 'active', ?4)",
                rusqlite::params![chain_id, iss, presented_jti, now_unix() as i64],
            )?;
            Ok(())
        }
        Some((_, current_jti, burned_at)) => {
            if burned_at > 0 {
                // Chain already burned — any presentation is reuse.
                return Err(RefreshError::ChainBurned);
            }
            if current_jti == presented_jti {
                // Current token — legitimate use.
                Ok(())
            } else {
                // Stale token presented — reuse detected. Caller must revoke.
                Err(RefreshError::ReuseDetected)
            }
        }
    }
}

/// Rotate the chain's current jti to a new refresh token. Called after a
/// successful `/auth/refresh` — the old refresh token is revoked and the new
/// one becomes "current".
pub fn rotate_chain(
    conn: &Connection,
    chain_id: &str,
    iss: &str,
    new_jti: &str,
    old_jti: &str,
    old_expires_at: u64,
) -> Result<(), rusqlite::Error> {
    // Revoke the old refresh token.
    revoke(
        conn,
        old_jti,
        iss,
        None,
        old_expires_at,
        Some("rotation"),
        "rotation",
    )?;
    // Update the chain's current pointer. We also insert a fresh row so the
    // history is auditable (append-only; the latest row wins per the query
    // above's ORDER BY id DESC).
    conn.execute(
        "INSERT INTO refresh_chains (chain_id, iss, current_jti, state, first_seen)
         VALUES (?1, ?2, ?3, 'active', ?4)",
        rusqlite::params![chain_id, iss, new_jti, now_unix() as i64],
    )?;
    Ok(())
}

/// Check + rotate atomically under `BEGIN IMMEDIATE`. The 2026-08-04 audit
/// found that `record_refresh_use` + `rotate_chain` as two
/// separate steps had a check-then-act race: two concurrent presentations of
/// the SAME refresh token could both read `current_jti == presented`, both
/// pass, and both mint — silently defeating reuse detection for that token.
/// `BEGIN IMMEDIATE` takes the write lock up front, so presentations
/// serialize: the first rotates the chain, the second reads the NEW
/// `current_jti` and is detected as reuse (chain burned, exactly once).
///
/// `ReuseDetected` is returned only after the burn and its audit row have
/// committed. A burn that could not be written is `BurnFailed`: the family is
/// still alive, so the caller must not say otherwise, and the retry burns it.
/// Every other error leaves no partial state; the guard rolls back on drop.
pub fn record_and_rotate(
    conn: &Connection,
    chain_id: &str,
    iss: &str,
    new_jti: &str,
    presented_jti: &str,
    old_expires_at: u64,
) -> Result<(), RefreshError> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    match record_refresh_use(&tx, chain_id, iss, presented_jti) {
        Ok(()) => {
            // Rotation denylists the token it retires, so this is somebody's
            // revoke. It is asked only here: a retired token has to reach the
            // reuse arm, not stop at the denylist.
            if RevocationCache.is_revoked(&tx, presented_jti, iss)? {
                return Err(RefreshError::Revoked);
            }
            rotate_chain(&tx, chain_id, iss, new_jti, presented_jti, old_expires_at)?;
            tx.commit()?;
            Ok(())
        }
        Err(RefreshError::ReuseDetected) => {
            burn(tx, chain_id, iss).map_err(|e| RefreshError::BurnFailed(e.to_string()))?;
            Err(RefreshError::ReuseDetected)
        }
        Err(e) => Err(e),
    }
}

fn burn(tx: Transaction<'_>, chain_id: &str, iss: &str) -> Result<(), RefreshError> {
    revoke_chain(&tx, chain_id, iss, None, "reuse_detected")?;
    record_auth(
        &tx,
        "refresh",
        chain_id,
        AuditStatus::Denied,
        "refresh_reuse_detected",
    )?;
    tx.commit()?;
    Ok(())
}

#[derive(Debug, PartialEq)]
pub enum RefreshError {
    /// A refresh token from a non-current position in the chain was presented.
    /// The caller MUST revoke the entire chain (OWASP pattern).
    ReuseDetected,
    /// The chain was already burned by a prior reuse detection.
    ChainBurned,
    /// Reuse was seen and the burn did not commit: the family is still live.
    BurnFailed(String),
    /// The presented token is on the denylist.
    Revoked,
    /// The row this act owes could not be written, so the act did not happen.
    Unaudited(AuditWriteError),
    Rusqlite(rusqlite::Error),
}

impl std::fmt::Display for RefreshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ReuseDetected => f.write_str("a retired refresh token was presented"),
            Self::ChainBurned => f.write_str("the refresh family is already burned"),
            Self::BurnFailed(why) => write!(f, "the refresh family was not burned: {why}"),
            Self::Revoked => f.write_str("the refresh token is revoked"),
            Self::Unaudited(e) => write!(f, "{e}"),
            Self::Rusqlite(e) => write!(f, "{e}"),
        }
    }
}

impl From<AuditWriteError> for RefreshError {
    fn from(e: AuditWriteError) -> Self {
        RefreshError::Unaudited(e)
    }
}

impl From<rusqlite::Error> for RefreshError {
    fn from(e: rusqlite::Error) -> Self {
        RefreshError::Rusqlite(e)
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};
    use std::time::Duration;

    fn migrated(mut conn: Connection) -> Connection {
        crate::migration::run_migration(&mut conn, 0).unwrap();
        conn
    }

    fn mem_db() -> Connection {
        crate::register_sqlite_vec::register_sqlite_vec();
        migrated(Connection::open_in_memory().unwrap())
    }

    #[test]
    fn concurrent_refresh_serializes_exactly_one_winner() {
        // The 2026-08-04 audit race regression: without `BEGIN IMMEDIATE` in
        // `record_and_rotate`, two threads presenting the SAME refresh token
        // simultaneously both read "no prior chain" and both win — silently
        // defeating reuse detection. With serialization, the second presenter
        // sees the rotated chain and is caught as reuse; the family is burned.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("race.db");
        crate::register_sqlite_vec::register_sqlite_vec();
        drop(migrated(Connection::open(&path).unwrap()));
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let b = barrier.clone();
            let p = path.clone();
            handles.push(std::thread::spawn(move || {
                b.wait();
                let conn = Connection::open(&p).unwrap();
                conn.busy_timeout(Duration::from_secs(10)).unwrap();
                record_and_rotate(&conn, "chain-race", "iss", "rt-new", "rt-presented", 9999)
            }));
        }
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let wins = results.iter().filter(|r| r.is_ok()).count();
        assert_eq!(
            wins, 1,
            "exactly one concurrent refresh presentation must win: {results:?}"
        );
        // The reuse detection burned the family: no token in the chain is
        // usable afterward (winner's rotation happened, then the burn).
        let conn = Connection::open(&path).unwrap();
        let err =
            record_and_rotate(&conn, "chain-race", "iss", "rt-new2", "rt-new", 9999).unwrap_err();
        assert!(
            matches!(err, RefreshError::ReuseDetected | RefreshError::ChainBurned),
            "post-race family must be dead, got {err:?}"
        );
    }

    #[test]
    fn revoke_then_lookup_finds_it() {
        let conn = mem_db();
        let cache = RevocationCache::new();
        assert!(!cache.is_revoked(&conn, "jti-1", "iss").unwrap());
        revoke(&conn, "jti-1", "iss", Some("user"), 9999, None, "logout").unwrap();
        assert!(cache.is_revoked(&conn, "jti-1", "iss").unwrap());
    }

    #[test]
    fn revoke_visible_immediately_no_cache_window() {
        // No negative cache: a revoke behind a prior lookup is visible on
        // the very next check — no invalidate call, no TTL window.
        let conn = mem_db();
        let cache = RevocationCache::new();
        assert!(!cache.is_revoked(&conn, "jti-2", "iss").unwrap());
        revoke(&conn, "jti-2", "iss", None, 9999, None, "test").unwrap();
        assert!(cache.is_revoked(&conn, "jti-2", "iss").unwrap());
    }

    /// A3 singularity pin: `RevocationCache` is a fieldless unit struct —
    /// it CANNOT hold a cache, so no future edit can smuggle a TTL/
    /// staleness window into the revocation decision without changing this
    /// type (and this test). Ground truth behind the pin: `is_revoked`
    /// runs one indexed SQL `EXISTS` per call (fail-closed on store error
    /// at the middleware); the only TTLs anywhere near auth are NOT auth
    /// decisions — the HTTP/MCP rate-limit windows (60s, `http_limit.rs` +
    /// `mcp.rs` `McpLimiter`), the MCP SEP-2549 discovery/tools-list cache
    /// HINTS (`DISCOVER_TTL_MS`/`TOOLS_TTL_MS`, client-side only), and the
    /// v1.1 opaque-token rotation poll (5s, `config::TOKEN_ROTATION_POLL_SECS`).
    /// There is no 60s revocation cache; JWT revocation staleness is zero.
    #[test]
    fn revocation_cache_is_stateless_unit_struct() {
        assert_eq!(
            std::mem::size_of::<RevocationCache>(),
            0,
            "RevocationCache must stay fieldless: any field is a future cache/staleness window"
        );
    }

    #[test]
    fn revoke_is_idempotent() {
        let conn = mem_db();
        revoke(&conn, "jti-3", "iss", None, 9999, None, "first").unwrap();
        // Second revoke must not error (INSERT OR IGNORE).
        revoke(&conn, "jti-3", "iss", None, 9999, None, "second").unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM revoked_tokens WHERE jti = 'jti-3'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "idempotent revoke must not duplicate rows");
    }

    #[test]
    fn purge_drops_only_expired_rows() {
        let conn = mem_db();
        let now = now_unix() as i64;
        // One expired, one live.
        conn.execute(
            "INSERT INTO revoked_tokens (jti, iss, expires_at) VALUES ('old', 'iss', ?1)",
            [now - 100],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO revoked_tokens (jti, iss, expires_at) VALUES ('live', 'iss', ?1)",
            [now + 3600],
        )
        .unwrap();
        let purged = purge_expired(&conn).unwrap();
        assert_eq!(purged, 1);
        let remaining: i64 = conn
            .query_row("SELECT COUNT(*) FROM revoked_tokens", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, 1);
    }

    #[test]
    fn refresh_reuse_detected_when_stale_presented() {
        let conn = mem_db();
        // First use establishes the chain.
        record_refresh_use(&conn, "chain-1", "iss", "rt-old").unwrap();
        // Rotation: new token becomes current.
        rotate_chain(&conn, "chain-1", "iss", "rt-new", "rt-old", 9999).unwrap();
        // Presenting the old token again = reuse.
        let err = record_refresh_use(&conn, "chain-1", "iss", "rt-old").unwrap_err();
        assert_eq!(err, RefreshError::ReuseDetected);
    }

    #[test]
    fn refresh_chain_revoke_burns_everything() {
        let conn = mem_db();
        record_refresh_use(&conn, "chain-2", "iss", "rt-a").unwrap();
        rotate_chain(&conn, "chain-2", "iss", "rt-b", "rt-a", 9999).unwrap();
        rotate_chain(&conn, "chain-2", "iss", "rt-c", "rt-b", 9999).unwrap();
        let n = revoke_chain(&conn, "chain-2", "iss", None, "reuse").unwrap();
        // Burns the current jti (rt-c) and marks the chain. Prior tokens
        // (rt-a, rt-b) were already revoked by rotate_chain at each step.
        assert_eq!(
            n, 1,
            "the current jti is revoked; prior tokens were revoked on rotation"
        );
        // Chain is now burned.
        let err = record_refresh_use(&conn, "chain-2", "iss", "rt-c").unwrap_err();
        assert_eq!(err, RefreshError::ChainBurned);
    }

    /// The two ways a burn is lost: the statement fails, or its COMMIT does.
    const LOST_BURNS: [&str; 2] = [
        "CREATE TRIGGER no_burn BEFORE UPDATE ON refresh_chains
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        "PRAGMA foreign_keys = ON;
         CREATE TABLE anchor(id INTEGER PRIMARY KEY);
         CREATE TABLE debt(id INTEGER REFERENCES anchor(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER no_commit AFTER UPDATE ON refresh_chains
         BEGIN INSERT INTO debt VALUES (1); END;",
    ];

    #[test]
    fn a_burn_that_cannot_be_written_is_not_reported_as_reuse() {
        for fault in LOST_BURNS {
            let conn = mem_db();
            record_and_rotate(&conn, "c", "iss", "rt-2", "rt-1", 9999).unwrap();
            conn.execute_batch(fault).unwrap();
            let err = record_and_rotate(&conn, "c", "iss", "rt-3", "rt-1", 9999).unwrap_err();
            assert!(
                !matches!(err, RefreshError::ReuseDetected | RefreshError::ChainBurned),
                "the family is still alive and the caller was told {err:?}"
            );
            assert!(conn.is_autocommit(), "the lost burn left its write open");
        }
    }

    /// A row that cannot be read is not a family that was never seen: the
    /// first-use arm would adopt whatever stale token was presented.
    #[test]
    fn an_unreadable_family_is_an_error_not_a_first_use() {
        let conn = mem_db();
        record_and_rotate(&conn, "c", "iss", "rt-2", "rt-1", 9999).unwrap();
        conn.execute("UPDATE refresh_chains SET current_jti = x'ff'", [])
            .unwrap();
        let out = record_and_rotate(&conn, "c", "iss", "rt-3", "rt-1", 9999);
        assert!(matches!(out, Err(RefreshError::Rusqlite(_))), "{out:?}");
    }

    #[test]
    fn a_denylisted_refresh_token_is_refused_at_first_use_and_after_rotation() {
        let conn = mem_db();
        record_and_rotate(&conn, "c", "iss", "rt-2", "rt-1", 9999).unwrap();
        for (chain, jti) in [("c", "rt-2"), ("d", "never-used")] {
            revoke(&conn, jti, "iss", None, 9999, Some("root"), "stolen").unwrap();
            let out = record_and_rotate(&conn, chain, "iss", "next", jti, 9999);
            assert!(out.is_err(), "the revoked {jti} rotated");
        }
    }

    /// One row lands per rotation. A family whose newest row is older than
    /// any token can live has nothing left to detect.
    #[test]
    fn the_purge_drops_families_no_token_can_present() {
        let conn = mem_db();
        let now = now_unix() as i64;
        for (chain, age) in [("dead", 3 * 24 * 3600), ("live", 60)] {
            conn.execute(
                "INSERT INTO refresh_chains (chain_id, iss, current_jti, first_seen)
                 VALUES (?1, 'iss', 'rt', ?2)",
                rusqlite::params![chain, now - age],
            )
            .unwrap();
        }
        purge_expired(&conn).unwrap();
        let left: String = conn
            .query_row(
                "SELECT group_concat(chain_id) FROM refresh_chains",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, "live");
    }
}
