use std::collections::BTreeSet;

use axum::extract::{Query, State};
use axum::http::{StatusCode, Uri};
use brain_server::handlers::auth::{OptCapability, OptPrincipal};
use brain_server::handlers::ump_file::list_manifest;
use brain_server::ump_integrity::CapabilityToken;
use serde_json::{Value, json};

#[path = "common/signed_app.rs"]
mod signed_app;
use signed_app::{TestServer, admin_token, assert_gated, build_server, call, code, person_token};

fn keep(srv: &TestServer, owner: &str, title: &str, text: &str) -> i64 {
    let conn = srv.state.pool.get().expect("conn");
    conn.execute(
        "INSERT INTO knowledge(title, content, content_hash, owner) VALUES (?1, ?2, ?2, ?3)",
        [title, text, owner],
    )
    .expect("insert");
    conn.last_insert_rowid()
}

async fn get(srv: &TestServer, token: &str, path: &str) -> Value {
    let (status, body) = call(srv, token, "GET", path, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{path} {body}");
    body
}

fn ids(manifest: &Value) -> Vec<i64> {
    let rows = manifest["ids"].as_array().expect("ids");
    rows.iter()
        .map(|row| row["id"].as_i64().expect("id"))
        .collect()
}

async fn record_ids(srv: &TestServer, token: &str, manifest: &Value) -> BTreeSet<String> {
    let mut named = BTreeSet::new();
    for id in ids(manifest) {
        let held = get(srv, token, &format!("/ump/memory/{id}")).await;
        named.insert(held["record"]["id"].as_str().expect("urn").to_owned());
    }
    named
}

async fn exported(srv: &TestServer, token: &str) -> BTreeSet<String> {
    let export = get(srv, token, "/export?format=ump").await;
    let records = export["records"].as_array().expect("records");
    records
        .iter()
        .map(|record| record["id"].as_str().expect("urn").to_owned())
        .collect()
}

#[tokio::test]
async fn both_routes_are_in_the_ledger_and_refuse_a_caller_without_a_bearer() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let routes = [
        ("GET", "/ump/manifest", "Read"),
        ("GET", "/ump/file/{id}", "Read"),
        ("GET", "/ump/memory/{id}", "Read"),
    ];
    assert_gated(&srv, &ada, &routes).await;
}

#[tokio::test]
async fn the_manifest_is_the_export_until_a_record_is_forgotten() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let first = keep(&srv, "ada", "Plan", "Beans.");
    let second = keep(&srv, "ada", "Plan", "Peas.");
    let manifest = get(&srv, &ada, "/ump/manifest").await;
    assert_eq!(ids(&manifest), [first, second]);
    assert_eq!(
        (&manifest["withheld"], &manifest["next_cursor"]),
        (&json!(0), &Value::Null)
    );
    let all = exported(&srv, &ada).await;
    assert_eq!(all.len(), 2);
    assert_eq!(record_ids(&srv, &ada, &manifest).await, all);

    let forget = json!({ "id": first.to_string() });
    let (status, done) = call(&srv, &ada, "POST", "/ump/forget", forget).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(exported(&srv, &ada).await, all);
    let manifest = get(&srv, &ada, "/ump/manifest").await;
    assert_eq!(ids(&manifest), [second]);
    let path = format!("/ump/file/{first}");
    let (status, gone) = call(&srv, &ada, "GET", &path, Value::Null).await;
    assert_eq!(
        (status, &gone["error"]["message"]),
        (StatusCode::NOT_FOUND, &json!("record_not_found"))
    );
}

#[tokio::test]
async fn a_file_reads_as_a_note_and_ends_with_the_records_id() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let id = keep(&srv, "ada", "Quarter plan", "Plant the garden.");
    let file = get(&srv, &ada, &format!("/ump/file/{id}")).await;
    let held = get(&srv, &ada, &format!("/ump/memory/{id}")).await;
    let urn = held["record"]["id"].as_str().expect("urn");
    assert_eq!(
        file,
        json!({
            "id": id,
            "name": format!("quarter-plan-{id}.md"),
            "content": format!("# Quarter plan\n\nPlant the garden.\n\n{urn}\n"),
        })
    );
}

#[tokio::test]
async fn a_record_held_back_is_counted_and_refused_by_name() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let own = keep(&srv, "ada", "Plan", "Beans.");
    let foreign = keep(&srv, "bob", "Salary", "Peas.");
    let sealed = keep(&srv, "ada", "Sealed", "Roots.");
    srv.state
        .pool
        .get()
        .expect("conn")
        .execute(
            "UPDATE knowledge SET ump_meta = ?1 WHERE id = ?2",
            rusqlite::params![r#"{"consent":{"exportable":false}}"#, sealed],
        )
        .expect("seal");
    let manifest = get(&srv, &ada, "/ump/manifest").await;
    assert_eq!(ids(&manifest), [own]);
    assert_eq!(manifest["withheld"], 2, "{manifest}");
    for id in [foreign, sealed] {
        let path = format!("/ump/file/{id}");
        let (status, refused) = call(&srv, &ada, "GET", &path, Value::Null).await;
        assert_eq!(
            (status, code(&refused)),
            (StatusCode::FORBIDDEN, "record_withheld")
        );
        let said = refused.to_string();
        assert!(!said.contains("Salary") && !said.contains("bob"), "{said}");
    }
}

