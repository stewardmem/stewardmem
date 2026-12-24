#![deny(unsafe_code)]

use std::time::Duration;

use serde_json::{Value, json};

#[cfg(target_os = "macos")]
mod anchor;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod ffi;
#[cfg(all(test, target_os = "macos"))]
mod ffi_pins;
#[cfg(test)]
mod link;
#[cfg(test)]
mod link_pins;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeError {
    pub code: String,
    pub message: String,
}

impl From<&str> for NativeError {
    fn from(code: &str) -> Self {
        Self {
            code: code.to_owned(),
            message: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub live_activities: bool,
    pub needs_macos_27_3: bool,
}

pub fn capabilities() -> Result<Capabilities, NativeError> {
    let told = call("capabilities", &json!({}))?;
    match (&told["live_activities"], &told["needs_macos_27_3"]) {
        (Value::Bool(live_activities), Value::Bool(needs_macos_27_3)) => Ok(Capabilities {
            live_activities: *live_activities,
            needs_macos_27_3: *needs_macos_27_3,
        }),
        _ => Err("native_out_invalid".into()),
    }
}

pub fn open_login_items() -> Result<(), NativeError> {
    call("settings.login_items", &json!({})).map(|_| ())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub path: String,
    pub stale: bool,
}

fn resolved(told: &Value) -> Result<Resolved, NativeError> {
    match (&told["path"], &told["stale"]) {
        (Value::String(path), Value::Bool(stale)) => Ok(Resolved {
            path: path.clone(),
            stale: *stale,
        }),
        _ => Err("native_out_invalid".into()),
    }
}

pub fn bookmark_store(path: &str, read_only: bool) -> Result<String, NativeError> {
    let told = json!({ "path": path, "readOnly": read_only });
    call("bookmark.store", &told)?["bookmark"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "native_out_invalid".into())
}

pub fn bookmark_resolve(bookmark: &str) -> Result<Resolved, NativeError> {
    resolved(&call("bookmark.resolve", &json!({ "bookmark": bookmark }))?)
}

pub fn access_start(id: &str, bookmark: &str) -> Result<Resolved, NativeError> {
    opened_by(call, id, bookmark)
}

fn opened_by(
    kit: impl FnOnce(&str, &Value) -> Result<Value, NativeError>,
    id: &str,
    bookmark: &str,
) -> Result<Resolved, NativeError> {
    let told = kit("access.start", &json!({ "id": id, "bookmark": bookmark }))?;
    match told["started"] {
        Value::Bool(true) => resolved(&told),
        Value::Bool(false) => Err("grant_bookmark_stale".into()),
        _ => Err("native_out_invalid".into()),
    }
}

pub fn access_stop(id: &str) -> Result<(), NativeError> {
    call("access.stop", &json!({ "id": id })).map(|_| ())
}

pub fn access_give_back(path: &str) -> Result<(), NativeError> {
    call("access.give_back", &json!({ "path": path })).map(|_| ())
}

pub fn surface_configure(
    port: u16,
    bearer: &str,
    text_bearer: Option<&str>,
    proof_keys: Option<&[&str]>,
) -> Result<(), NativeError> {
    let mut told = json!({ "port": port, "bearer": bearer });
    if let Some(proof_keys) = proof_keys {
        told["proof_keys"] = json!(proof_keys);
    }
    if let Some(text_bearer) = text_bearer {
        told["text_bearer"] = json!(text_bearer);
    }
    call("surface.configure", &told).map(|_| ())
}

pub fn surface_forget() -> Result<(), NativeError> {
    call("surface.forget", &json!({})).map(|_| ())
}

pub fn surface_off() -> Result<(), NativeError> {
    call("surface.off", &json!({})).map(|_| ())
}

pub fn index_state() -> Result<bool, NativeError> {
    call("index.state", &json!({}))?["reindex"]
        .as_bool()
        .ok_or_else(|| "native_out_invalid".into())
}

pub fn index_record(records: Vec<Value>) -> Result<(), NativeError> {
    call("index.record", &json!({ "records": records })).map(|_| ())
}

pub fn index_remove(ids: &[i64]) -> Result<(), NativeError> {
    call("index.remove", &json!({ "ids": ids })).map(|_| ())
}

pub fn index_clear() -> Result<(), NativeError> {
    call("index.clear", &json!({})).map(|_| ())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signature {
    Valid,
    Wrong,
    Unreadable,
    NoTeam,
}

pub fn signature_check(path: &str, name: &str) -> Result<Signature, NativeError> {
    let told = call("signature.check", &json!({ "path": path, "name": name }))?;
    match told["verdict"].as_str() {
        Some("valid") => Ok(Signature::Valid),
        Some("wrong") => Ok(Signature::Wrong),
        Some("unreadable") => Ok(Signature::Unreadable),
        Some("no_team") => Ok(Signature::NoTeam),
        _ => Err("native_out_invalid".into()),
    }
}

fn for_job(id: &str, mut content: Value) -> Value {
    content["id"] = json!(id);
    content
}

pub fn activity_start(
    id: &str,
    kind: &str,
    content: Value,
    stale_after: Duration,
) -> Result<(), NativeError> {
    let mut told = for_job(id, content);
    told["kind"] = json!(kind);
    told["stale_after"] = json!(stale_after.as_secs());
    call("activity.start", &told).map(|_| ())
}

pub fn activity_update(
    id: &str,
    content: Value,
    stale_after: Duration,
    alert: bool,
) -> Result<(), NativeError> {
    let mut told = for_job(id, content);
    told["stale_after"] = json!(stale_after.as_secs());
    told["alert"] = json!(alert);
    call("activity.update", &told).map(|_| ())
}

pub fn activity_end(id: &str, last: Value, linger: Duration) -> Result<(), NativeError> {
    let mut told = for_job(id, last);
    told["linger"] = json!(linger.as_secs());
    call("activity.end", &told).map(|_| ())
}

pub fn activity_end_all() -> Result<(), NativeError> {
    call("activity.end_all", &json!({})).map(|_| ())
}

pub fn activity_list() -> Result<Vec<String>, NativeError> {
    call("activity.list", &json!({}))?["ids"]
        .as_array()
        .and_then(|ids| {
            ids.iter()
                .map(|id| id.as_str().map(str::to_owned))
                .collect()
        })
        .ok_or_else(|| "native_out_invalid".into())
}

pub fn dock_badge(count: usize) -> Result<(), NativeError> {
    call("dock.badge", &json!({ "count": count })).map(|_| ())
}

pub fn buffers_alive() -> Result<u64, NativeError> {
    call("anchor", &json!({}))?["alive"]
        .as_u64()
        .ok_or_else(|| "native_out_invalid".into())
}

#[cfg(not(target_os = "macos"))]
pub fn call(_: &str, _: &Value) -> Result<Value, NativeError> {
    Err("unsupported_platform".into())
}

#[cfg(target_os = "macos")]
pub fn call(op: &str, args: &Value) -> Result<Value, NativeError> {
    call_through(ffi::KIT, op, args)
}

#[cfg(target_os = "macos")]
fn call_through(kit: ffi::Kit, op: &str, args: &Value) -> Result<Value, NativeError> {
    use std::ffi::CString;

    const MAX_ARGUMENT_BYTES: usize = 64 * 1024;

    let args = args.to_string();
    if args.len() > MAX_ARGUMENT_BYTES {
        return Err("native_args_too_large".into());
    }
    let op = CString::new(op).map_err(|_| "native_operation_unknown")?;
    let args = CString::new(args).map_err(|_| "native_args_invalid")?;
    let text = ffi::ask(kit, &op, &args)?;
    let answer: Value = serde_json::from_str(&text).map_err(|_| "native_out_invalid")?;
    if answer["ok"] == true {
        return Ok(answer["value"].clone());
    }
    let field = |name: &str| answer[name].as_str().map(str::to_owned);
    Err(NativeError {
        code: field("code").ok_or("native_out_invalid")?,
        message: field("message").unwrap_or_default(),
    })
}

#[cfg(test)]
#[test]
fn a_folder_macos_did_not_open_is_refused_by_name() {
    let answer = |started: Value| {
        opened_by(
            |op, args| {
                assert_eq!((op, &args["id"]), ("access.start", &json!("a-grant")));
                Ok(json!({ "path": "/a/folder", "stale": false, "started": started }))
            },
            "a-grant",
            "AAAA",
        )
    };
    assert_eq!(answer(json!(true)).unwrap().path, "/a/folder");
    assert_eq!(answer(json!(false)), Err("grant_bookmark_stale".into()));
    assert_eq!(answer(json!("yes")), Err("native_out_invalid".into()));
    assert_eq!(answer(Value::Null), Err("native_out_invalid".into()));
}

#[cfg(all(test, not(target_os = "macos")))]
#[test]
fn every_operation_is_refused_away_from_the_mac() {
    assert_eq!(capabilities(), Err("unsupported_platform".into()));
    assert_eq!(open_login_items(), Err("unsupported_platform".into()));
    assert_eq!(buffers_alive(), Err("unsupported_platform".into()));
    assert_eq!(
        bookmark_store("/", true),
        Err("unsupported_platform".into())
    );
    assert_eq!(access_give_back("/"), Err("unsupported_platform".into()));
    assert_eq!(access_stop("a"), Err("unsupported_platform".into()));
    assert_eq!(index_state(), Err("unsupported_platform".into()));
    assert_eq!(index_clear(), Err("unsupported_platform".into()));
    assert_eq!(surface_forget(), Err("unsupported_platform".into()));
    assert_eq!(surface_off(), Err("unsupported_platform".into()));
    assert_eq!(activity_list(), Err("unsupported_platform".into()));
    assert_eq!(activity_end_all(), Err("unsupported_platform".into()));
    assert_eq!(dock_badge(1), Err("unsupported_platform".into()));
    assert_eq!(
        signature_check("/bin/ls", "com.apple.ls"),
        Err("unsupported_platform".into())
    );
    assert_eq!(
        surface_configure(1, "a", None, None),
        Err("unsupported_platform".into())
    );
}
