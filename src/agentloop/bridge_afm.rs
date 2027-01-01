//! The AFM bridge client — the kernel's one egress to `brain-afm`.
//!
//! The bridge is a child process speaking JSONL over stdio (see
//! `shell-macos/Sources/brain-afm/main.swift` for the protocol's other half).
//! This module owns the child, multiplexes turns by request id, and honors
//! the drop-cancel contract the loop's provider seam established: dropping
//! the returned receiver triggers `op:cancel`, which kills the TURN, not the
//! session — the conversation's live state is the bridge's, and it survives.
//!
//! WHY A SEPARATE SEAM FROM `LlmProvider`. The provider trait is STATELESS by
//! contract (each `stream()` receives the whole message list — built for HTTP
//! providers). The AFM session is STATEFUL: the framework has no seed-history
//! API in the shape the loop would need per turn, and the trimmer
//! (`historyTransform`) lives inside the bridge. The chat route therefore
//! drives this client directly with per-turn prompts; a stateless
//! `AfmBridgeProvider` adapter is OWED to the round that puts tools in the
//! chat (LoopDriver adoption), and is not built speculatively here.
//!
//! Process-wide singleton via `chat_bridge()`, following the `screen.rs`
//! CLASSIFIER precedent: a child-process handle is process state, spawned
//! once from `config::afm_bridge_path()`, absent → the chat route answers
//! with a named refusal (fail-open for every other surface of the server).
//!
//! ponytail: no env knobs read inside (the path comes from config at the one
//! spawn site), no keys, no network — the child's only network is Apple's
//! own framework (PCC).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{mpsc, oneshot, watch};

/// The tiers a final can name that answer on this machine.
pub const LOCAL_TIERS: [&str; 2] = ["on_device", "mlx_native"];

/// One streamed event from a turn, or its terminal outcome.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BridgeEvent {
    /// An incremental text fragment. `replace` marks a wholesale revision
    /// (the model re-wrote its running answer): the receiver must discard
    /// prior deltas, not append.
    Delta { text: String, replace: bool },
    /// The turn's terminal success. TYPED as of LL-04 (§1.1): `abstain` and
    /// `claims` arrive through the bridge's guided generation (the Swift
    /// child's `GroundedAnswer`, `shell-macos/Sources/AppleFMProbe/
    /// GroundedAnswer.swift`). Both are ADDITIVE on the protocol: an old
    /// bridge that sends neither parses as `false` / empty — never an
    /// error. The kernel never edits these; it labels them.
    Final {
        text: String,
        tier: String,
        turn: i64,
        input_tokens: i64,
        output_tokens: i64,
        abstain: bool,
        claims: Vec<BridgeClaim>,
    },
    /// The turn's terminal failure, by the bridge's named code
    /// (`conversation_does_not_fit` carries `shortfall_tokens`).
    /// `feedback` carries the S6 capture marker: the bridge attached a
    /// Feedback Assistant artifact for this failure (held LOCALLY by the
    /// framework until the operator exports it). ADDITIVE (LL-04 §1.1):
    /// absent on an old bridge → `None`, never a parse error — the kernel
    /// must be able to run against any bridge revision it shipped with.
    Failed {
        code: String,
        message: Option<String>,
        shortfall_tokens: Option<i64>,
        feedback: Option<String>,
    },
}

/// One sentence-level claim the bridge's typed final carries: the model's
/// text, verbatim, and the 0-based grounding-hit indices it asserts. The
/// WIRE SHAPE IS OWNED by the Swift child (`GroundedClaim`); this struct
/// mirrors it, drift surfaces in the pins. `#[serde(default)]` on both
/// fields so a drift-shaped claim degrades to "uncited" — the honest label
/// for a claim that proves nothing — never a dropped turn.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BridgeClaim {
    pub text: String,
    pub cites: Vec<i64>,
}

/// The measured machine facts, cached by the bridge for its lifetime.
/// Wire names are the SWIFT side's camelCase (the protocol's shape is owned
/// by `brain-afm`; this struct mirrors it, drift surfaces in the pins).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeCapabilities {
    pub window: i64,
    pub budget: Option<i64>,
    pub languages: Vec<String>,
    pub pcc_window: Option<i64>,
    #[serde(default)]
    pub pcc_eligible: bool,
    pub pcc_generation: String,
    #[serde(default)]
    pub pcc_guided: bool,
    /// Why this machine cannot use Private Cloud Compute now: a class, never
    /// an error's text. `None` when it reports nothing against it.
    #[serde(default)]
    pub pcc_reason: Option<String>,
}

impl BridgeCapabilities {
    /// What this machine says about Private Cloud Compute before anything
    /// was asked of it. Whether it answers is known only from a turn that
    /// went there, and one that failed there logs its own reason.
    fn private_cloud_summary(&self) -> String {
        format!(
            "private cloud compute: generation={} reason={} eligible={} guided={} window={}",
            self.pcc_generation,
            self.pcc_reason.as_deref().unwrap_or("none"),
            self.pcc_eligible,
            self.pcc_guided,
            self.pcc_window
                .map_or_else(|| "unread".to_owned(), |tokens| tokens.to_string()),
        )
    }
}

/// One seeded transcript entry: the persisted transcript the bridge
/// seeds a FRESH session from (first + last entries, kernel-built).
#[derive(Debug, Clone)]
pub struct BridgeHistoryEntry {
    pub role: String,
    pub text: String,
}

/// One turn request. `instructions` reaches the bridge only on a session's
/// FIRST turn (the bridge refuses a changed instruction later — a prefix
/// cache is invalidated by an instruction change, so merging would be a lie).
/// `history` seeds a session the child must CREATE (after a restart or
/// kill); an existing live session ignores it — its live transcript is
/// authoritative. `model` names the chat tier: absent = the AFM
/// tier, byte-identical to every caller that shipped before the field
/// existed — the GDL propose loop never sends it, so its sessions stay AFM
/// by construction. The CHILD owns the vocabulary (`ChatModelId` + `forChat`);
/// the kernel transports the configured string verbatim. Additive-optional:
/// an old bridge ignores unknown fields.
///
/// `schema` (round 14, Arm A): an optional JSON-schema DOCUMENT string —
/// present, the child generates against the RUNTIME schema
/// (`DynamicGenerationSchema` → `GenerationSchema` → `respond(to:schema:)`)
/// and the settled artifact JSON crosses as the answer; absent, the
/// compiled `GroundedAnswer` contract generates EXACTLY as it did before
/// this field existed — the two never blend (the chat spine sends no
/// schema; the wire body carries the key only when `Some`).
#[derive(Debug, Clone)]
pub struct BridgeTurn {
    pub session: String,
    pub prompt: String,
    pub instructions: Option<String>,
    pub max_response_tokens: Option<i64>,
    pub history: Option<Vec<BridgeHistoryEntry>>,
    pub model: Option<String>,
    pub schema: Option<String>,
    /// The person said that a turn too long for this machine may go to
    /// Apple's Private Cloud Compute. Without it the child keeps the turn
    /// here, or refuses it by name.
    pub cloud: bool,
}

/// Client-side failure taxonomy: transport-shaped, never the bridge's named
/// turn codes (those arrive as [`BridgeEvent::Failed`]).
#[derive(Debug)]
pub enum BridgeError {
    Unavailable(String),
    Protocol(String),
    Refused { code: String, message: String },
}

impl BridgeError {
    pub fn is_transient(&self) -> bool {
        matches!(self, BridgeError::Refused { code, .. }
            if matches!(code.as_str(), "bridge_busy" | "rate_limited" | "concurrent_requests"))
    }
}

impl std::fmt::Display for BridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BridgeError::Unavailable(detail) => {
                write!(f, "the AFM bridge is not available: {detail}")
            }
            BridgeError::Protocol(detail) => {
                write!(f, "the AFM bridge protocol broke: {detail}")
            }
            BridgeError::Refused { code, message } => {
                f.write_str(format!("{code} {message}").trim_end())
            }
        }
    }
}

impl std::error::Error for BridgeError {}

const REFUSAL_CAP: usize = 200;

const ANSWER_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

fn tag_request(id: &str, text: &str) -> serde_json::Value {
    json!({
        "id": id,
        "op": "tag",
        "tier": "on_device",
        "limit": crate::service::topics::MAX_TOPICS,
        "text": text,
    })
}

pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
pub const MAX_BRIDGE_BYTES: usize = 64 * 1024 * 1024;
const WRITE_DEADLINE: std::time::Duration =
    std::time::Duration::from_secs(crate::config::CHAT_TURN_TIMEOUT_SECS / 2);
