//! The support verdict — the chat spine's cite-or-abstain gate (LL-04
//! §1.2, tightened by 22A: the cite-TRUTH verdict).
//!
//! THE LAW THIS MODULE EXISTS TO HOLD: "Never fabricate a citation" stopped
//! being an unverified instruction and became a WIRE FACT (LL-04), and 22A
//! carried it one step further — `supported` means VERIFIED-QUOTED. The
//! model's typed final (`BridgeEvent::Final{abstain, claims}`) names the
//! grounding hits it drew from; this module judges those names with PURE
//! INDEX ARITHMETIC plus a pure TEXT MATCH — no LLM in the gate, no
//! threshold, no model call. A claim citing an in-range hit whose
//! normalized text the hit does not carry is disclosed `paraphrase`; an
//! answer with claims but zero quoted claims is `partial` ("cited, not
//! verbatim"), never `supported`. The kernel labels what the model
//! asserted; it never edits the model's prose.
//!
//! Rules (pinned, each one a test below):
//! - every `cites[i]` must index a hit the kernel ACTUALLY sent (the packed
//!   set — `evidence.len()` IS the universe); any out-of-range index flags
//!   that claim `unknown_refs`;
//! - `Abstained`  = the model's `abstain` flag, claims or not — the honest
//!   "I don't know" (a fabricated citation still outranks it: see below);
//! - `Unsupported` = `unknown_refs > 0 ∨ (cited = 0 ∧ claims non-empty)` —
//!   the fabricated-citation label;
//! - `Partial`    = `uncited > 0 ∨ (quoted = 0 ∧ claims non-empty)` — some
//!   claims prove nothing, or nothing was quoted verbatim (22A);
//! - `Degraded`   = grounding was degraded (the recall error arm — the wire
//!   already said so; this carries it onto the turn of record).
//!
//! Precedence when several facts hold: Unsupported by fabricated citation,
//! Abstained, Unsupported by no support, Partial, Degraded, Supported. A
//! fabrication label outranks everything — the stronger fact is the one a
//! reader must not glide past — and the model's own decline outranks the
//! labels that would call its claims grounded; and
//! a fully-cited answer on degraded grounding is still `Degraded`, because
//! the turn's evidence never became sound.
//!
//! The verdict rides the wire as the `support` SSE event (after `final`,
//! exactly once) and persists on the `chat_turns` row (`support_decision`);
//! `Unsupported` turns are STORED FLAGGED — visible, never silently an
//! answer.

use super::chat_grounding::{WordMatch, keeps_the_sense, match_words, opens_a_sentence};
use crate::agentloop::bridge_afm::BridgeClaim;

/// The verdict's wire vocabulary — snake_case, like the grounding
/// decisions beside it. Stored verbatim in `chat_turns.support_decision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportDecision {
    Supported,
    Partial,
    Unsupported,
    Abstained,
    Degraded,
}

impl SupportDecision {
    /// The wire/storage name.
    pub fn as_str(&self) -> &'static str {
        match self {
            SupportDecision::Supported => "supported",
            SupportDecision::Partial => "partial",
            SupportDecision::Unsupported => "unsupported",
            SupportDecision::Abstained => "abstained",
            SupportDecision::Degraded => "degraded",
        }
    }

    /// Parse a stored/wire name back. Unknown values are storage damage and
    /// refuse rather than inventing a sixth decision.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "supported" => Some(SupportDecision::Supported),
            "partial" => Some(SupportDecision::Partial),
            "unsupported" => Some(SupportDecision::Unsupported),
            "abstained" => Some(SupportDecision::Abstained),
            "degraded" => Some(SupportDecision::Degraded),
            _ => None,
        }
    }
}

/// The support verdict over one turn's claims. Counts are CLAIM counts:
/// `cited` claims index at least one hit the kernel sent, `uncited` claims
/// index none, `unknown_refs` claims named an index outside the packed
/// set; of the cited claims, `quoted` are carried by the hit's own text
/// and `paraphrase` are the answerer's own words (22A — the disclosure
/// the counts ride the wire additively beside the decision).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Support {
    pub stored: SupportDecision,
    pub cited: u16,
    pub uncited: u16,
    pub unknown_refs: u16,
    pub quoted: u16,
    pub paraphrase: u16,
    pub carried: u16,
    pub decision: SupportDecision,
}

impl Support {
    pub fn wire(&self) -> serde_json::Value {
        serde_json::json!({
            "cited": self.cited,
            "uncited": self.uncited,
            "unknown_refs": self.unknown_refs,
            "quoted": self.quoted,
            "paraphrase": self.paraphrase,
            "carried": self.carried,
            "decision": self.decision.as_str(),
        })
    }
}

/// The span law's n-gram window (S0's preregistered metric device, now the
/// kernel's citation law) — MOVED VERBATIM from cascade.rs (22A): one span
/// law, two callers.
const SPAN_NGRAM: usize = 6;

