//! The patch mode (RP4): apply a structured patch's hunks to content —
//! each hunk's context must match (at the pinned position, or within the
//! small drift window the walker of gjc's patch.ts applies), or the
//! refusal names the hunk and the drifted offset. Dry-run is the mode's
//! own shape: the same check with no splice.

use super::ToolPatchError;
use super::diff::Hunk;

/// Apply the hunks to `content`. `dry_run` verifies without splicing.
pub fn apply_patch(content: &str, hunks: &[Hunk], dry_run: bool) -> Result<String, ToolPatchError> {
    let ending = crate::edit::normalize::detect_line_ending(content);
    let (_, stripped) = crate::edit::normalize::strip_bom(content);
    let normalized = crate::edit::normalize::normalize_to_lf(stripped);
    let mut lines: Vec<String> = normalized.split('\n').map(String::from).collect();
    let mut offset = 0isize; // cumulative drift from earlier hunks

    for (n, hunk) in hunks.iter().enumerate() {
        let expected = hunk.old_start as isize - 1 + offset; // 0-based
        // The ordered walk: each hunk line is verified at the cursor —
        // ' ' and '-' consume a content line and must match it, '+' only
        // contributes. The context is verified IN PLACE, so a hunk whose
        // own changes split its context still applies.
        let walk = |at: usize| -> bool {
            let mut cursor = at;
            for line in &hunk.lines {
                let Some(body) = line.get(1..) else {
                    return false;
                };
                match line.as_bytes()[0] {
                    b' ' | b'-' => {
                        if cursor >= lines.len() || lines[cursor] != body {
                            return false;
                        }
                        cursor += 1;
                    }
                    b'+' => {}
                    _ => return false,
                }
            }
            true
        };
        let found = seek_context(&lines, hunk, expected);
        let Some(at) = found else {
            return Err(ToolPatchError::ContextMismatch {
                hunk: n + 1,
                expected_line: hunk.old_start,
            });
        };
        let _ = walk; // the seek already ran the walk internally
        if dry_run {
            offset = at as isize - (hunk.old_start as isize - 1);
            continue;
        }
        // Splice by walking: removals drop, additions insert, context
        // keeps.
        let mut out: Vec<String> = Vec::with_capacity(lines.len());
        out.extend(lines[..at].iter().cloned());
        let mut cursor = at;
        for line in &hunk.lines {
            let Some(body) = line.get(1..) else {
                continue;
            };
            match line.as_bytes()[0] {
                b' ' => {
                    out.push(lines[cursor].clone());
                    cursor += 1;
                }
                b'-' => {
                    cursor += 1;
                }
                b'+' => out.push(body.to_string()),
                _ => {}
            }
        }
        out.extend(lines[cursor..].iter().cloned());
        lines = out;
        offset = at as isize - (hunk.old_start as isize - 1);
    }
    let joined = lines.join("\n");
    Ok(crate::edit::normalize::restore_line_endings(
        &joined, ending,
    ))
}

/// Seek the hunk near the expected line: at the pinned position, then a
/// bounded drift window (gjc's offset search, pinned small). The walk is
/// the verification.
fn seek_context(lines: &[String], hunk: &Hunk, expected: isize) -> Option<usize> {
    let matches_walk = |at: usize| -> bool {
        let mut cursor = at;
        for line in &hunk.lines {
            let Some(body) = line.get(1..) else {
                return false;
            };
            match line.as_bytes()[0] {
                b' ' | b'-' => {
                    if cursor >= lines.len() || lines[cursor] != body {
                        return false;
                    }
                    cursor += 1;
                }
                b'+' => {}
                _ => return false,
            }
        }
        true
    };
    let expected = expected.clamp(0, lines.len() as isize) as usize;
    if matches_walk(expected) {
        return Some(expected);
    }
    for drift in 1..=20isize {
        for candidate in [
            expected.checked_sub(drift as usize),
            Some(expected + drift as usize),
        ] {
            if let Some(at) = candidate
                && at <= lines.len()
                && matches_walk(at)
            {
                return Some(at);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::diff::structured_patch;

    /// The patch law: apply(structured(a, b)) == b, and the dry run
    /// verifies without splicing.
    #[test]
    fn pinned_patch_apply_roundtrips_and_dry_run_verifies() {
        let a = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n";
        let b = "one\ntwo\nTHREE\nfour\nfive\nsix\nseven\neight\nNINE\nten\n";
        let hunks = structured_patch(a, b);

        let applied = apply_patch(a, &hunks, false).expect("apply");
        assert_eq!(applied.trim_end(), b.trim_end(), "apply is the roundtrip");

        let dry = apply_patch(a, &hunks, true).expect("dry");
        assert_eq!(dry.trim_end(), a.trim_end(), "the dry run splices nothing");

        // A context mismatch is a named refusal: perturb the target.
        let c = "changed\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n";
        let err = apply_patch(c, &hunks, false).expect_err("mismatch refused");
        assert!(
            matches!(err, ToolPatchError::ContextMismatch { hunk: 1, .. }),
            "got {err:?}"
        );
    }
}
