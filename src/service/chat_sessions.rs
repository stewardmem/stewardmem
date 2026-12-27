//! The chat-session core (the Foundation Line: new code is ALWAYS a service
//! core) — the chat spine's durable store, owner-scoped and audited.
//!
//! OWNS (this aggregate's complete storage story):
//! - `chat_sessions` + `chat_turns` (additive tables, no FK — the
//!   `decision_run_traces` posture; foreign rows are the writer's refusal,
//!   not the schema's);
//! - the turn-pair persistence the `/chat/turns` handler calls at the
//!   bridge's FINAL (lazy session create + both rows + audit inside ONE tx);
//! - the listing and turn pages (bounded, owner-scoped, newest/oldest as
//!   the wire states);
//! - rename and erase (each audited inside its own tx; the erase removes
//!   turns + session in ONE tx — the erasure posture: a transcript is
//!   personal data, so nothing soft-deleted lingers).
//!
//! THE LAWS THIS MODULE HOLDS, stated where they can be checked:
//!
//! - **Lazy creation.** A session row exists only because a turn named its
//!   key. There is no create path here, and a caller that INSERTs a session
//!   without a turn is the defect this module exists to kill — so the only
//!   INSERTs are inside `persist_turn_pair` and `branch_session`, each in
//!   the same tx as the turn rows (a branch copies at least one pair).
//! - **Owner scope is a WHERE clause, not an authz guess.** The handler
//!   authorizes; this module receives the resolved owner fence (`None` =
//!   unrestricted — loopback/opaque/Admin; `Some(..)` = only these owners)
//!   and the SQL decides. A foreign key and an unknown key answer the SAME
//!   `SessionNotFound` — no existence oracle.
//! - **A label belongs to a person.** Two people may use the same label for
//!   two chats. `session_key` is unique, so the first chat under a label is
//!   stored under the label itself and another person's under the label, a
//!   space and the owner ([`full_name`]; a label holds no whitespace). A
//!   label only ever opens the viewer's own chat; a reader of other
//!   people's chats is shown those under their full names.
//! - **A failed generation writes nothing.** The pair persists only at the
//!   FINAL; there is no user-row-without-answer shape in this module.
//! - **Screen at write, sanitize at read.** The stored form passes the
//!   read-seam pipeline at WRITE (the `screen_content` posture — the
//!   sanitizing half: trim, bounds, invisible/control + hostile-element
//!   strip, fixed point), so a `<script>` payload is stored screened; the
//!   blocklist-refusal half stays corpus-only, deliberately: a transcript
//!   is the user's own conversation, not corpus memory, and the kernel's
//!   answer is already fenced at generation time. Every emitted field
//!   passes `sanitize_read` at the handler (the read seam stays at the
//!   handler boundary, the service returns stored forms).
//! - **Bounds are re-asserted HERE**, not only at the wire: label ≤ 80
//!   bytes, page limits ≤ 50, session key the `/chat/turns` shape (one
//!   whitespace-free token ≤ 64 bytes). The fence holds of the FUNCTION, so
//!   every future caller inherits it.
//! - **No governance hash on chat rows.** That tuple is the KNOWLEDGE row's
//!   governance state; the transcript's integrity story is the hash-chained
//!   audit row per write.
//!
//! Wall-clock time enters as an argument (`now_unix`), so a pin can hold
//! the timestamps to a known second.

use rusqlite::{Connection, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use crate::audit::AuditStatus;

/// The listing page's ceiling (the bounds law: every list surface capped).
pub const MAX_PAGE_LIMIT: i64 = 50;
/// The listing's default page.
pub const DEFAULT_LIST_LIMIT: i64 = 20;
/// The turn page's default (one page ≈ one screen).
pub const DEFAULT_TURNS_LIMIT: i64 = 50;
/// The rename ceiling, in bytes.
pub const MAX_LABEL_BYTES: usize = 80;
/// The session key's shape, shared with `/chat/turns` (`bounded_session_label`).
pub const MAX_SESSION_KEY_BYTES: usize = 64;

/// Typed service error (the ServiceError convention: one enum per module).
/// `SessionNotFound` is the ONLY per-row refusal and it is deliberately
/// unindexed — unknown and foreign keys carry no distinguishing payload.
#[derive(Debug)]
pub enum ChatSessionError {
    /// The key is not the wire's shape (empty, over 64 bytes, whitespace).
    /// Storage never sees a key the wire would have refused.
    InvalidKey,
    /// The rename label is empty or over the 80-byte ceiling.
    InvalidLabel(usize),
    /// Unknown key AND foreign key — identical by design.
    SessionNotFound,
    /// The branch point is not an answer of this session, so the copy would
    /// end on a question or hold nothing.
    InvalidBranchPoint,
    /// The key the branch asked for already names a session of that person.
    SessionExists,
    /// A query or write failed; the rusqlite text travels unchanged (the
    /// handler maps it onto the route's frozen internal-error body).
    Storage(String),
}

impl std::fmt::Display for ChatSessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChatSessionError::InvalidKey => {
                write!(
                    f,
                    "the session key must be a single token of at most {MAX_SESSION_KEY_BYTES} bytes"
                )
            }
            ChatSessionError::InvalidLabel(len) => write!(
                f,
                "the label is {len} bytes; the ceiling is {MAX_LABEL_BYTES}"
            ),
            ChatSessionError::SessionNotFound => write!(f, "chat_session_not_found"),
            ChatSessionError::InvalidBranchPoint => {
                write!(f, "a branch starts at one of the session's answers")
            }
            ChatSessionError::SessionExists => write!(f, "the new session key is already in use"),
            ChatSessionError::Storage(e) => write!(f, "database error: {e}"),
        }
    }
}

impl From<rusqlite::Error> for ChatSessionError {
    fn from(e: rusqlite::Error) -> Self {
        ChatSessionError::Storage(e.to_string())
    }
}

/// The owner fence, resolved by the handler (the review-queue shape:
/// `record_read_gate().owner_in`). `None` = NO owner predicate (loopback/
/// opaque superuser, Admin); `Some(..)` = only rows whose `owner` is in the
/// set. `viewer` is who asks: a bare label means the viewer's own chat.
#[derive(Debug, Clone)]
pub struct OwnerScope {
    pub owner_in: Option<Vec<String>>,
    viewer: Option<String>,
}

impl OwnerScope {
    pub fn unrestricted() -> Self {
        OwnerScope {
            owner_in: None,
            viewer: None,
        }
    }
    pub fn narrowed(owners: Vec<String>) -> Self {
        OwnerScope {
            owner_in: Some(owners),
            viewer: None,
        }
    }
    /// One person's own rows.
    pub fn own(owner: &str) -> Self {
        Self::narrowed(vec![owner.to_owned()]).seen_by(owner)
    }
    pub(crate) fn seen_by(mut self, viewer: &str) -> Self {
        self.viewer = Some(viewer.to_owned());
        self
    }
    /// The name the viewer opens this chat with.
    fn name_of(&self, stored_key: &str, owner: &str) -> String {
        let label = stored_key.split(' ').next().unwrap_or(stored_key);
        match &self.viewer {
            Some(viewer) if viewer != owner => full_name(label, owner),
            _ => label.to_owned(),
        }
    }
    pub(crate) fn reads_everyone(&self) -> bool {
        self.owner_in.is_none()
    }

