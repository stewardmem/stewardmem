//! The read tool (RP3): line-numbered plain text, capped at
//! [`TOOL_OUTPUT_CAP`] with an honest footer, cut on a line (or, for one
//! overlong line, a CHAR) boundary — never a partial codepoint. Contents
//! flow through the seam only.

use brain_engine_sdk::env::{EnvError, ExecutionEnv, ToolDef};

use super::walker;
use super::{MAX_ROWS, MAX_WALK, TOOL_OUTPUT_CAP, ToolError};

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
///
/// When the path is not a readable file (gjc port 8): a directory is
/// listed two levels deep; a missing path that ends in a line selector
/// (`src/a.rs:10-20`, gjc's `path:sel`) reads that range; and a missing
/// path that exactly one workspace path ends with is read from there,
/// with a first line that says so.
pub fn read_window(
    env: &ExecutionEnv,
    path: &str,
    offset: usize,
    limit: usize,
) -> Result<String, ToolError> {
    read_at(env, path, offset, limit, true, 0)
}

/// How many times one read may resolve its path again, a line selector
/// or a suffix match each counting one (hardening 4.1). A path of many
/// selectors recursed once per segment; the cap stops it by name.
const READ_RESOLVE_DEPTH: usize = 4;

fn read_at(
    env: &ExecutionEnv,
    path: &str,
    offset: usize,
    limit: usize,
    resolve: bool,
    depth: usize,
) -> Result<String, ToolError> {
    let _ = walker::guard(env, path)?;
    match env.fs.read(path) {
        Ok(raw) => Ok(render_window(&raw, offset, limit)),
        Err(EnvError::NotFound(m)) if resolve => {
            if let Some((base, sel_offset, sel_limit)) = split_selector(path)? {
                if depth >= READ_RESOLVE_DEPTH {
                    return Err(ToolError::Refused(format!(
                        "read refused: more than {READ_RESOLVE_DEPTH} line selectors on one \
                         path; name one range"
                    )));
                }
                return read_at(env, base, sel_offset, sel_limit, true, depth + 1);
            }
            let shown = walker::display(env, path);
            match suffix_matches(env, path).as_slice() {
                [found] => {
                    let body = read_at(env, found, offset, limit, false, depth + 1)?;
                    Ok(format!(
                        "[path {shown} not found; showing {found}, the one path that ends with \
                         it]\n{body}"
                    ))
                }
                [] => Err(walker::read_refusal(env, path, EnvError::NotFound(m))),
                many => {
                    let listed: Vec<&str> =
                        many.iter().take(SUFFIX_SHOWN).map(String::as_str).collect();
                    let more = many.len().saturating_sub(SUFFIX_SHOWN);
                    let tail = if more > 0 {
                        format!(" and {more} more")
                    } else {
                        String::new()
                    };
                    Err(ToolError::Refused(format!(
                        "{shown}: no such file; {} paths end with it: {}{tail}; read one of them",
                        many.len(),
                        listed.join(", ")
                    )))
                }
            }
        }
        // The seam reads text only: a directory fails here as internal.
        Err(e @ EnvError::Internal(_)) => {
            let rel = walker::display(env, path);
            match walker::list_dir(env, &rel, MAX_ROWS) {
                Some((entries, cut)) => Ok(render_listing(&rel, &entries, cut)),
                None => Err(walker::read_refusal(env, path, e)),
            }
        }
        Err(e) => Err(walker::read_refusal(env, path, e)),
    }
}

/// How many candidates an ambiguous suffix refusal names.
const SUFFIX_SHOWN: usize = 5;

/// The workspace paths that end with `path` on a component boundary,
/// compared as text (gjc builds a glob from the path, `read.ts:1176`, so
/// `pages/[id].tsx` was a character class that matched `pages/i.tsx` and
/// never itself). An absolute path is never resolved.
fn suffix_matches(env: &ExecutionEnv, path: &str) -> Vec<String> {
    let want = path.replace('\\', "/");
    let want = want.trim_start_matches("./").trim_end_matches('/');
    if want.is_empty() || path.starts_with('/') {
        return Vec::new();
    }
    let tail = format!("/{want}");
    let (rows, _) = walker::walk_from(env, None, MAX_WALK);
    rows.into_iter().filter(|r| r.ends_with(&tail)).collect()
}

