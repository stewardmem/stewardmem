//! The embedding-space witness — ONE boot probe answering "do the query
//! embeddings this binary produces still match the vectors in this store?".
//!
//! Schema stamps cannot see this failure mode: the store is the SAME store,
//! at the SAME `embedding_dim`, written by an OLDER embedder version. When
//! the static-embedder crate moves (the 2026-12-07 refresh: model2vec-rs
//! 0.5.1 → 0.6.0) the embedding space moves under the store and the pass-1
//! vector leg silently returns nothing. This probe is the loud witness:
//! it reuses the vector leg's own match path (`search::vector_leg_match`) —
//! no second copy of the match SQL — and reports the mismatch by name.
//!
//! LOG-ONLY. No refusal, no wire surface, no schema, no timer: a probe
//! failure must never take the server down, and the operator's remediation
//! is one command (`POST /reindex` as Admin), recorded in the changelog and
//! in AGENTS.md. Called from `bootstrap` right after the boot migration,
//! where boot is still effectively single-threaded.

use crate::embed::Embedder;
use rusqlite::Connection;

/// A record counts as a match when the leg finds it by its own text with at
/// least this score (1 − distance, clamped). In the space that wrote the
/// vector the score is about 1.0; in another one the two vectors are close to
/// orthogonal, whatever the record is about.
const MATCH_SCORE_FLOOR: f32 = 0.5;

/// How many nearest neighbors the probe asks the leg for. The real recall
/// asks for far more; the probe only needs the record it asked about.
const PROBE_K: usize = 5;

const PROBE_ROWS: usize = 5;

/// One bounded wait for the background model load before giving up (the
/// BIND-FIRST law: boot must not block on the fetch — a cold cache skips the
/// probe with an info line instead of delaying the first serve).
const MODEL_READY_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// The probe's verdict, typed so the caller (bootstrap) owns the logging and
/// a unit test can pin every arm without log capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SpaceVerdict {
    /// Fresh store (no unflagged knowledge rows) — nothing to witness.
    StoreEmpty,
    /// The embedder has not finished loading within the bounded wait (cold
    /// cache) or failed; the load path already reports its own state.
    ModelNotReady(&'static str),
    /// Rows exist and the vector leg found `hits` of them by their own text —
    /// the space holds.
    Healthy { hits: usize },
    /// Rows exist but the leg found none of the asked ones by its own text —
    /// the stored vectors were written by a different embedding space.
    Mismatch { rows: i64, model_id: String },
}