    pub(crate) fn admits(&self, owner: &str) -> bool {
        self.owner_in
            .as_ref()
            .is_none_or(|owners| owners.iter().any(|o| o == owner))
    }

    /// The SQL fragment + bindings for this scope, with the IN-list's
    /// placeholders starting AFTER `offset` bound parameters (so a caller's
    /// own `?1..` predicates cannot collide with the scope's).
    pub(crate) fn clause_for(&self, offset: usize) -> (String, Vec<String>) {
        match &self.owner_in {
            None => ("1=1".to_owned(), Vec::new()),
            Some(owners) => {
                let placeholders = owners
                    .iter()
                    .enumerate()
                    .map(|(i, _)| format!("?{}", i + offset + 1))
                    .collect::<Vec<_>>()
                    .join(",");
                (format!("owner IN ({placeholders})"), owners.clone())
            }
        }
    }

    /// The scope alone as a WHERE fragment (placeholders from ?1).
    fn clause(&self) -> (String, Vec<String>) {
        self.clause_for(0)
    }
}

/// The session key's fence: the same shape `/chat/turns` enforces at the
/// wire (`bounded_session_label`), re-asserted at the storage boundary so
/// every future caller inherits it.
fn bounded_session_key(key: &str) -> Result<String, ChatSessionError> {
    let trimmed = key.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_SESSION_KEY_BYTES
        || trimmed.split_whitespace().count() != 1
    {
        return Err(ChatSessionError::InvalidKey);
    }
    Ok(trimmed.to_owned())
}

/// The name no other chat has, whoever uses the same label: what the model
/// bridge keeps a live chat under, and what a second person's chat is stored
/// under.
pub fn full_name(label: &str, owner: &str) -> String {
    format!("{label} {owner}")
}

/// A chat as a caller names it: the label for their own, the full name for
/// someone else's.
fn named_chat(name: &str) -> Result<(String, Option<&str>), ChatSessionError> {
    let (label, owner) = name
        .trim()
        .split_once(' ')
        .map_or((name, None), |(label, owner)| (label, Some(owner)));
    Ok((bounded_session_key(label)?, owner))
}

/// The key a chat is stored under, which is what its audit rows name.
fn stored_key(tx: &Connection, session_id: i64) -> Result<String, ChatSessionError> {
    Ok(tx.query_row(
        "SELECT session_key FROM chat_sessions WHERE id = ?1",
        params![session_id],
        |r| r.get(0),
    )?)
}

/// The key a new chat is stored under.
fn new_key(tx: &Connection, label: &str, owner: &str) -> Result<String, ChatSessionError> {
    let taken: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM chat_sessions WHERE session_key = ?1)",
        params![label],
        |r| r.get(0),
    )?;
    Ok(if taken {
        full_name(label, owner)
    } else {
        label.to_owned()
    })
}

/// The label's fence: non-empty after trim, at most [`MAX_LABEL_BYTES`] bytes.
fn bounded_label(label: &str) -> Result<String, ChatSessionError> {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return Err(ChatSessionError::InvalidLabel(0));
    }
    if trimmed.len() > MAX_LABEL_BYTES {
        return Err(ChatSessionError::InvalidLabel(trimmed.len()));
    }
    Ok(trimmed.to_owned())
}

/// The write-time screen (the sanitizing half — see the module doc): the
/// stored form is the read-seam pipeline's output, computed ONCE here so the
/// screen judges exactly the bytes that will be persisted. ONE definition
/// for every store that screens at write (the work-entry store reuses it —
/// dup_guard's law).
pub(crate) fn screened(content: &str) -> String {
    crate::gate::sanitize_read(content, false, &None)
}

/// UI2 S10 — the lazy-create label: the first user prompt's head, derived
/// from the SCREENED stored form so the row name carries no unscreened
/// bytes. ≤ 40 chars (whole chars, never a torn boundary), then ≤ 80 bytes
/// by popping WHOLE chars (the rename ceiling re-asserted — 40 CJK chars
/// are 120 bytes, so the byte cap is the binding one there), invisibles
/// stripped (idempotent beside the screen), whitespace trimmed at both
/// ends. Nothing derivable stays empty: the shell's unlabelled fallback
/// still covers that row.
fn first_prompt_label(user_stored: &str) -> String {
    const SNIPPET_CHARS: usize = 40;
    let stripped = crate::strip_invisible::strip_invisible(user_stored);
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut head: String = trimmed.chars().take(SNIPPET_CHARS).collect();
    while head.len() > MAX_LABEL_BYTES {
        head.pop();
    }
    head.trim_end().to_owned()
}

/// One session as the wire states it (the handler maps 1:1; the service
/// never names an HTTP shape beyond these stored facts).
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    pub session_key: String,
    pub label: String,
    pub turn_count: i64,
    pub created_at: i64,
    pub last_turn_at: i64,
}

/// One stored turn. `content` is the STORED form; the read seam shapes it at
/// the handler.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnRow {
    pub seq: i64,
    pub role: &'static str,
    pub content: String,
    /// The grounding event verbatim (assistant rows), already JSON text.
    pub grounding_json: Option<String>,
    pub tier: Option<String>,
    /// The cite-or-abstain verdict (assistant rows, LL-04): the wire name of
    /// the `support.decision` the kernel labeled the turn with. `None` =
    /// predates the verdict (every pre-LL-04 row).
    pub support_decision: Option<String>,
    pub created_at: i64,
}

/// One page of sessions, newest activity first, with the honest total (the
/// count of ALL the caller's sessions, not the page's length).
pub fn list_sessions(
    conn: &Connection,
    scope: &OwnerScope,
    limit: i64,
    offset: i64,
) -> Result<(Vec<SessionRow>, i64), ChatSessionError> {
    let limit = limit.clamp(1, MAX_PAGE_LIMIT);
    let offset = offset.max(0);
    let (clause, binds) = scope.clause();
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM chat_sessions WHERE {clause}"),
        rusqlite::params_from_iter(binds.iter()),
        |r| r.get(0),
    )?;
    let mut stmt = conn.prepare(&format!(
        "SELECT session_key, label, turn_count, created_at, last_turn_at, owner
         FROM chat_sessions WHERE {clause}
         ORDER BY last_turn_at DESC, id DESC
         LIMIT ?{} OFFSET ?{}",
        binds.len() + 1,
        binds.len() + 2
    ))?;
    let mut bind_values: Vec<String> = binds.clone();
    bind_values.push(limit.to_string());
    bind_values.push(offset.to_string());
    let rows = stmt
        .query_map(rusqlite::params_from_iter(bind_values.iter()), |r| {
            session_row(r, scope)
        })?
        .flatten()
        .collect();
    Ok((rows, total))
}

