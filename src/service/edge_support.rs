//! Which texts state a graph edge: the edge half of [`super::chunk_support`].
//!
//! The graph keeps one current `relationships` row per (from, to, type). That
//! row names one text in `knowledge_id`, the FIRST that stated the edge. Before
//! this module a later text stating the same edge left no trace, so deleting
//! the first text deleted an edge the second one still states.
//!
//! OWNS `relationship_support`, the table of ADDITIONAL texts:
//! - [`state_edge`] and [`record_statement`]: a write that meets an edge the
//!   graph already holds names its text beside the first;
//! - [`withdraw_chunk`]: take one text out of the graph. Its edges pass to the
//!   next text that states them, with THAT text's dates, and an edge nobody
//!   else states is deleted.
//!
//! A statement belongs to a TEXT, and a text's edges to its first writer: a
//! duplicate text stores no edges. So when a shared chunk passes to its next
//! writer, [`super::chunk_support::release`] withdraws the chunk here too. Only
//! ANOTHER text keeps an edge alive through that.
//!
//! Versions. A text that gives an edge other dates closes the current version
//! and opens its own (`graph_supersede`). When the last text behind the open
//! version goes, the newest version a text still states is opened again, as if
//! the withdrawn correction had never been sent. A version no text stands
//! behind (`knowledge_id` NULL, left by builds before this table) is not.
//!
//! The caller owns the transaction, the legal-hold check, and the sweep of the
//! entities in `affected` ([`super::purge::sweep_orphan_entities`]).

use rusqlite::{OptionalExtension, Transaction, params};
use std::collections::HashSet;

use super::chunk_support::{SupportError, audit};

/// When a text says the edge holds: `(valid_at, invalid_at)`.
pub type Window<'a> = (Option<&'a str>, Option<&'a str>);

/// One version of an edge, as a text states it. `created_at` defaults to now;
/// a `superseded_at` makes it a closed version (only an import brings those).
#[derive(Debug, Clone, Copy)]
pub struct Edge<'a> {
    pub from: i64,
    pub to: i64,
    pub kind: &'a str,
    pub window: Window<'a>,
    pub created_at: Option<&'a str>,
    pub superseded_at: Option<&'a str>,
}

/// What [`state_edge`] did. Either way it names the edge's row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stated {
    Inserted(i64),
    /// The graph already held the edge; the text is recorded beside the first.
    Existing(i64),
}

/// Write `edge` as stated by `chunk_id`, or record the text beside the one
/// that stated it first. Never supersedes: a caller with dates of its own to
/// defend goes through `graph_supersede::resolve_edge_insert`.
pub fn state_edge(
    tx: &Transaction<'_>,
    edge: &Edge<'_>,
    chunk_id: i64,
) -> Result<Stated, SupportError> {
    let open: Option<i64> = if edge.superseded_at.is_some() {
        None
    } else {
        tx.query_row(
            "SELECT id FROM relationships
              WHERE from_entity_id = ?1 AND to_entity_id = ?2 AND relation_type = ?3
                AND superseded_at IS NULL",
            params![edge.from, edge.to, edge.kind],
            |r| r.get(0),
        )
        .optional()?
    };
    if let Some(id) = open {
        record_statement(tx, id, chunk_id, edge.window)?;
        return Ok(Stated::Existing(id));
    }
    tx.execute(
        "INSERT INTO relationships
           (from_entity_id, to_entity_id, relation_type, knowledge_id,
            valid_at, invalid_at, created_at, superseded_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, COALESCE(?7, CURRENT_TIMESTAMP), ?8)",
        params![
            edge.from,
            edge.to,
            edge.kind,
            chunk_id,
            edge.window.0,
            edge.window.1,
            edge.created_at,
            edge.superseded_at
        ],
    )?;
    Ok(Stated::Inserted(tx.last_insert_rowid()))
}

