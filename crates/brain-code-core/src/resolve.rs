//! Cross-file resolution (graph S5 step 1): PURE — no SQL, no I/O. A
//! reference the same-file alignment could not bind resolves to exactly
//! one VISIBLE candidate: a symbol of the same name defined in a file an
//! explicit import reaches. Ambiguous stays unresolved — a wrong call
//! edge is worse than a missing one (the `None`-on-ambiguity law,
//! extended across files). Globs and re-exports contribute NOTHING: a
//! `use x::*` names no symbol.
//!
//! The ceiling, stated: Rust method calls (`x.foo()`) stay unresolved
//! without type information — only free names resolve. A trait-method
//! call through a generic parameter is unresolved BY RULE, pinned in the
//! tests that document the ceiling.

use crate::parse::RefDraft;

/// One import MAPPED to its target file (the ingest maps the raw import
/// path to a repo file before calling this; the pure layer sees only
/// resolved paths).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappedImport {
    /// The target file's repo-relative path (resolved).
    pub path: String,
    /// The names the import brings in explicitly (empty for a glob).
    pub names: Vec<String>,
    /// `use x::*` / `import * as x` — contributes no targets.
    pub is_glob: bool,
}

/// One resolved cross-file call edge: the reference (by its index in the
/// parsed file's `refs`) binds to the visible symbol `dst_symbol_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeDraft {
    pub ref_index: usize,
    pub name: String,
    pub start_line: usize,
    pub dst_path: String,
    /// The destination symbol's id IN THE CALLER'S ID SPACE (the ingest
    /// passes its own mapping; the pure layer never touches SQL).
    pub dst_symbol_id: i64,
}

/// The visible-symbol lookup: (path, name) → every symbol id by that
/// name in that file. Total over its inputs; the caller builds it from
/// the repo's symbol table.
pub fn resolve_cross_file(
    refs: &[RefDraft],
    imports: &[MappedImport],
    mut visible: impl FnMut(&str, &str) -> Vec<i64>,
) -> Vec<EdgeDraft> {
    let mut out = Vec::new();
    for (index, reference) in refs.iter().enumerate() {
        // Same-file alignment is RP3's law and happened at parse: an
        // ALIGNED reference is not a cross-file candidate (the stated
        // self-file rule: same-file calls stay occurrences, never edges).
        if reference.symbol_index.is_some() {
            continue;
        }
        // The candidate set: every visible symbol named `reference.name`
        // reachable through a NON-GLOB explicit import whose name list
        // carries the name (an explicit `use a::B` / `import {B} from
        // "./a"`). Deduplicate by symbol id: the same symbol imported
        // twice is ONE candidate.
        let mut candidates: Vec<i64> = Vec::new();
        let mut candidate_path: Option<String> = None;
        for import in imports {
            if import.is_glob {
                continue;
            }
            if !import.names.iter().any(|n| n == &reference.name) {
                continue;
            }
            for symbol_id in visible(&import.path, &reference.name) {
                if !candidates.contains(&symbol_id) {
                    candidates.push(symbol_id);
                    candidate_path = Some(import.path.clone());
                }
            }
        }
        // Exactly one candidate resolves; zero or many stay unresolved
        // (never a guess).
        if candidates.len() == 1 {
            out.push(EdgeDraft {
                ref_index: index,
                name: reference.name.clone(),
                start_line: reference.start_line,
                dst_path: candidate_path.unwrap_or_default(),
                dst_symbol_id: candidates[0],
            });
        }
    }
    out
}
