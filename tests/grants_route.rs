use axum::http::StatusCode;
use serde_json::{Value, json};

#[path = "common/signed_app.rs"]
mod signed_app;
use signed_app::{
    TestServer, admin_token, assert_gated, build_server, call, code, mint, person_token,
};

async fn granted(srv: &TestServer, token: &str, root: &str, kind: &str) -> Value {
    let body = json!({ "root": root, "kind": kind, "via": "panel" });
    let (status, grant) = call(srv, token, "POST", "/grants", body).await;
    assert_eq!(status, StatusCode::CREATED, "{grant}");
    grant
}

fn path_of(grant: &Value) -> String {
    format!("/grants/{}", grant["id"].as_str().expect("id"))
}

fn audited(srv: &TestServer, detail: &str) -> i64 {
    let conn = srv.state.pool.get().expect("conn");
    conn.query_row(
        "SELECT COUNT(*) FROM audit_events WHERE kind = 'grant' AND detail_hash = ?1",
        [brain_server::audit::hash(detail)],
        |r| r.get(0),
    )
    .expect("count")
}

#[tokio::test]
async fn every_grant_route_is_in_the_ledger_and_refuses_a_caller_without_a_bearer() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let routes = [
        ("GET", "/grants", "Read"),
        ("POST", "/grants", "Write"),
        ("DELETE", "/grants/{id}", "Write"),
        ("POST", "/grants/{id}/report", "Write"),
        ("GET", "/coding/projects", "Read"),
    ];
    assert_gated(&srv, &ada, &routes).await;
}

#[tokio::test]
async fn a_folder_is_granted_listed_reported_and_revoked() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let grant = granted(&srv, &ada, "/Users/ada/Notes", "workspace").await;
    assert_eq!(grant["root"], "/Users/ada/Notes", "{grant}");
    assert_eq!(grant["light"], Value::Null, "{grant}");
    let (_, list) = call(&srv, &ada, "GET", "/grants?kind=workspace", Value::Null).await;
    assert_eq!(list, json!({ "grants": [grant] }));
    let (_, none) = call(&srv, &ada, "GET", "/grants?kind=export", Value::Null).await;
    assert_eq!(none, json!({ "grants": [] }));

    let path = path_of(&grant);
    let refused: Vec<Value> = ["a.md", "b/c.md", "d.md"]
        .iter()
        .map(|file| json!({ "path": format!("/Users/ada/Notes/{file}"), "errno": 13 }))
        .collect();
    let report = json!({ "light": "blocked", "errno": 13, "refused": refused });
    let (status, lit) = call(&srv, &ada, "POST", &format!("{path}/report"), report).await;
    assert_eq!(status, StatusCode::OK, "{lit}");
    assert_eq!(
        (&lit["light"], &lit["light_errno"]),
        (&json!("blocked"), &json!(13))
    );
    for file in ["a.md", "b/c.md", "d.md"] {
        assert_eq!(audited(&srv, &format!("grant_refused errno 13 {file}")), 1);
    }

    let (status, gone) = call(&srv, &ada, "DELETE", &path, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{gone}");
    assert!(gone["revoked_at"].is_i64(), "{gone}");
    let (status, again) = call(&srv, &ada, "DELETE", &path, Value::Null).await;
    assert_eq!(
        (status, &again["error"]["message"]),
        (StatusCode::NOT_FOUND, &json!("grant_unknown"))
    );
    let (_, list) = call(&srv, &ada, "GET", "/grants", Value::Null).await;
    assert_eq!(list, json!({ "grants": [] }));
}

#[tokio::test]
async fn another_owners_grant_is_unknown_on_every_route() {
    let srv = build_server();
    let (ada, bob) = (person_token(&srv, "ada"), person_token(&srv, "bob"));
    let path = path_of(&granted(&srv, &ada, "/Users/ada/Notes", "workspace").await);
    let report = format!("{path}/report");
    for (method, path, body) in [
        ("DELETE", &path, Value::Null),
        ("POST", &report, json!({ "light": "reading" })),
    ] {
        let (status, refused) = call(&srv, &bob, method, path, body).await;
        assert_eq!(
            (status, &refused["error"]["message"]),
            (StatusCode::NOT_FOUND, &json!("grant_unknown")),
            "{method} {path}"
        );
    }
    let (_, list) = call(&srv, &bob, "GET", "/grants", Value::Null).await;
    assert_eq!(list, json!({ "grants": [] }));
}

