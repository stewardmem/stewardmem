//! The grep tool (RP3, rp8-replan P1.2; regex mode, gjc port round
//! 2026-12-08). A search of workspace file contents, plain text grouped
//! per file. Contents flow through the seam only; the walker supplies
//! the candidates.
//!
//! The default is still a FIXED-STRING search, because the coding system
//! prompt (a const that must not change) tells the model "literal text
//! (not a regex)". `regex: true` turns on a regular-expression search,
//! ported from gjc's `search` tool (gjc `packages/coding-agent/src/tools/
//! search.ts`, MIT, Yeachan-Heo and Gajae Code Contributors) and its
//! native engine (gjc `crates/pi-natives/src/grep.rs`). The engine is the
//! `regex` crate: linear time, so a model-written pattern cannot hang the
//! run, and its compiled size is capped ([`REGEX_SIZE_LIMIT`]).
//!
//! Argument shapes. The native names are `pattern`, `path`, `regex`. The
//! tool also takes the shapes a model prompted for gjc or for upstream pi
//! sends, so either reaches the same search:
//! - gjc `search` (`search.ts:59-77`): `paths` (a list; entries may be
//!   globs), `i`, `skip`;
//! - pi `grep` (pi `packages/coding-agent/src/core/tools/grep.ts`):
//!   `path`, `glob`, `ignoreCase`, `literal`, `context`, `limit`.
//!
//! Precedence: `regex` wins over `literal`; with neither, the search is
//! literal. pi defaults to regex, so a pi-shaped call with a regex and no
//! flag is searched literally; when that finds nothing and the text is a
//! valid regex with metacharacters, the result says how to search it as
//! one.
//!
//! What is fixed relative to gjc:
//! - gjc trims the pattern (`search.ts:272`), so a search for text with
//!   meaningful leading or trailing spaces silently searches for other
//!   text. Here the pattern is used as given.
//! - gjc caps matches per file only AFTER its native search stopped at
//!   2,000 matches in all (`search.ts:84-97`, `:507-520`): its engine has
//!   a per-file cap (`max_count_per_file`, pi-natives `grep.rs:138-141`)
//!   that `search.ts` never passes, so one file with 2,000 matches early
//!   in the walk hides every later file, and the result does not say so.
//!   Here the per-file cap applies while searching, every file is
//!   counted, and the footer names how many files hit the cap.
//! - gjc's 20-file window is fixed (`DEFAULT_FILE_LIMIT`); here the
//!   window is as many files as fit the output budget and `limit`, with
//!   the same `skip` paging, and the footer always says where to resume.

use brain_engine_sdk::env::{EnvError, ExecutionEnv, ToolDef};
use globset::{Glob, GlobMatcher};
use regex::{Regex, RegexBuilder};
use serde_json::Value;

use super::walker;
use super::{MAX_ROWS, MAX_WALK, TOOL_OUTPUT_CAP, ToolError};

/// The longest matched line shown, in chars; a longer one is cut to a
/// window around the match, marked with `…`.
const LINE_SHOW_CHARS: usize = 240;
/// Room kept under the cap for the footer.
const FOOTER_RESERVE: usize = 400;
/// Matches kept per file when the search covers more than one file
/// (gjc `MULTI_FILE_PER_FILE_MATCHES`, `search.ts:88`).
pub const PER_FILE_MATCHES: usize = 20;
/// Matches kept when the search covers exactly one file (gjc
/// `SINGLE_FILE_MATCHES`, `search.ts:91`).
pub const SINGLE_FILE_MATCHES: usize = 200;
/// The most context lines on each side of a match (pi takes any number;
/// past this the output cap is the binding limit anyway).
pub const MAX_CONTEXT: usize = 10;
/// The compiled regex's size cap, in bytes. A pattern over it is refused
/// with the crate's own reason.
pub const REGEX_SIZE_LIMIT: usize = 1 << 20;

/// One parsed call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepArgs {
    pub pattern: String,
    pub regex: bool,
    pub ignore_case: bool,
    /// Root-relative scopes as the model gave them (empty: the root).
    pub paths: Vec<String>,
    /// pi's `glob`: with a `/`, matched against the path below the scope;
    /// without one, against the file name at any depth.
    pub glob: Option<String>,
    pub context: usize,
    pub limit: usize,
    pub skip: usize,
}

impl GrepArgs {
    /// A literal search of the whole root with the defaults.
    #[cfg(test)]
    pub fn literal(pattern: &str) -> Self {
        Self {
            pattern: pattern.to_string(),
            regex: false,
            ignore_case: false,
            paths: Vec::new(),
            glob: None,
            context: 0,
            limit: MAX_ROWS,
            skip: 0,
        }
    }
}

fn refused(m: impl Into<String>) -> ToolError {
    ToolError::Refused(m.into())
}

fn opt_bool(v: &Value, keys: &[&str]) -> Result<Option<bool>, ToolError> {
    for k in keys {
        match v.get(*k) {
            None | Some(Value::Null) => {}
            Some(Value::Bool(b)) => return Ok(Some(*b)),
            Some(_) => return Err(refused(format!("grep: {k} must be true or false"))),
        }
    }
    Ok(None)
}