/// The witness. `conn` must point at a MIGRATED store (the caller runs it
/// after the boot migration); `model` is the process embedder (the same
/// instance recall uses, so its space IS the query space).
pub(crate) fn probe_embedding_space(conn: &Connection, model: &dyn Embedder) -> SpaceVerdict {
    // Skip silently when the table is empty: a fresh store legitimately has
    // no vectors, and one whose every row is quarantined or superseded has
    // nothing the leg may match.
    let rows: i64 = match conn.query_row(
        "SELECT COUNT(*) FROM knowledge WHERE flagged = 0 AND valid_to IS NULL",
        [],
        |r| r.get(0),
    ) {
        Ok(n) => n,
        Err(e) => {
            // A store so broken the probe cannot even count must not fail the
            // boot: report it as not-ready-shaped and let the real recall path
            // surface the truth loudly.
            tracing::debug!("embedding-space probe skipped (row count failed: {e})");
            return SpaceVerdict::ModelNotReady("store unreadable");
        }
    };
    if rows == 0 {
        return SpaceVerdict::StoreEmpty;
    }

    // Bounded wait on the background load; Loading past the bound skips (the
    // BIND-FIRST law), Failed skips (the load path's own error already fired).
    let state = model.wait_until_ready(MODEL_READY_WAIT);
    if state != crate::embed::ModelState::Ready {
        return SpaceVerdict::ModelNotReady(match state {
            crate::embed::ModelState::Loading => "model still loading (probe skipped)",
            crate::embed::ModelState::Failed => "model load failed (probe skipped)",
            crate::embed::ModelState::Ready => unreachable!("checked above"),
        });
    }

    let asked = match oldest_texts(conn) {
        Ok(asked) => asked,
        Err(e) => {
            tracing::debug!("embedding-space probe skipped (row read failed: {e})");
            return SpaceVerdict::ModelNotReady("store unreadable");
        }
    };
    let filters = crate::search::SearchFilters::default();
    let (mut answered, mut hits) = (0, 0);
    for (id, text) in &asked {
        let v = model.encode_one(text);
        if v.iter().all(|x| *x == 0.0) {
            continue;
        }
        answered += 1;
        // The SAME match path recall runs (the extracted dispatch; no second
        // copy of the match SQL). Default filters: the leg's own defaults
        // (current facts, quarantined rows excluded) are exactly the store the
        // operator expects to be readable.
        match crate::search::vector_leg_match(conn, &v, PROBE_K, &filters) {
            Ok(found) => {
                let own =
                    |r: &crate::search::SearchResult| r.id == *id && r.score >= MATCH_SCORE_FLOOR;
                hits += usize::from(found.iter().any(own));
            }
            Err(e) => {
                // The leg's own error (lock contention, a corrupt vec table).
                // Not a space verdict — log at debug and skip; recall surfaces
                // it.
                tracing::debug!("embedding-space probe skipped (leg match failed: {e:#})");
                return SpaceVerdict::ModelNotReady("leg match failed");
            }
        }
    }
    if answered == 0 {
        SpaceVerdict::ModelNotReady("the model gave no vector to compare")
    } else if hits == 0 {
        SpaceVerdict::Mismatch {
            rows,
            model_id: model.model_id().to_string(),
        }
    } else {
        SpaceVerdict::Healthy { hits }
    }
}

