//! canonical source + revision lifecycle.
//!
//! A `source` is a stable identity for an external document (a vault file, a
//! connector doc, …): identified by its canonical `uri` (the file path / URL),
//! typed by `kind` ('vault', 'manual', …). A `source_revision` is an immutable
//! snapshot of one version of that source's content; a new revision supersedes
//! the prior one. Every knowledge chunk links to a source + revision so a result
//! can be traced to the exact document version it came from.
//!
//! Source-aware uniqueness: same source + same revision is a no-op;
//! changed content → new revision atomically supersedes the old chunks.
//!
//! All functions take a `rusqlite::Transaction` so callers compose them into a
//! single atomic ingest; no revision is searchable until its chunk + vector
//! writes commit. Pure w.r.t. the DB: no embedding model, no I/O beyond the tx.

use crate::service::chunk_support::{self, Party};
use anyhow::Result;
use rusqlite::{Transaction, params};
use xxhash_rust::xxh3::xxh3_64;

/// The vault connector kind. 'vault' = a file under a vault dir. Stringly-typed
/// in the DB so future connectors add a kind without a schema change.
pub const KIND_VAULT: &str = "vault";

/// The manual-memory kind. 'manual' = an entry written via `POST /ingest/memory`.
/// Distinct from `vault` so a vault reconcile never retires a manual memory
/// (reconcile is kind-scoped — see `reconcile`).
pub const KIND_MANUAL: &str = "manual";

/// The document-ingest kind (IMPROVE04). 'document' = the extracted text of a
/// PDF ingested via `POST /ingest/document`. Distinct from `vault` and
/// `manual` so a vault reconcile never touches document chunks (reconcile is
/// kind-scoped); stringly-typed like its siblings — future connectors add a
/// kind without a schema change.
pub const KIND_DOCUMENT: &str = "document";

/// Compute the source-level revision hash from the full raw content. This is
/// distinct from the per-chunk `content_hash` (which is namespaced per
/// source_path): the revision summarizes the whole document, so a change
/// anywhere in the file yields a new revision.
pub fn compute_revision(content: &str) -> String {
    format!("{:016x}", xxh3_64(content.as_bytes()))
}

/// Upsert a canonical source record. Returns the source id. Idempotent: a
/// second ingest of the same `uri` reuses the existing row (and reactivates it
/// if it was previously marked deleted — a deleted-then-restored file).
pub fn upsert_source(
    tx: &Transaction<'_>,
    uri: &str,
    kind: &str,
    title: Option<&str>,
) -> Result<i64> {
    tx.execute(
        "INSERT INTO sources (uri, kind, title, state)\n         VALUES (?1, ?2, ?3, 'active')\n         ON CONFLICT(uri) DO UPDATE SET\n             kind = excluded.kind,\n             title = COALESCE(excluded.title, sources.title),\n             state = 'active',\n             updated_at = CURRENT_TIMESTAMP,\n             observed_at = CURRENT_TIMESTAMP",
        params![uri, kind, title],
    )?;
    let id: i64 = tx.query_row("SELECT id FROM sources WHERE uri = ?1", params![uri], |r| {
        r.get(0)
    })?;
    Ok(id)
}

/// Outcome of a revision upsert: either the revision already existed (no-op) or
/// a new one was created (and the prior active revision was superseded).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevisionOutcome {
    /// Revision already current; nothing changed. Carries the existing id.
    Unchanged(i64),
    /// New revision inserted; prior active revision (if any) superseded.
    Created { id: i64, superseded: usize },
}

impl RevisionOutcome {
    /// The revision's row id, whether it was found or created.
    pub fn id(&self) -> i64 {
        match self {
            RevisionOutcome::Unchanged(id) | RevisionOutcome::Created { id, .. } => *id,
        }
    }
}

