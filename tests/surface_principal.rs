use std::process::Output;

use axum::http::StatusCode;
use brain_server::auth::principals;
use brain_server::server::router::route_guards::{OPENAPI_ROUTES, WEBHOOK_PATHS, is_public_path};
use serde_json::{Value, json};

#[path = "common/brain_cli.rs"]
mod brain_cli;
#[path = "common/bundled_kernel.rs"]
mod bundled_kernel;
#[path = "common/signed_app.rs"]
mod signed_app;
use signed_app::{
    TestServer, admin_token, ask, assert_gated, build_server, call, code, mint, person_token,
};

const SURFACE: &str = "stewardmem-surface";
const ROUTES: [&str; 4] = [
    "/health",
    "/ump/recall",
    "/ump/memory/{id}",
    "/ump/remember",
];

fn grant(srv: &TestServer, name: &str, role: &str, routes: Option<&str>) -> Output {
    let mut grant = brain_cli::brain(&srv.state.db_path);
    grant
        .args(["principal", "grant", "--name", name, "--role", role])
        .args(["--domain", "global"])
        .arg("--out")
        .arg(token_file(srv, name))
        .arg("--db")
        .arg(&srv.state.db_path);
    if let Some(routes) = routes {
        grant.arg("--routes");
        if !routes.is_empty() {
            grant.arg(routes);
        }
    }
    grant.output().expect("brain runs")
}

fn token_file(srv: &TestServer, name: &str) -> std::path::PathBuf {
    srv.state.db_path.with_file_name(format!("{name}.token"))
}

fn granted(srv: &TestServer, name: &str, role: &str, routes: Option<&str>) -> String {
    let out = grant(srv, name, role, routes);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{name}: {said}");
    let token = std::fs::read_to_string(token_file(srv, name)).expect("token file");
    token.trim().to_owned()
}

fn surface(srv: &TestServer) -> String {
    granted(srv, SURFACE, "surface", Some(&ROUTES.join(",")))
}

fn keep(srv: &TestServer, owner: Option<&str>, title: &str, text: &str) -> i64 {
    let conn = srv.state.pool.get().expect("conn");
    conn.execute(
        "INSERT INTO knowledge(title, content, content_hash, owner) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![title, text, brain_server::audit::hash(text), owner],
    )
    .expect("insert");
    conn.last_insert_rowid()
}

fn refusals(srv: &TestServer, name: &str, reason: &str) -> i64 {
    let conn = srv.state.pool.get().expect("conn");
    conn.query_row(
        "SELECT COUNT(*) FROM audit_events
         WHERE actor = ?1 AND status = 'denied' AND detail_hash = ?2",
        [name, &brain_server::audit::hash(reason)],
        |row| row.get(0),
    )
    .expect("count")
}

fn refused_by_name(answer: &(StatusCode, Value)) -> bool {
    answer.0 == StatusCode::FORBIDDEN && answer.1["code"] == "principal_route_refused"
}

#[tokio::test]
async fn every_route_outside_the_four_is_refused_by_name() {
    let srv = build_server();
    let token = surface(&srv);
    let mut asked = 0;
    for route in OPENAPI_ROUTES {
        if is_public_path(route) || WEBHOOK_PATHS.contains(route) || ROUTES.contains(route) {
            continue;
        }
        let path = route.replace(['{', '}', '*'], "x");
        let answer = call(&srv, &token, "GET", &path, Value::Null).await;
        assert!(refused_by_name(&answer), "{route} {answer:?}");
        asked += 1;
    }
    assert!(asked > 200, "{asked}");
    assert_eq!(refusals(&srv, SURFACE, "principal_route_refused"), asked);

    for (method, path) in [
        ("POST", "/ump/forget"),
        ("POST", "/ump/revise"),
        ("POST", "/ingest/memory"),
        ("POST", "/grants"),
        ("PATCH", "/jobs/x"),
        ("POST", "/reindex"),
        ("GET", "/ump/audit"),
    ] {
        let answer = call(&srv, &token, method, path, json!({})).await;
        assert!(refused_by_name(&answer), "{method} {path} {answer:?}");
    }
}

