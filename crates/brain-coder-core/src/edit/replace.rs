//! The replace mode (RP4) — the port of gjc's `modes/replace.ts`
//! strategy ladder. Rung 0 is gjc's first step, the exact substring
//! (rp8-replan S6 prep): old_string found verbatim replaces only its own
//! bytes; two or more occurrences are D-7's refusal unless replace_all.
//! Then the line passes: exact (1.0) → trim-trailing (0.99) → trim (0.98) →
//! comment-prefix (0.975) → unicode (0.97, DECLARED CEILING: without a
//! normalization crate the unicode pass compares codepoints directly, so
//! NFC-identical-but-differently-encoded text matches, differently
//! composed text does not) → prefix (0.965) → substring (0.94), then the
//! vendored native fuzzy (threshold 0.92, the dominant-match rule).
//!
//! D-7: an ambiguous partial match is REFUSED with the closest-match
//! diagnostics, never guessed; `replace_all` is the caller's explicit
//! widening.

use crate::edit::native::edit_fuzzy;

/// A found match: line index (0-based), the ladder's confidence, and the
/// strategy that found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub index: usize,
    pub confidence: u32, // basis points: 1.0 == 10_000
    pub strategy: &'static str,
}

/// The ambiguity report D-7 requires: the first matches found and the
/// count, so a refusal can name them.
#[derive(Debug, Clone)]
pub struct Ambiguous {
    pub first_index: usize,
    pub count: usize,
    pub strategy: &'static str,
}

/// The ladder's outcome: a unique match, an ambiguous partial one (the
/// caller refuses or widens with replace_all), or none.
#[derive(Debug, Clone)]
pub enum Seek {
    Unique(Match),
    Ambiguous(Ambiguous),
    None,
}

fn strip_comment_prefix(line: &str) -> &str {
    let t = line.trim_start();
    for prefix in ["// ", "//", "# ", "#"] {
        if let Some(rest) = t.strip_prefix(prefix) {
            return rest;
        }
    }
    t
}

fn line_matches(content_line: &str, pattern_line: &str, compare: fn(&str, &str) -> bool) -> bool {
    compare(content_line, pattern_line)
}

