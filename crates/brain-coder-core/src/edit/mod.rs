//! The edit engine (RP4): the modes over the vendored pi-natives and the
//! `similar` diff — normalize, replace's strategy ladder, patch, V4A
//! apply-patch, hashline, the structured diff, and the path-mutation lock.
//! D-7 lives here: an ambiguous edit is REFUSED with diagnostics, never
//! guessed.

pub mod apply_patch;
pub mod diff;
pub mod exact;
pub mod hashline;
pub mod lock;
pub(crate) mod native;
pub mod normalize;
pub mod patch;
pub mod replace;

/// The edit engine's typed failure: the mode-specific refusals D-7
/// requires, plus the patch parser's and the lock's.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ToolPatchError {
    /// The old text was nowhere, and the closest match is named.
    NotFound { closest_text: Option<String> },
    /// The same text appears more than once without replace_all — the
    /// count and the strategy are in the refusal.
    Ambiguous {
        first_index: usize,
        count: usize,
        strategy: &'static str,
    },
    /// old == new: nothing to do, and a caller that cannot tell "refused"
    /// from "no-op" is the bug the crate refuses to hide.
    NoOp,
    /// The search text was empty.
    EmptySearch,
    /// A patch hunk's context did not match (hunk number, expected line).
    ContextMismatch { hunk: usize, expected_line: usize },
    /// A line the patch did not mark with ` `, `-`, or `+`.
    BadMarker(String),
    /// A hashline address that no longer hashes to its line.
    StaleAddress { line: usize },
    /// Another closure holds the path's mutation lock.
    PathLocked(String),
}

impl std::fmt::Display for ToolPatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolPatchError::NotFound { closest_text } => match closest_text {
                Some(text) => write!(
                    f,
                    "could not find the exact text; the closest match in the file: {text}"
                ),
                None => write!(
                    f,
                    "could not find the exact text; the old text must match exactly"
                ),
            },
            ToolPatchError::Ambiguous {
                first_index,
                count,
                strategy,
            } => write!(
                f,
                "the search text matches {count} places (first at line {}; via {strategy}); \
                 pass replace_all or narrow the search",
                first_index + 1
            ),
            ToolPatchError::NoOp => write!(f, "the old and new text are identical"),
            ToolPatchError::EmptySearch => write!(f, "the search text is empty"),
            ToolPatchError::ContextMismatch {
                hunk,
                expected_line,
            } => {
                write!(
                    f,
                    "hunk {hunk}'s context does not match (expected line {expected_line})"
                )
            }
            ToolPatchError::BadMarker(line) => write!(f, "unrecognized patch line {line:?}"),
            ToolPatchError::StaleAddress { line } => {
                write!(
                    f,
                    "line {line}'s hash does not match — the file moved since it was read"
                )
            }
            ToolPatchError::PathLocked(path) => write!(f, "another mutation holds {path}"),
        }
    }
}

impl From<replace::ReplaceError> for ToolPatchError {
    fn from(e: replace::ReplaceError) -> Self {
        match e {
            replace::ReplaceError::EmptySearch => ToolPatchError::EmptySearch,
            replace::ReplaceError::NoOp => ToolPatchError::NoOp,
            replace::ReplaceError::NotFound { closest_text } => {
                ToolPatchError::NotFound { closest_text }
            }
            replace::ReplaceError::Ambiguous {
                first_index,
                count,
                strategy,
            } => ToolPatchError::Ambiguous {
                first_index,
                count,
                strategy,
            },
        }
    }
}

/// The auto mode's resolution head (the pure fn the plan pins): the V4A
/// grammar is unmistakable — everything else starts at Patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditMode {
    Patch,
    ApplyPatch,
    Replace,
    Hashline,
}

