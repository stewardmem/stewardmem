//! Edge gates at write time — the deterministic rules every relationship
//! write passes before it lands (post-graph-rag, arXiv 2608.24921, §4.3
//! Table 2: over-long name, self-loop, vague predicate; the corpus's own
//! census adds the charset and stopword rules).
//!
//! Live graph facts that motivate the seven rules (the 2026-11-28 census): a
//! 20,756-character entity name, 356 names over 200 characters, 106 of them
//! holding a newline, the word `and` as the third most-linked node (247
//! edges), 661 relation types carrying code punctuation, and 926 self-loop
//! edges. Every one of those edges weighs 1.0 in Personalized PageRank.
//!
//! [`gate_edge`] is a PURE arbiter — no I/O, no SQL, no transport-layer
//! types, no kernel-side graph types — in the `page_decayed` idiom: the
//! caller passes
//! the (predicate, from-name, to-name) triple it is about to write and the
//! verdict decides the row's fate. Rust decides, never SQL. The fixed rule
//! order is the plan §4 S1 table's order; a rejected edge reports the FIRST
//! rule that fired.
//!
//! Enforcement contract (the write sites share this module so they cannot
//! drift): a rejection DROPS the edge — it is not an ingest error — and the
//! caller writes one audit row whose detail is
//! [`EdgeRejectReason::audit_detail`], a code constant. Audit rows never
//! carry edge text: 20,756-character names exist in this store, so the
//! reason travels as a constant and the anchored chunk id re-derives the
//! names. An audit-write failure IS an error path and denies loudly
//! (rollback) — repo law.

/// Why an edge was refused. Closed: seven reasons, the plan §4 S1 table's,
/// and no others. Rules the paper has that this corpus does not need yet
/// (pronominal names, conjunctive names, bare quantities) stay out until a
/// census shows they matter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeRejectReason {
    /// Both sides name the same entity.
    SelfLoop,
    /// Either endpoint name exceeds [`MAX_NAME_CHARS`] characters.
    NameTooLong,
    /// Either endpoint name contains a line break.
    NameHasNewline,
    /// Either endpoint name is, whole-name, a function word in [`STOPWORDS`].
    NameIsStopword,
    /// The predicate carries anything outside letters, digits, `_`, `-`
    /// (or is empty).
    PredicateMalformed,
    /// The predicate is a closed-list vague relation in [`VAGUE_PREDICATES`].
    PredicateVague,
    /// Either endpoint name has no letter at all.
    NameNoLetter,
}

impl EdgeRejectReason {
    /// The audit constant for the reason — grep-able, countable per rule.
    pub fn code(self) -> &'static str {
        match self {
            Self::SelfLoop => "self_loop",
            Self::NameTooLong => "name_too_long",
            Self::NameHasNewline => "name_has_newline",
            Self::NameIsStopword => "name_is_stopword",
            Self::PredicateMalformed => "predicate_malformed",
            Self::PredicateVague => "predicate_vague",
            Self::NameNoLetter => "name_no_letter",
        }
    }

    /// The full audit detail string for one rejection: a constant prefix on
    /// a constant code. Never edge text — identifiers-only law.
    pub fn audit_detail(self) -> String {
        format!("gate_rejected:{}", self.code())
    }
}

/// The gate's verdict for one would-be edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeVerdict {
    /// The edge may be written.
    Accept,
    /// The edge is dropped (and audited by the caller); the ingest goes on.
    Reject(EdgeRejectReason),
}

/// The over-long-name threshold, in characters (the paper's 200-character
/// gate; the census measured the same unit). The markdown path's own
/// `normalize_name` cap (100) is stricter and runs first there — the gate is
/// the shared floor all sites enforce.
pub const MAX_NAME_CHARS: usize = 200;

/// The closed stopword list — function words only: articles, coordinating
/// conjunctions, linking prepositions. Whole-name matches, ASCII-case-folded
/// (the store's own NOCASE identity). Closed on purpose: pronominal names
/// stay out (the pronominal rule is not adopted), and code-identifier hubs
/// (`source`, `kind`, `write`, `from` — the From trait) are deliberately
/// absent; hub dampening and the operator's backfill decision own those.
pub const STOPWORDS: &[&str] = &[
    // articles
    "a", "an", "the",
    // coordinating conjunctions (for–and–nor–but–or–yet–so)
    "for", "and", "nor", "but", "or", "yet", "so",
    // linking prepositions (`from` excluded: code-identifier hub)
    "of", "to", "in", "on", "at", "by", "with",
];