const MAX_UNWRITTEN_FRAMES: usize = 16;
const SILENCE_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);
const PATIENCE: std::time::Duration =
    std::time::Duration::from_secs(crate::config::CHAT_TURN_TIMEOUT_SECS);

#[derive(Debug, Clone, Copy)]
struct Ending {
    code: &'static str,
    message: &'static str,
}

const EXITED: Ending = Ending {
    code: "bridge_exited",
    message: "the bridge process exited",
};
const FRAME_TOO_LARGE: Ending = Ending {
    code: "bridge_frame_too_large",
    message: "a bridge frame is over its cap",
};
const RUN_TOO_LARGE: Ending = Ending {
    code: "bridge_run_too_large",
    message: "the bridge said more than one run may hold",
};
const WRITE_STALLED: Ending = Ending {
    code: "bridge_write_stalled",
    message: "the bridge did not take the request in time",
};
const SILENT: Ending = Ending {
    code: "bridge_silent",
    message: "the bridge stopped answering",
};

impl Ending {
    fn failed(self) -> BridgeEvent {
        BridgeEvent::Failed {
            code: self.code.to_owned(),
            message: Some(self.message.to_owned()),
            shortfall_tokens: None,
            feedback: None,
        }
    }
}

impl std::fmt::Display for Ending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct BridgeBounds {
    pub frame_bytes: usize,
    pub run_bytes: usize,
    pub write_deadline: std::time::Duration,
    pub silence: std::time::Duration,
    pub answer: std::time::Duration,
    pub patience: std::time::Duration,
}

impl Default for BridgeBounds {
    fn default() -> Self {
        Self {
            frame_bytes: MAX_FRAME_BYTES,
            run_bytes: MAX_BRIDGE_BYTES,
            write_deadline: WRITE_DEADLINE,
            silence: SILENCE_LIMIT,
            answer: ANSWER_WAIT,
            patience: PATIENCE,
        }
    }
}

/// The live child + the pending-turn table.
pub struct AfmBridge {
    child: Arc<Mutex<Child>>,
    frames: mpsc::Sender<Frame>,
    bounds: BridgeBounds,
    ended: Arc<OnceLock<Ending>>,
    pending: Pending,
    capabilities: OnceLock<Arc<BridgeCapabilities>>,
}

impl AfmBridge {
    /// Spawn the child and start its reader task. The reader is the ONLY
    /// consumer of stdout; every line routes by id to the registered sender,
    /// and a dead child fails all pending turns at once.
    pub fn spawn(path: &Path) -> Result<Arc<Self>, BridgeError> {
        Self::spawn_within(path, BridgeBounds::default())
    }

    pub fn spawn_within(path: &Path, bounds: BridgeBounds) -> Result<Arc<Self>, BridgeError> {
        // A cleared environment: the kernel's secrets and knobs never reach
        // the child; it keeps only what a macOS process needs to start.
        let keep = std::env::vars_os().filter(|(key, _)| {
            matches!(
                key.to_string_lossy().as_ref(),
                "PATH" | "HOME" | "TMPDIR" | "LANG" | "LC_ALL" | "LC_CTYPE" | "USER"
            )
        });
        let mut child = Command::new(path)
            .env_clear()
            .envs(keep)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| BridgeError::Unavailable(format!("spawn {path:?}: {e}")))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| BridgeError::Protocol("no stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| BridgeError::Protocol("no stdout".into()))?;

        let child = Arc::new(Mutex::new(child));
        let ended = Arc::new(OnceLock::new());
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let reader_child = Arc::clone(&child);
        let reader_ended = Arc::clone(&ended);
        let reader_pending = Arc::clone(&pending);
        std::thread::spawn(move || {
            let ending = read_frames(stdout, bounds, &reader_pending);
            reader_ended.get_or_init(|| ending);
            // Child exit: every pending turn fails at once, by name — a
            // caller holding a stream must learn the bridge died, not hang
            // until the router's timeout.
            fail_all_pending(&reader_pending, ending);
            end_child(&reader_child);
        });
        let (frames, unwritten) = mpsc::channel(MAX_UNWRITTEN_FRAMES);
        std::thread::spawn(move || write_frames(stdin, unwritten));

        Ok(Arc::new(Self {
            child,
            frames,
            bounds,
            ended,
            pending,
            capabilities: OnceLock::new(),
        }))
    }

    /// The measured capabilities, requested once and cached for the child's
    /// lifetime (the bridge caches its own side identically).
    pub async fn capabilities(&self) -> Result<Arc<BridgeCapabilities>, BridgeError> {
        if let Some(cached) = self.capabilities.get() {
            return Ok(Arc::clone(cached));
        }
        let wait = self.bounds.silence + self.bounds.answer;
        tokio::time::timeout(wait, self.measured())
            .await
            .unwrap_or_else(|_| Err(BridgeError::Unavailable(self.give_up().to_string())))
    }

    async fn measured(&self) -> Result<Arc<BridgeCapabilities>, BridgeError> {
        let (tx, mut rx) = mpsc::channel::<BridgeEvent>(16);
        let id = uuid::Uuid::new_v4().to_string();
        self.expect_replies(&id, tx)?;
        self.write_line(&json!({ "id": id, "op": "capabilities" }))
            .await?;
        // Deltas never precede a capabilities reply, but the reader speaks
        // one event type; treat Final-ish payloads generically below.
        while let Some(event) = rx.recv().await {
            match event {
                BridgeEvent::Failed { code, message, .. } => {
                    self.pending
                        .lock()
                        .expect("bridge pending lock")
                        .remove(&id);
                    return Err(BridgeError::Protocol(format!(
                        "capabilities failed: {code} {message:?}"
                    )));
                }
                BridgeEvent::Delta { .. } => continue,
                BridgeEvent::Final { text, .. } => {
                    let caps: BridgeCapabilities = serde_json::from_str(&text)
                        .map_err(|e| BridgeError::Protocol(format!("capabilities body: {e}")))?;
                    let caps = Arc::new(caps);
                    // Once per child: two first turns can race here, and only
                    // the one that fills the cache logs.
                    if self.capabilities.set(Arc::clone(&caps)).is_ok() {
                        tracing::info!("{}", caps.private_cloud_summary());
                    }
                    self.pending
                        .lock()
                        .expect("bridge pending lock")
                        .remove(&id);
                    return Ok(caps);
                }
            }
        }
        Err(BridgeError::Unavailable(
            "the bridge closed before answering capabilities".into(),
        ))
    }

    /// Begin one streamed turn. DROPPING the receiver cancels the turn (the
    /// bridge abandons its task; the session survives), and so does dropping
    /// this call before it returns.
    pub async fn turn(
        self: &Arc<Self>,
        request: BridgeTurn,
    ) -> Result<(String, mpsc::Receiver<BridgeEvent>), BridgeError> {
        let id = uuid::Uuid::new_v4().to_string();
        let (tx, rx) = mpsc::channel::<BridgeEvent>(64);
        let settled = self.expect_replies(&id, tx.clone())?;
        let mut running = RunningTurn {
            bridge: Arc::clone(self),
            id: id.clone(),
            settled: false,
        };
        let mut body = json!({
            "id": id,
            "op": "turn",
            "session": request.session,
            "prompt": request.prompt,
        });
        if let Some(instructions) = &request.instructions {
            body["instructions"] = json!(instructions);
        }
        if let Some(cap) = request.max_response_tokens {
            body["maxResponseTokens"] = json!(cap);
        }
        if let Some(history) = &request.history {
            body["history"] = json!(
                history
                    .iter()
                    .map(|e| json!({ "role": e.role, "text": e.text }))
                    .collect::<Vec<_>>()
            );
        }
        if let Some(model) = &request.model {
            body["model"] = json!(model);
        }
        // THE WIRE SCHEMA (round 14 Arm A): written ONLY when present —
        // a schema-absent turn serializes byte-identically to the
        // pre-field wire (the KT-3 control).
        if let Some(schema) = &request.schema {
            body["schema"] = json!(schema);
        }
        if request.cloud {
            body["cloud"] = json!(true);
        }
        if let Err(e) = self.write_line(&body).await {
            running.settled = true;
            self.pending
                .lock()
                .expect("bridge pending lock")
                .remove(&id);
            return Err(e);
        }
        tokio::spawn(running.watched(settled, tx));
        Ok((id, rx))
    }