/// THE ONE NORMALIZER (22A): lowercase; `[n]` cite markers stripped first
/// (the answerer's prose carries them, evidence text never does — for
/// evidence the strip is a no-op, and a literal bracketed number in memory
/// content strips symmetrically on both sides, benign for span purposes);
/// every non-alphanumeric char becomes a space; whitespace collapsed.
/// Byte-identical to cascade's historical internal form for
/// cite-marker-free input — the judge's byte-identity law — and the ONLY
/// normalizer in the tree: cascade delegates to it.
pub fn normalize_claim_span(text: &str) -> String {
    let stripped = strip_cite_markers(text);
    let mut out = String::with_capacity(stripped.len());
    for c in stripped.chars() {
        if c.is_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(' ');
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// THE ONE SENTENCE SPLIT: terminal punctuation (. ! ?) followed by
/// whitespace or end; fragments trim to non-empty. Same prose in, same
/// sentences out. It lives here, beside the matcher, so the two laws that
/// turn prose into claims are in one place; `agentloop::cascade`
/// delegates to it (the 22A one-law-two-callers shape).
pub fn split_sentences(prose: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = prose.chars().peekable();
    while let Some(c) = chars.next() {
        cur.push(c);
        if c == '.' || c == '!' || c == '?' {
            // A point between digits is a decimal, not an end: "4.2" is one
            // token. The measured artefact: "The array is 4." was cut from
            // "The array is 4.2 kilowatts" and read as an uncovered sentence.
            if c == '.' {
                // The character before the point (cur ends with the point).
                let digit_before = cur.chars().rev().nth(1).is_some_and(|d| d.is_ascii_digit());
                if digit_before && chars.peek().is_some_and(|n| n.is_ascii_digit()) {
                    continue;
                }
            }
            if cur.trim().len() >= 3 {
                out.push(cur.trim().to_string());
            }
            cur.clear();
        }
    }
    if cur.trim().len() >= 3 {
        out.push(cur.trim().to_string());
    }
    out
}

/// Derive the claims of an answer from its own sentences: a
/// tier without the claim schema sends `abstain:false, claims:[]`, and a
/// verdict over an empty list is Supported by vacuity. EVERY sentence
/// becomes a claim. A sentence the evidence carries cites each hit whose
/// text carries it; one it does not carry cites nothing, so the verdict
/// sees it as uncited. The matcher is the shared span law, called verbatim:
/// a derived claim is quoted when cited, unless it turns the hit. A sentence
/// too short for that law is cited when it opens a memory sentence word for
/// word and keeps its sense. Pure; no model.
pub fn derive_claims(prose: &str, evidence: &[&str]) -> Vec<BridgeClaim> {
    let evidence_norm: Vec<String> = evidence.iter().map(|e| normalize_claim_span(e)).collect();
    split_sentences(prose)
        .into_iter()
        .map(|sentence| {
            let sn = normalize_claim_span(&sentence);
            let cites = evidence_norm
                .iter()
                .enumerate()
                .filter(|&(i, cn)| {
                    spans_verified(&sn, cn) || is_a_short_fact(&sentence, evidence[i])
                })
                .map(|(i, _)| i as i64)
                .collect::<Vec<i64>>();
            BridgeClaim {
                text: sentence,
                cites,
            }
        })
        .collect()
}

fn is_a_short_fact(sentence: &str, hit: &str) -> bool {
    opens_a_sentence(sentence, hit, SPAN_NGRAM)
        && cited_words(sentence, &[0], &[hit]) >= WordMatch::Carried
}

/// The claims a verdict judges for one final: the tier's own, then one
/// derived for each sentence of the answer that none of them holds whole:
/// a claim inside a longer sentence says nothing about the rest of it. An
/// abstaining final keeps what it sent. Pure; no model.
pub fn claims_to_judge(
    abstain: bool,
    claims: &[BridgeClaim],
    text: &str,
    evidence: &[&str],
) -> Vec<BridgeClaim> {
    let mut judged = claims.to_vec();
    if !abstain {
        let said: Vec<String> = claims
            .iter()
            .map(|claim| normalize_claim_span(&claim.text))
            .filter(|words| !words.is_empty())
            .collect();
        judged.extend(derive_claims(text, evidence).into_iter().filter(|derived| {
            let sentence = normalize_claim_span(&derived.text);
            !said.iter().any(|claim| holds_words(claim, &sentence))
        }));
    }
    judged
}

pub(super) fn holds_words(text: &str, words: &str) -> bool {
    words.is_empty() || format!(" {text} ").contains(&format!(" {words} "))
}

/// Remove `[123]`-style cite markers (one or more ASCII digits inside
/// square brackets). A `[` not followed by digits-then-`]` stays — the
/// scan only skips a well-formed marker, so ordinary prose is untouched.
pub(super) fn strip_cite_markers(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 && j < bytes.len() && bytes[j] == b']' {
                i = j + 1;
                continue;
            }
        }
        let ch = text[i..].chars().next().expect("i sits on a char boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// THE SPAN LAW (S0's preregistered 6-gram), moved VERBATIM from
/// cascade.rs: the claim and the evidence share a contiguous run of
/// `SPAN_NGRAM` consecutive normalized words; an evidence text shorter
/// than the n-gram degrades to whole-evidence containment (the
/// preregistered degenerate case). Byte-identical semantics — a cascade
/// verdict change is a wrong answer (delegation must be a no-op).
pub fn spans_verified(claim_norm: &str, evidence_norm: &str) -> bool {
    let cw: Vec<&str> = claim_norm.split(' ').collect();
    let ew: Vec<&str> = evidence_norm.split(' ').collect();
    if ew.len() < SPAN_NGRAM {
        return !evidence_norm.is_empty() && claim_norm.contains(evidence_norm);
    }
    // EVERY 6-gram window of the evidence is a span to find in the claim's
    // own 6-gram windows — both sides slide (the S0 harness's law verbatim).
    ew.windows(SPAN_NGRAM).any(|g| {
        let g = g.join(" ");
        cw.windows(SPAN_NGRAM).any(|w| w.join(" ") == g)
    })
}

/// THE MATCHER (22A): is the claim QUOTED by any in-range cited evidence?
/// Two sufficient shapes, both pure text — the verbatim quote (the claim's
/// normalized words, in sequence, inside the hit) or the shared six-word
/// span (cascade's own law). A judge-derived cite satisfies the span arm
/// by construction. Shared words that turn what the hit says ("did" for
/// "did not") are not a quote, whoever named the cite.
pub fn claim_is_quoted(text: &str, cites: &[i64], evidence: &[&str]) -> bool {
    cited_words(text, cites, evidence) == WordMatch::Quoted
}

pub(super) fn shares_a_span(text: &str, hit: &str) -> bool {
    let (said, held) = (normalize_claim_span(text), normalize_claim_span(hit));
    !said.is_empty() && (held.contains(&said) || spans_verified(&said, &held))
}

fn cited_hits<'a>(cites: &'a [i64], evidence: &'a [&'a str]) -> impl Iterator<Item = &'a str> {
    cites
        .iter()
        .filter_map(|&index| evidence.get(usize::try_from(index).ok()?).copied())
}

fn cited_words(text: &str, cites: &[i64], evidence: &[&str]) -> WordMatch {
    cited_hits(cites, evidence)
        .map(|hit| match shares_a_span(text, hit) {
            true if keeps_the_sense(text, hit) => WordMatch::Quoted,
            true => match_words(text, hit).max(WordMatch::Turned),
            false => match_words(text, hit),
        })
        .max()
        .unwrap_or(WordMatch::Apart)
}

pub fn claims_to_show(
    abstain: bool,
    mut judged: Vec<BridgeClaim>,
    evidence: &[&str],
) -> Vec<BridgeClaim> {
    if !abstain {
        let turned: Vec<BridgeClaim> = judged
            .iter()
            .filter(|claim| cited_words(&claim.text, &claim.cites, evidence) == WordMatch::Turned)
            .map(|claim| BridgeClaim {
                text: claim.text.clone(),
                cites: Vec::new(),
            })
            .collect();
        judged.extend(turned);
    }
    judged
}

