//! The chat route classifier (the coding path in one conversation, stage
//! C1): a PURE function from the user's message to a path, decided by the
//! kernel before any model runs. No model call, no I/O, no SQL.
//!
//! THE LAW (note 02 §3, plan 14):
//! - Recall is the DEFAULT. The failure mode of a wrong default is a
//!   memory answer to a coding request, never a file edit in answer to a
//!   question.
//! - The coding shape is BOTH: an imperative about changing files AND a
//!   named registered project. Either alone is not coding.
//! - A tie ASKS. When the coding shape is present but the project is
//!   ambiguous, the classifier returns Ask and the kernel phrases one
//!   plain question in the transcript.
//! - A path that is not registered is Unregistered, never searched for.
//!
//! The first classifier is keyword-plus-shape, deterministic and
//! auditable. A guided classifier is an upgrade only if this one
//! measurably fails; that is stage C4's measurement, not a premise.

use serde::Serialize;

/// A project a coding run may touch: registered by the operator in
/// Settings (stage C4); nothing is discovered and the list is empty on a
/// fresh install, so with no registration every message is a memory
/// question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RegisteredProject {
    /// The name the user sees and may type ("the garden log project").
    pub name: String,
    /// The absolute root the run's worktree is cut from.
    pub root: String,
}

/// The path a message takes. `Ask` carries the projects it is between, in
/// the order the user registered them, so the kernel's question can name
/// them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "path", rename_all = "snake_case")]
pub enum ChatRoute {
    /// A memory question: the existing chat spine, untouched.
    Recall,
    /// A coding request against a registered project.
    Coding { project: RegisteredProject },
    /// The message reads as coding, but the project is ambiguous. The
    /// kernel asks one plain question; nothing runs until the answer.
    Ask { candidates: Vec<RegisteredProject> },
    /// The message names a root that is not registered. Refused by name at
    /// the route (stage C2); the classifier only reports it.
    Unregistered { named: String },
    /// A problem to work through with questions. [`classify`] never returns
    /// it: only an approved example can choose it.
    Interview,
}

impl ChatRoute {
    /// The path's name on the wire.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Recall => "recall",
            Self::Coding { .. } => "coding",
            Self::Ask { .. } => "ask",
            Self::Unregistered { .. } => "unregistered",
            Self::Interview => "interview",
        }
    }
}

/// The imperative verbs that mark a message as a request to CHANGE files,
/// matched on word boundaries at any case. A question ABOUT code ("what
/// does this function do?") carries none of these as commands.
const IMPERATIVES: [&str; 14] = [
    "fix",
    "add",
    "write",
    "change",
    "refactor",
    "remove",
    "delete",
    "rename",
    "implement",
    "update",
    "create",
    "build",
    "run",
    "extract",
];

/// Words that mark a message as a QUESTION even when an imperative verb is
/// present ("how do I fix a leaking tap?" is a question about taps, not an
/// instruction to edit files).
const QUESTION_MARKERS: [&str; 6] = ["what ", "how ", "why ", "explain", "tell me", "?"];

fn normalised(message: &str) -> String {
    format!(" {} ", message.to_lowercase())
}

