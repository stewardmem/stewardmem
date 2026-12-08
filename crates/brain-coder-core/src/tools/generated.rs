//! The generated-file guard (gjc port round, 2026-12-08): `edit` and
//! `write` refuse a file that a code generator produced, and say how to
//! change it instead (find the generator's source and regenerate).
//!
//! Ported from gjc's `packages/coding-agent/src/tools/auto-generated-
//! guard.ts` (MIT, Yeachan-Heo and Gajae Code Contributors): the filename
//! patterns (`:96-108`), the header markers (`:26-42`), the comment
//! styles by extension and basename (`:44-94`), and the leading-header
//! scan (`:131-206`, 40 lines within the first 1,024 bytes, a shebang
//! skipped). The markers are kept strict, as gjc's comment says: a broad
//! "auto generated" in prose is not a marker.
//!
//! Fixed relative to gjc:
//! - gjc caches a positive verdict per path (an LRU of ten paths,
//!   `:259-283`), so a file rewritten by hand outside the tool (by the
//!   user, a formatter, or `exec`) stays refused while it is cached. Here every check reads
//!   the file's current head; there is no cache.
//! - gjc picks the comment style by `path.extname`, which is empty for a
//!   dotfile, so `.env` and `.env.local` headers were never scanned. Here
//!   `.env` and `.env.*` use `#` comments.
//! - gjc's edit checks the content between the edits of a multi-edit call
//!   (`edit/modes/replace.ts:847`) but not the final content, so whether
//!   an edit that writes a generated header is refused depended on its
//!   position in the list. Here only the file as it is on disk decides:
//!   the guard protects existing generated files, it does not police
//!   what the model writes.

use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};

use super::ToolError;

/// Bytes of the file's head that are scanned (gjc `CHECK_BYTE_COUNT`).
pub const CHECK_BYTES: usize = 1024;
/// Lines of the head that are scanned (gjc `HEADER_LINE_LIMIT`).
pub const HEADER_LINES: usize = 40;

const KNOWN_GENERATORS: &str = "(?:protoc(?:-gen-[\\w-]+)?|sqlc|buf|swagger(?:-codegen)?|openapi(?:-generator)?|grpc-gateway|mockery|stringer|easyjson|deepcopy-gen|defaulter-gen|conversion-gen|client-gen|lister-gen|informer-gen|kysely-codegen|napi-rs)";

/// gjc `AUTO_GENERATED_HEADER_MARKERS`, verbatim, case-insensitive.
static MARKERS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    let sources = [
        r"@generated\b".to_string(),
        r"\bcode\s+generated\s+by\s+[a-z0-9_.-]+".to_string(),
        r"\bthis\s+file\s+was\s+automatically\s+generated\b".to_string(),
        format!(r"\bgenerated\s+by\s+{KNOWN_GENERATORS}\b"),
        r"\bgenerated\s+by\s+scripts/[a-z0-9_./-]+".to_string(),
        r"\bauto-generated\s+by\s+[a-z0-9_./-]+".to_string(),
    ];
    sources
        .iter()
        .filter_map(|s| RegexBuilder::new(s).case_insensitive(true).build().ok())
        .collect()
});

#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Slash,
    Hash,
    Sql,
    Html,
}

fn styles_for(name_lower: &str) -> &'static [Style] {
    match name_lower {
        "dockerfile" | "makefile" | "justfile" => return &[Style::Hash],
        // Fix: a dotfile has no extension to gjc's `path.extname`.
        ".env" => return &[Style::Hash],
        n if n.starts_with(".env.") => return &[Style::Hash],
        _ => {}
    }
    let ext = match name_lower.rfind('.') {
        Some(i) if i > 0 => &name_lower[i..],
        _ => return &[],
    };
    match ext {
        ".c" | ".cc" | ".cpp" | ".cs" | ".dart" | ".go" | ".h" | ".hpp" | ".java" | ".js"
        | ".jsx" | ".kt" | ".kts" | ".mjs" | ".cjs" | ".php" | ".rs" | ".scala" | ".swift"
        | ".ts" | ".tsx" => &[Style::Slash],
        ".py" | ".rb" | ".sh" | ".bash" | ".zsh" | ".yml" | ".yaml" | ".toml" | ".ini" | ".cfg"
        | ".conf" | ".env" | ".pl" | ".r" => &[Style::Hash],
        ".sql" => &[Style::Sql],
        ".html" | ".htm" | ".xml" | ".svg" | ".xhtml" => &[Style::Html],
        _ => &[],
    }
}