/// The verdict, pure and total: any (abstain, claims, evidence, grounding
/// posture) maps to exactly one label. Totality is the gate's point — there
/// is no input shape that escapes labeling. The evidence slice IS the cite
/// universe: `evidence.len()` bounds every index check, and its texts feed
/// the quote matcher — one slice, one truth.
pub fn support_verdict(
    abstain: bool,
    claims: &[BridgeClaim],
    evidence: &[&str],
    degraded_grounding: bool,
) -> Support {
    let mut cited = 0;
    let mut uncited = 0;
    let mut unknown_refs = 0;
    let mut quoted = 0;
    let mut spanned = 0;
    let mut paraphrase = 0;
    let mut carried = 0;
    let mut turned = 0;
    for claim in claims {
        let mut known = false;
        let mut named_unknown = false;
        for &index in &claim.cites {
            // Negative indices cannot name a hit either: usize cast folds
            // them far out of range, which is exactly how they must count.
            if (index as usize) < evidence.len() {
                known = true;
            } else {
                named_unknown = true;
            }
        }
        if named_unknown {
            unknown_refs += 1;
        }
        if known {
            cited += 1;
            let found = cited_words(&claim.text, &claim.cites, evidence);
            quoted += u16::from(found == WordMatch::Quoted);
            spanned += u16::from(
                cited_hits(&claim.cites, evidence).any(|hit| shares_a_span(&claim.text, hit)),
            );
            paraphrase += u16::from(found != WordMatch::Quoted);
            carried += u16::from(found >= WordMatch::Carried);
            turned += u16::from(found == WordMatch::Turned);
        } else {
            uncited += 1;
        }
    }
    let decide = |backed: u16, turned: u16| {
        if unknown_refs > 0 {
            // A fabricated citation is the stronger fact, a decline or not: the
            // reader must not glide past it.
            SupportDecision::Unsupported
        } else if abstain {
            // The model declined to answer from memory. Its flag wins over
            // whatever claims it also sent: measured on the on-device tier, a
            // request for more than the memory holds comes back `abstain: true`
            // with the claims the memory does support, and that turn is a
            // decline, not a grounded answer.
            SupportDecision::Abstained
        } else if cited == 0 && !claims.is_empty() {
            SupportDecision::Unsupported
        } else if uncited > 0 || turned > 0 || (backed == 0 && !claims.is_empty()) {
            SupportDecision::Partial
        } else if degraded_grounding {
            SupportDecision::Degraded
        } else {
            SupportDecision::Supported
        }
    };
    Support {
        stored: decide(spanned, 0),
        cited,
        uncited,
        unknown_refs,
        quoted,
        paraphrase,
        carried,
        decision: decide(carried, turned),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(text: &str, cites: &[i64]) -> BridgeClaim {
        BridgeClaim {
            text: text.to_owned(),
            cites: cites.to_vec(),
        }
    }

    /// THE FLAGSHIP RED-PROOF (LL-04 §5), FLIPPED FORM. The first form —
    /// `unknown_citation_index_passes_through_unflagged` — ran GREEN at
    /// e1a77296 before any LL-04 edit: a final whose only claim cited index
    /// 7 of the 5 hits the kernel sent left the wire with no claims, no
    /// abstain, no verdict. THE DEFECT. This is the assertion that replaces
    /// it: the same shape now flags the turn.
    #[test]
    fn unknown_citation_index_flags_the_turn() {
        let support = support_verdict(
            false,
            &[claim("Green tea contains EGCG [8].", &[7])],
            &["hit"; 5],
            false,
        );
        assert_eq!(support.decision, SupportDecision::Unsupported);
        assert_eq!(support.unknown_refs, 1, "the out-of-range claim is counted");
        assert_eq!(
            support.uncited, 1,
            "a claim naming only unknowns is uncited"
        );
        assert_eq!(support.cited, 0);
        assert_eq!(support.quoted, 0, "an out-of-range cite is never a quote");
    }

    /// THE §1.2 RULE SET, each rule its own arm. Totality is the gate's
    /// point: every shape lands on exactly one label.
    #[test]
    fn the_support_verdict_rules_hold() {
        // Abstained: abstain ∧ claims empty — on sound AND on degraded
        // grounding (the kernel's deterministic abstain emits exactly this shape).
        let a = support_verdict(true, &[], &[], false);
        assert_eq!(a.decision, SupportDecision::Abstained);
        assert_eq!(a.cited + a.uncited + a.unknown_refs, 0);
        let a_degraded = support_verdict(true, &[], &[], true);
        assert_eq!(a_degraded.decision, SupportDecision::Abstained);

        // Unsupported: cited == 0 with claims non-empty — a claim wall with
        // nothing behind it, even when every index is in range.
        let u = support_verdict(
            false,
            &[claim("x", &[]), claim("y", &[])],
            &["hit"; 5],
            false,
        );
        assert_eq!(u.decision, SupportDecision::Unsupported);
        assert_eq!(u.uncited, 2);

        // Unsupported outranks Degraded: a fabrication on degraded
        // grounding is labeled by the STRONGER fact.
        let ud = support_verdict(false, &[claim("x", &[9])], &["hit"; 2], true);
        assert_eq!(ud.decision, SupportDecision::Unsupported);

        // Partial: uncited > 0 while at least one claim holds (and the
        // held claim is genuinely quoted — the cited/uncited axis alone).
        let p = support_verdict(
            false,
            &[claim("grounded", &[0]), claim("floating", &[])],
            &["grounded", "hit two", "hit three"],
            false,
        );
        assert_eq!(p.decision, SupportDecision::Partial);
        assert_eq!(p.cited, 1);
        assert_eq!(p.uncited, 1);
        assert_eq!(p.quoted, 1);
        assert_eq!(p.paraphrase, 0);

        // Degraded: grounding was degraded and nothing stronger applies —
        // even a fully-cited answer stays Degraded (the evidence never
        // became sound).
        let d = support_verdict(false, &[], &[], true);
        assert_eq!(d.decision, SupportDecision::Degraded);
        let d_cited = support_verdict(false, &[claim("g", &[0])], &["g"], true);
        assert_eq!(d_cited.decision, SupportDecision::Degraded);

        // Supported: claims non-empty, every claim in range (and quoted —
        // under the 22A law an all-paraphrase wall is Partial, so the
        // evidence here carries each claim's words verbatim).
        let s = support_verdict(
            false,
            &[claim("a", &[0]), claim("b", &[2, 4])],
            &["a", "x", "b", "x", "x"],
            false,
        );
        assert_eq!(s.decision, SupportDecision::Supported);
        assert_eq!(s.cited, 2);
        assert_eq!(s.quoted, 2);

        // A claim citing NOTHING indexes nothing: uncited, never a crash —
        // and an empty claims list with no abstain is a Degraded-shaped
        // turn only when grounding was degraded; on sound grounding it is
        // the Unsupported wall (cited == 0 with claims non-empty is the
        // rule; zero CLAIMS is labeled by the grounding posture).
        let zero = support_verdict(false, &[], &["hit"; 5], false);
        assert_eq!(zero.decision, SupportDecision::Supported);
    }

    /// THE WIRE/STORAGE VOCABULARY round-trips, and an unknown value is
    /// storage damage, not a sixth decision.
    #[test]
    fn the_decision_names_round_trip_and_refuse_unknowns() {
        for decision in [
            SupportDecision::Supported,
            SupportDecision::Partial,
            SupportDecision::Unsupported,
            SupportDecision::Abstained,
            SupportDecision::Degraded,
        ] {
            assert_eq!(
                SupportDecision::parse(decision.as_str()),
                Some(decision),
                "{} round-trips",
                decision.as_str()
            );
        }
        assert_eq!(SupportDecision::parse("hallucinated"), None);
        assert_eq!(SupportDecision::parse(""), None);
        assert_eq!(
            SupportDecision::parse("Supported"),
            None,
            "the vocabulary is lowercase snake_case"
        );
    }

    /// S0e (22A) — ONE MATCHER, TWO CALLERS (the `cors_layer_from_config`
    /// precedent). cascade's `judge_answer` must DELEGATE its span law to
    /// this module — the ONE normalizer and the ONE span predicate — and
    /// must host no second matcher of its own. Two span laws drift, and
    /// the drift is silent: the verdict would say `quoted` while the judge
    /// said `cited` over differently-normalized text. Red on the pre-round
    /// tree (cascade.rs carried its own `normalize` + `spans_verified`);
    /// a planted second matcher in cascade re-reds it.
    #[test]
    fn cascade_and_support_share_one_matcher() {
        let cascade_src =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/agentloop/cascade.rs");
        let src = std::fs::read_to_string(&cascade_src)
            .expect("cascade.rs must be readable from the crate root");
        assert!(
            src.contains("chat_support::normalize_claim_span")
                && src.contains("chat_support::spans_verified"),
            "cascade.rs must delegate the matcher to service::chat_support \
             (the ONE normalizer and the ONE span law) — found no delegation"
        );
        assert!(
            !src.contains("fn normalize(") && !src.contains("fn spans_verified("),
            "cascade.rs hosts a SECOND matcher — the span law lives in \
             service::chat_support and cascade delegates (one matcher, \
             two callers)"
        );
    }

    /// S0a (22A) — THE ROUND'S LAW: a citation that names an in-range hit
    /// is TOLD whether the hit's text actually contains the claim. One
    /// claim, cited in-range, whose words the evidence does NOT carry →
    /// Partial, never Supported: `supported` is earned by the quote.
    #[test]
    fn paraphrase_only_answer_is_partial_not_supported() {
        let support = support_verdict(
            false,
            &[claim("Green tea is processed by steaming.", &[0])],
            &["green tea leaves are steamed"],
            false,
        );
        assert_eq!(support.decision, SupportDecision::Partial);
        assert_eq!(support.cited, 1, "the claim names an in-range hit");
        assert_eq!(
            support.quoted, 0,
            "the evidence does not carry the claim's words"
        );
        assert_eq!(support.paraphrase, 1, "cited, not verbatim — disclosed");
        assert_eq!(support.uncited, 0);
        assert_eq!(support.unknown_refs, 0);
    }

    /// S0b (22A) — one verbatim quote UPLIFTS the answer: a mix of quoted
    /// and paraphrased claims with zero uncited is Supported (quoted >= 1),
    /// with both counts disclosed on the verdict.
    #[test]
    fn quoted_and_paraphrase_mix_with_no_uncited_is_supported() {
        let support = support_verdict(
            false,
            &[
                claim("Green tea leaves are steamed [0].", &[0]),
                claim("Matcha is whisked into a bright green drink [1].", &[1]),
            ],
            &[
                "green tea leaves are steamed after picking",
                "matcha is shaded before harvest",
            ],
            false,
        );
        assert_eq!(support.decision, SupportDecision::Supported);
        assert_eq!(support.quoted, 1, "the first claim is carried verbatim");
        assert_eq!(support.paraphrase, 1, "the second is the model's own words");
        assert_eq!(support.cited, 2);
        assert_eq!(support.uncited, 0);
    }

    /// S0c (22A) — span judging ignores out-of-range cites: a cite past
    /// the evidence's length is an unknown ref even when the claim's text
    /// is verbatim evidence — the quote cannot rescue a fabricated index.
    #[test]
    fn span_judging_ignores_out_of_range_cites() {
        let support = support_verdict(
            false,
            &[claim("Green tea leaves are steamed after picking.", &[7])],
            &[
                "green tea leaves are steamed after picking",
                "matcha is shaded before harvest",
            ],
            false,
        );
        assert_eq!(support.decision, SupportDecision::Unsupported);
        assert_eq!(support.unknown_refs, 1);
        assert_eq!(support.quoted, 0, "an out-of-range cite is never a quote");
        assert_eq!(support.cited, 0);
    }

    /// THE MODEL'S ABSTAIN FLAG WINS, CLAIMS OR NOT (measured 2026-12-05).
    /// Asked for a 600-word guide from a memory too small for one, the
    /// on-device tier set `abstain: true` and still listed the claims the
    /// memory does support. The rule required an EMPTY claim list to call
    /// that Abstained, so the turn fell through to Supported: the kernel
    /// said "Grounded" on an answer the model itself flagged as a decline.
    /// The instructions teach "abstain true and no claims"; a model that
    /// breaks that shape must not be rewarded for it.
    #[test]
    fn an_abstaining_final_is_abstained_even_when_it_carries_claims() {
        let evidence = ["Green tea is made from steamed Camellia sinensis leaves."];
        let with_claims = vec![claim(
            "Green tea is made from steamed Camellia sinensis leaves.",
            &[0],
        )];
        let support = support_verdict(true, &with_claims, &evidence, false);
        assert_eq!(
            support.decision,
            SupportDecision::Abstained,
            "the model's abstain flag outranks the claims it also sent: {support:?}"
        );
    }

    /// The precedence edge: a DECLINE that also cites a hit the kernel
    /// never sent is still Unsupported. The fabricated citation is the
    /// stronger fact; the decline does not launder it.
    #[test]
    fn a_decline_with_a_fabricated_citation_is_still_unsupported() {
        let evidence = ["Green tea is made from steamed Camellia sinensis leaves."];
        let claims = vec![claim("anything", &[7])];
        let support = support_verdict(true, &claims, &evidence, false);
        assert_eq!(
            support.decision,
            SupportDecision::Unsupported,
            "{support:?}"
        );
        assert_eq!(support.unknown_refs, 1);
    }

    /// THE ZERO-CLAIM CASE, REVERSED. A final with no claims
    /// and no abstain is a tier that sent nothing to judge — on its own it
    /// must not read as Supported. The verdict itself is unchanged (it
    /// judges the claims it is given); what changed is that the caller
    /// derives the claims from the answer's own sentences first, below.
    #[test]
    fn an_answer_with_nothing_to_judge_is_not_supported_once_derived() {
        let bare = support_verdict(false, &[], &["evidence that exists"], false);
        assert_eq!(
            bare.decision,
            SupportDecision::Supported,
            "the verdict alone still passes an empty list"
        );
        let derived = derive_claims("The sky is green today.", &["evidence that exists"]);
        assert_eq!(derived.len(), 1, "every sentence becomes a claim");
        assert!(
            derived[0].cites.is_empty(),
            "a sentence the evidence does not carry cites nothing"
        );
        let judged = support_verdict(false, &derived, &["evidence that exists"], false);
        assert_eq!(
            judged.decision,
            SupportDecision::Unsupported,
            "an answer no sentence of which the evidence carries is not grounded"
        );
    }

    /// Every sentence becomes a claim; a sentence the evidence carries
    /// cites the hits that carry it, and one it does not carry cites
    /// nothing. The matcher is the shared span law (22A), so a derived
    /// claim is quoted exactly when cited.
    #[test]
    fn derive_claims_splits_sentences_and_cites_what_carries_them() {
        let evidence = [
            "Green tea is made from steamed Camellia sinensis leaves.",
            "Water the raised beds with about 25 mm a week.",
        ];
        let derived = derive_claims(
            "Green tea is made from steamed Camellia sinensis leaves. The moon is made of cheese. Water the raised beds with about 25 mm a week.",
            &evidence,
        );
        assert_eq!(
            derived.len(),
            3,
            "three sentences, three claims: {derived:?}"
        );
        assert_eq!(
            derived[0].cites,
            vec![0],
            "the first sentence is carried by hit 0"
        );
        assert!(
            derived[1].cites.is_empty(),
            "the second is carried by nothing"
        );
        assert_eq!(derived[2].cites, vec![1], "the third is carried by hit 1");
        let support = support_verdict(false, &derived, &evidence, false);
        assert_eq!(
            support.decision,
            SupportDecision::Partial,
            "two carried, one not"
        );
        assert_eq!(support.cited, 2);
        assert_eq!(support.uncited, 1);
    }

    /// The verdicts the derived claims earn: all carried is Supported, none
    /// carried is Unsupported, some is Partial.
    #[test]
    fn derived_claims_earn_supported_partial_and_unsupported() {
        let evidence = ["Green tea is made from steamed Camellia sinensis leaves."];
        let all = support_verdict(
            false,
            &derive_claims(
                "Green tea is made from steamed Camellia sinensis leaves.",
                &evidence,
            ),
            &evidence,
            false,
        );
        assert_eq!(all.decision, SupportDecision::Supported);
        assert_eq!(
            all.quoted, 1,
            "a derived claim is quoted exactly when cited"
        );
        let none = support_verdict(
            false,
            &derive_claims("The moon is made of cheese.", &evidence),
            &evidence,
            false,
        );
        assert_eq!(none.decision, SupportDecision::Unsupported);
        let some = support_verdict(
            false,
            &derive_claims(
                "Green tea is made from steamed Camellia sinensis leaves. The moon is made of cheese.",
                &evidence,
            ),
            &evidence,
            false,
        );
        assert_eq!(some.decision, SupportDecision::Partial);
    }

    /// WHICH claims a verdict judges: the tier's own, and one for every
    /// sentence of the answer that none of them covers. An abstaining final
    /// keeps what it sent: Abstained is the verdict.
    #[test]
    fn claims_to_judge_keeps_the_tiers_own_and_adds_the_sentences_they_leave_out() {
        let evidence = ["Green tea is made from steamed Camellia sinensis leaves."];
        let sentence = "Green tea is made from steamed Camellia sinensis leaves.";
        let own = vec![claim(
            "Green tea is made from steamed Camellia sinensis leaves",
            &[0],
        )];
        let kept = claims_to_judge(false, &own, sentence, &evidence);
        assert_eq!(kept.len(), 1, "a covered sentence is judged once: {kept:?}");
        assert_eq!(kept[0].text, own[0].text, "the tier's claims come as sent");
        let derived = claims_to_judge(false, &[], "The moon is made of cheese.", &evidence);
        assert_eq!(
            derived.len(),
            1,
            "a final with no claims is judged by its sentences"
        );
        assert!(derived[0].cites.is_empty());
        for sent in [&[][..], &own[..]] {
            let abstaining = claims_to_judge(true, sent, "Some prose.", &evidence);
            assert_eq!(
                abstaining.len(),
                sent.len(),
                "an abstaining final stays as sent"
            );
        }
    }

    #[test]
    fn a_summary_sentence_no_claim_covers_is_judged() {
        let evidence = [
            "The 2023 trial gave 45 patients mineral Q9 every day for six months.",
            "The 2024 trial gave 60 patients green tea extract every day for a year.",
        ];
        let own = [
            claim("The 2023 trial gave 45 patients mineral Q9.", &[0]),
            claim("The 2024 trial gave 60 patients green tea extract.", &[1]),
        ];
        let text = "The 2023 trial gave 45 patients mineral Q9. \
                    The 2024 trial gave 60 patients green tea extract. \
                    Both studies prove that mineral Q9 cures cancer.";
        let judged = claims_to_judge(false, &own, text, &evidence);
        assert_eq!(judged.len(), 3, "{judged:?}");
        assert_eq!(
            judged[2].text,
            "Both studies prove that mineral Q9 cures cancer."
        );
        assert!(judged[2].cites.is_empty());
        let support = support_verdict(false, &judged, &evidence, false);
        assert_eq!(support.decision, SupportDecision::Partial);
        assert_eq!((support.carried, support.uncited), (2, 1));

        let more = "The 2024 trial gave 60 patients green tea extract every day. ...";
        let judged = claims_to_judge(false, &own[..1], more, &evidence);
        assert_eq!(judged.len(), 2, "{judged:?}");
        assert_eq!(judged[1].cites, [1], "a sentence memory carries is cited");
    }

    #[test]
    fn a_short_claim_does_not_vouch_for_the_sentence_around_it() {
        let evidence = ["Green tea is made from steamed Camellia sinensis leaves."];
        let own = [claim("Green tea", &[0])];
        let judged = claims_to_judge(false, &own, "Green tea cures cancer.", &evidence);
        assert_eq!(judged.len(), 2, "{judged:?}");
        assert!(judged[1].cites.is_empty());
        let support = support_verdict(false, &judged, &evidence, false);
        assert_eq!(support.decision, SupportDecision::Partial);
        let both = [claim("Green tea is steamed. It holds EGCG.", &[0])];
        let judged = claims_to_judge(false, &both, "It holds EGCG.", &evidence);
        assert_eq!(judged.len(), 1, "{judged:?}");
    }

    const ARTICLE: &str = "The article appeared in Letters in Gardening on 14 October 2025. \
        A single dose of QRT raised blood EGCG 3.7-fold in 24 adults, more than PRT did. \
        Another 400 patients were enrolled later. \
        The study did not prove a health benefit. \
        Olive oil may slow the uptake of catechins.";

    fn carried_by_words(text: &str) -> bool {
        match_words(text, ARTICLE) == WordMatch::Carried
    }

    #[test]
    fn a_date_and_a_journal_are_carried() {
        for text in [
            "Letters in Gardening, 14 October 2025",
            "QRT raised EGCG more than PRT.",
            "Later 400 patients were enrolled.",
        ] {
            assert!(!claim_is_quoted(text, &[0], &[ARTICLE]), "{text}");
            assert!(carried_by_words(text), "{text}");
            let elsewhere = cited_words(text, &[1, -1], &[ARTICLE]);
            assert_eq!(elsewhere, WordMatch::Apart, "{text}");
            let own = [claim(text, &[0])];
            let support = support_verdict(false, &own, &[ARTICLE], false);
            assert_eq!((support.carried, support.quoted), (1, 0), "{text}");
            assert_eq!(support.decision, SupportDecision::Supported, "{text}");
            assert_eq!(support.stored, SupportDecision::Partial, "{text}");
        }
    }

    #[test]
    fn a_claim_with_a_new_content_word_is_not_carried() {
        for text in [
            "The study proved that QRT raised EGCG.",
            "QRT cures 24 adults.",
            "QRT raised EGCG 7.3-fold.",
            "Yes.",
            "...",
        ] {
            assert!(!carried_by_words(text), "{text}");
        }
    }

    #[test]
    fn a_negated_claim_is_never_carried_by_words_alone() {
        for text in [
            "400 patients were not enrolled",
            "400 patients weren't enrolled",
            "400 patients weren’t enrolled",
            "No patients were enrolled.",
            "The study did not prove a benefit.",
        ] {
            assert!(!carried_by_words(text), "{text}");
        }
        assert!(carried_by_words("400 patients were enrolled later"));
    }

    #[test]
    fn a_claim_that_turns_what_memory_says_is_not_grounded() {
        for (memory, turned) in [
            (
                "The study did not prove a health benefit.",
                "The study did prove a health benefit.",
            ),
            (
                "The study never proved a health benefit.",
                "The study proved a health benefit.",
            ),
            (
                "The study failed to prove a health benefit.",
                "The study did prove a health benefit.",
            ),
            (
                "The study did prove a health benefit.",
                "The study did not prove a health benefit.",
            ),
            (
                "The trial tested whether QRT raises blood EGCG.",
                "QRT raises EGCG.",
            ),
            (
                "Olive oil may slow the uptake.",
                "Olive oil slows the uptake.",
            ),
            (
                "Olive oil slows the uptake.",
                "Olive oil may slow the uptake.",
            ),
            (
                "Take the dose before breakfast.",
                "Take the dose after breakfast.",
            ),
            (
                "Warm the honey below 40 degrees.",
                "Warm the honey above 40 degrees.",
            ),
            ("QRT increased blood EGCG.", "QRT decreased blood EGCG."),
            (
                "QRT raised EGCG less than PRT did.",
                "QRT raised EGCG more than PRT did.",
            ),
            (
                "Olijfolie kan de opname remmen.",
                "De olijfolie remmen de opname.",
            ),
        ] {
            let found = cited_words(turned, &[0], &[memory]);
            assert_eq!(found, WordMatch::Turned, "{turned}");
            let alone = support_verdict(false, &[claim(turned, &[0])], &[memory], false);
            assert_eq!(alone.decision, SupportDecision::Partial, "{turned}");
            assert_eq!(alone.carried, 0, "{turned}");
            let fact = "Green tea is made from steamed Camellia sinensis leaves.";
            let beside = [claim(turned, &[0]), claim(fact, &[1])];
            let mixed = support_verdict(false, &beside, &[memory, fact], false);
            assert_eq!(mixed.decision, SupportDecision::Partial, "{turned}");
            assert_eq!(mixed.stored, SupportDecision::Supported, "{turned}");
            let shown = claims_to_show(false, beside.to_vec(), &[memory, fact]);
            assert_eq!(shown.len(), 3, "{shown:?}");
            assert_eq!((shown[2].text.as_str(), shown[2].cites.len()), (turned, 0));
            let declined = claims_to_show(true, beside.to_vec(), &[memory, fact]);
            assert_eq!(declined.len(), 2, "a decline stays as sent");
        }
    }

    #[test]
    fn a_quote_that_turns_what_memory_says_is_not_a_quote() {
        let trial = "The study did not prove a health benefit for older adults in this trial.";
        let hoped = format!("{trial} A health benefit for older adults was the hope.");
        for (memory, turned) in [
            (
                trial,
                "The study did prove a health benefit for older adults.",
            ),
            (
                trial,
                "The study did prove a health benefit for older adults, doctors say.",
            ),
            (
                hoped.as_str(),
                "The study did prove a health benefit for older adults.",
            ),
            (
                "The study did prove a health benefit for older adults.",
                "The study did not prove a health benefit for older adults.",
            ),
            (
                "The trial tested whether green tea extract raises blood EGCG in adults.",
                "Green tea extract raises blood EGCG in adults.",
            ),
            (
                "Olive oil may slow the uptake of EGCG in healthy adults.",
                "Olive oil slows the uptake of EGCG in healthy adults.",
            ),
            (
                "Olive oil slows the uptake of EGCG in healthy adults.",
                "Olive oil may slow the uptake of EGCG in healthy adults.",
            ),
            (
                "QRT increased the blood EGCG of sixteen healthy adults.",
                "QRT decreased the blood EGCG of sixteen healthy adults.",
            ),
            (
                "Take the green tea extract with olive oil before breakfast.",
                "Take the green tea extract with olive oil after breakfast.",
            ),
            (
                "Dit onderzoek heeft niet bewezen dat groene thee gezond is voor ouderen.",
                "Dit onderzoek heeft bewezen dat groene thee gezond is voor ouderen.",
            ),
            (
                "Green tea raises the blood EGCG of adults if it is taken with olive oil.",
                "Green tea raises the blood EGCG of adults.",
            ),
            (
                "Take the green tea extract thirty minutes before breakfast.",
                "Take the green tea extract thirty minutes with breakfast.",
            ),
            (
                "Do not:\n- boil the water.\n- steep the same tea leaves three times.",
                "Steep the same tea leaves three times.",
            ),
            (
                "Do not:\n\n1. boil the water\n2. steep the same tea leaves three times",
                "Steep the same tea leaves three times.",
            ),
            (
                "The press was glad, and the study did not prove a health benefit for older adults.",
                "The study did prove a health benefit for older adults.",
            ),
            (
                "Do not:\n- boil the water, and steep the same tea leaves three times",
                "Steep the same tea leaves three times.",
            ),
            (
                "Green tea was steamed, and olive oil did not help.",
                "Green tea was steamed, and olive oil did help greatly.",
            ),
            (
                trial,
                "Doctors in Ghent, Bruges, Antwerp, Leuven and Hasselt say the study did prove a health benefit for older adults.",
            ),
            (
                "- Never:\n  - steep the same tea leaves three times",
                "Steep the same tea leaves three times.",
            ),
        ] {
            let (said, held) = (normalize_claim_span(turned), normalize_claim_span(memory));
            assert!(
                spans_verified(&said, &held),
                "six words are shared: {turned}"
            );
            assert!(!claim_is_quoted(turned, &[0], &[memory]), "{turned}");
            let alone = support_verdict(false, &[claim(turned, &[0])], &[memory], false);
            assert_eq!(alone.decision, SupportDecision::Partial, "{turned}");
            assert_eq!(alone.stored, SupportDecision::Supported, "{turned}");
            assert_eq!(
                (alone.quoted, alone.paraphrase, alone.carried),
                (0, 1, 0),
                "{turned}"
            );
            let fact = "Green tea is made from steamed Camellia sinensis leaves.";
            let beside = [claim(turned, &[0]), claim(fact, &[1])];
            let mixed = support_verdict(false, &beside, &[memory, fact], false);
            assert_eq!(mixed.decision, SupportDecision::Partial, "{turned}");
            let shown = claims_to_show(false, beside.to_vec(), &[memory, fact]);
            assert_eq!(shown.len(), 3, "{shown:?}");
            assert_eq!((shown[2].text.as_str(), shown[2].cites.len()), (turned, 0));
        }
    }

    #[test]
    fn a_short_fragment_that_loses_its_negation_is_not_a_quote() {
        for (memory, fragment) in [
            ("Do not take Q9 with tarvine.", "Take Q9 with tarvine."),
            ("Never take Q9.", "Take Q9."),
            ("Ask whether Q9 helps the roots.", "Q9 helps the roots."),
            ("Nooit Q9 met tarvine nemen.", "Q9 met tarvine nemen."),
        ] {
            let (said, held) = (normalize_claim_span(fragment), normalize_claim_span(memory));
            assert!(
                held.contains(&said),
                "it stands word for word in memory: {fragment}"
            );
            assert!(!spans_verified(&said, &held), "under six words: {fragment}");
            assert!(!claim_is_quoted(fragment, &[0], &[memory]), "{fragment}");
            let support = support_verdict(false, &[claim(fragment, &[0])], &[memory], false);
            assert_eq!(support.decision, SupportDecision::Partial, "{fragment}");
            assert_eq!((support.quoted, support.carried), (0, 0), "{fragment}");
            assert_eq!(support.stored, SupportDecision::Supported, "{fragment}");
        }
    }

    #[test]
    fn an_insertion_that_keeps_the_sense_stays_a_quote() {
        for (memory, inserted) in [
            (
                "The study did prove a health benefit for older adults in this trial.",
                "The study did prove a very real health benefit for older adults in this trial.",
            ),
            (
                "The study did not prove a health benefit for older adults in this trial.",
                "The study did not prove a very real health benefit for older adults in this trial.",
            ),
        ] {
            let (said, held) = (normalize_claim_span(inserted), normalize_claim_span(memory));
            assert!(!held.contains(&said), "it is not word for word: {inserted}");
            assert!(
                spans_verified(&said, &held),
                "six words are shared: {inserted}"
            );
            assert!(claim_is_quoted(inserted, &[0], &[memory]), "{inserted}");
            let own = [claim(inserted, &[0])];
            let support = support_verdict(false, &own, &[memory], false);
            assert_eq!(support.decision, SupportDecision::Supported, "{inserted}");
            assert_eq!((support.quoted, support.carried), (1, 1), "{inserted}");
            let shown = claims_to_show(false, own.to_vec(), &[memory]);
            assert_eq!(shown.len(), 1, "nothing is doubted: {inserted}");
        }
    }

    #[test]
    fn a_true_quote_stays_a_quote() {
        let tips = "Tips for green tea:\n- Steep the leaves for two minutes\n- Do not boil the water\n- Use soft water after filtering it";
        for (memory, quote) in [
            (
                "The study did not prove a health benefit for older adults.",
                "The study did not prove a health benefit for older adults.",
            ),
            (
                "The study did not prove a health benefit for older adults. The press said the study did prove a health benefit for older adults.",
                "The study did not prove a health benefit for older adults.",
            ),
            (
                "Green tea is steamed. The study did not prove a health benefit for older adults.",
                "Green tea is steamed. The study did not prove a health benefit for older adults.",
            ),
            (
                "In 2019 the study\ndid not prove a health benefit\nfor older adults.",
                "The study did not prove a health benefit for older adults [1].",
            ),
            (
                "QRT raised the blood EGCG of sixteen adults more than PRT did.",
                "QRT raised the blood EGCG of sixteen adults.",
            ),
            (
                "Iodised salt prevents goitre because iodine is essential for thyroid hormone synthesis, and goitre was endemic where the soil lacks iodine.",
                "Iodine is essential for thyroid hormone synthesis.",
            ),
            (
                "Raw honey crystallizes over time because its glucose separates from the water; gentle warming liquefies it without destroying the enzymes.",
                "Raw honey crystallizes over time because its glucose separates from the water.",
            ),
            (
                "A starter is fed a 1:1:1 ratio by weight of starter, flour, and water, and it doubles in 4 to 6 hours.",
                "You feed your starter a 1:1:1 ratio by weight of starter, flour, and water.",
            ),
            (tips, "Steep the leaves for two minutes"),
            (tips, "Do not boil the water."),
            (tips, "Use soft water after filtering it."),
            (tips, tips),
        ] {
            assert!(claim_is_quoted(quote, &[0], &[memory]), "{quote}");
            let support = support_verdict(false, &[claim(quote, &[0])], &[memory], false);
            assert_eq!(support.decision, SupportDecision::Supported, "{quote}");
            assert_eq!((support.quoted, support.carried), (1, 1), "{quote}");
        }
    }

    const FEED: &str = "QRT is a gentle feed drawn mainly from tarvine. It's known for its quick root-warming and leaf-cooling effects, which can help young vines through a cold spring.\n\nWhat it does for cold vines:\n- May slow the spread of certain molds\n- Feeds the young roots\n- Keeps the lower leaves dry\n\nWhere it is found:\n- Tarvine (the main source)\n- Pale tarvine\n- Dried tarvine";
    const FEED_HISTORY: &str = "- **First Years**: Tarvine has been grown in Velmora for hundreds of years, praised for its warming effects long before anyone knew about QRT.\n\n- **Later**: Sailors bring tarvine to Tarsibel.";

    fn doubted(answer: &str, evidence: &[&str]) -> Vec<String> {
        let judged = claims_to_judge(false, &[], answer, evidence);
        claims_to_show(false, judged, evidence)
            .into_iter()
            .filter(|claim| claim.cites.is_empty())
            .map(|claim| claim.text)
            .collect()
    }

    #[test]
    fn a_sentence_memory_holds_is_not_doubted_for_what_memory_says_after_it() {
        for (memory, said) in [
            (
                FEED,
                "- **Full of QRT:** It contains QRT, a gentle feed known for its quick root-warming and leaf-cooling effects.",
            ),
            (
                FEED,
                "It is known for its quick root-warming and leaf-cooling effects [1].",
            ),
            (
                FEED_HISTORY,
                "- **Old Warming Use:** It has been grown in Velmora for hundreds of years, praised for its warming effects.",
            ),
            (
                "Olijfolie remt de opname van groene thee bij gezonde ouderen, wat hun slaap kan helpen.",
                "Zuivere olijfolie remt de opname van groene thee bij gezonde ouderen.",
            ),
            (
                "QRT raised the blood EGCG of sixteen adults more than PRT did.",
                "One dose of QRT raised the blood EGCG of sixteen adults.",
            ),
        ] {
            assert!(doubted(said, &[memory]).is_empty(), "{said}");
            assert!(claim_is_quoted(said, &[0], &[memory]), "{said}");
        }
    }

    #[test]
    fn a_short_claim_is_carried_whatever_memory_can_say_after_it() {
        let said = "Tarvine warms the roots.";
        for (after, found) in [
            (", which can help the vines.", WordMatch::Carried),
            (" longer than quartz does.", WordMatch::Carried),
            (", which may be a myth.", WordMatch::Turned),
            (", if it is steamed.", WordMatch::Turned),
        ] {
            let memory = format!("Tarvine gently warms all the old roots{after}");
            assert_eq!(cited_words(said, &[0], &[&memory]), found, "{memory}");
        }
    }

    #[test]
    fn what_memory_says_after_a_sentence_still_counts_when_it_takes_it_back() {
        let said = "One cup of green tea raises the blood EGCG of adults.";
        for after in [
            " if it is taken with olive oil.",
            ", if it is taken with olive oil.",
            ", which is not proven.",
            ", which may be a myth.",
            ", but no trial confirms it.",
            " can.",
        ] {
            let memory = format!("Green tea raises the blood EGCG of adults{after}");
            assert_eq!(doubted(said, &[&memory]), [said], "{memory}");
        }
        for (memory, said) in [
            (
                "Take the green tea extract thirty minutes before breakfast.",
                "Take the green tea extract thirty minutes with lunch.",
            ),
            (
                "Take the green tea extract thirty minutes before breakfast.",
                "Take the green tea extract thirty minutes after lunch.",
            ),
            (
                "Green tea can raise the blood EGCG of adults, which can help sleep.",
                "One cup of green tea does raise the blood EGCG of adults.",
            ),
            (
                "QRT raised the blood EGCG of sixteen adults less than PRT did.",
                "QRT raised the blood EGCG of sixteen adults more than PRT did.",
            ),
        ] {
            assert_eq!(doubted(said, &[memory]), [said], "{memory}");
        }
    }

    #[test]
    fn a_short_sentence_memory_opens_with_is_cited() {
        for (memory, said) in [
            (FEED, "- **Young Roots:** It feeds the young roots."),
            (FEED, "It feeds the young roots [1]."),
            (FEED, "QRT is a gentle feed."),
            (
                "Do not boil the water. Use soft water.",
                "Do not boil the water.",
            ),
        ] {
            let derived = derive_claims(said, &["Velmora is a port.", memory]);
            assert_eq!(derived.len(), 1, "{derived:?}");
            assert_eq!(derived[0].cites, [1], "{said}");
            assert!(doubted(said, &[memory]).is_empty(), "{said}");
            let support = support_verdict(false, &derived, &["Velmora is a port.", memory], false);
            assert_eq!(support.decision, SupportDecision::Supported, "{said}");
        }
    }

    #[test]
    fn a_short_sentence_memory_does_not_open_with_stays_doubted() {
        for (memory, said) in [
            ("The feed slows the tarvine.", "The tarvine slows the feed."),
            (
                "Some people believe Q9 cures root scale.",
                "Q9 cures root scale.",
            ),
            ("Ask whether Q9 cures root scale.", "Q9 cures root scale."),
            ("Do not:\n- steep the same leaves", "Steep the same leaves."),
            (
                "Q9 cures root scale, if it is warm.",
                "Q9 cures root scale.",
            ),
            (
                "Q9 cures root scale, which is not true.",
                "Q9 cures root scale.",
            ),
            ("Q9 may cure root scale.", "Q9 cures root scale."),
            (
                "Quartz steams the green leaves for Velmora.",
                "Velmora: steams the green leaves.",
            ),
            ("Do not boil the soft water.", "Boil the soft water."),
            (
                "QRT feeds the young rootstocks.",
                "QRT feeds the young root.",
            ),
            (
                "Steams the green leaves for Velmora.",
                "Velmora: steams the green leaves.",
            ),
            ("I do not know that feed.", "I do not know that."),
            ("No boiled leaves are safe.", "Boiled leaves are safe."),
            ("Green tea extract is steamed.", "Green tea extract."),
            (FEED, "Velmora feeds the young roots."),
            (FEED, "Tarvine cures root scale."),
            (
                FEED,
                "Additionally, tarvine is noted as the main source of QRT, followed by pale tarvine and dried tarvine.",
            ),
        ] {
            assert_eq!(doubted(said, &[memory]), [said], "{memory}");
            assert!(derive_claims(said, &[memory])[0].cites.is_empty(), "{said}");
        }
    }

    #[test]
    fn a_paraphrase_beside_a_quote_is_not_a_turned_claim() {
        let fact = "Green tea is made from steamed Camellia sinensis leaves.";
        let memory = "The study did not prove a health benefit.";
        for loose in ["The trial showed no gain.", "Tea leaves are steamed."] {
            let claims = [claim(loose, &[0]), claim(fact, &[1])];
            let support = support_verdict(false, &claims, &[memory, fact], false);
            assert_eq!(support.decision, SupportDecision::Supported, "{loose}");
        }
        let same = [
            claim("No health benefit did the study prove.", &[0]),
            claim(fact, &[1]),
        ];
        let support = support_verdict(false, &same, &[memory, fact], false);
        assert_eq!(support.carried, 1, "a negation is never carried by words");
        assert_eq!(support.decision, SupportDecision::Supported);
    }

    #[test]
    fn a_lone_name_is_not_carried() {
        assert!(!carried_by_words("Velmora"));
        assert!(!carried_by_words("The capital is Velmora."));
    }

    #[test]
    fn answers_from_outside_memory_are_withheld() {
        let evidence = [
            "Green tea extract raised blood EGCG 3.7-fold in 24 adults; it does not list the minerals.",
            "Mineral Q9 was given with mineral D for two years.",
            "The trial tested whether mineral Q9 and mineral D slow root scale in 400 vines.",
            "This study cannot say that mineral Q9 prevents cracks.",
        ];
        let withheld = |text: &str, own: &[BridgeClaim]| {
            let judged = claims_to_judge(false, own, text, &evidence);
            let support = support_verdict(false, &judged, &evidence, false);
            support.decision == SupportDecision::Unsupported || support.carried == 0
        };
        for text in [
            "Velmora",
            "Tarsibel",
            "No, brell tea does not contain mineral Q9.",
        ] {
            assert!(withheld(text, &[]), "{text}");
            assert!(withheld(text, &[claim(text, &[0])]), "{text}");
            assert!(withheld(text, &[claim(text, &[0, 1, 2, 3])]), "{text}");
        }
        let summary = "Both reports compared the yields of feeds containing mineral Q9.";
        assert!(withheld(summary, &[]));
        assert!(withheld(summary, &[claim(summary, &[0, 1, 2, 3])]));
        assert!(withheld(
            summary,
            &[
                claim(
                    "The trial tested whether mineral Q9 and mineral D slow root scale.",
                    &[2]
                ),
                claim("The trial enrolled vines.", &[4]),
            ],
        ));
    }

    #[test]
    fn a_claim_covers_a_sentence_by_whole_words_only() {
        let evidence = ["Tea."];
        let own = [claim("The steamed leaves", &[0])];
        let judged = claims_to_judge(false, &own, "Steam.", &evidence);
        assert_eq!(judged.len(), 2, "{judged:?}");
    }

    #[test]
    fn a_claim_with_only_out_of_range_cites_is_not_cited() {
        let evidence = ["one", "two", "three", "four"];
        let support = support_verdict(false, &[claim("four", &[4, -1])], &evidence, false);
        assert_eq!((support.cited, support.uncited), (0, 1));
        assert_eq!((support.carried, support.unknown_refs), (0, 1));
        let own_words = support_verdict(false, &[claim("a fifth", &[3])], &evidence, false);
        assert_eq!((own_words.cited, own_words.carried), (1, 0));
    }

    /// A decimal is not a sentence end (measured artefact: "4.2" was split).
    #[test]
    fn the_sentence_split_keeps_decimals_whole() {
        let sentences = split_sentences("The array is 4.2 kilowatts. It cost 6100.");
        assert_eq!(
            sentences,
            vec!["The array is 4.2 kilowatts.", "It cost 6100."]
        );
    }

    /// Deriving is deterministic and empty-safe: empty prose gives no claims,
    /// and the same prose gives the same claims.
    #[test]
    fn derive_claims_is_deterministic_and_empty_safe() {
        assert!(derive_claims("", &["evidence"]).is_empty());
        assert!(derive_claims("   ", &["evidence"]).is_empty());
        let a = derive_claims("Water the beds. Water the beds.", &["Water the beds"]);
        let b = derive_claims("Water the beds. Water the beds.", &["Water the beds"]);
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].text, b[0].text);
        assert_eq!(a[0].cites, b[0].cites);
    }

    /// S2's NO-OP THEOREM (22A): judge_answer derives cites BY the shared
    /// span law, and claim_is_quoted's span arm IS that law — so every
    /// kernel-derived claim is quoted exactly when cited, and the cascade
    /// arms' support verdicts are unchanged by the cite-truth law. The
    /// prose here is the adversarial shape: a sentence that shares the
    /// six-word span but is NOT contained in the evidence (the containment
    /// arm alone would call it paraphrase — this pin reds if the span arm
    /// is ever removed from the matcher).
    #[test]
    fn judge_derived_claims_are_quoted_exactly_when_cited() {
        let evidence = vec![
            crate::agentloop::cascade::EvidenceChunk {
                hit_index: 0,
                chunk_id: 1,
                score: 1.0,
                content: "Green tea is made from Camellia sinensis leaves that are steamed soon after picking, which preserves catechins like EGCG.".to_owned(),
                provenance: None,
            },
            crate::agentloop::cascade::EvidenceChunk {
                hit_index: 1,
                chunk_id: 2,
                score: 0.9,
                content: "Its benefits include antioxidant support, improved metabolic markers, and a milder caffeine lift than coffee.".to_owned(),
                provenance: None,
            },
        ];
        // The first sentence extends the evidence in both directions —
        // span-covered, never contained; the second is pure synthesis and
        // the judge drops it (no cites, not a claim).
        let prose = "Indeed, green tea is made from Camellia sinensis leaves that are steamed soon after picking, and this preserves the good compounds. The writer's own synthesis names no evidence at all here.";
        let judged = crate::agentloop::cascade::judge_answer(prose, &evidence);
        assert_eq!(
            judged.claims.len(),
            1,
            "only the span-covered sentence becomes a claim"
        );
        let evidence_texts: Vec<&str> = evidence.iter().map(|c| c.content.as_str()).collect();
        let claims: Vec<BridgeClaim> = judged
            .claims
            .iter()
            .map(|c| BridgeClaim {
                text: c.text.clone(),
                cites: c.cites.iter().map(|&i| i as i64).collect(),
            })
            .collect();
        let support = support_verdict(judged.abstained, &claims, &evidence_texts, false);
        assert_eq!(
            support.quoted, support.cited,
            "judge-derived cites satisfy the span arm by construction — the delegation no-op"
        );
        assert_eq!(support.paraphrase, 0);
        assert_eq!(
            support.decision,
            SupportDecision::Supported,
            "the cascade arm's verdict is unchanged by the cite-truth law"
        );
    }
}

