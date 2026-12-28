//! The front door: where a chat message goes, decided before any model runs.
//!
//! The first cut is the coding classifier's own
//! ([`super::chat_route::classify`]). Beyond it, the words that map a message
//! to a path are read from approved `route_example` proposals and never typed
//! here, the way [`super::routing`] reads its queues. A message that no
//! example holds is a memory question, as it was before this module.
//!
//! **Uncertain, defined here and nowhere else.** A turn is uncertain when
//! nothing says which path it takes, or when approved examples of both paths
//! hold the message. It goes to memory and nobody is asked. The one question
//! is the first cut's own: a change to more than one registered project.
//!
//! **The standing ceiling: nothing files an example.** No route accepts the
//! kind, and approving one is refused, so the reader finds none until such a
//! door exists. Until then every turn goes where it went before.

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use super::chat_grounding::words;
use super::chat_interview::RUN_DOMAIN;
use super::chat_route::{ChatRoute, reads_as_question};
use crate::audit::{self, AuditKind, AuditStatus, AuditWriteError};
use crate::config::CHAT_TURN_TIMEOUT_SECS;
use crate::handlers::chat_coding::{CODING_MAX_OUTPUT_TOKENS, CODING_MAX_WALL_SECS};

const EXAMPLE_KIND: &str = "route_example";
const MAX_EXAMPLES: usize = 256;
const MAX_WORKTYPE_BYTES: usize = 64;
/// One interview round: what the answer said, and the next question.
pub const INTERVIEW_ROUND_TOKENS: i64 = 192;

/// The app that started this kernel. A kernel nobody told is `None`, and
/// `None` never gets a wider ceiling than the narrowest edition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edition {
    Mas,
    Direct,
    /// A kernel an organisation runs for itself. No app built here names it.
    Care,
}

impl Edition {
    fn name(self) -> &'static str {
        match self {
            Self::Mas => "mas",
            Self::Direct => "direct",
            Self::Care => "care",
        }
    }
}

/// What a path hands to a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataClass {
    Nothing,
    /// The message together with the passages recall found for it.
    Evidence,
    InterviewAnswers,
    ProjectFiles,
}

/// The highest rung a turn's data may reach. The first two stay on this
/// machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    CodeOnly,
    LocalModel,
    /// A model the organisation pins, on a host it controls.
    OrganisationHost,
    OwnProvider,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Budget {
    pub output_tokens: i64,
    pub seconds: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Chosen,
    FirstCut,
    Example,
    ExamplesDisagree,
    Default,
}

/// What the kernel knows about a message before any model runs.
#[derive(Debug, Clone)]
pub struct Evidence {
    pub first_cut: ChatRoute,
    /// The person already chose a memory answer for this message.
    pub from_memory: bool,
    pub reply_tokens: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontDoor {
    pub path: ChatRoute,
    pub worktype: Option<String>,
    pub tier_ceiling: Tier,
    pub budget: Budget,
    pub reason: Reason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ExamplePath {
    Memory,
    Interview,
}

/// The proposal's content. Coding is not a path an example can name: a run
/// needs a registered project, which only the message itself can say.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Declared {
    text: String,
    path: ExamplePath,
    worktype: Option<String>,
}

/// One approved example: these words, in this order, go this way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Example {
    words: Vec<String>,
    path: ExamplePath,
    worktype: Option<String>,
}

impl Example {
    /// `None` for a declaration that is not one: it is skipped, so that one
    /// bad row does not make every other example unreadable.
    fn read(content: &str) -> Option<Self> {
        let declared: Declared = serde_json::from_str(content).ok()?;
        let words: Vec<String> = words(&declared.text).collect();
        let worktype_reads = declared.worktype.as_ref().is_none_or(|w| {
            !w.is_empty()
                && w.len() <= MAX_WORKTYPE_BYTES
                && w.bytes().all(|b| b.is_ascii_graphic())
        });
        (!words.is_empty() && worktype_reads).then_some(Self {
            words,
            path: declared.path,
            worktype: declared.worktype,
        })
    }

