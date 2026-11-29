//! The V4A apply-patch parser (RP4) — the port of gjc's
//! `apply-patch.lark` grammar's core: `*** Begin Patch` … `*** End Patch`,
//! `*** Update File: path` with `@@`-anchored context hunks and
//! `+`/`-` lines, `*** Add File: path`, `*** Delete File: path`. The
//! parser is total over the grammar's accepted shapes and refuses
//! everything else with the line number named.

use super::ToolPatchError;

/// One parsed instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Instruction {
    /// Create a file with these lines (no leading newline).
    AddFile { path: String, content: String },
    /// Delete a file (existence is the caller's check).
    DeleteFile { path: String },
    /// Update a file: the optional `@@`-moved-context block, then the
    /// change lines.
    UpdateFile { path: String, hunk: V4aHunk },
}

/// One wire line of an update hunk, in the order the patch wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum V4aLine {
    /// An unchanged line (` ` — the leading space is stripped at parse).
    Context(String),
    /// A `-` line: the pre-image's line, gone from the post-image.
    Removed(String),
    /// A `+` line: the post-image's line, absent from the pre-image.
    Added(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct V4aHunk {
    /// The hunk's lines IN WIRE ORDER — the pre-image and post-image are
    /// projections of this list, which is what makes the ambiguity anchor
    /// correct even when a hunk removes its own distinguishing line.
    pub lines: Vec<V4aLine>,
}

/// Parse one V4A patch document.
pub fn parse(text: &str) -> Result<Vec<Instruction>, ToolPatchError> {
    let normalized = crate::edit::normalize::normalize_to_lf(text);
    let lines: Vec<&str> = normalized.lines().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    if lines.first().copied() != Some("*** Begin Patch") {
        return Err(ToolPatchError::BadMarker(
            "line 1: the patch must open with *** Begin Patch".into(),
        ));
    }
    i += 1;
    while i < lines.len() {
        let line = lines[i];
        if line == "*** End Patch" {
            return Ok(out);
        }
        if let Some(path) = line.strip_prefix("*** Update File: ") {
            i += 1;
            let hunk = parse_update(&lines, &mut i)?;
            out.push(Instruction::UpdateFile {
                path: path.to_string(),
                hunk,
            });
        } else if let Some(path) = line.strip_prefix("*** Add File: ") {
            i += 1;
            let mut content = String::new();
            while i < lines.len() && lines[i].starts_with('+') {
                content.push_str(&lines[i][1..]);
                content.push('\n');
                i += 1;
            }
            out.push(Instruction::AddFile {
                path: path.to_string(),
                content,
            });
        } else if let Some(path) = line.strip_prefix("*** Delete File: ") {
            out.push(Instruction::DeleteFile {
                path: path.to_string(),
            });
            i += 1;
        } else {
            return Err(ToolPatchError::BadMarker(format!(
                "line {}: unrecognized instruction {line:?}",
                i + 1
            )));
        }
    }
    Err(ToolPatchError::BadMarker(
        "the patch never closed with *** End Patch".into(),
    ))
}

/// The `@@`-anchored update body: context lines, then `-`/`+` changes.
/// A second `@@` inside one Update File is this parser's refusal (the
/// crate's Tier 0 covers one hunk per Update File — the multi-hunk shape
/// is the patch mode's, over structured hunks).
fn parse_update(lines: &[&str], i: &mut usize) -> Result<V4aHunk, ToolPatchError> {
    let mut hunk = V4aHunk::default();
    let mut seen_change = false;
    while *i < lines.len() {
        let line = lines[*i];
        if line.starts_with("*** ") {
            break;
        }
        if line == "@@" {
            if seen_change {
                return Err(ToolPatchError::BadMarker(format!(
                    "line {}: a second @@ in one Update File is the patch mode's shape",
                    *i + 1
                )));
            }
            *i += 1;
            continue;
        }
        if let Some(body) = line.strip_prefix('+') {
            hunk.lines.push(V4aLine::Added(body.to_string()));
            seen_change = true;
        } else if let Some(body) = line.strip_prefix('-') {
            hunk.lines.push(V4aLine::Removed(body.to_string()));
            seen_change = true;
        } else {
            // A context line's leading space is the WIRE MARKER, not
            // content — strip it into the list.
            let body = line.strip_prefix(' ').unwrap_or(line);
            hunk.lines.push(V4aLine::Context(body.to_string()));
        }
        *i += 1;
    }
    if !seen_change {
        return Err(ToolPatchError::BadMarker(
            "an Update File without any +/- lines".into(),
        ));
    }
    Ok(hunk)
}

/// Apply the instructions to a (path → content) view the caller owns.
/// `get(path)` returns the current content (None = absent), `put(path,
/// content)` writes. Ambiguity is refused: the V4A context block must
/// match EXACTLY ONCE in the file (D-7), with the count in the refusal.
pub fn apply_instructions(
    instructions: &[Instruction],
    mut get: impl FnMut(&str) -> Option<String>,
    mut put: impl FnMut(&str, &str),
) -> Result<(), ToolPatchError> {
    for instruction in instructions {
        match instruction {
            Instruction::AddFile { path, content } => {
                if get(path).is_some() {
                    return Err(ToolPatchError::ContextMismatch {
                        hunk: 0,
                        expected_line: 0,
                    });
                }
                put(path, content);
            }
            Instruction::DeleteFile { path } => {
                if get(path).is_none() {
                    return Err(ToolPatchError::ContextMismatch {
                        hunk: 0,
                        expected_line: 0,
                    });
                }
                put(path, "");
            }
            Instruction::UpdateFile { path, hunk } => {
                let Some(content) = get(path) else {
                    return Err(ToolPatchError::ContextMismatch {
                        hunk: 0,
                        expected_line: 0,
                    });
                };
                let normalized = crate::edit::normalize::normalize_to_lf(&content);
                // The ambiguity anchor is the hunk's PRE-IMAGE — the wire
                // lines minus the additions, IN WIRE ORDER. A hunk that
                // removes its own distinguishing line still anchors.
                let mut pre_image: Vec<String> = Vec::new();
                let mut post_image: Vec<String> = Vec::new();
                for line in &hunk.lines {
                    match line {
                        V4aLine::Context(body) => {
                            pre_image.push(body.clone());
                            post_image.push(body.clone());
                        }
                        V4aLine::Removed(body) => pre_image.push(body.clone()),
                        V4aLine::Added(body) => post_image.push(body.clone()),
                    }
                }
                let pre_joined = pre_image.join("\n");
                let count = if pre_joined.is_empty() {
                    1
                } else {
                    normalized.matches(&pre_joined).count()
                };
                if count != 1 {
                    return Err(ToolPatchError::ContextMismatch {
                        hunk: count,
                        expected_line: 0,
                    });
                }
                let post_joined = post_image.join("\n");
                let out = normalized.replacen(&pre_joined, &post_joined, 1);
                put(path, &out);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The V4A law: the grammar's accepted shapes parse, the ambiguous
    /// update refuses, the unknown instruction refuses with its line.
    #[test]
    fn pinned_v4a_parses_and_refuses() {
        let patch = "*** Begin Patch\n*** Update File: src/x.rs\n@@\n fn a()\n-old body\n+new body\n fn b()\n*** Add File: new.txt\n+hello\n*** End Patch\n";
        let instructions = parse(patch).expect("parse");
        assert_eq!(instructions.len(), 2);
        let Instruction::UpdateFile { path, hunk } = &instructions[0] else {
            panic!("update first");
        };
        assert_eq!(path, "src/x.rs");
        assert!(
            hunk.lines
                .iter()
                .any(|l| matches!(l, V4aLine::Context(t) if t == "fn a()")),
            "the context line rides the ordered list"
        );
        assert_eq!(hunk.lines.len(), 4, "context + removed + added + context");

        // The ambiguous update: the context matches twice → refused.
        let content = "fn a()\nold body\nfn b()\nfn a()\nold body\nfn b()\n";
        let contents = std::cell::RefCell::new(
            std::iter::once(("src/x.rs".to_string(), content.to_string()))
                .collect::<std::collections::BTreeMap<_, _>>(),
        );
        let err = apply_instructions(
            &instructions,
            |p| contents.borrow().get(p).cloned(),
            |p, c| {
                contents.borrow_mut().insert(p.to_string(), c.to_string());
            },
        )
        .expect_err("ambiguous refused");

        assert!(
            matches!(err, ToolPatchError::ContextMismatch { hunk: 2, .. }),
            "got {err:?}"
        );

        // An unknown instruction names its line.
        let bad = "*** Begin Patch\n*** Steal File: x\n*** End Patch\n";
        let err = parse(bad).expect_err("unknown refused");
        assert!(
            err.to_string().contains("line 2"),
            "the line is named: {err}"
        );
    }
}