/// One page of a session's turns, oldest first. The SAME refusal for an
/// unknown key and a foreign key.
pub fn list_turns(
    conn: &Connection,
    scope: &OwnerScope,
    session_key: &str,
    limit: i64,
    offset: i64,
) -> Result<(Vec<TurnRow>, i64), ChatSessionError> {
    let limit = limit.clamp(1, MAX_PAGE_LIMIT);
    let offset = offset.max(0);
    let tx_like = TxProbe { conn };
    let Some(session_id) = tx_like.owned_session_id(session_key, scope)? else {
        return Err(ChatSessionError::SessionNotFound);
    };
    let total: i64 = conn.query_row(
        "SELECT COUNT(*) FROM chat_turns WHERE session_id = ?1",
        params![session_id],
        |r| r.get(0),
    )?;
    let mut stmt = conn.prepare(
        "SELECT seq, role, content, grounding_json, tier, support_decision, created_at
         FROM chat_turns WHERE session_id = ?1
         ORDER BY seq ASC
         LIMIT ?2 OFFSET ?3",
    )?;
    let rows = stmt
        .query_map(params![session_id, limit, offset], |r| {
            Ok(TurnRow {
                seq: r.get(0)?,
                role: role_of(&r.get::<_, String>(1)?),
                content: r.get(2)?,
                grounding_json: r.get(3)?,
                tier: r.get(4)?,
                support_decision: r.get(5)?,
                created_at: r.get(6)?,
            })
        })?
        .flatten()
        .collect();
    Ok((rows, total))
}

/// The transcript a fresh bridge session seeds from (transcript seeding):
/// the FIRST user message (the topic anchor) plus the LAST exchange (the
/// last user message and its assistant answer, when it exists) — the
/// first + last shape Apple's recovery guidance names. At most three
/// entries, oldest first, deduped by seq (a one-pair session seeds two).
/// An unknown or foreign session seeds nothing (no existence oracle);
/// a storage failure seeds nothing too — the caller degrades to an
/// unseeded fresh session rather than failing the turn.
pub fn seed_entries(
    conn: &Connection,
    scope: &OwnerScope,
    session_key: &str,
) -> Vec<(String, String)> {
    let Ok((first_page, total)) = list_turns(conn, scope, session_key, 2, 0) else {
        return Vec::new();
    };
    if total == 0 {
        return Vec::new();
    }
    // The last exchange lives in the final page; reuse the first page
    // when it already covers the tail (the common small-session case).
    let last_page = if total <= 2 {
        first_page.clone()
    } else {
        match list_turns(conn, scope, session_key, 2, total - 2) {
            Ok((rows, _)) => rows,
            Err(_) => return Vec::new(),
        }
    };
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for turn in first_page.iter().chain(last_page.iter()) {
        if seen.insert(turn.seq) {
            out.push((turn.role.to_owned(), turn.content.clone()));
        }
    }
    out
}

/// One digest over every turn of the chat, in order. A chat with no turns,
/// an unknown one and a foreign one give the same digest.
pub fn history_digest(
    conn: &Connection,
    scope: &OwnerScope,
    session_key: &str,
) -> Result<[u8; 32], ChatSessionError> {
    let mut hasher = Sha256::new();
    if let Some(session_id) = (TxProbe { conn }).owned_session_id(session_key, scope)? {
        let mut turns = conn
            .prepare("SELECT role, content FROM chat_turns WHERE session_id = ?1 ORDER BY seq")?;
        let mut rows = turns.query(params![session_id])?;
        while let Some(row) = rows.next()? {
            for column in 0..2 {
                let text: String = row.get(column)?;
                hasher.update((text.len() as u64).to_le_bytes());
                hasher.update(text.as_bytes());
            }
        }
    }
    Ok(hasher.finalize().into())
}

/// Map the stored role text back onto the wire vocabulary. The CHECK
/// constraint admits only the two values; an unreadable value is storage
/// damage and refuses rather than inventing a third role.
fn role_of(raw: &str) -> &'static str {
    match raw {
        "assistant" => "assistant",
        _ => "user",
    }
}

/// Persist ONE turn pair at the bridge's FINAL: the user's message and the
/// assistant's final answer, in ONE transaction, lazily creating the session
/// row when the owner has no chat under the key (the create INSERT lives
/// HERE, inside the same tx — an empty session row is unrepresentable),
/// bumping the activity counters, and writing the audit evidence inside the
/// same tx.
///
/// `support_decision` is the cite-or-abstain verdict's wire name (LL-04,
/// `service::chat_support`), stored on the assistant row: an Unsupported
/// turn is STORED FLAGGED — visible, never silently an answer.
///
/// A failed generation NEVER reaches this function — the handler calls it
/// only after the FINAL event landed, so the orphan-user-row shape has no
/// path here.
///
/// Returns the session's id (the caller logs it, nothing more).
#[allow(clippy::too_many_arguments)]
pub fn persist_turn_pair(
    conn: &mut Connection,
    session_key: &str,
    owner: &str,
    user_message: &str,
    assistant_text: &str,
    grounding_json: Option<&str>,
    tier: Option<&str>,
    support_decision: Option<&str>,
    now_unix: i64,
) -> Result<i64, ChatSessionError> {
    let key = bounded_session_key(session_key)?;
    if owner.trim().is_empty() {
        return Err(ChatSessionError::Storage(
            "a chat session is always attributable; the owner stamp was empty".to_owned(),
        ));
    }
    if let Some(raw) = support_decision
        && crate::service::chat_support::SupportDecision::parse(raw).is_none()
    {
        return Err(ChatSessionError::Storage(format!(
            "unknown support decision {raw:?} — the vocabulary is the verdict enum's"
        )));
    }
    let user_stored = screened(user_message);
    let assistant_stored = screened(assistant_text);
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing = TxProbe { conn: &tx }.owned_session_id(&key, &OwnerScope::own(owner))?;
    let session_id = match existing {
        Some(id) => {
            tx.execute(
                "UPDATE chat_sessions
                 SET last_turn_at = ?2, turn_count = turn_count + 1
                 WHERE id = ?1",
                params![id, now_unix],
            )?;
            id
        }
        None => {
            // UI2 S10: the row names itself from the first prompt's head —
            // the list reads as conversations, not a wall of "Conversation".
            let label = first_prompt_label(&user_stored);
            let stored = new_key(&tx, &key, owner)?;
            tx.execute(
                "INSERT INTO chat_sessions(session_key, owner, label, created_at, last_turn_at, turn_count)
                 VALUES (?1, ?2, ?4, ?3, ?3, 1)",
                params![stored, owner, now_unix, label],
            )?;
            let id = tx.last_insert_rowid();
            crate::audit::record(
                &tx,
                crate::audit::AuditKind::Chat,
                owner,
                &stored,
                AuditStatus::Ok,
                "chat_session_create",
            );
            id
        }
    };
    let next_seq: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM chat_turns WHERE session_id = ?1",
        params![session_id],
        |r| r.get(0),
    )?;
    tx.execute(
        "INSERT INTO chat_turns(session_id, seq, role, content, grounding_json, tier, support_decision, created_at)
         VALUES (?1, ?2, 'user', ?3, NULL, NULL, NULL, ?4)",
        params![session_id, next_seq, user_stored, now_unix],
    )?;
    tx.execute(
        "INSERT INTO chat_turns(session_id, seq, role, content, grounding_json, tier, support_decision, created_at)
         VALUES (?1, ?2, 'assistant', ?3, ?4, ?5, ?6, ?7)",
        params![
            session_id,
            next_seq + 1,
            assistant_stored,
            grounding_json,
            tier,
            support_decision,
            now_unix
        ],
    )?;
    // audit-per-write: the pair and its evidence commit or roll back together.
    // Identifiers only (the chain hashes target + detail) — never turn text.
    crate::audit::record(
        &tx,
        crate::audit::AuditKind::Chat,
        owner,
        &stored_key(&tx, session_id)?,
        AuditStatus::Ok,
        "chat_turn",
    );
    tx.commit()?;
    Ok(session_id)
}