    fn is_held_by(&self, message: &[String]) -> bool {
        message
            .windows(self.words.len())
            .any(|run| run == self.words)
    }
}

/// The approved examples of the chat's own domain, newest first. An example
/// approved in another domain speaks for that domain, not for the chat.
pub fn declared_examples(conn: &Connection) -> rusqlite::Result<Vec<Example>> {
    let mut read = conn.prepare(
        "SELECT content FROM proposals
         WHERE domain = ?1 AND kind = ?2 AND status = 'approved'
         ORDER BY id DESC LIMIT ?3",
    )?;
    let rows = read.query_map(
        params![RUN_DOMAIN, EXAMPLE_KIND, MAX_EXAMPLES as i64],
        |row| row.get::<_, String>(0),
    )?;
    let mut examples = Vec::new();
    for content in rows {
        examples.extend(Example::read(&content?));
    }
    Ok(examples)
}

/// The ceiling for one kind of data in one edition. Only project files in
/// the direct edition may reach the owner's own provider. A care kernel names
/// the organisation's host for all its data and nothing else. The rest, and
/// every kernel that does not know its edition, stays on this machine.
pub fn ceiling(data: DataClass, edition: Option<Edition>) -> Tier {
    match (data, edition) {
        (DataClass::Nothing, _) => Tier::CodeOnly,
        (_, Some(Edition::Care)) => Tier::OrganisationHost,
        (DataClass::ProjectFiles, Some(Edition::Direct)) => Tier::OwnProvider,
        _ => Tier::LocalModel,
    }
}

/// Where the message goes. The person's own answer comes first, then the
/// first cut's clear cases, then the approved examples. A question is a
/// memory question whatever words it holds.
pub fn choose_path(
    message: &str,
    evidence: Evidence,
    examples: &[Example],
    edition: Option<Edition>,
) -> FrontDoor {
    let said: Vec<String> = words(message).collect();
    let held: Vec<&Example> = if reads_as_question(message) {
        Vec::new()
    } else {
        examples.iter().filter(|e| e.is_held_by(&said)).collect()
    };
    let (path, reason) = match evidence.first_cut {
        _ if evidence.from_memory => (ChatRoute::Recall, Reason::Chosen),
        ChatRoute::Recall => by_example(&held),
        clear => (clear, Reason::FirstCut),
    };
    let data = match path {
        ChatRoute::Recall => DataClass::Evidence,
        ChatRoute::Interview => DataClass::InterviewAnswers,
        ChatRoute::Coding { .. } => DataClass::ProjectFiles,
        ChatRoute::Ask { .. } | ChatRoute::Unregistered { .. } => DataClass::Nothing,
    };
    let (output_tokens, seconds) = match data {
        DataClass::Nothing => (0, 0),
        DataClass::Evidence => (evidence.reply_tokens, CHAT_TURN_TIMEOUT_SECS),
        DataClass::InterviewAnswers => (INTERVIEW_ROUND_TOKENS, CHAT_TURN_TIMEOUT_SECS),
        DataClass::ProjectFiles => (CODING_MAX_OUTPUT_TOKENS as i64, CODING_MAX_WALL_SECS),
    };
    FrontDoor {
        worktype: worktype_of(&path, &held),
        tier_ceiling: ceiling(data, edition),
        budget: Budget {
            output_tokens,
            seconds,
        },
        path,
        reason,
    }
}

fn by_example(held: &[&Example]) -> (ChatRoute, Reason) {
    let says = |path| held.iter().any(|e| e.path == path);
    match (says(ExamplePath::Memory), says(ExamplePath::Interview)) {
        (true, true) => (ChatRoute::Recall, Reason::ExamplesDisagree),
        (false, true) => (ChatRoute::Interview, Reason::Example),
        (true, false) => (ChatRoute::Recall, Reason::Example),
        (false, false) => (ChatRoute::Recall, Reason::Default),
    }
}

