//! The edit tool's matcher (rp8-replan P1.3): exact text first, then one
//! normalized pass — curly quotes, dash variants, NBSP and other space
//! variants, line endings and trailing whitespace — as in pi's edit.
//! Nothing else: the RP4 ladder's prefix, substring and fuzzy rungs can
//! rewrite whole lines after an exact miss, and under a test-scored bench
//! a mis-landed edit is a silent wrong answer. A miss is refused with the
//! closest line by number, so the model can re-read and copy it.
//!
//! The normalized pass maps every kept char back to its byte offset in
//! the file, so only the matched span is replaced; the rest of the file
//! keeps its own quotes, dashes and spaces.

use crate::edit::normalize::{
    LineEnding, detect_line_ending, normalize_to_lf, restore_line_endings, strip_bom,
};

/// What a landed edit did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    /// The file's new content (BOM and line endings restored).
    pub content: String,
    /// Each replacement's span in the NEW content as 1-based line
    /// numbers (first, last).
    pub spans: Vec<(usize, usize)>,
    /// `exact` or `normalized`.
    pub strategy: &'static str,
}

/// Why an edit was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExactError {
    EmptySearch,
    NoOp,
    /// No match; the closest line (1-based number, text) when one exists.
    NotFound {
        closest: Option<(usize, String)>,
    },
    Ambiguous {
        count: usize,
        first_line: usize,
        strategy: &'static str,
    },
}

/// Strip a pasted `N→` gutter: only when EVERY non-empty line carries one
/// (a lone arrow in real code is left alone).
pub fn strip_gutter(text: &str) -> String {
    let gutter = |l: &str| -> Option<usize> {
        let digits = l.chars().take_while(|c| c.is_ascii_digit()).count();
        (digits > 0 && l[digits..].starts_with('\u{2192}'))
            .then_some(digits + '\u{2192}'.len_utf8())
    };
    let lines: Vec<&str> = text.split('\n').collect();
    let all = lines
        .iter()
        .filter(|l| !l.is_empty())
        .all(|l| gutter(l).is_some())
        && lines.iter().any(|l| !l.is_empty());
    if !all {
        return text.to_string();
    }
    lines
        .iter()
        .map(|l| gutter(l).map_or(*l, |n| &l[n..]))
        .collect::<Vec<_>>()
        .join("\n")
}

/// One char's normalized form: quote, dash and space variants fold to
/// ASCII.
fn fold(c: char) -> char {
    match c {
        '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '\u{2032}' => '\'',
        '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' | '\u{2033}' => '"',
        '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}'
        | '\u{2212}' => '-',
        '\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
        c => c,
    }
}

/// The normalized text and, for each kept char, its byte offset in `s`.
/// Trailing spaces and tabs before each newline (and at the end) are
/// dropped.
fn normalized_with_map(s: &str) -> (Vec<char>, Vec<usize>) {
    let mut chars: Vec<char> = Vec::with_capacity(s.len());
    let mut map: Vec<usize> = Vec::with_capacity(s.len());
    let mut pending: Vec<(char, usize)> = Vec::new();
    for (i, c) in s.char_indices() {
        let f = fold(c);
        if f == ' ' || f == '\t' {
            pending.push((f, i));
            continue;
        }
        if f != '\n' {
            for (pc, pi) in pending.drain(..) {
                chars.push(pc);
                map.push(pi);
            }
        } else {
            pending.clear();
        }
        chars.push(f);
        map.push(i);
    }
    (chars, map)
}

fn find_all(hay: &[char], needle: &[char]) -> Vec<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return Vec::new();
    }
    (0..=hay.len() - needle.len())
        .filter(|&i| hay[i..i + needle.len()] == *needle)
        .collect()
}

fn line_of(text: &str, byte: usize) -> usize {
    text[..byte].matches('\n').count() + 1
}

/// The closest line to the old text's first non-empty line, by the
/// `similar` char ratio over trimmed, folded text (always the best one:
/// a weak best still tells the model where to look).
fn closest_line(content: &str, old: &str) -> Option<(usize, String)> {
    let probe: String = old
        .lines()
        .find(|l| !l.trim().is_empty())?
        .trim()
        .chars()
        .map(fold)
        .collect();
    let mut best: Option<(f32, usize, &str)> = None;
    for (i, line) in content.lines().enumerate() {
        let cand: String = line.trim().chars().map(fold).collect();
        if cand.is_empty() {
            continue;
        }
        let ratio = similar::TextDiff::from_chars(probe.as_str(), cand.as_str()).ratio();
        if best.is_none_or(|(r, _, _)| ratio > r) {
            best = Some((ratio, i + 1, line));
        }
    }
    best.map(|(_, n, l)| {
        let shown: String = l.trim().chars().take(200).collect();
        (n, shown)
    })
}