/// Upsert an immutable revision for `source_id`. Same revision → no-op
/// (`Unchanged`); a different revision → insert + supersede the source's prior
/// active revision + point `sources.current_revision_id` at the new one.
pub fn upsert_revision(
    tx: &Transaction<'_>,
    source_id: i64,
    revision: &str,
    content_hash: Option<&str>,
    chunk_count: usize,
    byte_size: u64,
) -> Result<RevisionOutcome> {
    // Already current?
    if let Some(id) = tx
        .query_row(
            "SELECT id FROM source_revisions\n         WHERE source_id = ?1 AND revision = ?2 AND state = 'active'",
            params![source_id, revision],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        // Refresh observed time on the source even on a no-op revision.
// was `let _ =` — a failed refresh silently
        // misleads the reconcile "last observed" display. Cosmetic: warn.
        if let Err(e) = tx.execute(
            "UPDATE sources SET observed_at = CURRENT_TIMESTAMP WHERE id = ?1",
            params![source_id],
        ) {
            tracing::warn!("source observed_at refresh failed: {e}");
        }
        return Ok(RevisionOutcome::Unchanged(id));
    }

    // Supersede the prior active revision(s) for this source. Normally at most
    // one; the loop is defensive against any partial-failure leftover.
    let superseded = tx.execute(
        "UPDATE source_revisions SET state = 'superseded'\n         WHERE source_id = ?1 AND state = 'active'",
        params![source_id],
    )?;
    tx.execute(
        "INSERT INTO source_revisions\n             (source_id, revision, content_hash, chunk_count, byte_size, state)\n         VALUES (?1, ?2, ?3, ?4, ?5, 'active')",
        params![source_id, revision, content_hash, chunk_count as i64, byte_size as i64],
    )?;
    let id = tx.last_insert_rowid();
    tx.execute(
        "UPDATE sources SET current_revision_id = ?1, updated_at = CURRENT_TIMESTAMP WHERE id = ?2",
        params![id, source_id],
    )?;
    Ok(RevisionOutcome::Created { id, superseded })
}

/// Link a set of chunk ids to their source + revision. Called after the chunks
/// are inserted so the link only lands for chunks that exist.
pub fn link_chunks(
    tx: &Transaction<'_>,
    source_id: i64,
    revision_id: i64,
    chunk_ids: &[i64],
) -> Result<usize> {
    let mut linked = 0;
    for cid in chunk_ids {
        linked += tx.execute(
            "UPDATE knowledge SET source_id = ?1, revision_id = ?2 WHERE id = ?3",
            params![source_id, revision_id, cid],
        )?;
    }
    Ok(linked)
}

/// temporal authority for a chunk. Source-authority is a
/// documented tie-breaker only; it is never fed into RRF/BM25 scores.
/// Defaults chosen so the common ingest kinds are distinguishable without
/// per-source tuning.
pub const AUTHORITY_MANUAL: f32 = 1.0;
pub const AUTHORITY_VAULT: f32 = 0.8;

/// Normalize a temporal stamp to the one format the read side compares:
/// `%Y-%m-%d %H:%M:%S` (UTC), exactly what [`crate::search::normalize_since`]
/// emits for a `?at=`/`?since=` query. Callers hand us raw
/// `jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%S%.f%:z").to_string()` (`'T'` separator, `+00:00` offset), so storing the
/// string verbatim made SQLite's lexicographic comparison decide every same-day
/// question on the SEPARATOR byte — `'T'` (0x54) > `' '` (0x20) — which
/// excluded facts that were valid at the instant and leaked superseded ones as
/// current. Normalizing here fixes both halves at the write boundary.
///
/// Idempotent and fail-safe: an already-normalized value (including the
/// `src/temporal.rs` extractor output, which emits this same format) passes
/// through byte-identical, and an unparseable value is preserved verbatim rather
/// than nulled — a NULL `valid_from` would match EVERY `?at=` query.
fn normalize_stamp(s: &str) -> String {
    crate::search::normalize_since(s).unwrap_or_else(|_| s.to_string())
}

