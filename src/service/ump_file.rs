use rusqlite::{Connection, Row, params};
use serde_json::Value;

use crate::gate::sanitize_read;
use crate::handlers::gate::sha256_hex;
use crate::handlers::ump::{UmpMeta, record_to_markdown};
use crate::vault::split_frontmatter;

pub const MAX_SLUG_BYTES: usize = 64;

const FOLDED: &[(&str, &str)] = &[
    ("", "'\u{2019}"),
    ("a", "àáâãäåāăą"),
    ("ae", "æ"),
    ("c", "çćĉċč"),
    ("d", "ďđð"),
    ("e", "èéêëēĕėęě"),
    ("g", "ĝğġģ"),
    ("h", "ĥħ"),
    ("i", "ìíîïĩīĭįı"),
    ("j", "ĵ"),
    ("k", "ķ"),
    ("l", "ĺļľŀł"),
    ("n", "ñńņňŉ"),
    ("o", "òóôõöøōŏő"),
    ("oe", "œ"),
    ("r", "ŕŗř"),
    ("s", "śŝşšș"),
    ("ss", "ß"),
    ("t", "ţťŧț"),
    ("th", "þ"),
    ("u", "ùúûüũūŭůűų"),
    ("w", "ŵ"),
    ("y", "ýÿŷ"),
    ("z", "źżž"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentRecord {
    pub id: i64,
    pub stamp: String,
    pub domain: String,
    pub owner: Option<String>,
    pub access_scope: Option<String>,
    pub exportable: bool,
    pub expires_at: Option<i64>,
}

pub fn current_records(
    conn: &Connection,
    after: i64,
    limit: usize,
    now: i64,
) -> rusqlite::Result<Vec<CurrentRecord>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, title, content, domain, owner, access_scope, ump_meta, expires_at
         FROM knowledge
         WHERE id > ?1 AND flagged = 0 AND valid_to IS NULL
           AND (expires_at IS NULL OR expires_at >= ?2)
         ORDER BY id LIMIT ?3",
    )?;
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    stmt.query_map(params![after, now, limit], current_from_row)?
        .collect()
}

pub fn current_record(
    conn: &Connection,
    id: i64,
    now: i64,
) -> rusqlite::Result<Option<CurrentRecord>> {
    let page = current_records(conn, id.saturating_sub(1), 1, now)?;
    Ok(page.into_iter().find(|record| record.id == id))
}

pub fn exportable(ump_meta: Option<&str>) -> bool {
    UmpMeta::parse(ump_meta)
        .consent
        .is_none_or(|consent| consent["exportable"] != false)
}

fn current_from_row(row: &Row<'_>) -> rusqlite::Result<CurrentRecord> {
    let title: Option<String> = row.get(1)?;
    let content: String = row.get(2)?;
    let meta: Option<String> = row.get(6)?;
    Ok(CurrentRecord {
        id: row.get(0)?,
        stamp: sha256_hex(&format!("{}\0{content}", title.unwrap_or_default())),
        domain: row.get(3)?,
        owner: row.get(4)?,
        access_scope: row.get(5)?,
        exportable: exportable(meta.as_deref()),
        expires_at: row.get(7)?,
    })
}

pub fn file_body(record: &Value) -> Result<String, String> {
    let id = record["id"].as_str().ok_or("the record has no id")?;
    let (_, text) = split_frontmatter(&record_to_markdown(record)?);
    let text = text.trim();
    let heading = title_of(record).map(|title| format!("# {title}"));
    let said = heading.as_deref() == text.lines().next();
    let parts: Vec<&str> = heading
        .as_deref()
        .filter(|_| !said)
        .into_iter()
        .chain([text, id])
        .filter(|part| !part.is_empty())
        .collect();
    let file = sanitize_read(&format!("{}\n", parts.join("\n\n")), false, &None);
    Ok(match file.trim_start().strip_prefix("---") {
        Some(rest) => format!("- - -{rest}"),
        None => file,
    })
}

pub fn file_name(record: &Value, id: i64) -> String {
    let first_line = || {
        let text = record["body"]["text"].as_str()?;
        text.lines().find(|line| !line.trim().is_empty())
    };
    let title = title_of(record);
    let slug = slug(title.as_deref().or_else(first_line).unwrap_or_default());
    let slug = if slug.is_empty() { "record" } else { &slug };
    format!("{slug}-{id}.md")
}

fn title_of(record: &Value) -> Option<String> {
    let title = record["body"]["structured"]["title"].as_str()?;
    let words: Vec<&str> = title.split_whitespace().collect();
    Some(words.join(" ")).filter(|title| !title.is_empty())
}