/// The kind of work a case is, when the examples that hold it name one kind.
fn worktype_of(path: &ChatRoute, held: &[&Example]) -> Option<String> {
    if *path != ChatRoute::Interview {
        return None;
    }
    let mut named = held.iter().filter_map(|e| e.worktype.as_deref());
    let first = named.next()?;
    named.all(|other| other == first).then(|| first.to_owned())
}

impl FrontDoor {
    /// What the audit row is told. A path is told by its name alone: its
    /// fields can repeat the message.
    fn audit_detail(&self, edition: Option<Edition>) -> String {
        serde_json::json!({
            "event": "chat_route",
            "path": self.path.name(),
            "worktype": self.worktype,
            "tier_ceiling": self.tier_ceiling,
            "budget": self.budget,
            "reason": self.reason,
            "edition": edition.map_or("unknown", Edition::name),
        })
        .to_string()
    }
}

/// Puts the decision on record. The caller asks no model until this returns.
pub fn record_route(
    conn: &Connection,
    actor: &str,
    message: &str,
    door: &FrontDoor,
    edition: Option<Edition>,
) -> Result<i64, AuditWriteError> {
    write_row(conn, actor, message, &door.audit_detail(edition))
}

/// Whether a turn's text reached a model outside this machine, when it did
/// or when nobody can say that it did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LeftDevice {
    Yes,
    Perhaps,
}

/// Marks such a turn, beside the row that decided it.
pub fn record_left_device(
    conn: &Connection,
    actor: &str,
    message: &str,
    tier_ceiling: Tier,
    left: LeftDevice,
) -> Result<i64, AuditWriteError> {
    let detail = serde_json::json!({
        "event": "chat_left_device",
        "left": left,
        "tier_ceiling": tier_ceiling,
    });
    write_row(conn, actor, message, &detail.to_string())
}