/// The closed vague-predicate list (plan §4 S1): relations that carry no
/// discriminating structure. Matched ASCII-case-insensitively.
pub const VAGUE_PREDICATES: &[&str] = &["relates_to", "associated_with", "see_also"];

/// The pure arbiter. Rule order is FIXED — the plan §4 S1 table's order —
/// and the first firing rule is the reported reason.
pub fn gate_edge(rel: &str, from: &str, to: &str) -> EdgeVerdict {
    // 1. SelfLoop — both sides name the same entity. The comparison follows
    //    the store's own entity identity (`entities.name UNIQUE COLLATE
    //    NOCASE`): ASCII case folding, exactly what SQLite NOCASE folds —
    //    no further, or two distinct rows would read as one.
    if from.eq_ignore_ascii_case(to) {
        return EdgeVerdict::Reject(EdgeRejectReason::SelfLoop);
    }
    // 2. NameTooLong — either endpoint, in characters (the unit the census
    //    and the paper measure).
    if from.chars().count() > MAX_NAME_CHARS || to.chars().count() > MAX_NAME_CHARS {
        return EdgeVerdict::Reject(EdgeRejectReason::NameTooLong);
    }
    // 3. NameHasNewline — either endpoint; CRLF and a bare CR are breaks.
    if from.contains(['\n', '\r']) || to.contains(['\n', '\r']) {
        return EdgeVerdict::Reject(EdgeRejectReason::NameHasNewline);
    }
    // 4. NameIsStopword — whole-name, ASCII-case-folded, either endpoint.
    let is_stopword = |name: &str| STOPWORDS.contains(&name.to_ascii_lowercase().as_str());
    if is_stopword(from) || is_stopword(to) {
        return EdgeVerdict::Reject(EdgeRejectReason::NameIsStopword);
    }
    // 5. PredicateMalformed — letters, digits, `_`, `-` only; never empty.
    if rel.is_empty()
        || !rel
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return EdgeVerdict::Reject(EdgeRejectReason::PredicateMalformed);
    }
    // 6. PredicateVague — the closed vague list, ASCII-case-folded.
    if VAGUE_PREDICATES.iter().any(|v| rel.eq_ignore_ascii_case(v)) {
        return EdgeVerdict::Reject(EdgeRejectReason::PredicateVague);
    }
    // 7. NameNoLetter — either endpoint carries no letter at all (an empty
    //    name has no letter).
    let has_letter = |name: &str| name.chars().any(char::is_alphabetic);
    if !has_letter(from) || !has_letter(to) {
        return EdgeVerdict::Reject(EdgeRejectReason::NameNoLetter);
    }
    EdgeVerdict::Accept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepted(rel: &str, from: &str, to: &str) -> bool {
        matches!(gate_edge(rel, from, to), EdgeVerdict::Accept)
    }

    fn rejected_with(rel: &str, from: &str, to: &str) -> EdgeRejectReason {
        match gate_edge(rel, from, to) {
            EdgeVerdict::Accept => panic!("expected a rejection for ({rel}, {from}, {to})"),
            EdgeVerdict::Reject(r) => r,
        }
    }

    // ── rule pins: each rule rejects its example and accepts a near neighbour ──

    #[test]
    fn edge_gate_self_loop_rule_rejects_example_accepts_neighbour() {
        assert_eq!(
            rejected_with("references", "note", "note"),
            EdgeRejectReason::SelfLoop
        );
        // A near neighbour with a different to-side accepts.
        assert!(accepted("references", "note", "target"));
        // Same-entity detection follows the store's own entity identity
        // (`entities.name UNIQUE COLLATE NOCASE`): ASCII case folding only.
        assert_eq!(
            rejected_with("references", "Note", "note"),
            EdgeRejectReason::SelfLoop
        );
        // Unicode case differences are DISTINCT entities under NOCASE — the
        // gate must not fold further than the store's identity does.
        assert!(accepted("references", "Σigma", "σigma"));
    }

    #[test]
    fn edge_gate_name_too_long_rule_rejects_example_accepts_neighbour() {
        let long = "a".repeat(MAX_NAME_CHARS + 1);
        assert_eq!(
            rejected_with("references", &long, "target"),
            EdgeRejectReason::NameTooLong
        );
        // The to-side alone over-long also rejects.
        assert_eq!(
            rejected_with("references", "source", &long),
            EdgeRejectReason::NameTooLong
        );
        // Exactly at the threshold accepts (the boundary is > 200).
        let at_limit = "a".repeat(MAX_NAME_CHARS);
        assert!(accepted("references", &at_limit, "target"));
    }

    #[test]
    fn edge_gate_name_has_newline_rule_rejects_example_accepts_neighbour() {
        assert_eq!(
            rejected_with("references", "seed\nnote", "target"),
            EdgeRejectReason::NameHasNewline
        );
        // CRLF and a bare CR are line breaks too.
        assert_eq!(
            rejected_with("references", "seed\r\nnote", "target"),
            EdgeRejectReason::NameHasNewline
        );
        assert_eq!(
            rejected_with("references", "source", "to\rside"),
            EdgeRejectReason::NameHasNewline
        );
        // A space is not a line break.
        assert!(accepted("references", "seed note", "target"));
    }

    #[test]
    fn edge_gate_name_is_stopword_rule_rejects_example_accepts_neighbour() {
        assert_eq!(
            rejected_with("references", "and", "target"),
            EdgeRejectReason::NameIsStopword
        );
        // A stopword on the to-side rejects too; whole-name match only.
        assert_eq!(
            rejected_with("references", "source", "the"),
            EdgeRejectReason::NameIsStopword
        );
        // A word CONTAINING a stopword is a different name.
        assert!(accepted("references", "andromeda", "target"));
        // ASCII-case-folded, like the store's NOCASE identity.
        assert_eq!(
            rejected_with("references", "AND", "target"),
            EdgeRejectReason::NameIsStopword
        );
        // Code-identifier hubs are deliberately NOT stopwords.
        assert!(accepted("references", "source", "target"));
        assert!(accepted("references", "write", "kind"));
        assert!(accepted("references", "from", "target"));
    }

    #[test]
    fn edge_gate_predicate_malformed_rule_rejects_example_accepts_neighbour() {
        // The census's own punctuation predicates.
        assert_eq!(
            rejected_with("292:pub(crate", "alpha", "beta"),
            EdgeRejectReason::PredicateMalformed
        );
        assert_eq!(
            rejected_with("arc::new(appstate", "alpha", "beta"),
            EdgeRejectReason::PredicateMalformed
        );
        assert_eq!(
            rejected_with("body.structured", "alpha", "beta"),
            EdgeRejectReason::PredicateMalformed
        );
        // Snake_case, digits, hyphens and letters of any case are legal.
        assert!(accepted("works_at", "alpha", "beta"));
        assert!(accepted("404-no-pending", "alpha", "beta"));
        assert!(accepted("WorksAt", "alpha", "beta"));
        // An empty predicate is no predicate.
        assert_eq!(
            rejected_with("", "alpha", "beta"),
            EdgeRejectReason::PredicateMalformed
        );
    }

    #[test]
    fn edge_gate_predicate_vague_rule_rejects_example_accepts_neighbour() {
        assert_eq!(
            rejected_with("relates_to", "alpha", "beta"),
            EdgeRejectReason::PredicateVague
        );
        assert_eq!(
            rejected_with("associated_with", "alpha", "beta"),
            EdgeRejectReason::PredicateVague
        );
        assert_eq!(
            rejected_with("see_also", "alpha", "beta"),
            EdgeRejectReason::PredicateVague
        );
        // A near neighbour that names a real relation accepts.
        assert!(accepted("related_to", "alpha", "beta"));
        // Case-folded match.
        assert_eq!(
            rejected_with("Relates_To", "alpha", "beta"),
            EdgeRejectReason::PredicateVague
        );
    }

    #[test]
    fn edge_gate_name_no_letter_rule_rejects_example_accepts_neighbour() {
        assert_eq!(
            rejected_with("references", "123", "target"),
            EdgeRejectReason::NameNoLetter
        );
        // An empty name has no letter.
        assert_eq!(
            rejected_with("references", "", "target"),
            EdgeRejectReason::NameNoLetter
        );
        assert_eq!(
            rejected_with("references", "source", "___"),
            EdgeRejectReason::NameNoLetter
        );
        // A digit-and-letter mix is a name.
        assert!(accepted("references", "room 101", "target"));
        assert!(accepted("references", "vitamin d3", "inflammation"));
    }

    // ── the closed sets, pinned exhaustively ────────────────────────────────

    #[test]
    fn edge_gate_stopword_list_is_closed_and_pinned() {
        let mut actual: Vec<&str> = STOPWORDS.to_vec();
        actual.sort_unstable();
        assert_eq!(
            actual,
            vec![
                "a", "an", "and", "at", "but", "by", "for", "in", "nor", "of", "on", "or", "so",
                "the", "to", "with", "yet",
            ],
            "the stopword list is closed; extending it is a deliberate, pinned act"
        );
    }

    #[test]
    fn edge_gate_vague_predicate_list_is_closed_and_pinned() {
        let mut actual: Vec<&str> = VAGUE_PREDICATES.to_vec();
        actual.sort_unstable();
        assert_eq!(
            actual,
            vec!["associated_with", "relates_to", "see_also"],
            "the vague list is closed; extending it is a deliberate, pinned act"
        );
    }

    #[test]
    fn edge_gate_reason_codes_are_the_seven_constants() {
        let all = [
            EdgeRejectReason::SelfLoop,
            EdgeRejectReason::NameTooLong,
            EdgeRejectReason::NameHasNewline,
            EdgeRejectReason::NameIsStopword,
            EdgeRejectReason::PredicateMalformed,
            EdgeRejectReason::PredicateVague,
            EdgeRejectReason::NameNoLetter,
        ];
        let mut codes: Vec<&str> = all.iter().map(|r| r.code()).collect();
        codes.sort_unstable();
        assert_eq!(
            codes,
            vec![
                "name_has_newline",
                "name_is_stopword",
                "name_no_letter",
                "name_too_long",
                "predicate_malformed",
                "predicate_vague",
                "self_loop",
            ]
        );
        for r in all {
            assert_eq!(
                r.audit_detail(),
                format!("gate_rejected:{}", r.code()),
                "the audit detail is the constant prefix on the constant code"
            );
        }
    }

    // ── totality + the fixed evaluation order ───────────────────────────────

    #[test]
    fn edge_gate_is_total_over_the_sample_matrix() {
        let rels = [
            "",
            "works_at",
            "relates_to",
            "292:pub(crate",
            "404-no-pending",
            "see_also",
        ];
        let names = [
            "",
            "a",
            "and",
            "the",
            "123",
            "seed\nnote",
            "note",
            "source",
            "target",
            &"a".repeat(MAX_NAME_CHARS + 1),
        ];
        let all = [
            EdgeRejectReason::SelfLoop,
            EdgeRejectReason::NameTooLong,
            EdgeRejectReason::NameHasNewline,
            EdgeRejectReason::NameIsStopword,
            EdgeRejectReason::PredicateMalformed,
            EdgeRejectReason::PredicateVague,
            EdgeRejectReason::NameNoLetter,
        ];
        for rel in rels {
            for from in names {
                for to in names {
                    match gate_edge(rel, from, to) {
                        EdgeVerdict::Accept => {}
                        EdgeVerdict::Reject(r) => assert!(
                            all.contains(&r),
                            "every rejection carries a closed-set reason: {r:?}"
                        ),
                    }
                }
            }
        }
    }

    #[test]
    fn edge_gate_evaluation_order_is_the_plan_tables_order() {
        // 1 SelfLoop beats everything behind it.
        let long = "a".repeat(MAX_NAME_CHARS + 1);
        assert_eq!(
            rejected_with("292:pub(crate", "and", "AND"),
            EdgeRejectReason::SelfLoop
        );
        // 2 NameTooLong beats 4/5/6.
        assert_eq!(
            rejected_with("292:pub(crate", &long, "and"),
            EdgeRejectReason::NameTooLong
        );
        // 3 NameHasNewline beats 4.
        assert_eq!(
            rejected_with("works_at", "and\nthe", "and"),
            EdgeRejectReason::NameHasNewline
        );
        // 4 NameIsStopword beats 5/7.
        assert_eq!(
            rejected_with("292:pub(crate", "and", "123"),
            EdgeRejectReason::NameIsStopword
        );
        // 5 PredicateMalformed beats 6.
        assert_eq!(
            rejected_with("relates_to:", "alpha", "beta"),
            EdgeRejectReason::PredicateMalformed
        );
        // 6 PredicateVague beats 7.
        assert_eq!(
            rejected_with("relates_to", "123", "___"),
            EdgeRejectReason::PredicateVague
        );
        // 7 NameNoLetter is last.
        assert_eq!(
            rejected_with("works_at", "123", "456"),
            EdgeRejectReason::NameNoLetter
        );
    }
}
