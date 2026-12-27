use super::chat_support::{holds_words, normalize_claim_span, shares_a_span, split_sentences};
use std::collections::BTreeSet;

pub const CAPTURE_PREFIX: &str = "Unanswered chat question (abstention capture for human review): ";
pub const CAPTURE_REF: &str = "chat-abstention";
pub const MAX_TERM_BYTES: usize = 16 * 1024;

const QUESTION_WORDS: &[&str] = &[
    "what", "which", "who", "whom", "whose", "when", "where", "why", "how",
];

const NEGATORS: &[&str] = &[
    "no",
    "not",
    "never",
    "none",
    "nor",
    "neither",
    "nobody",
    "nothing",
    "nowhere",
    "without",
    "cannot",
    "unable",
    "hardly",
    "barely",
    "rarely",
    "seldom",
    "scarcely",
    "t",
    "geen",
    "niet",
    "nooit",
    "niemand",
    "niets",
    "noch",
    "zonder",
    "nauwelijks",
    "nicht",
    "nie",
    "niemals",
    "nichts",
    "ohne",
    "kaum",
    "ne",
    "pas",
    "non",
    "jamais",
    "rien",
    "ni",
    "sans",
    "nunca",
    "nada",
    "sin",
    "tampoco",
];

const NEGATOR_STEMS: &[&str] = &[
    "fail", "lack", "refus", "deny", "denie", "absen", "kein", "aucun", "ningun", "ningún",
];

const HEDGES: &[&str] = &[
    "can",
    "could",
    "may",
    "might",
    "must",
    "ought",
    "shall",
    "should",
    "will",
    "would",
    "maybe",
    "perhaps",
    "possible",
    "possibly",
    "probable",
    "probably",
    "likely",
    "unlikely",
    "if",
    "unless",
    "whether",
    "kan",
    "kunnen",
    "kon",
    "konden",
    "zou",
    "zouden",
    "mag",
    "mogen",
    "moet",
    "moeten",
    "misschien",
    "mogelijk",
    "kann",
    "können",
    "könnte",
    "könnten",
    "darf",
    "dürfte",
    "soll",
    "sollte",
    "sollten",
    "muss",
    "müssen",
    "vielleicht",
    "möglicherweise",
    "falls",
    "peut",
    "peuvent",
    "pourrait",
    "pourraient",
    "doit",
    "doivent",
    "devrait",
    "si",
    "puede",
    "pueden",
    "podría",
    "podrían",
    "debe",
    "deben",
    "debería",
    "quizá",
];

const QUALIFIERS: &[&str] = &[
    "more",
    "most",
    "less",
    "least",
    "fewer",
    "fewest",
    "than",
    "better",
    "best",
    "worse",
    "worst",
    "higher",
    "highest",
    "lowest",
    "greater",
    "greatest",
    "larger",
    "largest",
    "smaller",
    "smallest",
    "longer",
    "longest",
    "shorter",
    "shortest",
    "faster",
    "slower",
    "stronger",
    "weaker",
    "meer",
    "meest",
    "minder",
    "minst",
    "beter",
    "slechter",
    "hoger",
    "lager",
    "groter",
    "kleiner",
    "mehr",
    "weniger",
    "besser",
    "schlechter",
    "höher",
    "niedriger",
    "größer",
    "plus",
    "moins",
    "meilleur",
    "pire",
    "más",
    "menos",
    "mejor",
    "peor",
    "mayor",
    "menor",
    "before",
    "after",
    "above",
    "below",
    "over",
    "under",
    "up",
    "down",
    "until",
    "since",
    "earlier",
    "later",
    "rise",
    "rising",
    "rose",
    "risen",
    "fell",
    "grew",
    "voordat",
    "nadat",
    "boven",
    "onder",
    "steeg",
    "gestegen",
    "gedaald",
    "toegenomen",
    "afgenomen",
    "vor",
    "nach",
    "über",
    "unter",
    "stieg",
    "gestiegen",
    "sank",
    "gesunken",
    "avant",
    "après",
    "antes",
    "después",
];

const QUALIFIER_STEMS: &[&str] = &[
    "increas",
    "decreas",
    "rais",
    "lower",
    "reduc",
    "declin",
    "fall",
    "drop",
    "grow",
    "gain",
    "improv",
    "worsen",
    "elevat",
    "diminish",
    "shrink",
    "shrank",
    "doubl",
    "halv",
    "stijg",
    "daal",
    "verhoog",
    "verlaag",
    "verminder",
    "steig",
    "sink",
    "erhöh",
    "senk",
    "verringer",
    "augment",
    "diminu",
    "rédu",
    "baiss",
    "aument",
    "dismin",
];

