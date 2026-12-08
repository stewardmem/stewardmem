//! The staleness index (gjc port 5, 2026-12-08): which tool results a
//! later result has superseded, so a clearing batch clears them first
//! and the results it keeps whole are ones the model can still use.
//!
//! Ported from gjc's `packages/agent/src/compaction/pruning.ts`
//! `buildStalenessIndex` (`:534-627`, MIT, Yeachan-Heo and Gajae Code
//! Contributors). A successful result is stale when:
//! - a later successful call of the same tool with the same arguments
//!   returned (gjc `toolTargetKey`, `:450-470`);
//! - it is a `read` of a file that a later successful `edit` or `write`
//!   changed (gjc `:585-603`), or an `edit`/`write` result for a file a
//!   later one changed again;
//! - it is a `read` whose lines a later successful `read` of the same file
//!   showed in full (gjc `readSupersedesRead`, `:414-425`);
//! - it is an `exec` of a build, test or status command that a later
//!   identical `exec` re-ran (gjc `IDEMPOTENT_BASH_COMMAND`, `:436-448`).
//!
//! A refused result is never stale and never makes another stale, as in
//! gjc. Clearing stale results first is what TraceLite (arXiv 2610.28612)
//! measured: clearing observations that a later edit invalidated cut input
//! tokens by about a quarter with no loss in resolve rate.
//!
//! Fixed relative to gjc:
//! - gjc keys any call that carries a `path` by the tool and the path
//!   alone (`:451-452`), so with pi's `grep {pattern, path}` or `find
//!   {pattern, path}` two different searches of one folder made the first
//!   stale. Here the key is the whole canonical argument object.
//! - gjc compares paths as spelled, so `src/a.rs`, `./src/a.rs` and the
//!   absolute path were three files and an edit under one spelling left
//!   reads under another live. Here paths are made root-relative and
//!   lexically normalized first.
//! - gjc derives a read's range from the selector it asked for. A native
//!   read asks for `offset`/`limit` but may show fewer lines (the byte
//!   budget), so here the range is the one the result's own footer says
//!   was shown, and a result the harness truncated supersedes nothing.

use std::collections::{HashMap, HashSet};

use crate::protocol::{ContentBlock, Message};

/// The tools whose success changes a file.
const FILE_WRITERS: [&str; 2] = ["edit", "write"];

/// One successful result, in context order.
struct Seen<'a> {
    call_id: &'a str,
    name: &'a str,
    args: serde_json::Value,
    preview: &'a str,
    truncated: bool,
}

/// The call ids of the results a later result superseded. `root` is the
/// workspace root the tools resolve paths against.
pub fn stale_call_ids(messages: &[Message], root: &str) -> HashSet<String> {
    let mut calls: HashMap<&str, (&str, &str)> = HashMap::new();
    for m in messages {
        for b in &m.content {
            if let ContentBlock::ToolUse {
                id,
                name,
                arguments_json,
            } = b
            {
                calls.insert(id, (name, arguments_json));
            }
        }
    }
    let mut seen: Vec<Seen<'_>> = Vec::new();
    for m in messages {
        for b in &m.content {
            if let ContentBlock::ToolResult {
                call_id,
                ok: true,
                preview,
                truncated,
            } = b
                && let Some((name, args)) = calls.get(call_id.as_str())
                && let Ok(args) = serde_json::from_str::<serde_json::Value>(args)
                && (args.is_object() || args.is_array())
            {
                seen.push(Seen {
                    call_id,
                    name,
                    args,
                    preview,
                    truncated: *truncated,
                });
            }
        }
    }

    let mut stale = HashSet::new();
    // The last index of each same-call key, and of each file write.
    let mut last_key: HashMap<String, usize> = HashMap::new();
    let mut last_write: HashMap<String, usize> = HashMap::new();
    for (i, s) in seen.iter().enumerate() {
        if let Some(k) = same_call_key(s, root) {
            last_key.insert(k, i);
        }
        if FILE_WRITERS.contains(&s.name)
            && let Some(p) = path_arg(&s.args, root)
        {
            last_write.insert(p, i);
        }
    }
    for (i, s) in seen.iter().enumerate() {
        if let Some(k) = same_call_key(s, root)
            && last_key.get(&k).is_some_and(|&last| last > i)
        {
            stale.insert(s.call_id.to_string());
            continue;
        }
        if (s.name == "read" || FILE_WRITERS.contains(&s.name))
            && let Some(p) = path_arg(&s.args, root)
            && last_write.get(&p).is_some_and(|&last| last > i)
        {
            stale.insert(s.call_id.to_string());
        }
    }
    // A later read that showed every line an earlier read showed.
    for (i, earlier) in seen.iter().enumerate() {
        if earlier.name != "read" || stale.contains(earlier.call_id) {
            continue;
        }
        let (Some(path), Some(range)) = (path_arg(&earlier.args, root), shown_lines(earlier))
        else {
            continue;
        };
        let covered = seen[i + 1..].iter().any(|later| {
            later.name == "read"
                && !later.truncated
                && path_arg(&later.args, root).as_deref() == Some(path.as_str())
                && shown_lines(later).is_some_and(|(start, end)| start <= range.0 && end >= range.1)
        });
        if covered {
            stale.insert(earlier.call_id.to_string());
        }
    }
    stale
}