fn opt_count(v: &Value, key: &str) -> Result<Option<usize>, ToolError> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(n) => n
            .as_u64()
            .or_else(|| {
                // A float with no fraction (`5.0`, as some providers send
                // numbers) is the integer; anything else is refused.
                n.as_f64()
                    .filter(|f| f.fract() == 0.0 && *f >= 0.0 && *f <= u32::MAX as f64)
                    .map(|f| f as u64)
            })
            .map(|n| Some(usize::try_from(n).unwrap_or(usize::MAX)))
            .ok_or_else(|| {
                refused(format!(
                    "grep: {key} must be a whole number of zero or more"
                ))
            }),
    }
}

/// Strip one layer of matching quotes a model sometimes puts around a
/// path (gjc `search-path-lists.test.ts`, "accepts quoted directory
/// paths").
fn unquote(s: &str) -> &str {
    let t = s.trim();
    for q in ['"', '\'', '`'] {
        if t.len() >= 2 && t.starts_with(q) && t.ends_with(q) {
            return &t[1..t.len() - 1];
        }
    }
    t
}

/// Parse a call's JSON arguments, in any of the three shapes.
pub fn parse_args(args: &str) -> Result<GrepArgs, ToolError> {
    let v: Value =
        serde_json::from_str(args).map_err(|_| refused("grep needs {\"pattern\": ...}"))?;
    if !v.is_object() {
        return Err(refused("grep needs {\"pattern\": ...}"));
    }
    let pattern = match v.get("pattern") {
        Some(Value::String(s)) => s.clone(),
        _ => return Err(refused("grep needs {\"pattern\": ...}")),
    };
    if pattern.is_empty() {
        return Err(refused("grep needs a pattern"));
    }
    // `regex` wins; else `literal: false` asks for a regex; else literal.
    let regex = if let Some(r) = opt_bool(&v, &["regex"])? {
        r
    } else {
        opt_bool(&v, &["literal"])?.is_some_and(|l| !l)
    };
    let ignore_case = opt_bool(&v, &["ignoreCase", "ignore_case", "i"])?.unwrap_or(false);
    let mut paths: Vec<String> = Vec::new();
    match v.get("path") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) => paths.push(unquote(s).to_string()),
        Some(_) => return Err(refused("grep: path must be a string")),
    }
    match v.get("paths") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) => paths.push(unquote(s).to_string()),
        Some(Value::Array(items)) => {
            for item in items {
                match item {
                    Value::String(s) => paths.push(unquote(s).to_string()),
                    _ => return Err(refused("grep: paths must be a list of strings")),
                }
            }
        }
        Some(_) => return Err(refused("grep: paths must be a list of strings")),
    }
    let mut seen = std::collections::BTreeSet::new();
    paths.retain(|p| !p.is_empty() && p != "." && seen.insert(p.clone()));
    let glob = match v.get("glob") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(Value::String(s)) => Some(unquote(s).to_string()),
        Some(_) => return Err(refused("grep: glob must be a string")),
    };
    let context = opt_count(&v, "context")?.unwrap_or(0).min(MAX_CONTEXT);
    let limit = opt_count(&v, "limit")?
        .unwrap_or(MAX_ROWS)
        .clamp(1, MAX_ROWS);
    let skip = opt_count(&v, "skip")?.unwrap_or(0);
    Ok(GrepArgs {
        pattern,
        regex,
        ignore_case,
        paths,
        glob,
        context,
        limit,
        skip,
    })
}

/// The compiled matcher.
enum Matcher {
    /// Case-sensitive literal text.
    Literal(String),
    /// A regex: a real one, or an escaped literal searched without case.
    Regex(Regex),
}

impl Matcher {
    fn build(args: &GrepArgs) -> Result<Self, ToolError> {
        if !args.regex && !args.ignore_case {
            return Ok(Self::Literal(args.pattern.clone()));
        }
        let source = if args.regex {
            args.pattern.clone()
        } else {
            regex::escape(&args.pattern)
        };
        RegexBuilder::new(&source)
            .case_insensitive(args.ignore_case)
            .multi_line(true)
            .size_limit(REGEX_SIZE_LIMIT)
            .build()
            .map(Self::Regex)
            .map_err(|e| {
                let mut m = format!("bad regex: {e}");
                if m.len() > 400 {
                    m.truncate(m.floor_char_boundary(400));
                }
                refused(m)
            })
    }

    /// Byte ranges of every match in `hay`.
    fn ranges(&self, hay: &str) -> Vec<(usize, usize)> {
        match self {
            Self::Literal(n) => hay
                .match_indices(n.as_str())
                .map(|(i, m)| (i, i + m.len()))
                .collect(),
            Self::Regex(r) => r
                .find_iter(hay)
                // An empty match (`^`, `x*`) still marks its line.
                .map(|m| (m.start(), m.end()))
                .collect(),
        }
    }

    fn first_in(&self, line: &str) -> Option<(usize, usize)> {
        match self {
            Self::Literal(n) => line.find(n.as_str()).map(|i| (i, i + n.len())),
            Self::Regex(r) => r.find(line).map(|m| (m.start(), m.end())),
        }
    }
}