const CLAUSE_JOINS: &[&str] = &["and", "en", "und", "et", "y"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum WordMatch {
    Apart,
    Turned,
    Carried,
    Quoted,
}

struct Said {
    terms: BTreeSet<String>,
    hedges: BTreeSet<String>,
    turns: BTreeSet<String>,
    negated: bool,
}

impl Said {
    fn of(text: &str) -> Self {
        let (mut hedges, mut turns, mut negated) = (BTreeSet::new(), BTreeSet::new(), false);
        for word in words(text) {
            negated |= negates(&word);
            if HEDGES.contains(&word.as_str()) {
                hedges.insert(word);
            } else if qualifies(&word) {
                turns.insert(without_plural(word));
            }
        }
        Self {
            terms: content_terms(text),
            hedges,
            turns,
            negated,
        }
    }

    fn subject(&self) -> BTreeSet<&String> {
        self.terms
            .iter()
            .filter(|word| !negates(word) && !qualifies(word))
            .collect()
    }

    fn stands_as(&self, held: &Self) -> bool {
        self.negated == held.negated && self.hedges == held.hedges
    }

    fn agrees(&self, held: &Self) -> bool {
        self.stands_as(held) && self.turns == held.turns
    }

    fn shares(&self, held: &Self) -> usize {
        self.subject().intersection(&held.subject()).count()
    }

    fn found_in(&self, held: &Self) -> WordMatch {
        let same = self.agrees(held);
        let subject = self.subject();
        if same && !self.negated && !self.terms.is_empty() && self.terms.is_subset(&held.terms) {
            WordMatch::Carried
        } else if !same && !subject.is_empty() && subject.is_subset(&held.subject()) {
            WordMatch::Turned
        } else {
            WordMatch::Apart
        }
    }
}

fn negates(word: &str) -> bool {
    NEGATORS.contains(&word) || NEGATOR_STEMS.iter().any(|stem| word.starts_with(stem))
}

fn qualifies(word: &str) -> bool {
    HEDGES.contains(&word)
        || QUALIFIERS.contains(&word)
        || QUALIFIER_STEMS.iter().any(|stem| word.starts_with(stem))
}

pub fn match_words(claim: &str, hit: &str) -> WordMatch {
    let said = Said::of(within_cap(claim));
    passages(within_cap(hit))
        .iter()
        .map(|(lead, sentence)| said.found_in(&Said::of(&format!("{lead} {sentence}"))))
        .max()
        .unwrap_or(WordMatch::Apart)
}

pub fn keeps_the_sense(quote: &str, hit: &str) -> bool {
    let read = |text: &str| -> Vec<(Said, String)> {
        passages(text)
            .iter()
            .flat_map(|(lead, sentence)| {
                clauses(sentence)
                    .into_iter()
                    .map(move |clause| format!("{lead} {clause}"))
            })
            .map(|clause| (Said::of(&clause), normalize_claim_span(&clause)))
            .collect()
    };
    let held = read(hit);
    read(quote).into_iter().all(|(said, key)| {
        let most = held.iter().map(|(one, _)| said.shares(one)).max();
        let about = 2 * most.unwrap_or(0) > said.subject().len() || shares_a_span(&key, hit);
        !about
            || held
                .iter()
                .filter(|(one, _)| Some(said.shares(one)) == most)
                .any(|(one, text)| {
                    if holds_words(text, &key) {
                        said.stands_as(one)
                    } else {
                        said.agrees(one)
                    }
                })
    })
}

fn clauses(sentence: &str) -> Vec<&str> {
    let (mut out, mut from) = (Vec::new(), 0);
    for (at, mark) in sentence.match_indices([',', ';']) {
        let next = sentence[at + mark.len()..].split_whitespace().next();
        if mark == ";" || next.is_some_and(|word| CLAUSE_JOINS.contains(&word)) {
            out.push(&sentence[from..at]);
            from = at + mark.len();
        }
    }
    out.push(&sentence[from..]);
    out
}

fn passages(text: &str) -> Vec<(String, String)> {
    let mut parts = vec![(false, String::new())];
    for line in text.lines() {
        let entry = list_entry(line);
        let listed = parts.last().is_some_and(|(listed, _)| *listed);
        if entry.is_some() || (listed && line.trim().is_empty()) {
            parts.push((entry.is_some(), String::new()));
        }
        if let Some((_, part)) = parts.last_mut() {
            part.push_str(entry.unwrap_or(line));
            part.push('\n');
        }
    }
    let mut lead = String::new();
    let mut out = Vec::new();
    for (listed, part) in parts {
        let sentences = split_sentences(&part);
        let next = sentences
            .last()
            .filter(|last| !listed || last.ends_with(':'))
            .cloned();
        let above = if listed { lead.as_str() } else { "" };
        out.extend(
            sentences
                .into_iter()
                .map(|sentence| (above.to_owned(), sentence)),
        );
        lead = next.unwrap_or(lead);
    }
    out
}

fn list_entry(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let number = line.trim_start_matches(|c: char| c.is_ascii_digit());
    if number.len() < line.len() {
        number
            .strip_prefix(". ")
            .or_else(|| number.strip_prefix(") "))
    } else {
        ["- ", "* ", "+ ", "• "]
            .iter()
            .find_map(|mark| line.strip_prefix(mark))
    }
}

fn within_cap(text: &str) -> &str {
    let read = &text[..text.floor_char_boundary(MAX_TERM_BYTES)];
    if read.len() < text.len() {
        read.trim_end_matches(char::is_alphanumeric)
    } else {
        read
    }
}

pub fn content_terms(text: &str) -> BTreeSet<String> {
    words(within_cap(text))
        .filter(|word| {
            !crate::search::PRF_STOPWORDS.contains(&word.as_str())
                && !QUESTION_WORDS.contains(&word.as_str())
        })
        .map(without_plural)
        .collect()
}

pub(super) fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | ','))
        .flat_map(|run| {
            let mut parts: Vec<String> = Vec::new();
            for part in run.split_inclusive(['.', ',']) {
                match parts.last_mut() {
                    Some(last) if joins_a_number(last, part) => last.push_str(part),
                    _ => parts.push(part.to_owned()),
                }
            }
            parts
        })
        .map(|word| word.trim_matches(['.', ',']).to_lowercase())
        .filter(|word| !word.is_empty())
}