/// Record that `chunk_id` also states `edge_id`. Returns whether anything was
/// written: a text the edge already names adds nothing, so a retry is free.
/// An edge whose own text is long gone takes this one as its first.
pub fn record_statement(
    tx: &Transaction<'_>,
    edge_id: i64,
    chunk_id: i64,
    window: Window<'_>,
) -> Result<bool, SupportError> {
    let adopted = tx.execute(
        "UPDATE relationships SET knowledge_id = ?2, valid_at = ?3, invalid_at = ?4
          WHERE id = ?1 AND knowledge_id IS NULL",
        params![edge_id, chunk_id, window.0, window.1],
    )?;
    let written = adopted
        + tx.execute(
            "INSERT INTO relationship_support(relationship_id, knowledge_id, valid_at, invalid_at)
             SELECT id, ?2, ?3, ?4 FROM relationships WHERE id = ?1 AND knowledge_id <> ?2
             ON CONFLICT DO NOTHING",
            params![edge_id, chunk_id, window.0, window.1],
        )?;
    if written > 0 {
        audit(
            tx,
            crate::audit::AuditKind::Ingest,
            "api",
            &format!("relationship_support:{edge_id}"),
            "edge_statement_recorded",
        )?;
    }
    Ok(written > 0)
}

/// Record that `chunk_id` states an edge the graph ALREADY holds, by name. For a
/// text stored before statements were recorded, when its file is sent again. An
/// edge the graph does not hold is not created: it may have been removed on
/// purpose. A flagged text states nothing. Returns whether anything was written.
pub fn restate_edge(
    tx: &Transaction<'_>,
    (kind, from, to): (&str, &str, &str),
    chunk_id: i64,
) -> Result<bool, SupportError> {
    let held: Option<i64> = tx
        .query_row(
            "SELECT r.id FROM relationships r
               JOIN entities a ON a.id = r.from_entity_id
               JOIN entities b ON b.id = r.to_entity_id
              WHERE a.name = ?1 AND b.name = ?2 AND r.relation_type = ?3
                AND r.superseded_at IS NULL
                AND EXISTS(SELECT 1 FROM knowledge WHERE id = ?4 AND flagged = 0)",
            params![from, to, kind, chunk_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(id) = held else { return Ok(false) };
    record_statement(tx, id, chunk_id, (None, None))
}

/// Take `chunk_id` out of the graph: every edge it states passes to the next
/// text that states it, or is deleted when there is none. Call it BEFORE the
/// `knowledge` row goes (its FK would blank the edge's text instead). Adds the
/// entities of deleted edges to `affected`; returns how many edges went.
pub fn withdraw_chunk(
    tx: &Transaction<'_>,
    chunk_id: i64,
    affected: &mut HashSet<i64>,
) -> Result<usize, SupportError> {
    tx.execute(
        "DELETE FROM relationship_support WHERE knowledge_id = ?1",
        [chunk_id],
    )?;
    let edges: Vec<(i64, i64, i64, String, bool)> = tx
        .prepare(
            "SELECT id, from_entity_id, to_entity_id, relation_type, superseded_at IS NULL
               FROM relationships WHERE knowledge_id = ?1 ORDER BY id",
        )?
        .query_map([chunk_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<rusqlite::Result<_>>()?;

    let mut deleted = 0usize;
    let mut handed_on = 0usize;
    let mut closed: Vec<(i64, i64, String)> = Vec::new();
    for (id, from, to, kind, was_open) in edges {
        let next: Option<i64> = tx
            .query_row(
                "SELECT id FROM relationship_support WHERE relationship_id = ?1
                  ORDER BY id LIMIT 1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(statement) = next {
            tx.execute(
                "UPDATE relationships
                    SET knowledge_id = s.knowledge_id, valid_at = s.valid_at,
                        invalid_at = s.invalid_at
                   FROM relationship_support s
                  WHERE relationships.id = ?1 AND s.id = ?2",
                params![id, statement],
            )?;
            tx.execute(
                "DELETE FROM relationship_support WHERE id = ?1",
                [statement],
            )?;
            handed_on += 1;
        } else {
            tx.execute("DELETE FROM relationships WHERE id = ?1", [id])?;
            affected.extend([from, to]);
            deleted += 1;
            if was_open {
                closed.push((from, to, kind));
            }
        }
    }
    // After the loop, so a text that stated several versions is fully out
    // before an older one is chosen.
    let mut reopened = 0usize;
    for (from, to, kind) in closed {
        reopened += tx.execute(
            "UPDATE relationships SET superseded_at = NULL
              WHERE id = (SELECT MAX(id) FROM relationships
                           WHERE from_entity_id = ?1 AND to_entity_id = ?2
                             AND relation_type = ?3 AND knowledge_id IS NOT NULL)",
            params![from, to, kind],
        )?;
    }
    if handed_on + reopened > 0 {
        audit(
            tx,
            crate::audit::AuditKind::Reconcile,
            "api",
            &format!("relationship_support:chunk:{chunk_id}"),
            &format!("edges_kept:handed_on={handed_on}:reopened={reopened}"),
        )?;
    }
    Ok(deleted)
}

/// [`withdraw_chunk`] for several texts. Returns how many edges went.
pub fn withdraw_chunks(
    tx: &Transaction<'_>,
    chunk_ids: &[i64],
    affected: &mut HashSet<i64>,
) -> Result<usize, SupportError> {
    let mut deleted = 0usize;
    for &id in chunk_ids {
        deleted += withdraw_chunk(tx, id, affected)?;
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::chunk_support::{Party, Writer, record_writer, release};
    use crate::service::ingest::{NormalizedRelation, StoreOutcome, StoreRecord, store_record};
    use rusqlite::Connection;

    fn db() -> Connection {
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut conn = Connection::open_in_memory().expect("db");
        crate::migration::run_migration(&mut conn, 1).expect("migration");
        conn
    }

    /// `owner` sends `content`, which states `pump a feeds tank b` from
    /// `valid_at` on, through the real structured ingest.
    fn state(tx: &Transaction<'_>, owner: &str, content: &str, valid_at: Option<&str>) -> i64 {
        let relations: Vec<NormalizedRelation> = vec![(
            "pump a".into(),
            "tank b".into(),
            "feeds".into(),
            valid_at.map(str::to_string),
            None,
        )];
        let record = StoreRecord {
            domain: "global",
            title: content,
            content,
            owner: Some(owner),
            strict_domain: false,
            quarantine_flagged: false,
            embedding: &[0.1; 512],
            memory_kind: None,
            assertion_kind: None,
            confidence: None,
            access_scope: None,
            expires_at: None,
            valid_from: None,
            valid_to: None,
            observed_at: None,
            ump_meta: None,
            lawful_basis: None,
            purpose: None,
            origin_context: None,
            entities: &[],
            relations: &relations,
        };
        match store_record(tx, &record).expect("store") {
            StoreOutcome::Created { id, .. } => id,
            StoreOutcome::Duplicate { .. } => panic!("the fixture texts differ"),
        }
    }

    /// The current edge as `(its text, valid_at)`.
    fn edge(conn: &Connection) -> Option<(Option<i64>, Option<String>)> {
        conn.query_row(
            "SELECT knowledge_id, valid_at FROM relationships WHERE superseded_at IS NULL",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .unwrap()
    }

    fn count(conn: &Connection, table: &str) -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    fn forget(tx: &Transaction<'_>, id: i64) {
        assert!(crate::service::forget::forget_one(tx, id, "api").unwrap());
    }

    /// Every way to remove one text: its name, and the act on (id, owner).
    type Removal = (&'static str, fn(&mut Connection, i64, &str));

    const REMOVALS: &[Removal] = &[
        ("purge by id", |conn, id, _| {
            crate::service::lifecycle::purge::purge_targets(conn, vec![id], None, 1).unwrap();
        }),
        ("DELETE /memory/{id}", |conn, id, _| {
            let tx = conn.transaction().unwrap();
            forget(&tx, id);
            tx.commit().unwrap();
        }),
        ("purge by owner", |conn, _, owner| {
            crate::service::lifecycle::purge::purge_targets(conn, vec![], Some(owner), 1).unwrap();
        }),
        ("DSAR", |conn, _, owner| {
            crate::service::dsar::run_pool(
                conn, "global", owner, "purge", false, 1_000, true, None, false, "dpo",
            )
            .unwrap();
        }),
        ("source delete", |conn, id, _| {
            let tx = conn.transaction().unwrap();
            let uri = format!("document://{id}");
            let sid = crate::sources::upsert_source(&tx, &uri, "document", None).unwrap();
            tx.execute(
                "UPDATE knowledge SET source_id = ?1 WHERE id = ?2",
                params![sid, id],
            )
            .unwrap();
            assert!(crate::sources::delete_source(&tx, sid).unwrap());
            tx.commit().unwrap();
        }),
    ];

    /// The reported bug, on every path that removes a text: an edge two texts
    /// state outlives either one and goes with the last, with its entities.
    #[test]
    fn an_edge_two_texts_state_outlives_either_and_goes_with_the_last() {
        let mut failures: Vec<String> = Vec::new();
        for (name, remove) in REMOVALS {
            for first_goes_first in [true, false] {
                let mut conn = db();
                let tx = conn.transaction().unwrap();
                let one = (state(&tx, "alice", "alice saw pump a", None), "alice");
                let two = (state(&tx, "bob", "bob saw it as well", None), "bob");
                tx.commit().unwrap();
                let (gone, left) = if first_goes_first {
                    (one, two)
                } else {
                    (two, one)
                };
                let case = format!("{name}, first_goes_first={first_goes_first}");
                remove(&mut conn, gone.0, gone.1);
                let kept = edge(&conn);
                if kept != Some((Some(left.0), None)) {
                    failures.push(format!("{case}: the other text states it, got {kept:?}"));
                }
                remove(&mut conn, left.0, left.1);
                let rest = (count(&conn, "relationships"), count(&conn, "entities"));
                if rest != (0, 0) {
                    failures.push(format!("{case}: no text states it, left {rest:?}"));
                }
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    /// Same edge, other dates: the second text opens its own version. Removing
    /// it brings the first one back; removing the first leaves the second.
    #[test]
    fn a_withdrawn_correction_reopens_the_version_it_closed() {
        let mut conn = db();
        let tx = conn.transaction().unwrap();
        let a = state(&tx, "alice", "alice", Some("2020-01-01 00:00:00"));
        let b = state(&tx, "bob", "bob", Some("2021-01-01 00:00:00"));
        let c = state(&tx, "carol", "carol", Some("2022-01-01 00:00:00"));
        let dated = |id: i64, year: &str| Some((Some(id), Some(format!("{year}-01-01 00:00:00"))));
        assert_eq!(edge(&tx), dated(c, "2022"));
        forget(&tx, b);
        assert_eq!(edge(&tx), dated(c, "2022"), "a closed version goes quietly");
        forget(&tx, c);
        assert_eq!(edge(&tx), dated(a, "2020"), "alice still says so");
        // A version no text stands behind is never brought back.
        let d = state(&tx, "dave", "dave", Some("2023-01-01 00:00:00"));
        tx.execute(
            "UPDATE relationships SET knowledge_id = NULL WHERE knowledge_id = ?1",
            [a],
        )
        .unwrap();
        forget(&tx, d);
        assert_eq!(edge(&tx), None);
    }

    /// The next text takes the edge over with its OWN dates, oldest statement
    /// first; a retry adds nothing; each record and handover is audited.
    #[test]
    fn an_edge_is_handed_on_in_order_with_the_next_texts_dates() {
        let mut conn = db();
        let tx = conn.transaction().unwrap();
        let a = state(&tx, "alice", "alice", Some("2020-01-01 00:00:00"));
        let (from, to): (i64, i64) = tx
            .query_row(
                "SELECT from_entity_id, to_entity_id FROM relationships",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let undated = Edge {
            from,
            to,
            kind: "feeds",
            window: (None, None),
            created_at: None,
            superseded_at: None,
        };
        let text = |content: &str| -> i64 {
            tx.execute(
                "INSERT INTO knowledge(content, content_hash) VALUES (?1, ?1)",
                [content],
            )
            .unwrap();
            tx.last_insert_rowid()
        };
        let (b, c) = (text("b"), text("c"));
        let before = count(&tx, "audit_events");
        for id in [b, c, b, a] {
            assert!(matches!(
                state_edge(&tx, &undated, id).unwrap(),
                Stated::Existing(_)
            ));
        }
        assert_eq!(count(&tx, "relationship_support"), 2);
        assert_eq!(count(&tx, "audit_events"), before + 2);
        let mut affected = HashSet::new();
        assert_eq!(withdraw_chunk(&tx, a, &mut affected).unwrap(), 0);
        assert_eq!(edge(&tx), Some((Some(b), None)), "not alice's date");
        assert_eq!(count(&tx, "audit_events"), before + 3);
        assert_eq!(
            withdraw_chunks(&tx, &[b, c], &mut affected).unwrap(),
            1,
            "both go in one act"
        );
        assert_eq!(affected, HashSet::from([from, to]));
    }

    /// When a shared chunk passes to its next writer, the first writer's edges
    /// go, unless another TEXT states them. The chunk's next writer is not
    /// another text.
    #[test]
    fn a_handed_on_chunk_keeps_no_edge_unless_another_text_states_it() {
        for another_text in [true, false] {
            let mut conn = db();
            let tx = conn.transaction().unwrap();
            let shared = state(&tx, "alice", "alice and bob sent this", None);
            let bob = Writer {
                owner: Some("bob"),
                ..Default::default()
            };
            record_writer(&tx, shared, &bob).unwrap();
            let other = another_text.then(|| state(&tx, "carol", "carol wrote another", None));
            release(&tx, Party::Owner("alice"), &[shared], "api").unwrap();
            assert_eq!(edge(&tx), other.map(|id| (Some(id), None)));
            let names = if another_text { 2 } else { 0 };
            assert_eq!(count(&tx, "entities"), names);
        }
        // Two of alice's texts state it and both stay with other writers:
        // handing the edge from one to the other must not save it.
        let mut conn = db();
        let tx = conn.transaction().unwrap();
        let ids = [
            state(&tx, "alice", "first", None),
            state(&tx, "alice", "second", None),
        ];
        for id in ids {
            let bob = Writer {
                owner: Some("bob"),
                ..Default::default()
            };
            record_writer(&tx, id, &bob).unwrap();
        }
        release(&tx, Party::Owner("alice"), &ids, "api").unwrap();
        assert_eq!(edge(&tx), None);
        assert_eq!(count(&tx, "knowledge"), 2);
    }

    /// An edge an older build left without a text takes the next text that
    /// states it, and from then on goes with it.
    #[test]
    fn an_edge_without_a_text_is_taken_by_the_next_that_states_it() {
        let mut conn = db();
        let tx = conn.transaction().unwrap();
        let a = state(&tx, "alice", "alice", None);
        tx.execute("UPDATE relationships SET knowledge_id = NULL", [])
            .unwrap();
        forget(&tx, a);
        let b = state(&tx, "bob", "bob", None);
        assert_eq!(edge(&tx), Some((Some(b), None)));
        forget(&tx, b);
        assert_eq!(edge(&tx), None);
    }

    /// Deleting a domain keeps an edge a text in another domain states.
    #[test]
    fn a_domain_delete_hands_the_edge_to_the_other_domain() {
        let mut conn = db();
        let tx = conn.transaction().unwrap();
        let a = state(&tx, "alice", "alice", None);
        let b = state(&tx, "bob", "bob", None);
        tx.execute("UPDATE knowledge SET domain = 'plant' WHERE id = ?1", [a])
            .unwrap();
        crate::service::domains_admin::delete_domain_data(&tx, "plant", false, None).unwrap();
        assert_eq!(edge(&tx), Some((Some(b), None)));
        crate::service::domains_admin::delete_domain_data(&tx, "global", false, None).unwrap();
        assert_eq!(edge(&tx), None);
    }

    /// A vault file and a typed note state the same edge. Changing the file so
    /// it no longer does, or replacing it, leaves the note's edge; an edge only
    /// the file stated goes with the old text.
    #[test]
    fn a_changed_vault_file_withdraws_only_its_own_statement() {
        let mut conn = db();
        let tx = conn.transaction().unwrap();
        let ingest = |path: Option<&str>, text: &str, kinds: &[&str]| -> i64 {
            let chunks = crate::chunker::chunk_markdown(text);
            let vectors = vec![vec![0.1f32; 512]; chunks.len()];
            let edges: Vec<(String, String, String)> = kinds
                .iter()
                .map(|k| (k.to_string(), "pump a".to_string(), "tank b".to_string()))
                .collect();
            crate::server::router::memory::write_markdown_ingest(
                &tx,
                &chunks,
                &vectors,
                "t",
                text,
                &path.map(str::to_string),
                &edges,
                text,
                false,
                &None,
                None,
            )
            .unwrap()
            .0
        };
        ingest(Some("/v/a.md"), "version one", &["feeds", "drains"]);
        let note = ingest(None, "a typed note", &["feeds"]);
        assert_eq!(count(&tx, "relationships"), 2, "one row per edge");
        ingest(Some("/v/a.md"), "version two", &[]);
        let left: Vec<(String, Option<i64>)> = tx
            .prepare("SELECT relation_type, knowledge_id FROM relationships")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(left, vec![("feeds".to_string(), Some(note))]);
    }

    /// A store from before statements were recorded holds a file and a note that
    /// state one edge, but names only the note. Sending the unchanged file again
    /// records it, so deleting the note keeps the edge. An edge the graph no
    /// longer holds stays gone, and a flagged file states nothing.
    #[test]
    fn an_unchanged_file_states_its_edges_again() {
        let mut conn = db();
        let tx = conn.transaction().unwrap();
        let send = |path: Option<&str>, text: &str, kinds: &[&str], flagged: bool| -> i64 {
            let chunks = crate::chunker::chunk_markdown(text);
            assert_eq!(chunks.len(), 1);
            let edges: Vec<(String, String, String)> = kinds
                .iter()
                .map(|k| (k.to_string(), "pump a".to_string(), "tank b".to_string()))
                .collect();
            crate::server::router::memory::write_markdown_ingest(
                &tx,
                &chunks,
                &[vec![0.1f32; 512]],
                "t",
                text,
                &path.map(str::to_string),
                &edges,
                text,
                flagged,
                &None,
                None,
            )
            .unwrap()
            .0
        };
        let note = send(None, "a typed note", &["feeds"], false);
        let kinds = ["feeds", "drains"];
        let file = send(Some("/v/a.md"), "the file", &kinds, false);
        tx.execute_batch(
            "DELETE FROM relationship_support;
             DELETE FROM relationships WHERE relation_type = 'drains';",
        )
        .unwrap();

        assert_eq!(send(Some("/v/a.md"), "the file", &kinds, true), file);
        assert_eq!(count(&tx, "relationship_support"), 0, "flagged");
        let audited = count(&tx, "audit_events");
        for _ in 0..2 {
            assert_eq!(send(Some("/v/a.md"), "the file", &kinds, false), file);
        }
        assert_eq!(count(&tx, "relationship_support"), 1);
        assert_eq!(count(&tx, "audit_events"), audited + 1, "written once");
        forget(&tx, note);
        assert_eq!(count(&tx, "relationships"), 1, "drains is not created");
        assert_eq!(edge(&tx), Some((Some(file), None)));
    }

    /// Neither direction of a version mismatch touches the store: this build
    /// refuses a newer stamp, and the index every older build creates at start
    /// is refused by the table that holds its name.
    #[test]
    fn a_store_is_not_opened_by_a_build_older_than_it() {
        let mut conn = db();
        let old = "CREATE UNIQUE INDEX IF NOT EXISTS idx_rels_unique ON relationships(from_entity_id, to_entity_id, relation_type)";
        let refused = conn.execute(old, []).unwrap_err().to_string();
        assert!(refused.contains("idx_rels_unique"), "{refused}");
        crate::migration::run_migration(&mut conn, 0).expect("this build still opens it");

        conn.execute_batch(
            "DROP TABLE relationship_support;
             UPDATE schema_meta SET value = '99.0.0' WHERE key = 'schema_version';",
        )
        .unwrap();
        let refused = crate::migration::run_migration(&mut conn, 0)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("99.0.0"), "{refused}");
        let stamp = crate::storage_layout::schema_version(&conn);
        assert_eq!(stamp.as_deref(), Some("99.0.0"), "not stamped back");
        let made: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 'relationship_support'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(made, 0, "refused before any write");
    }

    /// A store from before this table upgrades with every row in place, and
    /// protects what is stated from then on.
    #[test]
    fn an_older_store_upgrades_with_no_rows_lost() {
        let mut conn = db();
        let tx = conn.transaction().unwrap();
        let a = state(&tx, "alice", "alice", Some("2020-01-01 00:00:00"));
        state(&tx, "bob", "bob", Some("2021-01-01 00:00:00"));
        tx.execute_batch(
            "DROP TABLE relationship_support;
             DROP INDEX idx_rels_knowledge;
             UPDATE schema_meta SET value = '1.32.39' WHERE key = 'schema_version';",
        )
        .unwrap();
        tx.commit().unwrap();
        let dump = |conn: &Connection| -> Vec<String> {
            let mut rows = Vec::new();
            for sql in [
                "SELECT id || '|' || from_entity_id || '|' || to_entity_id || '|' || relation_type
                     || '|' || knowledge_id || '|' || valid_at || '|' || created_at
                     || '|' || COALESCE(superseded_at, '') FROM relationships ORDER BY id",
                "SELECT id || '|' || name FROM entities ORDER BY id",
                "SELECT id || '|' || content || '|' || owner FROM knowledge ORDER BY id",
            ] {
                let mut stmt = conn.prepare(sql).unwrap();
                let found = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
                rows.extend(found.map(Result::unwrap));
            }
            rows
        };
        let before = dump(&conn);
        assert_eq!(before.len(), 6, "two versions, two names, two texts");
        for _ in 0..2 {
            crate::migration::run_migration(&mut conn, 1).expect("upgrade");
            assert_eq!(dump(&conn), before);
        }
        let stamp: String = conn
            .query_row(
                "SELECT value FROM schema_meta WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stamp, crate::storage_layout::LATEST_KNOWN_SCHEMA);
        let tx = conn.transaction().unwrap();
        let c = state(&tx, "carol", "carol", Some("2021-01-01 00:00:00"));
        forget(&tx, a);
        let bob: i64 = tx
            .query_row("SELECT id FROM knowledge WHERE owner = 'bob'", [], |r| {
                r.get(0)
            })
            .unwrap();
        forget(&tx, bob);
        assert_eq!(edge(&tx).and_then(|e| e.0), Some(c));
    }

    /// A new `DELETE FROM knowledge` that forgets the graph would blank the
    /// edge's text through the FK. Every file that deletes the row withdraws
    /// the text first.
    #[test]
    fn every_path_that_deletes_a_text_withdraws_its_edges() {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        walk(&root, &mut files);
        let mut deleting = 0usize;
        for path in files {
            let source = std::fs::read_to_string(&path).unwrap();
            let production = source.split("#[cfg(test)]").next().unwrap_or_default();
            let deletes = production
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .filter(|l| {
                    l.split("DELETE FROM knowledge")
                        .nth(1)
                        .is_some_and(|rest| !rest.starts_with(['_', 's']))
                })
                .count();
            // The migration's one delete scrubs duplicates before the first
            // content-hash index exists, long before any graph edge does.
            if deletes == 0 || path.ends_with("migration.rs") {
                continue;
            }
            deleting += 1;
            let withdrawals = production.matches("withdraw_chunk").count();
            assert!(
                withdrawals > 0,
                "{} deletes a text without edge_support::withdraw_chunk",
                path.display()
            );
        }
        assert!(deleting >= 6, "the scan found the known paths: {deleting}");
    }
}