fn write_row(
    conn: &Connection,
    actor: &str,
    message: &str,
    detail: &str,
) -> Result<i64, AuditWriteError> {
    audit::record_tenant_checked(
        conn,
        AuditKind::Chat,
        actor,
        &audit::hash(message),
        AuditStatus::Ok,
        detail,
        audit::DEFAULT_TENANT,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::chat_route::{RegisteredProject, classify};

    const REPLY: i64 = 512;

    fn project(name: &str) -> RegisteredProject {
        RegisteredProject {
            name: name.to_owned(),
            root: format!("/tmp/{}", name.replace(' ', "-")),
        }
    }

    fn garden() -> Vec<RegisteredProject> {
        vec![project("garden log"), project("brain server")]
    }

    fn seen(first_cut: ChatRoute) -> Evidence {
        Evidence {
            first_cut,
            from_memory: false,
            reply_tokens: REPLY,
        }
    }

    fn door(message: &str, examples: &[Example]) -> FrontDoor {
        let first_cut = classify(message, None, &garden());
        choose_path(message, seen(first_cut), examples, None)
    }

    fn store() -> Connection {
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut conn = Connection::open_in_memory().expect("open");
        crate::migration::run_migration(&mut conn, crate::config::DB_MMAP_SIZE_MIB)
            .expect("migrate");
        conn
    }

    fn file(conn: &Connection, kind: &str, status: &str, domain: &str, content: &str) {
        conn.execute(
            "INSERT INTO proposals(kind, content, novelty, status, created_at, domain)
             VALUES (?1, ?2, 0.5, ?3, 0, ?4)",
            params![kind, content, status, domain],
        )
        .expect("a proposal");
    }

    fn approved(contents: &[&str]) -> Vec<Example> {
        let conn = store();
        for content in contents {
            file(&conn, EXAMPLE_KIND, "approved", "global", content);
        }
        declared_examples(&conn).expect("the examples read")
    }

    const STUCK: &str = r#"{"text":"printer is stuck","path":"interview","worktype":"incident"}"#;

    /// Everyday messages in the app's five languages, questions and
    /// statements, some with words that sound like trouble or like work.
    const ORDINARY: [&str; 25] = [
        "where did I put the spare key",
        "the spare key is in the blue drawer now",
        "my printer is stuck again",
        "add milk to the list for Friday",
        "Anna's birthday is the third of May",
        "waar heb ik de reservesleutel gelegd",
        "de reservesleutel ligt nu in de blauwe la",
        "mijn printer loopt steeds vast",
        "zet melk op de lijst voor vrijdag",
        "wat weet je nog over de vakantie in Zeeland?",
        "wo habe ich den Ersatzschlüssel hingelegt",
        "der Ersatzschlüssel liegt jetzt in der blauen Schublade",
        "mein Drucker hängt schon wieder",
        "setz Milch auf die Liste für Freitag",
        "was weißt du noch über den Urlaub an der Nordsee?",
        "où ai-je mis la clé de secours",
        "la clé de secours est maintenant dans le tiroir bleu",
        "mon imprimante est encore bloquée",
        "ajoute du lait à la liste de vendredi",
        "que sais-tu encore des vacances en Bretagne ?",
        "dónde puse la llave de repuesto",
        "la llave de repuesto está ahora en el cajón azul",
        "mi impresora se ha atascado otra vez",
        "pon leche en la lista del viernes",
        "¿qué recuerdas de las vacaciones en Asturias?",
    ];

    #[test]
    fn an_ordinary_message_goes_to_memory_while_nothing_is_declared() {
        for message in ORDINARY {
            let door = door(message, &[]);
            assert_eq!(door.path, ChatRoute::Recall, "{message}");
            assert_eq!(door.reason, Reason::Default, "{message}");
        }
    }

    /// Nothing says which path, or two approved examples say two things.
    #[test]
    fn an_uncertain_turn_goes_to_memory_and_is_never_asked_about() {
        let torn = approved(&[STUCK, r#"{"text":"stuck again","path":"memory"}"#]);
        let message = "my printer is stuck again";
        for (examples, reason) in [
            (&[][..], Reason::Default),
            (&torn[..], Reason::ExamplesDisagree),
        ] {
            let door = door(message, examples);
            assert_eq!(door.path, ChatRoute::Recall, "{reason:?}");
            assert_eq!(door.reason, reason);
            assert_eq!(door.worktype, None);
        }
    }

    /// The one question that was there before: a change is asked for, and the
    /// message names more than one registered project.
    #[test]
    fn only_a_change_to_two_named_projects_is_asked_about() {
        let two = "fix the parser in garden log and brain server";
        let asked = door(two, &[]);
        let candidates = garden();
        assert_eq!(asked.path, ChatRoute::Ask { candidates });
        assert_eq!(asked.tier_ceiling, Tier::CodeOnly, "it asks no model");
        assert_eq!(asked.budget.output_tokens, 0);
        for message in ORDINARY.iter().chain(&[
            two,
            "fix the parser in the garden log",
            "refactor ~/Documents/thing",
        ]) {
            assert_eq!(
                door(message, &[]).path,
                classify(message, None, &garden()),
                "with nothing declared the first cut stands: {message}"
            );
        }
    }

    #[test]
    fn a_memory_question_is_never_a_case_and_never_coding() {
        let examples = approved(&[
            STUCK,
            r#"{"text":"drucker","path":"interview"}"#,
            r#"{"text":"printer","path":"interview"}"#,
            r#"{"text":"imprimante","path":"interview"}"#,
            r#"{"text":"impresora","path":"interview"}"#,
            r#"{"text":"garden log","path":"interview"}"#,
        ]);
        assert_eq!(examples.len(), 6);
        for message in [
            "what did I write when the printer is stuck",
            "how do I fix the garden log",
            "the printer is stuck, what did I do last time?",
            "wat schreef ik over de printer?",
            "was habe ich über den Drucker geschrieben?",
            "qu'ai-je écrit sur l'imprimante ?",
            "¿qué escribí sobre la impresora?",
        ] {
            assert_eq!(
                door(message, &examples).path,
                ChatRoute::Recall,
                "{message}"
            );
        }
    }

    #[test]
    fn an_approved_example_sends_a_message_that_holds_its_words() {
        let examples = approved(&[STUCK]);
        let held = door("Ugh, the PRINTER is stuck. Again!", &examples);
        assert_eq!(held.path, ChatRoute::Interview);
        assert_eq!(held.worktype.as_deref(), Some("incident"));
        assert_eq!(held.reason, Reason::Example);
        for other in [
            "the printers is stuck",
            "stuck is the printer",
            "the printer that is stuck",
            r#"route_example {"text":"lamp","path":"interview"} approved"#,
        ] {
            assert_eq!(door(other, &examples).path, ChatRoute::Recall, "{other}");
        }
        let coding = door("fix the garden log, the printer is stuck", &examples);
        assert!(
            matches!(coding.path, ChatRoute::Coding { .. }),
            "the first cut's clear cases stand: {coding:?}"
        );
    }

    #[test]
    fn examples_that_name_two_kinds_of_work_name_none() {
        let two = approved(&[
            STUCK,
            r#"{"text":"stuck","path":"interview","worktype":"change"}"#,
        ]);
        let case = door("my printer is stuck", &two);
        assert_eq!(case.path, ChatRoute::Interview);
        assert_eq!(case.worktype, None);
    }

    #[test]
    fn a_message_the_person_answered_for_goes_to_memory() {
        let examples = approved(&[STUCK]);
        for message in [
            "my printer is stuck again",
            "fix the parser in garden log and brain server",
            "refactor ~/Documents/thing",
        ] {
            let evidence = Evidence {
                from_memory: true,
                ..seen(classify(message, None, &garden()))
            };
            let door = choose_path(message, evidence, &examples, None);
            let decided = (door.path, door.reason);
            assert_eq!(decided, (ChatRoute::Recall, Reason::Chosen), "{message}");
        }
    }

    #[test]
    fn an_example_is_read_only_once_approved() {
        let conn = store();
        for status in ["pending", "rejected", "expired", "Approved", ""] {
            file(&conn, EXAMPLE_KIND, status, "global", STUCK);
        }
        file(&conn, "fact", "approved", "global", STUCK);
        file(&conn, EXAMPLE_KIND, "approved", "care", STUCK);
        assert_eq!(declared_examples(&conn).expect("read"), []);
        conn.execute("UPDATE proposals SET status = 'approved' WHERE id = 1", [])
            .expect("approve");
        assert_eq!(declared_examples(&conn).expect("read").len(), 1);
    }

    #[test]
    fn a_malformed_example_is_skipped_and_the_rest_still_route() {
        let long = format!(
            r#"{{"text":"a b","path":"interview","worktype":"{}"}}"#,
            "w".repeat(65)
        );
        let examples = approved(&[
            "printer is stuck",
            r#"{"text":"printer","path":"coding"}"#,
            r#"{"text":"printer","path":"queue"}"#,
            r#"{"text":"printer"}"#,
            r#"{"text":" ?! ","path":"interview"}"#,
            r#"{"text":"printer","path":"interview","worktype":"two words"}"#,
            r#"{"text":"printer","path":"interview","tier_ceiling":"own_provider"}"#,
            &long,
            STUCK,
        ]);
        assert_eq!(examples.len(), 1, "{examples:?}");
        assert_eq!(
            door("the printer is stuck", &examples).path,
            ChatRoute::Interview
        );

        let many: Vec<String> = (0..300)
            .map(|n| format!(r#"{{"text":"lamp {n}","path":"interview"}}"#))
            .collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert_eq!(approved(&many).len(), MAX_EXAMPLES, "the read is bounded");
    }

    const EDITIONS: [Option<Edition>; 4] = [
        None,
        Some(Edition::Mas),
        Some(Edition::Direct),
        Some(Edition::Care),
    ];

    #[test]
    fn the_tier_ceiling_follows_the_edition_and_the_data_class() {
        for (edition, files) in EDITIONS.into_iter().zip([
            Tier::LocalModel,
            Tier::LocalModel,
            Tier::OwnProvider,
            Tier::OrganisationHost,
        ]) {
            assert_eq!(
                ceiling(DataClass::ProjectFiles, edition),
                files,
                "{edition:?}"
            );
            assert_eq!(ceiling(DataClass::Nothing, edition), Tier::CodeOnly);
            let message = "fix the parser in the garden log";
            let coding = choose_path(
                message,
                seen(classify(message, None, &garden())),
                &[],
                edition,
            );
            assert_eq!(coding.tier_ceiling, files, "{edition:?}");
        }
    }

    #[test]
    fn interview_answers_and_evidence_never_rise_above_their_ceiling() {
        let examples = approved(&[STUCK]);
        for edition in EDITIONS {
            let highest = match edition {
                Some(Edition::Care) => Tier::OrganisationHost,
                _ => Tier::LocalModel,
            };
            for data in [DataClass::Evidence, DataClass::InterviewAnswers] {
                assert_eq!(ceiling(data, edition), highest, "{edition:?} {data:?}");
            }
            for message in ["where is the spare key", "the printer is stuck"] {
                let door = choose_path(message, seen(ChatRoute::Recall), &examples, edition);
                assert_eq!(door.tier_ceiling, highest, "{edition:?} {message}");
            }
        }
    }

    /// The owner's own provider can be anyone's host, and a model on this
    /// machine is not one the organisation pinned.
    #[test]
    fn a_care_kernel_names_only_the_organisations_own_host() {
        for (data, highest) in [
            (DataClass::Nothing, Tier::CodeOnly),
            (DataClass::Evidence, Tier::OrganisationHost),
            (DataClass::InterviewAnswers, Tier::OrganisationHost),
            (DataClass::ProjectFiles, Tier::OrganisationHost),
        ] {
            assert_eq!(ceiling(data, Some(Edition::Care)), highest, "{data:?}");
            for other in [None, Some(Edition::Mas), Some(Edition::Direct)] {
                assert_ne!(ceiling(data, other), Tier::OrganisationHost, "{other:?}");
            }
        }
    }

    #[test]
    fn the_budget_is_the_one_the_turn_runs_under() {
        let memory = door("where is the spare key", &[]);
        assert_eq!(memory.budget.output_tokens, REPLY);
        assert_eq!(memory.budget.seconds, crate::config::CHAT_TURN_TIMEOUT_SECS);
        let round = door("the printer is stuck", &approved(&[STUCK]));
        assert_eq!(round.budget.output_tokens, INTERVIEW_ROUND_TOKENS);
        const { assert!(INTERVIEW_ROUND_TOKENS < 200) };
        let run = crate::handlers::chat_coding::coding_envelope();
        let coding = door("fix the parser in the garden log", &[]).budget;
        assert_eq!(
            coding.output_tokens,
            i64::try_from(run.max_output_tokens).unwrap()
        );
        assert_eq!(coding.seconds, run.max_wall.as_secs());
    }

    #[test]
    fn the_audit_row_is_told_a_hash_and_never_the_text() {
        let conn = store();
        let message = "fix ~/Documents/zebra now";
        let door = door(message, &[]);
        assert!(matches!(door.path, ChatRoute::Unregistered { .. }));
        for door in [
            &door,
            &self::door("fix the parser in the garden log", &[]),
            &self::door("fix the parser in garden log and brain server", &[]),
        ] {
            let detail = door.audit_detail(Some(Edition::Direct));
            for word in ["zebra", "garden", "server", "parser", "/tmp"] {
                assert!(!detail.contains(word), "{detail}");
            }
        }
        for (edition, told) in EDITIONS
            .into_iter()
            .zip(["unknown", "mas", "direct", "care"])
        {
            let detail: serde_json::Value =
                serde_json::from_str(&door.audit_detail(edition)).expect("json");
            assert_eq!(detail["edition"], told);
        }
        let row = record_route(&conn, "ana", message, &door, None).expect("the row");
        let (kind, actor, target, detail): (String, String, String, String) = conn
            .query_row(
                "SELECT kind, actor, target_hash, detail_hash FROM audit_events WHERE id = ?1",
                [row],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .expect("read back");
        assert_eq!((kind.as_str(), actor.as_str()), ("chat", "ana"));
        assert_eq!(target, audit::hash(&audit::hash(message)));
        assert_eq!(detail, audit::hash(&door.audit_detail(None)));
    }

    #[test]
    fn a_full_store_takes_no_decision_row_and_says_so() {
        let conn = store();
        let pages: i64 = conn
            .query_row("PRAGMA page_count", [], |row| row.get(0))
            .expect("the size");
        conn.query_row(&format!("PRAGMA max_page_count = {pages}"), [], |_| Ok(()))
            .expect("no room to grow");
        let door = door("where is the spare key", &[]);
        let full =
            (0..5000).find_map(|n| record_route(&conn, "ana", &format!("{n}"), &door, None).err());
        assert!(full.is_some(), "a store that cannot grow refuses the row");
        assert!(conn.is_autocommit(), "nothing is left half written");
    }

    /// The production half of a source file, without its comments.
    fn production(src: &str) -> String {
        let end = src.find("#[cfg(test)]").unwrap_or(src.len());
        src[..end]
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The shapes a typed table takes: a word matched to a path, a list of
    /// words, or a path named on the same line as a word.
    fn typed_table(src: &str) -> Option<&str> {
        src.lines().find(|line| {
            let arm = line.trim_start().starts_with('"') && line.contains("=>");
            let list = line.contains("[&str") || line.contains("[\"");
            let names_a_path = line.contains("ChatRoute::") || line.contains("ExamplePath::");
            let looks_for_a_word = line.contains("contains(\"")
                || line.contains("starts_with(\"")
                || line.contains("== \"");
            arm || list || looks_for_a_word || (names_a_path && line.contains('"'))
        })
    }

    #[test]
    fn the_front_door_holds_no_intent_to_path_table() {
        for planted in [
            r#"    "broken" => ChatRoute::Interview,"#,
            r#"    ChatRoute::Interview => "broken","#,
            r#"const SYMPTOMS: [&str; 2] = ["#,
            r#"    if message.contains("stuck") {"#,
            r#"    for word in ["stuck", "slow"] {"#,
        ] {
            assert!(typed_table(planted).is_some(), "the scan misses {planted}");
        }
        let src = production(include_str!("front_door.rs"));
        assert!(src.contains("fn choose_path("), "the scan sees the module");
        assert_eq!(typed_table(&src), None);
    }

    #[test]
    fn no_generative_model_is_called_on_the_route_path() {
        let handler = production(include_str!("../handlers/chat_coding.rs"));
        let from = handler
            .find("pub(crate) async fn front_door(")
            .expect("the handler that decides");
        let to = handler[from..]
            .find("async fn discard_worktree(")
            .expect("the end of the route path");
        let door = production(include_str!("front_door.rs"));
        let first_cut = production(include_str!("chat_route.rs"));
        for (part, src) in [
            ("the door", door.as_str()),
            ("the first cut", first_cut.as_str()),
            ("the handler", &handler[from..from + to]),
        ] {
            for asks in [
                "bridge",
                "rovider::",
                "classify_route",
                ".turn(",
                "embed",
                "http",
            ] {
                assert!(!src.contains(asks), "{part} reaches for {asks}");
            }
        }
        let turn = production(include_str!("../handlers/chat.rs"));
        let decided = turn.find("chat_coding::front_door(").expect("the call");
        let bridge = turn.find("bridge_afm::chat_bridge()").expect("the bridge");
        assert!(decided < bridge, "the door comes before the bridge");
    }
}
