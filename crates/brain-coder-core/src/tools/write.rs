//! The write tool (RP7): create or overwrite one workspace file. The
//! envelope gates it — a read-only env refuses before any effect (the
//! SDK's typed refusal; the tool adds no bypass). Contents flow through
//! the seam only; the path rides the same lexical guard every tool uses.

use brain_engine_sdk::env::{EnvError, ExecutionEnv, ToolDef};

use super::ToolError;
use super::walker;

/// Write one file: creates parent directories at the seam, overwrites
/// whole. The JSON envelope `{path, bytes}` names what landed — the
/// model's confirmation is the fact, not a promise.
pub fn write_file(env: &ExecutionEnv, path: &str, content: &str) -> Result<String, ToolError> {
    let _ = walker::guard(env, path)?;
    // `env.write_file` is the gate: a read-only env refuses here, typed,
    // before the seam is consulted — nothing touched (RP7's first prove).
    env.write_file(path, content).map_err(ToolError::from)?;
    let envelope = serde_json::json!({ "path": path, "bytes": content.len() });
    Ok(envelope.to_string())
}

pub(crate) fn tool_def() -> ToolDef {
    ToolDef::new(
        "write",
        "Write one file inside the workspace: creates or overwrites whole.",
        r#"{"type":"object","required":["path","content"],"properties":{"path":{"type":"string","description":"workspace-relative path"},"content":{"type":"string","description":"the full file contents"}}}"#,
        move |env, args| {
            let parsed: serde_json::Value = serde_json::from_str(args).map_err(|_| {
                EnvError::Denied(r#"write needs {"path": ..., "content": ...}"#.into())
            })?;
            let path = parsed
                .get("path")
                .and_then(|p| p.as_str())
                .ok_or_else(|| EnvError::Denied(r#"write needs {"path": ...}"#.into()))?;
            let content = parsed
                .get("content")
                .and_then(|c| c.as_str())
                .ok_or_else(|| EnvError::Denied(r#"write needs {"content": ...}"#.into()))?;
            write_file(env, path, content).map_err(|e| EnvError::Denied(e.refusal_text()))
        },
    )
}