    async fn attend(&self, id: &str, mut settled: watch::Receiver<bool>) -> bool {
        let mut last = tokio::time::Instant::now();
        loop {
            let heard = tokio::time::timeout(self.bounds.silence, settled.changed()).await;
            let heard = match heard {
                Ok(heard) => Some(heard),
                Err(_) => tokio::select! {
                    biased;
                    heard = settled.changed() => Some(heard),
                    answers = self.still_answers() => {
                        if !answers {
                            self.give_up();
                            return true;
                        }
                        None
                    }
                },
            };
            match heard {
                Some(Ok(())) if !*settled.borrow_and_update() => {
                    last = tokio::time::Instant::now();
                }
                Some(_) => return *settled.borrow(),
                None if last.elapsed() >= self.bounds.patience => {
                    let route = self.pending.lock().expect("bridge pending lock").remove(id);
                    if let Some(route) = route {
                        route.deliver_terminal(SILENT.failed());
                    }
                    return false;
                }
                None => {}
            }
        }
    }

    async fn still_answers(&self) -> bool {
        let id = uuid::Uuid::new_v4().to_string();
        let (tx, mut rx) = mpsc::channel::<BridgeEvent>(1);
        if self.expect_replies(&id, tx).is_err() {
            return false;
        }
        let question = json!({ "id": id, "op": "capabilities" });
        let answer =
            async { self.write_line(&question).await.is_ok() && rx.recv().await.is_some() };
        let answers = tokio::time::timeout(self.bounds.answer, answer)
            .await
            .unwrap_or(false);
        self.pending
            .lock()
            .expect("bridge pending lock")
            .remove(&id);
        answers
    }

    fn give_up(&self) -> Ending {
        let ending = *self.ended.get_or_init(|| SILENT);
        tracing::warn!("afm bridge: ended ({ending})");
        fail_all_pending(&self.pending, ending);
        let child = Arc::clone(&self.child);
        std::thread::spawn(move || end_child(&child));
        ending
    }

    /// Warm a session's model before its first turn: `session.prewarm(
    /// promptPrefix:)` on the child. The instructions ride the request so
    /// the prewarm ALSO creates the session under the instructions law (a
    /// later turn with changed instructions is still refused by name).
    /// The seeded history rides too — a prewarm that materializes the
    /// session WITHOUT the seed would poison seeding (the turn's later
    /// seed is ignored once the session lives). Fire-and-await: the child
    /// answers `ok` once the prefix is loaded.
    pub async fn prewarm(
        &self,
        session: &str,
        instructions: Option<&str>,
        history: Option<&[BridgeHistoryEntry]>,
        model: Option<&str>,
    ) -> Result<bool, BridgeError> {
        let id = uuid::Uuid::new_v4().to_string();
        let (tx, mut rx) = mpsc::channel::<BridgeEvent>(16);
        let settled = self.expect_replies(&id, tx)?;
        let mut body = json!({
            "id": id,
            "op": "prewarm",
            "session": session,
        });
        if let Some(instructions) = instructions {
            body["instructions"] = json!(instructions);
        }
        if let Some(history) = history {
            body["history"] = json!(
                history
                    .iter()
                    .map(|e| json!({ "role": e.role, "text": e.text }))
                    .collect::<Vec<_>>()
            );
        }
        if let Some(model) = model {
            body["model"] = json!(model);
        }
        if let Err(e) = self.write_line(&body).await {
            self.pending
                .lock()
                .expect("bridge pending lock")
                .remove(&id);
            return Err(e);
        }
        self.attend(&id, settled).await;
        while let Some(event) = rx.recv().await {
            match event {
                BridgeEvent::Failed { code, message, .. } => {
                    self.pending
                        .lock()
                        .expect("bridge pending lock")
                        .remove(&id);
                    return Err(BridgeError::Protocol(format!(
                        "prewarm failed: {code} {message:?}"
                    )));
                }
                BridgeEvent::Delta { .. } => continue,
                BridgeEvent::Final { .. } => {
                    self.pending
                        .lock()
                        .expect("bridge pending lock")
                        .remove(&id);
                    return Ok(true);
                }
            }
        }
        Err(BridgeError::Unavailable(
            "the bridge closed before answering prewarm".into(),
        ))
    }

    pub async fn tag(&self, text: &str) -> Result<Vec<String>, BridgeError> {
        #[derive(Deserialize)]
        struct Told {
            topics: Vec<String>,
        }

        let id = uuid::Uuid::new_v4().to_string();
        let (tx, mut rx) = mpsc::channel::<BridgeEvent>(1);
        self.expect_replies(&id, tx)?;
        let mut told = self
            .write_line(&tag_request(&id, text))
            .await
            .map(|()| None);
        if told.is_ok() {
            told = tokio::time::timeout(ANSWER_WAIT, rx.recv())
                .await
                .map_err(|_| BridgeError::Unavailable("no topics in time".into()));
        }
        self.pending
            .lock()
            .expect("bridge pending lock")
            .remove(&id);
        let told = told?.ok_or_else(|| BridgeError::Unavailable("the bridge closed".into()))?;
        match told {
            BridgeEvent::Final { text, .. } => serde_json::from_str::<Told>(&text)
                .map(|told| told.topics)
                .map_err(|e| BridgeError::Protocol(format!("topics body: {e}"))),
            BridgeEvent::Failed { code, message, .. } => {
                let shown = |text: &str, cap: usize| {
                    crate::gate::sanitize_read(
                        &super::executor_impl::neutral(text, cap),
                        true,
                        &None,
                    )
                };
                Err(BridgeError::Refused {
                    code: shown(&code, 64),
                    message: shown(&message.unwrap_or_default(), REFUSAL_CAP),
                })
            }
            BridgeEvent::Delta { .. } => Err(BridgeError::Protocol("a delta for a tag".into())),
        }
    }

    /// Cancel an in-flight turn by its SSE-facing request id. The bridge
    /// treats an unknown id as a no-op ("already done" == "never existed").
    pub fn cancel(&self, bridge_id: &str) {
        let cancel = json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "op": "cancel",
            "target": bridge_id,
        });
        let queued = self.framed(&cancel).is_ok_and(|line| {
            let frame = Frame {
                line,
                written: None,
            };
            self.frames.try_send(frame).is_ok()
        });
        if !queued {
            tracing::debug!("afm bridge: a cancel found no room");
        }
    }

    fn expect_replies(
        &self,
        id: &str,
        tx: mpsc::Sender<BridgeEvent>,
    ) -> Result<watch::Receiver<bool>, BridgeError> {
        let mut pending = self.pending.lock().expect("bridge pending lock");
        if let Some(ending) = self.ended.get() {
            return Err(BridgeError::Unavailable(ending.to_string()));
        }
        let route = Route::new(tx);
        let settled = route.settled.subscribe();
        pending.insert(id.to_owned(), route);
        Ok(settled)
    }

    fn framed(&self, value: &serde_json::Value) -> Result<Vec<u8>, BridgeError> {
        let mut line = serde_json::to_vec(value)
            .map_err(|e| BridgeError::Protocol(format!("bridge request: {e}")))?;
        if line.len() > self.bounds.frame_bytes {
            return Err(BridgeError::Protocol(FRAME_TOO_LARGE.to_string()));
        }
        line.push(b'\n');
        Ok(line)
    }

    async fn write_line(&self, value: &serde_json::Value) -> Result<(), BridgeError> {
        let line = self.framed(value)?;
        let (written, told) = oneshot::channel();
        let frame = Frame {
            line,
            written: Some(written),
        };
        let write = async {
            self.frames.send(frame).await.map_err(|_| broken_pipe())?;
            told.await.map_err(|_| broken_pipe())?
        };
        match tokio::time::timeout(self.bounds.write_deadline, write).await {
            Ok(done) => done.map_err(|e: std::io::Error| {
                BridgeError::Unavailable(format!("writing to the bridge failed: {e}"))
            }),
            Err(_) => {
                self.ended.get_or_init(|| WRITE_STALLED);
                Err(BridgeError::Unavailable(WRITE_STALLED.to_string()))
            }
        }
    }

    /// Whether the child is still alive (best-effort; the reader's
    /// fail-all-pending is the authoritative signal).
    pub fn alive(&self) -> bool {
        self.ended.get().is_none()
            && self
                .child
                .lock()
                .expect("bridge child lock")
                .try_wait()
                .map(|status| status.is_none())
                .unwrap_or(false)
    }
}

struct RunningTurn {
    bridge: Arc<AfmBridge>,
    id: String,
    settled: bool,
}

impl RunningTurn {
    async fn watched(mut self, settled: watch::Receiver<bool>, tx: mpsc::Sender<BridgeEvent>) {
        let bridge = Arc::clone(&self.bridge);
        tokio::select! {
            biased;
            settled = bridge.attend(&self.id, settled) => self.settled = settled,
            () = tx.closed() => {}
        }
    }
}

