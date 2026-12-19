//! Who states a chunk: the core that lets dedupe and deletion agree.
//!
//! Dedupe keeps one `knowledge` row per (content_hash, domain). That row names
//! one source and one owner, the FIRST writer. Before this module every later
//! writer was skipped without a trace, so deleting the first writer's source
//! (or erasing the first owner) deleted text that another document or person
//! still stated.
//!
//! The rule: **dedupe must be invisible to deletion.** The outcome is the one
//! each writer would get if they had their own row.
//!
//! OWNS `knowledge_support`, the table of ADDITIONAL writers:
//! - [`record_writer`]: a duplicate-skip site names the writer it just skipped;
//! - [`split`]: which chunks a withdrawal deletes and which it keeps (a pure
//!   read, so a dry run and the live delete cannot disagree);
//! - [`release`]: take one writer off the chunks that stay. If that writer was
//!   the first, the next one's columns move onto the `knowledge` row, so no
//!   title, path or note of the withdrawn writer is left behind.
//! - [`settle_documents`]: a `documents` row says "this PDF is stored" and names
//!   who sent it, so it goes with the PDF's last chunk and passes to the next
//!   sender when the one it names is withdrawn.
//!
//! What moves and what stays. WHO said it, WHERE and under WHICH TERMS moves
//! (source, owner, title, document position, scope, expiry, lawful basis, UMP
//! overlay). WHAT the claim is stays (content, embedding, kind, confidence,
//! validity, supersession, review state). A flag is only ever added, never
//! cleared: a withdrawal must not release a quarantined chunk.
//!
//! NOT covered, on purpose:
//! - Deletes that name a CHUNK (`/purge` by ids, `DELETE /memory/{id}`, UMP
//!   hard forget, client termination, domain delete) delete it whoever states
//!   it. Their support rows go by FK cascade.
//! - Vault files hash with their path, so two files never share a chunk.
//! - Proposals: approving a duplicate fails loudly on the UNIQUE index, and a
//!   parcel import only proposes. Neither skips a write in silence.
//!
//! The caller owns the transaction and the legal-hold check.

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::collections::HashSet;

/// One writer of a chunk: the identity (`owner`, `source_id`) plus what the
/// `knowledge` row would hold had this writer come first. Unnamed fields stay
/// NULL or take the column default.
#[derive(Debug, Default, Clone)]
pub struct Writer<'a> {
    pub owner: Option<&'a str>,
    pub source_id: Option<i64>,
    pub revision_id: Option<i64>,
    pub title: Option<&'a str>,
    pub source: Option<&'a str>,
    pub document_id: Option<&'a str>,
    pub chunk_index: Option<i64>,
    pub heading_path: Option<&'a str>,
    pub line_start: Option<i64>,
    pub line_end: Option<i64>,
    pub origin: Option<&'a str>,
    pub access_scope: Option<&'a str>,
    pub authority: Option<f64>,
    pub observed_at: Option<&'a str>,
    pub expires_at: Option<i64>,
    pub lawful_basis: Option<&'a str>,
    pub purpose: Option<&'a str>,
    pub ump_meta: Option<&'a str>,
    pub scholar_meta: Option<&'a str>,
    /// This writer's own copy tripped the injection screen.
    pub flagged: bool,
}

/// Who is being withdrawn.
#[derive(Debug, Clone, Copy)]
pub enum Party<'a> {
    Source(i64),
    Owner(&'a str),
    /// An import batch, by its `origin` stamp.
    Origin(&'a str),
    /// Whoever the `knowledge` row itself names. Used for a chunk reached by
    /// lineage: its derivation goes, an independent statement of it does not.
    FirstWriter,
}

impl Party<'_> {
    /// The identity column and the value to match, `None` for `FirstWriter`.
    fn key(&self) -> Option<(&'static str, &dyn rusqlite::ToSql)> {
        match self {
            Party::Source(id) => Some(("source_id", id)),
            Party::Owner(owner) => Some(("owner", owner)),
            Party::Origin(origin) => Some(("origin", origin)),
            Party::FirstWriter => None,
        }
    }
}

/// What a withdrawal does to each chunk.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Split {
    /// Nobody else states these: delete them.
    pub delete: Vec<i64>,
    /// Someone else does: pass these to [`release`].
    pub keep: Vec<i64>,
}

