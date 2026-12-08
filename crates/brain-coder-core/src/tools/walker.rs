//! The shared bounded walker (RP3): `ignore`'s builder over the env's
//! root, gitignore honored WITHOUT a git repo (the coding-agent shape),
//! hidden files skipped by default, the row cap [`MAX_ROWS`] enforced
//! with an honest truncation flag, and every row root-RELATIVE — outputs
//! never leak an absolute path (the crate's Display law reaches tool
//! payloads).

use brain_engine_sdk::env::{EnvError, ExecutionEnv};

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
    let w = walk_scope(env, scope, cap);
    (w.rows, w.truncated)
}

/// One walk's result.
pub(crate) struct Walked {
    /// Root-relative rows, in a stable order.
    pub rows: Vec<String>,
    /// The cap cut the walk.
    pub truncated: bool,
    /// The scope itself exists (a missing scope walks to nothing, which
    /// without this flag reads the same as an empty directory).
    pub exists: bool,
}

/// [`walk_from`] with the scope's existence reported. Entries are
/// sorted by name within each directory, so two calls over the same
/// tree list the same files in the same order: `grep`'s `skip` paging
/// depends on it (gjc's native walker sorts its results by path for the
/// same reason, pi-natives `grep.rs:1425`).
pub(crate) fn walk_scope(env: &ExecutionEnv, scope: Option<&str>, cap: usize) -> Walked {
    let root = env.root.trim_end_matches('/').to_string();
    let start = match scope {
        Some(s) if !s.is_empty() && s != "." => format!("{root}/{}", s.trim_matches('/')),
        _ => root.clone(),
    };
    let mut builder = ignore::WalkBuilder::new(&start);
    builder
        .require_git(false)
        .hidden(true)
        .sort_by_file_name(|a, b| a.cmp(b));
    let mut rows = Vec::new();
    let mut truncated = false;
    let mut exists = false;
    for entry in builder.build() {
        let Ok(entry) = entry else { continue };
        if entry.depth() == 0 {
            exists = true;
        }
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
    Walked {
        rows,
        truncated,
        exists,
    }
}

/// Entries a directory listing shows per subdirectory (gjc
/// `READ_DIRECTORY_CHILD_LIMIT`, `read.ts:3609`); the listed directory's
/// own entries are not limited, as in gjc (`rootLimit: null`).
pub(crate) const LIST_CHILD_LIMIT: usize = 12;

/// One listed entry: its depth under the listed directory (1 or 2), its
/// name, and whether it is a directory.
pub(crate) struct Listed {
    pub depth: usize,
    pub name: String,
    pub dir: bool,
}

/// The entries of the directory at `rel` (root-relative) two levels
/// deep (gjc `READ_DIRECTORY_MAX_DEPTH`), sorted by name, gitignore and
/// hidden files skipped as every walk does, at most `cap` entries. `None`
/// when `rel` is not a directory. Returns the entries and whether the cap
/// cut them.
pub(crate) fn list_dir(env: &ExecutionEnv, rel: &str, cap: usize) -> Option<(Vec<Listed>, bool)> {
    let root = env.root.trim_end_matches('/');
    let start = match rel {
        "" | "." => root.to_string(),
        r => format!("{root}/{}", r.trim_matches('/')),
    };
    let mut builder = ignore::WalkBuilder::new(&start);
    builder
        .require_git(false)
        .hidden(true)
        .max_depth(Some(2))
        .sort_by_file_name(|a, b| a.cmp(b));
    let mut out = Vec::new();
    let mut is_dir = false;
    for entry in builder.build() {
        let Ok(entry) = entry else { continue };
        let dir = entry.file_type().is_some_and(|t| t.is_dir());
        if entry.depth() == 0 {
            if !dir {
                return None;
            }
            is_dir = true;
            continue;
        }
        if out.len() >= cap {
            return Some((out, true));
        }
        out.push(Listed {
            depth: entry.depth(),
            name: entry.file_name().to_string_lossy().into_owned(),
            dir,
        });
    }
    is_dir.then_some((out, false))
}

/// The lexical guard shared by the seam-path tools: no `..` segments, and
/// absolute forms must sit under the root.
pub(crate) fn guard(env: &ExecutionEnv, path: &str) -> Result<String, ToolError> {
    if path.split('/').any(|seg| seg == "..") {
        return Err(ToolError::PathEscape(path.to_string()));
    }
    let root = env.root.trim_end_matches('/');
    // On a component boundary: `/repo-other/x` is not under `/repo`.
    if path.starts_with('/') && path != root && !path.starts_with(&format!("{root}/")) {
        return Err(ToolError::PathEscape(path.to_string()));
    }
    Ok(if path.starts_with('/') {
        path.to_string()
    } else {
        format!("{root}/{path}")
    })
}

/// The path as the model should see it: root-relative, never absolute
/// (the Display law). An absolute path outside the root is shown as
/// given, since the model wrote it.
pub(crate) fn display(env: &ExecutionEnv, path: &str) -> String {
    let root = env.root.trim_end_matches('/');
    let rel = if path == root {
        "."
    } else {
        path.strip_prefix(&format!("{root}/")).unwrap_or(path)
    };
    let rel = rel.trim_start_matches("./");
    if rel.is_empty() {
        ".".to_string()
    } else {
        rel.to_string()
    }
}

/// A seam read's failure as a refusal the model can act on. Before this,
/// `read`, `grep`, `glob` and `find` passed the label-only `Display`
/// through, so a missing file reached the model as "tool seam error".
/// The message names the model's own path (root-relative) and never the
/// seam's internal error text.
pub(crate) fn read_refusal(env: &ExecutionEnv, path: &str, e: EnvError) -> ToolError {
    let shown = display(env, path);
    match e {
        EnvError::NotFound(_) => ToolError::Refused(format!(
            "{shown}: no such file; use glob or find to locate it"
        )),
        EnvError::Denied(m) => ToolError::Refused(m),
        // Internal: a directory, a file that is not UTF-8 text, or an I/O
        // failure. The seam's own text stays sealed.
        _ => ToolError::Refused(format!(
            "{shown}: cannot be read as text (a directory, a binary file, or unreadable)"
        )),
    }
}
