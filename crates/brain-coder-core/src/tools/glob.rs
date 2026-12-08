//! The glob tool (RP3): a globset pattern over the bounded walker's rows.
//! Traversal through `ignore` (named act); no content is read — rows are
//! names only.

use brain_engine_sdk::env::{EnvError, ExecutionEnv, ToolDef};
use globset::Glob;

use super::walker;
use super::{MAX_ROWS, ToolError};

/// Match the walker's rows against one glob. The envelope
/// `{rows, truncated}` — root-relative paths, the cap pinned.
pub fn glob_files(env: &ExecutionEnv, pattern: &str) -> Result<String, ToolError> {
    let matcher = Glob::new(pattern)
        .map_err(|e| ToolError::Refused(format!("bad glob: {e}")))?
        .compile_matcher();
    let (all, mut truncated) = walker::walk(env);
    let mut rows: Vec<String> = Vec::new();
    for row in all {
        // Match against the relative path AND its file name, so both
        // `*.rs` and `**/*.rs` behave as the caller means.
        let name = row.rsplit('/').next().unwrap_or(&row).to_string();
        if matcher.is_match(&row) || matcher.is_match(&name) {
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
        "glob",
        "Match workspace files by glob (bounded, gitignore-respecting).",
        r#"{"type":"object","required":["pattern"],"properties":{"pattern":{"type":"string","description":"e.g. src/*.rs or **/*.txt"}}}"#,
        move |env, args| {
            let pattern = serde_json::from_str::<serde_json::Value>(args)
                .ok()
                .and_then(|v| v.get("pattern").and_then(|p| p.as_str()).map(String::from))
                .ok_or_else(|| EnvError::Denied("glob needs {\"pattern\": ...}".into()))?;
            glob_files(env, &pattern).map_err(|e| EnvError::Denied(e.refusal_text()))
        },
    )
}
