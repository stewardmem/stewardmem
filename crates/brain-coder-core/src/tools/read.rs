//! The read tool (RP3): line-numbered plain text, capped at
//! [`TOOL_OUTPUT_CAP`] with an honest footer, cut on a line (or, for one
//! overlong line, a CHAR) boundary — never a partial codepoint. Contents
//! flow through the seam only.

use brain_engine_sdk::env::{EnvError, ExecutionEnv, ToolDef};

use super::walker;
use super::{TOOL_OUTPUT_CAP, ToolError};

/// Room kept under [`TOOL_OUTPUT_CAP`] for the footer, so the output
/// with its footer always fits the cap and the loop never cuts it again.
const FOOTER_RESERVE: usize = 128;

/// The default window, in lines (rp8-replan P1.1).
pub const READ_DEFAULT_LIMIT: usize = 200;

/// Read the default window from line 1 (the pins' shorthand).
#[cfg(test)]
pub fn read_file(env: &ExecutionEnv, path: &str) -> Result<String, ToolError> {
    read_window(env, path, 1, READ_DEFAULT_LIMIT)
}

/// Read one window of a file as PLAIN text (rp8-replan P0.3, P1.1):
/// `N→line` rows from line `offset` (1-based), at most `limit` lines and
/// at most the byte budget, never a JSON envelope. A window that stops
/// before the end ends in `[lines A-B of N; continue with offset=B+1]`;
/// one line longer than the budget is cut on a char boundary and the
/// footer says so. The output with its footer always fits the cap.
pub fn read_window(
    env: &ExecutionEnv,
    path: &str,
    offset: usize,
    limit: usize,
) -> Result<String, ToolError> {
    let _ = walker::guard(env, path)?;
    let raw = env
        .fs
        .read(path)
        .map_err(|e| walker::read_refusal(env, path, e))?;
    let total = raw.lines().count();
    let offset = offset.max(1);
    let limit = limit.max(1);
    if total == 0 {
        return Ok("[the file is empty]\n".to_string());
    }
    if offset > total {
        return Ok(format!(
            "[offset {offset} is past the end: the file has {total} lines]\n"
        ));
    }
    // Unresolved merge conflicts anywhere in the file (gjc port 6): the
    // note's room comes off the budget, so output and note fit the cap.
    let conflict_note = super::conflict::note(&super::conflict::scan(&raw));
    let budget = TOOL_OUTPUT_CAP - FOOTER_RESERVE - conflict_note.as_ref().map_or(0, String::len);

    let mut out = String::new();
    let mut last_shown = offset - 1;
    let mut cut_mid_line = false;
    for (i, line) in raw.lines().enumerate().skip(offset - 1).take(limit) {
        let row = format!("{}\u{2192}{line}\n", i + 1);
        if out.len() + row.len() > budget {
            if out.is_empty() {
                // One line longer than the whole budget: show its head,
                // cut on a char boundary.
                let mut end = budget;
                while !row.is_char_boundary(end) {
                    end -= 1;
                }
                out.push_str(&row[..end]);
                out.push('\n');
                last_shown = i + 1;
                cut_mid_line = true;
            }
            break;
        }
        out.push_str(&row);
        last_shown = i + 1;
    }
    if last_shown < total || cut_mid_line {
        out.push_str(&format!("[lines {offset}-{last_shown} of {total}"));
        if cut_mid_line {
            out.push_str(&format!("; line {last_shown} cut at the output cap"));
        }
        if last_shown < total {
            out.push_str(&format!("; continue with offset={}", last_shown + 1));
        }
        out.push_str("]\n");
    }
    if let Some(note) = conflict_note {
        out.push_str(&note);
    }
    Ok(out)
}

/// A non-negative integer argument, if present and well-formed.
fn arg_usize(v: &serde_json::Value, key: &str) -> Result<Option<usize>, EnvError> {
    match v.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(n) => n
            .as_u64()
            .map(|n| Some(n as usize))
            .ok_or_else(|| EnvError::Denied(format!("read: {key} must be a positive integer"))),
    }
}

pub(crate) fn tool_def() -> ToolDef {
    ToolDef::new(
        "read",
        "Read a file inside the workspace as line-numbered text (N\u{2192}line). \
         Shows up to `limit` lines (default 200) from line `offset` (default 1); \
         the footer says how to continue. The N\u{2192} prefix is not part of the file.",
        r#"{"type":"object","required":["path"],"properties":{"path":{"type":"string","description":"workspace-relative path"},"offset":{"type":"integer","minimum":1,"description":"first line to show, 1-based (default 1)"},"limit":{"type":"integer","minimum":1,"description":"most lines to show (default 200)"}}}"#,
        move |env, args| {
            let v = serde_json::from_str::<serde_json::Value>(args)
                .map_err(|_| EnvError::Denied("read needs {\"path\": ...}".into()))?;
            let path = v
                .get("path")
                .and_then(|p| p.as_str())
                .map(String::from)
                .ok_or_else(|| EnvError::Denied("read needs {\"path\": ...}".into()))?;
            let offset = arg_usize(&v, "offset")?.unwrap_or(1);
            let limit = arg_usize(&v, "limit")?.unwrap_or(READ_DEFAULT_LIMIT);
            read_window(env, &path, offset, limit).map_err(|e| EnvError::Denied(e.refusal_text()))
        },
    )
}
