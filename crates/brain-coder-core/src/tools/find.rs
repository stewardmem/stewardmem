//! The find tool (RP3): file NAMES containing a substring, over the
//! bounded walker. No content is read.

use brain_engine_sdk::env::{EnvError, ExecutionEnv, ToolDef};

use super::walker;
use super::{MAX_ROWS, ToolError};

/// Find files whose NAME contains `name`. The envelope `{rows, truncated}`.
pub fn find_files(env: &ExecutionEnv, name: &str) -> Result<String, ToolError> {
    if name.is_empty() {
        return Err(ToolError::Refused("find needs a name".into()));
    }
    let (all, mut truncated) = walker::walk(env);
    let mut rows: Vec<String> = Vec::new();
    for row in all {
        let file = row.rsplit('/').next().unwrap_or(&row);
        if file.contains(name) {
            if rows.len() >= MAX_ROWS {
                truncated = true;
                break;
            }
            rows.push(row);
        }
    }
    let envelope = serde_json::json!({ "rows": rows, "truncated": truncated });
    Ok(envelope.to_string())
}

pub(crate) fn tool_def() -> ToolDef {
    ToolDef::new(
        "find",
        "Find workspace files by name substring (bounded, gitignore-respecting).",
        r#"{"type":"object","required":["name"],"properties":{"name":{"type":"string","description":"substring of the file name"}}}"#,
        move |env, args| {
            let name = serde_json::from_str::<serde_json::Value>(args)
                .ok()
                .and_then(|v| v.get("name").and_then(|p| p.as_str()).map(String::from))
                .ok_or_else(|| EnvError::Denied("find needs {\"name\": ...}".into()))?;
            find_files(env, &name).map_err(|e| EnvError::Denied(e.refusal_text()))
        },
    )
}