/// Stamp the temporal window + authority for a freshly-linked chunk. Pure
/// w.r.t. the tx; called once per chunk inside the existing ingest transaction
/// (vault, manual, connector). The three temporal columns shipped in the schema
/// unused before this function existed — this is their write side.
///
/// `observed_at` is when brain-server learned the fact (ingest/sync time).
/// `valid_from` is when the fact became true in the world (file mtime, issue
/// created_at, …); `None` ⇒ treat as observed_at (no separate world-time known).
/// `valid_to` is `None` ⇒ still current.
///
/// `valid_from`/`valid_to` are normalized to the read side's comparison format
/// on the way in (see [`normalize_stamp`]); `observed_at` is display/provenance
/// only and is never compared as a timestamp, so it is stored as given.
pub fn stamp_evidence(
    tx: &Transaction<'_>,
    chunk_id: i64,
    observed_at: &str,
    valid_from: Option<&str>,
    valid_to: Option<&str>,
    authority: f32,
) -> Result<usize> {
    let valid_from = normalize_stamp(valid_from.unwrap_or(observed_at));
    let valid_to = valid_to.map(normalize_stamp);
    tx.execute(
        "UPDATE knowledge
         SET observed_at = ?2, valid_from = ?3, valid_to = ?4,
             authority = ?5
         WHERE id = ?1",
        params![chunk_id, observed_at, valid_from, valid_to, authority],
    )
    .map_err(Into::into)
}

/// Reconciliation report: which sources fell out of the live set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    pub deleted_sources: usize,
    pub deleted_chunks: usize,
    pub orphan_uris: Vec<String>,
}

/// Reconcile sources of `kind` against a live set of URIs. Any active source of
/// that kind whose uri is NOT in `live_uris` is marked deleted and its chunks
/// are swept from retrieval (vec0 + FTS via trigger + knowledge rows). This is
/// how a vault delete or rename is detected: the caller enumerates the files on
/// disk; anything indexed but no longer on disk is retired.
///
/// Never deletes blindly across kinds — only `kind`-scoped sources are touched,
/// so reconciling a vault never retires a manual memory.
pub fn reconcile(
    tx: &Transaction<'_>,
    kind: &str,
    live_uris: &std::collections::HashSet<String>,
) -> Result<ReconcileReport> {
    let indexed = orphaned_sources(tx, kind, live_uris)?;

    let mut report = ReconcileReport::default();
    for (sid, uri) in &indexed {
        report.orphan_uris.push(uri.clone());
        report.deleted_chunks += sweep_source_chunks(tx, *sid)?;
        tx.execute(
            "UPDATE sources SET state = 'deleted', updated_at = CURRENT_TIMESTAMP WHERE id = ?1",
            params![sid],
        )?;
        tx.execute(
            "UPDATE source_revisions SET state = 'tombstoned'\n             WHERE source_id = ?1 AND state = 'active'",
            params![sid],
        )?;
        report.deleted_sources += 1;
    }
    Ok(report)
}

/// Active sources of `kind` absent from `live_uris` — exactly the set a
/// reconcile WOULD retire. The reconcile handler preflights this set against
/// legal holds (a held chunk refuses the whole sweep with 409),
/// and `reconcile` itself re-uses it so both sites share one query.
pub fn orphaned_sources(
    tx: &Transaction<'_>,
    kind: &str,
    live_uris: &std::collections::HashSet<String>,
) -> Result<Vec<(i64, String)>> {
    let mut stmt =
        tx.prepare("SELECT id, uri FROM sources WHERE kind = ?1 AND state = 'active'")?;
    let rows = stmt.query_map(params![kind], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })?;
    Ok(rows
        .filter_map(|r| r.ok())
        .filter(|(_, uri)| !live_uris.contains(uri))
        .collect())
}

/// Chunk ids `source_id` states, as first writer or as an additional one.
/// Shared by the erasure guard so a held chunk can be refused/deferred before
/// the sweep changes it: a hold freezes who states the chunk too.
pub fn chunk_ids_for_source(tx: &Transaction<'_>, source_id: i64) -> Result<Vec<i64>> {
    Ok(chunk_support::chunk_ids(tx, Party::Source(source_id))?)
}