impl Drop for RunningTurn {
    fn drop(&mut self) {
        if !self.settled {
            self.bridge.cancel(&self.id);
        }
    }
}

struct Frame {
    line: Vec<u8>,
    written: Option<oneshot::Sender<std::io::Result<()>>>,
}

fn broken_pipe() -> std::io::Error {
    std::io::ErrorKind::BrokenPipe.into()
}

fn write_frames(mut stdin: ChildStdin, mut frames: mpsc::Receiver<Frame>) {
    while let Some(Frame { line, written }) = frames.blocking_recv() {
        if written.as_ref().is_some_and(oneshot::Sender::is_closed) {
            continue;
        }
        let done = stdin.write_all(&line);
        let broken = done.is_err();
        if written.is_some_and(|written| written.send(done).is_err()) {
            tracing::debug!("afm bridge: a frame outlived the turn that sent it");
        }
        if broken {
            return;
        }
    }
}

fn read_frames(stdout: impl Read, bounds: BridgeBounds, pending: &Pending) -> Ending {
    let mut reader = BufReader::new(stdout);
    let mut frame = Vec::new();
    let mut said = 0;
    loop {
        frame.clear();
        let room = bounds.frame_bytes.min(bounds.run_bytes - said) + 1;
        match reader
            .by_ref()
            .take(room as u64)
            .read_until(b'\n', &mut frame)
        {
            Ok(0) | Err(_) => return EXITED,
            Ok(read) => said += read,
        }
        if said > bounds.run_bytes {
            return RUN_TOO_LARGE;
        }
        if frame.last() == Some(&b'\n') {
            frame.pop();
        }
        if frame.len() > bounds.frame_bytes {
            return FRAME_TOO_LARGE;
        }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&frame) else {
            continue;
        };
        let id = value.get("id").and_then(|v| v.as_str()).map(str::to_owned);
        let nobody_waits = route_line(pending, id, value);
        if nobody_waits {
            said = 0;
        }
    }
}

fn end_child(child: &Mutex<Child>) {
    let mut child = child
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    super::reap::kill_and_reap(&mut child, "afm bridge");
}

/// The child dies with its bridge: killed, then reaped, so a dropped
/// bridge (a respawn, the process ending its use) leaves no process behind.
impl Drop for AfmBridge {
    fn drop(&mut self) {
        end_child(&self.child);
    }
}

/// Route one parsed stdout line to its pending sender (or cache capabilities
/// in-flight via a synthetic Final — see `capabilities()`).
fn route_line(pending: &Pending, id: Option<String>, value: serde_json::Value) -> bool {
    // The bridge's capabilities reply carries the payload as top-level keys,
    // not as a Final event — normalize it here so `capabilities()` can treat
    // one event shape.
    let event = if value.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        BridgeEvent::Final {
            text: value.to_string(),
            tier: "capabilities".into(),
            turn: 0,
            input_tokens: 0,
            output_tokens: 0,
            abstain: false,
            claims: Vec::new(),
        }
    } else {
        match value.get("event").and_then(|v| v.as_str()) {
            Some("delta") => BridgeEvent::Delta {
                text: value
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_owned(),
                replace: value
                    .get("replace")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            },
            Some("final") => BridgeEvent::Final {
                text: value
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_owned(),
                tier: value
                    .get("tier")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_owned(),
                turn: value.get("turn").and_then(|v| v.as_i64()).unwrap_or(0),
                input_tokens: value
                    .get("inputTokens")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0),
                output_tokens: value
                    .get("outputTokens")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0),
                // ADDITIVE (LL-04 §1.1): absent on an old bridge → the
                // untyped posture (no abstention, no claims), never a parse
                // error.
                abstain: value
                    .get("abstain")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                claims: value
                    .get("claims")
                    .and_then(|v| serde_json::from_value::<Vec<BridgeClaim>>(v.clone()).ok())
                    .unwrap_or_default(),
            },
            Some("error") => BridgeEvent::Failed {
                code: value
                    .get("code")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_owned(),
                message: value
                    .get("message")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned),
                shortfall_tokens: value.get("shortfallTokens").and_then(|v| v.as_i64()),
                feedback: value
                    .get("feedback")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned),
            },
            _ => return false,
        }
    };

    let Some(id) = id else { return false };
    let mut pending = pending.lock().expect("bridge pending lock");
    let Some(route) = pending.get_mut(&id) else {
        return false;
    };
    match event {
        BridgeEvent::Delta { text, replace } => {
            if route.deliver_delta(&text, replace) == Delivery::Gone {
                pending.remove(&id);
            }
        }
        terminal => {
            if let Some(route) = pending.remove(&id) {
                route.deliver_terminal(terminal);
            }
        }
    }
    pending.retain(|_, route| !route.tx.is_closed());
    pending.is_empty()
}

/// The in-flight requests, by bridge id.
type Pending = Arc<Mutex<HashMap<String, Route>>>;

#[derive(Debug, PartialEq, Eq)]
enum Delivery {
    Sent,
    Lagged,
    Gone,
}

/// One request's route from the reader thread to its consumer.
///
/// ## WHY A ROUTE AND NOT A BARE SENDER (the backpressure drop, 2026-12-14)
///
/// The reader is one thread serving every turn, so it must never block on a
/// slow consumer, and it used to `try_send` and DROP what did not fit. The
/// bridge streams SUFFIX deltas (`main.swift`: "emit only the suffix"), so a
/// dropped delta was a silent hole in the answer on screen, and a dropped
/// final ended the stream as a false `bridge_exited` with nothing persisted.
///
/// Now the route keeps the text streamed so far. A delta that does not fit
/// marks the turn lagged; the next delivery that fits is ONE `replace` delta
/// with the whole text, which is the bridge's own revision shape, so every
/// reader already handles it. A terminal event is never dropped: when the
/// channel is full it is handed to a short-lived thread that waits for room
/// (or for the consumer to go away), so the reader keeps serving other turns.
struct Route {
    tx: mpsc::Sender<BridgeEvent>,
    settled: watch::Sender<bool>,
    text: String,
    lagged: bool,
}

impl Route {
    fn new(tx: mpsc::Sender<BridgeEvent>) -> Self {
        Self {
            tx,
            settled: watch::Sender::new(false),
            text: String::new(),
            lagged: false,
        }
    }

    fn deliver_delta(&mut self, text: &str, replace: bool) -> Delivery {
        self.settled.send_replace(false);
        if replace {
            self.text.clear();
        }
        self.text.push_str(text);
        let event = if self.lagged {
            BridgeEvent::Delta {
                text: self.text.clone(),
                replace: true,
            }
        } else {
            BridgeEvent::Delta {
                text: text.to_owned(),
                replace,
            }
        };
        match self.tx.try_send(event) {
            Ok(()) => {
                self.lagged = false;
                Delivery::Sent
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.lagged = true;
                Delivery::Lagged
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Delivery::Gone,
        }
    }

    fn deliver_terminal(self, event: BridgeEvent) {
        self.settled.send_replace(true);
        // A lagged turn gets its resync BEFORE the terminal event, whatever
        // that event is: a reader that renders deltas must not depend on
        // also replacing its text with the final's. One hand-off thread
        // carries both, in order.
        if self.lagged {
            let resync = BridgeEvent::Delta {
                text: self.text,
                replace: true,
            };
            hand_off_all(self.tx, vec![resync, event]);
        } else {
            hand_off_all(self.tx, vec![event]);
        }
    }
}

/// Deliver in order without blocking the reader: what fits goes now; from
/// the first event that does not fit, the rest go on a short-lived thread
/// that waits for room. A consumer that is gone ends the wait at once
/// (`blocking_send` errors on a closed channel).
fn hand_off_all(tx: mpsc::Sender<BridgeEvent>, events: Vec<BridgeEvent>) {
    let mut rest = events.into_iter();
    while let Some(event) = rest.next() {
        match tx.try_send(event) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Closed(_)) => return,
            Err(mpsc::error::TrySendError::Full(event)) => {
                let queued: Vec<BridgeEvent> = std::iter::once(event).chain(rest).collect();
                let spawned = std::thread::Builder::new()
                    .name("afm-bridge-handoff".into())
                    .spawn(move || {
                        for event in queued {
                            if tx.blocking_send(event).is_err() {
                                tracing::debug!(
                                    "afm bridge: consumer left before its terminal event"
                                );
                                return;
                            }
                        }
                    });
                if let Err(e) = spawned {
                    tracing::warn!(error = %e, "afm bridge: terminal hand-off thread failed to start");
                }
                return;
            }
        }
    }
}