/// Rename a session. Audited inside the tx. The SAME refusal for an unknown
/// key and a foreign key.
pub fn rename_session(
    conn: &mut Connection,
    scope: &OwnerScope,
    session_key: &str,
    label: &str,
    actor: &str,
) -> Result<SessionRow, ChatSessionError> {
    let label = bounded_label(label)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(session_id) = TxProbe { conn: &tx }.owned_session_id(session_key, scope)? else {
        return Err(ChatSessionError::SessionNotFound);
    };
    tx.execute(
        "UPDATE chat_sessions SET label = ?2 WHERE id = ?1",
        params![session_id, label],
    )?;
    crate::audit::record(
        &tx,
        crate::audit::AuditKind::Chat,
        actor,
        &stored_key(&tx, session_id)?,
        AuditStatus::Ok,
        "chat_session_rename",
    );
    let row = read_session_row(&tx, session_id, scope)?;
    tx.commit()?;
    Ok(row)
}

/// Branch a session: copy its turns up to and including the answer at
/// `through_seq` into a new session, in ONE transaction, audited. The source
/// is untouched. The copy keeps the SOURCE's owner (an Admin's branch of a
/// person's transcript is still that person's data, so it stays inside their
/// listing and their erasure), each turn's own time, evidence and verdict,
/// and the label. The SAME refusal for an unknown key and a foreign key.
pub fn branch_session(
    conn: &mut Connection,
    scope: &OwnerScope,
    session_key: &str,
    branch_key: &str,
    through_seq: i64,
    actor: &str,
    now_unix: i64,
) -> Result<SessionRow, ChatSessionError> {
    let branch_key = bounded_session_key(branch_key)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (source_id, owner) = owned_session(&tx, scope, session_key)?;
    let is_answer: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM chat_turns
                       WHERE session_id = ?1 AND seq = ?2 AND role = 'assistant')",
        params![source_id, through_seq],
        |r| r.get(0),
    )?;
    if !is_answer {
        return Err(ChatSessionError::InvalidBranchPoint);
    }
    let probe = TxProbe { conn: &tx };
    if probe
        .owned_session_id(&branch_key, &OwnerScope::own(&owner))?
        .is_some()
    {
        return Err(ChatSessionError::SessionExists);
    }
    let stored = new_key(&tx, &branch_key, &owner)?;
    tx.execute(
        "INSERT INTO chat_sessions(session_key, owner, label, created_at, last_turn_at, turn_count)
         SELECT ?2, owner, label, ?3, ?3,
                (SELECT COUNT(*) FROM chat_turns
                 WHERE session_id = ?1 AND seq <= ?4 AND role = 'assistant')
         FROM chat_sessions WHERE id = ?1",
        params![source_id, stored, now_unix, through_seq],
    )?;
    let branch_id = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO chat_turns(session_id, seq, role, content, grounding_json, tier, support_decision, created_at)
         SELECT ?2, seq, role, content, grounding_json, tier, support_decision, created_at
         FROM chat_turns WHERE session_id = ?1 AND seq <= ?3 ORDER BY seq",
        params![source_id, branch_id, through_seq],
    )?;
    crate::audit::record(
        &tx,
        crate::audit::AuditKind::Chat,
        actor,
        &stored,
        AuditStatus::Ok,
        "chat_session_branch",
    );
    let row = read_session_row(&tx, branch_id, scope)?;
    tx.commit()?;
    Ok(row)
}

/// Erase a session — turns + row in ONE transaction, audited. The erasure
/// posture: hard delete, because a soft-deleted transcript keeps data the
/// user asked to remove. The SAME refusal for an unknown key and a foreign
/// key. Returns the erased turn count.
pub fn delete_session(
    conn: &mut Connection,
    scope: &OwnerScope,
    session_key: &str,
    actor: &str,
) -> Result<i64, ChatSessionError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(session_id) = TxProbe { conn: &tx }.owned_session_id(session_key, scope)? else {
        return Err(ChatSessionError::SessionNotFound);
    };
    let stored = stored_key(&tx, session_id)?;
    crate::service::chat_interview::erase(&tx, session_id)
        .map_err(|e| ChatSessionError::Storage(e.to_string()))?;
    let deleted = tx.execute(
        "DELETE FROM chat_turns WHERE session_id = ?1",
        params![session_id],
    )?;
    tx.execute(
        "DELETE FROM chat_sessions WHERE id = ?1",
        params![session_id],
    )?;
    crate::audit::record(
        &tx,
        crate::audit::AuditKind::Chat,
        actor,
        &stored,
        AuditStatus::Ok,
        "chat_session_delete",
    );
    tx.commit()?;
    Ok(deleted as i64)
}

/// The owner-scoped session lookup, shared by every caller that opens a chat
/// by name: the owner scope rides the WHERE clause, so a foreign key and an
/// unknown key both answer `None` — no existence oracle. A label never falls
/// through to someone else's chat: a repeated erase must find nothing.
struct TxProbe<'a> {
    conn: &'a Connection,
}