/// Typed service error. `Database` carries the rusqlite text verbatim.
#[derive(Debug)]
pub enum SupportError {
    Database(String),
}

impl std::fmt::Display for SupportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SupportError::Database(e) => write!(f, "database error: {e}"),
        }
    }
}

impl std::error::Error for SupportError {}

impl From<rusqlite::Error> for SupportError {
    fn from(e: rusqlite::Error) -> Self {
        SupportError::Database(e.to_string())
    }
}

impl From<crate::audit::AuditWriteError> for SupportError {
    fn from(e: crate::audit::AuditWriteError) -> Self {
        SupportError::Database(format!("audit row failed: {e}"))
    }
}

/// The evidence row for a support write, inside the caller's transaction.
/// Checked: a write whose evidence cannot land rolls back with it.
pub(super) fn audit(
    tx: &Transaction<'_>,
    kind: crate::audit::AuditKind,
    actor: &str,
    target: &str,
    detail: &str,
) -> Result<(), SupportError> {
    crate::audit::record_tenant_checked(
        tx,
        kind,
        actor,
        target,
        crate::audit::AuditStatus::Ok,
        detail,
        crate::audit::DEFAULT_TENANT,
    )?;
    Ok(())
}

/// The row a dedupe hit landed on, if any.
pub fn existing_chunk(
    conn: &Connection,
    content_hash: &str,
    domain: &str,
) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT id FROM knowledge WHERE content_hash = ?1 AND domain = ?2 LIMIT 1",
        params![content_hash, domain],
        |r| r.get(0),
    )
    .optional()
}

/// Record that `w` also states `chunk_id`. Returns whether a row was added.
///
/// Adds nothing when the chunk already names this (source, owner) pair, so a
/// retry is free, and nothing when the writer names neither: an anonymous
/// writer can never be withdrawn, so it must not keep a chunk alive.
pub fn record_writer(
    tx: &Transaction<'_>,
    chunk_id: i64,
    w: &Writer<'_>,
) -> Result<bool, SupportError> {
    if w.owner.is_none() && w.source_id.is_none() {
        return Ok(false);
    }
    let added = tx.execute(
        "INSERT INTO knowledge_support(
             knowledge_id, owner, source_id, revision_id, title, source, document_id,
             chunk_index, heading_path, line_start, line_end, origin, access_scope,
             authority, observed_at, expires_at, lawful_basis, purpose, ump_meta,
             scholar_meta, flagged)
         SELECT k.id, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, COALESCE(?12, 'imported'),
                COALESCE(?13, 'private'), ?14, COALESCE(?15, CURRENT_TIMESTAMP), ?16, ?17,
                ?18, ?19, ?20, ?21
           FROM knowledge k
          WHERE k.id = ?1 AND NOT (k.owner IS ?2 AND k.source_id IS ?3)
         ON CONFLICT DO NOTHING",
        params![
            chunk_id,
            w.owner,
            w.source_id,
            w.revision_id,
            w.title,
            w.source,
            w.document_id,
            w.chunk_index,
            w.heading_path,
            w.line_start,
            w.line_end,
            w.origin,
            w.access_scope,
            w.authority,
            w.observed_at,
            w.expires_at,
            w.lawful_basis,
            w.purpose,
            w.ump_meta,
            w.scholar_meta,
            w.flagged,
        ],
    )?;
    if added > 0 {
        audit(
            tx,
            crate::audit::AuditKind::Ingest,
            "api",
            &format!("knowledge_support:{chunk_id}"),
            "duplicate_writer_recorded",
        )?;
    }
    Ok(added > 0)
}

/// [`record_writer`] in a write transaction of its own, for a caller with
/// nothing else to commit.
pub fn record_writer_alone(
    conn: &mut Connection,
    chunk_id: i64,
    w: &Writer<'_>,
) -> Result<bool, SupportError> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let added = record_writer(&tx, chunk_id, w)?;
    tx.commit()?;
    Ok(added)
}

