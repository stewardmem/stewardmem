//! Reindex candidate selection — the ONE query feeding every re-embed
//! loop (`POST /reindex`, the profile-switch path in `bootstrap`).
//! Quarantined rows are excluded: they hold no vector by the ingest gate,
//! and re-embedding them would resurrect the shadowing the gate removed
//! (re-approval regenerates through the edit path).

use std::ops::ControlFlow;

use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use zerocopy::IntoBytes;

pub const REPORT_EVERY: usize = 64;

/// Ids + content eligible for (re-)embedding, in row-id order.
pub fn reindex_candidate_ids(conn: &Connection) -> rusqlite::Result<Vec<(i64, String)>> {
    let mut stmt =
        conn.prepare("SELECT id, content FROM knowledge WHERE flagged = 0 ORDER BY id")?;
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

/// Replace the vector of one text (vec0 has no UPSERT). The text may have been
/// deleted while it was being embedded; then nothing is written, because a
/// vector without a text blocks its id for good: text ids are handed out again,
/// and the next text to get this one would be refused. Returns whether a vector
/// was written.
pub fn replace_vector(conn: &Connection, id: i64, vector: &[u8]) -> rusqlite::Result<bool> {
    conn.execute("DELETE FROM vec_knowledge WHERE knowledge_id = ?1", [id])?;
    let written = conn.execute(
        "INSERT INTO vec_knowledge(knowledge_id, embedding_int8, embedding_bit, source, created_at)
         SELECT id, vec_quantize_int8(?2, 'unit'), vec_quantize_binary(?2),
                COALESCE(source, 'manual'), datetime('now')
           FROM knowledge WHERE id = ?1",
        params![id, vector],
    )?;
    Ok(written > 0)
}

pub fn reindex_all(
    conn: &Connection,
    model: &dyn crate::embed::Embedder,
    progress: &dyn Fn(usize, usize) -> ControlFlow<()>,
) -> rusqlite::Result<(usize, usize)> {
    let texts = reindex_candidate_ids(conn)?;
    let (mut reembedded, mut skipped) = (0, 0);
    for (at, (id, content)) in texts.iter().enumerate() {
        if at % REPORT_EVERY == 0 && progress(at, texts.len()).is_break() {
            return Ok((reembedded, skipped));
        }
        let vector = model.encode_one(content);
        if vector.is_empty() {
            skipped += 1;
            continue;
        }
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        replace_vector(&tx, *id, vector.as_bytes())?;
        tx.commit()?;
        reembedded += 1;
    }
    Ok((reembedded, skipped))
}

/// Delete every vector whose text is gone (see [`replace_vector`] for what one
/// does). Runs at each start, for leftovers of earlier versions. Returns how
/// many went.
pub fn drop_leftover_vectors(conn: &Connection) -> rusqlite::Result<usize> {
    let ids: Vec<i64> = conn
        .prepare(
            "SELECT knowledge_id FROM vec_knowledge
              WHERE knowledge_id NOT IN (SELECT id FROM knowledge)",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in &ids {
        conn.execute("DELETE FROM vec_knowledge WHERE knowledge_id = ?1", [id])?;
    }
    Ok(ids.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A leftover vector sits on the id the next text gets, so every new text is
    /// refused. The next start clears it, and a re-index that lost its text to a
    /// delete does not leave one.
    #[test]
    fn a_vector_without_a_text_does_not_block_new_texts() {
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut conn = Connection::open_in_memory().unwrap();
        crate::migration::run_migration(&mut conn, 1).unwrap();
        let vector: Vec<u8> = [0.5f32; 512].iter().flat_map(|f| f.to_le_bytes()).collect();
        let add = |conn: &Connection, text: &str| -> rusqlite::Result<i64> {
            conn.execute(
                "INSERT INTO knowledge(content, content_hash) VALUES (?1, ?1)",
                [text],
            )?;
            let id = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO vec_knowledge(knowledge_id, embedding_int8, embedding_bit, source, created_at)
                 VALUES (?1, vec_quantize_int8(?2, 'unit'), vec_quantize_binary(?2), 'manual', datetime('now'))",
                params![id, vector],
            )?;
            Ok(id)
        };
        let vectors = |conn: &Connection| -> i64 {
            conn.query_row("SELECT COUNT(*) FROM vec_knowledge", [], |r| r.get(0))
                .unwrap()
        };
        let kept = add(&conn, "kept").unwrap();
        let gone = add(&conn, "gone").unwrap();
        conn.execute("DELETE FROM knowledge WHERE id = ?1", [gone])
            .unwrap();
        let refused = add(&conn, "next").unwrap_err().to_string();
        assert!(refused.contains("UNIQUE"), "{refused}");
        conn.execute("DELETE FROM knowledge WHERE content = 'next'", [])
            .unwrap();

        crate::migration::run_migration(&mut conn, 1).unwrap();
        assert_eq!(vectors(&conn), 1, "only the leftover went");
        assert!(!replace_vector(&conn, gone, &vector).unwrap());
        assert!(replace_vector(&conn, kept, &vector).unwrap());
        assert_eq!(vectors(&conn), 1);
        assert_eq!(add(&conn, "next").unwrap(), gone, "the id is used again");
    }

    struct Flat;

    impl crate::embed::Embedder for Flat {
        fn encode(&self, texts: &[&str]) -> Vec<Vec<f32>> {
            let width = |text: &&str| if *text == "nothing" { 0 } else { 512 };
            texts.iter().map(|text| vec![0.5; width(text)]).collect()
        }

        fn model_id(&self) -> &str {
            "test/flat"
        }
    }

    #[test]
    fn a_reindex_reports_every_64_texts_and_stops_when_told() {
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut conn = Connection::open_in_memory().expect("memory store");
        crate::migration::run_migration(&mut conn, 1).expect("migration");
        for n in 0..130 {
            let text = if n == 3 {
                "nothing".to_owned()
            } else {
                format!("text {n}")
            };
            conn.execute(
                "INSERT INTO knowledge(content, content_hash) VALUES (?1, ?1)",
                [text],
            )
            .expect("text");
        }
        let heard = std::cell::RefCell::new(Vec::new());
        let hear = |stop_at: usize| {
            let heard = &heard;
            move |done: usize, total: usize| {
                heard.borrow_mut().push((done, total));
                if done == stop_at {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            }
        };
        let all = reindex_all(&conn, &Flat, &hear(usize::MAX)).expect("reindex");
        assert_eq!(all, (129, 1));
        assert_eq!(heard.take(), [(0, 130), (64, 130), (128, 130)]);
        let stopped = reindex_all(&conn, &Flat, &hear(64)).expect("reindex");
        assert_eq!(stopped, (63, 1));
        assert_eq!(heard.take(), [(0, 130), (64, 130)]);
    }

    fn flagged_db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE knowledge(id INTEGER PRIMARY KEY, content TEXT, flagged INTEGER NOT NULL DEFAULT 0);",
        )
        .unwrap();
        c.execute(
            "INSERT INTO knowledge(id, content, flagged) VALUES (1, 'clean', 0), (2, 'plant', 1)",
            [],
        )
        .unwrap();
        c
    }

    #[test]
    fn reindex_candidates_exclude_quarantined() {
        let ids = reindex_candidate_ids(&flagged_db()).unwrap();
        assert_eq!(ids, vec![(1, "clean".to_string())]);
    }
}
