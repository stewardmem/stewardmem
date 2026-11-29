//! The read tool (RP3): line-numbered, capped at [`TOOL_OUTPUT_CAP`] with
//! an honest `truncated` flag, truncation on a CHAR boundary — never a
//! partial codepoint. Contents flow through the seam only.

use brain_engine_sdk::env::{EnvError, ExecutionEnv, ToolDef};

use super::walker;
use super::{TOOL_OUTPUT_CAP, ToolError};

/// Read one file: the JSON envelope `{text, truncated}` — line numbers in
/// `N→line` shape, capped at the named constant.
pub fn read_file(env: &ExecutionEnv, path: &str) -> Result<String, ToolError> {
    let _ = walker::guard(env, path)?;
    let raw = env.fs.read(path).map_err(ToolError::from)?;

    // The cap cuts on a CHAR boundary, mid-line if it must: push complete
    // chars while they fit; the first char that does not fit marks the
    // truncation (never a partial codepoint, never an empty read of a
    // non-empty file).
    let mut out = String::new();
    let mut truncated = false;
    'lines: for (i, line) in raw.lines().enumerate() {
        let prefix = format!("{}\u{2192}", i + 1);
        for part in [prefix.as_str(), line, "\n"] {
            for ch in part.chars() {
                if out.len() + ch.len_utf8() > TOOL_OUTPUT_CAP {
                    truncated = true;
                    break 'lines;
                }
                out.push(ch);
            }
        }
    }
    if !truncated && out.len() > TOOL_OUTPUT_CAP {
        // Unreachable by construction; the guard stays for the law.
        truncated = true;
    }
    let envelope = serde_json::json!({ "text": out, "truncated": truncated });
    Ok(envelope.to_string())
}

pub(crate) fn tool_def() -> ToolDef {
    ToolDef::new(
        "read",
        "Read one file inside the workspace: line-numbered output, capped.",
        r#"{"type":"object","required":["path"],"properties":{"path":{"type":"string","description":"workspace-relative path"}}}"#,
        move |env, args| {
            let path = serde_json::from_str::<serde_json::Value>(args)
                .ok()
                .and_then(|v| v.get("path").and_then(|p| p.as_str()).map(String::from))
                .ok_or_else(|| EnvError::Denied("read needs {\"path\": ...}".into()))?;
            read_file(env, &path).map_err(|e| EnvError::Denied(e.to_string()))
        },
    )
}