/// `owner` sent a document the store already holds, byte for byte. The
/// ingest writes no chunk for it, so name the owner on every chunk of that
/// source, copying the document position from a writer who already has it.
/// Returns how many chunks gained the owner (0 when the source was deleted).
pub fn record_same_document(
    tx: &Transaction<'_>,
    source_uri: &str,
    owner: Option<&str>,
    title: &str,
    origin: &str,
) -> Result<usize, SupportError> {
    let Some(owner) = owner else { return Ok(0) };
    let added = tx.execute(
        "INSERT INTO knowledge_support(
             knowledge_id, owner, source_id, revision_id, title, source, document_id,
             chunk_index, heading_path, line_start, line_end, origin, authority, flagged)
         SELECT w.knowledge_id, ?2, w.source_id, w.revision_id, ?3, w.source, w.document_id,
                w.chunk_index, w.heading_path, w.line_start, w.line_end, ?4, w.authority,
                w.flagged
           FROM (SELECT id AS knowledge_id, source_id, revision_id, source, document_id,
                        chunk_index, heading_path, line_start, line_end, authority, flagged
                   FROM knowledge
                 UNION ALL
                 SELECT knowledge_id, source_id, revision_id, source, document_id,
                        chunk_index, heading_path, line_start, line_end, authority, flagged
                   FROM knowledge_support) w
           JOIN sources s ON s.id = w.source_id AND s.uri = ?1
           JOIN knowledge k ON k.id = w.knowledge_id
          WHERE NOT (k.owner IS ?2 AND k.source_id IS w.source_id)
         ON CONFLICT DO NOTHING",
        params![source_uri, owner, title, origin],
    )?;
    if added > 0 {
        audit(
            tx,
            crate::audit::AuditKind::Ingest,
            "api",
            source_uri,
            &format!("duplicate_writer_recorded:{added}"),
        )?;
    }
    Ok(added)
}

/// Every chunk this party states, first writer or not, by id.
pub fn chunk_ids(conn: &Connection, party: Party<'_>) -> rusqlite::Result<Vec<i64>> {
    let Some((col, value)) = party.key() else {
        return Ok(Vec::new()); // `FirstWriter` names no one by itself
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT id FROM knowledge WHERE {col} = ?1
         UNION SELECT knowledge_id FROM knowledge_support WHERE {col} = ?1
         ORDER BY 1"
    ))?;
    stmt.query_map([value], |r| r.get(0))?.collect()
}

/// Sort `ids` into what withdrawing `party` deletes and what it keeps.
/// Reads only.
pub fn split(conn: &Connection, party: Party<'_>, ids: &[i64]) -> rusqlite::Result<Split> {
    let mut out = Split::default();
    for &id in ids {
        let kept: bool = if let Some((col, value)) = party.key() {
            conn.query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM knowledge
                                    WHERE id = ?1 AND {col} IS NOT ?2)
                         OR EXISTS(SELECT 1 FROM knowledge_support
                                    WHERE knowledge_id = ?1 AND {col} IS NOT ?2)"
                ),
                params![id, value],
                |r| r.get(0),
            )?
        } else {
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM knowledge_support WHERE knowledge_id = ?1)",
                [id],
                |r| r.get(0),
            )?
        };
        if kept {
            out.keep.push(id);
        } else {
            out.delete.push(id);
        }
    }
    Ok(out)
}

/// Take `party` off the chunks that stay ([`Split::keep`]). Where the party
/// was the first writer, the longest-standing other writer takes the row.
pub fn release(
    tx: &Transaction<'_>,
    party: Party<'_>,
    ids: &[i64],
    actor: &str,
) -> Result<(), SupportError> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut touched: HashSet<i64> = HashSet::new();
    for &id in ids {
        let was_first = if let Some((col, value)) = party.key() {
            tx.execute(
                &format!("DELETE FROM knowledge_support WHERE knowledge_id = ?1 AND {col} = ?2"),
                params![id, value],
            )?;
            tx.query_row(
                &format!("SELECT {col} IS ?2 FROM knowledge WHERE id = ?1"),
                params![id, value],
                |r| r.get::<_, bool>(0),
            )?
        } else {
            true
        };
        if was_first {
            promote_next(tx, id)?;
            // The graph edges came with the withdrawn writer's call or
            // document; a later writer's were never stored. An edge stays only
            // when ANOTHER text states it. Same reach as the purge core: an
            // entity name can itself be personal data.
            crate::service::edge_support::withdraw_chunk(tx, id, &mut touched)?;
        }
    }
    crate::service::purge::sweep_orphan_entities(tx, &touched)?;
    settle_documents(tx, actor)?;
    audit(
        tx,
        crate::audit::AuditKind::Reconcile,
        actor,
        &format!("knowledge_support:{ids:?}"),
        &format!("writer_withdrawn:kept={}", ids.len()),
    )
}