/// Delete a single source by id (explicit delete). Sweeps chunks and
/// marks the source + active revision tombstoned. Returns false if the source
/// id does not exist.
pub fn delete_source(tx: &Transaction<'_>, source_id: i64) -> Result<bool> {
    let existed: i64 = tx.query_row(
        "SELECT COUNT(*) FROM sources WHERE id = ?1",
        params![source_id],
        |r| r.get(0),
    )?;
    if existed == 0 {
        return Ok(false);
    }
    sweep_source_chunks(tx, source_id)?;
    tx.execute(
        "UPDATE sources SET state = 'deleted', updated_at = CURRENT_TIMESTAMP WHERE id = ?1",
        params![source_id],
    )?;
    tx.execute(
        "UPDATE source_revisions SET state = 'tombstoned'\n         WHERE source_id = ?1 AND state = 'active'",
        params![source_id],
    )?;
    Ok(true)
}

/// Withdraw `source_id` from every chunk it states. A chunk nobody else states
/// leaves retrieval: vec0 rows, FTS rows (via the knowledge_ad trigger), and
/// the knowledge row itself. A chunk another source or owner also states stays
/// and moves to them (`service::chunk_support`). Returns how many were deleted.
/// A chunk under an active legal hold REFUSES the
/// sweep. The HTTP handlers preflight with `refuse_if_held` so operators see
/// the `409 legal_hold_active` envelope; this core guard is the backstop that
/// keeps a non-HTTP caller from retiring a source and orphaning the frozen
/// chunk's provenance. A failed vec0 delete propagates (a sweep that leaves an
/// orphan vector is a partial erasure, not a retirement).
fn sweep_source_chunks(tx: &Transaction<'_>, source_id: i64) -> Result<usize> {
    let ids = chunk_ids_for_source(tx, source_id)?;
    // FAIL CLOSED, LIKE EVERY SIBLING.
    //
    // This used to swallow an unreadable hold store: `refuse_if_held` maps a
    // read failure to `internal_error`, and any `internal_error` whose text
    // contained "no such table" was read as "there are no holds" — so the
    // `DELETE FROM knowledge` below proceeded. That made this the ONLY erasure
    // path in the tree that treats "I could not check" as "nothing there", and
    // the repo's own posture is the opposite (`backup.rs` refuses an entire
    // restore when `legal_holds` cannot be read; `service::purge`,
    // `handlers::forget`, `handlers::ump_ops`, `memory.rs`, `consolidate` and
    // `domains_admin` all fail closed).
    //
    // The exemption existed for unit-test fixtures built without the table.
    // Those fixtures build the real schema now, and an erasure path that needs
    // a special exemption to run in a test is an erasure path that will take
    // the exemption in production too.
    crate::legal_hold::refuse_if_held(tx, &ids).map_err(|e| {
        anyhow::anyhow!(
            "source {source_id} sweep refused: {}: {}",
            e.inner.code,
            e.inner.message
        )
    })?;
    let party = Party::Source(source_id);
    let chunk_support::Split { delete, keep } = chunk_support::split(tx, party, &ids)?;
    chunk_support::release(tx, party, &keep, "api")?;
    // Before the rows go: the FK would only blank each edge's text, and leave an
    // edge (and the names on it) that nothing states any more.
    let mut affected = std::collections::HashSet::new();
    crate::service::edge_support::withdraw_chunks(tx, &delete, &mut affected)?;
    crate::service::purge::sweep_orphan_entities(tx, &affected)?;
    for id in &delete {
        tx.execute(
            "DELETE FROM vec_knowledge WHERE knowledge_id = ?1",
            params![id],
        )?;
    }
    let mut n = 0usize;
    for id in &delete {
        n += tx.execute("DELETE FROM knowledge WHERE id = ?1", params![id])?;
    }
    chunk_support::settle_documents(tx, "api")?;
    Ok(n)
}

/// Extension trait so `query_row(...).optional()` works without importing the
/// trait at every call site. rusqlite ships `OptionalExtension` for this.
trait OptionalExt {
    type T;
    fn optional(self) -> Result<Option<Self::T>>;
}