/// Does the search cross line ends? A pattern holding a newline, or a
/// regex naming one (`\n`), is matched against the whole file; gjc turns
/// on its engine's multiline mode the same way (`search.ts:303-304`).
fn spans_lines(args: &GrepArgs) -> bool {
    args.pattern.contains('\n') || (args.regex && args.pattern.contains("\\n"))
}

/// One file's result.
struct FileHits {
    rel: String,
    /// 1-based line numbers of kept matches (at most the per-file cap).
    lines: Vec<usize>,
    /// Every match line in the file, kept or not.
    total: usize,
    /// The file's lines, kept only for files whose matches are shown.
    text: Option<Vec<String>>,
}

/// Show one line: whole if short, else a window around the match.
fn show_line(line: &str, hit: Option<(usize, usize)>) -> String {
    let chars = line.chars().count();
    if chars <= LINE_SHOW_CHARS {
        return line.to_string();
    }
    let start_char = hit
        .map(|(s, _)| line[..s].chars().count())
        .unwrap_or(0)
        .saturating_sub(LINE_SHOW_CHARS / 4);
    let from = start_char.min(chars - LINE_SHOW_CHARS);
    let mut s = String::new();
    if from > 0 {
        s.push('…');
    }
    s.extend(line.chars().skip(from).take(LINE_SHOW_CHARS));
    if from + LINE_SHOW_CHARS < chars {
        s.push('…');
    }
    s
}

/// A scope entry that is a glob (`src/**/*.rs`, gjc's `paths` accept
/// them): its base directory (the segments before the first one with a
/// glob character) and the glob for the rest.
fn split_glob_scope(entry: &str) -> (String, Option<String>) {
    let is_meta = |seg: &str| seg.contains(['*', '?', '[', '{']);
    let segs: Vec<&str> = entry.split('/').collect();
    segs.iter().position(|s| is_meta(s)).map_or_else(
        || (entry.to_string(), None),
        |i| (segs[..i].join("/"), Some(segs[i..].join("/"))),
    )
}

fn compile_glob(g: &str) -> Result<GlobMatcher, ToolError> {
    Glob::new(g)
        .map(|g| g.compile_matcher())
        .map_err(|e| refused(format!("bad glob: {e}")))
}

/// Does `rel` (root-relative) pass a scope's glob and the call's glob?
fn passes(
    rel: &str,
    base: &str,
    scope_glob: Option<&GlobMatcher>,
    glob: Option<(&GlobMatcher, bool)>,
) -> bool {
    let below = if base.is_empty() {
        rel
    } else {
        rel.strip_prefix(base)
            .map(|r| r.trim_start_matches('/'))
            .unwrap_or(rel)
    };
    let name = rel.rsplit('/').next().unwrap_or(rel);
    if let Some(m) = scope_glob
        && !m.is_match(below)
    {
        return false;
    }
    match glob {
        None => true,
        // With a `/` the glob is a path below the scope; without one, a
        // file name at any depth (pi's documented rule).
        Some((m, true)) => m.is_match(below),
        Some((m, false)) => m.is_match(name),
    }
}

/// A literal search of the root or one `path`, with an explicit walk
/// cap (the truncation pin's lever).
#[cfg(test)]
pub fn grep_capped(
    env: &ExecutionEnv,
    pattern: &str,
    path: Option<&str>,
    walk_cap: usize,
) -> Result<String, ToolError> {
    let mut args = GrepArgs::literal(pattern);
    if let Some(p) = path.filter(|p| !p.is_empty() && *p != ".") {
        args.paths.push(p.to_string());
    }
    grep_with(env, &args, walk_cap)
}

