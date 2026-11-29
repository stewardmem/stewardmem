//! The structured diff (RP4) over the `similar` named act — the port of
//! gjc's `diff.ts` structuredPatch (:443-456): hunks with the pinned
//! context of 3 lines, old/new start lines 1-based, and the marker lines
//! (` `, `-`, `+`) the patch mode consumes.

use similar::TextDiff;

/// The pinned context: every hunk carries three unchanged lines around
/// each change (diff.ts's CONTEXT).
pub const CONTEXT_LINES: usize = 3;

/// One hunk: the old/new 1-based start lines, the counts, and the marker
/// lines (` ` context, `-` removed, `+` added).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: usize,
    pub old_lines: usize,
    pub new_start: usize,
    pub new_lines: usize,
    pub lines: Vec<String>,
}

/// The structured patch between two texts (LF-normalized inputs assumed —
/// the caller normalizes; the patch mode restores).
pub fn structured_patch(old: &str, new: &str) -> Vec<Hunk> {
    let diff = TextDiff::from_lines(old, new);
    let mut hunks = Vec::new();
    for group in diff.grouped_ops(CONTEXT_LINES) {
        let mut lines = Vec::new();
        let mut old_start = 0usize;
        let mut new_start = 0usize;
        let mut old_count = 0usize;
        let mut new_count = 0usize;
        let mut first = true;
        for op in &group {
            for change in diff.iter_changes(op) {
                if first {
                    old_start = change.old_index().unwrap_or(0) + 1;
                    new_start = change.new_index().unwrap_or(0) + 1;
                    first = false;
                }
                let sign = match change.tag() {
                    similar::ChangeTag::Delete => "-",
                    similar::ChangeTag::Insert => "+",
                    similar::ChangeTag::Equal => " ",
                };
                let value = change.value();
                let trimmed = value.strip_suffix('\n').unwrap_or(value);
                lines.push(format!("{sign}{trimmed}"));
                match sign {
                    "-" => old_count += 1,
                    "+" => new_count += 1,
                    _ => {
                        old_count += 1;
                        new_count += 1;
                    }
                }
            }
        }
        hunks.push(Hunk {
            old_start,
            old_lines: old_count,
            new_start,
            new_lines: new_count,
            lines,
        });
    }
    hunks
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The structured-patch law: hunks carry 3 context lines, 1-based
    /// starts, and the marker vocabulary the patch mode consumes.
    #[test]
    fn pinned_hunks_carry_the_marker_vocabulary() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\n";
        let new = "a\nb\nc\nD\ne\nf\ng\nh\ni\nj\nK\nl\n";
        let hunks = structured_patch(old, new);
        // The two changes sit 6 lines apart — within 2*context — so the
        // unified semantics MERGE them into one hunk (git's own rule).
        assert_eq!(hunks.len(), 1, "adjacent changes merge: one hunk");
        let h = &hunks[0];
        assert_eq!(
            h.old_start, 1,
            "the header counts from the hunk's first line (context included)"
        );
        assert!(h.lines[0].starts_with(' '), "context first");
        assert!(
            h.lines.iter().any(|l| l.starts_with("-d")),
            "the removed line"
        );
        assert!(
            h.lines.iter().any(|l| l.starts_with("+D")),
            "the added line"
        );
        assert!(
            h.lines.iter().any(|l| l.starts_with("+K")),
            "the second change rides the same merged hunk"
        );
        assert!(
            h.lines.iter().any(|l| l.starts_with("-d")),
            "the removed line"
        );
        assert!(
            h.lines.iter().any(|l| l.starts_with("+D")),
            "the added line"
        );
    }
}
