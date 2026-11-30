//! The same-name entity collision report (graph S4, plan §4): READ-ONLY,
//! one query family. An entity whose edges reach two or more distinct
//! SOURCES is a collision candidate — either two real things sharing a
//! name, or one thing whose evidence spread. The report surfaces them
//! with a bounded evidence sample; it DECIDES nothing. No
//! `entity_candidates`, no SIMILAR_NAME link — those wait for this
//! report to be read (the plan's own deferral).
//!
//! Everything emitted passes `sanitize_read`: entity names and evidence
//! titles are untrusted content (graph plan law 6), and this report
//! prints them.

use rusqlite::Connection;

use rusqlite::params;

use crate::gate::sanitize_read;

/// One collision candidate: the entity, how many distinct domains and
/// sources its edges reach, and up to five evidence titles.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CollisionRow {
    pub entity_id: i64,
    pub name: String,
    pub distinct_domains: usize,
    pub distinct_sources: usize,
    /// Up to five evidence titles (the knowledge rows behind the
    /// entity's edges), sanitized, deduplicated, in id order.
    pub evidence_titles: Vec<String>,
}

/// The report: entities whose edges reach ≥ 2 distinct domains, ranked
/// by (distinct_sources, distinct_domains) descending — the likeliest
/// collisions first. `evidence_per_entity` bounds the title sample
/// (preregistered at five by the plan). Read-only: one query family, no
/// write, no audit (a read audits nothing).
pub fn collision_report(
    conn: &Connection,
    candidate_cap: usize,
    evidence_per_entity: usize,
) -> Vec<CollisionRow> {
    let mut out = Vec::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT e.id, e.name, \
                (SELECT COUNT(DISTINCT COALESCE(k2.domain,'(none)')) \
                   FROM relationships r2 LEFT JOIN knowledge k2 ON k2.id = r2.knowledge_id \
                  WHERE r2.from_entity_id = e.id OR r2.to_entity_id = e.id) AS domains, \
                (SELECT COUNT(DISTINCT COALESCE(k3.source,'(none)')) \
                   FROM relationships r3 LEFT JOIN knowledge k3 ON k3.id = r3.knowledge_id \
                  WHERE r3.from_entity_id = e.id OR r3.to_entity_id = e.id) AS sources \
         FROM entities e \
         WHERE EXISTS (SELECT 1 FROM relationships r4 \
                        LEFT JOIN knowledge k4 ON k4.id = r4.knowledge_id \
                       WHERE (r4.from_entity_id = e.id OR r4.to_entity_id = e.id) \
                         AND k4.domain IS NOT NULL) \
         GROUP BY e.id \
         HAVING domains >= 2 \
         ORDER BY sources DESC, domains DESC, e.id ASC \
         LIMIT ?1",
    ) else {
        return out;
    };
    let rows = match stmt.query_map(params![candidate_cap as i64], |r| {
        let id: i64 = r.get(0)?;
        let name: String = r.get(1)?;
        let domains: usize = r.get::<_, i64>(2)?.max(0) as usize;
        let sources: usize = r.get::<_, i64>(3)?.max(0) as usize;
        Ok((id, name, domains, sources))
    }) {
        Ok(rows) => rows,
        Err(_) => return out,
    };
    let candidates: Vec<(i64, String, usize, usize)> = rows.flatten().collect();
    for (id, name, domains, sources) in candidates {
        let mut titles = Vec::new();
        if let Ok(mut ev) = conn.prepare(
            "SELECT DISTINCT k.title FROM knowledge k \
             JOIN relationships r ON r.knowledge_id = k.id \
             WHERE (r.from_entity_id = ?1 OR r.to_entity_id = ?1) \
               AND k.title IS NOT NULL \
             ORDER BY k.id LIMIT ?2",
        ) {
            let ev_rows = ev.query_map(params![id, evidence_per_entity as i64], |r| {
                r.get::<_, Option<String>>(0)
            });
            if let Ok(rows) = ev_rows {
                for title in rows.flatten().flatten() {
                    titles.push(sanitize_read(&title, false, &None));
                }
            }
        }
        out.push(CollisionRow {
            entity_id: id,
            name: sanitize_read(&name, false, &None),
            distinct_domains: domains,
            distinct_sources: sources,
            evidence_titles: titles,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed(conn: &Connection) {
        conn.execute_batch(
            "CREATE TABLE entities (id INTEGER PRIMARY KEY, name TEXT, entity_type TEXT, created_at TEXT);
             CREATE TABLE relationships (id INTEGER PRIMARY KEY, from_entity_id INTEGER, to_entity_id INTEGER, relation_type TEXT, knowledge_id INTEGER, created_at TEXT, valid_at TEXT, invalid_at TEXT, superseded_at TEXT);
             CREATE TABLE knowledge (id INTEGER PRIMARY KEY, title TEXT, domain TEXT, source TEXT);
             INSERT INTO entities VALUES (1, 'memory', NULL, 'now');
             INSERT INTO entities VALUES (2, 'solo', NULL, 'now');
             INSERT INTO knowledge VALUES (10, 'title a', 'd1', 's1');
             INSERT INTO knowledge VALUES (11, 'title b', 'd2', 's1');
             INSERT INTO knowledge VALUES (12, 'title c', 'd3', 's2');
             -- entity 1: edges across three domains / two sources.
             -- Entity 1's edges are SELF-LOOPS (the S1-era corpus's real
             -- shape) across three knowledge rows in three domains.
             INSERT INTO relationships VALUES (1, 1, 1, 'relates_to', 10, 'now', NULL, NULL, NULL);
             INSERT INTO relationships VALUES (2, 1, 1, 'relates_to', 11, 'now', NULL, NULL, NULL);
             INSERT INTO relationships VALUES (3, 1, 1, 'relates_to', 12, 'now', NULL, NULL, NULL);
             -- entity 2: one domain only — not a candidate.
             INSERT INTO relationships VALUES (4, 2, 2, 'relates_to', 10, 'now', NULL, NULL, NULL);",
        )
        .expect("seed");
    }

    /// The ranking: entity 1 (three domains, two sources) is the only
    /// candidate; entity 2's single-domain edges never qualify.
    #[test]
    fn s4_only_multi_domain_entities_rank_and_evidence_is_capped() {
        let conn = Connection::open_in_memory().expect("db");
        seed(&conn);
        let rows = collision_report(&conn, 10, 5);
        assert_eq!(rows.len(), 1, "only the multi-domain entity qualifies");
        assert_eq!(rows[0].entity_id, 1);
        assert_eq!(rows[0].name, "memory");
        assert_eq!(rows[0].distinct_domains, 3);
        assert_eq!(rows[0].distinct_sources, 2);
        assert_eq!(rows[0].evidence_titles.len(), 3);
    }

    /// The evidence cap is honored (five, preregistered).
    #[test]
    fn s4_evidence_titles_carry_at_most_five() {
        let conn = Connection::open_in_memory().expect("db");
        conn.execute_batch(
            "CREATE TABLE entities (id INTEGER PRIMARY KEY, name TEXT, entity_type TEXT, created_at TEXT);
             CREATE TABLE relationships (id INTEGER PRIMARY KEY, from_entity_id INTEGER, to_entity_id INTEGER, relation_type TEXT, knowledge_id INTEGER, created_at TEXT, valid_at TEXT, invalid_at TEXT, superseded_at TEXT);
             CREATE TABLE knowledge (id INTEGER PRIMARY KEY, title TEXT, domain TEXT, source TEXT);
             INSERT INTO entities VALUES (1, 'x', NULL, 'now');
             INSERT INTO knowledge VALUES (10, 't10', 'd1', 's1');
             INSERT INTO knowledge VALUES (11, 't11', 'd2', 's2');
             INSERT INTO knowledge VALUES (12, 't12', 'd3', 's3');
             INSERT INTO knowledge VALUES (13, 't13', 'd4', 's4');
             INSERT INTO knowledge VALUES (14, 't14', 'd5', 's5');
             INSERT INTO knowledge VALUES (15, 't15', 'd6', 's6');
             INSERT INTO knowledge VALUES (16, 't16', 'd7', 's7');
             INSERT INTO relationships VALUES (1, 1, 1, 'self', 10, 'now', NULL, NULL, NULL);
             INSERT INTO relationships VALUES (2, 1, 1, 'self', 11, 'now', NULL, NULL, NULL);
             INSERT INTO relationships VALUES (3, 1, 1, 'self', 12, 'now', NULL, NULL, NULL);
             INSERT INTO relationships VALUES (4, 1, 1, 'self', 13, 'now', NULL, NULL, NULL);
             INSERT INTO relationships VALUES (5, 1, 1, 'self', 14, 'now', NULL, NULL, NULL);
             INSERT INTO relationships VALUES (6, 1, 1, 'self', 15, 'now', NULL, NULL, NULL);
             INSERT INTO relationships VALUES (7, 1, 1, 'self', 16, 'now', NULL, NULL, NULL);",
        )
        .expect("seed");
        let rows = collision_report(&conn, 10, 5);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].evidence_titles.len(), 5, "the preregistered cap");
        assert_eq!(rows[0].distinct_domains, 7);
    }
}