/// gjc `AUTO_GENERATED_FILENAME_PATTERNS` (`:96-108`), as plain string
/// tests on the basename (case-sensitive, as gjc's regexes are).
pub fn generated_name(name: &str) -> bool {
    let ends_any =
        |stem: &str, exts: &[&str]| exts.iter().any(|e| name.ends_with(&format!("{stem}{e}")));
    let starts_exact =
        |stem: &str, exts: &[&str]| exts.iter().any(|e| name == format!("{stem}{e}"));
    name.starts_with("zz_generated.")
        || ends_any(".pb.", &["go", "cc", "h", "c", "js", "ts"])
        || name.ends_with("_pb2.py")
        || name.ends_with("_pb2_grpc.py")
        || ends_any(".gen.", &["go", "ts", "js", "py"])
        || name.ends_with(".generated.ts")
        || starts_exact("generated.", &["go", "ts", "js", "py"])
        || name.ends_with(".swagger.json")
        || name.ends_with(".openapi.json")
        || ends_any(".mock.", &["go", "ts"])
        || ends_any(".mocks.", &["go", "ts", "js"])
        || ends_any(".mock.", &["js"])
}

/// The leading comment block, per gjc `extractLeadingHeaderCommentText`.
fn header_text(head: &str, styles: &[Style]) -> String {
    if styles.is_empty() {
        return String::new();
    }
    let has = |s: Style| styles.contains(&s);
    let body = head.strip_prefix('\u{FEFF}').unwrap_or(head);
    let mut lines: Vec<&str> = Vec::new();
    let mut started = false;
    let mut in_slash_block = false;
    let mut in_html_block = false;
    for (i, raw) in body.split('\n').take(HEADER_LINES).enumerate() {
        let t = raw.trim();
        if i == 0 && t.starts_with("#!") {
            continue;
        }
        if in_slash_block {
            lines.push(t);
            if t.contains("*/") {
                in_slash_block = false;
            }
            continue;
        }
        if in_html_block {
            lines.push(t);
            if t.contains("-->") {
                in_html_block = false;
            }
            continue;
        }
        if t.is_empty() {
            if started {
                lines.push("");
            }
            continue;
        }
        if has(Style::Slash) && t.starts_with("//") {
            started = true;
            lines.push(t);
            continue;
        }
        if has(Style::Slash) && t.starts_with("/*") {
            started = true;
            lines.push(t);
            in_slash_block = !t.contains("*/");
            continue;
        }
        if has(Style::Hash) && t.starts_with('#') {
            started = true;
            lines.push(t);
            continue;
        }
        if has(Style::Sql) && t.starts_with("--") {
            started = true;
            lines.push(t);
            continue;
        }
        if has(Style::Html) && t.starts_with("<!--") {
            started = true;
            lines.push(t);
            in_html_block = !t.contains("-->");
            continue;
        }
        break;
    }
    lines.join("\n")
}

/// The marker text found in `content`'s head, if any.
pub fn header_marker(name: &str, content: &str) -> Option<String> {
    let mut end = CHECK_BYTES.min(content.len());
    while !content.is_char_boundary(end) {
        end -= 1;
    }
    let header = header_text(&content[..end], styles_for(&name.to_ascii_lowercase()));
    if header.is_empty() {
        return None;
    }
    MARKERS
        .iter()
        .find_map(|m| m.find(&header).map(|x| x.as_str().to_string()))
}

fn refusal(shown: &str, detected: &str) -> ToolError {
    ToolError::Refused(format!(
        "cannot modify generated file {shown} (marker: \"{detected}\"). Generated files are not \
         edited directly: find the source or generator configuration it comes from, change \
         that, and regenerate"
    ))
}

/// Refuse a path whose basename is a generated-file name. Lexical only:
/// gjc does the same (`:293-305`), and the seam resolves links anyway.
pub fn check_name(shown: &str) -> Result<(), ToolError> {
    let name = shown.rsplit('/').next().unwrap_or(shown);
    if generated_name(name) {
        return Err(refusal(shown, name));
    }
    Ok(())
}

