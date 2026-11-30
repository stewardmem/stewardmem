//! The edit tool (RP7): one old→new replacement through RP4's replace
//! ladder, under the path's mutation lock. D-7 enforced here, verbatim:
//! an ambiguous match is REFUSED with its diagnostics (count, first line,
//! strategy), `old == new` is a typed NoOp (never a silent success), and
//! a not-found refusal carries the closest match. A read-only env refuses
//! at the write — nothing touched.

use brain_engine_sdk::env::{EnvError, ExecutionEnv, ToolDef};

use super::ToolError;
use super::walker;
use crate::edit::lock as path_lock;
use crate::edit::replace::apply_replace;

/// Edit one file: seek `old_string` through the strategy ladder, splice
/// `new_string`, write back through the seam. `replace_all` splices every
/// occurrence; without it a second occurrence is the refusal.
pub fn edit_file(
    env: &ExecutionEnv,
    path: &str,
    old_string: &str,
    new_string: &str,
    replace_all: bool,
) -> Result<String, ToolError> {
    let _ = walker::guard(env, path)?;
    let original = env.fs.read(path).map_err(ToolError::from)?;
    let edited = path_lock::with_path_lock(path, || {
        apply_replace(&original, old_string, new_string, replace_all)
            .map_err(crate::edit::ToolPatchError::from)
    })
    .map_err(|e| ToolError::Refused(patch_refusal(&e)))?;
    // The write is the envelope gate's second half: a read-only env
    // refuses HERE, after the edit verified — nothing touched either way.
    env.write_file(path, &edited).map_err(ToolError::from)?;
    let envelope = serde_json::json!({ "path": path, "bytes": edited.len() });
    Ok(envelope.to_string())
}

/// D-7's diagnostic surface, verbatim from the ladder's error vocabulary
/// (through the patch error's own From bridge): the model's next turn can
/// act on these — the count tells it how many sites matched, the strategy
/// tells it what almost matched.
fn patch_refusal(e: &crate::edit::ToolPatchError) -> String {
    use crate::edit::ToolPatchError;
    match e {
        ToolPatchError::EmptySearch => "edit refused: old_string is empty".into(),
        ToolPatchError::NoOp => {
            "edit refused: old_string equals new_string — nothing to do (a no-op is a refusal, \
             never a silent success)"
                .into()
        }
        ToolPatchError::NotFound { closest_text } => match closest_text {
            Some(text) => format!("edit refused: old_string not found; closest match: {text}"),
            None => "edit refused: old_string not found".into(),
        },
        ToolPatchError::Ambiguous {
            first_index,
            count,
            strategy,
        } => format!(
            "edit refused: old_string matches {count} times (first at line {}) via `{strategy}`; \
             pass replace_all or narrow old_string",
            first_index + 1,
        ),
        ToolPatchError::PathLocked(path) => {
            format!("edit refused: another closure holds {path}'s mutation lock")
        }
        other => format!("edit refused: {other}"),
    }
}

pub(crate) fn tool_def() -> ToolDef {
    ToolDef::new(
        "edit",
        "Replace old_string with new_string in one workspace file; ambiguous matches refuse.",
        r#"{"type":"object","required":["path","old_string","new_string"],"properties":{"path":{"type":"string","description":"workspace-relative path"},"old_string":{"type":"string"},"new_string":{"type":"string"},"replace_all":{"type":"boolean","description":"splice every occurrence (default false)"}}}"#,
        move |env, args| {
            let parsed: serde_json::Value = serde_json::from_str(args).map_err(|_| {
                EnvError::Denied(
                    r#"edit needs {"path": ..., "old_string": ..., "new_string": ...}"#.into(),
                )
            })?;
            let path = parsed
                .get("path")
                .and_then(|p| p.as_str())
                .ok_or_else(|| EnvError::Denied(r#"edit needs {"path": ...}"#.into()))?;
            let old = parsed
                .get("old_string")
                .and_then(|p| p.as_str())
                .ok_or_else(|| EnvError::Denied(r#"edit needs {"old_string": ...}"#.into()))?;
            let new = parsed
                .get("new_string")
                .and_then(|p| p.as_str())
                .ok_or_else(|| EnvError::Denied(r#"edit needs {"new_string": ...}"#.into()))?;
            let replace_all = parsed
                .get("replace_all")
                .and_then(|p| p.as_bool())
                .unwrap_or(false);
            edit_file(env, path, old, new, replace_all)
                .map_err(|e| EnvError::Denied(e.refusal_text()))
        },
    )
}
