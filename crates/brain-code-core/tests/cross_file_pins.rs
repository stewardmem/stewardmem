//! graph S5's pure-layer pins: the cross-file resolver over the parse's
//! imports. The SQL-side pins (callers_of exact on the three-file
//! fixture, the stable hashes, the run-count extension) live beside the
//! ingest harness in `src/ingest.rs`'s tests — the fixtures are
//! `#[cfg(test)]`-private by the crate's own convention.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use brain_code_core::inventory::FileLang;
use brain_code_core::parse::{ImportDraft, RefDraft, parse};
use brain_code_core::resolve::{MappedImport, resolve_cross_file};

fn rust_refs(src: &str) -> Vec<RefDraft> {
    parse(FileLang::Rust, src).expect("parses").refs
}

/// A unique cross-file reference resolves: one imported file carrying
/// one symbol of that name — exactly one candidate.
#[test]
fn a_unique_visible_reference_resolves_to_its_symbol() {
    let refs = rust_refs("pub fn caller() {\n    helper();\n}\n");
    let helper_ref = refs
        .iter()
        .enumerate()
        .find(|(_, r)| r.name == "helper")
        .expect("helper is referenced");
    assert!(
        helper_ref.1.symbol_index.is_none(),
        "same-file alignment misses"
    );
    let imports = vec![MappedImport {
        path: "src/helper.rs".into(),
        names: vec!["helper".into()],
        is_glob: false,
    }];
    let edges = resolve_cross_file(&refs, &imports, |path, name| {
        if path == "src/helper.rs" && name == "helper" {
            vec![42]
        } else {
            vec![]
        }
    });
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].dst_symbol_id, 42);
    assert_eq!(edges[0].dst_path, "src/helper.rs");
    assert_eq!(edges[0].ref_index, helper_ref.0);
}

/// An ambiguous name — the imported file carries TWO symbols of that
/// name — stays unresolved (never a guess; the None-on-ambiguity law
/// extended across files).
#[test]
fn an_ambiguous_reference_resolves_to_nothing() {
    let refs = rust_refs("pub fn caller() {\n    helper();\n}\n");
    let imports = vec![MappedImport {
        path: "src/helper.rs".into(),
        names: vec!["helper".into()],
        is_glob: false,
    }];
    let edges = resolve_cross_file(&refs, &imports, |path, name| {
        if path == "src/helper.rs" && name == "helper" {
            vec![7, 8]
        } else {
            vec![]
        }
    });
    assert!(edges.is_empty(), "two candidates resolve to nothing");
}

/// A glob import names nothing: `use a::*` brings no candidates even
/// when the target file carries the symbol.
#[test]
fn a_glob_import_resolves_nothing() {
    let refs = rust_refs("pub fn caller() {\n    helper();\n}\n");
    let imports = vec![MappedImport {
        path: "src/helper.rs".into(),
        names: Vec::new(),
        is_glob: true,
    }];
    let edges = resolve_cross_file(&refs, &imports, |_, _| vec![42]);
    assert!(edges.is_empty(), "a glob contributes no candidates");
}

/// The stated self-file rule: an ALIGNED reference (same-file
/// alignment, RP3's law) never becomes a cross-file edge — same-file
/// calls stay occurrences.
#[test]
fn a_same_file_aligned_reference_never_becomes_an_edge() {
    let refs = rust_refs("pub fn helper() {}\n\npub fn caller() {\n    helper();\n}\n");
    let helper_ref = refs.iter().find(|r| r.name == "helper").expect("the ref");
    assert!(helper_ref.symbol_index.is_some(), "aligned same-file");
    let imports = vec![MappedImport {
        path: "src/other.rs".into(),
        names: vec!["helper".into()],
        is_glob: false,
    }];
    let edges = resolve_cross_file(&refs, &imports, |_, _| vec![42]);
    assert!(
        edges.is_empty(),
        "aligned refs are not cross-file candidates"
    );
}