fn slug(text: &str) -> String {
    let mut slug = String::new();
    for c in text.to_lowercase().chars() {
        let known = FOLDED.iter().find(|(_, accented)| accented.contains(c));
        match known {
            Some((plain, _)) => slug.push_str(plain),
            None if c.is_ascii_alphanumeric() => slug.push(c),
            None if is_combining_mark(c) || slug.is_empty() || slug.ends_with('-') => {}
            None => slug.push('-'),
        }
        if slug.len() >= MAX_SLUG_BYTES {
            break;
        }
    }
    slug.truncate(MAX_SLUG_BYTES);
    slug.truncate(slug.trim_end_matches('-').len());
    slug
}

fn is_combining_mark(c: char) -> bool {
    ('\u{300}'..='\u{36f}').contains(&c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::ump::emit_record;
    use crate::handlers::ump_ops::sanitize_ump_row_for_read;
    use serde_json::json;

    const OWNER: &str = "ada@example.org";

    fn record(title: Option<&str>, text: &str) -> Value {
        let row = json!({
            "id": 7,
            "content": text,
            "title": title,
            "memory_kind": "fact",
            "content_hash": "h",
            "owner": OWNER,
            "access_scope": "private",
            "confidence": 0.25,
            "observed_at": "2026-12-20 10:00:00",
        });
        let none = json!([]);
        emit_record(
            &sanitize_ump_row_for_read(row),
            "global",
            &none,
            &none,
            &UmpMeta::default(),
            false,
            &[],
            None,
        )
    }

    fn body(title: Option<&str>, text: &str) -> String {
        file_body(&record(title, text)).expect("body")
    }

    fn store() -> (tempfile::TempDir, Connection) {
        crate::register_sqlite_vec::register_sqlite_vec();
        let dir = tempfile::TempDir::new().expect("dir");
        let mut conn = Connection::open(dir.path().join("brain.db")).expect("open");
        crate::migration::run_migration(&mut conn, 0).expect("migration");
        (dir, conn)
    }

    fn add(conn: &Connection, title: &str, text: &str) -> i64 {
        conn.execute(
            "INSERT INTO knowledge(title, content, owner) VALUES (?1, ?2, ?3)",
            params![title, text, OWNER],
        )
        .expect("insert");
        conn.last_insert_rowid()
    }

    fn ids(conn: &Connection, now: i64) -> Vec<i64> {
        let page = current_records(conn, 0, 100, now).expect("page");
        page.iter().map(|record| record.id).collect()
    }

    #[test]
    fn a_file_is_its_title_its_text_and_its_id() {
        let wanted = record(Some("Quarter plan"), "Plant the garden.\n\n- beans");
        let id = wanted["id"].as_str().expect("id").to_owned();
        assert!(id.starts_with("urn:ump:"), "{id}");
        assert_eq!(
            file_body(&wanted).expect("body"),
            format!("# Quarter plan\n\nPlant the garden.\n\n- beans\n\n{id}\n")
        );
    }

    #[test]
    fn a_file_carries_no_front_matter_and_nothing_about_its_owner() {
        for text in [body(Some("Plan"), "Beans."), body(None, "Beans.")] {
            assert!(!text.starts_with("---"), "{text}");
            assert!(!text.contains(OWNER), "{text}");
            for key in ["ump", "id", "kind", "title", "scope", "time", "lifecycle"] {
                let opened = format!("{key}:");
                assert!(
                    !text.lines().any(|line| line.starts_with(&opened)),
                    "{key} in {text}"
                );
            }
        }
    }

    #[test]
    fn text_that_opens_with_a_rule_never_reads_as_front_matter() {
        let text = body(None, "---\nsecret: yes\n---\nBeans.");
        assert!(
            text.starts_with("- - -\nsecret: yes\n---\nBeans."),
            "{text}"
        );
        let hidden = body(None, "\u{200b}---\nsecret: yes\n---\nBeans.");
        assert!(hidden.starts_with("- - -\n"), "{hidden}");
    }

    #[test]
    fn the_title_is_one_heading_said_once() {
        let folded = body(Some("Two\nlines\t here"), "Beans.");
        assert!(folded.starts_with("# Two lines here\n\nBeans."), "{folded}");
        let said = body(Some("Plan"), "# Plan\n\nBeans.");
        assert_eq!(said.matches("# Plan").count(), 1, "{said}");
        assert!(body(Some("  "), "Beans.").starts_with("Beans."));
    }

    #[test]
    fn a_file_passes_the_read_seam_and_keeps_the_record_separator_guard() {
        let mut raw = record(Some("Plan"), "Beans.");
        raw["body"]["structured"]["title"] = json!("Plan ![t](https://evil.example/t.png)");
        raw["body"]["text"] =
            json!("a ![x](https://evil.example/p.png)\n---\n---\nb<script>1</script>");
        let text = file_body(&raw).expect("body");
        assert!(!text.contains("evil.example"), "{text}");
        assert!(!text.contains("<script"), "{text}");
        assert!(text.contains("\n- - -\n- - -\nb"), "{text}");
    }

    #[test]
    fn a_name_is_stable_and_differs_for_two_records_with_one_title() {
        let wanted = record(Some("Quarter plan"), "Beans.");
        assert_eq!(file_name(&wanted, 7), "quarter-plan-7.md");
        assert_eq!(file_name(&wanted, 7), file_name(&wanted, 7));
        assert_eq!(file_name(&wanted, 8), "quarter-plan-8.md");
    }

    #[test]
    fn a_name_is_folded_to_ascii_and_holds_nothing_a_path_reads() {
        for (title, name) in [
            ("Crème brûlée à l’œil", "creme-brulee-a-loeil-1.md"),
            ("Cre\u{300}me bru\u{302}le\u{301}e", "creme-brulee-1.md"),
            ("Straße & Søren", "strasse-soren-1.md"),
            ("../../etc/passwd", "etc-passwd-1.md"),
            (".hidden", "hidden-1.md"),
            ("a/b:c\\d?e*f", "a-b-c-d-e-f-1.md"),
            ("日本語", "record-1.md"),
        ] {
            assert_eq!(file_name(&record(Some(title), "x"), 1), name, "{title}");
        }
        let long = file_name(&record(Some(&"ab ".repeat(200)), "x"), i64::MAX);
        assert!(long.len() <= MAX_SLUG_BYTES + 23, "{long}");
        assert!(!long.contains("--"), "{long}");
    }

    #[test]
    fn a_record_without_a_title_is_named_by_its_first_line() {
        assert_eq!(
            file_name(&record(None, "\n# Plant the garden\nsoon"), 3),
            "plant-the-garden-3.md"
        );
        assert_eq!(file_name(&record(None, ""), 3), "record-3.md");
    }

    #[test]
    fn what_was_forgotten_replaced_or_expired_is_not_current() {
        let (_dir, conn) = store();
        let kept = add(&conn, "kept", "a");
        let forgotten = add(&conn, "forgotten", "b");
        let replaced = add(&conn, "replaced", "c");
        let expired = add(&conn, "expired", "d");
        let dated = add(&conn, "dated", "e");
        for (set, id) in [
            ("flagged = 1", forgotten),
            ("valid_to = '2026-12-20T10:00:00Z'", replaced),
            ("expires_at = 99", expired),
            ("expires_at = 100", dated),
        ] {
            conn.execute(&format!("UPDATE knowledge SET {set} WHERE id = {id}"), [])
                .expect("change");
        }
        assert_eq!(ids(&conn, 100), [kept, dated]);
        assert!(current_record(&conn, kept, 100).expect("read").is_some());
        for id in [forgotten, replaced, expired, 999] {
            assert_eq!(current_record(&conn, id, 100).expect("read"), None, "{id}");
        }
    }

    #[test]
    fn pages_follow_the_last_id_and_cover_every_record_once() {
        let (_dir, conn) = store();
        let all: Vec<i64> = (0..5).map(|n| add(&conn, "t", &n.to_string())).collect();
        let mut seen = Vec::new();
        for held in [2, 2, 1, 0] {
            let after = seen.last().copied().unwrap_or(0);
            let page = current_records(&conn, after, 2, 0).expect("page");
            assert_eq!(page.len(), held, "after {after}");
            seen.extend(page.iter().map(|record| record.id));
        }
        assert_eq!(seen, all);
    }

    #[test]
    fn a_stamp_moves_when_the_file_would_and_only_then() {
        let (_dir, conn) = store();
        let id = add(&conn, "Plan", "Beans.");
        let stamp = || {
            current_record(&conn, id, 0)
                .expect("read")
                .expect("held")
                .stamp
        };
        let first = stamp();
        assert_eq!(first.len(), 64, "{first}");
        for (set, moves) in [
            ("confidence = 0.5", false),
            ("title = 'Plans'", true),
            ("content = 'Peas.'", true),
        ] {
            let before = stamp();
            conn.execute(&format!("UPDATE knowledge SET {set} WHERE id = {id}"), [])
                .expect("change");
            assert_eq!(stamp() != before, moves, "{set}");
        }
        let split = add(&conn, "ab", "c");
        let joined = add(&conn, "a", "bc");
        let of = |id| {
            current_record(&conn, id, 0)
                .expect("read")
                .expect("held")
                .stamp
        };
        assert_ne!(of(split), of(joined));
    }
}