/// gjc's line selector on a path (`path-utils.ts:148`, `read.ts:1303`):
/// `N`, `N-`, `N-M`, `N+K`, each number with an optional `L`, and an
/// optional `:raw` before or after (accepted; the native read is always
/// line-numbered). Returns the base path, offset and limit, or `None`
/// when the path ends in no selector. Tried only after the path as
/// written was not found, so a file whose name holds a colon still reads
/// (gjc splits first).
fn split_selector(path: &str) -> Result<Option<(&str, usize, usize)>, ToolError> {
    let Some((mut base, mut sel)) = path.rsplit_once(':') else {
        return Ok(None);
    };
    if sel.eq_ignore_ascii_case("raw") {
        let Some((b, s)) = base.rsplit_once(':') else {
            return Ok(None);
        };
        (base, sel) = (b, s);
    } else if let Some((b, r)) = base.rsplit_once(':')
        && r.eq_ignore_ascii_case("raw")
    {
        base = b;
    }
    if base.is_empty() {
        return Ok(None);
    }
    if sel.contains(',') && sel.split(',').all(|c| parse_range(c).is_some()) {
        return Err(ToolError::Refused(format!(
            "read refused: {sel} names several ranges; read one range per call"
        )));
    }
    let Some((start, end)) = parse_range(sel) else {
        return Ok(None);
    };
    if start == 0 {
        return Err(ToolError::Refused(
            "read refused: line 0 does not exist; lines are 1-based".into(),
        ));
    }
    let limit = match end {
        Some(Err(())) => {
            return Err(ToolError::Refused(format!(
                "read refused: {sel}: the end is before the start"
            )));
        }
        Some(Ok(end)) => (end - start).saturating_add(1),
        None => READ_DEFAULT_LIMIT,
    };
    Ok(Some((base, start, limit)))
}

/// One range chunk: `(start, None)` for an open end, `(start, Some(Ok(end)))`
/// for a closed one, `Some(Err)` when the end is before the start or a
/// count is 0.
#[allow(clippy::type_complexity)]
fn parse_range(chunk: &str) -> Option<(usize, Option<Result<usize, ()>>)> {
    let num = |t: &str| -> Option<usize> {
        let t = t.strip_prefix(['L', 'l']).unwrap_or(t);
        (!t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()))
            .then(|| t.parse().ok())
            .flatten()
    };
    if let Some(start) = num(chunk) {
        return Some((start, None));
    }
    let i = chunk.find(['-', '+'])?;
    let (a, sep, b) = (&chunk[..i], &chunk[i..i + 1], &chunk[i + 1..]);
    let start = num(a)?;
    if b.is_empty() && sep == "-" {
        return Some((start, None));
    }
    let n = num(b)?;
    Some(match sep {
        "+" if n == 0 => (start, Some(Err(()))),
        "+" => (start, Some(Ok(start.saturating_add(n - 1)))),
        _ if n < start => (start, Some(Err(()))),
        _ => (start, Some(Ok(n))),
    })
}

