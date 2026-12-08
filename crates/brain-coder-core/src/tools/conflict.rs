//! Merge-conflict detection for `read` (gjc port 6, 2026-12-08): a read
//! of a file with unresolved git conflict blocks ends in a note that
//! names every block's lines and says how to resolve it.
//!
//! Ported from gjc's `packages/coding-agent/src/tools/conflict-detect.ts`
//! (MIT, Yeachan-Heo and Gajae Code Contributors): the strict marker shape
//! (`matchMarker`, `:169-175`: the marker at column 0, alone or followed by
//! one space and a label) and the block state machine
//! (`scanConflictLines`, `:58-136`: ours, an optional diff3 base, the
//! separator, theirs; a block counts only when it closes).
//!
//! Fixed relative to gjc:
//! - gjc splits the file on `\n` only (`:160`), so in a CRLF file the
//!   separator line is `=======\r`, never equals `=======`, and no block
//!   is ever found. Here lines come from `str::lines`, which strips the
//!   `\r`.
//! - gjc reports only the blocks inside the read window (`read.ts:3223`),
//!   so a read of lines 1-200 of a file conflicted at line 900 says
//!   nothing. Here the note names every block in the file.
//!
//! Not ported: gjc's `conflict://<id>` write target and its per-session
//! conflict history. The native `edit` resolves a block by replacing it
//! whole, which needs no session state.

const OURS: &str = "<<<<<<<";
const BASE: &str = "|||||||";
const SEPARATOR: &str = "=======";
const THEIRS: &str = ">>>>>>>";

/// The most block ranges a note lists; the rest are counted.
pub const NOTE_RANGES: usize = 6;
/// The note's length for six seven-digit ranges and a count: the read
/// takes the note's actual length off its byte budget.
#[cfg(test)]
const NOTE_MAX_BYTES: usize = 320;

/// One closed conflict block, 1-based lines of its first and last marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    pub start: usize,
    pub end: usize,
}

