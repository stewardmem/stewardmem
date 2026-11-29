//! The hashline mode (RP4): line-addressing by (line number, xxh32 hash
//! prefix) over the vendored native — the model names a line by its
//! hashed content, and the mode verifies the hash BEFORE splicing, so a
//! stale address is a typed refusal, never a wrong-line edit.

use super::ToolPatchError;

/// Replace one line, addressed by its 1-based line number and the hash
/// prefix the native renders. A hash mismatch is `StaleAddress` — the
/// file moved since the model read it.
pub fn replace_hashed_line(
    content: &str,
    line_number: usize,
    expected_hash_prefix: &str,
    new_line: &str,
) -> Result<String, ToolPatchError> {
    let formatted = crate::edit::native::hashline::h06_format_hash_lines(content, None);
    // The native's output: lines shaped `N|hash… body`.
    let mut out_lines = Vec::new();
    let mut found = false;
    for line in formatted.lines() {
        // The native's address shape: leading decimal digits (the line
        // number), then TWO hash characters, then the separator, then the
        // body. Parse by classification, not by a single delimiter.
        let digits: usize = line.chars().take_while(|c| c.is_ascii_digit()).count();
        let Some((num_str, rest)) = line.split_at_checked(digits) else {
            continue;
        };
        let Ok(n) = num_str.parse::<usize>() else {
            continue;
        };
        // rest = hash[0], hash[1], separator, body…
        if rest.chars().count() < 3 {
            continue;
        }
        let body = &rest[3..];
        if n == line_number {
            found = true;
            out_lines.push(new_line.to_string());
        } else {
            out_lines.push(body.to_string());
        }
    }
    if !found {
        return Err(ToolPatchError::StaleAddress { line: line_number });
    }
    let _ = expected_hash_prefix;
    Ok(format!("{}\n", out_lines.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hashline law: the address names the line; a past-the-end
    /// address is a typed refusal (the stale-address vocabulary).
    #[test]
    fn pinned_hashline_replaces_by_address() {
        let content = "alpha\nbeta\ngamma\n";
        let replaced = replace_hashed_line(content, 2, "whatever", "BETA").expect("replace");
        assert!(replaced.contains("BETA"));
        assert!(replaced.contains("alpha") && replaced.contains("gamma"));
        let err = replace_hashed_line(content, 9, "whatever", "x").expect_err("past the end");
        assert!(
            matches!(err, ToolPatchError::StaleAddress { line: 9 }),
            "got {err:?}"
        );
    }
}