#[tokio::test]
async fn the_four_routes_find_read_and_save() {
    let srv = build_server();
    let token = surface(&srv);
    let own = keep(&srv, None, "Garden plan", "Plant the beans in May.");
    let named = keep(
        &srv,
        Some("ada"),
        "Garden tools",
        "The spade is in the shed.",
    );

    let gates = [
        ("POST", "/ump/recall", "Read"),
        ("GET", "/ump/memory/{id}", "Read"),
        ("POST", "/ump/remember", "Write"),
    ];
    assert_gated(&srv, &token, &gates).await;
    let (status, _) = call(&srv, &token, "GET", "/health", Value::Null).await;
    assert_eq!(status, StatusCode::OK);

    for (id, title) in [(own, "Garden plan"), (named, "Garden tools")] {
        let path = format!("/ump/memory/{id}");
        let (status, held) = call(&srv, &token, "GET", &path, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{held}");
        assert!(held.to_string().contains(title), "{held}");
    }

    let query = json!({ "query": "Garden plan" });
    let (status, found) = call(&srv, &token, "POST", "/ump/recall", query).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert!(found.to_string().contains("Garden plan"), "{found}");

    let note = json!({ "body": { "text": "Water the beans." } });
    let (status, saved) = call(&srv, &token, "POST", "/ump/remember", note).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{saved}");
    let conn = srv.state.pool.get().expect("conn");
    let count = |table: &str| -> i64 {
        conn.query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE content = 'Water the beans.'"),
            [],
            |row| row.get(0),
        )
        .expect("count")
    };
    assert_eq!((count("proposals"), count("knowledge")), (1, 0));
}