/// Replace `old` with `new` in `file`: exact first, then normalized.
pub fn apply_exact(
    file: &str,
    old: &str,
    new: &str,
    replace_all: bool,
) -> Result<Applied, ExactError> {
    let old = normalize_to_lf(&strip_gutter(old));
    let new_text = normalize_to_lf(&strip_gutter(new));
    if old.is_empty() {
        return Err(ExactError::EmptySearch);
    }
    if old == new_text {
        return Err(ExactError::NoOp);
    }
    let (bom, body) = strip_bom(file);
    let ending: LineEnding = detect_line_ending(body);
    let content = normalize_to_lf(body);

    // Exact, then normalized: each yields byte spans in `content`.
    let mut spans: Vec<(usize, usize)> = content
        .match_indices(old.as_str())
        .map(|(i, m)| (i, i + m.len()))
        .collect();
    let mut strategy = "exact";
    if spans.is_empty() {
        strategy = "normalized";
        let (hay, map) = normalized_with_map(&content);
        let (needle, _) = normalized_with_map(&old);
        // A needle that is only whitespace normalizes away.
        if needle.is_empty() {
            return Err(ExactError::NotFound {
                closest: closest_line(&content, &old),
            });
        }
        spans = find_all(&hay, &needle)
            .into_iter()
            .map(|s| {
                let e = s + needle.len() - 1;
                (
                    map[s],
                    map[e] + content[map[e]..].chars().next().map_or(1, char::len_utf8),
                )
            })
            .collect();
        // Overlapping hits (a repeated pattern) count once each start;
        // keep them non-overlapping for the splice.
        let mut last_end = 0usize;
        spans.retain(|&(s, e)| {
            let keep = s >= last_end;
            if keep {
                last_end = e;
            }
            keep
        });
    }
    match spans.len() {
        0 => {
            return Err(ExactError::NotFound {
                closest: closest_line(&content, &old),
            });
        }
        n if n > 1 && !replace_all => {
            return Err(ExactError::Ambiguous {
                count: n,
                first_line: line_of(&content, spans[0].0),
                strategy,
            });
        }
        _ => {}
    }

    let mut out = String::with_capacity(content.len() + new_text.len());
    let mut cursor = 0usize;
    let mut new_spans = Vec::new();
    for (s, e) in spans {
        out.push_str(&content[cursor..s]);
        let first = line_of(&out, out.len());
        out.push_str(&new_text);
        let last = first + new_text.trim_end_matches('\n').matches('\n').count();
        new_spans.push((first, last));
        cursor = e;
    }
    out.push_str(&content[cursor..]);
    let mut restored = restore_line_endings(&out, ending);
    if let Some(b) = bom {
        restored.insert(0, b);
    }
    Ok(Applied {
        content: restored,
        spans: new_spans,
        strategy,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_wins_and_counts_lines() {
        let a = apply_exact("a\nb\nc\n", "b\n", "b\nb2\n", false).expect("lands");
        assert_eq!(a.content, "a\nb\nb2\nc\n");
        assert_eq!(a.spans, vec![(2, 3)]);
        assert_eq!(a.strategy, "exact");
    }

    #[test]
    fn crlf_and_bom_survive() {
        let a = apply_exact("\u{FEFF}x\r\ny\r\n", "y", "z", false).expect("lands");
        assert_eq!(a.content, "\u{FEFF}x\r\nz\r\n");
    }

    #[test]
    fn ambiguity_and_replace_all() {
        let e = apply_exact("q\nq\n", "q", "r", false).expect_err("two hits");
        assert_eq!(
            e,
            ExactError::Ambiguous {
                count: 2,
                first_line: 1,
                strategy: "exact"
            }
        );
        let a = apply_exact("q\nq\n", "q", "r", true).expect("all");
        assert_eq!(a.content, "r\nr\n");
    }

    #[test]
    fn a_lone_arrow_in_code_is_not_a_gutter() {
        assert_eq!(strip_gutter("let a = 1;\n2→x"), "let a = 1;\n2→x");
        assert_eq!(strip_gutter("7→a\n\n8→b"), "a\n\nb");
    }

    #[test]
    fn the_normalized_pass_replaces_only_its_span() {
        let a = apply_exact("x = “q”;  \ny\n", "x = \"q\";", "x = 1;", false).expect("lands");
        assert_eq!(a.content, "x = 1;  \ny\n");
        assert_eq!(a.strategy, "normalized");
    }
}