impl<T> OptionalExt for Result<T, rusqlite::Error> {
    type T = T;
    fn optional(self) -> Result<Option<T>> {
        match self {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    // Lifecycle vocabulary used by the assertions below. Kept here (not exported)
    // because the production binary only exercises KIND_VAULT today; the other
    // kinds/states are the documented set the connector layer will use.
    const KIND_MANUAL: &str = "manual";
    const STATE_ACTIVE: &str = "active";
    const STATE_DELETED: &str = "deleted";
    const REV_SUPERSEDED: &str = "superseded";
    const REV_TOMBSTONED: &str = "tombstoned";

    /// An in-memory DB at the real schema: a withdrawal reads the support
    /// table and writes its audit row, so a hand-built subset would only prove
    /// itself.
    fn db() -> Connection {
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut c = Connection::open_in_memory().unwrap();
        crate::migration::run_migration(&mut c, 1).unwrap();
        c
    }

    fn chunk(tx: &Transaction<'_>, content: &str) -> i64 {
        tx.execute(
            "INSERT INTO knowledge(content) VALUES (?1)",
            params![content],
        )
        .unwrap();
        tx.last_insert_rowid()
    }

    #[test]
    fn revision_is_full_content_hash() {
        let a = compute_revision("hello world");
        let b = compute_revision("hello world");
        let c = compute_revision("hello world!");
        assert_eq!(a, b, "same content → same revision");
        assert_ne!(a, c, "changed content → new revision");
    }

    #[test]
    fn upsert_source_is_idempotent_and_reactivates() {
        let mut c = db();
        let tx = c.transaction().unwrap();
        let id1 = upsert_source(&tx, "/v/a.md", KIND_VAULT, Some("A")).unwrap();
        let id2 = upsert_source(&tx, "/v/a.md", KIND_VAULT, Some("A")).unwrap();
        assert_eq!(id1, id2, "same uri reuses the source row");

        // Mark deleted, then re-upsert → reactivated.
        tx.execute(
            "UPDATE sources SET state = 'deleted' WHERE id = ?1",
            params![id1],
        )
        .unwrap();
        let id3 = upsert_source(&tx, "/v/a.md", KIND_VAULT, Some("A")).unwrap();
        let state: String = tx
            .query_row(
                "SELECT state FROM sources WHERE id = ?1",
                params![id3],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(id3, id1);
        assert_eq!(
            state, STATE_ACTIVE,
            "re-ingest reactivates a deleted source"
        );
    }

    #[test]
    fn same_revision_is_noop_then_new_supersedes() {
        let mut c = db();
        let tx = c.transaction().unwrap();
        let sid = upsert_source(&tx, "/v/a.md", KIND_VAULT, None).unwrap();

        // First revision → created.
        let r1 = upsert_revision(&tx, sid, "r1", None, 1, 100).unwrap();
        assert!(matches!(r1, RevisionOutcome::Created { superseded: 0, .. }));

        // Same revision again → unchanged.
        let r1b = upsert_revision(&tx, sid, "r1", None, 1, 100).unwrap();
        assert!(matches!(r1b, RevisionOutcome::Unchanged(_)));

        // New revision → created + prior superseded.
        let r2 = upsert_revision(&tx, sid, "r2", None, 2, 200).unwrap();
        match r2 {
            RevisionOutcome::Created { id, superseded } => {
                assert_eq!(superseded, 1, "the one prior active revision superseded");
                let current: i64 = tx
                    .query_row(
                        "SELECT current_revision_id FROM sources WHERE id = ?1",
                        params![sid],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(current, id, "source points at the new revision");
            }
            _ => panic!("expected Created"),
        }

        // The old revision is now superseded, not active.
        let old_state: String = tx
            .query_row(
                "SELECT state FROM source_revisions WHERE revision = 'r1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(old_state, REV_SUPERSEDED);
    }

    #[test]
    fn link_chunks_sets_source_and_revision() {
        let mut c = db();
        let tx = c.transaction().unwrap();
        let sid = upsert_source(&tx, "/v/a.md", KIND_VAULT, None).unwrap();
        let rid = match upsert_revision(&tx, sid, "r1", None, 2, 100).unwrap() {
            RevisionOutcome::Created { id, .. } => id,
            _ => panic!("expected created"),
        };
        let c1 = chunk(&tx, "para one");
        let c2 = chunk(&tx, "para two");
        let n = link_chunks(&tx, sid, rid, &[c1, c2]).unwrap();
        assert_eq!(n, 2);
        for id in [c1, c2] {
            let (s, r): (i64, i64) = tx
                .query_row(
                    "SELECT source_id, revision_id FROM knowledge WHERE id = ?1",
                    params![id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(s, sid);
            assert_eq!(r, rid);
        }
    }

    #[test]
    fn reconcile_retires_sources_not_in_live_set() {
        let mut c = db();
        let tx = c.transaction().unwrap();
        let a = upsert_source(&tx, "/v/a.md", KIND_VAULT, None).unwrap();
        let b = upsert_source(&tx, "/v/b.md", KIND_VAULT, None).unwrap();
        let manual = upsert_source(&tx, "manual:1", KIND_MANUAL, None).unwrap();
        for sid in [a, b] {
            let rid = match upsert_revision(&tx, sid, "r1", None, 1, 10).unwrap() {
                RevisionOutcome::Created { id, .. } => id,
                _ => panic!(),
            };
            let cid = chunk(&tx, "x");
            link_chunks(&tx, sid, rid, &[cid]).unwrap();
        }
        // manual source has no chunks; ensure it survives a vault reconcile.

        let live: std::collections::HashSet<String> = ["/v/a.md".to_string()].into_iter().collect();
        let report = reconcile(&tx, KIND_VAULT, &live).unwrap();

        assert_eq!(report.deleted_sources, 1, "b.md retired");
        assert_eq!(report.deleted_chunks, 1, "b.md's chunk swept");
        assert_eq!(report.orphan_uris, vec!["/v/b.md".to_string()]);
        assert_eq!(report.deleted_chunks, 1);

        // a.md survived.
        let a_state: String = tx
            .query_row("SELECT state FROM sources WHERE id = ?1", params![a], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(a_state, STATE_ACTIVE);
        // manual source untouched by a vault reconcile.
        let m_state: String = tx
            .query_row(
                "SELECT state FROM sources WHERE id = ?1",
                params![manual],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(m_state, STATE_ACTIVE);
    }

    #[test]
    fn slack_reconcile_sweeps_deleted_channel_and_spares_other_kinds() {
        // removing a channel from the allowed list
        // retires that channel's sources via a kind-scoped reconcile — a Slack
        // reconcile never touches a CRM source (kind-scoping is per-connector).
        let mut c = db();
        let tx = c.transaction().unwrap();
        let dropped = upsert_source(&tx, "slack://sales/1700000000.1", "slack", None).unwrap();
        let kept = upsert_source(&tx, "slack://sales/1700000000.2", "slack", None).unwrap();
        let crm = upsert_source(&tx, "crm://acme/opp-1", "crm", None).unwrap();
        for sid in [dropped, kept, crm] {
            let rid = match upsert_revision(&tx, sid, "r1", None, 1, 10).unwrap() {
                RevisionOutcome::Created { id, .. } => id,
                _ => panic!(),
            };
            let cid = chunk(&tx, "x");
            link_chunks(&tx, sid, rid, &[cid]).unwrap();
        }

        // The channel was removed → only "kept" is in the live set.
        let live: std::collections::HashSet<String> = ["slack://sales/1700000000.2".to_string()]
            .into_iter()
            .collect();
        let report = reconcile(&tx, "slack", &live).unwrap();

        assert_eq!(report.deleted_sources, 1, "dropped channel retired");
        assert_eq!(report.deleted_chunks, 1, "its chunk swept");
        assert_eq!(
            report.orphan_uris,
            vec!["slack://sales/1700000000.1".to_string()]
        );

        // kept + the CRM source survive a slack reconcile.
        let count_active: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM sources WHERE state = ?1 AND id IN (?2, ?3)",
                params![STATE_ACTIVE, kept, crm],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count_active, 2);
    }

    #[test]
    fn sweep_refuses_when_a_chunk_is_held() {
        // the core sweep refuses on an active hold instead of
        // deferring — retiring the source would orphan the frozen chunk's
        // provenance. The HTTP preflight owns the 409 envelope; this is the
        // backstop for any non-HTTP caller.
        let mut c = db();
        let tx = c.transaction().unwrap();
        let sid = upsert_source(&tx, "/v/a.md", KIND_VAULT, None).unwrap();
        let rid = match upsert_revision(&tx, sid, "r1", None, 1, 10).unwrap() {
            RevisionOutcome::Created { id, .. } => id,
            _ => panic!("expected created"),
        };
        let cid = chunk(&tx, "evidence");
        link_chunks(&tx, sid, rid, &[cid]).unwrap();
        crate::legal_hold::insert_holds(&tx, &[cid], "litigation", Some("dpo"), 1).unwrap();

        let err = delete_source(&tx, sid).unwrap_err();
        assert!(
            err.to_string().contains("refused"),
            "held chunk must refuse the sweep: {err}"
        );
        // Nothing was destroyed: chunk + source survive, whole sweep rolled
        // back by the caller's tx (here we just assert the rows still exist).
        let chunks: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM knowledge WHERE id = ?1",
                params![cid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(chunks, 1, "held chunk untouched");
    }

    #[test]
    fn delete_source_sweeps_chunks_and_tombstones() {
        let mut c = db();
        let tx = c.transaction().unwrap();
        let sid = upsert_source(&tx, "/v/a.md", KIND_VAULT, None).unwrap();
        let rid = match upsert_revision(&tx, sid, "r1", None, 1, 10).unwrap() {
            RevisionOutcome::Created { id, .. } => id,
            _ => panic!(),
        };
        let cid = chunk(&tx, "content");
        link_chunks(&tx, sid, rid, &[cid]).unwrap();

        assert!(delete_source(&tx, sid).unwrap());
        // Chunk gone from retrieval.
        let remaining: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM knowledge WHERE source_id = ?1",
                params![sid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0);
        // Source retained as deleted; revision tombstoned.
        let (sstate, rstate): (String, String) = tx
            .query_row(
                "SELECT s.state, rv.state FROM sources s\n                 LEFT JOIN source_revisions rv ON rv.source_id = s.id\n                 WHERE s.id = ?1",
                params![sid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(sstate, STATE_DELETED);
        assert_eq!(rstate, REV_TOMBSTONED);

        // Nonexistent id → false.
        assert!(!delete_source(&tx, 9999).unwrap());
    }

    /// Two documents state the same text: source 1 holds the row, source 2 is
    /// recorded beside it.
    fn shared_by_two(tx: &Transaction<'_>) -> (i64, i64, i64) {
        let first = upsert_source(tx, "document://a", KIND_DOCUMENT, Some("A")).unwrap();
        let second = upsert_source(tx, "document://b", KIND_DOCUMENT, Some("B")).unwrap();
        let r1 = upsert_revision(tx, first, "r1", None, 1, 1).unwrap().id();
        let r2 = upsert_revision(tx, second, "r1", None, 1, 1).unwrap().id();
        let cid = chunk(tx, "fuel is in bunker nine");
        link_chunks(tx, first, r1, &[cid]).unwrap();
        let writer = chunk_support::Writer {
            source_id: Some(second),
            revision_id: Some(r2),
            title: Some("B"),
            ..Default::default()
        };
        assert!(chunk_support::record_writer(tx, cid, &writer).unwrap());
        (first, second, cid)
    }

    fn source_of(tx: &Transaction<'_>, cid: i64) -> Option<i64> {
        tx.query_row(
            "SELECT source_id FROM knowledge WHERE id = ?1",
            [cid],
            |r| r.get(0),
        )
        .optional()
        .unwrap()
    }

    /// The reported bug: deleting the first document's source deleted text the
    /// second document still states. Either order keeps it until both go.
    #[test]
    fn a_shared_chunk_outlives_either_source_and_goes_with_the_last() {
        for first_goes_first in [true, false] {
            let mut c = db();
            let tx = c.transaction().unwrap();
            let (first, second, cid) = shared_by_two(&tx);
            let (gone, left) = if first_goes_first {
                (first, second)
            } else {
                (second, first)
            };
            assert!(delete_source(&tx, gone).unwrap());
            assert_eq!(
                source_of(&tx, cid),
                Some(left),
                "the chunk stays and names the source that still states it"
            );
            assert!(chunk_ids_for_source(&tx, gone).unwrap().is_empty());
            assert!(delete_source(&tx, left).unwrap());
            assert_eq!(source_of(&tx, cid), None, "nobody is left: deleted");
        }
    }

    /// Reconcile retires several sources in one sweep. A chunk both of them
    /// state must go, and the count says what was really deleted.
    #[test]
    fn reconcile_deletes_a_chunk_only_when_every_source_is_retired() {
        let mut c = db();
        let tx = c.transaction().unwrap();
        let (_, _, cid) = shared_by_two(&tx);
        let live = std::collections::HashSet::from(["document://b".to_string()]);
        let report = reconcile(&tx, KIND_DOCUMENT, &live).unwrap();
        assert_eq!((report.deleted_sources, report.deleted_chunks), (1, 0));
        assert!(source_of(&tx, cid).is_some());
        let report = reconcile(&tx, KIND_DOCUMENT, &Default::default()).unwrap();
        assert_eq!((report.deleted_sources, report.deleted_chunks), (1, 1));
        assert_eq!(source_of(&tx, cid), None);
    }

    /// A hold freezes who states the chunk too, so withdrawing the ADDITIONAL
    /// source of a held chunk refuses like withdrawing the first.
    #[test]
    fn a_held_chunk_refuses_the_withdrawal_of_any_of_its_sources() {
        let mut c = db();
        let tx = c.transaction().unwrap();
        let (first, second, cid) = shared_by_two(&tx);
        crate::legal_hold::insert_holds(&tx, &[cid], "litigation", Some("dpo"), 1).unwrap();
        for source in [first, second] {
            let err = delete_source(&tx, source).unwrap_err().to_string();
            assert!(err.contains("refused"), "source {source}: {err}");
        }
        assert_eq!(source_of(&tx, cid), Some(first));
        assert_eq!(chunk_ids_for_source(&tx, second).unwrap(), vec![cid]);
    }

    #[test]
    fn superseded_chunks_are_not_queryable() {
        // The sweep happens on reconcile/delete; on a content change the ingest
        // path sweeps the old source_path chunks before re-inserting (existing
        // v0.9.2 logic). Here we verify delete makes the chunk unqueryable via
        // the source link, which is the retrieval-relevance invariant.
        let mut c = db();
        let tx = c.transaction().unwrap();
        let sid = upsert_source(&tx, "/v/a.md", KIND_VAULT, None).unwrap();
        let rid = match upsert_revision(&tx, sid, "r1", None, 1, 10).unwrap() {
            RevisionOutcome::Created { id, .. } => id,
            _ => panic!(),
        };
        let cid = chunk(&tx, "secret");
        link_chunks(&tx, sid, rid, &[cid]).unwrap();
        delete_source(&tx, sid).unwrap();
        let found: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM knowledge WHERE id = ?1",
                params![cid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(found, 0, "deleted source's chunk must be gone");
    }

    #[test]
    fn stamp_evidence_writes_temporal_columns_and_authority() {
        let mut c = db();
        let tx = c.transaction().unwrap();
        let cid = chunk(&tx, "a fact");
        stamp_evidence(
            &tx,
            cid,
            "2024-03-01 00:00:00",
            Some("2024-03-01 00:00:00"),
            None,
            AUTHORITY_MANUAL,
        )
        .unwrap();
        tx.commit().unwrap();
        let (obs, vf, vt, auth, flag): (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<f64>,
            i64,
        ) = c
            .query_row(
                "SELECT observed_at, valid_from, valid_to, authority, flagged \
                 FROM knowledge WHERE id = ?1",
                params![cid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(obs.as_deref(), Some("2024-03-01 00:00:00"));
        assert_eq!(vf.as_deref(), Some("2024-03-01 00:00:00"));
        assert!(vt.is_none(), "a freshly-stamped fact has no expiry");
        assert_eq!(auth, Some(AUTHORITY_MANUAL as f64));
        assert_eq!(flag, 0);
    }
}