fn oldest_texts(conn: &Connection) -> rusqlite::Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare(
        "SELECT id, content FROM knowledge
         WHERE flagged = 0 AND valid_to IS NULL ORDER BY id LIMIT ?1",
    )?;
    stmt.query_map([PROBE_ROWS as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

/// The bootstrap-side log line: the mismatch names the cause and the
/// remediation by name (the operator reads the boot log alone).
pub(crate) fn log_verdict(verdict: &SpaceVerdict) {
    match verdict {
        SpaceVerdict::StoreEmpty => {}
        SpaceVerdict::ModelNotReady(reason) => {
            tracing::info!("embedding-space probe skipped: {reason}");
        }
        SpaceVerdict::Healthy { hits } => {
            tracing::info!(
                "embedding-space probe: {hits} matching vectors — store and binary agree"
            );
        }
        SpaceVerdict::Mismatch { rows, model_id } => tracing::error!(
            "embedding-space MISMATCH: {rows} knowledge rows exist but the vector leg found \
             none of the oldest by its own text — stored vectors were written by a different embedding space than \
             this binary's ({model_id}). Run `POST /reindex` as Admin to re-embed the store."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::Embedder;

    /// A stub embedder with a FIXED vector per text: the pins control what
    /// "the leg matched" means without a real model.
    struct Fixed;
    impl Embedder for Fixed {
        fn encode(&self, texts: &[&str]) -> Vec<Vec<f32>> {
            texts.iter().map(|_| vec![0.5_f32; 512]).collect()
        }
        fn model_id(&self) -> &str {
            "test/potion-stub"
        }
    }

    /// A store state witness needs a MIGRATED store: the boot migration
    /// creates `knowledge` + `vec_knowledge` at the stub's 512 dim. The vec0
    /// extension registers BEFORE the connection opens (`sqlite3_auto_extension`
    /// applies to connections opened after it — the 1.16.7 lesson).
    fn migrated_db() -> Connection {
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut conn = Connection::open_in_memory().expect("in-memory db");
        crate::migration::run_migration_with_store_dim(&mut conn, 0, 512).expect("boot migration");
        conn
    }

    #[test]
    fn fresh_store_skips_silently() {
        let conn = migrated_db();
        let v = probe_embedding_space(&conn, &Fixed);
        assert_eq!(
            v,
            SpaceVerdict::StoreEmpty,
            "a fresh store has no vectors to witness — the probe must skip"
        );
    }

    #[test]
    fn rows_without_vectors_report_the_mismatch() {
        let conn = migrated_db();
        conn.execute(
            "INSERT INTO knowledge(id, content, flagged) VALUES (1, 'a row', 0)",
            [],
        )
        .expect("insert row");
        // No vec_knowledge row was written for it — exactly the "store holds
        // rows but the leg matches nothing above the floor" shape.
        let v = probe_embedding_space(&conn, &Fixed);
        assert_eq!(
            v,
            SpaceVerdict::Mismatch {
                rows: 1,
                model_id: "test/potion-stub".to_string()
            },
            "rows + zero usable leg hits = the embedding-space mismatch"
        );
    }

    #[test]
    fn quarantined_only_store_skips() {
        let conn = migrated_db();
        conn.execute(
            "INSERT INTO knowledge(id, content, flagged) VALUES (1, 'shadowed', 1)",
            [],
        )
        .expect("insert row");
        let v = probe_embedding_space(&conn, &Fixed);
        assert_eq!(
            v,
            SpaceVerdict::StoreEmpty,
            "quarantined rows hold no vector the leg may match — skip, not mismatch"
        );
    }

    struct Spread {
        turned: bool,
    }
    impl Embedder for Spread {
        fn encode(&self, texts: &[&str]) -> Vec<Vec<f32>> {
            texts
                .iter()
                .map(|text| {
                    let mut v = vec![0.0_f32; 512];
                    let at = xxhash_rust::xxh3::xxh3_64(text.as_bytes()) as usize % 256;
                    v[at + if self.turned { 256 } else { 0 }] = 1.0;
                    v
                })
                .collect()
        }
        fn model_id(&self) -> &str {
            "test/spread-stub"
        }
    }

    fn file(conn: &Connection, id: i64, text: &str) {
        let vector: Vec<u8> = Spread { turned: false }
            .encode_one(text)
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        conn.execute(
            "INSERT INTO knowledge(id, content, flagged) VALUES (?1, ?2, 0)",
            rusqlite::params![id, text],
        )
        .expect("insert row");
        conn.execute(
            "INSERT INTO vec_knowledge(knowledge_id, embedding_int8, embedding_bit, source, created_at)
             VALUES (?1, vec_quantize_int8(?2, 'unit'), vec_quantize_binary(?2), 'x', datetime('now'))",
            rusqlite::params![id, vector],
        )
        .expect("insert vector");
    }

    #[test]
    fn a_small_store_about_anything_is_no_mismatch() {
        let conn = migrated_db();
        file(&conn, 1, "Water the beans.");
        assert_eq!(
            probe_embedding_space(&conn, &Spread { turned: false }),
            SpaceVerdict::Healthy { hits: 1 }
        );
        assert_eq!(
            probe_embedding_space(&conn, &Spread { turned: true }),
            SpaceVerdict::Mismatch {
                rows: 1,
                model_id: "test/spread-stub".to_string()
            },
            "vectors of another space are still named"
        );
    }

    #[test]
    fn a_store_of_superseded_rows_has_nothing_to_witness() {
        let conn = migrated_db();
        file(&conn, 1, "Water the beans.");
        conn.execute("UPDATE knowledge SET valid_to = '2026-01-01'", [])
            .expect("supersede");
        assert_eq!(
            probe_embedding_space(&conn, &Spread { turned: false }),
            SpaceVerdict::StoreEmpty
        );
    }
}