#[tokio::test]
async fn an_admin_is_listed_what_the_export_gives_an_admin() {
    let srv = build_server();
    let admin = admin_token(&srv);
    let own = keep(&srv, "admin", "Plan", "Beans.");
    keep(&srv, "ada", "Plan", "Peas.");
    let manifest = get(&srv, &admin, "/ump/manifest").await;
    assert_eq!(ids(&manifest), [own]);
    let export = get(&srv, &admin, "/export").await;
    assert_eq!(manifest["withheld"], 1, "{manifest}");
    assert_eq!(manifest["withheld"], export["withheld"]["knowledge"]);
}

#[tokio::test]
async fn pages_cover_every_record_and_a_limit_outside_its_bounds_is_refused() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let mine: Vec<i64> = (0..3)
        .map(|n| keep(&srv, "ada", "Plan", &format!("note {n}")))
        .collect();
    let theirs = keep(&srv, "bob", "Plan", "note");
    let (mut seen, mut withheld, mut cursor) = (Vec::new(), 0, json!(0));
    while !cursor.is_null() {
        let path = format!("/ump/manifest?limit=2&cursor={cursor}");
        let page = get(&srv, &ada, &path).await;
        seen.extend(ids(&page));
        withheld += page["withheld"].as_i64().expect("withheld");
        assert!(cursor != page["next_cursor"], "{page}");
        cursor = page["next_cursor"].clone();
    }
    assert_eq!((seen, withheld), (mine, 1), "{theirs}");
    for limit in ["0", "1001"] {
        let path = format!("/ump/manifest?limit={limit}");
        let (status, refused) = call(&srv, &ada, "GET", &path, Value::Null).await;
        assert_eq!(
            (status, code(&refused)),
            (StatusCode::BAD_REQUEST, "manifest_limit_invalid")
        );
    }
}

#[tokio::test]
async fn a_caller_that_asks_is_told_when_the_next_record_it_may_hold_expires() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let now = jiff::Timestamp::now().as_second();
    let expires = |id: i64, at: i64| {
        let conn = srv.state.pool.get().expect("conn");
        conn.execute(
            "UPDATE knowledge SET expires_at = ?1 WHERE id = ?2",
            [at, id],
        )
        .expect("expiry");
    };
    let kept = keep(&srv, "ada", "Plan", "Beans.");
    let later = keep(&srv, "ada", "Plan", "Peas.");
    let sooner = keep(&srv, "ada", "Plan", "Roots.");
    expires(later, now + 900);
    expires(sooner, now + 600);
    expires(keep(&srv, "ada", "Plan", "Gone."), now - 60);
    expires(keep(&srv, "bob", "Plan", "Salary."), now + 300);

    let asked = get(&srv, &ada, "/ump/manifest?expiry=true").await;
    assert_eq!(ids(&asked), [kept, later, sooner]);
    assert_eq!(asked["withheld"], 1);
    assert_eq!(asked["next_expiry"], json!(now + 600), "{asked}");

    let page = get(&srv, &ada, "/ump/manifest?expiry=true&limit=2").await;
    assert_eq!(page["next_expiry"], json!(now + 900), "of its own page");
    let page = get(&srv, &ada, "/ump/manifest?expiry=true&limit=1").await;
    assert_eq!(page.get("next_expiry"), Some(&Value::Null), "{page}");

    let plain = get(&srv, &ada, "/ump/manifest").await;
    assert_eq!(ids(&plain), [kept, later, sooner]);
    assert_eq!(plain.get("next_expiry"), None, "only for who asks");
}

#[tokio::test]
async fn a_capability_token_needs_the_export_verb() {
    let srv = build_server();
    keep(&srv, "bob", "Plan", "Beans.");
    let ask = |verb: &str| {
        let token = CapabilityToken {
            alg: "EdDSA".into(),
            iss: "did:key:z6MkTest".into(),
            verbs: vec![verb.to_owned()],
            scope: None,
            exp: u64::MAX,
            jti: None,
        };
        let page = Query::try_from_uri(&Uri::from_static("/ump/manifest")).expect("query");
        list_manifest(
            State(srv.state.clone()),
            OptPrincipal(None),
            OptCapability(Some(token)),
            page,
        )
    };
    let refused = ask("read").await.expect_err("read is not export");
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    let manifest = ask("export").await.expect("manifest").0;
    assert_eq!(
        (ids(&manifest).len(), &manifest["withheld"]),
        (1, &json!(0))
    );
}