fn joins_a_number(before: &str, after: &str) -> bool {
    let mut end = before.chars().rev();
    matches!(end.next(), Some('.' | ','))
        && end.next().is_some_and(|c| c.is_ascii_digit())
        && after.starts_with(|c: char| c.is_ascii_digit())
}

fn without_plural(word: String) -> String {
    if let Some(stem) = word.strip_suffix("ies") {
        return format!("{stem}y");
    }
    if ["ss", "us", "is"].iter().any(|end| word.ends_with(end)) {
        return word;
    }
    match word.strip_suffix('s') {
        Some(stem) if !stem.is_empty() => stem.to_owned(),
        _ => word,
    }
}

pub fn is_capture_record(content: &str) -> bool {
    content.trim_start().starts_with(CAPTURE_PREFIX.trim_end())
}

pub fn same_question(asked: &str, waiting: &str) -> bool {
    let key = |text: &str| match normalize_claim_span(text) {
        words if words.is_empty() => text.trim().to_owned(),
        words => words,
    };
    key(asked) == key(waiting)
}

pub fn filter_capture_records(
    tagged: Vec<(crate::SearchResult, String)>,
) -> (Vec<(crate::SearchResult, String)>, usize) {
    let before = tagged.len();
    let kept: Vec<_> = tagged
        .into_iter()
        .filter(|(hit, _)| !is_capture_record(&hit.content))
        .collect();
    let dropped = before - kept.len();
    (kept, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(text: &str) -> Vec<String> {
        content_terms(text).into_iter().collect()
    }

    #[test]
    fn content_terms_are_what_is_left_of_a_text() {
        assert_eq!(
            terms("What is the capital of Arvendia?"),
            ["arvendia", "capital"]
        );
        assert_eq!(
            terms("How do the STUDIES treat fractures, glass and this virus?"),
            ["fracture", "glass", "study", "treat", "virus"]
        );
        assert_eq!(
            terms("It rose 4.2-fold, to 1,600 mg."),
            ["1,600", "4.2", "fold", "mg", "rose"]
        );
        assert!(terms("What is it?").is_empty());
    }

    #[test]
    fn content_terms_read_no_more_than_their_cap() {
        let long = format!("{}needle thread", "word ".repeat(MAX_TERM_BYTES / 5));
        assert!(long.len() > MAX_TERM_BYTES);
        assert_eq!(terms(&long), ["word"]);
        let one_word = format!("needle {}", "é".repeat(MAX_TERM_BYTES));
        assert_eq!(terms(&one_word), ["needle"]);
    }

    #[test]
    fn the_capture_record_is_not_evidence() {
        let hit = |id: i64, content: &str| {
            (
                crate::SearchResult {
                    id,
                    content: content.to_owned(),
                    ..Default::default()
                },
                "global".to_owned(),
            )
        };
        let capture = format!("{CAPTURE_PREFIX}What is the capital of Arvendia?");
        assert!(is_capture_record(&format!("  {capture}")));
        let (kept, dropped) = filter_capture_records(vec![
            hit(1, &capture),
            hit(2, "The capital of Arvendia is a planned city."),
            hit(3, "He asked an unanswered chat question."),
        ]);
        assert_eq!(dropped, 1);
        assert_eq!(
            kept.iter().map(|(hit, _)| hit.id).collect::<Vec<_>>(),
            [2, 3]
        );
    }
}
