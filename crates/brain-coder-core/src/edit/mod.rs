//! The edit engine (RP4): the modes over the vendored pi-natives and the
//! `similar` diff — normalize, replace's strategy ladder, patch, V4A
//! apply-patch, hashline, the structured diff, and the path-mutation lock.
//! D-7 lives here: an ambiguous edit is REFUSED with diagnostics, never
//! guessed.

pub mod apply_patch;
pub mod diff;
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

    /// The resolution head: the V4A grammar picks ApplyPatch, everything
    /// else starts at Patch.
    #[test]
    fn pinned_resolution_ladder() {
        assert_eq!(resolve_auto(Some("*** Begin Patch")), EditMode::ApplyPatch);
        assert_eq!(resolve_auto(Some("random text")), EditMode::Patch);
        assert_eq!(resolve_auto(None), EditMode::Patch);
    }
}
