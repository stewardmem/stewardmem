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

/// Read one file as PLAIN text (rp8-replan P0.3): `N→line` rows, never a
/// JSON envelope (escaping pushed a capped text past the loop's model
/// cap). A cut lands on a line boundary and is named in a plain footer
/// `[lines A-B of N]`; one line longer than the cap is cut on a char
/// boundary and the footer says so.
pub fn read_file(env: &ExecutionEnv, path: &str) -> Result<String, ToolError> {
    let _ = walker::guard(env, path)?;
    let raw = env.fs.read(path).map_err(ToolError::from)?;
    let total = raw.lines().count();
    let budget = TOOL_OUTPUT_CAP - FOOTER_RESERVE;

    let mut out = String::new();
    let mut last_shown = 0usize;
    let mut cut_mid_line = false;
    for (i, line) in raw.lines().enumerate() {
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
        let first = usize::from(total > 0);
        out.push_str(&format!("[lines {first}-{last_shown} of {total}"));
        if cut_mid_line {
            out.push_str(&format!("; line {last_shown} cut at the output cap"));
        }
        out.push_str("]\n");
    }
    Ok(out)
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