/// Refuse an existing file whose name or header says it is generated.
pub fn check(shown: &str, current: &str) -> Result<(), ToolError> {
    check_name(shown)?;
    let name = shown.rsplit('/').next().unwrap_or(shown);
    if let Some(m) = header_marker(name, current) {
        return Err(refusal(shown, &m));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocked(content: &str, name: &str) -> bool {
        header_marker(name, content).is_some()
    }

    /// gjc `auto-generated-guard.test.ts`, `assertEditableFileContent`.
    #[test]
    fn ported_gjc_header_markers() {
        assert!(blocked(
            "// Code generated by sqlc. DO NOT EDIT.\n\nexport const foo = 1;",
            "test.ts"
        ));
        assert!(blocked("// @generated\n\nexport const foo = 1;", "test.ts"));
        assert!(blocked("# Generated by buf\n\nvalue = 1", "test.py"));
        assert!(blocked("-- generated by sqlc\n\nselect 1;", "query.sql"));
        assert!(blocked(
            "/*\n * Code generated by mockery. DO NOT EDIT.\n */\nexport const foo = 1;",
            "test.ts"
        ));
        assert!(blocked(
            "/**\n * This file was generated by kysely-codegen.\n * Please do not edit it manually.\n */\n\nexport interface Database {}",
            "db.ts"
        ));
        assert!(blocked(
            "/**\n * Generated by scripts/generate-tool-catalog.ts. Do not edit by hand.\n */\nexport const catalog = {};\n",
            "catalog.ts"
        ));
        assert!(blocked(
            "// Auto-generated by custom-gen. DO NOT EDIT.\nexport const value = 1;\n",
            "out.ts"
        ));
    }

    /// gjc: broad prose, markers after code, and the wrong comment style
    /// for the language are not markers.
    #[test]
    fn ported_gjc_non_markers() {
        assert!(!blocked(
            "// auto generated dont edit bla bla\n// this is a hand-written file note\nexport const foo = 1;",
            "test.ts"
        ));
        assert!(!blocked(
            "export const foo = 1;\n\n// Code generated by sqlc. DO NOT EDIT.",
            "test.ts"
        ));
        assert!(!blocked(
            "# Code generated by sqlc. DO NOT EDIT.\nexport const foo = 1;",
            "test.ts"
        ));
        assert!(!blocked(
            "// Code generated by sqlc. DO NOT EDIT.\nvalue = 1",
            "test.py"
        ));
        assert!(!blocked(
            "// Generated by the author for local notes.\nexport const value = 1;\n",
            "notes.ts"
        ));
        assert!(!blocked(
            "// auto-generated helper for local notes\nexport const value = 1;\n",
            "notes.ts"
        ));
        assert!(!blocked(
            "// This helper was automatically generated by the build notes.\nexport const value = 1;\n",
            "notes.ts"
        ));
    }

    /// gjc "checks only first 1024 bytes of content".
    #[test]
    fn ported_gjc_only_the_head_is_scanned() {
        let content = format!(
            "{}\n// Code generated by sqlc. DO NOT EDIT.",
            "A".repeat(1024)
        );
        assert!(!blocked(&content, "test.ts"));
        // A multibyte char across the 1,024-byte cut does not panic.
        let content = format!("// {}\n// @generated\n", "é".repeat(700));
        assert!(!blocked(&content, "x.ts"));
    }

    /// gjc "does not block editing the guard file itself": this file's
    /// own header names the markers in prose, and is not refused.
    #[test]
    fn the_guard_file_itself_is_not_generated() {
        assert!(!blocked(include_str!("generated.rs"), "generated.rs"));
    }

    /// gjc's filename patterns, and the near-misses gjc allows.
    #[test]
    fn ported_gjc_filename_patterns() {
        for n in [
            "zz_generated.deepcopy.go",
            "api.pb.go",
            "api_pb2.py",
            "api_pb2_grpc.py",
            "x.gen.ts",
            "tool-catalog.generated.ts",
            "generated.go",
            "api.swagger.json",
            "api.openapi.json",
            "store.mock.go",
            "store.mocks.js",
        ] {
            assert!(generated_name(n), "{n}");
        }
        for n in [
            "my-generated.ts",
            "notes.generated.md",
            "widget.generated.tsx",
            "Widget.Generated.ts",
            "ZZ_GENERATED.x.go",
            "generated.rs",
        ] {
            assert!(!generated_name(n), "{n}");
        }
        assert!(check_name("pkg/api.pb.go").is_err());
        assert!(
            check_name("pkg/api.pb.go/notes.ts").is_ok(),
            "only the basename counts"
        );
    }

    /// FIX vs gjc (`path.extname(".env")` is empty): dotenv headers are
    /// scanned.
    #[test]
    fn pinned_fix_dotenv_headers_are_scanned() {
        assert!(blocked("# Generated by scripts/gen-env.sh\nA=1\n", ".env"));
        assert!(blocked(
            "# Generated by scripts/gen-env.sh\nA=1\n",
            ".env.local"
        ));
    }

    /// FIX vs gjc's positive cache: the check reads the current content,
    /// so a file rewritten without its header is editable again.
    #[test]
    fn pinned_fix_no_stale_verdict() {
        assert!(check("src/a.ts", "// @generated\nx\n").is_err());
        assert!(check("src/a.ts", "// hand written now\nx\n").is_ok());
    }

    /// A shebang line is skipped; a BOM is ignored.
    #[test]
    fn shebang_and_bom() {
        assert!(blocked(
            "#!/usr/bin/env python\n# Generated by buf\n",
            "x.py"
        ));
        assert!(blocked("\u{FEFF}// @generated\n", "x.ts"));
    }

    /// The refusal names the marker and what to do instead.
    #[test]
    fn the_refusal_says_what_to_do() {
        let e = check("src/db.ts", "// Code generated by sqlc. DO NOT EDIT.\n").expect_err("x");
        let t = e.refusal_text();
        assert!(
            t.starts_with(
                "cannot modify generated file src/db.ts (marker: \"Code generated by sqlc.\")"
            ),
            "{t}"
        );
        assert!(t.contains("regenerate"), "{t}");
    }
}
