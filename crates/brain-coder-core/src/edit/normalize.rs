//! Text normalization (RP4) — the port of gjc's `normalize.ts`: line
//! endings, BOM, whitespace arithmetic. The modes normalize before
//! matching and restore the file's own endings after, so an edit never
//! silently rewrites CRLF content to LF.

/// The file's predominant line ending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Crlf,
    Lf,
}

/// Detect the predominant line ending (the earliest CRLF vs the earliest
/// LF; none → LF).
pub fn detect_line_ending(content: &str) -> LineEnding {
    let crlf = content.find("\r\n");
    let lf = content.find('\n');
    match (crlf, lf) {
        (_, None) => LineEnding::Lf,
        (Some(c), Some(l)) if c < l => LineEnding::Crlf,
        _ => LineEnding::Lf,
    }
}

/// Normalize every CRLF / bare CR to LF.
pub fn normalize_to_lf(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

/// Restore the file's own line endings.
pub fn restore_line_endings(text: &str, ending: LineEnding) -> String {
    match ending {
        LineEnding::Lf => text.to_string(),
        LineEnding::Crlf => text.replace('\n', "\r\n"),
    }
}

/// Strip the UTF-8 BOM if present; the BOM rides back on write.
pub fn strip_bom(content: &str) -> (Option<char>, &str) {
    if let Some(rest) = content.strip_prefix('\u{FEFF}') {
        (Some('\u{FEFF}'), rest)
    } else {
        (None, content)
    }
}

/// Count leading whitespace characters (space and tab) in a line.
pub fn count_leading_whitespace(line: &str) -> usize {
    line.chars().take_while(|c| *c == ' ' || *c == '\t').count()
}

/// The leading whitespace string of a line.
pub fn leading_whitespace(line: &str) -> &str {
    &line[..count_leading_whitespace(line)]
}

/// The minimum indentation over the non-empty lines.
pub fn min_indent(text: &str) -> usize {
    let mut min = usize::MAX;
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let n = count_leading_whitespace(line);
        if n < min {
            min = n;
        }
    }
    if min == usize::MAX { 0 } else { min }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The normalization law's core: idempotence — normalizing twice is
    /// the same as once, for every input shape the modes produce.
    #[test]
    fn pinned_normalize_is_idempotent() {
        let cases = [
            "plain\n",
            "crlf\r\nmixed\nlf\r\n",
            "bare\rcr\r\n",
            "\u{FEFF}bommed\n",
            "trailing no newline",
            "",
        ];
        for case in cases {
            let once = normalize_to_lf(case);
            let twice = normalize_to_lf(&once);
            assert_eq!(once, twice, "idempotent for {case:?}");
            // And BOM strip is idempotent too.
            let (b1, t1) = strip_bom(case);
            let (b2, _) = strip_bom(t1);
            assert!(b2.is_none() || b1.is_none(), "BOM strips once");
        }
    }

    /// Detection and restoration roundtrip: CRLF content survives an
    /// edit's normalize/restore cycle byte-identically.
    #[test]
    fn pinned_line_endings_roundtrip() {
        let crlf = "a\r\nb\r\nc\r\n";
        assert_eq!(detect_line_ending(crlf), LineEnding::Crlf);
        let lf_form = normalize_to_lf(crlf);
        assert_eq!(restore_line_endings(&lf_form, LineEnding::Crlf), crlf);

        let mixed = "a\r\nb\nc\n";
        assert_eq!(detect_line_ending(mixed), LineEnding::Crlf);
        let no_crlf = "a\nb\nc";
        assert_eq!(detect_line_ending(no_crlf), LineEnding::Lf);
        assert_eq!(detect_line_ending("no newline"), LineEnding::Lf);
    }

    /// Indentation arithmetic: the minimum over non-empty lines.
    #[test]
    fn pinned_indent_arithmetic() {
        assert_eq!(min_indent("  a\n\n    b\n"), 2);
        assert_eq!(min_indent("\tx\n  y\n"), 1);
        assert_eq!(min_indent(""), 0);
        assert_eq!(leading_whitespace("    x"), "    ");
        assert_eq!(
            count_leading_whitespace("\t\tx"),
            2,
            "tabs count as characters"
        );
    }
}