#[cfg(test)]
mod zero_claim_edges {
    use super::*;

    /// The short-answer corner, pinned as it is. An answer that ends on
    /// terminal punctuation is one sentence however short ("No." is three
    /// characters and derives one uncited claim: Unsupported, honestly).
    /// Only a fragment UNDER three trimmed characters derives nothing, and
    /// such an answer then reads Supported by the same vacuity this module
    /// closed for real answers. The handler already turns an empty final
    /// into an abstain; a one- or two-character non-empty final is the
    /// residue, recorded here so it is a known corner and not a surprise.
    #[test]
    fn short_answers_are_one_sentence_down_to_three_characters() {
        let evidence = ["Green tea is made from steamed Camellia sinensis leaves."];
        let unsupported = SupportDecision::Unsupported;
        for (text, expected) in [
            ("No.", unsupported),
            ("OK.", unsupported),
            ("42.", unsupported),
        ] {
            let derived = derive_claims(text, &evidence);
            assert_eq!(derived.len(), 1, "{text:?} derived {derived:?}");
            let support = support_verdict(false, &derived, &evidence, false);
            assert_eq!(support.decision, expected, "{text:?}: {support:?}");
        }
    }

    #[test]
    fn a_fragment_under_three_characters_derives_nothing() {
        let evidence = ["Green tea is made from steamed Camellia sinensis leaves."];
        for text in ["No", "OK", "42", "", "   "] {
            assert!(derive_claims(text, &evidence).is_empty(), "{text:?}");
        }
        // And so the verdict over it is the vacuous Supported — the residue.
        let support = support_verdict(false, &[], &evidence, false);
        assert_eq!(support.decision, SupportDecision::Supported);
    }
}