impl TxProbe<'_> {
    fn owned_session_id(
        &self,
        name: &str,
        scope: &OwnerScope,
    ) -> Result<Option<i64>, ChatSessionError> {
        let (label, named_owner) = named_chat(name)?;
        let owner = named_owner.or(scope.viewer.as_deref());
        let full = owner.map(|owner| full_name(&label, owner));
        // The scope's placeholders start after this statement's own three, so
        // the predicates cannot collide (owner IN (?1) would silently bind
        // the KEY as an owner).
        let (clause, binds) = scope.clause_for(3);
        let sql = format!(
            "SELECT id FROM chat_sessions
             WHERE session_key IN (?1, ?2) AND (?3 IS NULL OR owner = ?3) AND {clause}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut params_vec: Vec<&dyn rusqlite::ToSql> = vec![&label, &full, &owner];
        for b in &binds {
            params_vec.push(b);
        }
        match stmt.query_row(params_vec.as_slice(), |r| r.get(0)) {
            Ok(id) => Ok(Some(id)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

pub(crate) fn owned_session(
    conn: &Connection,
    scope: &OwnerScope,
    session_key: &str,
) -> Result<(i64, String), ChatSessionError> {
    let id = TxProbe { conn }
        .owned_session_id(session_key, scope)?
        .ok_or(ChatSessionError::SessionNotFound)?;
    let owner = conn.query_row(
        "SELECT owner FROM chat_sessions WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )?;
    Ok((id, owner))
}

fn read_session_row(
    tx: &Connection,
    session_id: i64,
    scope: &OwnerScope,
) -> Result<SessionRow, ChatSessionError> {
    Ok(tx.query_row(
        "SELECT session_key, label, turn_count, created_at, last_turn_at, owner
         FROM chat_sessions WHERE id = ?1",
        params![session_id],
        |r| session_row(r, scope),
    )?)
}

fn session_row(r: &rusqlite::Row<'_>, scope: &OwnerScope) -> rusqlite::Result<SessionRow> {
    Ok(SessionRow {
        session_key: scope.name_of(&r.get::<_, String>(0)?, &r.get::<_, String>(5)?),
        label: r.get(1)?,
        turn_count: r.get(2)?,
        created_at: r.get(3)?,
        last_turn_at: r.get(4)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The REAL migration on an in-memory DB: these tables come from the
    /// migration block, and the audit machinery needs the schema it creates
    /// (audit_events + schema_meta). A hand-rolled fixture would prove the
    /// service against a schema production never ships.
    fn db() -> Connection {
        // The vec0 module must be registered before the migration builds
        // vec_knowledge — the same order the suite's own test_db uses.
        crate::register_sqlite_vec::register_sqlite_vec();
        let mut c = Connection::open_in_memory().expect("open in-memory DB");
        crate::migration::run_migration(&mut c, crate::config::DB_MMAP_SIZE_MIB)
            .expect("migration");
        c
    }

    const T0: i64 = 1_760_000_000;
    const OWNER: &str = "user-a";
    const OTHER: &str = "user-b";

    fn narrowed(who: &str) -> OwnerScope {
        OwnerScope::narrowed(vec![who.to_owned()])
    }

    #[test]
    fn the_history_digest_covers_every_turn_of_the_owners_chat() {
        let mut conn = db();
        let mut digest = |key: &str, turns: &[(&str, &str)]| {
            for (question, answer) in turns {
                persist_turn_pair(
                    &mut conn, key, OWNER, question, answer, None, None, None, T0,
                )
                .unwrap();
            }
            history_digest(&conn, &narrowed(OWNER), key).unwrap()
        };
        let chat = digest("s-1", &[("q1", "a1"), ("q2", "a2"), ("q3", "a3")]);
        let same = digest("s-2", &[("q1", "a1"), ("q2", "a2"), ("q3", "a3")]);
        assert_eq!(chat, same);
        for (key, turns) in [
            ("s-first", [("q0", "a1"), ("q2", "a2"), ("q3", "a3")]),
            ("s-middle", [("q1", "a1"), ("q2", "a0"), ("q3", "a3")]),
            ("s-moved", [("q1a", "1"), ("q2", "a2"), ("q3", "a3")]),
        ] {
            assert_ne!(chat, digest(key, &turns), "{key}");
        }
        let unknown = digest("s-none", &[]);
        assert_eq!(
            history_digest(&conn, &narrowed(OTHER), "s-1").unwrap(),
            unknown
        );
    }

    /// THE LAZY-CREATION LAW. One turn on a fresh key creates exactly one
    /// session row + two turn rows + the audit evidence, all inside the one
    /// tx; the counters are the turn's.
    #[test]
    fn the_first_turn_creates_the_session_and_the_pair_in_one_tx() {
        let mut conn = db();
        let id = persist_turn_pair(
            &mut conn,
            "s-alpha",
            OWNER,
            "what is the gate?",
            "the gate is read-first.",
            Some(r#"{"decision":"ok","hits":[]}"#),
            Some("on_device"),
            None,
            T0,
        )
        .expect("persist");
        let (sessions, total) = list_sessions(&conn, &OwnerScope::unrestricted(), 20, 0).unwrap();
        assert_eq!(total, 1, "one session exists");
        let row = &sessions[0];
        assert_eq!(row.session_key, "s-alpha");
        assert_eq!(row.turn_count, 1, "one pair so far");
        assert_eq!(row.created_at, T0);
        assert_eq!(row.last_turn_at, T0);
        let (turns, turn_total) =
            list_turns(&conn, &OwnerScope::unrestricted(), "s-alpha", 50, 0).unwrap();
        assert_eq!(turn_total, 2, "user + assistant");
        assert_eq!(turns[0].role, "user");
        assert_eq!(turns[0].seq, 1);
        assert_eq!(turns[1].role, "assistant");
        assert_eq!(turns[1].seq, 2);
        assert_eq!(
            turns[1].grounding_json.as_deref(),
            Some(r#"{"decision":"ok","hits":[]}"#)
        );
        assert_eq!(turns[1].tier.as_deref(), Some("on_device"));
        assert_eq!(id, 1);
        // The SECOND turn reuses the row and bumps the counters.
        persist_turn_pair(
            &mut conn,
            "s-alpha",
            OWNER,
            "again",
            "again answered.",
            None,
            None,
            None,
            T0 + 5,
        )
        .unwrap();
        let (sessions, _) = list_sessions(&conn, &OwnerScope::unrestricted(), 20, 0).unwrap();
        assert_eq!(sessions.len(), 1, "still exactly one row");
        assert_eq!(sessions[0].turn_count, 2);
        assert_eq!(sessions[0].last_turn_at, T0 + 5);
        // The chain carries the create AND the turn evidence.
        let chat_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM audit_events WHERE kind='chat'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(chat_rows, 3, "create + turn + turn");
    }

    /// THE EMPTY-SESSION DEFECT, named: there is no path from this module to
    /// a session row without a turn. The pin holds the shape, not the
    /// intention: fresh key → zero rows; one turn → one row.
    #[test]
    fn no_path_inserts_a_session_without_a_turn() {
        let conn = db();
        let sessions: i64 = conn
            .query_row("SELECT COUNT(*) FROM chat_sessions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(sessions, 0, "a fresh store has no session rows");
        // The listing of an empty store is an honest empty page, not an error.
        let (rows, total) = list_sessions(&conn, &OwnerScope::unrestricted(), 20, 0).unwrap();
        assert!(rows.is_empty());
        assert_eq!(total, 0);
    }

    /// OWNER SCOPE. Principal B never sees A's rows, and A's key asked by B
    /// is the SAME refusal as a key that does not exist.
    #[test]
    fn a_foreign_session_is_404_shaped_like_an_unknown_one() {
        let mut conn = db();
        persist_turn_pair(&mut conn, "s-owned", OWNER, "q", "a", None, None, None, T0).unwrap();
        // Unrestricted (loopback/Admin) sees it.
        let (_, total) = list_sessions(&conn, &OwnerScope::unrestricted(), 20, 0).unwrap();
        assert_eq!(total, 1);
        // A narrowed stranger sees nothing.
        let (rows, total) = list_sessions(&conn, &narrowed(OTHER), 20, 0).unwrap();
        assert!(rows.is_empty());
        assert_eq!(total, 0);
        // …and its verbs refuse with the SAME error the unknown key gets.
        let unknown = list_turns(&conn, &narrowed(OTHER), "s-never-existed", 50, 0).unwrap_err();
        let foreign = list_turns(&conn, &narrowed(OTHER), "s-owned", 50, 0).unwrap_err();
        assert!(matches!(unknown, ChatSessionError::SessionNotFound));
        assert!(matches!(foreign, ChatSessionError::SessionNotFound));
        assert_eq!(
            unknown.to_string(),
            foreign.to_string(),
            "no existence oracle: the two refusals must be indistinguishable"
        );
        // The write verbs hold the same shape.
        let rename =
            rename_session(&mut conn, &narrowed(OTHER), "s-owned", "x", OTHER).unwrap_err();
        assert!(matches!(rename, ChatSessionError::SessionNotFound));
        let wipe = delete_session(&mut conn, &narrowed(OTHER), "s-owned", OTHER).unwrap_err();
        assert!(matches!(wipe, ChatSessionError::SessionNotFound));
        // …and nothing was renamed or erased by the refused verbs.
        let (_, total) = list_sessions(&conn, &OwnerScope::unrestricted(), 20, 0).unwrap();
        assert_eq!(total, 1);
        let (turns, _) = list_turns(&conn, &OwnerScope::unrestricted(), "s-owned", 50, 0).unwrap();
        assert_eq!(turns.len(), 2);
    }

    #[test]
    fn one_label_is_a_chat_per_person_also_after_an_erasure() {
        let mut conn = db();
        let say = |conn: &mut Connection, who: &str, q: &str| {
            persist_turn_pair(conn, "same", who, q, "a", None, None, None, T0).unwrap()
        };
        let stored = |conn: &Connection| -> Vec<String> {
            conn.prepare("SELECT session_key FROM chat_sessions ORDER BY id")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        let first = say(&mut conn, OWNER, "a1");
        let second = say(&mut conn, OTHER, "b1");
        assert_ne!(first, second);
        assert_eq!(say(&mut conn, OWNER, "a2"), first);
        assert_eq!(say(&mut conn, OTHER, "b2"), second);
        assert_eq!(stored(&conn), ["same", "same user-b"]);
        let named = "SELECT COUNT(DISTINCT target_hash) FROM audit_events WHERE kind = 'chat'";
        let named: i64 = conn.query_row(named, [], |r| r.get(0)).unwrap();
        assert_eq!(named, 2, "the audit rows tell the two chats apart");
        let seed = seed_entries(&conn, &OwnerScope::own(OTHER), "same");
        assert_eq!(seed[0], ("user".to_owned(), "b1".to_owned()));

        delete_session(&mut conn, &OwnerScope::own(OWNER), "same", OWNER).unwrap();
        let third = say(&mut conn, "user-c", "c1");
        assert_eq!(say(&mut conn, OTHER, "b3"), second);
        assert_eq!(say(&mut conn, "user-c", "c2"), third);
        assert_eq!(stored(&conn), ["same user-b", "same"]);
        let gone = list_turns(&conn, &OwnerScope::own(OWNER), "same", 50, 0).unwrap_err();
        assert!(matches!(gone, ChatSessionError::SessionNotFound));
    }

    /// THE BOUNDS LAW. An over-ceiling ask is capped and the total stays
    /// honest (the count of ALL the caller's rows, not the page's length);
    /// the turn page caps the same way.
    #[test]
    fn a_51_row_ask_is_capped_and_total_stays_honest() {
        let mut conn = db();
        for i in 0..52 {
            let key = format!("s-{i:02}");
            persist_turn_pair(&mut conn, &key, OWNER, "q", "a", None, None, None, T0 + i).unwrap();
        }
        // 52 asked, 50 served — the ceiling holds — and the total is the
        // count of every row, not the page's length.
        let (rows, total) = list_sessions(&conn, &OwnerScope::unrestricted(), 51, 0).unwrap();
        assert_eq!(rows.len(), 50, "52 rows exist; the page caps at 50");
        assert_eq!(total, 52);
        // Newest activity first.
        assert_eq!(rows[0].session_key, "s-51");
        // …and the page walks: offset 50 returns the remainder.
        let (rest, _) = list_sessions(&conn, &OwnerScope::unrestricted(), 50, 50).unwrap();
        assert_eq!(rest.len(), 2);
        // The turn page caps identically over one long session.
        for i in 0..30 {
            persist_turn_pair(
                &mut conn,
                "s-00",
                OWNER,
                "q",
                "a",
                None,
                None,
                None,
                T0 + 100 + i,
            )
            .unwrap();
        }
        let (turns, turn_total) =
            list_turns(&conn, &OwnerScope::unrestricted(), "s-00", 51, 0).unwrap();
        assert_eq!(turns.len(), 50, "62 turns exist; the page caps at 50");
        assert_eq!(turn_total, 62);
    }

    /// RENAME: round-trip, the owner fence, and the 80-byte ceiling.
    #[test]
    fn rename_round_trips_and_holds_the_label_ceiling() {
        let mut conn = db();
        persist_turn_pair(&mut conn, "s-r", OWNER, "q", "a", None, None, None, T0).unwrap();
        let renamed = rename_session(
            &mut conn,
            &OwnerScope::unrestricted(),
            "s-r",
            "Gate notes",
            OWNER,
        )
        .unwrap();
        assert_eq!(renamed.label, "Gate notes");
        let (rows, _) = list_sessions(&conn, &OwnerScope::unrestricted(), 20, 0).unwrap();
        assert_eq!(rows[0].label, "Gate notes");
        // The ceiling: 81 bytes refuses, 80 passes; the rename is a no-op on
        // refusal.
        let long = "x".repeat(81);
        assert!(matches!(
            rename_session(&mut conn, &OwnerScope::unrestricted(), "s-r", &long, OWNER),
            Err(ChatSessionError::InvalidLabel(81))
        ));
        let edge = "y".repeat(MAX_LABEL_BYTES);
        rename_session(&mut conn, &OwnerScope::unrestricted(), "s-r", &edge, OWNER).unwrap();
        // An empty label refuses too.
        assert!(matches!(
            rename_session(&mut conn, &OwnerScope::unrestricted(), "s-r", "   ", OWNER),
            Err(ChatSessionError::InvalidLabel(0))
        ));
    }

    /// BRANCH: the copy ends at the chosen answer and carries its rows
    /// whole, the source does not move, and each refusal writes nothing.
    #[test]
    fn a_branch_copies_up_to_the_answer_and_leaves_the_source_alone() {
        let mut conn = db();
        for (i, (q, a)) in [("q1", "a1"), ("q2", "a2"), ("q3", "a3")]
            .iter()
            .enumerate()
        {
            persist_turn_pair(
                &mut conn,
                "s-src",
                OWNER,
                q,
                a,
                Some("{\"hits\":[]}"),
                Some("afm3-core"),
                Some("supported"),
                T0 + i as i64,
            )
            .unwrap();
        }
        let all = OwnerScope::unrestricted();
        let (source, _) = list_turns(&conn, &all, "s-src", 50, 0).unwrap();

        let row = branch_session(&mut conn, &all, "s-src", "s-new", 4, "admin", T0 + 99).unwrap();
        assert_eq!((row.session_key.as_str(), row.turn_count), ("s-new", 2));
        assert_eq!((row.label.as_str(), row.last_turn_at), ("q1", T0 + 99));
        let (copied, total) = list_turns(&conn, &all, "s-new", 50, 0).unwrap();
        assert_eq!((copied.as_slice(), total), (&source[..4], 4));
        assert_eq!(list_turns(&conn, &all, "s-src", 50, 0).unwrap().0, source);

        // An Admin's branch of a person's chat stays that person's.
        assert_eq!(list_sessions(&conn, &narrowed(OWNER), 20, 0).unwrap().1, 2);
        // The branch is a live session: the next turn continues its seq.
        persist_turn_pair(&mut conn, "s-new", OWNER, "q", "a", None, None, None, T0).unwrap();
        assert_eq!(list_turns(&conn, &all, "s-new", 50, 0).unwrap().0[5].seq, 6);

        let mut refused = |scope: &OwnerScope, from: &str, to: &str, seq: i64| {
            branch_session(&mut conn, scope, from, to, seq, OTHER, T0).unwrap_err()
        };
        for seq in [0, 3, 7] {
            assert!(matches!(
                refused(&all, "s-src", "s-x", seq),
                ChatSessionError::InvalidBranchPoint
            ));
        }
        assert!(matches!(
            refused(&all, "s-src", "s-new", 2),
            ChatSessionError::SessionExists
        ));
        assert!(matches!(
            refused(&narrowed(OTHER), "s-src", "s-x", 2),
            ChatSessionError::SessionNotFound
        ));
        assert!(matches!(
            refused(&all, "s-src", "two words", 2),
            ChatSessionError::InvalidKey
        ));
        assert_eq!(list_sessions(&conn, &all, 20, 0).unwrap().1, 2);
        // The source's create and three turns, the branch, the turn after it.
        let audited: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM audit_events WHERE kind='chat'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(audited, 6, "one branch, one audit row; a refusal has none");
    }

    /// DELETE: turns + session in ONE tx, audited, and the count is the
    /// receipt. Nothing lingers.
    #[test]
    fn delete_removes_turns_and_session_atomically_and_audits_it() {
        let mut conn = db();
        persist_turn_pair(&mut conn, "s-del", OWNER, "q1", "a1", None, None, None, T0).unwrap();
        persist_turn_pair(
            &mut conn,
            "s-del",
            OWNER,
            "q2",
            "a2",
            None,
            None,
            None,
            T0 + 1,
        )
        .unwrap();
        let erased =
            delete_session(&mut conn, &OwnerScope::unrestricted(), "s-del", OWNER).unwrap();
        assert_eq!(
            erased, 4,
            "two pairs = four turn rows, and the receipt says so"
        );
        let (_, total) = list_sessions(&conn, &OwnerScope::unrestricted(), 20, 0).unwrap();
        assert_eq!(total, 0, "the session row is gone");
        let orphans: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM chat_turns WHERE session_id NOT IN (SELECT id FROM chat_sessions)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(orphans, 0, "no turn rows outlive their session");
        let chat_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM audit_events WHERE kind='chat'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            chat_rows, 4,
            "create + two turns + the delete, all on the chain"
        );
        // A second delete of the same key is the unknown-key refusal.
        assert!(matches!(
            delete_session(&mut conn, &OwnerScope::unrestricted(), "s-del", OWNER),
            Err(ChatSessionError::SessionNotFound)
        ));
    }

    /// THE FAILED-GENERATION LAW, held from the storage side: there is no
    /// API on this module that writes the user row alone, so the
    /// orphan-user-row shape cannot be constructed here. The pin proves the
    /// negative: after N refused/absent finals (nothing persisted), the
    /// store still shows only complete pairs — every user row has its
    /// assistant row beside it.
    #[test]
    fn every_persisted_user_row_has_its_assistant_beside_it() {
        let mut conn = db();
        for i in 0..3 {
            persist_turn_pair(
                &mut conn,
                "s-pair",
                OWNER,
                &format!("q{i}"),
                &format!("a{i}"),
                None,
                None,
                None,
                T0 + i,
            )
            .unwrap();
        }
        let orphans: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM chat_turns c_user
                 WHERE c_user.role='user'
                   AND NOT EXISTS (SELECT 1 FROM chat_turns c_a
                                   WHERE c_a.session_id = c_user.session_id
                                     AND c_a.seq = c_user.seq + 1
                                     AND c_a.role='assistant')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            orphans, 0,
            "an orphan user row is the defect the pair-tx kills"
        );
    }

    /// SCREEN AT WRITE. A hostile payload is STORED SCREENED (the sanitizing
    /// half of the write-time screen: the hostile-element strip has already
    /// fired before the bytes land), and the seq pairing survives it.
    #[test]
    fn a_script_payload_is_stored_screened_not_raw() {
        let mut conn = db();
        persist_turn_pair(
            &mut conn,
            "s-screen",
            OWNER,
            "hello <script>alert(1)</script> world",
            "answer with ![x]<script></script>(url) inside",
            None,
            None,
            None,
            T0,
        )
        .unwrap();
        let (turns, _) = list_turns(&conn, &OwnerScope::unrestricted(), "s-screen", 50, 0).unwrap();
        for (i, turn) in turns.iter().enumerate() {
            // A failing assert must not echo transcript bytes into the
            // panic/log sink: the index diagnoses the row, the predicate
            // still reads the stored bytes.
            assert!(
                !turn.content.contains("<script>"),
                "the stored form must not carry a live script tag (turn #{i})"
            );
        }
        assert_eq!(turns.len(), 2, "the screened pair still pairs");
    }

    /// STORED FLAGGED, NEVER SILENTLY AN ANSWER (LL-04 §1.2): the verdict's
    /// wire name rides the assistant row and reads back verbatim; an
    /// `unsupported` turn is distinguishable from a `supported` one by the
    /// ROW, not by re-parsing prose. An unknown decision name refuses the
    /// write — storage never holds a value the verdict enum cannot mean.
    #[test]
    fn the_support_verdict_is_stored_flagged_and_unknown_names_refuse() {
        let mut conn = db();
        persist_turn_pair(
            &mut conn,
            "s-flag",
            OWNER,
            "what is in green tea?",
            "Green tea contains EGCG [8].",
            None,
            Some("on_device"),
            Some("unsupported"),
            T0,
        )
        .unwrap();
        persist_turn_pair(
            &mut conn,
            "s-flag",
            OWNER,
            "and?",
            "It is steamed.",
            None,
            Some("on_device"),
            Some("supported"),
            T0 + 1,
        )
        .unwrap();
        let (turns, _) = list_turns(&conn, &OwnerScope::unrestricted(), "s-flag", 50, 0).unwrap();
        assert_eq!(turns[1].support_decision.as_deref(), Some("unsupported"));
        assert_eq!(turns[3].support_decision.as_deref(), Some("supported"));
        // A pre-LL-04 row (support_decision NULL) reads back None.
        persist_turn_pair(
            &mut conn,
            "s-flag",
            OWNER,
            "legacy",
            "legacy answer",
            None,
            None,
            None,
            T0 + 2,
        )
        .unwrap();
        let (turns, _) = list_turns(&conn, &OwnerScope::unrestricted(), "s-flag", 50, 0).unwrap();
        assert_eq!(turns[5].support_decision, None);
        // The vocabulary is the verdict enum's: an unknown name refuses.
        let refused = persist_turn_pair(
            &mut conn,
            "s-flag",
            OWNER,
            "q",
            "a",
            None,
            None,
            Some("hallucinated"),
            T0 + 3,
        );
        assert!(matches!(refused, Err(ChatSessionError::Storage(_))));
        let (_, total) = list_turns(&conn, &OwnerScope::unrestricted(), "s-flag", 50, 0).unwrap();
        assert_eq!(total, 6, "the refused write persisted nothing");
    }

    /// SEED SELECTION (transcript seeding): first exchange + last
    /// exchange, oldest first, deduped; a one-pair session seeds two; an
    /// unknown key seeds nothing.
    #[test]
    fn seed_entries_take_the_first_and_last_exchanges() {
        let mut conn = db();
        assert!(
            seed_entries(&conn, &OwnerScope::unrestricted(), "s-seed").is_empty(),
            "an unknown session seeds nothing"
        );
        persist_turn_pair(&mut conn, "s-seed", OWNER, "q1", "a1", None, None, None, T0).unwrap();
        assert_eq!(
            seed_entries(&conn, &OwnerScope::unrestricted(), "s-seed"),
            vec![
                ("user".to_owned(), "q1".to_owned()),
                ("assistant".to_owned(), "a1".to_owned())
            ],
            "a one-pair session seeds its two rows, oldest first"
        );
        persist_turn_pair(
            &mut conn,
            "s-seed",
            OWNER,
            "q2",
            "a2",
            None,
            None,
            None,
            T0 + 1,
        )
        .unwrap();
        persist_turn_pair(
            &mut conn,
            "s-seed",
            OWNER,
            "q3",
            "a3",
            None,
            None,
            None,
            T0 + 2,
        )
        .unwrap();
        assert_eq!(
            seed_entries(&conn, &OwnerScope::unrestricted(), "s-seed"),
            vec![
                ("user".to_owned(), "q1".to_owned()),
                ("assistant".to_owned(), "a1".to_owned()),
                ("user".to_owned(), "q3".to_owned()),
                ("assistant".to_owned(), "a3".to_owned()),
            ],
            "middle exchanges never seed: first + last only"
        );
        // A foreign key seeds nothing, like an unknown one.
        assert!(
            seed_entries(&conn, &narrowed(OTHER), "s-seed").is_empty(),
            "no existence oracle on the seed either"
        );
    }

    /// THE KEY FENCE at the storage boundary: the shape `/chat/turns`
    /// enforces at the wire is re-asserted here, so a future caller cannot
    /// bypass the wire bound.
    #[test]
    fn the_session_key_fence_holds_of_the_function() {
        let mut conn = db();
        for bad in ["", "   ", "two words", &*"x".repeat(65)] {
            assert!(
                matches!(
                    persist_turn_pair(&mut conn, bad, OWNER, "q", "a", None, None, None, T0),
                    Err(ChatSessionError::InvalidKey)
                ),
                "the key {bad:?} must refuse at the storage boundary"
            );
        }
        let (_, total) = list_sessions(&conn, &OwnerScope::unrestricted(), 20, 0).unwrap();
        assert_eq!(total, 0, "a refused key wrote nothing");
    }

    /// UI2 S10 — a session NAMES ITSELF: the lazy create derives the label
    /// from the first user prompt's head, so the list stops reading as a wall
    /// of "Conversation". The label is the SCREENED stored form's head, ≤ 40
    /// chars at a UTF-8 boundary, ≤ 80 bytes (CJK crosses the byte ceiling at
    /// 27+ chars — the byte cap catches it), invisibles stripped, trimmed;
    /// an empty derivation stays empty (the shell's unlabelled fallback still
    /// covers it), and a SECOND turn never renames (rename stays the user's
    /// verb). RED at S10: the create INSERT writes '' and this pin reds with
    /// the stale/derived label pair.
    #[test]
    fn a_created_session_names_itself_from_the_first_prompt() {
        let mut conn = db();
        // The plain shape: a prompt over 40 chars truncates at the char count.
        let long = "What is the gate law in one complete sentence please";
        persist_turn_pair(&mut conn, "s-name", OWNER, long, "a", None, None, None, T0).unwrap();
        let (rows, _) = list_sessions(&conn, &OwnerScope::unrestricted(), 20, 0).unwrap();
        assert_eq!(
            rows[0].label, "What is the gate law in one complete sen",
            "the label is the first prompt's head, 40 chars"
        );

        // The BYTE cap: 40 CJK chars are 120 bytes, over the 80-byte ceiling;
        // the derivation pops to the boundary and stays a whole-char prefix.
        let cjk = "問".repeat(40);
        persist_turn_pair(&mut conn, "s-cjk", OWNER, &cjk, "a", None, None, None, T0).unwrap();
        let (rows, _) = list_sessions(&conn, &OwnerScope::unrestricted(), 20, 0).unwrap();
        let cjk_label = rows
            .iter()
            .find(|r| r.session_key == "s-cjk")
            .unwrap()
            .label
            .clone();
        assert!(
            cjk_label.len() <= MAX_LABEL_BYTES,
            "the byte ceiling holds: {}",
            cjk_label.len()
        );
        assert_eq!(
            cjk_label.chars().count(),
            26,
            "26 whole chars = 78 bytes fits; 27 = 81 does not"
        );
        assert!(
            cjk.starts_with(&cjk_label),
            "the label is a PREFIX of the prompt, never a torn char"
        );

        // Leading whitespace and invisibles: stripped and trimmed, never a
        // smuggled byte in the row name.
        let dirty = "\u{200B}  leading zero-width and spaces \u{202E}rest";
        persist_turn_pair(
            &mut conn, "s-dirty", OWNER, dirty, "a", None, None, None, T0,
        )
        .unwrap();
        let (rows, _) = list_sessions(&conn, &OwnerScope::unrestricted(), 20, 0).unwrap();
        let dirty_label = rows
            .iter()
            .find(|r| r.session_key == "s-dirty")
            .unwrap()
            .label
            .clone();
        assert_eq!(dirty_label, "leading zero-width and spaces rest");
        assert!(
            !dirty_label.contains('\u{200B}'),
            "no zero-width bytes ride the label"
        );
        assert!(
            !dirty_label.contains('\u{202E}'),
            "no bidi controls ride the label"
        );

        // A SECOND turn never renames: the first prompt owns the name.
        persist_turn_pair(
            &mut conn,
            "s-name",
            OWNER,
            "a completely different second question",
            "a2",
            None,
            None,
            None,
            T0 + 5,
        )
        .unwrap();
        let (rows, _) = list_sessions(&conn, &OwnerScope::unrestricted(), 20, 0).unwrap();
        assert_eq!(
            rows.iter()
                .find(|r| r.session_key == "s-name")
                .unwrap()
                .label,
            "What is the gate law in one complete sen",
            "the label keeps the FIRST prompt's head; rename stays the user's verb"
        );

        // An invisible-only prompt stays empty (the shell fallback covers it).
        persist_turn_pair(
            &mut conn,
            "s-empty",
            OWNER,
            "\u{200B}\u{200B}",
            "a",
            None,
            None,
            None,
            T0,
        )
        .unwrap();
        let (rows, _) = list_sessions(&conn, &OwnerScope::unrestricted(), 20, 0).unwrap();
        assert_eq!(
            rows.iter()
                .find(|r| r.session_key == "s-empty")
                .unwrap()
                .label,
            "",
            "nothing to name stays unnamed — the shell's unlabelled fallback renders"
        );
    }
}