/// gjc `matchMarker`: the marker alone, or the marker, one space and a
/// label. Anything else (`<<<<<<<<`, `<<<<<<<x`) is not a marker.
fn is_marker(line: &str, prefix: &str) -> bool {
    match line.strip_prefix(prefix) {
        Some("") => true,
        Some(rest) => rest.starts_with(' '),
        None => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Ours,
    Base,
    Theirs,
}

/// Every closed conflict block in `text`, in order.
pub fn scan(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut phase = Phase::Idle;
    let mut start = 0usize;
    for (i, line) in text.lines().enumerate() {
        let ln = i + 1;
        // An opener always starts a new block (a nested or repeated opener
        // abandons the partial one, as in gjc).
        if is_marker(line, OURS) {
            start = ln;
            phase = Phase::Ours;
            continue;
        }
        if phase == Phase::Idle {
            continue;
        }
        if is_marker(line, BASE) {
            phase = if phase == Phase::Ours {
                Phase::Base
            } else {
                Phase::Idle
            };
            continue;
        }
        if line == SEPARATOR {
            phase = if matches!(phase, Phase::Ours | Phase::Base) {
                Phase::Theirs
            } else {
                Phase::Idle
            };
            continue;
        }
        if is_marker(line, THEIRS) {
            if phase == Phase::Theirs {
                blocks.push(Block { start, end: ln });
            }
            phase = Phase::Idle;
        }
    }
    blocks
}

/// The note a read ends with when the file has conflict blocks, or
/// `None`.
pub fn note(blocks: &[Block]) -> Option<String> {
    if blocks.is_empty() {
        return None;
    }
    let ranges: Vec<String> = blocks
        .iter()
        .take(NOTE_RANGES)
        .map(|b| format!("{}-{}", b.start, b.end))
        .collect();
    let more = blocks.len().saturating_sub(NOTE_RANGES);
    let tail = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    let n = blocks.len();
    let noun = if n == 1 { "block" } else { "blocks" };
    Some(format!(
        "[merge conflict: {n} unresolved {noun} in this file, at lines {}{tail}; resolve each \
         with edit, replacing the whole block, marker lines included, with the resolved text]\n",
        ranges.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(ls: &[&str]) -> String {
        ls.join("\n") + "\n"
    }

    /// gjc: a two-way block with labels.
    #[test]
    fn ported_gjc_two_way_block() {
        let t = lines(&[
            "a",
            "<<<<<<< HEAD",
            "ours",
            "=======",
            "theirs",
            ">>>>>>> feat",
            "b",
        ]);
        assert_eq!(scan(&t), [Block { start: 2, end: 6 }]);
    }

    /// gjc: a diff3 block with a base section.
    #[test]
    fn ported_gjc_diff3_block() {
        let t = lines(&[
            "<<<<<<< ours",
            "x",
            "||||||| base",
            "y",
            "=======",
            "z",
            ">>>>>>> theirs",
        ]);
        assert_eq!(scan(&t), [Block { start: 1, end: 7 }]);
    }

    /// gjc: strict shape; near-markers and unclosed blocks are not blocks.
    #[test]
    fn ported_gjc_strict_markers_and_open_blocks() {
        assert!(scan(&lines(&["<<<<<<<< x", "=======", ">>>>>>>"])).is_empty());
        assert!(scan(&lines(&["<<<<<<<x", "=======", ">>>>>>>"])).is_empty());
        assert!(scan(&lines(&[" <<<<<<<", "=======", ">>>>>>>"])).is_empty());
        assert!(scan(&lines(&["<<<<<<<", "ours", "======= x", ">>>>>>>"])).is_empty());
        assert!(scan(&lines(&["<<<<<<<", "ours", "======="])).is_empty());
        // A separator before the opener, or a base after it, aborts.
        assert!(scan(&lines(&["<<<<<<<", "=======", "|||||||", ">>>>>>>"])).is_empty());
        // A second opener restarts the block.
        let t = lines(&["<<<<<<<", "<<<<<<< b", "=======", ">>>>>>>"]);
        assert_eq!(scan(&t), [Block { start: 2, end: 4 }]);
    }

    /// FIX vs gjc `:160`: a CRLF file's blocks are found.
    #[test]
    fn pinned_fix_crlf_blocks_are_found() {
        let t = "<<<<<<< HEAD\r\nours\r\n=======\r\ntheirs\r\n>>>>>>> b\r\n";
        assert_eq!(scan(t), [Block { start: 1, end: 5 }]);
    }

    #[test]
    fn the_note_names_ranges_and_counts_the_rest() {
        assert_eq!(note(&[]), None);
        let one = note(&[Block { start: 3, end: 9 }]).expect("note");
        assert!(one.starts_with("[merge conflict: 1 unresolved block in this file, at lines 3-9;"));
        let many: Vec<Block> = (0..9)
            .map(|i| Block {
                start: 100_000 * (i + 1),
                end: 100_000 * (i + 1) + 99_999,
            })
            .collect();
        let n = note(&many).expect("note");
        assert!(n.contains(" and 3 more;"), "{n}");
        assert!(n.len() <= NOTE_MAX_BYTES, "{}", n.len());
    }

    /// The read tool: the note follows the window and its footer, names a
    /// block outside the window, and the output still fits the cap.
    #[test]
    fn pinned_read_ends_with_the_note() {
        use super::super::tests::{TempSeam, TempTree};
        use brain_engine_sdk::env::ExecutionEnv;
        use std::sync::Arc;
        let t = TempTree::new("read-conflict");
        let mut body: Vec<String> = (1..=300).map(|i| format!("line {i}")).collect();
        body.splice(
            249..249,
            ["<<<<<<< HEAD", "a", "=======", "b", ">>>>>>> x"].map(String::from),
        );
        t.write("c.rs", &(body.join("\r\n") + "\r\n"));
        t.write(
            "big.rs",
            &format!("<<<<<<<\n=======\n>>>>>>>\n{}", "x\n".repeat(20_000)),
        );
        let env = ExecutionEnv {
            fs: Arc::new(TempSeam::new(t.root.clone())),
            read_only: true,
            allow_process: false,
            root: t.root.to_string_lossy().into_owned(),
            allowed_commands: Vec::new(),
        };
        let out = crate::tools::read::read_window(&env, "c.rs", 1, 200).expect("read");
        assert!(
            out.ends_with(
                "[lines 1-200 of 305; continue with offset=201]\n[merge conflict: 1 unresolved \
                 block in this file, at lines 250-254; resolve each with edit, replacing the \
                 whole block, marker lines included, with the resolved text]\n"
            ),
            "{out}"
        );
        let big = crate::tools::read::read_window(&env, "big.rs", 1, 50_000).expect("read");
        assert!(big.len() <= crate::tools::TOOL_OUTPUT_CAP, "{}", big.len());
        assert!(big.ends_with("with the resolved text]\n"));
        let clean = crate::tools::read::read_window(&env, "c.rs", 1, 2).expect("read");
        assert!(
            clean.contains("[merge conflict"),
            "the note covers the whole file"
        );
    }
}