pub fn resolve_auto(patch_head: Option<&str>) -> EditMode {
    match patch_head {
        Some(head) if head.starts_with("*** Begin Patch") => EditMode::ApplyPatch,
        _ => EditMode::Patch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D-7's refusals, pinned: old==new is a NoOp (never a silent
    /// success), an ambiguous match names its count and first line, and
    /// the not-found refusal carries the closest match.
    #[test]
    fn pinned_d7_refusals_carry_diagnostics() {
        let content = "a\nb\na\n";
        let err = replace::apply_replace(content, "a", "z", false).expect_err("ambiguous");
        let err = ToolPatchError::from(err);
        assert!(
            matches!(
                err,
                ToolPatchError::Ambiguous {
                    count: 2,
                    first_index: 0,
                    ..
                }
            ),
            "got {err:?}"
        );
        let all = replace::apply_replace(content, "a", "z", true).expect("replace_all");
        assert_eq!(all.matches('z').count(), 2);
        let err = ToolPatchError::from(
            replace::apply_replace(content, "zzz\nqqq", "x", false).expect_err("missing"),
        );
        assert!(
            matches!(err, ToolPatchError::NotFound { .. }),
            "got {err:?}"
        );
        let err = ToolPatchError::from(
            replace::apply_replace(content, "b", "b", false).expect_err("no-op"),
        );
        assert_eq!(err, ToolPatchError::NoOp);
    }

    /// The exact-substring rung (gjc's first step): a sub-line old_string
    /// replaces only that substring, never the whole line. rp8-replan S2
    /// §4b: "alpha" on "alpha line one" used to hit the prefix pass and
    /// leave the file as "beta".
    #[test]
    fn pinned_a_sub_line_old_string_replaces_only_the_substring() {
        let content = "alpha line one\nsecond line\n";
        let out = replace::apply_replace(content, "alpha", "beta", false).expect("unique");
        assert_eq!(out, "beta line one\nsecond line\n");
        // Mid-line and multi-line substrings, CRLF kept.
        let out = replace::apply_replace("let x = 1;\nlet y = 2;\n", "x = 1", "x = 3", false)
            .expect("unique");
        assert_eq!(out, "let x = 3;\nlet y = 2;\n");
        let out =
            replace::apply_replace("a1\r\nb2\r\nc3\r\n", "1\nb", "9\nB", false).expect("unique");
        assert_eq!(out, "a9\r\nB2\r\nc3\r\n");
        // Two substring occurrences without replace_all: D-7's refusal,
        // naming the first line; with replace_all both are replaced.
        let err = replace::apply_replace("one x\ntwo\nthree x\n", "x", "y", false)
            .expect_err("ambiguous");
        assert!(
            matches!(
                ToolPatchError::from(err),
                ToolPatchError::Ambiguous {
                    count: 2,
                    first_index: 0,
                    strategy: "exact-substring"
                }
            ),
            "the refusal names the substring rung"
        );
        let all = replace::apply_replace("one x\ntwo\nthree x\n", "x", "y", true).expect("all");
        assert_eq!(all, "one y\ntwo\nthree y\n");
        // The located variant reports the substring's line and span.
        let (_, line, span) =
            replace::apply_replace_located("a\nb c\nd\n", "c\nd", "C\nD", false, 0).expect("ok");
        assert_eq!((line, span), (1, 2));
    }

    /// The not-found refusal names the closest match's own line. The native
    /// fuzzy reports a 1-based start line; adding 1 again said "near line
    /// 2" for a line-1 match (rp8-replan S2 §7.1, Arm 1's live run, where
    /// the model copied the read tool's `1→` prefix into old_string).
    #[test]
    fn pinned_the_closest_match_names_its_own_line() {
        let content = "alpha line one\nsecond line\n";
        let err = replace::apply_replace(content, "1→alpha line one", "beta", false)
            .expect_err("not found");
        let ToolPatchError::NotFound {
            closest_text: Some(text),
        } = ToolPatchError::from(err)
        else {
            unreachable!("a closest match is expected")
        };
        assert!(text.contains("(near line 1;"), "got {text}");
        let content = "zero\nalpha line one\nsecond line\n";
        let err = replace::apply_replace(content, "1→alpha line one", "beta", false)
            .expect_err("not found");
        let ToolPatchError::NotFound {
            closest_text: Some(text),
        } = ToolPatchError::from(err)
        else {
            unreachable!("a closest match is expected")
        };
        assert!(text.contains("(near line 2;"), "got {text}");
    }

    /// The resolution head: the V4A grammar picks ApplyPatch, everything
    /// else starts at Patch.
    #[test]
    fn pinned_resolution_ladder() {
        assert_eq!(resolve_auto(Some("*** Begin Patch")), EditMode::ApplyPatch);
        assert_eq!(resolve_auto(Some("random text")), EditMode::Patch);
        assert_eq!(resolve_auto(None), EditMode::Patch);
    }
}