/// Move the next writer onto the `knowledge` row and drop its support row.
/// Having none is an error, not a no-op: the caller only passes chunks that
/// [`split`] said to keep, and returning quietly would leave the withdrawn
/// writer's name on the row.
fn promote_next(tx: &Transaction<'_>, id: i64) -> Result<(), SupportError> {
    let (support_id, owner, scope, title, heading): (
        i64,
        Option<String>,
        String,
        Option<String>,
        Option<String>,
    ) = tx
        .query_row(
            "SELECT id, owner, access_scope, title, heading_path
               FROM knowledge_support WHERE knowledge_id = ?1 ORDER BY id LIMIT 1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?
        .ok_or_else(|| {
            SupportError::Database(format!("chunk {id} has no other writer to take it"))
        })?;
    let (content, domain): (String, String) = tx.query_row(
        "SELECT content, domain FROM knowledge WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    // Both are functions of columns that just changed: the PII flag covers
    // title and heading as well as content, and the governance hash covers
    // owner and scope.
    let pii = crate::gate::pii_flag(title.as_deref().unwrap_or(""), &content)
        || crate::gate::pii_flag(heading.as_deref().unwrap_or(""), "");
    let governance = crate::service::ingest::governance_hash(owner.as_deref(), &scope, &domain);
    tx.execute(
        "UPDATE knowledge SET
             owner = s.owner, access_scope = s.access_scope, governance_hash = ?3, pii = ?4,
             source_id = s.source_id, revision_id = s.revision_id, title = s.title,
             source = s.source, source_path = NULL, document_id = s.document_id,
             chunk_index = s.chunk_index, heading_path = s.heading_path,
             line_start = s.line_start, line_end = s.line_end, origin = s.origin,
             authority = s.authority, observed_at = s.observed_at, expires_at = s.expires_at,
             lawful_basis = s.lawful_basis, purpose = s.purpose, ump_meta = s.ump_meta,
             scholar_meta = s.scholar_meta, flagged = MAX(knowledge.flagged, s.flagged)
           FROM knowledge_support s
          WHERE knowledge.id = ?1 AND s.id = ?2",
        params![id, support_id, governance, pii],
    )?;
    tx.execute("DELETE FROM knowledge_support WHERE id = ?1", [support_id])?;
    Ok(())
}

/// Whether the store still holds any text of a `documents` row: some chunk names
/// the document's source, as first writer or a further one. The duplicate check
/// (`ingest_document::find_document_by_sha`) and [`settle_documents`]
/// share it, so the two cannot disagree.
pub(crate) const DOCUMENT_IS_STATED: &str = "EXISTS(SELECT 1 FROM sources s
             WHERE s.uri = 'document://' || documents.sha256
               AND (EXISTS(SELECT 1 FROM knowledge WHERE source_id = s.id)
                 OR EXISTS(SELECT 1 FROM knowledge_support WHERE source_id = s.id)))";

/// Everyone who states a chunk of the `documents` row at hand, in the order
/// [`promote_next`] hands it on. The source is matched inside each half so both
/// use their `source_id` index; outside, SQLite scans all of `knowledge`.
const DOCUMENT_WRITERS: &str = "(SELECT owner, title, 0 AS further, id FROM knowledge
          WHERE source_id = (SELECT id FROM sources
                              WHERE uri = 'document://' || documents.sha256)
         UNION ALL
         SELECT owner, title, 1, id FROM knowledge_support
          WHERE source_id = (SELECT id FROM sources
                              WHERE uri = 'document://' || documents.sha256))";