#[tokio::test]
async fn a_coding_folder_asks_for_admin_at_every_change() {
    let srv = build_server();
    let (ada, admin) = (person_token(&srv, "ada"), admin_token(&srv));
    let ask = json!({ "root": "/code/app", "kind": "coding", "via": "panel" });
    let (status, _) = call(&srv, &ada, "POST", "/grants", ask).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let path = path_of(&granted(&srv, &admin, "/code/app", "coding").await);
    let same_person = mint(
        &srv,
        "admin-writer-jti",
        "admin",
        &["read:global/*", "write:global/*"],
        &[],
    );
    let report = format!("{path}/report");
    for (method, path, body) in [
        ("DELETE", &path, Value::Null),
        ("POST", &report, json!({ "light": "reading" })),
    ] {
        let (status, refused) = call(&srv, &same_person, method, path, body.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {refused}");
    }
    let (status, gone) = call(&srv, &admin, "DELETE", &path, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{gone}");
}

#[tokio::test]
async fn a_request_that_does_not_fit_is_refused_by_name() {
    let srv = build_server();
    let ada = person_token(&srv, "ada");
    let path = path_of(&granted(&srv, &ada, "/Users/ada/Notes", "workspace").await);
    let report = format!("{path}/report");
    let grants = "/grants".to_owned();
    let ask = |root: &str, kind: &str, via: &str| json!({ "root": root, "kind": kind, "via": via });
    for (path, body, status, name) in [
        (&grants, json!([]), 400, "grant_invalid"),
        (
            &grants,
            ask("/a", "disk", "panel"),
            400,
            "grant_kind_invalid",
        ),
        (
            &grants,
            ask("/a", "export", "env"),
            400,
            "grant_via_invalid",
        ),
        (
            &grants,
            ask("a", "export", "panel"),
            400,
            "grant_root_not_absolute",
        ),
        (
            &grants,
            ask("/a/..", "export", "panel"),
            400,
            "grant_root_not_canonical",
        ),
        (
            &grants,
            ask("/", "export", "panel"),
            400,
            "grant_root_too_wide",
        ),
        (
            &grants,
            ask("/Users/ada/Notes", "workspace", "panel"),
            409,
            "grant_already_held",
        ),
        (
            &report,
            json!({ "light": "green" }),
            400,
            "grant_light_invalid",
        ),
        (&report, json!({}), 400, "grant_report_invalid"),
    ] {
        let (answered, refused) = call(&srv, &ada, "POST", path, body).await;
        assert_eq!(
            (answered.as_u16(), code(&refused)),
            (status, name),
            "{path}: {refused}"
        );
    }
    let (status, refused) = call(&srv, &ada, "GET", "/grants?kind=disk", Value::Null).await;
    assert_eq!(
        (status, code(&refused)),
        (StatusCode::BAD_REQUEST, "grant_kind_invalid")
    );
}

#[tokio::test]
async fn the_coding_projects_are_the_environment_and_the_live_grants_together() {
    let srv = build_server();
    let (ada, admin) = (person_token(&srv, "ada"), admin_token(&srv));
    let projects = async |token: &str| {
        let (status, body) = call(&srv, token, "GET", "/coding/projects", Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["projects"].clone()
    };
    unsafe {
        std::env::set_var(
            "BRAIN_CODING_PROJECTS",
            r#"[{"name":"app","root":"/srv/app"}]"#,
        );
    };
    let env = json!({ "name": "app", "root": "/srv/app", "grant": null });
    assert_eq!(projects(&admin).await, json!([env]));
    let same = granted(&srv, &admin, "/srv/app", "coding").await;
    assert_eq!(projects(&admin).await, json!([env]), "one row per folder");
    let grant = granted(&srv, &admin, "/code/app", "coding").await;
    granted(&srv, &ada, "/code/notes", "workspace").await;
    let picked = json!({ "name": "code/app", "root": "/code/app", "grant": grant["id"] });
    assert_eq!(projects(&admin).await, json!([env, picked]));
    assert_eq!(
        projects(&ada).await,
        json!([
            { "name": "app", "root": null, "grant": null },
            { "name": "code/app", "root": null, "grant": null },
        ]),
        "a caller who may not see a folder reads its name only"
    );
    for gone in [&grant, &same] {
        let (status, _) = call(&srv, &admin, "DELETE", &path_of(gone), Value::Null).await;
        assert_eq!(status, StatusCode::OK);
    }
    assert_eq!(projects(&admin).await, json!([env]));
    unsafe { std::env::remove_var("BRAIN_CODING_PROJECTS") };
    assert_eq!(projects(&admin).await, json!([]));
}
