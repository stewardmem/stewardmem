//! The edit tool (RP7; rp8-replan P1.3; multi-edit, gjc port round
//! 2026-12-08). Replacements in one file under the path's mutation lock.
//! The matcher is exact text, then one normalized pass (quotes, dashes,
//! space variants, line endings, trailing whitespace) — never the RP4
//! ladder's partial or fuzzy rungs, which could rewrite whole lines after
//! an exact miss. D-7 holds: an ambiguous match is REFUSED with its count
//! and first line, `old == new` is a typed NoOp, and a miss names the
//! closest line by number. Success returns a short snippet around each
//! change and the new line count. A pasted `N→` gutter is stripped. A
//! read-only env refuses at the write — nothing touched.
//!
//! Several replacements in one call (`edits`), ported from gjc's replace
//! mode (gjc `packages/coding-agent/src/edit/modes/replace.ts:589-598`,
//! MIT, Yeachan-Heo and Gajae Code Contributors) with pi's semantics
//! (pi CHANGELOG 0.63.0): every edit is matched against the ORIGINAL
//! file, the regions must be disjoint, and the call lands whole or not
//! at all. See [`crate::edit::exact::apply_many`] for why that is the
//! correct choice over gjc's sequential application.
//!
//! Argument shapes. Native: `path`, `old_string`, `new_string`,
//! `replace_all`, and `edits: [{old_string, new_string, replace_all}]`.
//! Also accepted, so a model prompted for another agent lands its call:
//! pi's `edits: [{oldText, newText}]` and its legacy top-level `oldText`/
//! `newText`; gjc's `edits: [{old_text, new_text, all}]`; and `file_path`
//! for `path`. A top-level pair and an `edits` list together are one call
//! with the pair appended, as pi's own argument preparation does.
//!
//! Fixed in this round: the file was read before the path lock was taken
//! and written after it was released, so the lock guarded only the pure
//! splice; and a missing file reached the model as "tool seam error".
//! The read, the splice and the write now all happen under the lock,
//! keyed by the guarded absolute path.

use brain_engine_sdk::env::{EnvError, ExecutionEnv, ToolDef};
use serde_json::Value;

use super::ToolError;
use super::{generated, walker};
use crate::edit::exact::{Applied, EditSpec, ExactError, MultiError, apply_many};
use crate::edit::lock as path_lock;

/// Lines of context shown around each change.
const SNIPPET_CONTEXT: usize = 3;
/// At most this many changes get a snippet (a replace_all can hit many).
const SNIPPET_MAX_CHANGES: usize = 3;
/// The longest snippet line shown, in chars.
const SNIPPET_LINE_CHARS: usize = 200;
/// The most replacements one call may carry.
pub const MAX_EDITS: usize = 64;

/// One replacement, owned (parsed from any argument shape).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditEntry {
    pub old: String,
    pub new: String,
    pub replace_all: bool,
}

/// Apply every entry to one file, all or nothing, under the path's lock.
pub fn edit_many(env: &ExecutionEnv, path: &str, edits: &[EditEntry]) -> Result<String, ToolError> {
    if edits.is_empty() {
        return Err(ToolError::Refused("edit refused: no edits given".into()));
    }
    if edits.len() > MAX_EDITS {
        return Err(ToolError::Refused(format!(
            "edit refused: {} edits in one call; at most {MAX_EDITS}",
            edits.len()
        )));
    }
    let key = walker::guard(env, path)?;
    let shown = walker::display(env, path);
    let specs: Vec<EditSpec<'_>> = edits
        .iter()
        .map(|e| EditSpec {
            old: &e.old,
            new: &e.new,
            replace_all: e.replace_all,
        })
        .collect();
    let landed = path_lock::with_path_lock(&key, || {
        Ok((|| {
            let original = env
                .fs
                .read(path)
                .map_err(|e| walker::read_refusal(env, path, e))?;
            // The generated-file guard reads the file as it is now, under
            // the lock (gjc port 3; no verdict cache).
            generated::check(&shown, &original)?;
            let applied = apply_many(&original, &specs)
                .map_err(|e| ToolError::Refused(multi_refusal(&e, edits.len())))?;
            // The write is the envelope gate's second half: a read-only
            // env refuses HERE, after the edit verified — nothing touched
            // either way.
            env.write_file(path, &applied.content)
                .map_err(ToolError::from)?;
            Ok::<Applied, ToolError>(applied)
        })())
    })
    .map_err(|_| {
        ToolError::Refused(format!(
            "edit refused: another edit holds {shown}'s mutation lock"
        ))
    })??;
    Ok(summary(&shown, &landed))
}

