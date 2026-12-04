//! The grep tool (RP3): a FIXED-STRING search — no regex dependency (a
//! regex engine is another named act this round does not carry; Tier 0
//! greps literals, and that is the honest scope). Contents flow through
//! the seam only; the walker supplies the candidates; rows are capped.

use brain_engine_sdk::env::{EnvError, ExecutionEnv, ToolDef};

use super::walker;
use super::{MAX_ROWS, ToolError};

/// Grep `pattern` (fixed string) through the walker's files, contents
/// read via the seam. The envelope `{rows, truncated}` with
/// `path:line:text` rows.
pub fn grep_files(env: &ExecutionEnv, pattern: &str) -> Result<String, ToolError> {
    if pattern.is_empty() {
        return Err(ToolError::Refused("grep needs a pattern".into()));
    }
    // The walker's cap cut the file list: the search is partial, and the
    // envelope says so (rp8-replan P0.4).
    let (files, truncated) = walker::walk(env);
    let mut rows: Vec<String> = Vec::new();
    for path in files {
        // Directories have no readable content; the seam's refusal for
        // them is skipped, not an error (the walker names dirs too).
        let Ok(content) = env.fs.read(&path) else {
            continue;
        };
        for (i, line) in content.lines().enumerate() {
            if line.contains(pattern) {
                if rows.len() >= MAX_ROWS {
                    return Ok(serde_json::json!({ "rows": rows, "truncated": true }).to_string());
                }
                rows.push(format!("{}:{}:{}", path, i + 1, line));
            }
        }
    }
    if rows.is_empty() {
        return Ok(
            serde_json::json!({ "rows": [], "truncated": truncated, "note": "no matches" })
                .to_string(),
        );
    }
    let envelope = serde_json::json!({ "rows": rows, "truncated": truncated });
    Ok(envelope.to_string())
}

pub(crate) fn tool_def() -> ToolDef {
    ToolDef::new(
        "grep",
        "Fixed-string search over workspace file contents (bounded, gitignore-respecting).",
        r#"{"type":"object","required":["pattern"],"properties":{"pattern":{"type":"string","description":"literal text to find"}}}"#,
        move |env, args| {
            let pattern = serde_json::from_str::<serde_json::Value>(args)
                .ok()
                .and_then(|v| v.get("pattern").and_then(|p| p.as_str()).map(String::from))
                .ok_or_else(|| EnvError::Denied("grep needs {\"pattern\": ...}".into()))?;
            grep_files(env, &pattern).map_err(|e| EnvError::Denied(e.to_string()))
        },
    )
}
