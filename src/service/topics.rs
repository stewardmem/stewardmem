use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::audit::{AuditKind, AuditStatus, DEFAULT_TENANT, record_tenant_checked};

pub const TOPICS_UNAVAILABLE: &str = "topics_unavailable";
pub const MAX_TOPICS: usize = 5;
const MAX_TOPIC_CHARS: usize = 64;
const MAX_TEXT_CHARS: i64 = 2_000;
const TAGGER: &str = "content-tagger";

pub fn untagged_text(conn: &Connection, record: i64) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT substr(COALESCE(title || char(10), '') || content, 1, ?2)
         FROM knowledge
         WHERE id = ?1 AND flagged = 0
           AND NOT EXISTS (SELECT 1 FROM record_topics WHERE record_id = ?1)",
        params![record, MAX_TEXT_CHARS],
        |row| row.get(0),
    )
    .optional()
}

pub fn screened(said: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for topic in said {
        let topic = crate::gate::sanitize_stored(topic, false, &None);
        let topic = topic.split_whitespace().collect::<Vec<_>>().join(" ");
        let known = |kept: &String| kept.to_lowercase() == topic.to_lowercase();
        if topic.is_empty()
            || topic.chars().count() > MAX_TOPIC_CHARS
            || kept.iter().any(known)
            || !matches!(
                crate::screen::screen(&topic, ""),
                crate::screen::ScreenResult::Clean
            )
        {
            continue;
        }
        kept.push(topic);
        if kept.len() == MAX_TOPICS {
            break;
        }
    }
    kept
}

pub fn keep(
    conn: &mut Connection,
    record: i64,
    tagged: &str,
    topics: &[String],
    now: i64,
) -> Result<(), String> {
    let failed = |error: rusqlite::Error| format!("{TOPICS_UNAVAILABLE}: {error}");
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(failed)?;
    if untagged_text(&tx, record).map_err(failed)?.as_deref() != Some(tagged) {
        return Ok(());
    }
    for topic in topics {
        tx.execute(
            "INSERT INTO record_topics(record_id, topic, created_at) VALUES (?1, ?2, ?3)",
            params![record, topic, now],
        )
        .map_err(failed)?;
    }
    record_tenant_checked(
        &tx,
        AuditKind::Ingest,
        TAGGER,
        &format!("knowledge:{record}"),
        AuditStatus::Ok,
        &format!("topics:{}", topics.len()),
        DEFAULT_TENANT,
    )
    .map_err(|error| format!("{TOPICS_UNAVAILABLE}: {error}"))?;
    tx.commit().map_err(failed)
}

pub fn of(conn: &Connection, record: i64) -> rusqlite::Result<Vec<String>> {
    conn.prepare_cached("SELECT topic FROM record_topics WHERE record_id = ?1 ORDER BY topic")?
        .query_map([record], |row| row.get(0))?
        .collect()
}
