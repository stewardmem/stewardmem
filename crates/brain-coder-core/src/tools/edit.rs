//! The edit tool (RP7; rp8-replan P1.3): one old→new replacement under
//! the path's mutation lock. The matcher is exact text, then one
//! normalized pass (quotes, dashes, space variants, line endings,
//! trailing whitespace) — never the RP4 ladder's partial or fuzzy rungs,
//! which could rewrite whole lines after an exact miss. D-7 holds: an
//! ambiguous match is REFUSED with its count and first line, `old == new`
//! is a typed NoOp, and a miss names the closest line by number. Success
//! returns a short snippet around each change and the new line count. A
//! pasted `N→` gutter is stripped. A read-only env refuses at the write —
//! nothing touched.

use brain_engine_sdk::env::{EnvError, ExecutionEnv, ToolDef};

use super::ToolError;
use super::walker;
use crate::edit::exact::{ExactError, apply_exact};
use crate::edit::lock as path_lock;

/// Lines of context shown around each change.
const SNIPPET_CONTEXT: usize = 3;
/// At most this many changes get a snippet (a replace_all can hit many).
const SNIPPET_MAX_CHANGES: usize = 3;
/// The longest snippet line shown, in chars.
const SNIPPET_LINE_CHARS: usize = 200;

/// Edit one file: find `old_string` (exact, then normalized), splice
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
    let applied = path_lock::with_path_lock(path, || {
        Ok(apply_exact(&original, old_string, new_string, replace_all))
    })
    .map_err(|_| {
        ToolError::Refused(format!(
            "edit refused: another closure holds {path}'s mutation lock"
        ))
    })?
    .map_err(|e| ToolError::Refused(refusal(&e)))?;
    // The write is the envelope gate's second half: a read-only env
    // refuses HERE, after the edit verified — nothing touched either way.
    env.write_file(path, &applied.content)
        .map_err(ToolError::from)?;
    Ok(summary(path, &applied))
}

/// The success text: the change count, the new line count, and a numbered
/// snippet around each change (the first few).
fn summary(path: &str, applied: &crate::edit::exact::Applied) -> String {
    let lines: Vec<&str> = applied.content.lines().collect();
    let n = applied.spans.len();
    let mut out = format!(
        "edited {path}: {n} replacement{} ({}); the file now has {} lines\n",
        if n == 1 { "" } else { "s" },
        applied.strategy,
        lines.len()
    );
    for &(first, last) in applied.spans.iter().take(SNIPPET_MAX_CHANGES) {
        let from = first.saturating_sub(SNIPPET_CONTEXT).max(1);
        let to = (last + SNIPPET_CONTEXT).min(lines.len());
        out.push_str(&format!("--- lines {from}-{to}:\n"));
        for no in from..=to {
            let text: String = lines
                .get(no - 1)
                .map(|l| l.chars().take(SNIPPET_LINE_CHARS).collect())
                .unwrap_or_default();
            out.push_str(&format!("{no}\u{2192}{text}\n"));
        }
    }
    if n > SNIPPET_MAX_CHANGES {
        out.push_str(&format!(
            "[{} more changes not shown]\n",
            n - SNIPPET_MAX_CHANGES
        ));
    }
    out
}

/// D-7's diagnostic surface: the model's next turn acts on these.
fn refusal(e: &ExactError) -> String {
    match e {
        ExactError::EmptySearch => "edit refused: old_string is empty".into(),
        ExactError::NoOp => {
            "edit refused: old_string equals new_string — nothing to do (a no-op is a refusal, \
             never a silent success)"
                .into()
        }
        ExactError::NotFound { closest } => match closest {
            Some((line, text)) => format!(
                "edit refused: old_string not found (exact, or after normalizing quotes, dashes \
                 and trailing spaces); the closest line is line {line}: {text} — read that \
                 region and copy the text exactly"
            ),
            None => "edit refused: old_string not found (exact, or after normalizing quotes, \
                     dashes and trailing spaces); read the file and copy the text exactly"
                .into(),
        },
        ExactError::Ambiguous {
            count,
            first_line,
            strategy,
        } => format!(
            "edit refused: old_string matches {count} times (first at line {first_line}) via \
             `{strategy}`; pass replace_all or add surrounding lines to old_string"
        ),
    }
}

pub(crate) fn tool_def() -> ToolDef {
    ToolDef::new(
        "edit",
        "Replace old_string with new_string in one workspace file. old_string must match the file \
         exactly (quotes, dashes and trailing spaces are forgiven) and only once unless \
         replace_all; include enough lines to make it unique. Do not include the N\u{2192} \
         line-number prefix. Returns the changed lines.",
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
