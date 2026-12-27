use std::collections::BTreeSet;

pub const CAPTURE_PREFIX: &str = "Unanswered chat question (abstention capture for human review): ";
pub const CAPTURE_REF: &str = "chat-abstention";
pub const MAX_TERM_BYTES: usize = 16 * 1024;

const QUESTION_WORDS: &[&str] = &[
    "what", "which", "who", "whom", "whose", "when", "where", "why", "how",
];

const NEGATIONS: &[&str] = &[
    "no", "not", "never", "none", "nor", "neither", "nobody", "nothing", "nowhere", "without",
    "cannot", "t", "geen", "niet", "nooit", "niemand", "niets", "noch", "zonder", "nicht", "kein",
    "keine", "keinen", "keinem", "keiner", "keines", "nie", "niemals", "nichts", "ohne", "ne",
    "pas", "non", "aucun", "aucune", "jamais", "rien", "ni", "sans", "nunca", "ningún", "ninguna",
    "ninguno", "nada", "sin",
];

pub fn words_carry(claim: &str, hit: &str) -> bool {
    if words(within_cap(claim)).any(|word| NEGATIONS.contains(&word.as_str())) {
        return false;
    }
    let wanted = content_terms(claim);
    !wanted.is_empty() && wanted.is_subset(&content_terms(hit))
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
        .map(singular)
        .collect()
}

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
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

fn singular(word: String) -> String {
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
    let key = |text: &str| match super::chat_support::normalize_claim_span(text) {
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
