//! The shared bounded walker (RP3): `ignore`'s builder over the env's
//! root, gitignore honored WITHOUT a git repo (the coding-agent shape),
//! hidden files skipped by default, the row cap [`MAX_ROWS`] enforced
//! with an honest truncation flag, and every row root-RELATIVE — outputs
//! never leak an absolute path (the crate's Display law reaches tool
//! payloads).

use brain_engine_sdk::env::ExecutionEnv;

use super::{MAX_WALK, ToolError};

/// Walk the env's root, bounded by [`MAX_WALK`]. Returns `(rows,
/// truncated)` — rows are root-relative paths; `truncated` says the cap
/// cut the walk.
pub(crate) fn walk(env: &ExecutionEnv) -> (Vec<String>, bool) {
    walk_from(env, None, MAX_WALK)
}

/// Walk from `scope` (a root-relative directory or file, already
/// guarded) or the root, visiting at most `cap` entries. Rows stay
/// root-relative.
pub(crate) fn walk_from(
    env: &ExecutionEnv,
    scope: Option<&str>,
    cap: usize,
) -> (Vec<String>, bool) {
    let root = env.root.trim_end_matches('/').to_string();
    let start = match scope {
        Some(s) if !s.is_empty() && s != "." => format!("{root}/{}", s.trim_matches('/')),
        _ => root.clone(),
    };
    let mut builder = ignore::WalkBuilder::new(&start);
    builder.require_git(false).hidden(true);
    let mut rows = Vec::new();
    let mut truncated = false;
    for entry in builder.build() {
        let Ok(entry) = entry else { continue };
        let Ok(path) = entry.path().strip_prefix(&root) else {
            continue;
        };
        if path.as_os_str().is_empty() {
            continue; // the root itself
        }
        if rows.len() >= cap {
            truncated = true;
            break;
        }
        rows.push(path.to_string_lossy().into_owned());
    }
    (rows, truncated)
}

/// The lexical guard shared by the seam-path tools: no `..` segments, and
/// absolute forms must sit under the root.
pub(crate) fn guard(env: &ExecutionEnv, path: &str) -> Result<String, ToolError> {
    if path.split('/').any(|seg| seg == "..") {
        return Err(ToolError::PathEscape(path.to_string()));
    }
    let root = env.root.trim_end_matches('/');
    if path.starts_with('/') && !path.starts_with(root) {
        return Err(ToolError::PathEscape(path.to_string()));
    }
    Ok(if path.starts_with('/') {
        path.to_string()
    } else {
        format!("{root}/{path}")
    })
}