/// A word-boundary match that treats any non-alphanumeric character as a
/// boundary, so "brain server's" contains the name "brain server": the
/// possessive ends the name, it does not change it.
fn contains_phrase(message: &str, phrase: &str) -> bool {
    let text = normalised(message);
    let needle = phrase.trim().to_lowercase();
    if needle.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(at) = text[start..].find(&needle) {
        let at = start + at;
        let before_ok = at == 0
            || !text[..at]
                .chars()
                .next_back()
                .is_some_and(|c: char| c.is_ascii_alphanumeric());
        let end = at + needle.len();
        let after_ok = !text[end..]
            .chars()
            .next()
            .is_some_and(|c: char| c.is_ascii_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        // Step past the whole first character of the hit, never one byte
        // into a multibyte one.
        start = at + text[at..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// Is the message an imperative about changing files? True only when an
/// imperative verb is present AND no question marker dominates it.
fn reads_as_imperative(message: &str) -> bool {
    let imperative = IMPERATIVES.iter().any(|v| contains_phrase(message, v));
    if !imperative {
        return false;
    }
    let question = QUESTION_MARKERS.iter().any(|q| contains_phrase(message, q));
    !question
}

/// Does the message ask something? Wider than the coding classifier's own
/// test, which needs a space before a question mark.
pub(super) fn reads_as_question(message: &str) -> bool {
    message.contains('?') || QUESTION_MARKERS.iter().any(|q| contains_phrase(message, q))
}

/// The project the message names, among the registered ones: by name
/// (case-insensitive, on word boundaries) or by a path segment equal to
/// the root's final component.
fn named_project<'a>(
    message: &str,
    projects: &'a [RegisteredProject],
) -> Vec<&'a RegisteredProject> {
    projects
        .iter()
        .filter(|p| {
            let leaf = p
                .root
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or_default();
            contains_phrase(message, &p.name) || contains_phrase(message, leaf)
        })
        .collect()
}

/// THE CLASSIFIER. Pure; pinned by the truth table beside it.
pub fn classify(
    message: &str,
    prior_coding_project: Option<&str>,
    projects: &[RegisteredProject],
) -> ChatRoute {
    // A follow-up inside a coding conversation stays on the coding path
    // even without a repeated project name: "and add a test" is a coding
    // instruction, while a bare question ("what did you find?") falls back
    // to recall.
    if let Some(project_name) = prior_coding_project
        && let Some(project) = projects.iter().find(|p| p.name == *project_name)
        && reads_as_imperative(message)
    {
        return ChatRoute::Coding {
            project: project.clone(),
        };
    }

    if !reads_as_imperative(message) {
        return ChatRoute::Recall;
    }

    let named = named_project(message, projects);
    match named.len() {
        0 => {
            // The coding shape names no registered project. If the message
            // names a path-like token that matches nothing, that is
            // Unregistered; a bare imperative with no project at all is a
            // question the recall path can answer (the default law).
            let path_like = message
                .split_whitespace()
                .any(|word| word.contains('/') || word.starts_with('~'));
            if path_like {
                let named = message
                    .split_whitespace()
                    .find(|word| word.contains('/') || word.starts_with('~'))
                    .unwrap_or_default()
                    .to_owned();
                ChatRoute::Unregistered { named }
            } else {
                ChatRoute::Recall
            }
        }
        1 => ChatRoute::Coding {
            project: named[0].clone(),
        },
        _ => ChatRoute::Ask {
            candidates: named.into_iter().cloned().collect(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn projects() -> Vec<RegisteredProject> {
        vec![
            RegisteredProject {
                name: "garden log".to_owned(),
                root: "/Users/op/Sites/garden-log".to_owned(),
            },
            RegisteredProject {
                name: "brain server".to_owned(),
                root: "/Users/op/Sites/brain-server".to_owned(),
            },
        ]
    }

    /// THE DEFAULT LAW: a question is recall, whatever code words it
    /// carries. The failure mode of a wrong default is a file edit in
    /// answer to a question.
    #[test]
    fn questions_are_recall_even_when_they_mention_code() {
        let p = projects();
        for message in [
            "what does this function do?",
            "how do I fix a leaking tap?",
            "why does the build fail on sundays?",
            "tell me about the refactor we discussed",
            "what is the garden log for?",
        ] {
            assert_eq!(
                classify(message, None, &p),
                ChatRoute::Recall,
                "{message:?} is a question, never a file edit"
            );
        }
    }

    /// THE CODING SHAPE: an imperative AND a named registered project.
    #[test]
    fn an_imperative_with_a_registered_project_is_coding() {
        let p = projects();
        for message in [
            "fix the parser in the garden log",
            "add a test to brain server",
            "refactor brain server's read path",
            "in brain server, remove the unused import",
        ] {
            assert!(
                matches!(classify(message, None, &p), ChatRoute::Coding { .. }),
                "{message:?} is a coding request: {message}"
            );
        }
    }

    /// A bare imperative with NO project at all is recall: the default law.
    /// The recall path answers it; nothing is edited on a guess.
    #[test]
    fn an_imperative_without_a_project_is_recall() {
        let p = projects();
        assert_eq!(classify("fix the parser", None, &p), ChatRoute::Recall);
        assert_eq!(classify("add a test", None, &p), ChatRoute::Recall);
    }

    /// A path that is not registered is Unregistered, never searched for.
    #[test]
    fn an_unregistered_path_is_named_not_searched() {
        let p = projects();
        assert_eq!(
            classify("fix /etc/passwd permissions", None, &p),
            ChatRoute::Unregistered {
                named: "/etc/passwd".to_owned()
            }
        );
        assert_eq!(
            classify("refactor ~/Documents/thing", None, &p),
            ChatRoute::Unregistered {
                named: "~/Documents/thing".to_owned()
            }
        );
    }

    /// A tie asks: two registered projects named, one imperative.
    #[test]
    fn two_named_projects_ask() {
        let p = projects();
        let route = classify("fix the parser in garden log and brain server", None, &p);
        match route {
            ChatRoute::Ask { candidates } => {
                assert_eq!(candidates.len(), 2, "{candidates:?}");
            }
            other => panic!("a tie must ask, got {other:?}"),
        }
    }

    /// A FOLLOW-UP inside a coding conversation stays on the coding path
    /// without a repeated project name, while a bare question falls back
    /// to recall.
    #[test]
    fn a_follow_up_stays_on_the_coding_path_until_it_becomes_a_question() {
        let p = projects();
        assert_eq!(
            classify("and add a test", Some("garden log"), &p),
            ChatRoute::Coding {
                project: RegisteredProject {
                    name: "garden log".to_owned(),
                    root: "/Users/op/Sites/garden-log".to_owned(),
                }
            }
        );
        assert_eq!(
            classify("what did you change?", Some("garden log"), &p),
            ChatRoute::Recall
        );
    }

    /// Case and word boundaries: "brain server" inside another word does
    /// not count, and case does not matter.
    #[test]
    fn matching_is_case_insensitive_on_word_boundaries() {
        let p = projects();
        assert!(
            matches!(
                classify("Fix BRAIN SERVER now", None, &p),
                ChatRoute::Coding { .. }
            ),
            "case does not matter"
        );
        assert_eq!(
            classify("explain the brainserver concept", None, &p),
            ChatRoute::Recall,
            "a word that CONTAINS a project name is not the project"
        );
    }

    /// An empty registration list: every message is recall, forever. The
    /// fresh-install law.
    #[test]
    fn with_no_registered_projects_everything_is_recall() {
        let p: Vec<RegisteredProject> = vec![];
        for message in [
            "fix brain server",
            "add a test to the garden log",
            "refactor everything",
        ] {
            assert_eq!(classify(message, None, &p), ChatRoute::Recall, "{message}");
        }
    }

    /// A project name that starts with a multibyte character never panics
    /// the matcher: a first hit that fails the boundary check must step
    /// past the whole character, not one byte into it.
    #[test]
    fn a_non_ascii_name_never_panics_the_matcher() {
        assert!(
            !contains_phrase("xété", "été"),
            "a hit inside a word is no match"
        );
        assert!(contains_phrase("xété fix été please", "été"));
    }
}
