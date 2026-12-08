//! The write tool (RP7): create or overwrite one workspace file. The
//! envelope gates it — a read-only env refuses before any effect (the
//! SDK's typed refusal; the tool adds no bypass). Contents flow through
//! the seam only; the path rides the same lexical guard every tool uses.

use brain_engine_sdk::env::{EnvError, ExecutionEnv, ToolDef};

use super::ToolError;
use super::{generated, walker};
use crate::edit::lock as path_lock;

/// Write one file: creates parent directories at the seam, overwrites
/// whole. The JSON envelope `{path, bytes}` names what landed — the
/// model's confirmation is the fact, not a promise.
///
/// The write holds the path's mutation lock (the same one `edit` takes,
/// keyed by the guarded path), and under it the generated-file guard
/// reads the current file: an existing generated file is refused, and a
/// new file is refused only when its name is a generated-file name
/// (gjc `write.ts:780`, `auto-generated-guard.ts:313`).
pub fn write_file(env: &ExecutionEnv, path: &str, content: &str) -> Result<String, ToolError> {
    let key = walker::guard(env, path)?;
    let shown = walker::display(env, path);
    path_lock::with_path_lock(&key, || {
        Ok((|| {
            match env.fs.read(path) {
                Ok(current) => generated::check(&shown, &current)?,
                // A new file, or one the seam cannot read as text (a
                // binary file, a directory): only the name is checked, and
                // the write below refuses what cannot be written.
                Err(_) => generated::check_name(&shown)?,
            }
            // `env.write_file` is the gate: a read-only env refuses here,
            // typed, before the seam is consulted (RP7's first prove).
            env.write_file(path, content).map_err(ToolError::from)
        })())
    })
    .map_err(|_| {
        ToolError::Refused(format!(
            "write refused: another edit holds {shown}'s mutation lock"
        ))
    })??;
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
            // `file_path` is the spelling pi and Claude-style tools use.
            let path = parsed
                .get("path")
                .or_else(|| parsed.get("file_path"))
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