/// A directory listing: the directory, then its entries two levels deep
/// (a subdirectory's first [`walker::LIST_CHILD_LIMIT`] entries, the rest
/// counted), directories marked with a trailing `/`.
fn render_listing(rel: &str, entries: &[walker::Listed], cut: bool) -> String {
    let budget = TOOL_OUTPUT_CAP - FOOTER_RESERVE;
    let head = if rel == "." {
        "./".to_string()
    } else {
        format!("{}/", rel.trim_end_matches('/'))
    };
    let mut out = format!("{head}\n");
    if entries.is_empty() {
        out.push_str("(empty directory)\n");
        return out;
    }
    let mut shown = 0usize;
    let mut cut_bytes = false;
    let mut i = 0;
    while i < entries.len() {
        let e = &entries[i];
        let row = format!("  {}{}\n", e.name, if e.dir { "/" } else { "" });
        if out.len() + row.len() > budget {
            cut_bytes = true;
            break;
        }
        out.push_str(&row);
        shown += 1;
        i += 1;
        // The subdirectory's own entries follow it.
        let kids = entries[i..].iter().take_while(|k| k.depth == 2).count();
        for k in entries[i..i + kids].iter().take(walker::LIST_CHILD_LIMIT) {
            let row = format!("    {}{}\n", k.name, if k.dir { "/" } else { "" });
            if out.len() + row.len() > budget {
                cut_bytes = true;
                break;
            }
            out.push_str(&row);
            shown += 1;
        }
        if cut_bytes {
            break;
        }
        if kids > walker::LIST_CHILD_LIMIT {
            out.push_str(&format!(
                "    \u{2026} {} more\n",
                kids - walker::LIST_CHILD_LIMIT
            ));
        }
        i += kids;
    }
    if cut || cut_bytes {
        out.push_str(&format!(
            "[listing cut after {shown} entries; use glob or find to list the rest]\n"
        ));
    }
    out
}