fn fail_all_pending(pending: &Pending, ending: Ending) {
    let mut pending = pending.lock().expect("bridge pending lock");
    for (_, route) in pending.drain() {
        route.deliver_terminal(ending.failed());
    }
}

/// The candidate locations of the built bridge child (the shipped-bundle
/// layout first, then the plain swift-build layout). ONE list, shared by
/// the chat spawn path's callers and every lane that drives the real child,
/// so a build-layout change moves all of them together.
#[cfg(test)]
pub(crate) fn bridge_path_candidates() -> Vec<std::path::PathBuf> {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    vec![
        repo_root.join("shell-macos/.build/out/Products/Debug/brain-afm"),
        repo_root.join("shell-macos/.build/arm64-apple-darwin/debug/brain-afm"),
    ]
}

/// The process-wide chat bridge, spawned from the configured path and
/// RESPAWNED when the child dies: a killed `brain-afm` must not 503 the
/// rest of the conversation — the next turn lands on a fresh child and
/// re-seeds its session from the persisted transcript. `None` means "no
/// bridge binary here" — the chat route's named refusal, never a crash:
/// every other surface of the server is unaffected.
static CHAT_BRIDGE: std::sync::RwLock<Option<Arc<AfmBridge>>> = std::sync::RwLock::new(None);

pub fn chat_bridge() -> Option<Arc<AfmBridge>> {
    if let Some(bridge) = CHAT_BRIDGE.read().expect("chat bridge lock").clone()
        && bridge.alive()
    {
        return Some(bridge);
    }
    // The write lock serializes respawns: two racing turns spawn at most
    // one replacement child (the loser re-checks under the lock).
    let mut guard = CHAT_BRIDGE.write().expect("chat bridge lock");
    if let Some(bridge) = guard.clone()
        && bridge.alive()
    {
        return Some(bridge);
    }
    let fresh = match crate::config::afm_bridge_path() {
        Some(path) if path.is_file() => AfmBridge::spawn(&path)
            .map_err(|e| {
                tracing::warn!("chat bridge spawn failed ({e}); chat turns will refuse by name");
                e
            })
            .ok(),
        _ => {
            tracing::info!("no AFM bridge binary; chat turns answer chat_bridge_unavailable");
            None
        }
    };
    *guard = fresh.clone();
    fresh
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stub_bridge(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
        let path = dir.join("afm-stub");
        crate::test_program::write_program(&path, &format!("#!/bin/sh\n{body}\n"));
        path
    }

    #[test]
    fn a_tag_request_names_the_on_device_tier() {
        assert_eq!(
            tag_request("t1", "Garden"),
            json!({ "id": "t1", "op": "tag", "tier": "on_device", "limit": 5, "text": "Garden" })
        );
    }

    #[tokio::test]
    async fn a_tag_reads_the_topics_or_the_helpers_code() {
        let dir = tempfile::TempDir::new().expect("tmp");
        let body = r#"while read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":"\([^"]*\)".*/\1/')
  case "$line" in
    *Garden*) printf '{"id":"%s","ok":true,"topics":["beans","soil"]}\n' "$id" ;;
    *) printf '{"id":"%s","event":"error","code":"topics_unavailable"}\n' "$id" ;;
  esac
done"#;
        let bridge = AfmBridge::spawn(&stub_bridge(dir.path(), body)).expect("spawn");
        assert_eq!(bridge.tag("Garden").await.expect("told"), ["beans", "soil"]);
        let refused = bridge.tag("Shed").await.expect_err("refused").to_string();
        assert!(refused.contains("topics_unavailable"), "{refused}");
        assert!(bridge.pending.lock().expect("pending").is_empty());
    }

    #[tokio::test]
    async fn a_tag_failure_is_named_not_a_broken_protocol() {
        let dir = tempfile::TempDir::new().expect("tmp");
        let body = r#"while read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":"\([^"]*\)".*/\1/')
  case "$line" in
    *Garden*) printf '{"id":"%s","event":"error","code":"refusal","message":"FoundationModels.LanguageModelError 3"}\n' "$id" ;;
    *) printf '{"id":"%s","event":"error","code":"rate_limited","message":"\\u001b[31m<script>x</script>%0900d"}\n' "$id" 7 ;;
  esac