/// The same-call key: the tool and its canonical arguments, with the
/// path made root-relative. `read` has none (its ranges decide), and
/// `exec` has one only for a build, test or status command.
fn same_call_key(s: &Seen<'_>, root: &str) -> Option<String> {
    match s.name {
        "read" => None,
        "exec" => idempotent_argv(&s.args).map(|argv| format!("exec\u{0}{argv:?}")),
        _ => {
            let mut args = s.args.clone();
            let path = path_arg(&args, root);
            if let Some(map) = args.as_object_mut() {
                map.remove("file_path");
                if let Some(p) = path {
                    map.insert("path".into(), serde_json::Value::String(p));
                }
            }
            // serde_json's map is ordered by key: `to_string` is canonical.
            Some(format!("{}\u{0}{args}", s.name))
        }
    }
}

/// The `path` (or pi's `file_path`) argument, root-relative and
/// lexically normalized.
fn path_arg(args: &serde_json::Value, root: &str) -> Option<String> {
    let raw = args
        .get("path")
        .or_else(|| args.get("file_path"))
        .and_then(|p| p.as_str())?;
    Some(normalize(raw, root))
}

/// `./src/../src/a.rs`, `src//a.rs` and `<root>/src/a.rs` are one path.
/// A `..` that would climb above the root is kept, so it never aliases a
/// path inside the root.
pub(crate) fn normalize(path: &str, root: &str) -> String {
    let root = root.trim_end_matches('/');
    let rel = if !root.is_empty() && path == root {
        ""
    } else if !root.is_empty() {
        path.strip_prefix(&format!("{root}/")).unwrap_or(path)
    } else {
        path
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in rel.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    let joined = parts.join("/");
    if rel.starts_with('/') && rel == path {
        // An absolute path outside the root stays absolute.
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

/// The lines a native `read` result showed, from its own text: the
/// `[lines A-B of N` footer when the window stopped early (less the last
/// line when it was cut at the output cap), or every line from `offset`
/// to the end when there is no footer. An empty file, an offset past the
/// end, or a result the harness truncated shows no range.
fn shown_lines(s: &Seen<'_>) -> Option<(usize, usize)> {
    if s.truncated {
        return None;
    }
    // A read resolved by suffix (port 8) starts with a `[path ...]` line.
    let text = match s.preview.strip_prefix("[path ") {
        Some(rest) => rest.split_once('\n').map_or("", |(_, body)| body),
        None => s.preview,
    };
    if text.starts_with("[the file is empty]") || text.starts_with("[offset ") {
        return None;
    }
    let offset = s
        .args
        .get("offset")
        .and_then(|o| o.as_u64())
        .map_or(1, |o| (o as usize).max(1));
    // Content rows start `N→`, so a line that starts `[lines ` is the
    // footer, never file text.
    match text.lines().find(|l| l.starts_with("[lines ")) {
        Some(footer) => {
            let body = footer.strip_prefix("[lines ")?;
            let (range, _) = body.split_once(" of ")?;
            let (a, b) = range.split_once('-')?;
            let (a, b) = (a.parse::<usize>().ok()?, b.parse::<usize>().ok()?);
            let b = if footer.contains("cut at the output cap") {
                b.checked_sub(1)?
            } else {
                b
            };
            (a <= b).then_some((a, b))
        }
        None => Some((offset, usize::MAX)),
    }
}

/// The argv of an `exec` whose output depends only on the tree: a build,
/// test, check or status command (gjc's list, plus cargo's check, test
/// and clippy and git's diff). Anything else, or an argv with a shell
/// separator in it, has no key.
fn idempotent_argv(args: &serde_json::Value) -> Option<Vec<String>> {
    let list = args.get("argv").or(Some(args)).and_then(|a| a.as_array())?;
    let argv: Vec<String> = list
        .iter()
        .map(|a| a.as_str().map(str::to_string))
        .collect::<Option<_>>()?;
    if argv.iter().any(|a| a.contains([';', '&', '|'])) {
        return None;
    }
    let head = argv.first()?.rsplit('/').next()?.to_string();
    let words: Vec<&str> = argv.iter().skip(1).map(String::as_str).collect();
    let sub = match words.first() {
        Some(&"run") => words.get(1).copied(),
        other => other.copied(),
    };
    let ok = match head.as_str() {
        "bun" | "npm" | "pnpm" | "yarn" => matches!(sub, Some("test" | "build")),
        "git" => matches!(words.first(), Some(&"status" | &"diff")),
        "cargo" => matches!(
            words.first(),
            Some(&"build" | &"check" | &"test" | &"clippy")
        ),
        "make" | "just" => words.first() == Some(&"build"),
        _ => false,
    };
    ok.then_some(argv)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Role;

    const ROOT: &str = "/repo";

    /// A context of (tool, args, ok, preview) calls, each in its own
    /// assistant message and result message.
    fn ctx(calls: &[(&str, &str, bool, &str)]) -> Vec<Message> {
        let mut out = Vec::new();
        for (i, (name, args, ok, preview)) in calls.iter().enumerate() {
            out.push(Message {
                role: Role::Assistant,
                content: vec![ContentBlock::ToolUse {
                    id: format!("c{i}"),
                    name: (*name).into(),
                    arguments_json: (*args).into(),
                }],
            });
            out.push(Message {
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    call_id: format!("c{i}"),
                    ok: *ok,
                    preview: (*preview).into(),
                    truncated: false,
                }],
            });
        }
        out
    }

    fn stale(calls: &[(&str, &str, bool, &str)]) -> Vec<String> {
        let mut v: Vec<String> = stale_call_ids(&ctx(calls), ROOT).into_iter().collect();
        v.sort();
        v
    }

    const WHOLE: &str = "1\u{2192}a\n2\u{2192}b\n";

    /// gjc: a later same-target result supersedes the earlier one; the
    /// latest is never stale.
    #[test]
    fn ported_gjc_same_call_supersedes() {
        let g = r#"{"pattern":"foo","path":"src"}"#;
        assert_eq!(
            stale(&[("grep", g, true, "x"), ("grep", g, true, "y")]),
            ["c0"]
        );
    }

    /// FIX vs gjc `:451-452`: two different searches of one folder are two
    /// lookups, not one.
    #[test]
    fn pinned_fix_different_searches_of_one_path_are_both_live() {
        let a = r#"{"pattern":"foo","path":"src"}"#;
        let b = r#"{"pattern":"bar","path":"src"}"#;
        assert!(stale(&[("grep", a, true, "x"), ("grep", b, true, "y")]).is_empty());
        // Key order and the path's spelling do not make two calls differ.
        let c = r#"{"path":"./src/","pattern":"foo"}"#;
        assert_eq!(
            stale(&[("grep", a, true, "x"), ("grep", c, true, "y")]),
            ["c0"]
        );
    }

    /// gjc: a read of a file a later edit changed is stale; a refused edit
    /// changes nothing and a refused result is never stale.
    #[test]
    fn ported_gjc_a_later_edit_makes_a_read_stale() {
        let r = r#"{"path":"src/a.rs"}"#;
        let e = r#"{"path":"src/a.rs","old_string":"a","new_string":"b"}"#;
        assert_eq!(
            stale(&[("read", r, true, WHOLE), ("edit", e, true, "edited")]),
            ["c0"]
        );
        assert!(stale(&[("read", r, true, WHOLE), ("edit", e, false, "refused")]).is_empty());
        assert!(stale(&[("read", r, false, "refused"), ("edit", e, true, "edited")]).is_empty());
    }

    /// FIX vs gjc: the path is compared root-relative and normalized, so
    /// an edit through any spelling invalidates the read.
    #[test]
    fn pinned_fix_path_spellings_name_one_file() {
        let r = r#"{"path":"./src/../src/a.rs"}"#;
        let w = r#"{"file_path":"/repo/src/a.rs","content":"x"}"#;
        assert_eq!(
            stale(&[("read", r, true, WHOLE), ("write", w, true, "{}")]),
            ["c0"]
        );
        assert_eq!(normalize("/repo", ROOT), ".");
        assert_eq!(normalize("/repo-other/x", ROOT), "/repo-other/x");
        assert_eq!(normalize("../x", ROOT), "../x");
        assert_eq!(normalize("a/../../x", ROOT), "../x");
    }

    /// gjc: a later read that showed every line supersedes an earlier
    /// window; a narrower later read does not.
    #[test]
    fn ported_gjc_a_containing_read_supersedes() {
        let part = r#"{"path":"a.rs","offset":2,"limit":1}"#;
        let shown_part = "2\u{2192}b\n[lines 2-2 of 3; continue with offset=3]\n";
        let whole = r#"{"path":"a.rs"}"#;
        let shown_whole = "1\u{2192}a\n2\u{2192}b\n3\u{2192}c\n";
        assert_eq!(
            stale(&[
                ("read", part, true, shown_part),
                ("read", whole, true, shown_whole)
            ]),
            ["c0"]
        );
        assert!(
            stale(&[
                ("read", whole, true, shown_whole),
                ("read", part, true, shown_part)
            ])
            .is_empty()
        );
        // The same window read twice: the first is stale.
        assert_eq!(
            stale(&[
                ("read", part, true, shown_part),
                ("read", part, true, shown_part)
            ]),
            ["c0"]
        );
    }

    /// FIX vs gjc: the range is what the result showed, not what was
    /// asked: a read asked for 200 lines that showed 2 covers only 2.
    #[test]
    fn pinned_fix_the_shown_range_decides() {
        let early = r#"{"path":"a.rs","offset":3,"limit":5}"#;
        let shown_early = "3\u{2192}c\n4\u{2192}d\n[lines 3-4 of 9; continue with offset=5]\n";
        let wide = r#"{"path":"a.rs","limit":200}"#;
        let shown_wide = "1\u{2192}a\n2\u{2192}b\n[lines 1-2 of 9; continue with offset=3]\n";
        assert!(
            stale(&[
                ("read", early, true, shown_early),
                ("read", wide, true, shown_wide)
            ])
            .is_empty()
        );
        // A truncated later read supersedes nothing.
        let mut m = ctx(&[
            ("read", early, true, shown_early),
            ("read", early, true, shown_early),
        ]);
        if let ContentBlock::ToolResult { truncated, .. } = &mut m[3].content[0] {
            *truncated = true;
        }
        assert!(stale_call_ids(&m, ROOT).is_empty());
    }

    /// gjc: an idempotent command re-run supersedes the first run; any
    /// other command does not.
    #[test]
    fn ported_gjc_idempotent_exec() {
        let t = r#"{"argv":["cargo","test","-p","x"]}"#;
        assert_eq!(
            stale(&[("exec", t, true, "1"), ("exec", t, true, "2")]),
            ["c0"]
        );
        let bare = r#"["git","status"]"#;
        assert!(stale(&[("exec", bare, true, "1"), ("exec", bare, true, "2")]).len() == 1);
        let rm = r#"{"argv":["rm","x"]}"#;
        assert!(stale(&[("exec", rm, true, "1"), ("exec", rm, true, "2")]).is_empty());
        let sneaky = r#"{"argv":["cargo","build;rm"]}"#;
        assert!(stale(&[("exec", sneaky, true, "1"), ("exec", sneaky, true, "2")]).is_empty());
    }

    /// The batch: stale results are cleared even when recent, and the
    /// `keep_last` results kept whole are the last live ones.
    #[test]
    fn pinned_the_batch_clears_stale_first_and_keeps_live_ones() {
        use crate::context::{AppendOnlyContext, CLEARED_PREFIX};
        let a = r#"{"path":"a.rs"}"#;
        let b = r#"{"path":"b.rs"}"#;
        let c = r#"{"path":"c.rs"}"#;
        let ea = r#"{"path":"a.rs","old_string":"a","new_string":"z"}"#;
        // c0 read b, c1 read c, c2 read a, c3 edit a (c2 is now stale).
        let calls = [
            ("read", b, true, WHOLE),
            ("read", c, true, WHOLE),
            ("read", a, true, WHOLE),
            ("edit", ea, true, "edited a.rs"),
        ];
        let mut context = AppendOnlyContext::new();
        for m in ctx(&calls) {
            context.append(m);
        }
        let stale = stale_call_ids(context.messages(), ROOT);
        let stub = |id: &str| format!("{CLEARED_PREFIX}{id}]");
        assert_eq!(context.clear_tool_results(2, &stale, &stub), 2);
        let shown: Vec<String> = context
            .messages()
            .iter()
            .flat_map(|m| m.content.iter())
            .filter_map(|b| match b {
                ContentBlock::ToolResult { preview, .. } => Some(preview.clone()),
                _ => None,
            })
            .collect();
        // Before this port the last two (c2, c3) were kept; c2 is a read
        // the edit invalidated, so c1 is kept in its place.
        assert!(shown[0].starts_with(CLEARED_PREFIX), "{shown:?}");
        assert_eq!(shown[1], WHOLE);
        assert!(shown[2].starts_with(CLEARED_PREFIX), "{shown:?}");
        assert_eq!(shown[3], "edited a.rs");
    }
}