/// One window of a file's text, as described on [`read_window`].
fn render_window(raw: &str, offset: usize, limit: usize) -> String {
    let total = raw.lines().count();
    let offset = offset.max(1);
    let limit = limit.max(1);
    if total == 0 {
        return "[the file is empty]\n".to_string();
    }
    if offset > total {
        return format!("[offset {offset} is past the end: the file has {total} lines]\n");
    }
    // Unresolved merge conflicts anywhere in the file (gjc port 6): the
    // note's room comes off the budget, so output and note fit the cap.
    let conflict_note = super::conflict::note(&super::conflict::scan(raw));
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
    out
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
         the footer says how to continue. The N\u{2192} prefix is not part of the file. \
         A directory path lists its entries.",
        r#"{"type":"object","required":["path"],"properties":{"path":{"type":"string","description":"workspace-relative path"},"offset":{"type":"integer","minimum":1,"description":"first line to show, 1-based (default 1)"},"limit":{"type":"integer","minimum":1,"description":"most lines to show (default 200)"}}}"#,
        move |env, args| {
            let v = serde_json::from_str::<serde_json::Value>(args)
                .map_err(|_| EnvError::Denied("read needs {\"path\": ...}".into()))?;
            // `file_path` is pi's and Claude-style tools' spelling; gjc's
            // `sel` is a line selector joined onto the path (gjc port 8).
            let mut path = v
                .get("path")
                .or_else(|| v.get("file_path"))
                .and_then(|p| p.as_str())
                .map(String::from)
                .ok_or_else(|| EnvError::Denied("read needs {\"path\": ...}".into()))?;
            if let Some(sel) = v.get("sel").and_then(|s| s.as_str())
                && !sel.is_empty()
                && v.get("offset").is_none()
                && v.get("limit").is_none()
            {
                path = format!("{path}:{sel}");
            }
            let offset = arg_usize(&v, "offset")?.unwrap_or(1);
            let limit = arg_usize(&v, "limit")?.unwrap_or(READ_DEFAULT_LIMIT);
            read_window(env, &path, offset, limit).map_err(|e| EnvError::Denied(e.refusal_text()))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::super::tests::{TempSeam, TempTree};
    use super::*;
    use crate::tools::ToolRegistry;
    use std::sync::Arc;

    fn env(t: &TempTree) -> ExecutionEnv {
        ExecutionEnv {
            fs: Arc::new(TempSeam::new(t.root.clone())),
            read_only: true,
            allow_process: false,
            root: t.root.to_string_lossy().into_owned(),
            allowed_commands: Vec::new(),
        }
    }

    fn call(e: &ExecutionEnv, args: &str) -> Result<String, String> {
        ToolRegistry::tier0()
            .dispatch(e, "read", args)
            .map_err(|x| x.refusal_text())
    }

    fn numbered(n: usize) -> String {
        (1..=n).map(|i| format!("l{i}\n")).collect()
    }

    /// Hardening plan 4.1, the reproduction: a path of many line
    /// selectors (`a:1:1:...:1`) on a spawned thread, whose default stack
    /// (2 MiB) is the stack a coding run gets. Answer (2026-12-08, macOS):
    /// no overflow. At 20,000 segments the seam refuses the over-long
    /// path before the first recursion; under PATH_MAX (400 segments)
    /// `read_at` recurses once per segment and returns. The depth is
    /// bounded by PATH_MAX / 2, not by a cap of ours; step 10 adds one.
    #[test]
    fn many_line_selectors_do_not_overflow_the_run_stack() {
        let t = TempTree::new("read-sel-deep");
        t.write("a", &numbered(3));
        for segments in [400, 20_000] {
            let e = env(&t);
            let args =
                serde_json::json!({ "path": format!("a{}", ":1".repeat(segments)) }).to_string();
            let out = std::thread::spawn(move || call(&e, &args))
                .join()
                .expect("the read thread returned");
            assert!(
                out.is_err(),
                "{segments} segments: a selector chain is not a read"
            );
        }
        // Step 10: the chain stops at the depth cap, by name, not at
        // PATH_MAX.
        let e = env(&t);
        let err = call(
            &e,
            &serde_json::json!({ "path": "a:1:1:1:1:1:1" }).to_string(),
        )
        .expect_err("six selectors");
        assert!(err.contains("line selectors"), "named: {err}");
        let one = call(&e, r#"{"path":"a:2"}"#).expect("one selector reads");
        assert!(one.starts_with("2\u{2192}l2\n"), "{one}");
    }

    /// Hardening B7: a `+` count near `usize::MAX` saturates instead of
    /// overflowing (a test build panicked on it).
    #[test]
    fn a_huge_line_count_saturates() {
        let t = TempTree::new("read-sel-huge");
        t.write("a", &numbered(3));
        let e = env(&t);
        let out = call(&e, &format!(r#"{{"path":"a:2+{}"}}"#, usize::MAX)).expect("reads");
        assert!(out.starts_with("2\u{2192}l2\n"), "{out}");
    }

    /// gjc's `path:sel` line selectors, its `sel` argument, and pi's
    /// `file_path` spelling.
    #[test]
    fn ported_gjc_line_selectors() {
        let t = TempTree::new("read-sel");
        t.write("a.rs", &numbered(30));
        let e = env(&t);
        let r = |a: &str| call(&e, a).expect("read");
        let want = "10\u{2192}l10\n11\u{2192}l11\n12\u{2192}l12\n[lines 10-12 of 30; continue with offset=13]\n";
        assert_eq!(r(r#"{"path":"a.rs:10-12"}"#), want);
        assert_eq!(r(r#"{"path":"a.rs:L10-L12"}"#), want);
        assert_eq!(r(r#"{"path":"a.rs:10+3"}"#), want);
        assert_eq!(r(r#"{"path":"a.rs:10-12:raw"}"#), want);
        assert_eq!(r(r#"{"path":"a.rs","sel":"10-12"}"#), want);
        assert_eq!(r(r#"{"file_path":"a.rs","offset":10,"limit":3}"#), want);
        assert!(r(r#"{"path":"a.rs:29"}"#).starts_with("29\u{2192}l29\n30\u{2192}l30\n"));
        assert!(r(r#"{"path":"a.rs:29-"}"#).starts_with("29\u{2192}l29\n"));
    }

    /// gjc's selector refusals, and the multi-range case named.
    #[test]
    fn ported_gjc_bad_selectors_are_refused_by_name() {
        let t = TempTree::new("read-sel-bad");
        t.write("a.rs", &numbered(5));
        let e = env(&t);
        let err = |a: &str| call(&e, a).expect_err("refused");
        assert!(err(r#"{"path":"a.rs:0"}"#).contains("lines are 1-based"));
        assert!(err(r#"{"path":"a.rs:4-2"}"#).contains("the end is before the start"));
        assert!(err(r#"{"path":"a.rs:1-2,4-5"}"#).contains("read one range per call"));
        // Not a selector: the path is simply missing.
        assert!(err(r#"{"path":"a.rs:x"}"#).starts_with("a.rs:x: no such file"));
    }

    /// FIX vs gjc `path-utils.ts:148` (which splits first): a file whose
    /// name ends in a colon and digits reads as itself.
    #[test]
    fn pinned_fix_a_file_named_with_a_colon_reads_as_itself() {
        let t = TempTree::new("read-colon");
        t.write("notes:2", "x\ny\nz\n");
        t.write("notes", &numbered(5));
        let e = env(&t);
        assert_eq!(
            call(&e, r#"{"path":"notes:2"}"#).expect("read"),
            "1\u{2192}x\n2\u{2192}y\n3\u{2192}z\n"
        );
    }

    /// gjc: a directory is listed two levels deep, a subdirectory's
    /// entries capped at 12 with the rest counted.
    #[test]
    fn ported_gjc_directory_listing() {
        let t = TempTree::new("read-dir");
        t.write("src/main.rs", "");
        for i in 0..14 {
            t.write(&format!("src/many/f{i:02}.rs"), "");
        }
        t.write("src/many/deep/x.rs", "");
        t.write("empty/.keep", "");
        let e = env(&t);
        let out = call(&e, r#"{"path":"src"}"#).expect("list");
        assert!(
            out.starts_with("src/\n  main.rs\n  many/\n    deep/\n    f00.rs\n"),
            "{out}"
        );
        assert!(out.contains("    f10.rs\n    \u{2026} 3 more\n"), "{out}");
        assert!(!out.contains("x.rs"), "two levels only: {out}");
        // Hidden files are skipped as every walk skips them.
        assert_eq!(
            call(&e, r#"{"path":"empty"}"#).expect("list"),
            "empty/\n(empty directory)\n"
        );
        assert!(
            call(&e, r#"{"path":"."}"#)
                .expect("root")
                .starts_with("./\n  empty/\n")
        );
    }

    /// gjc: a missing path one workspace path ends with is read there,
    /// and the first line says so.
    #[test]
    fn ported_gjc_unique_suffix_resolution() {
        let t = TempTree::new("read-suffix");
        t.write("crates/core/src/lib.rs", "pub fn x() {}\n");
        let e = env(&t);
        let out = call(&e, r#"{"path":"core/src/lib.rs"}"#).expect("resolved");
        assert_eq!(
            out,
            "[path core/src/lib.rs not found; showing crates/core/src/lib.rs, the one path that \
             ends with it]\n1\u{2192}pub fn x() {}\n"
        );
        // Only on a component boundary: `re/src/lib.rs` is not a suffix.
        assert!(call(&e, r#"{"path":"re/src/lib.rs"}"#).is_err());
    }

    /// FIX vs gjc `read.ts:1176`: the path is compared as text, not as a
    /// glob, so brackets in a route name match only themselves; and an
    /// ambiguous suffix names the candidates instead of saying nothing.
    #[test]
    fn pinned_fix_suffix_is_literal_and_ambiguity_is_named() {
        let t = TempTree::new("read-suffix-fix");
        t.write("app/pages/i.tsx", "wrong\n");
        t.write("app/pages/[id].tsx", "right\n");
        t.write("a/mod.rs", "");
        t.write("b/mod.rs", "");
        let e = env(&t);
        let out = call(&e, r#"{"path":"pages/[id].tsx"}"#).expect("resolved");
        assert!(out.ends_with("1\u{2192}right\n"), "{out}");
        let err = call(&e, r#"{"path":"mod.rs"}"#).expect_err("ambiguous");
        assert_eq!(
            err,
            "mod.rs: no such file; 2 paths end with it: a/mod.rs, b/mod.rs; read one of them"
        );
    }
}