done"#;
        let bridge = AfmBridge::spawn(&stub_bridge(dir.path(), body)).expect("spawn");
        let refused = bridge.tag("Garden").await.expect_err("refused");
        assert_eq!(
            refused.to_string(),
            "refusal FoundationModels.LanguageModelError 3"
        );
        assert!(!refused.is_transient());
        let busy = bridge.tag("Shed").await.expect_err("refused");
        assert!(busy.is_transient());
        let BridgeError::Refused { code, message } = busy else {
            panic!("a named failure is not a broken protocol: {busy}");
        };
        assert_eq!(code, "rate_limited");
        assert!(message.len() <= REFUSAL_CAP, "{}", message.len());
        assert!(!message.contains(['\u{1b}', '<']), "{message}");
    }

    fn a_turn(prompt: String) -> BridgeTurn {
        BridgeTurn {
            session: "bounds".into(),
            prompt,
            instructions: None,
            max_response_tokens: None,
            history: None,
            model: None,
            schema: None,
            cloud: false,
        }
    }

    async fn the_end(rx: &mut mpsc::Receiver<BridgeEvent>) -> BridgeEvent {
        let last = async {
            loop {
                match rx.recv().await.expect("the turn ends by name") {
                    BridgeEvent::Delta { .. } => {}
                    end => return end,
                }
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), last)
            .await
            .expect("the turn ends in time")
    }

    #[tokio::test]
    async fn a_run_over_its_cap_ends_every_pending_turn() {
        let dir = tempfile::TempDir::new().expect("tmp");
        let body = r#"read -r line; read -r other
id=$(printf '%s' "$line" | sed 's/.*"id":"\([^"]*\)".*/\1/')
pad=$(head -c 900 /dev/zero | tr '\0' x)
while printf '{"id":"%s","event":"delta","text":"%s"}\n' "$id" "$pad"; do :; done"#;
        let bounds = BridgeBounds {
            run_bytes: 16 * 1024,
            ..BridgeBounds::default()
        };
        let bridge =
            AfmBridge::spawn_within(&stub_bridge(dir.path(), body), bounds).expect("spawn");
        let (_, mut told) = bridge.turn(a_turn("one".into())).await.expect("begins");
        let (_, mut silent) = bridge.turn(a_turn("two".into())).await.expect("begins");
        for rx in [&mut told, &mut silent] {
            let end = the_end(rx).await;
            assert!(
                matches!(&end, BridgeEvent::Failed { code, .. } if code == "bridge_run_too_large"),
                "{end:?}"
            );
        }
        let refused = bridge.capabilities().await.expect_err("ended").to_string();
        assert!(refused.contains("bridge_run_too_large"), "{refused}");
    }

    #[tokio::test]
    async fn a_run_is_counted_afresh_once_nobody_waits() {
        let dir = tempfile::TempDir::new().expect("tmp");
        let body = r#"pad=$(head -c 900 /dev/zero | tr '\0' x)
while read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":"\([^"]*\)".*/\1/')
  printf '{"id":"%s","event":"final","text":"%s"}\n' "$id" "$pad"
done"#;
        let bounds = BridgeBounds {
            run_bytes: 2048,
            ..BridgeBounds::default()
        };
        let bridge =
            AfmBridge::spawn_within(&stub_bridge(dir.path(), body), bounds).expect("spawn");
        for _ in 0..8 {
            let (_, mut rx) = bridge.turn(a_turn("again".into())).await.expect("begins");
            let end = the_end(&mut rx).await;
            assert!(matches!(end, BridgeEvent::Final { .. }), "{end:?}");
        }
    }

    #[tokio::test]
    async fn a_stalled_write_fails_its_own_turn_and_leaves_no_half_frame() {
        let dir = tempfile::TempDir::new().expect("tmp");
        let read = dir.path().join("read");
        let body = format!(
            r#"read -r line
id=$(printf '%s' "$line" | sed 's/.*"id":"\([^"]*\)".*/\1/')
sleep 2
printf '{{"id":"%s","event":"final","text":"answered"}}\n' "$id"
cat > '{}'"#,
            read.display()
        );
        let bounds = BridgeBounds {
            write_deadline: std::time::Duration::from_millis(300),
            ..BridgeBounds::default()
        };
        let bridge =
            AfmBridge::spawn_within(&stub_bridge(dir.path(), &body), bounds).expect("spawn");
        let (_, mut running) = bridge.turn(a_turn("runs".into())).await.expect("begins");
        let stalled = bridge.turn(a_turn("x".repeat(512 * 1024))).await;
        let stalled = stalled.expect_err("the pipe is full").to_string();
        assert!(stalled.contains("bridge_write_stalled"), "{stalled}");
        assert!(bridge.turn(a_turn("late".into())).await.is_err());

        let end = the_end(&mut running).await;
        assert!(
            matches!(&end, BridgeEvent::Final { text, .. } if text == "answered"),
            "the running turn answers: {end:?}"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut heard = Vec::new();
        while !heard.ends_with(b"\n") && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            heard = std::fs::read(&read).unwrap_or_default();
        }
        let frames: Vec<serde_json::Value> = heard
            .split(|byte| *byte == b'\n')
            .filter(|frame| !frame.is_empty())
            .map(|frame| serde_json::from_slice(frame).expect("a whole frame"))
            .collect();
        assert_eq!(frames.len(), 1, "only the begun frame is finished");
    }

    #[test]
    fn the_private_cloud_line_names_the_reason_and_an_older_child_still_parses() {
        let refused: BridgeCapabilities = serde_json::from_value(json!({
            "window": 4096, "budget": 2710, "languages": ["en"],
            "pccWindow": 32768, "pccEligible": true, "pccGeneration": "refused",
            "pccGuided": true,
            "pccReason": "missing_entitlement (ModelManagerServices.ModelManagerError 1046)",
        }))
        .expect("the current reply parses");
        assert_eq!(
            refused.private_cloud_summary(),
            "private cloud compute: generation=refused \
             reason=missing_entitlement (ModelManagerServices.ModelManagerError 1046) \
             eligible=true guided=true window=32768"
        );
        // An answered probe sends an explicit null reason.
        let answered: BridgeCapabilities = serde_json::from_value(json!({
            "window": 4096, "budget": 2710, "languages": ["en"],
            "pccWindow": 32768, "pccEligible": true, "pccGeneration": "ok",
            "pccGuided": true, "pccReason": null,
        }))
        .expect("an answered probe parses");
        assert!(
            answered
                .private_cloud_summary()
                .starts_with("private cloud compute: generation=ok reason=none")
        );
        // A child from before these fields must not break the chat.
        let older: BridgeCapabilities = serde_json::from_value(json!({
            "window": 4096, "budget": null, "languages": ["en"],
            "pccWindow": null, "pccGeneration": "unavailable",
        }))
        .expect("an older child's reply parses");
        assert_eq!(older.pcc_reason, None);
        assert!(!older.pcc_guided);
    }

    /// The child sees a cleared environment: the kernel's own variables
    /// (here cargo's, standing in for a secret) never reach it.
    #[test]
    fn the_bridge_child_gets_a_cleared_environment() {
        let dir = tempfile::TempDir::new().expect("tmp");
        let out = dir.path().join("env.txt");
        let stub = stub_bridge(dir.path(), &format!("env > '{}'\nsleep 5", out.display()));
        assert!(
            std::env::var_os("CARGO_MANIFEST_DIR").is_some(),
            "cargo sets it"
        );
        let bridge = AfmBridge::spawn(&stub).expect("spawn");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !out.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        let env = std::fs::read_to_string(&out).expect("the stub wrote its env");
        drop(bridge);
        assert!(!env.contains("CARGO_MANIFEST_DIR"), "{env}");
    }

    /// Dropping the bridge kills and reaps its child.
    #[test]
    fn dropping_the_bridge_kills_its_child() {
        let dir = tempfile::TempDir::new().expect("tmp");
        let pidfile = dir.path().join("pid");
        let stub = stub_bridge(
            dir.path(),
            &format!("echo $$ > '{}'\nexec sleep 300", pidfile.display()),
        );
        let bridge = AfmBridge::spawn(&stub).expect("spawn");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !pidfile.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let pid = std::fs::read_to_string(&pidfile)
            .expect("pid")
            .trim()
            .to_owned();
        drop(bridge);
        let alive = || {
            let out = std::process::Command::new("/bin/ps")
                .args(["-o", "stat=", "-p", &pid])
                .output()
                .expect("ps");
            let stat = String::from_utf8_lossy(&out.stdout).trim().to_string();
            !stat.is_empty() && !stat.starts_with('Z')
        };
        let gone_by = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while alive() && std::time::Instant::now() < gone_by {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!alive(), "the bridge child {pid} outlived its bridge");
    }

    /// The pinned protocol: drive the REAL bridge binary when it is built
    /// (the suite's own build produces it), asserting the wire contract the
    /// handler depends on. Skipped-with-prejudice when the binary is absent
    /// — the shell-macos suite owns the binary's own pins.
    #[tokio::test]
    async fn the_real_bridge_answers_capabilities_and_a_refusal_by_name() {
        let candidates = bridge_path_candidates();
        let Some(binary) = candidates.iter().find(|p| p.is_file()) else {
            eprintln!(
                "brain-afm not built; run `swift build` in shell-macos — SKIPPING (owned by the Swift suite)"
            );
            return;
        };
        let bridge = AfmBridge::spawn(binary).expect("spawn the real bridge");
        let caps = bridge.capabilities().await.expect("capabilities");
        assert_eq!(
            caps.window, 4096,
            "the on-device window is the measured 4096"
        );
        assert_eq!(
            caps.pcc_window,
            Some(32768),
            "the PCC window reads back 32,768 even while generation is refused"
        );
        // A turn BEFORE capabilities on a FRESH bridge child is refused by
        // name — spawn a second child to prove the ordering law.
        let fresh = AfmBridge::spawn(binary).expect("spawn fresh");
        let (_bridge_id, mut rx) = fresh
            .turn(BridgeTurn {
                session: "s".into(),
                prompt: "hi".into(),
                instructions: None,
                max_response_tokens: None,
                history: None,
                model: None,
                schema: None,
                cloud: false,
            })
            .await
            .expect("turn begins");
        match rx.recv().await {
            Some(BridgeEvent::Failed { code, .. }) => {
                assert_eq!(code, "bad_request", "the refusal is named");
            }
            other => panic!("expected the named refusal, got {other:?}"),
        }
    }

    /// THE TYPED MIRROR (LL-04 §1.1's kernel half): a final carrying the
    /// bridge's guided-generation fields parses into the typed event, and a
    /// final carrying NONE of them (an old bridge, pre-LL-04) parses
    /// additively — `false` / empty, never an error.
    #[test]
    fn the_typed_final_mirror_parses_and_defaults_additive() {
        let typed = serde_json::json!({
            "id": "t1", "event": "final",
            "text": "Green tea contains EGCG.",
            "tier": "on_device", "turn": 3,
            "inputTokens": 120, "outputTokens": 24,
            "abstain": false,
            "claims": [
                {"text": "Green tea contains EGCG.", "cites": [0, 2]},
                {"text": "It also carries L-theanine.", "cites": [1]}
            ],
        });
        let event = parse_final_line(typed);
        let BridgeEvent::Final {
            abstain, claims, ..
        } = event
        else {
            panic!("the typed final parses to a Final");
        };
        assert!(!abstain);
        assert_eq!(claims.len(), 2, "both claims cross verbatim");
        assert_eq!(claims[0].cites, vec![0, 2]);
        assert_eq!(claims[1].text, "It also carries L-theanine.");

        let abstaining = serde_json::json!({
            "id": "t2", "event": "final",
            "text": "", "tier": "on_device", "turn": 4,
            "inputTokens": 9, "outputTokens": 1,
            "abstain": true, "claims": [],
        });
        let BridgeEvent::Final {
            abstain, claims, ..
        } = parse_final_line(abstaining)
        else {
            panic!("the abstaining final parses to a Final");
        };
        assert!(abstain, "the model's abstention crosses");
        assert!(claims.is_empty(), "an abstention carries no claims");

        // The ADDITIVE law: an old bridge's final has neither key.
        let legacy = serde_json::json!({
            "id": "t3", "event": "final",
            "text": "prose only", "tier": "on_device", "turn": 5,
            "inputTokens": 1, "outputTokens": 2,
        });
        let BridgeEvent::Final {
            abstain, claims, ..
        } = parse_final_line(legacy)
        else {
            panic!("the legacy final parses to a Final");
        };
        assert!(!abstain, "absent abstain defaults false");
        assert!(claims.is_empty(), "absent claims default empty");
    }

    /// CG-10 E3, the model field's behavioral half: the field is
    /// additive-optional on the wire and the CHILD owns the gate. An unknown
    /// id is `bad_request` naming the id, refused at PARSE time — no
    /// registry slot, no model work, no capabilities needed beyond the
    /// ordering law — so this half is machine-independent. (Red-proof:
    /// damage the child's `resolveWireModel` to pass unknown ids through →
    /// this pin reds; revert → green.)
    ///
    /// AMENDED 2026-11-06 (the CG-11 roster amendment): the pin's second
    /// arm asserted `qwen3.5-9b-4bit` refuses `model_excluded` with the
    /// roster cause — and the ADMISSION of that id by measurement retired
    /// the exclusion, so this mirror redded on the next run (the mirrors
    /// doing their job again: a Swift-side roster flip redded the Rust
    /// assert). The excluded arm is GONE because there is no excluded id:
    /// the admission's machine-independent coverage lives on the Swift
    /// side (the routing pins + the allCases XOR law); if a FUTURE
    /// exclusion enters, its arm comes back HERE — parse-time, cause as
    /// the message — per the same law this pin has always held.
    #[tokio::test]
    async fn the_model_field_refuses_unknown_ids_by_name() {
        let candidates = bridge_path_candidates();
        let Some(binary) = candidates.iter().find(|p| p.is_file()) else {
            eprintln!(
                "brain-afm not built; run `swift build` in shell-macos — SKIPPING (owned by the Swift suite)"
            );
            return;
        };
        let bridge = AfmBridge::spawn(binary).expect("spawn the real bridge");
        bridge.capabilities().await.expect("capabilities first");

        // An unknown id: bad_request, and the refusal NAMES the id.
        let (_id, mut rx) = bridge
            .turn(BridgeTurn {
                session: "cg10-unknown-model".into(),
                prompt: "hi".into(),
                instructions: None,
                max_response_tokens: None,
                history: None,
                model: Some("no-such-model".into()),
                schema: None,
                cloud: false,
            })
            .await
            .expect("turn begins");
        match rx.recv().await {
            Some(BridgeEvent::Failed { code, message, .. }) => {
                assert_eq!(code, "bad_request", "an unknown model refuses by name");
                let said = message.unwrap_or_default();
                assert!(
                    said.contains("no-such-model"),
                    "the refusal must name the offending id, got: {said}"
                );
            }
            other => panic!("expected the named refusal, got {other:?}"),
        }
    }

    /// CG-10 E3, the model lock: a session's model is fixed at first use —
    /// the conversation lives in ONE ledger — and a mismatching later
    /// request refuses `model_locked` as a REGISTRY decision (machine
    /// posture cannot reorder it: the lock is decided before any
    /// materialization, so it holds even where the first tier could not
    /// materialize at all). (Red-proof: damage the lock comparison in the
    /// child's resolve → this pin reds; revert → green.)
    #[tokio::test]
    async fn a_session_model_is_locked_at_first_use() {
        let candidates = bridge_path_candidates();
        let Some(binary) = candidates.iter().find(|p| p.is_file()) else {
            eprintln!(
                "brain-afm not built; run `swift build` in shell-macos — SKIPPING (owned by the Swift suite)"
            );
            return;
        };
        let bridge = AfmBridge::spawn(binary).expect("spawn the real bridge");
        bridge.capabilities().await.expect("capabilities first");

        // First use WITHOUT the field: the AFM slot is born here (the
        // prewarm may answer ok or model_unavailable — machine posture —
        // but the SLOT exists either way, which is the registry-first law).
        let _ = bridge
            .prewarm(
                "cg10-locked-session",
                Some("You ground answers."),
                None,
                None,
            )
            .await;

        // The mismatching tier refuses, named, with BOTH ids.
        let locked = bridge
            .prewarm(
                "cg10-locked-session",
                Some("You ground answers."),
                None,
                Some("qwen3-8b-4bit"),
            )
            .await;
        match locked {
            Err(BridgeError::Protocol(text)) => {
                assert!(
                    text.contains("model_locked"),
                    "the mismatch refuses by name, got: {text}"
                );
                assert!(
                    text.contains("qwen3-8b-4bit") && text.contains("afm3-core"),
                    "the refusal names both sides of the mismatch, got: {text}"
                );
            }
            other => panic!("expected the model_locked refusal, got {other:?}"),
        }
    }

    /// THE CROSS-SURFACE DRIFT PIN: the Rust mirror (`BridgeClaim`,
    /// `BridgeEvent::Final`) and the Swift child's schema must name the
    /// SAME wire vocabulary. The Swift file is not compiled in this lane,
    /// so the pin reads the declaration out of the source tree — the same
    /// posture the docs-truth pins take with documents. A renamed Swift
    /// property or a renamed Rust field reds THIS pin, in THIS lane.
    #[test]
    fn the_swift_child_declares_the_typed_schema_the_mirror_parses() {
        let schema = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/shell-macos/Sources/AppleFMProbe/GroundedAnswer.swift"
        ))
        .expect("the Swift schema file is in the tree");
        for declaration in [
            "@Generable",
            "public struct GroundedAnswer",
            "public var abstain: Bool",
            "public var answer: String",
            "public var claims: [GroundedClaim]",
            "public struct GroundedClaim",
            "public var text: String",
            "public var cites: [Int]",
        ] {
            assert!(
                schema.contains(declaration),
                "the Swift schema drifted from the mirror: missing `{declaration}`"
            );
        }
        // And the bridge child still streams the typed shape end to end.
        let child = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/shell-macos/Sources/brain-afm/main.swift"
        ))
        .expect("the bridge child is in the tree");
        assert!(
            child.contains("generating: GroundedAnswer.self"),
            "the child must ask the model for the TYPED answer, not prose"
        );
        assert!(
            child.contains("\"abstain\": typed.abstain")
                && child.contains("\"claims\": typed.claims"),
            "the child's final event must carry the typed fields verbatim"
        );
    }

    /// PREWARM ROUND-TRIP (T-1): the `prewarm` op warms the session's
    /// model before its first turn, and an unknown op is refused BY NAME
    /// (the child's own default arm — the refusal is the contract).
    #[tokio::test]
    async fn the_real_bridge_answers_prewarm_and_refuses_unknown_ops_by_name() {
        let candidates = bridge_path_candidates();
        let Some(binary) = candidates.iter().find(|p| p.is_file()) else {
            eprintln!(
                "brain-afm not built; run `swift build` in shell-macos — SKIPPING (owned by the Swift suite)"
            );
            return;
        };
        let bridge = AfmBridge::spawn(binary).expect("spawn the real bridge");
        bridge.capabilities().await.expect("capabilities first");
        let warmed = bridge
            .prewarm(
                "pw-session",
                Some("You are a memory-grounded assistant."),
                None,
                None,
            )
            .await
            .expect("prewarm round-trips");
        assert!(warmed, "the prewarm op answers ok");
        // The unknown-op refusal is named by the child's default arm.
        let (tx, mut rx) = mpsc::channel::<BridgeEvent>(16);
        let id = "unknown-op-probe".to_string();
        bridge
            .pending
            .lock()
            .expect("bridge pending lock")
            .insert(id.clone(), Route::new(tx));
        bridge
            .write_line(&json!({ "id": id, "op": "frobnicate" }))
            .await
            .expect("write the unknown op");
        match rx.recv().await {
            Some(BridgeEvent::Failed { code, message, .. }) => {
                assert_eq!(code, "bad_request", "the refusal is named");
                assert!(
                    message
                        .as_deref()
                        .unwrap_or_default()
                        .contains("unknown op frobnicate"),
                    "the refusal names the op: {message:?}"
                );
            }
            other => panic!("expected the named refusal, got {other:?}"),
        }
    }

    /// UNSEEDABLE HISTORY IS REFUSED BY NAME (T-3): a fresh session whose
    /// seeded history cannot fit the measured budget never starts — the
    /// refusal is named (`history_unseedable`), and the transcript is
    /// unchanged (the session still answers a normal turn afterwards).
    #[tokio::test]
    async fn the_real_bridge_refuses_unseedable_history_by_name() {
        let candidates = bridge_path_candidates();
        let Some(binary) = candidates.iter().find(|p| p.is_file()) else {
            eprintln!(
                "brain-afm not built; run `swift build` in shell-macos — SKIPPING (owned by the Swift suite)"
            );
            return;
        };
        let bridge = AfmBridge::spawn(binary).expect("spawn the real bridge");
        bridge.capabilities().await.expect("capabilities first");
        // A fresh session seeded with far more transcript than the 2,710
        // budget can hold: the child must refuse by name, not truncate
        // silently into amnesia.
        let huge = "x".repeat(40_000);
        let (tx, mut rx) = mpsc::channel::<BridgeEvent>(64);
        let id = "oversize-seed-probe".to_string();
        bridge
            .pending
            .lock()
            .expect("bridge pending lock")
            .insert(id.clone(), Route::new(tx));
        bridge
            .write_line(&json!({
                "id": id,
                "op": "turn",
                "session": "seed-too-big",
                "prompt": "hello",
                "instructions": "You are a memory-grounded assistant.",
                "history": [{"role": "user", "text": huge}],
            }))
            .await
            .expect("write the oversize turn");
        match rx.recv().await {
            Some(BridgeEvent::Failed { code, .. }) => {
                assert_eq!(
                    code, "history_unseedable",
                    "the oversize seed is refused by name"
                );
            }
            other => panic!("expected the named refusal, got {other:?}"),
        }
        // Transcript unchanged: the same session key still serves a
        // normal turn (the refusal poisoned nothing).
        let (_bridge_id, mut rx2) = bridge
            .turn(BridgeTurn {
                session: "seed-too-big".into(),
                prompt: "Green tea is rich in EGCG. What is green tea?".into(),
                instructions: Some("You are a memory-grounded assistant.".into()),
                // A typed answer is a structure (abstain, prose, then each
                // claim with its cites) and needs about 117 output tokens on
                // this prompt; a cap of 64 cut it off inside the first claim
                // and the bridge answered `generation_failed`, which this pin
                // read as a poisoned session. 512 is the chat's default.
                max_response_tokens: Some(512),
                history: None,
                model: None,
                schema: None,
                cloud: false,
            })
            .await
            .expect("turn begins");
        let mut saw_final = false;
        while let Some(ev) = rx2.recv().await {
            if matches!(ev, BridgeEvent::Final { .. }) {
                saw_final = true;
                break;
            }
        }
        assert!(saw_final, "the refused seed left the session usable");
    }

    /// One `event: final` JSON line through the real parser path.
    fn parse_final_line(value: serde_json::Value) -> BridgeEvent {
        let pending = new_pending();
        let (tx, mut rx) = mpsc::channel::<BridgeEvent>(4);
        let id = value
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("t")
            .to_owned();
        register(&pending, &id, tx);
        route_line(&pending, Some(id), value);
        match rx.try_recv() {
            Ok(event) => event,
            Err(e) => panic!("the parser dropped the final line: {e}"),
        }
    }

    /// THE S6 MARKER CROSSES THE BOUNDARY (the drift the live run caught):
    /// an error line carrying `feedback:"attached"` parses with the marker
    /// INTACT — the kernel's audit copy sees the attachment, not a silently
    /// dropped field. An error line WITHOUT the field (an old bridge)
    /// parses `None` — the additive law, never a parse error.
    #[test]
    fn failed_events_carry_the_feedback_marker_and_default_to_none() {
        let with = parse_final_line(serde_json::json!({
            "id": "e1", "event": "error", "code": "generation_failed",
            "message": "May contain sensitive content", "shortfallTokens": null,
            "feedback": "attached"
        }));
        let BridgeEvent::Failed {
            code,
            feedback,
            shortfall_tokens,
            ..
        } = with
        else {
            panic!("an error line must parse as Failed");
        };
        assert_eq!(code, "generation_failed");
        assert_eq!(feedback.as_deref(), Some("attached"));
        assert_eq!(shortfall_tokens, None);

        let without = parse_final_line(serde_json::json!({
            "id": "e2", "event": "error", "code": "conversation_does_not_fit",
            "shortfallTokens": 1234
        }));
        let BridgeEvent::Failed {
            feedback,
            shortfall_tokens,
            ..
        } = without
        else {
            panic!("the legacy error line must parse as Failed");
        };
        assert_eq!(
            feedback, None,
            "an old bridge carries no marker — additive default"
        );
        assert_eq!(shortfall_tokens, Some(1234));
    }

    fn new_pending() -> Pending {
        Arc::new(Mutex::new(HashMap::new()))
    }

    fn register(pending: &Pending, id: &str, tx: mpsc::Sender<BridgeEvent>) {
        pending
            .lock()
            .expect("pending lock")
            .insert(id.to_owned(), Route::new(tx));
    }

    /// Drain everything already queued, without waiting.
    fn drain(rx: &mut mpsc::Receiver<BridgeEvent>) -> Vec<BridgeEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push(ev);
        }
        out
    }

    /// Rebuild the text a reader sees from the deltas it received.
    fn reconstruct(events: &[BridgeEvent]) -> String {
        let mut text = String::new();
        for ev in events {
            if let BridgeEvent::Delta { text: t, replace } = ev {
                if *replace {
                    text.clear();
                }
                text.push_str(t);
            }
        }
        text
    }

    /// THE BACKPRESSURE DROP (found 2026-12-14): a consumer that falls
    /// behind filled the turn's channel and `route_line` `try_send`-dropped
    /// what did not fit. The bridge streams SUFFIX deltas, so a lost delta is
    /// a silent hole in the answer, and a lost final ended the stream as a
    /// false `bridge_exited` with nothing persisted. The final must arrive,
    /// and what the reader reconstructs must equal what the bridge sent.
    #[test]
    fn a_slow_reader_loses_neither_text_nor_the_final() {
        let pending = new_pending();
        let (tx, mut rx) = mpsc::channel::<BridgeEvent>(2);
        register(&pending, "t", tx);
        let words = ["one ", "two ", "three ", "four ", "five"];
        for w in words {
            route_line(
                &pending,
                Some("t".into()),
                serde_json::json!({"id": "t", "event": "delta", "text": w}),
            );
        }
        // The reader wakes up and drains what fit.
        let mut seen = drain(&mut rx);
        route_line(
            &pending,
            Some("t".into()),
            serde_json::json!({"id": "t", "event": "final", "text": "one two three four five"}),
        );
        // The final may wait for room; give a blocked hand-off its moment.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !seen.iter().any(|e| matches!(e, BridgeEvent::Final { .. }))
            && std::time::Instant::now() < deadline
        {
            seen.extend(drain(&mut rx));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            seen.iter().any(|e| matches!(e, BridgeEvent::Final { .. })),
            "the final was dropped on a full channel"
        );
        assert_eq!(
            reconstruct(&seen),
            "one two three four five",
            "a dropped delta left a hole in the streamed answer"
        );
    }

    /// A lagged turn catches up with ONE replace delta carrying the whole
    /// text so far, as soon as the reader makes room; it does not wait for
    /// the final to fix the screen.
    #[test]
    fn a_lagged_turn_resyncs_with_the_whole_text_when_room_returns() {
        let pending = new_pending();
        let (tx, mut rx) = mpsc::channel::<BridgeEvent>(1);
        register(&pending, "t", tx);
        for w in ["a", "b", "c"] {
            route_line(
                &pending,
                Some("t".into()),
                serde_json::json!({"id": "t", "event": "delta", "text": w}),
            );
        }
        let first = drain(&mut rx);
        assert_eq!(reconstruct(&first), "a");
        route_line(
            &pending,
            Some("t".into()),
            serde_json::json!({"id": "t", "event": "delta", "text": "d"}),
        );
        let mut all = first;
        all.extend(drain(&mut rx));
        assert_eq!(
            reconstruct(&all),
            "abcd",
            "the resync must carry the whole text"
        );
    }

    /// Control: a reader that keeps up sees the bridge's own suffix deltas,
    /// unchanged and unmarked — the resync path stays off.
    #[test]
    fn control_a_reader_that_keeps_up_sees_plain_suffix_deltas() {
        let pending = new_pending();
        let (tx, mut rx) = mpsc::channel::<BridgeEvent>(8);
        register(&pending, "t", tx);
        for w in ["x", "y"] {
            route_line(
                &pending,
                Some("t".into()),
                serde_json::json!({"id": "t", "event": "delta", "text": w}),
            );
        }
        let seen = drain(&mut rx);
        assert_eq!(seen.len(), 2);
        assert!(
            seen.iter()
                .all(|e| matches!(e, BridgeEvent::Delta { replace: false, .. }))
        );
    }

    /// A consumer that is gone frees its route at once; a later line for the
    /// id is ignored, and a final for a gone consumer never blocks.
    #[test]
    fn a_gone_reader_frees_its_route() {
        let pending = new_pending();
        let (tx, rx) = mpsc::channel::<BridgeEvent>(1);
        register(&pending, "t", tx);
        drop(rx);
        route_line(
            &pending,
            Some("t".into()),
            serde_json::json!({"id": "t", "event": "delta", "text": "x"}),
        );
        assert!(pending.lock().expect("pending lock").is_empty());
    }
}