/// Bring the `documents` rows in line with the chunks a withdrawal left. Every
/// withdrawal calls this last, in its own transaction.
///
/// - A row whose text is gone is deleted. It would answer `duplicate` for a PDF
///   the store no longer holds, and it names whoever was withdrawn.
/// - A row whose text is stored, but no longer by the sender it names, takes
///   the next sender's owner and title (the PDF's digest if they gave none).
///
/// A chunk kept by a legal hold still names its sender, so it changes nothing.
pub fn settle_documents(tx: &Transaction<'_>, actor: &str) -> Result<(), SupportError> {
    let dropped = tx.execute(
        &format!("DELETE FROM documents WHERE NOT {DOCUMENT_IS_STATED}"),
        [],
    )?;
    // Every row left has a writer, so the inner SELECT always finds one.
    let passed_on = tx.execute(
        &format!(
            "UPDATE documents SET (owner, title) =
                 (SELECT w.owner, COALESCE(w.title, documents.sha256)
                    FROM {DOCUMENT_WRITERS} w ORDER BY w.further, w.id LIMIT 1)
              WHERE NOT EXISTS(
                  SELECT 1 FROM {DOCUMENT_WRITERS} w WHERE w.owner IS documents.owner)"
        ),
        [],
    )?;
    for (what, rows) in [("dropped", dropped), ("passed_on", passed_on)] {
        if rows > 0 {
            audit(
                tx,
                crate::audit::AuditKind::Reconcile,
                actor,
                "documents",
                &format!("document_rows_{what}:{rows}"),
            )?;
        }
    }
    Ok(())
}

