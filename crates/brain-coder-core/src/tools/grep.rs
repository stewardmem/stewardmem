//! The grep tool (RP3, rp8-replan P1.2): a FIXED-STRING search — no
//! regex dependency (a regex engine would be a new crate in this crate,
//! which the round's law forbids; Tier 0 greps literals, and that is the
//! honest scope). An optional `path` scopes the search to a directory or
//! one file. Output is plain text grouped per file; every cut is named.
//! Contents flow through the seam only; the walker supplies the
//! candidates.

use brain_engine_sdk::env::{EnvError, ExecutionEnv, ToolDef};

use super::walker;
use super::{MAX_ROWS, MAX_WALK, TOOL_OUTPUT_CAP, ToolError};

/// The longest matched line shown, in chars; a longer one ends in `…`.
const LINE_SHOW_CHARS: usize = 240;
/// Room kept under the cap for the footer.
const FOOTER_RESERVE: usize = 160;

/// Grep `pattern` (fixed string) through the walker's files under `path`
/// (or the whole root), contents read via the seam.
pub fn grep_files(
    env: &ExecutionEnv,
    pattern: &str,
    path: Option<&str>,
) -> Result<String, ToolError> {
    grep_capped(env, pattern, path, MAX_WALK)
}

/// [`grep_files`] with an explicit walk cap (the truncation pin's lever).
pub fn grep_capped(
    env: &ExecutionEnv,
    pattern: &str,
    path: Option<&str>,
    walk_cap: usize,
) -> Result<String, ToolError> {
    if pattern.is_empty() {
        return Err(ToolError::Refused("grep needs a pattern".into()));
    }
    let scope = match path {
        Some(p) if !p.is_empty() && p != "." => {
            let _ = walker::guard(env, p)?;
            let root = env.root.trim_end_matches('/');
            let rel = p
                .strip_prefix(root)
                .unwrap_or(p)
                .trim_start_matches("./")
                .trim_matches('/')
                .to_string();
            Some(rel)
        }
        _ => None,
    };
    let (files, walk_truncated) = walker::walk_from(env, scope.as_deref(), walk_cap);
    let budget = TOOL_OUTPUT_CAP - FOOTER_RESERVE;
    let mut out = String::new();
    let mut matches = 0usize;
    let mut files_hit = 0usize;
    let mut stopped = false;
    'files: for rel in &files {
        // Directories and non-text files have no readable content; the
        // seam's refusal for them is skipped, not an error.
        let Ok(content) = env.fs.read(rel) else {
            continue;
        };
        let mut header_done = false;
        for (i, line) in content.lines().enumerate() {
            if !line.contains(pattern) {
                continue;
            }
            if matches >= MAX_ROWS {
                stopped = true;
                break 'files;
            }
            let shown: String = if line.chars().count() > LINE_SHOW_CHARS {
                let mut s: String = line.chars().take(LINE_SHOW_CHARS).collect();
                s.push('…');
                s
            } else {
                line.to_string()
            };
            let mut chunk = String::new();
            if !header_done {
                chunk.push_str(rel);
                chunk.push('\n');
            }
            chunk.push_str(&format!("{}: {shown}\n", i + 1));
            if out.len() + chunk.len() > budget {
                stopped = true;
                break 'files;
            }
            if !header_done {
                header_done = true;
                files_hit += 1;
            }
            out.push_str(&chunk);
            matches += 1;
        }
    }
    let where_ = scope.as_deref().unwrap_or(".");
    if matches == 0 {
        out.push_str(&format!("[no matches for the text in {where_}]\n"));
    } else if stopped {
        out.push_str(&format!(
            "[stopped after {matches} matches in {files_hit} files; narrow the text or give a path]\n"
        ));
    } else {
        out.push_str(&format!("[{matches} matches in {files_hit} files]\n"));
    }
    if walk_truncated {
        out.push_str(&format!(
            "[the search covered only the first {walk_cap} files; give a narrower path]\n"
        ));
    }
    Ok(out)
}

pub(crate) fn tool_def() -> ToolDef {
    ToolDef::new(
        "grep",
        "Search workspace file contents for literal text (not a regex). \
         Results are grouped per file as `line: text`. Give `path` (a directory \
         or a file) to search only there.",
        r#"{"type":"object","required":["pattern"],"properties":{"pattern":{"type":"string","description":"literal text to find (not a regex)"},"path":{"type":"string","description":"optional workspace-relative directory or file to search in"}}}"#,
        move |env, args| {
            let v = serde_json::from_str::<serde_json::Value>(args)
                .map_err(|_| EnvError::Denied("grep needs {\"pattern\": ...}".into()))?;
            let pattern = v
                .get("pattern")
                .and_then(|p| p.as_str())
                .map(String::from)
                .ok_or_else(|| EnvError::Denied("grep needs {\"pattern\": ...}".into()))?;
            let path = v.get("path").and_then(|p| p.as_str()).map(String::from);
            grep_files(env, &pattern, path.as_deref())
                .map_err(|e| EnvError::Denied(e.refusal_text()))
        },
    )
}