/// THE CEILING, documented by rule: a trait-method call through a
/// generic parameter (`x.method()` where `x: T`) is an unaligned
/// field/property ref with no import candidates — unresolved, stated,
/// never guessed.
#[test]
fn a_trait_method_call_through_a_generic_parameter_stays_unresolved() {
    let src =
        "trait Speak { fn speak(&self); }\n\nfn announce<T: Speak>(x: &T) {\n    x.speak();\n}\n";
    let parsed = parse(FileLang::Rust, src).expect("parses");
    let speak_ref = parsed
        .refs
        .iter()
        .enumerate()
        .find(|(_, r)| r.name == "speak")
        .expect("speak is referenced");
    assert!(
        speak_ref.1.symbol_index.is_none(),
        "a method call through T does not same-file-align to the trait's declaration"
    );
    // With NO candidate the method call stays unresolved — and note the
    // honest asymmetry the ceiling allows: a FREE symbol named `speak`
    // would resolve (it is a plain name); what never happens is the
    // method call binding to the trait's own method declaration through
    // the generic parameter. That is the ceiling, stated.
    let edges = resolve_cross_file(&parsed.refs, &[], |_, _| Vec::new());
    assert!(
        edges.is_empty(),
        "no visibility, no resolution — the ceiling stands"
    );
}

/// The parse extracts Rust imports' three shapes: a simple path names
/// its last segment, a scoped list names its members, a glob is flagged
/// and nameless.
#[test]
fn the_parse_extracts_the_three_rust_import_shapes() {
    let src = "use crate::helper::helper_fn;\nuse crate::helpers::{alpha, beta};\nuse crate::helpers::*;\n\npub fn main() {}\n";
    let parsed = parse(FileLang::Rust, src).expect("parses");
    assert_eq!(parsed.imports.len(), 3);
    let simple = &parsed.imports[0];
    assert_eq!(simple.path, "crate::helper::helper_fn");
    assert_eq!(simple.names, vec!["helper_fn".to_string()]);
    assert!(!simple.is_glob);
    let scoped = &parsed.imports[1];
    assert_eq!(scoped.path, "crate::helpers");
    assert_eq!(scoped.names, vec!["alpha".to_string(), "beta".to_string()]);
    let glob = &parsed.imports[2];
    assert!(glob.is_glob);
    assert!(glob.names.is_empty());
}

/// The TS shapes: a named import list, a default import, a namespace
/// glob flagged.
#[test]
fn the_parse_extracts_the_ts_import_shapes() {
    let src = "import { alpha, beta } from \"./helpers\";\nimport boot from \"./boot\";\nimport * as all from \"./all\";\n\nexport const x = 1;\n";
    let parsed = parse(FileLang::TypeScript, src).expect("parses");
    assert_eq!(parsed.imports.len(), 3);
    assert_eq!(
        parsed.imports[0].names,
        vec!["alpha".to_string(), "beta".to_string()]
    );
    assert_eq!(parsed.imports[0].path, "./helpers");
    assert_eq!(parsed.imports[1].names, vec!["boot".to_string()]);
    assert!(parsed.imports[2].is_glob);
}

/// The same source resolves to the same edges twice — determinism.
#[test]
fn the_same_source_resolves_identically_twice() {
    let refs = rust_refs("pub fn caller() {\n    helper();\n    helper();\n}\n");
    let imports = vec![ImportDraft {
        path: "crate::helper::helper_fn".into(),
        names: vec!["helper".into()],
        is_glob: false,
        start_line: 1,
    }];
    let mapped = vec![MappedImport {
        path: "src/helper.rs".into(),
        names: vec!["helper".into()],
        is_glob: false,
    }];
    let a = resolve_cross_file(&refs, &mapped, |_, _| vec![42]);
    let b = resolve_cross_file(&refs, &mapped, |_, _| vec![42]);
    // The IMPORTS draft rides along only to prove the mapped form is
    // what the resolver consumed (the raw draft is the ingest's input,
    // not the resolver's).
    let _ = imports;
    let cleaned: Vec<_> = a
        .iter()
        .map(|e| (e.name.clone(), e.dst_symbol_id))
        .collect();
    let b_cleaned: Vec<_> = b
        .iter()
        .map(|e| (e.name.clone(), e.dst_symbol_id))
        .collect();
    assert_eq!(
        cleaned, b_cleaned,
        "the same refs and visibility, the same edges"
    );
    assert_eq!(cleaned.len(), 2, "both call sites resolve");
}