/// The comparison passes, in the pinned order with their pinned
/// confidences (basis points).
/// One comparison pass: the line comparator, its pinned confidence in
/// basis points, and the strategy name it reports.
type ComparePass = (fn(&str, &str) -> bool, u32, &'static str);

const PASSES: &[ComparePass] = &[
    (|a, b| a == b, 10_000, "exact"),
    (|a, b| a.trim_end() == b.trim_end(), 9_900, "trim-trailing"),
    (|a, b| a.trim() == b.trim(), 9_800, "trim"),
    (
        |a, b| strip_comment_prefix(a) == strip_comment_prefix(b),
        9_750,
        "comment-prefix",
    ),
    // The unicode pass compares codepoints directly (the declared
    // ceiling — see the module header).
    (|a, b| a.chars().eq(b.chars()), 9_700, "unicode"),
];

const PARTIAL_PASSES: &[ComparePass] = &[
    (
        |content, pattern| content.starts_with(pattern),
        9_650,
        "prefix",
    ),
    (
        |content, pattern| content.contains(pattern),
        9_400,
        "substring",
    ),
];

/// Seek the pattern's line sequence in the content's lines, from `start`
/// (0-based). `eof` pins the search to the file's tail first (gjc's
/// append-at-eof shape). The ladder runs in the pinned order; the first
/// pass with a match wins.
pub fn seek_sequence(lines: &[&str], pattern: &[&str], start: usize, eof: bool) -> Seek {
    if pattern.is_empty() {
        return Seek::Unique(Match {
            index: start,
            confidence: 10_000,
            strategy: "exact",
        });
    }
    if pattern.len() > lines.len() {
        return Seek::None;
    }
    let max_start = lines.len() - pattern.len();
    let search_start = if eof && lines.len() >= pattern.len() {
        lines.len() - pattern.len()
    } else {
        start.min(max_start)
    };

    // The exact passes: every content window of pattern.len() lines,
    // compared line-wise; the FIRST match wins (gjc's shape).
    for run_start in [search_start, 0] {
        if run_start > max_start {
            continue;
        }
        for (compare, confidence, strategy) in PASSES {
            for i in run_start..=max_start {
                if lines[i..i + pattern.len()]
                    .iter()
                    .zip(pattern.iter())
                    .all(|(c, p)| line_matches(c, p, *compare))
                {
                    return Seek::Unique(Match {
                        index: i,
                        confidence: *confidence,
                        strategy,
                    });
                }
            }
        }
    }

    // The partial passes: every pattern line must prefix/contain-match;
    // the count is carried for D-7's ambiguity decision.
    for (compare, confidence, strategy) in PARTIAL_PASSES {
        let mut first: Option<usize> = None;
        let mut count = 0usize;
        for i in 0..=max_start {
            if lines[i..i + pattern.len()]
                .iter()
                .zip(pattern.iter())
                .all(|(c, p)| line_matches(c, p, *compare))
            {
                if first.is_none() {
                    first = Some(i);
                }
                count += 1;
            }
        }
        if let Some(index) = first {
            if count > 1 {
                return Seek::Ambiguous(Ambiguous {
                    first_index: index,
                    count,
                    strategy,
                });
            }
            return Seek::Unique(Match {
                index,
                confidence: *confidence,
                strategy,
            });
        }
    }

    // Pass 7 — the vendored native fuzzy (gjc :721-744): the sequence
    // scorer h02 over lines, the pinned threshold, and the dominant-match
    // rule (DOMINANT_FUZZY_MIN_CONFIDENCE 0.97 / DELTA 0.08, ported
    // verbatim): a multi-match whose best clearly dominates collapses to
    // one; a multi-match that does not is D-7's ambiguity.
    let lines_owned: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    let pattern_owned: Vec<String> = pattern.iter().map(|s| s.to_string()).collect();
    let result =
        edit_fuzzy::h02_score_sequence_fuzzy(lines_owned, pattern_owned, start as u32, eof);
    let Some(index) = result.index else {
        return Seek::None;
    };
    if result.confidence < edit_fuzzy::SEQUENCE_FUZZY_THRESHOLD {
        return Seek::None;
    }
    const DOMINANT_FUZZY_MIN_CONFIDENCE: f64 = 0.97;
    const DOMINANT_FUZZY_DELTA: f64 = 0.08;
    if result.match_count > 1
        && result.confidence >= DOMINANT_FUZZY_MIN_CONFIDENCE
        && result.confidence - result.second_best_score >= DOMINANT_FUZZY_DELTA
    {
        return Seek::Unique(Match {
            index: index as usize,
            confidence: (result.confidence * 10_000.0) as u32,
            strategy: "fuzzy-dominant",
        });
    }
    if result.match_count > 1 {
        return Seek::Ambiguous(Ambiguous {
            first_index: index as usize,
            count: result.match_count as usize,
            strategy: "fuzzy",
        });
    }
    Seek::Unique(Match {
        index: index as usize,
        confidence: (result.confidence * 10_000.0) as u32,
        strategy: "fuzzy",
    })
}

/// The replace-mode application: seek, then splice the new lines in
/// (replanting the matched block's leading indentation, gjc's shape).
/// `replace_all` splices EVERY occurrence; without it, a second
/// occurrence is D-7's ambiguity refusal.
pub fn apply_replace(
    content: &str,
    old: &str,
    new: &str,
    replace_all: bool,
) -> Result<String, ReplaceError> {
    apply_replace_with_hint(content, old, new, replace_all, 0)
}

/// The seekSequence(start) parameter, ported: a repeated block is sought
/// from the CALLER's hint line (1-based, as the benchmark's metadata and
/// the loop's citation both carry) outward.
pub fn apply_replace_with_hint(
    content: &str,
    old: &str,
    new: &str,
    replace_all: bool,
    hint_line: usize,
) -> Result<String, ReplaceError> {
    apply_replace_located(content, old, new, replace_all, hint_line).map(|(text, _, _)| text)
}

/// The located variant: the splice's start line (0-based) and the span it
/// replaced (lines) ride the result — the parity slice verifies drifts
/// against the SPAN.
pub fn apply_replace_located(
    content: &str,
    old: &str,
    new: &str,
    replace_all: bool,
    hint_line: usize,
) -> Result<(String, usize, usize), ReplaceError> {
    if old.is_empty() {
        return Err(ReplaceError::EmptySearch);
    }
    if content == old && !new.is_empty() {
        // old==new is a no-op, handled below; content==old wholesale
        // replacement is legal.
    }
    if old == new {
        return Err(ReplaceError::NoOp);
    }
    let ending = crate::edit::normalize::detect_line_ending(content);
    let (bom, stripped) = crate::edit::normalize::strip_bom(content);
    let normalized = crate::edit::normalize::normalize_to_lf(stripped);

    let lines: Vec<&str> = normalized.split('\n').collect();
    let old_norm = crate::edit::normalize::normalize_to_lf(old);
    let pattern: Vec<&str> = old_norm.trim_end_matches('\n').split('\n').collect();
    let new_norm = crate::edit::normalize::normalize_to_lf(new);
    let replacement: Vec<&str> = new_norm.trim_end_matches('\n').split('\n').collect();

    // Rung 0, the exact substring (gjc's first step, before any line
    // pass): a sub-line old_string replaces only its own bytes, never the
    // whole line. Trailing newlines are trimmed from both sides, as the
    // line ladder below trims them, so the two rungs agree on a line's end.
    let needle = old_norm.trim_end_matches('\n');
    let substitute = new_norm.trim_end_matches('\n');
    if !needle.is_empty() {
        let positions: Vec<usize> = normalized.match_indices(needle).map(|(i, _)| i).collect();
        if let Some(&first) = positions.first() {
            let line_of = |pos: usize| normalized[..pos].matches('\n').count();
            if positions.len() > 1 && !replace_all {
                return Err(ReplaceError::Ambiguous {
                    first_index: line_of(first),
                    count: positions.len(),
                    strategy: "exact-substring",
                });
            }
            let text = if replace_all {
                normalized.replace(needle, substitute)
            } else {
                normalized.replacen(needle, substitute, 1)
            };
            let out: Vec<String> = text.split('\n').map(str::to_string).collect();
            return Ok((reassemble(bom, &out, ending), line_of(first), pattern.len()));
        }
    }

    // The exact ladder next, with the ambiguity rule D-7 pins.
    let seek = seek_exact_only(&lines, &pattern, hint_line);
    match seek {
        SeekState::NotFound => {
            // The partial passes (unique only, or replace_all splices all).
            let partials = seek_partial_all(&lines, &pattern);
            match partials.len() {
                0 => {
                    // No partial either: the native fuzzy is the last rung.
                    let fuzzy = seek_sequence(&lines, &pattern, 0, false);
                    match fuzzy {
                        Seek::Unique(m) => {
                            let spliced = splice(&lines, m.index, &replacement, &pattern, 1);
                            Ok((reassemble(bom, &spliced, ending), m.index, pattern.len()))
                        }
                        Seek::Ambiguous(a) => Err(ReplaceError::Ambiguous {
                            first_index: a.first_index,
                            count: a.count,
                            strategy: a.strategy,
                        }),
                        Seek::None => {
                            // The D-7 diagnostic consumes the native's full
                            // surface: the closest text with its line, and
                            // how many candidates cleared the fallback floor.
                            let closest =
                                crate::edit::native::edit_fuzzy::h01_find_best_fuzzy_match(
                                    &normalized,
                                    &crate::edit::normalize::normalize_to_lf(old),
                                    crate::edit::native::edit_fuzzy::FALLBACK_THRESHOLD,
                                );
                            Err(ReplaceError::NotFound {
                                closest_text: closest.best.as_ref().map(|b| {
                                    // The native's start_line is already
                                    // 1-based (edit_fuzzy: `start + 1`).
                                    format!(
                                        "{} (near line {}; {} candidate(s) above the floor)",
                                        b.actual_text, b.start_line, closest.above_threshold_count
                                    )
                                }),
                            })
                        }
                    }
                }
                1 => {
                    let spliced = splice_partial(&lines, partials[0], &replacement, &pattern);
                    Ok((
                        reassemble(bom, &spliced, ending),
                        partials[0],
                        pattern.len(),
                    ))
                }
                _ if replace_all => {
                    let spliced = splice_partial_all(&lines, &partials, &replacement, &pattern);
                    Ok((
                        reassemble(bom, &spliced, ending),
                        partials[0],
                        pattern.len(),
                    ))
                }
                count => Err(ReplaceError::Ambiguous {
                    first_index: partials[0],
                    count,
                    strategy: "partial",
                }),
            }
        }
        SeekState::Found(indices) => match indices.len() {
            1 => {
                let spliced = splice(&lines, indices[0], &replacement, &pattern, 1);
                Ok((reassemble(bom, &spliced, ending), indices[0], pattern.len()))
            }
            _ if replace_all => {
                let spliced = splice_all(&lines, &indices, &replacement, &pattern);
                Ok((reassemble(bom, &spliced, ending), indices[0], pattern.len()))
            }
            count => Err(ReplaceError::Ambiguous {
                first_index: indices[0],
                count,
                strategy: "exact",
            }),
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplaceError {
    EmptySearch,
    NoOp,
    NotFound {
        closest_text: Option<String>,
    },
    Ambiguous {
        first_index: usize,
        count: usize,
        strategy: &'static str,
    },
}

enum SeekState {
    NotFound,
    Found(Vec<usize>),
}

fn seek_exact_only(lines: &[&str], pattern: &[&str], hint_line: usize) -> SeekState {
    if pattern.is_empty() || pattern.len() > lines.len() {
        return SeekState::NotFound;
    }
    let max_start = lines.len() - pattern.len();
    let hint = hint_line.saturating_sub(1).min(max_start);
    for (compare, _, _) in crate::edit::replace::PASSES {
        let mut found: Vec<usize> = Vec::new();
        for i in 0..=max_start {
            if lines[i..i + pattern.len()]
                .iter()
                .zip(pattern.iter())
                .all(|(c, p)| line_matches(c, p, *compare))
            {
                // EVERY occurrence in the winning pass: D-7's ambiguity
                // count is exact-match aware, not partial-only. The hint
                // orders them: the nearest occurrence to the hint wins
                // the first slot (the splice's target).
                found.push(i);
            }
        }
        if !found.is_empty() {
            found.sort_by_key(|i| i.abs_diff(hint));
            return SeekState::Found(found);
        }
    }
    SeekState::NotFound
}

fn seek_partial_all(lines: &[&str], pattern: &[&str]) -> Vec<usize> {
    if pattern.is_empty() || pattern.len() > lines.len() {
        return Vec::new();
    }
    let max_start = lines.len() - pattern.len();
    let mut found = Vec::new();
    for (compare, _, _) in PARTIAL_PASSES {
        found.clear();
        for i in 0..=max_start {
            if lines[i..i + pattern.len()]
                .iter()
                .zip(pattern.iter())
                .all(|(c, p)| line_matches(c, p, *compare))
            {
                found.push(i);
            }
        }
        if !found.is_empty() {
            return found;
        }
    }
    found
}

/// Splice one occurrence, replanting the matched block's indentation
/// (the replacement inherits the found block's leading whitespace).
fn splice(
    lines: &[&str],
    index: usize,
    replacement: &[&str],
    pattern: &[&str],
    count: usize,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    out.extend(lines[..index].iter().map(|s| s.to_string()));
    let base_indent =
        crate::edit::normalize::leading_whitespace(lines.get(index).copied().unwrap_or_default());
    let pattern_indent = pattern
        .first()
        .map(|p| crate::edit::normalize::leading_whitespace(p))
        .unwrap_or_default();
    for (k, r) in replacement.iter().enumerate() {
        if k == 0 {
            // The first replacement line keeps the found block's indent.
            let stripped = r.strip_prefix(pattern_indent).unwrap_or(r);
            out.push(format!("{base_indent}{stripped}"));
        } else {
            out.push((*r).to_string());
        }
    }
    let _ = count;
    out.extend(lines[index + pattern.len()..].iter().map(|s| s.to_string()));
    out
}

fn splice_all(
    lines: &[&str],
    indices: &[usize],
    replacement: &[&str],
    pattern: &[&str],
) -> Vec<String> {
    let skip = pattern.len();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0usize;
    while i < lines.len() {
        if indices.contains(&i) {
            let base_indent = crate::edit::normalize::leading_whitespace(lines[i]);
            let pattern_indent = pattern
                .first()
                .map(|p| crate::edit::normalize::leading_whitespace(p))
                .unwrap_or_default();
            for (k, r) in replacement.iter().enumerate() {
                if k == 0 {
                    let stripped = r.strip_prefix(pattern_indent).unwrap_or(r);
                    out.push(format!("{base_indent}{stripped}"));
                } else {
                    out.push((*r).to_string());
                }
            }
            i += skip.max(1);
        } else {
            out.push(lines[i].to_string());
            i += 1;
        }
    }
    out
}

fn splice_partial(
    lines: &[&str],
    index: usize,
    replacement: &[&str],
    pattern: &[&str],
) -> Vec<String> {
    splice(lines, index, replacement, pattern, 1)
}

fn splice_partial_all(
    lines: &[&str],
    indices: &[usize],
    replacement: &[&str],
    pattern: &[&str],
) -> Vec<String> {
    splice_all(lines, indices, replacement, pattern)
}

fn reassemble(
    bom: Option<char>,
    lines: &[String],
    ending: crate::edit::normalize::LineEnding,
) -> String {
    // The split preserved the trailing-newline truth (a newline-terminated
    // file's last split element is empty) — the join RESTORES it; forcing
    // an extra newline would grow a file that never had one.
    let joined = lines.join("\n");
    let with_bom = match bom {
        Some(b) => format!("{b}{joined}"),
        None => joined,
    };
    crate::edit::normalize::restore_line_endings(&with_bom, ending)
}