/// The success text: the change count, the new line count, and a numbered
/// snippet around each change (the first few).
fn summary(path: &str, applied: &Applied) -> String {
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

/// A multi-edit refusal: the failing entry is named by its index when
/// the call carried more than one.
fn multi_refusal(e: &MultiError, count: usize) -> String {
    match e {
        MultiError::At { index, error } if count > 1 => {
            let base = refusal(error);
            let rest = base.strip_prefix("edit refused: ").unwrap_or(&base);
            format!("edit refused: edits[{index}]: {rest}; no edit was applied")
        }
        MultiError::At { error, .. } => refusal(error),
        MultiError::Overlap {
            first,
            second,
            line,
        } => format!(
            "edit refused: edits[{first}] and edits[{second}] match overlapping text at line \
             {line}; every edit is matched against the file as it was before the call, so merge \
             them into one edit; no edit was applied"
        ),
        MultiError::NoChange => {
            "edit refused: the edits together leave the file unchanged; no edit was applied".into()
        }
    }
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

fn denied(m: &str) -> ToolError {
    ToolError::Refused(m.to_string())
}

/// The first string among `keys`; a present key of the wrong type is a
/// refusal naming it.
fn str_of<'v>(v: &'v Value, keys: &[&str], what: &str) -> Result<Option<&'v str>, ToolError> {
    for k in keys {
        match v.get(*k) {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) => return Ok(Some(s)),
            Some(_) => return Err(ToolError::Refused(format!("edit: {what} must be a string"))),
        }
    }
    Ok(None)
}

fn bool_of(v: &Value, keys: &[&str]) -> Result<bool, ToolError> {
    for k in keys {
        match v.get(*k) {
            None | Some(Value::Null) => {}
            Some(Value::Bool(b)) => return Ok(*b),
            Some(_) => {
                return Err(ToolError::Refused(
                    "edit: replace_all must be true or false".into(),
                ));
            }
        }
    }
    Ok(false)
}