#[tokio::test]
async fn the_same_note_sent_again_is_answered_with_its_waiting_proposal() {
    async fn save(srv: &TestServer, token: &str, text: &str) -> i64 {
        let note = json!({ "body": { "text": text } });
        let (status, saved) = call(srv, token, "POST", "/ump/remember", note).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{saved}");
        saved["proposal_id"].as_i64().expect("a proposal id")
    }
    let srv = build_server();
    let waiting = || -> i64 {
        let conn = srv.state.pool.get().expect("conn");
        conn.query_row(
            "SELECT COUNT(*) FROM proposals WHERE status = 'pending'",
            [],
            |row| row.get(0),
        )
        .expect("count")
    };
    let token = surface(&srv);
    let mut alerts = srv.state.alert_events.subscribe();
    let (first, again) = tokio::join!(
        save(&srv, &token, "Plant the beans in May."),
        save(&srv, &token, "  Plant the beans in May.\n"),
    );
    assert_eq!((first, waiting()), (again, 1));
    let mut told = Vec::new();
    while let Ok(alert) = alerts.try_recv() {
        told.push(alert);
    }
    assert_eq!(told.len(), 2, "the reviewer is told once: {told:?}");

    let other = save(&srv, &token, "Plant the beans in June.").await;
    assert_ne!(other, first);
    let someone = granted(&srv, "phone-2", "surface", Some("/ump/remember"));
    let theirs = save(&srv, &someone, "Plant the beans in May.").await;
    assert_ne!(theirs, first, "another sender's note is another proposal");

    let path = format!("/proposals/{first}/reject");
    let reviewer = mint(&srv, "ada-jti", "ada", &["write:global/global"], &["admin"]);
    let (status, said) = call(&srv, &reviewer, "POST", &path, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let after = save(&srv, &token, "Plant the beans in May.").await;
    assert_ne!(after, first, "a decided proposal is not reopened");
    assert_eq!(waiting(), 3);
}

#[tokio::test]
async fn the_surface_reads_titles_and_never_the_text_of_a_record_it_did_not_write() {
    let srv = build_server();
    let token = surface(&srv);
    let id = keep(&srv, Some("ada"), "Garden plan", "Plant the beans in May.");
    let path = format!("/ump/memory/{id}");
    let (_, held) = call(&srv, &token, "GET", &path, Value::Null).await;
    let said = held.to_string();
    assert!(
        said.contains("Garden plan") && !said.contains("beans"),
        "{said}"
    );
}

#[tokio::test]
async fn a_grant_that_names_no_routes_is_not_narrowed() {
    let srv = build_server();
    let token = granted(&srv, "edu-plugin", "plugin", None);
    for route in ["/ump/manifest", "/jobs"] {
        let answer = call(&srv, &token, "GET", route, Value::Null).await;
        assert!(!refused_by_name(&answer), "{route} {answer:?}");
        assert_ne!(answer.0, StatusCode::UNAUTHORIZED, "{route} {answer:?}");
    }
    assert_eq!(refusals(&srv, "edu-plugin", "principal_route_refused"), 0);
}

#[tokio::test]
async fn an_older_store_gains_the_column_and_an_emptied_list_admits_nothing() {
    let srv = build_server();
    let token = granted(&srv, "edu-plugin", "plugin", None);
    let mut conn = srv.state.pool.get().expect("conn");
    conn.execute_batch("ALTER TABLE principals DROP COLUMN routes")
        .expect("drop");
    for _ in 0..2 {
        brain_server::migration::run_migration(&mut conn, 0).expect("migrate");
    }
    assert_eq!(principals::list(&conn).expect("list")[0].routes, None);
    let open = call(&srv, &token, "GET", "/jobs", Value::Null).await;
    assert!(!refused_by_name(&open), "{open:?}");

    conn.execute("UPDATE principals SET routes = ''", [])
        .expect("empty");
    let shut = call(&srv, &token, "GET", "/jobs", Value::Null).await;
    assert!(refused_by_name(&shut), "{shut:?}");
}

#[tokio::test]
async fn a_path_no_route_matches_is_refused_the_same_way() {
    let srv = build_server();
    let token = surface(&srv);
    let answer = call(&srv, &token, "GET", "/no/such/route", Value::Null).await;
    assert!(refused_by_name(&answer), "{answer:?}");
    let close = call(&srv, &token, "GET", "/ump/memory/1/more", Value::Null).await;
    assert!(refused_by_name(&close), "{close:?}");
}

#[tokio::test]
async fn a_route_list_that_names_nothing_real_is_refused_at_the_grant() {
    let srv = build_server();
    for routes in [
        "",
        ",",
        "/ump/recall,/no/such/route",
        "/ump/memory/7",
        "/ump/*",
    ] {
        let out = grant(&srv, "bad", "surface", Some(routes));
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{routes:?}");
        assert!(
            said.contains("principal_routes_invalid"),
            "{routes:?} {said}"
        );
        assert!(!token_file(&srv, "bad").exists(), "{routes:?}");
    }
    let conn = srv.state.pool.get().expect("conn");
    assert!(principals::list(&conn).expect("list").is_empty());
}

#[tokio::test]
async fn the_surface_role_is_never_granted_or_admitted_without_its_routes() {
    let srv = build_server();
    let out = grant(&srv, SURFACE, "surface", None);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(said.contains("principal_routes_invalid"), "{said}");
    assert!(!token_file(&srv, SURFACE).exists());

    let token = surface(&srv);
    let conn = srv.state.pool.get().expect("conn");
    conn.execute("UPDATE principals SET routes = NULL", [])
        .expect("unlist");
    let shut = call(&srv, &token, "GET", "/ump/memory/1", Value::Null).await;
    assert!(refused_by_name(&shut), "{shut:?}");
}

#[tokio::test]
async fn the_roster_shows_the_routes_and_a_new_grant_replaces_them() {
    let srv = build_server();
    let old = surface(&srv);
    let list = brain_cli::brain(&srv.state.db_path)
        .args(["principal", "list", "--json", "--db"])
        .arg(&srv.state.db_path)
        .output()
        .expect("brain runs");
    let shown: Value = serde_json::from_slice(&list.stdout).expect("json");
    assert_eq!(shown["data"]["principals"][0]["routes"], json!(ROUTES));

    std::fs::remove_file(token_file(&srv, SURFACE)).expect("remove");
    let new = granted(&srv, SURFACE, "surface", Some("/ump/recall"));
    let (status, _) = call(&srv, &old, "GET", "/ump/memory/1", Value::Null).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let narrowed = call(&srv, &new, "GET", "/ump/memory/1", Value::Null).await;
    assert!(refused_by_name(&narrowed), "{narrowed:?}");
}

const TEXT: &str = "stewardmem-surface-text-1";
const TEXT_ROUTES: [&str; 2] = ["/ump/recall", "/ump/memory/{id}"];

fn bundled(args: &[&str]) -> (bool, String) {
    let ran = bundled_kernel::bundled_kernel()
        .args(args)
        .output()
        .expect("brain-server runs");
    let said = String::from_utf8_lossy(&ran.stderr).into_owned();
    (ran.status.success(), said)
}

fn bundled_text_grant(srv: &TestServer, name: &str, role: &str) -> (bool, String) {
    bundled(&[
        "--principal-grant",
        "--name",
        name,
        "--role",
        role,
        "--domain",
        "global",
        "--manages",
        "loopback",
        "--routes",
        &TEXT_ROUTES.join(","),
        "--out",
        token_file(srv, name).to_str().expect("utf-8"),
        "--db",
        srv.state.db_path.to_str().expect("utf-8"),
    ])
}

fn text_surface(srv: &TestServer, name: &str) -> String {
    let (minted, said) = bundled_text_grant(srv, name, "surface-text");
    assert!(minted, "{said}");
    let token = std::fs::read_to_string(token_file(srv, name)).expect("token file");
    token.trim().to_owned()
}

fn roster(srv: &TestServer, role: &str, manages: &[&str]) -> String {
    let token = principals::mint_token();
    principals::grant(
        &srv.state.pool.get().expect("conn"),
        &format!("{role}-pin"),
        role,
        "global",
        &[],
        manages,
        Some(&TEXT_ROUTES),
        &principals::hash_token(&token),
        1_000,
        None,
    )
    .expect("grant");
    token
}

async fn told(srv: &TestServer, token: &str, id: i64) -> (String, String) {
    let (_, held) = call(srv, token, "GET", &format!("/ump/memory/{id}"), Value::Null).await;
    let query = json!({ "query": "Garden", "limit": 50 });
    let (_, found) = call(srv, token, "POST", "/ump/recall", query).await;
    let found = found["results"]
        .as_array()
        .expect("results")
        .iter()
        .find(|hit| {
            hit["record"]["body"]["structured"]["title"]
                == held["record"]["body"]["structured"]["title"]
        })
        .map_or(Value::Null, |hit| hit["record"]["body"]["text"].clone());
    let read = held["record"]["body"]["text"].clone();
    let text = |value: Value| value.as_str().unwrap_or("absent").to_owned();
    (text(read), text(found))
}

fn garden(srv: &TestServer) -> [(i64, &'static str); 4] {
    let mine = keep(
        srv,
        Some("loopback"),
        "Garden plan",
        "Plant the beans in May.",
    );
    let hers = keep(
        srv,
        Some("ada"),
        "Garden tools",
        "The spade is in the shed.",
    );
    let old = keep(srv, None, "Garden fence", "Mend the fence by the gate.");
    let claimed = keep(srv, None, "Garden path", "Sweep the path on Friday.");
    srv.state
        .pool
        .get()
        .expect("conn")
        .execute(
            "UPDATE knowledge SET ump_meta = '{\"owner\":\"loopback\"}' WHERE id = ?1",
            [claimed],
        )
        .expect("claim");
    [
        (mine, "Plant the beans in May."),
        (hers, "The spade is in the shed."),
        (old, "Mend the fence by the gate."),
        (claimed, "Sweep the path on Friday."),
    ]
}

#[tokio::test]
async fn the_text_credential_reads_its_named_owners_text_and_no_one_elses() {
    let srv = build_server();
    let token = text_surface(&srv, TEXT);
    let [(mine, beans), others @ ..] = garden(&srv);
    let shown = (beans.to_owned(), beans.to_owned());
    assert_eq!(told(&srv, &token, mine).await, shown);
    for (id, text) in others {
        let kept = ("[redacted]".to_owned(), "[redacted]".to_owned());
        assert_eq!(told(&srv, &token, id).await, kept, "{text}");
    }
}

#[tokio::test]
async fn a_note_the_surface_saved_and_the_operator_approved_is_the_operators_own() {
    use axum::extract::{Path, Query, State};
    use brain_server::handlers::{auth::OptPrincipal, gate};

    let srv = build_server();
    let (titles, text) = (surface(&srv), text_surface(&srv, TEXT));
    let words = "The gate code is kept beside the blue pump.";
    let note = json!({ "body": { "text": words } });
    let (status, saved) = call(&srv, &titles, "POST", "/ump/remember", note).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{saved}");
    let approved = gate::approve_proposal(
        State(srv.state.clone()),
        OptPrincipal(None),
        Path(saved["proposal_id"].as_i64().expect("proposal")),
        Query(gate::ApproveQuery {
            digest: Some(gate::review_digest(words)),
            ..Default::default()
        }),
    )
    .await
    .expect("approved");
    let path = format!("/ump/memory/{}", approved.0["chunk_id"]);
    for (token, shown) in [(&titles, "[redacted]"), (&text, words)] {
        let (status, held) = call(&srv, token, "GET", &path, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{held}");
        assert_eq!(held["record"]["scope"]["owner"], "loopback");
        assert_eq!(held["record"]["body"]["text"], shown);
    }
}

#[tokio::test]
async fn a_role_that_does_not_declare_it_reads_its_named_owners_titles_as_before() {
    let srv = build_server();
    let [(mine, _), ..] = garden(&srv);
    for role in ["supervisor", "surface", "agent", "qa-specialist"] {
        let token = roster(&srv, role, &["loopback"]);
        let kept = ("[redacted]".to_owned(), "[redacted]".to_owned());
        assert_eq!(told(&srv, &token, mine).await, kept, "{role}");
    }
}

fn title_of(answer: &Value) -> &Value {
    &answer["record"]["body"]["structured"]["title"]
}

#[tokio::test]
async fn only_the_apps_own_credentials_read_the_title_of_a_withheld_record() {
    let srv = build_server();
    let [(mine, _), (hers, _), ..] = garden(&srv);
    for token in [surface(&srv), text_surface(&srv, TEXT)] {
        for answer in answers(&srv, &token, hers).await {
            assert_eq!(answer["record"]["body"]["text"], "[redacted]");
            assert_eq!(title_of(&answer), "Garden tools");
        }
    }
    // The role in a person's own token is a claim, not a roster row; and a
    // roster row of another role is not the app, whatever it is called.
    let person = |jti: &str, name: &str, role: &str| {
        let scopes = ["read:global/*", "write:global/*"];
        mint(&srv, jti, name, &scopes, &[role])
    };
    let named = granted(&srv, "stewardmem-surface-2", "agent", None);
    for (who, token) in [
        ("a person", person("bob-jti", "bob", "agent")),
        (
            "a person who claims the role",
            person("eve-jti", "stewardmem-surface", "surface"),
        ),
        ("a supervisor", roster(&srv, "supervisor", &["loopback"])),
        ("an agent", roster(&srv, "agent", &["loopback"])),
        ("a borrowed name", named),
    ] {
        for answer in answers(&srv, &token, mine).await {
            assert_eq!(answer["record"]["body"]["text"], "[redacted]", "{who}");
            assert_eq!(title_of(&answer), &Value::Null, "{who}");
            assert!(!answer.to_string().contains("Garden plan"), "{who}");
        }
    }
}

#[tokio::test]
async fn personal_data_in_a_shown_title_stays_masked() {
    let srv = build_server();
    let title = "Garden visit bob@corp.example";
    let plain = keep(&srv, Some("ada"), title, "The gate is open.");
    let flagged = keep(&srv, Some("ada"), title, "Ask ann@corp.example.");
    let conn = srv.state.pool.get().expect("conn");
    conn.execute("UPDATE knowledge SET pii = 1 WHERE id = ?1", [flagged])
        .expect("flag");
    for token in [surface(&srv), text_surface(&srv, TEXT)] {
        for id in [plain, flagged] {
            for answer in answers(&srv, &token, id).await {
                assert_eq!(title_of(&answer), "Garden visit [redacted:email]");
            }
        }
    }
}

async fn answers(srv: &TestServer, token: &str, id: i64) -> [Value; 2] {
    let (_, held) = call(srv, token, "GET", &format!("/ump/memory/{id}"), Value::Null).await;
    let query = json!({ "query": "Garden", "limit": 50 });
    let (_, found) = call(srv, token, "POST", "/ump/recall", query).await;
    let hit = found["results"]
        .as_array()
        .expect("results")
        .iter()
        .find(|hit| hit["record"]["id"] == held["record"]["id"])
        .cloned()
        .expect("found");
    [held, hit]
}

#[tokio::test]
async fn the_surface_reads_topics_beside_a_redacted_record_and_no_other_role_does() {
    let srv = build_server();
    let [(mine, _), (hers, _), ..] = garden(&srv);
    for (record, topic) in [(mine, "beans\u{202e}"), (mine, "spring"), (hers, "tools")] {
        srv.state
            .pool
            .get()
            .expect("conn")
            .execute(
                "INSERT INTO record_topics(record_id, topic, created_at) VALUES (?1, ?2, 1)",
                rusqlite::params![record, topic],
            )
            .expect("topic");
    }
    let surface = roster(&srv, "surface", &["loopback"]);
    for (record, topics) in [(mine, json!(["beans", "spring"])), (hers, json!(["tools"]))] {
        for answer in answers(&srv, &surface, record).await {
            assert_eq!(answer["record"]["body"]["text"], "[redacted]");
            assert_eq!(answer["card"], json!({ "id": record, "topics": topics }));
        }
    }
    for role in ["supervisor", "agent", "qa-specialist"] {
        let token = roster(&srv, role, &["loopback"]);
        for answer in answers(&srv, &token, mine).await {
            assert_eq!(answer["record"]["body"]["text"], "[redacted]", "{role}");
            assert!(answer.get("card").is_none(), "{role} {answer}");
        }
    }
    let text = text_surface(&srv, TEXT);
    let [held, _] = answers(&srv, &text, mine).await;
    assert_eq!(held["card"]["topics"], json!(["beans", "spring"]));
    let [held, _] = answers(&srv, &text, hers).await;
    assert!(held.get("card").is_none(), "{held}");
}

#[tokio::test]
async fn the_text_credential_is_read_only_on_its_two_routes() {
    let srv = build_server();
    let token = text_surface(&srv, TEXT);
    let note = json!({ "body": { "text": "Water the beans." } });
    for (method, path) in [
        ("POST", "/ump/remember"),
        ("POST", "/ump/revise"),
        ("POST", "/ump/forget"),
        ("GET", "/ump/manifest"),
        ("GET", "/export"),
    ] {
        let answer = call(&srv, &token, method, path, note.clone()).await;
        assert!(refused_by_name(&answer), "{method} {path} {answer:?}");
    }
    let role = brain_server::role::presets()
        .into_iter()
        .find(|role| role.name == "surface-text")
        .expect("the preset ships");
    assert_eq!(role.can, ["read", "shared_pool", "owner_text"]);
    let bare = grant(&srv, "bare", "surface-text", None);
    let said = String::from_utf8_lossy(&bare.stderr);
    assert!(
        !bare.status.success() && said.contains("principal_routes_invalid"),
        "{said}"
    );
}

#[tokio::test]
async fn the_bundled_kernel_names_owners_only_for_a_role_that_reads_their_text() {
    let srv = build_server();
    for role in ["surface", "supervisor", "plugin"] {
        let (minted, said) = bundled_text_grant(&srv, "wide", role);
        assert!(!minted, "{role}");
        assert!(said.contains("principal_manages_invalid"), "{role} {said}");
        assert!(!token_file(&srv, "wide").exists(), "{role}");
    }
    let conn = srv.state.pool.get().expect("conn");
    assert!(principals::list(&conn).expect("list").is_empty());
}

#[tokio::test]
async fn the_bundled_kernel_revokes_the_one_credential_it_names() {
    let srv = build_server();
    let titles = surface(&srv);
    let first = text_surface(&srv, TEXT);
    let store = srv.state.db_path.to_str().expect("utf-8");
    let refused = |args: &[&str], code: &str| {
        let (done, said) = bundled(args);
        assert!(!done && said.contains(code), "{args:?} {said}");
    };
    refused(
        &["--principal-revoke", "--name", TEXT],
        "principal_store_required",
    );
    refused(
        &["--principal-revoke", "--name", TEXT, "--db", "brain.db"],
        "principal_store_required",
    );
    refused(
        &["--principal-revoke", "--db", store],
        "usage: brain-server --principal-revoke",
    );
    refused(
        &["--principal-revoke", "--name", "nobody", "--db", store],
        "principal_unknown",
    );
    let (status, _) = call(&srv, &first, "GET", "/ump/memory/99", Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (done, said) = bundled(&["--principal-revoke", "--name", TEXT, "--db", store]);
    assert!(done, "{said}");
    let shut = call(&srv, &first, "GET", "/ump/memory/99", Value::Null).await;
    assert_eq!(shut.0, StatusCode::UNAUTHORIZED, "{shut:?}");
    let (status, _) = call(&srv, &titles, "GET", "/ump/memory/99", Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let second = text_surface(&srv, "stewardmem-surface-text-2");
    let (status, _) = call(&srv, &second, "GET", "/ump/memory/99", Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let conn = srv.state.pool.get().expect("conn");
    let acts: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit_events
             WHERE kind = 'auth' AND actor = 'operator' AND status = 'ok'",
            [],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(acts, 4);
}

#[tokio::test]
async fn the_bundled_kernel_says_which_store_accepts_a_credential_and_changes_nothing() {
    let (one, other) = (build_server(), build_server());
    let titles = surface(&one);
    let first = text_surface(&one, TEXT);
    let held = token_file(&one, SURFACE);
    let asked = |token: &std::path::Path, srv: &TestServer| {
        bundled(&[
            "--principal-holds",
            "--token",
            token.to_str().expect("utf-8"),
            "--db",
            srv.state.db_path.to_str().expect("utf-8"),
        ])
    };
    let acts = |srv: &TestServer| -> i64 {
        let conn = srv.state.pool.get().expect("conn");
        conn.query_row("SELECT COUNT(*) FROM audit_events", [], |row| row.get(0))
            .expect("count")
    };
    let before = (acts(&one), acts(&other));
    let (yes, said) = asked(&held, &one);
    assert!(yes, "{said}");
    let (yes, said) = asked(&held, &other);
    assert!(!yes && said.starts_with("principal_unknown"), "{said}");
    for token in [&titles, &first] {
        assert!(!said.contains(token.as_str()), "{said}");
    }
    assert_eq!((acts(&one), acts(&other)), before);

    let text = token_file(&one, TEXT);
    assert!(asked(&text, &one).0);
    let store = one.state.db_path.to_str().expect("utf-8");
    assert!(bundled(&["--principal-revoke", "--name", TEXT, "--db", store]).0);
    let (yes, said) = asked(&text, &one);
    assert!(!yes && said.starts_with("principal_unknown"), "{said}");

    let token = held.to_str().expect("utf-8");
    let missing = one.state.db_path.with_file_name("missing.db");
    let missing = missing.to_str().expect("utf-8");
    for (args, code) in [
        (vec!["--token", token], "principal_store_required"),
        (
            vec!["--token", token, "--db", "brain.db"],
            "principal_store_required",
        ),
        (vec!["--db", store], "usage: brain-server --principal-holds"),
        (
            vec!["--token", "a.token", "--db", store],
            "usage: brain-server --principal-holds",
        ),
        (vec!["--token", token, "--db", missing], "no DB at"),
        (vec!["--token", missing, "--db", store], "missing.db"),
    ] {
        let (done, said) = bundled(&[&["--principal-holds"], &args[..]].concat());
        assert!(!done && said.contains(code), "{args:?} {said}");
        assert!(!said.contains("principal_unknown"), "{args:?} {said}");
    }
    assert!(!std::path::Path::new(missing).exists());
}

fn bundled_grant(store: Option<&std::path::Path>, out: &std::path::Path) -> Output {
    let mut grant = bundled_kernel::bundled_kernel();
    grant
        .args(["--principal-grant", "--name", SURFACE, "--role", "surface"])
        .args(["--domain", "global", "--routes", &ROUTES.join(",")])
        .arg("--out")
        .arg(out);
    if let Some(store) = store {
        grant.arg("--db").arg(store);
    }
    grant.output().expect("brain-server runs")
}

#[tokio::test]
async fn the_bundled_kernel_mints_the_surface_into_the_store_it_names() {
    use std::os::unix::fs::PermissionsExt;
    let srv = build_server();
    let out = srv.state.db_path.with_file_name("surface.token");
    let ran = bundled_grant(Some(&srv.state.db_path), &out);
    let said = String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success(), "{said}");
    let mode = std::fs::metadata(&out).expect("token file").permissions();
    assert_eq!(mode.mode() & 0o777, 0o600);
    let token = std::fs::read_to_string(&out).expect("token");

    let query = json!({ "query": "Garden plan" });
    let (status, found) = call(&srv, token.trim(), "POST", "/ump/recall", query).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    let export = call(&srv, token.trim(), "GET", "/export", Value::Null).await;
    assert!(refused_by_name(&export), "{export:?}");

    let conn = srv.state.pool.get().expect("conn");
    let rows = principals::list(&conn).expect("list");
    let routes: Vec<String> = ROUTES.iter().map(|r| r.to_string()).collect();
    assert_eq!(rows[0].name, SURFACE);
    assert_eq!(rows[0].routes, Some(routes));
    let audited: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit_events
             WHERE kind = 'auth' AND actor = 'operator' AND status = 'ok'",
            [],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(audited, 1);
}

#[test]
fn the_bundled_kernel_mints_nothing_without_the_store_named() {
    let dir = tempfile::TempDir::new().expect("temp dir");
    let out = dir.path().join("surface.token");
    let ran = bundled_grant(None, &out);
    let said = String::from_utf8_lossy(&ran.stderr);
    assert!(!ran.status.success(), "{said}");
    assert!(said.contains("principal_store_required"), "{said}");
    assert!(!out.exists());

    let ran = bundled_grant(Some(std::path::Path::new("brain.db")), &out);
    let said = String::from_utf8_lossy(&ran.stderr);
    assert!(!ran.status.success(), "{said}");
    assert!(said.contains("principal_store_required"), "{said}");

    let missing = dir.path().join("brain.db");
    let ran = bundled_grant(Some(&missing), &out);
    assert!(!ran.status.success());
    assert!(!missing.exists() && !out.exists());

    let ran = bundled_kernel::bundled_kernel()
        .args([
            "--principal-grant",
            "--name",
            SURFACE,
            "--tools",
            "ump.forget",
        ])
        .output()
        .expect("brain-server runs");
    let said = String::from_utf8_lossy(&ran.stderr);
    assert!(!ran.status.success());
    assert!(
        said.contains("usage: brain-server --principal-grant"),
        "{said}"
    );
}

#[tokio::test]
async fn a_person_and_an_admin_are_not_narrowed_by_a_roster_row_of_their_name() {
    let srv = build_server();
    granted(&srv, "ada", "surface", Some("/ump/recall"));
    for token in [person_token(&srv, "ada"), admin_token(&srv)] {
        let answered = ask(&srv, Some(&token), "GET", "/ump/manifest", "").await;
        assert_eq!(answered.status(), StatusCode::OK);
    }
    let (_, missing) = call(
        &srv,
        &person_token(&srv, "ada"),
        "GET",
        "/ump/memory/99",
        Value::Null,
    )
    .await;
    assert_eq!(code(&missing), "not_found", "{missing}");
}

#[test]
fn a_flag_no_act_reads_is_refused_before_anything_is_opened() {
    let scratch = tempfile::tempdir().expect("scratch");
    for flags in [
        &["--principal-nothing", "--db", "/tmp/a.db"][..],
        &["--name", "a", "--principal-grant"],
        &["--import-this"],
        &["--progress", "jsonl"],
        &["--source", "/tmp/a.db", "--dry-run"],
        &["--commit-batch", "7"],
        #[cfg(not(feature = "migrate"))]
        &["--import", "--source", "/tmp/a.db"],
    ] {
        let ran = bundled_kernel::bundled_kernel()
            .args(flags)
            .env("BRAIN_DATA_ROOT", scratch.path())
            .env("BRAIN_DB_PATH", scratch.path().join("brain.db"))
            .output()
            .expect("brain-server runs");
        let said = String::from_utf8_lossy(&ran.stderr);
        assert!(
            said.starts_with(&format!("brain-server: unknown flag '{}'", flags[0])),
            "{flags:?} {said}"
        );
        assert_eq!(ran.status.code(), Some(2), "{flags:?}");
        let left = std::fs::read_dir(scratch.path()).expect("scratch").count();
        assert_eq!(left, 0, "{flags:?}");
    }
}