/// Stamp a document's scholarly provenance on every chunk it states, including
/// the ones where it is an additional writer. Without the second half a
/// retraction would be lost the moment that document took the row over.
pub fn set_scholar_meta(
    tx: &Transaction<'_>,
    document_id: &str,
    meta: &str,
) -> rusqlite::Result<()> {
    for table in ["knowledge", "knowledge_support"] {
        tx.execute(
            &format!("UPDATE {table} SET scholar_meta = ?1 WHERE document_id = ?2"),
            params![meta, document_id],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::types::Value;

    fn db() -> Connection {
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut conn = Connection::open_in_memory().expect("db");
        crate::migration::run_migration(&mut conn, 1).expect("migration");
        conn
    }

    fn chunk(tx: &Transaction<'_>, content: &str, owner: Option<&str>) -> i64 {
        tx.execute(
            "INSERT INTO knowledge(content, content_hash, owner, title) VALUES (?1, ?1, ?2, ?2)",
            params![content, owner],
        )
        .unwrap();
        tx.last_insert_rowid()
    }

    fn by(owner: &str) -> Writer<'_> {
        Writer {
            owner: Some(owner),
            title: Some(owner),
            ..Default::default()
        }
    }

    fn owner_of(tx: &Transaction<'_>, id: i64) -> Option<String> {
        tx.query_row("SELECT owner FROM knowledge WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .unwrap()
    }

    fn count(tx: &Transaction<'_>, sql: &str) -> i64 {
        tx.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// One row per distinct writer: the row's own writer and a retry add
    /// nothing, and an anonymous writer is never a reason to keep a chunk.
    #[test]
    fn record_names_each_other_writer_once() {
        let mut conn = db();
        let tx = conn.transaction().unwrap();
        let id = chunk(&tx, "shared", Some("alice"));
        assert!(
            !record_writer(&tx, id, &by("alice")).unwrap(),
            "already the writer"
        );
        assert!(
            !record_writer(&tx, id, &Writer::default()).unwrap(),
            "anonymous"
        );
        assert!(record_writer(&tx, id, &by("bob")).unwrap());
        assert!(
            !record_writer(&tx, id, &by("bob")).unwrap(),
            "a retry is free"
        );
        assert_eq!(count(&tx, "SELECT COUNT(*) FROM knowledge_support"), 1);
        // Schema-level backstop for a writer that bypasses `record_writer`.
        tx.execute(
            "INSERT INTO knowledge_support(knowledge_id) VALUES (?1)",
            [id],
        )
        .expect_err("the CHECK refuses a writer naming neither source nor owner");
        // Evidence rides the same transaction, once per write that landed.
        assert_eq!(
            count(
                &tx,
                "SELECT COUNT(*) FROM audit_events WHERE kind = 'ingest'"
            ),
            1
        );
    }

    #[test]
    fn split_keeps_exactly_what_somebody_else_states() {
        let mut conn = db();
        let tx = conn.transaction().unwrap();
        let alone = chunk(&tx, "alice only", Some("alice"));
        let shared = chunk(&tx, "alice then bob", Some("alice"));
        record_writer(&tx, shared, &by("bob")).unwrap();
        let second = chunk(&tx, "bob then alice", Some("bob"));
        record_writer(&tx, second, &by("alice")).unwrap();
        // alice twice over (typed it, and sent it in a document): one person.
        let twice = chunk(&tx, "alice twice", Some("alice"));
        let src = crate::sources::upsert_source(&tx, "document://x", "document", None).unwrap();
        record_writer(
            &tx,
            twice,
            &Writer {
                source_id: Some(src),
                ..by("alice")
            },
        )
        .unwrap();

        let alice = Party::Owner("alice");
        let ids = chunk_ids(&tx, alice).unwrap();
        assert_eq!(ids, vec![alone, shared, second, twice]);
        let s = split(&tx, alice, &ids).unwrap();
        assert_eq!(s.delete, vec![alone, twice]);
        assert_eq!(s.keep, vec![shared, second]);
        // The document goes, her own typed statement of the same text stays.
        let s = split(&tx, Party::Source(src), &[twice]).unwrap();
        assert_eq!(s.keep, vec![twice]);
        // Lineage asks only whether anybody else is recorded.
        let s = split(&tx, Party::FirstWriter, &ids).unwrap();
        assert_eq!(s.delete, vec![alone]);
    }

    /// A PDF two people sent is stored until the second one is withdrawn too.
    /// The row names the first sender only while some text is still in their
    /// name (a page a legal hold froze), and each change leaves its evidence.
    #[test]
    fn a_document_row_follows_its_senders() {
        let mut conn = db();
        let tx = conn.transaction().unwrap();
        tx.execute(
            "INSERT INTO documents(sha256, title, tier, extractor, extractor_version, pages,
                                   source, owner, extracted_utc, markdown_sha256)
             VALUES ('abc', 'alice', 'text-layer', 'x', '1', 1, 'document', 'alice', 'now', 'm')",
            [],
        )
        .unwrap();
        let uri = "document://abc";
        let src = crate::sources::upsert_source(&tx, uri, "document", None).unwrap();
        let pages = ["page one", "page two"].map(|text| {
            let id = chunk(&tx, text, Some("alice"));
            tx.execute(
                "UPDATE knowledge SET source_id = ?1 WHERE id = ?2",
                [src, id],
            )
            .unwrap();
            id
        });
        record_same_document(&tx, uri, Some("bob"), "bob's copy", "imported").unwrap();
        let named = || -> (String, String) {
            tx.query_row("SELECT owner, title FROM documents", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap()
        };
        let audited = "SELECT COUNT(*) FROM audit_events WHERE kind = 'reconcile'";

        release(&tx, Party::Owner("alice"), &pages[..1], "api").unwrap();
        assert_eq!(
            named(),
            ("alice".into(), "alice".into()),
            "page two is hers"
        );
        let before = count(&tx, audited);
        release(&tx, Party::Owner("alice"), &pages[1..], "api").unwrap();
        assert_eq!(named(), ("bob".into(), "bob's copy".into()));
        assert_eq!(count(&tx, audited), before + 2, "the row and the release");

        let bob = Party::Owner("bob");
        assert_eq!(split(&tx, bob, &pages).unwrap().delete, pages);
        let before = count(&tx, audited);
        crate::service::purge::purge_chunk_ids(&tx, &pages, 0, "explicit", None).unwrap();
        assert_eq!(count(&tx, "SELECT COUNT(*) FROM documents"), 0);
        assert_eq!(count(&tx, audited), before + 1);
    }

    /// Schema-driven: every writer column of `knowledge_support` lands on the
    /// `knowledge` row. A column added to the table but not to the promotion
    /// fails here by name, instead of leaving the withdrawn writer's value.
    #[test]
    fn promotion_moves_every_writer_column() {
        let mut conn = db();
        let tx = conn.transaction().unwrap();
        let id = chunk(&tx, "shared", Some("alice"));
        tx.execute(
            "UPDATE knowledge SET source_path = '/alice/notes.md', heading_path = 'alice',
                    ump_meta = 'alice', purpose = 'alice', lawful_basis = 'alice',
                    scholar_meta = 'alice', document_id = 'alice', origin = 'alice'
              WHERE id = ?1",
            [id],
        )
        .unwrap();
        let sid = crate::sources::upsert_source(&tx, "document://b", "document", None).unwrap();
        let rid = crate::sources::upsert_revision(&tx, sid, "r", None, 1, 1)
            .unwrap()
            .id();
        record_writer(
            &tx,
            id,
            &Writer {
                owner: Some("bob"),
                source_id: Some(sid),
                revision_id: Some(rid),
                title: Some("reach bob@example.com"),
                source: Some("document"),
                document_id: Some("sha-b"),
                chunk_index: Some(3),
                heading_path: Some("Page 4"),
                line_start: Some(5),
                line_end: Some(6),
                origin: Some("imported"),
                access_scope: Some("team"),
                authority: Some(0.5),
                observed_at: Some("2026-01-02T03:04:05+00:00"),
                expires_at: Some(7),
                lawful_basis: Some("consent"),
                purpose: Some("support"),
                ump_meta: Some("{}"),
                scholar_meta: Some("{\"retracted\":true}"),
                flagged: true,
            },
        )
        .unwrap();
        let columns: Vec<String> = tx
            .prepare("SELECT name FROM pragma_table_info('knowledge_support')")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<String>>>()
            .unwrap()
            .into_iter()
            .filter(|c| c != "id" && c != "knowledge_id")
            .collect();
        assert!(columns.len() >= 20, "the scan read the real table");
        let read = |table: &str, key: &str, col: &str| -> Value {
            tx.query_row(
                &format!("SELECT {col} FROM {table} WHERE {key} = ?1"),
                [id],
                |r| r.get(0),
            )
            .unwrap()
        };
        let wanted: Vec<Value> = columns
            .iter()
            .map(|c| read("knowledge_support", "knowledge_id", c))
            .collect();

        release(&tx, Party::Owner("alice"), &[id], "dpo").unwrap();

        for (col, want) in columns.iter().zip(&wanted) {
            assert_ne!(*want, Value::Null, "{col}: the fixture must set it");
            assert_eq!(read("knowledge", "id", col), *want, "{col} must move");
        }
        assert_eq!(read("knowledge", "id", "source_path"), Value::Null);
        // Both derived columns follow: the new title carries an address, and
        // the governance scan would report a stale hash as tampering.
        assert_eq!(read("knowledge", "id", "pii"), Value::Integer(1));
        assert_eq!(
            read("knowledge", "id", "governance_hash"),
            Value::Text(crate::service::ingest::governance_hash(
                Some("bob"),
                "team",
                "global"
            ))
        );
        assert_eq!(count(&tx, "SELECT COUNT(*) FROM knowledge_support"), 0);
        // The index follows the new title and forgets the old one.
        let hits = |q: &str| -> i64 {
            tx.query_row(
                "SELECT COUNT(*) FROM knowledge_fts WHERE knowledge_fts MATCH ?1",
                [q],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!((hits("title:alice"), hits("title:reach")), (0, 1));
    }

    /// A withdrawal never releases a quarantined chunk, even to a writer whose
    /// own copy passed the screen.
    #[test]
    fn promotion_never_clears_a_flag() {
        let mut conn = db();
        let tx = conn.transaction().unwrap();
        let id = chunk(&tx, "shared", Some("alice"));
        tx.execute("UPDATE knowledge SET flagged = 1 WHERE id = ?1", [id])
            .unwrap();
        record_writer(&tx, id, &by("bob")).unwrap();
        release(&tx, Party::Owner("alice"), &[id], "api").unwrap();
        assert_eq!(owner_of(&tx, id).as_deref(), Some("bob"));
        assert_eq!(count(&tx, "SELECT flagged FROM knowledge"), 1);
    }

    /// Writers take over oldest first, and the graph edges the first writer
    /// brought go with them (an entity name can itself be personal data).
    /// Taking an additional writer off touches neither.
    #[test]
    fn release_hands_on_in_order_and_drops_the_first_writers_edges() {
        let mut conn = db();
        let tx = conn.transaction().unwrap();
        let id = chunk(&tx, "shared", Some("alice"));
        tx.execute_batch(&format!(
            "INSERT INTO entities(id, name) VALUES (1, 'alice private'), (2, 'fuel');
             INSERT INTO relationships(from_entity_id, to_entity_id, relation_type, knowledge_id)
                 VALUES (1, 2, 'stores', {id});"
        ))
        .unwrap();
        for owner in ["bob", "carol", "dave"] {
            record_writer(&tx, id, &by(owner)).unwrap();
        }
        release(&tx, Party::Owner("carol"), &[id], "api").unwrap();
        assert_eq!(owner_of(&tx, id).as_deref(), Some("alice"));
        assert_eq!(count(&tx, "SELECT COUNT(*) FROM relationships"), 1);
        release(&tx, Party::Owner("alice"), &[id], "api").unwrap();
        assert_eq!(owner_of(&tx, id).as_deref(), Some("bob"));
        assert_eq!(count(&tx, "SELECT COUNT(*) FROM relationships"), 0);
        assert_eq!(count(&tx, "SELECT COUNT(*) FROM entities"), 0);
        release(&tx, Party::Owner("bob"), &[id], "api").unwrap();
        assert_eq!(owner_of(&tx, id).as_deref(), Some("dave"));
        // Nobody is left to take it: an error, never a silent leftover name.
        release(&tx, Party::Owner("dave"), &[id], "api").unwrap_err();
    }

    /// The same bytes sent by somebody new: they are named on every chunk the
    /// document states, including one where it is not the first writer.
    #[test]
    fn a_second_sender_of_the_same_document_is_named_on_all_its_chunks() {
        let mut conn = db();
        let tx = conn.transaction().unwrap();
        let sid = crate::sources::upsert_source(&tx, "document://d", "document", None).unwrap();
        let own = chunk(&tx, "its own page", Some("alice"));
        tx.execute(
            "UPDATE knowledge SET source_id = ?1, document_id = 'd', chunk_index = 2 WHERE id = ?2",
            params![sid, own],
        )
        .unwrap();
        let other = chunk(&tx, "a page carol typed first", Some("carol"));
        let doc = Writer {
            source_id: Some(sid),
            document_id: Some("d"),
            chunk_index: Some(4),
            ..by("alice")
        };
        record_writer(&tx, other, &doc).unwrap();
        let send = |owner: Option<&str>| {
            record_same_document(&tx, "document://d", owner, "Bob's copy", "imported").unwrap()
        };
        assert_eq!(send(Some("alice")), 0, "already named");
        assert_eq!(send(None), 0, "anonymous");
        assert_eq!(send(Some("bob")), 2);
        assert_eq!(send(Some("bob")), 0, "a retry is free");
        let positions: Vec<(i64, String, i64)> = tx
            .prepare(
                "SELECT knowledge_id, document_id, chunk_index FROM knowledge_support
                  WHERE owner = 'bob' ORDER BY knowledge_id",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            positions,
            vec![(own, "d".to_string(), 2), (other, "d".to_string(), 4)]
        );
        assert_eq!(
            split(&tx, Party::Owner("alice"), &[own]).unwrap().keep,
            vec![own]
        );
    }

    /// The retraction flag of a document reaches the chunks where it is only
    /// an additional writer, so it is not lost when that document takes over.
    #[test]
    fn scholar_meta_reaches_both_tables() {
        let mut conn = db();
        let tx = conn.transaction().unwrap();
        let id = chunk(&tx, "shared", Some("alice"));
        let paper = Writer {
            document_id: Some("paper"),
            ..by("bob")
        };
        record_writer(&tx, id, &paper).unwrap();
        set_scholar_meta(&tx, "paper", "{\"retracted\":true}").unwrap();
        release(&tx, Party::Owner("alice"), &[id], "api").unwrap();
        let meta: String = tx
            .query_row("SELECT scholar_meta FROM knowledge", [], |r| r.get(0))
            .unwrap();
        assert_eq!(meta, "{\"retracted\":true}");
    }
}