/// The search behind every shape of the call.
pub fn grep_with(
    env: &ExecutionEnv,
    args: &GrepArgs,
    walk_cap: usize,
) -> Result<String, ToolError> {
    if args.pattern.is_empty() {
        return Err(refused("grep needs a pattern"));
    }
    let matcher = Matcher::build(args)?;
    let multiline = spans_lines(args);
    let call_glob = args
        .glob
        .as_ref()
        .map(|g| compile_glob(g).map(|m| (m, g.contains('/'))))
        .transpose()?;

    // Resolve the scopes. Each is guarded; a missing one is named in the
    // footer, and when every scope is missing the call is refused.
    struct Scope {
        base: String,
        glob: Option<GlobMatcher>,
        shown: String,
    }
    let mut scopes: Vec<Scope> = Vec::new();
    let root = env.root.trim_end_matches('/');
    let entries: Vec<String> = if args.paths.is_empty() {
        vec![String::new()]
    } else {
        args.paths.clone()
    };
    for raw in &entries {
        if raw.is_empty() {
            scopes.push(Scope {
                base: String::new(),
                glob: None,
                shown: ".".into(),
            });
            continue;
        }
        let (base, g) = split_glob_scope(raw);
        if !base.is_empty() {
            walker::guard(env, &base)?;
        } else if raw.split('/').any(|s| s == "..") {
            return Err(ToolError::PathEscape(raw.clone()));
        }
        let rel = base
            .strip_prefix(root)
            .unwrap_or(&base)
            .trim_start_matches("./")
            .trim_matches('/')
            .to_string();
        scopes.push(Scope {
            base: rel,
            glob: g.map(|g| compile_glob(&g)).transpose()?,
            shown: walker::display(env, raw),
        });
    }

    let mut files: Vec<String> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut missing: Vec<String> = Vec::new();
    let mut walk_truncated = false;
    let mut single_file = scopes.len() == 1;
    for s in &scopes {
        let scope = (!s.base.is_empty()).then_some(s.base.as_str());
        let w = walker::walk_scope(env, scope, walk_cap);
        if !w.exists {
            missing.push(s.shown.clone());
            continue;
        }
        walk_truncated |= w.truncated;
        // A scope that walks to exactly itself is one file.
        let is_file = w.rows.len() == 1 && Some(w.rows[0].as_str()) == scope;
        single_file &= is_file && s.glob.is_none();
        for rel in w.rows {
            if passes(
                &rel,
                &s.base,
                s.glob.as_ref(),
                call_glob.as_ref().map(|(m, d)| (m, *d)),
            ) && seen.insert(rel.clone())
            {
                files.push(rel);
            }
        }
    }
    if scopes.len() == missing.len() {
        let hint = if missing.iter().any(|m| m.contains(',')) {
            "; pass each path as its own list entry"
        } else {
            ""
        };
        return Err(refused(format!(
            "no such path: {}{hint}",
            missing.join(", ")
        )));
    }
    let per_file_cap = if single_file {
        SINGLE_FILE_MATCHES
    } else {
        PER_FILE_MATCHES
    };

    // Search every file; keep line text only for files the window may
    // show (from `skip` on, until `limit` kept matches are collected).
    let mut hits: Vec<FileHits> = Vec::new();
    let mut collected_after_skip = 0usize;
    for rel in &files {
        // Directories and non-text files have no readable content; the
        // seam's refusal for them is skipped, not an error.
        let Ok(content) = env.fs.read(rel) else {
            continue;
        };
        let mut lines: Vec<usize> = Vec::new();
        let mut total = 0usize;
        if multiline {
            let starts: Vec<usize> = std::iter::once(0)
                .chain(content.match_indices('\n').map(|(i, _)| i + 1))
                .collect();
            let mut last = 0usize;
            for (s, _) in matcher.ranges(&content) {
                let line = starts.partition_point(|&p| p <= s);
                if line != last {
                    total += 1;
                    if lines.len() < per_file_cap {
                        lines.push(line);
                    }
                    last = line;
                }
            }
        } else {
            for (i, line) in content.lines().enumerate() {
                if matcher.first_in(line).is_some() {
                    total += 1;
                    if lines.len() < per_file_cap {
                        lines.push(i + 1);
                    }
                }
            }
        }
        if total == 0 {
            continue;
        }
        let index = hits.len();
        let keep_text = index >= args.skip && collected_after_skip < args.limit;
        if keep_text {
            collected_after_skip += lines.len();
        }
        hits.push(FileHits {
            rel: rel.clone(),
            lines,
            total,
            text: keep_text.then(|| content.lines().map(str::to_string).collect()),
        });
    }

    let where_ = if scopes.len() == 1 {
        scopes[0].shown.clone()
    } else {
        scopes
            .iter()
            .map(|s| s.shown.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut out = String::new();
    let mut footer: Vec<String> = Vec::new();
    let total_files = hits.len();
    let total_matches: usize = hits.iter().map(|h| h.total).sum();
    if total_files == 0 {
        let what = if args.regex {
            "the pattern"
        } else {
            "the text"
        };
        footer.push(format!("[no matches for {what} in {where_}]"));
        if !args.regex && looks_like_regex(&args.pattern) {
            footer.push(
                "[the text was searched literally; to search it as a regex, pass regex: true]"
                    .into(),
            );
        }
    } else if args.skip >= total_files {
        footer.push(format!(
            "[skip={} is past the last file: {total_files} files match]",
            args.skip
        ));
    } else {
        let budget = TOOL_OUTPUT_CAP - FOOTER_RESERVE;
        let mut shown = 0usize;
        let mut shown_files = 0usize;
        let mut next_skip: Option<usize> = None;
        'files: for (fi, h) in hits.iter().enumerate().skip(args.skip) {
            let Some(text) = &h.text else {
                next_skip = Some(fi);
                break;
            };
            let mut chunk = format!("{}\n", h.rel);
            let mut last_emitted = 0usize;
            let mut kept_here = 0usize;
            for &ln in &h.lines {
                if shown + kept_here >= args.limit {
                    break;
                }
                let lo = ln.saturating_sub(args.context).max(1).max(last_emitted + 1);
                let hi = (ln + args.context).min(text.len());
                if last_emitted > 0 && lo > last_emitted + 1 {
                    chunk.push_str("--\n");
                }
                for n in lo..=hi {
                    let line = &text[n - 1];
                    let sep = if n == ln || h.lines.binary_search(&n).is_ok() {
                        ':'
                    } else {
                        '-'
                    };
                    let hit = matcher.first_in(line);
                    chunk.push_str(&format!("{n}{sep} {}\n", show_line(line, hit)));
                }
                last_emitted = last_emitted.max(hi);
                kept_here += 1;
            }
            if out.len() + chunk.len() > budget {
                if out.is_empty() {
                    // One file alone is over the budget: cut it on a line.
                    let mut end = budget.min(chunk.len());
                    while !chunk.is_char_boundary(end) {
                        end -= 1;
                    }
                    let cut = chunk[..end].rfind('\n').map(|i| i + 1).unwrap_or(end);
                    out.push_str(&chunk[..cut]);
                    shown_files += 1;
                    footer.push(format!(
                        "[{} cut at the output cap; read it with offset to see more]",
                        h.rel
                    ));
                    next_skip = (fi + 1 < total_files).then_some(fi + 1);
                } else {
                    next_skip = Some(fi);
                }
                break 'files;
            }
            out.push_str(&chunk);
            shown += kept_here;
            shown_files += 1;
            if shown >= args.limit {
                next_skip = (fi + 1 < total_files).then_some(fi + 1);
                break;
            }
        }
        let capped = hits.iter().filter(|h| h.total > h.lines.len()).count();
        let first = args.skip + 1;
        let last = args.skip + shown_files;
        if args.skip == 0 && next_skip.is_none() {
            footer.push(format!("[{total_matches} matches in {total_files} files]"));
        } else {
            footer.push(format!(
                "[{total_matches} matches in {total_files} files; showing files {first}-{last}]"
            ));
        }
        if capped > 0 {
            footer.push(format!(
                "[{capped} file(s) have more than {per_file_cap} matches; only the first {per_file_cap} of each are shown; give one file as path to see up to {SINGLE_FILE_MATCHES}]"
            ));
        }
        if let Some(n) = next_skip {
            footer.push(format!("[more files match; continue with skip={n}]"));
        }
    }
    if !missing.is_empty() && missing.len() < scopes.len() {
        footer.push(format!("[skipped missing paths: {}]", missing.join(", ")));
    }
    if walk_truncated {
        footer.push(format!(
            "[the search covered only the first {walk_cap} files; give a narrower path]"
        ));
    }
    for f in footer {
        out.push_str(&f);
        out.push('\n');
    }
    // The footer reserve holds by construction for the fixed lines; the
    // two lists in it are the model's own paths, so bound them too.
    if out.len() > TOOL_OUTPUT_CAP {
        let mut end = TOOL_OUTPUT_CAP - 1;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
        out.push('\n');
    }
    Ok(out)
}

/// Text that holds a regex metacharacter and compiles as a regex: the
/// shape of a pi-prompted call whose author meant a regex.
fn looks_like_regex(pattern: &str) -> bool {
    pattern.contains([
        '\\', '.', '*', '+', '?', '(', ')', '[', ']', '{', '}', '|', '^', '$',
    ]) && Regex::new(pattern).is_ok()
}

pub(crate) fn tool_def() -> ToolDef {
    ToolDef::new(
        "grep",
        "Search workspace file contents. By default `pattern` is literal text \
         (not a regex); pass `regex: true` to search with a regular expression. \
         Results are grouped per file as `line: text`. Give `path` (a directory \
         or a file) or `paths` (a list) to search only there, and `glob` to keep \
         only some files (e.g. `*.rs`). The footer says when results were cut \
         and the `skip` value that shows the next files.",
        r#"{"type":"object","required":["pattern"],"properties":{"pattern":{"type":"string","description":"text to find; a regular expression when regex is true"},"regex":{"type":"boolean","description":"treat pattern as a regular expression (default false: literal text)"},"ignoreCase":{"type":"boolean","description":"match without regard to case (default false)"},"path":{"type":"string","description":"optional workspace-relative directory or file to search in"},"paths":{"type":"array","items":{"type":"string"},"description":"optional list of directories, files or globs to search in"},"glob":{"type":"string","description":"keep only files matching this glob, e.g. *.rs or src/**/*.ts"},"context":{"type":"integer","minimum":0,"maximum":10,"description":"lines to show before and after each match (default 0)"},"limit":{"type":"integer","minimum":1,"maximum":500,"description":"most matches to show (default 500)"},"skip":{"type":"integer","minimum":0,"description":"matching files to skip, to see the next page"}}}"#,
        move |env, args| {
            let parsed = parse_args(args).map_err(|e| EnvError::Denied(e.refusal_text()))?;
            grep_with(env, &parsed, MAX_WALK).map_err(|e| EnvError::Denied(e.refusal_text()))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::super::tests::{TempSeam, TempTree};
    use super::*;
    use crate::tools::ToolRegistry;
    use std::sync::Arc;

    fn env(tree: &TempTree) -> ExecutionEnv {
        ExecutionEnv {
            fs: Arc::new(TempSeam::new(tree.root.clone())),
            read_only: true,
            allow_process: false,
            root: tree.root.to_string_lossy().into_owned(),
            allowed_commands: Vec::new(),
        }
    }

    fn grep(env: &ExecutionEnv, args: &str) -> String {
        ToolRegistry::tier0()
            .dispatch(env, "grep", args)
            .unwrap_or_else(|e| panic!("grep {args}: {}", e.refusal_text()))
    }

    fn refusal(env: &ExecutionEnv, args: &str) -> String {
        ToolRegistry::tier0()
            .dispatch(env, "grep", args)
            .expect_err("refused")
            .refusal_text()
    }

    /// The gjc `search-path-lists.test.ts` tree: four top dirs, the
    /// needle in each.
    fn path_lists_tree() -> TempTree {
        let t = TempTree::new("grep-paths");
        t.write("apps/grep.txt", "needle apps\n");
        t.write("packages/grep.txt", "needle packages\n");
        t.write("phases/grep.txt", "needle phases\n");
        t.write("other/grep.txt", "needle other\n");
        t
    }

    /// gjc `search-path-lists.test.ts` "search accepts explicit path
    /// arrays": three of the four dirs, the fourth excluded.
    #[test]
    fn ported_gjc_paths_array_scopes_the_search() {
        let t = path_lists_tree();
        let e = env(&t);
        let out = grep(
            &e,
            r#"{"pattern":"needle","paths":["apps","packages","phases"]}"#,
        );
        for d in ["apps/grep.txt", "packages/grep.txt", "phases/grep.txt"] {
            assert!(out.contains(d), "{d}: {out}");
        }
        assert!(!out.contains("other"), "{out}");
        assert!(out.ends_with("[3 matches in 3 files]\n"), "{out}");
    }

    /// gjc "search defaults to the working directory when paths is
    /// omitted".
    #[test]
    fn ported_gjc_no_paths_searches_the_root() {
        let t = path_lists_tree();
        let out = grep(&env(&t), r#"{"pattern":"needle"}"#);
        assert!(out.ends_with("[4 matches in 4 files]\n"), "{out}");
    }

    /// gjc "keeps a single path that contains spaces" and "accepts
    /// quoted directory paths".
    #[test]
    fn ported_gjc_spaced_and_quoted_paths() {
        let t = path_lists_tree();
        t.write("folder with spaces/note.txt", "needle spaced\n");
        let e = env(&t);
        let out = grep(&e, r#"{"pattern":"needle","path":"folder with spaces"}"#);
        assert!(
            out.contains("folder with spaces/note.txt\n1: needle spaced\n"),
            "{out}"
        );
        assert!(out.ends_with("[1 matches in 1 files]\n"), "{out}");
        let out = grep(&e, r#"{"pattern":"needle","paths":["\"packages\""]}"#);
        assert!(out.contains("packages/grep.txt"), "{out}");
        assert!(!out.contains("other"), "{out}");
    }

    /// gjc "formats absolute in-cwd paths relative to cwd": the root
    /// never appears in the output.
    #[test]
    fn ported_gjc_absolute_paths_show_relative() {
        let t = path_lists_tree();
        let root = t.root.to_string_lossy().into_owned();
        let out = grep(
            &env(&t),
            &format!(r#"{{"pattern":"needle","path":"{root}/apps"}}"#),
        );
        assert!(out.contains("apps/grep.txt\n1: needle apps\n"), "{out}");
        assert!(!out.contains(&root), "{out}");
    }

    /// gjc `multi-search-path.test.ts`: two separate trees, both found.
    #[test]
    fn ported_gjc_multi_path_finds_both_trees() {
        let t = TempTree::new("grep-multi");
        t.write("a/x.txt", "shared-needle alpha\n");
        t.write("b/y.txt", "shared-needle beta\n");
        let out = grep(&env(&t), r#"{"pattern":"shared-needle","paths":["a","b"]}"#);
        assert!(
            out.contains("shared-needle alpha") && out.contains("shared-needle beta"),
            "{out}"
        );
        assert!(out.ends_with("[2 matches in 2 files]\n"), "{out}");
    }

    /// Regex mode, and the three ways to ask for it: native `regex`,
    /// pi's `literal: false`; `regex` wins when both are given.
    #[test]
    fn pinned_regex_mode_and_its_flags() {
        let t = TempTree::new("grep-regex");
        t.write("src/a.rs", "fn alpha() {}\nfn beta() {}\nlet gamma = 1;\n");
        let e = env(&t);
        let out = grep(&e, r#"{"pattern":"^fn \\w+\\(\\)","regex":true}"#);
        assert!(out.contains("1: fn alpha() {}\n2: fn beta() {}\n"), "{out}");
        assert!(!out.contains("gamma"), "{out}");
        let pi = grep(&e, r#"{"pattern":"^fn \\w+\\(\\)","literal":false}"#);
        assert_eq!(pi, out, "pi's literal:false is regex mode");
        let both = grep(&e, r#"{"pattern":"^fn","regex":false,"literal":false}"#);
        assert!(
            both.contains("no matches for the text"),
            "regex wins: {both}"
        );
    }

    /// Case-insensitive search, in both modes, under all three spellings.
    #[test]
    fn pinned_ignore_case_spellings() {
        let t = TempTree::new("grep-case");
        t.write("a.txt", "Needle\nneedle\nNEEDLE.x\n");
        let e = env(&t);
        for flag in ["ignoreCase", "i", "ignore_case"] {
            let out = grep(&e, &format!(r#"{{"pattern":"needle","{flag}":true}}"#));
            assert!(out.ends_with("[3 matches in 1 files]\n"), "{flag}: {out}");
        }
        // Literal + case-insensitive escapes the text: `.` is a dot.
        let out = grep(&e, r#"{"pattern":"needle.x","i":true}"#);
        assert!(out.ends_with("[1 matches in 1 files]\n"), "{out}");
        let out = grep(&e, r#"{"pattern":"NEEDLE"}"#);
        assert!(
            out.ends_with("[1 matches in 1 files]\n"),
            "case-sensitive by default: {out}"
        );
    }

    /// A pi-shaped call sends a regex with no flag; it is searched
    /// literally (the native default the system prompt states), and a
    /// miss says how to search it as a regex.
    #[test]
    fn pinned_literal_miss_on_a_regex_says_how() {
        let t = TempTree::new("grep-hint");
        t.write("a.rs", "fn alpha() {}\n");
        let out = grep(&env(&t), r#"{"pattern":"fn \\w+"}"#);
        assert!(out.contains("[no matches for the text in .]"), "{out}");
        assert!(out.contains("pass regex: true"), "{out}");
        let out = grep(&env(&t), r#"{"pattern":"plain words"}"#);
        assert!(
            !out.contains("regex: true"),
            "no hint for plain text: {out}"
        );
    }

    /// A bad regex is refused with the engine's reason, on one line.
    #[test]
    fn pinned_bad_regex_is_refused_with_its_reason() {
        let t = TempTree::new("grep-bad");
        t.write("a.txt", "x\n");
        let text = refusal(&env(&t), r#"{"pattern":"fn (","regex":true}"#);
        assert!(text.starts_with("bad regex:"), "{text}");
        assert!(!text.contains('\n'), "{text}");
    }

    /// FIX vs gjc `search.ts:272`: the pattern is not trimmed, so a
    /// search for indented text finds only indented text.
    #[test]
    fn pinned_fix_pattern_is_not_trimmed() {
        let t = TempTree::new("grep-trim");
        t.write("a.py", "def f():\n    return 1\nreturn 2\n");
        let out = grep(&env(&t), r#"{"pattern":"    return"}"#);
        assert!(out.contains("2:     return 1\n"), "{out}");
        assert!(!out.contains("return 2"), "{out}");
        assert!(out.ends_with("[1 matches in 1 files]\n"), "{out}");
    }

    /// FIX vs gjc `search.ts:84-97` + `:507-520`: one hot file cannot
    /// starve later files. gjc stops its engine at 2,000 matches in all
    /// and caps per file only after, so a 3,000-match file first in the
    /// walk hides `z.txt`. Here every file is searched, the hot file is
    /// cut to the per-file cap, and the footer says so.
    #[test]
    fn pinned_fix_hot_file_does_not_starve_the_rest() {
        let t = TempTree::new("grep-hot");
        t.write("a_hot.txt", &"needle\n".repeat(3000));
        t.write("z.txt", "needle last\n");
        let out = grep(&env(&t), r#"{"pattern":"needle"}"#);
        assert!(out.contains("z.txt\n1: needle last\n"), "{out}");
        assert!(
            out.contains(&format!("{PER_FILE_MATCHES}: needle\n")),
            "{out}"
        );
        assert!(
            !out.contains(&format!("{}: needle\n", PER_FILE_MATCHES + 1)),
            "{out}"
        );
        assert!(out.contains("[3001 matches in 2 files]"), "{out}");
        assert!(out.contains("1 file(s) have more than 20 matches"), "{out}");
        // One file as the scope: the single-file cap.
        let out = grep(&env(&t), r#"{"pattern":"needle","path":"a_hot.txt"}"#);
        assert!(
            out.contains(&format!("{SINGLE_FILE_MATCHES}: needle\n")),
            "{out}"
        );
    }

    /// `skip` pages through matching files in a stable (sorted) order,
    /// and `limit` bounds the matches shown; the footer says where to
    /// resume (gjc's pagination, `search.ts:522-547`).
    #[test]
    fn pinned_skip_and_limit_page_in_a_stable_order() {
        let t = TempTree::new("grep-page");
        for i in (0..30).rev() {
            t.write(&format!("d/f{i:02}.txt"), "needle\n");
        }
        let e = env(&t);
        let first = grep(&e, r#"{"pattern":"needle","limit":5}"#);
        assert!(first.starts_with("d/f00.txt\n"), "sorted: {first}");
        assert!(
            first.contains("d/f04.txt") && !first.contains("d/f05.txt"),
            "{first}"
        );
        assert!(
            first.contains("[30 matches in 30 files; showing files 1-5]"),
            "{first}"
        );
        assert!(first.contains("continue with skip=5"), "{first}");
        let next = grep(&e, r#"{"pattern":"needle","limit":5,"skip":5}"#);
        assert!(next.starts_with("d/f05.txt\n"), "{next}");
        assert!(next.contains("showing files 6-10"), "{next}");
        let past = grep(&e, r#"{"pattern":"needle","skip":99}"#);
        assert!(
            past.contains("skip=99 is past the last file: 30 files match"),
            "{past}"
        );
    }

    /// pi's `context`: lines around each match, `-` for context and `:`
    /// for matches, `--` between separate groups.
    #[test]
    fn pinned_context_lines() {
        let t = TempTree::new("grep-ctx");
        let body: String = (1..=12).map(|i| format!("line {i}\n")).collect();
        t.write(
            "a.txt",
            &body
                .replace("line 3\n", "hit 3\n")
                .replace("line 10\n", "hit 10\n"),
        );
        let out = grep(&env(&t), r#"{"pattern":"hit","context":1}"#);
        assert!(
            out.starts_with(
                "a.txt\n2- line 2\n3: hit 3\n4- line 4\n--\n9- line 9\n10: hit 10\n11- line 11\n"
            ),
            "{out}"
        );
    }

    /// pi's `glob`: without `/` it matches file names at any depth; with
    /// one it matches the path below the scope. gjc's `paths` entries
    /// may be globs too.
    #[test]
    fn pinned_glob_filters() {
        let t = TempTree::new("grep-glob");
        t.write("src/a.rs", "needle\n");
        t.write("src/deep/b.rs", "needle\n");
        t.write("src/c.ts", "needle\n");
        let e = env(&t);
        let out = grep(&e, r#"{"pattern":"needle","glob":"*.rs"}"#);
        assert!(
            out.contains("src/a.rs") && out.contains("src/deep/b.rs"),
            "{out}"
        );
        assert!(!out.contains("c.ts"), "{out}");
        let out = grep(
            &e,
            r#"{"pattern":"needle","path":"src","glob":"deep/*.rs"}"#,
        );
        assert!(
            out.contains("src/deep/b.rs") && !out.contains("src/a.rs"),
            "{out}"
        );
        let out = grep(&e, r#"{"pattern":"needle","paths":["src/**/*.ts"]}"#);
        assert!(out.contains("src/c.ts") && !out.contains(".rs"), "{out}");
    }

    /// A pattern that spans lines is matched against the whole file and
    /// reported at the line where the match starts.
    #[test]
    fn pinned_multiline_pattern() {
        let t = TempTree::new("grep-multiline");
        t.write("a.rs", "fn a()\n{\n}\nfn b() {}\n");
        let out = grep(&env(&t), r#"{"pattern":"fn \\w\\(\\)\\n\\{","regex":true}"#);
        assert!(out.contains("1: fn a()\n"), "{out}");
        assert!(out.ends_with("[1 matches in 1 files]\n"), "{out}");
    }

    /// A long line shows a window around the match, not its first 240
    /// characters.
    #[test]
    fn pinned_long_line_shows_the_match() {
        let t = TempTree::new("grep-long");
        t.write(
            "min.js",
            &format!("{}NEEDLE{}\n", "a".repeat(2000), "b".repeat(2000)),
        );
        let out = grep(&env(&t), r#"{"pattern":"NEEDLE"}"#);
        let row = out.lines().nth(1).expect("row");
        assert!(row.contains("NEEDLE"), "{row}");
        assert!(row.starts_with("1: …") && row.ends_with('…'), "{row}");
    }

    /// Missing paths: some missing are named and skipped; all missing is
    /// refused, with the list-entry hint for a comma-joined list (gjc
    /// `search.ts:104-124`, the `["a,b"]` mistake).
    #[test]
    fn pinned_missing_paths() {
        let t = path_lists_tree();
        let e = env(&t);
        let out = grep(&e, r#"{"pattern":"needle","paths":["apps","nope"]}"#);
        assert!(out.contains("apps/grep.txt"), "{out}");
        assert!(out.contains("[skipped missing paths: nope]"), "{out}");
        let text = refusal(&e, r#"{"pattern":"needle","paths":["apps,packages"]}"#);
        assert_eq!(
            text,
            "no such path: apps,packages; pass each path as its own list entry"
        );
    }

    /// Escapes are refused in every scope shape.
    #[test]
    fn pinned_scope_escapes_are_refused() {
        let t = path_lists_tree();
        let e = env(&t);
        for args in [
            r#"{"pattern":"x","path":"../x"}"#,
            r#"{"pattern":"x","paths":["apps","../x"]}"#,
            r#"{"pattern":"x","paths":["../**/*.rs"]}"#,
        ] {
            let err = ToolRegistry::tier0()
                .dispatch(&e, "grep", args)
                .expect_err(args);
            assert!(matches!(err, ToolError::Refused(_)), "{args}: {err:?}");
        }
    }

    /// Bad argument types are refused with a reason, never ignored.
    #[test]
    fn pinned_bad_argument_types() {
        let t = path_lists_tree();
        let e = env(&t);
        assert_eq!(
            refusal(&e, r#"{"pattern":"x","regex":"yes"}"#),
            "grep: regex must be true or false"
        );
        assert_eq!(
            refusal(&e, r#"{"pattern":"x","paths":[1]}"#),
            "grep: paths must be a list of strings"
        );
        assert_eq!(
            refusal(&e, r#"{"pattern":"x","skip":-1}"#),
            "grep: skip must be a whole number of zero or more"
        );
        assert_eq!(
            refusal(&e, r#"{"pattern":7}"#),
            "grep needs {\"pattern\": ...}"
        );
        // A provider that sends 5.0 for 5 is accepted.
        let out = grep(&e, r#"{"pattern":"needle","limit":2.0}"#);
        assert!(out.contains("showing files 1-2"), "{out}");
    }
}