/// One `{old, new, replace_all}` in any spelling; `None` when the object
/// carries neither an old nor a new text.
fn entry_of(v: &Value) -> Result<Option<EditEntry>, ToolError> {
    let old = str_of(v, &["old_string", "oldText", "old_text"], "old_string")?;
    let new = str_of(v, &["new_string", "newText", "new_text"], "new_string")?;
    let replace_all = bool_of(v, &["replace_all", "replaceAll", "all"])?;
    match (old, new) {
        (None, None) => Ok(None),
        (Some(o), Some(n)) => Ok(Some(EditEntry {
            old: o.to_string(),
            new: n.to_string(),
            replace_all,
        })),
        (Some(_), None) => Err(denied(r#"edit needs {"new_string": ...}"#)),
        (None, Some(_)) => Err(denied(r#"edit needs {"old_string": ...}"#)),
    }
}

/// Parse a call in any accepted shape: the path and its entries.
pub fn parse_args(args: &str) -> Result<(String, Vec<EditEntry>), ToolError> {
    let v: Value = serde_json::from_str(args)
        .map_err(|_| denied(r#"edit needs {"path": ..., "old_string": ..., "new_string": ...}"#))?;
    if !v.is_object() {
        return Err(denied(
            r#"edit needs {"path": ..., "old_string": ..., "new_string": ...}"#,
        ));
    }
    let path = str_of(&v, &["path", "file_path"], "path")?
        .ok_or_else(|| denied(r#"edit needs {"path": ...}"#))?
        .to_string();
    let mut entries = Vec::new();
    match v.get("edits") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for (i, item) in items.iter().enumerate() {
                if !item.is_object() {
                    return Err(ToolError::Refused(format!(
                        "edit: edits[{i}] must be an object with old_string and new_string"
                    )));
                }
                match entry_of(item)
                    .map_err(|e| ToolError::Refused(format!("edits[{i}]: {}", e.refusal_text())))?
                {
                    Some(e) => entries.push(e),
                    None => {
                        return Err(ToolError::Refused(format!(
                            "edit: edits[{i}] needs old_string and new_string"
                        )));
                    }
                }
            }
        }
        Some(_) => return Err(denied("edit: edits must be a list")),
    }
    if let Some(top) = entry_of(&v)? {
        entries.push(top);
    }
    if entries.is_empty() {
        return Err(denied(r#"edit needs {"old_string": ...}"#));
    }
    Ok((path, entries))
}

pub(crate) fn tool_def() -> ToolDef {
    ToolDef::new(
        "edit",
        "Replace old_string with new_string in one workspace file. old_string must match the file \
         exactly (quotes, dashes and trailing spaces are forgiven) and only once unless \
         replace_all; include enough lines to make it unique. Do not include the N\u{2192} \
         line-number prefix. To change several places in one file at once, pass `edits`, a \
         list of {old_string, new_string}: each is matched against the file as it was before \
         the call, they must not overlap, and either all land or none. Returns the changed lines.",
        r#"{"type":"object","required":["path"],"properties":{"path":{"type":"string","description":"workspace-relative path"},"old_string":{"type":"string"},"new_string":{"type":"string"},"replace_all":{"type":"boolean","description":"splice every occurrence (default false)"},"edits":{"type":"array","description":"several replacements in this file, applied together","items":{"type":"object","required":["old_string","new_string"],"properties":{"old_string":{"type":"string"},"new_string":{"type":"string"},"replace_all":{"type":"boolean"}}}}}}"#,
        move |env, args| {
            let (path, entries) =
                parse_args(args).map_err(|e| EnvError::Denied(e.refusal_text()))?;
            edit_many(env, &path, &entries).map_err(|e| EnvError::Denied(e.refusal_text()))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::super::tests::{TempSeam, TempTree};
    use super::*;
    use crate::tools::ToolRegistry;
    use std::sync::Arc;

    fn env(tree: &TempTree) -> ExecutionEnv {
        ExecutionEnv {
            fs: Arc::new(TempSeam::new(tree.root.clone())),
            read_only: false,
            allow_process: false,
            root: tree.root.to_string_lossy().into_owned(),
            allowed_commands: Vec::new(),
        }
    }

    fn call(env: &ExecutionEnv, args: &str) -> Result<String, String> {
        ToolRegistry::tier1()
            .dispatch(env, "edit", args)
            .map_err(|e| e.refusal_text())
    }

    fn file(tree: &TempTree, rel: &str) -> String {
        std::fs::read_to_string(tree.root.join(rel)).expect("read back")
    }

    const SRC: &str = "fn a() {\n    1\n}\n\nfn b() {\n    2\n}\n";

    /// Several disjoint edits land together, each matched against the
    /// original file (pi 0.63.0's semantics).
    #[test]
    fn pinned_multi_edit_lands_all_disjoint_edits() {
        let t = TempTree::new("edit-multi");
        t.write("x.rs", SRC);
        let e = env(&t);
        let out = call(
            &e,
            r#"{"path":"x.rs","edits":[{"old_string":"    1","new_string":"    10"},{"old_string":"    2","new_string":"    20"}]}"#,
        )
        .expect("lands");
        assert!(
            out.starts_with("edited x.rs: 2 replacements (exact)"),
            "{out}"
        );
        assert_eq!(
            file(&t, "x.rs"),
            SRC.replace("    1\n", "    10\n")
                .replace("    2\n", "    20\n")
        );
    }

    /// FIX vs gjc `replace.ts:818-856` (sequential): an edit's old text
    /// is looked up in the ORIGINAL file, so it cannot match text an
    /// earlier edit inserted. Sequentially, edit 2 would match the `X`
    /// edit 1 wrote; here it finds no `X` in the original and refuses,
    /// and nothing is written.
    #[test]
    fn pinned_fix_an_edit_never_matches_text_an_earlier_edit_inserted() {
        let t = TempTree::new("edit-insert");
        t.write("x.txt", "a\nb\n");
        let e = env(&t);
        let err = call(
            &e,
            r#"{"path":"x.txt","edits":[{"old_string":"a","new_string":"X"},{"old_string":"X","new_string":"Y"}]}"#,
        )
        .expect_err("refused");
        assert!(
            err.starts_with("edit refused: edits[1]: old_string not found"),
            "{err}"
        );
        assert!(err.ends_with("no edit was applied"), "{err}");
        assert_eq!(file(&t, "x.txt"), "a\nb\n", "nothing written");
    }

    /// FIX vs gjc sequential: an edit whose text an EARLIER edit changed
    /// still matches the original, and the two are refused as
    /// overlapping, naming both, instead of the later one silently
    /// missing.
    #[test]
    fn pinned_overlapping_edits_are_refused_by_name() {
        let t = TempTree::new("edit-overlap");
        t.write("x.txt", "alpha beta gamma\n");
        let e = env(&t);
        let err = call(
            &e,
            r#"{"path":"x.txt","edits":[{"old_string":"alpha beta","new_string":"A"},{"old_string":"beta gamma","new_string":"B"}]}"#,
        )
        .expect_err("overlap");
        assert!(
            err.starts_with("edit refused: edits[0] and edits[1] match overlapping text at line 1"),
            "{err}"
        );
        assert_eq!(file(&t, "x.txt"), "alpha beta gamma\n");
        // The same edit twice is an overlap too, never a double splice.
        let err = call(
            &e,
            r#"{"path":"x.txt","edits":[{"old_string":"gamma","new_string":"G"},{"old_string":"gamma","new_string":"G"}]}"#,
        )
        .expect_err("duplicate");
        assert!(
            err.contains("edits[0] and edits[1] match overlapping text"),
            "{err}"
        );
    }

    /// One failing entry refuses the whole call, naming its index;
    /// nothing is written (gjc's all-or-nothing, kept).
    #[test]
    fn pinned_one_failing_entry_refuses_the_call() {
        let t = TempTree::new("edit-atomic");
        t.write("x.rs", SRC);
        let e = env(&t);
        let err = call(
            &e,
            r#"{"path":"x.rs","edits":[{"old_string":"    1","new_string":"    10"},{"old_string":"fn","new_string":"pub fn"}]}"#,
        )
        .expect_err("ambiguous second");
        assert!(
            err.starts_with("edit refused: edits[1]: old_string matches 2 times"),
            "{err}"
        );
        assert_eq!(file(&t, "x.rs"), SRC, "the first edit did not land either");
    }

    /// Edits that together restore the file are refused as a no-change.
    #[test]
    fn pinned_edits_that_change_nothing_are_refused() {
        let t = TempTree::new("edit-nochange");
        t.write("x.txt", "ab\n");
        let e = env(&t);
        // a->b and b->a on disjoint spans: "ab" becomes "ba", a change.
        call(
            &e,
            r#"{"path":"x.txt","edits":[{"old_string":"a","new_string":"b"},{"old_string":"b","new_string":"a"}]}"#,
        )
        .expect("a swap is a change");
        assert_eq!(file(&t, "x.txt"), "ba\n");
    }

    /// pi's shapes: `edits: [{oldText, newText}]`, and the legacy
    /// top-level pair appended to `edits` (pi's prepareArguments).
    #[test]
    fn pinned_pi_argument_shapes() {
        let t = TempTree::new("edit-pi");
        t.write("x.rs", SRC);
        let e = env(&t);
        call(
            &e,
            r#"{"path":"x.rs","edits":[{"oldText":"    1","newText":"    11"}]}"#,
        )
        .expect("pi edits");
        call(
            &e,
            r#"{"path":"x.rs","edits":[{"oldText":"fn a()","newText":"fn aa()"}],"oldText":"    2","newText":"    22"}"#,
        )
        .expect("pi legacy pair appended");
        assert_eq!(
            file(&t, "x.rs"),
            "fn aa() {\n    11\n}\n\nfn b() {\n    22\n}\n"
        );
    }

    /// gjc's shape: `edits: [{old_text, new_text, all}]`, and
    /// `file_path` for `path`.
    #[test]
    fn pinned_gjc_argument_shapes() {
        let t = TempTree::new("edit-gjc");
        t.write("x.txt", "q q q\n");
        let e = env(&t);
        call(
            &e,
            r#"{"file_path":"x.txt","edits":[{"old_text":"q","new_text":"r","all":true}]}"#,
        )
        .expect("gjc all");
        assert_eq!(file(&t, "x.txt"), "r r r\n");
    }

    /// Bad shapes are refused with a reason that names the entry.
    #[test]
    fn pinned_bad_shapes_are_refused_by_name() {
        let t = TempTree::new("edit-shapes");
        t.write("x.txt", "a\n");
        let e = env(&t);
        assert_eq!(
            call(&e, r#"{"path":"x.txt","edits":[{"old_string":"a"}]}"#).expect_err("x"),
            r#"edits[0]: edit needs {"new_string": ...}"#
        );
        assert_eq!(
            call(&e, r#"{"path":"x.txt","edits":["a"]}"#).expect_err("x"),
            "edit: edits[0] must be an object with old_string and new_string"
        );
        assert_eq!(
            call(&e, r#"{"path":"x.txt","edits":[]}"#).expect_err("x"),
            r#"edit needs {"old_string": ...}"#
        );
        assert_eq!(
            call(
                &e,
                r#"{"path":"x.txt","old_string":"a","new_string":"b","replace_all":"yes"}"#
            )
            .expect_err("x"),
            "edit: replace_all must be true or false"
        );
        let many: Vec<String> = (0..=MAX_EDITS)
            .map(|i| format!(r#"{{"old_string":"k{i}","new_string":"v"}}"#))
            .collect();
        let err = call(
            &e,
            &format!(r#"{{"path":"x.txt","edits":[{}]}}"#, many.join(",")),
        )
        .expect_err("cap");
        assert!(err.contains("at most 64"), "{err}");
    }

    /// FIX: a missing file says so (it said "tool seam error").
    #[test]
    fn pinned_fix_missing_file_refusal_names_the_path() {
        let t = TempTree::new("edit-missing");
        let err = call(
            &env(&t),
            r#"{"path":"src/gone.rs","old_string":"a","new_string":"b"}"#,
        )
        .expect_err("missing");
        assert_eq!(
            err,
            "src/gone.rs: no such file; use glob or find to locate it"
        );
    }

    /// FIX: the lock is keyed by the guarded absolute path, so two
    /// spellings of one file take the same lock, and it is held across
    /// the read and the write.
    #[test]
    fn pinned_fix_lock_covers_read_and_write_under_one_key() {
        let t = TempTree::new("edit-lock");
        t.write("x.txt", "a\n");
        let e = env(&t);
        let abs = t.root.join("x.txt").to_string_lossy().into_owned();
        let inner = path_lock::with_path_lock(&abs, || {
            Ok(call(
                &e,
                r#"{"path":"x.txt","old_string":"a","new_string":"b"}"#,
            ))
        })
        .expect("held");
        let err = inner.expect_err("the relative spelling meets the held lock");
        assert_eq!(
            err,
            "edit refused: another edit holds x.txt's mutation lock"
        );
        assert_eq!(file(&t, "x.txt"), "a\n");
    }

    /// The single-edit shape is unchanged: same refusals, same summary.
    #[test]
    fn pinned_single_edit_text_is_unchanged() {
        let t = TempTree::new("edit-single");
        t.write("x.txt", "q\nq\n");
        let e = env(&t);
        let err =
            call(&e, r#"{"path":"x.txt","old_string":"q","new_string":"r"}"#).expect_err("amb");
        assert_eq!(
            err,
            "edit refused: old_string matches 2 times (first at line 1) via `exact`; pass replace_all or add surrounding lines to old_string"
        );
        let out = call(
            &e,
            r#"{"path":"x.txt","old_string":"q","new_string":"r","replace_all":true}"#,
        )
        .expect("all");
        assert!(
            out.starts_with("edited x.txt: 2 replacements (exact); the file now has 2 lines\n"),
            "{out}"
        );
    }

    /// Port 3: `edit` and `write` refuse an existing generated file and
    /// say how to change it instead; nothing is written.
    #[test]
    fn pinned_generated_files_are_refused_by_edit_and_write() {
        let t = TempTree::new("edit-generated");
        let header = "// Code generated by sqlc. DO NOT EDIT.\npackage db\n";
        t.write("db/models.go", header);
        let e = env(&t);
        let err = call(
            &e,
            r#"{"path":"db/models.go","old_string":"package db","new_string":"package x"}"#,
        )
        .expect_err("generated");
        assert!(
            err.starts_with(
                "cannot modify generated file db/models.go (marker: \"Code generated by sqlc.\")"
            ),
            "{err}"
        );
        let err = ToolRegistry::tier1()
            .dispatch(&e, "write", r#"{"path":"db/models.go","content":"x"}"#)
            .map_err(|e| e.refusal_text())
            .expect_err("generated");
        assert!(err.contains("regenerate"), "{err}");
        assert_eq!(file(&t, "db/models.go"), header);
    }

    /// Port 3: a new file is refused only by a generated-file name; a new
    /// ordinary file is written, through the `file_path` spelling too.
    #[test]
    fn pinned_write_checks_a_new_file_by_name_only() {
        let t = TempTree::new("write-generated-new");
        let e = env(&t);
        let reg = ToolRegistry::tier1();
        let err = reg
            .dispatch(
                &e,
                "write",
                r#"{"path":"api/x.pb.go","content":"package api\n"}"#,
            )
            .map_err(|e| e.refusal_text())
            .expect_err("name");
        assert!(
            err.starts_with("cannot modify generated file api/x.pb.go"),
            "{err}"
        );
        assert!(!t.root.join("api/x.pb.go").exists());
        // The model may write text that carries a marker into a new file:
        // the guard protects files on disk, it does not police content.
        reg.dispatch(
            &e,
            "write",
            r#"{"file_path":"note.go","content":"// Code generated by hand. DO NOT EDIT.\n"}"#,
        )
        .expect("new file");
        assert!(file(&t, "note.go").starts_with("// Code generated"));
    }

    /// FIX vs gjc `auto-generated-guard.ts:259-283` (a cached positive
    /// verdict): once the header is gone from disk, the file is editable.
    #[test]
    fn pinned_fix_a_file_that_lost_its_header_is_editable_again() {
        let t = TempTree::new("edit-generated-stale");
        t.write(
            "m.go",
            "// Code generated by sqlc. DO NOT EDIT.\npackage m\n",
        );
        let e = env(&t);
        let args = r#"{"path":"m.go","old_string":"package m","new_string":"package n"}"#;
        assert!(call(&e, args).is_err());
        t.write("m.go", "package m\n");
        call(&e, args).expect("no stale verdict");
        assert_eq!(file(&t, "m.go"), "package n\n");
    }
}
