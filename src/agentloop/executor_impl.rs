//! The native coding body (RP6): [`CoderExecutor`] implements the
//! executor seam by bridging the crate's sync pull loop onto tokio's
//! mpsc — the ONE place the two worlds meet. The body's effects stay
//! behind the ports: the provider stream and the workspace seam ride in
//! as the kernel-filled port structs (`CoderStreamHost`: the scripted
//! provider for `coder run`, or the live `provider_wire::WireStream` for
//! the chat route, `coder print --wire` and the bench; the workspace seam
//! is rooted, and std::fs lives HERE, kernel-side, behind the root guard,
//! never in the crate).
//!
//! The audit law rides the loop's event stream: one WorkflowHost audit
//! row per tool effect, and the run's lifecycle rows through the same
//! host — executor-driven persistence via the kernel (RP-5), never the
//! crate opening a store.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::mpsc;

use brain_engine_sdk::env::{EnvError, ExecutionEnv, FsSeam};
use brain_engine_sdk::executor::{
    CostClass, ExecutorDescriptor, ExecutorEvent, ExecutorTask, PromptOwnership,
};
use tokio_util::sync::CancellationToken;

use crate::agentloop::executor::{Executor, ExecutorError};
use brain_engine_sdk::host::WorkflowHost as _;

use crate::workflow::host::SqliteWorkflowHost;

/// The provider port: the crate's `StreamFn` shape, boxed. Filled by the
/// scripted provider (`coder run`, the pins) or by the live
/// `provider_wire::WireStream` (the chat route, `coder print --wire`).
pub type CoderStreamHost = Arc<dyn brain_coder_core::stream::StreamFn + Send + Sync>;

/// The workspace seam: the crate's `FsSeam` port, filled kernel-side with
/// a REAL filesystem implementation rooted at the task's workdir. The
/// root guard is lexical plus canonical: `..` segments and absolute
/// escapes refuse; the canonical root bounds everything else. std::fs
/// lives HERE — the crate never touches it (RP-2).
pub struct WorkspaceSeam {
    root: PathBuf,
    /// The caller's RAW root spelling: a write's target does not exist
    /// yet (nothing to canonicalize), so its lexical form must be
    /// accepted against the root AS GIVEN — /tmp/x vs the canonical
    /// /private/var/x would otherwise refuse every fresh write on
    /// macOS. Reads canonicalize; writes check BOTH spellings.
    raw_root: PathBuf,
}

impl WorkspaceSeam {
    pub fn new(root: &Path) -> Self {
        // The canonical root: /var vs /private/var (and every other
        // symlink) would otherwise refuse every canonicalized read.
        let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        Self {
            root: canonical,
            raw_root: root.to_path_buf(),
        }
    }

    fn resolve(&self, path: &str) -> Result<PathBuf, EnvError> {
        let resolved = self.resolve_rooted(path)?;
        // Git's own state is never the body's: a rewritten `.git` file in a
        // run worktree points the kernel's `git add -A` at a repository the
        // body built, whose config runs a command. Checked on the resolved
        // form too, so a symlink into `.git` refuses as well.
        let lexical = Path::new(path);
        let lexical = lexical
            .strip_prefix(&self.raw_root)
            .or_else(|_| lexical.strip_prefix(&self.root))
            .unwrap_or(lexical);
        if names_git_state(lexical)
            || resolved
                .strip_prefix(&self.root)
                .or_else(|_| resolved.strip_prefix(&self.raw_root))
                .map(names_git_state)
                .unwrap_or(true)
        {
            return Err(EnvError::Denied(format!(
                "git state is not the body's: {path}"
            )));
        }
        Ok(resolved)
    }

    fn resolve_rooted(&self, path: &str) -> Result<PathBuf, EnvError> {
        if path.split('/').any(|seg| seg == "..") {
            return Err(EnvError::Denied(format!("path escapes the root: {path}")));
        }
        let joined = if path.starts_with('/') {
            PathBuf::from(path)
        } else {
            self.root.join(path)
        };
        match joined.canonicalize() {
            Ok(canonical) => {
                if !canonical.starts_with(&self.root) {
                    return Err(EnvError::Denied(format!("outside root: {path}")));
                }
                Ok(canonical)
            }
            // The target does not exist yet (a write): enforce the root on
            // the lexical form against EITHER spelling of the root (the
            // raw one the caller used, or the canonical alias), then on
            // the canonical form of the deepest ancestor that exists. The
            // lexical check alone passes `linked_dir/new.txt` when
            // `linked_dir` is a symlink out of the root.
            Err(_) => {
                if !(joined.starts_with(&self.root) || joined.starts_with(&self.raw_root)) {
                    return Err(EnvError::Denied(format!("outside root: {path}")));
                }
                self.resolve_fresh(&joined, path)
            }
        }
    }

    /// A path that does not exist yet: canonicalize its deepest existing
    /// ancestor and require that it sits under the canonical root. A
    /// symlink at that ancestor (a dangling link, which canonicalize
    /// cannot follow) refuses outright.
    fn resolve_fresh(&self, joined: &Path, path: &str) -> Result<PathBuf, EnvError> {
        let mut probe = joined;
        loop {
            match std::fs::symlink_metadata(probe) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(EnvError::Denied(format!(
                            "path crosses a dangling symlink: {path}"
                        )));
                    }
                    let canonical = probe
                        .canonicalize()
                        .map_err(|e| EnvError::Internal(format!("{e}")))?;
                    if !canonical.starts_with(&self.root) {
                        return Err(EnvError::Denied(format!("outside root: {path}")));
                    }
                    let rest = joined.strip_prefix(probe).map_err(|_| {
                        EnvError::Denied(format!("path does not resolve under the root: {path}"))
                    })?;
                    return Ok(canonical.join(rest));
                }
                Err(_) => match probe.parent() {
                    Some(parent) => probe = parent,
                    None => {
                        return Err(EnvError::Denied(format!("outside root: {path}")));
                    }
                },
            }
        }
    }
}

/// An audit target built by the kernel from text a caller or model wrote
/// (a session label, a tool-call id). The host files a row under the
/// tenant of any `run:<n>` in its target, so every `:` is neutralized and
/// the text is cut: the written text can never choose the row's tenant.
pub(crate) fn audit_target(scope: &str, raw: &str) -> String {
    format!("{scope}/{}", neutral(raw, 128))
}

/// Audit text: `:` and control characters become `_` (a `:` would read as
/// a `run:` tenant hint), cut at `cap` bytes on a char boundary.
pub(super) fn neutral(raw: &str, cap: usize) -> String {
    let mut cleaned: String = raw
        .chars()
        .map(|c| if c == ':' || c.is_control() { '_' } else { c })
        .collect();
    if cleaned.len() > cap {
        cleaned.truncate(cleaned.floor_char_boundary(cap));
    }
    cleaned
}

/// The most of a tool's target an effect row carries, in bytes.
pub(crate) const EFFECT_TARGET_CAP: usize = 128;

/// An effect row's detail (hardening B4): `tool <name> <target>`, the
/// target being the path argument (any spelling the tools accept) or
/// argv[0], `-` when there is none. Never the rest of the arguments: no
/// file contents, no edit text. Neutralized, cut, and passed through
/// `sanitize_read` like every emitted text field.
pub(crate) fn effect_detail(name: &str, arguments: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(arguments).unwrap_or_default();
    let argv = match &value {
        serde_json::Value::Array(a) => Some(a),
        v => v.get("argv").and_then(|a| a.as_array()),
    };
    let target = ["path", "file_path", "filePath"]
        .iter()
        .find_map(|k| value.get(*k).and_then(|v| v.as_str()))
        .or_else(|| argv.and_then(|a| a.first()).and_then(|v| v.as_str()))
        .unwrap_or("-");
    let shown = crate::gate::sanitize_read(&neutral(target, EFFECT_TARGET_CAP), true, &None);
    format!("tool {} {shown}", neutral(name, 64))
}

/// Does any component of `path` name git's state directory? Compared
/// case-insensitively (APFS and NTFS are case-insensitive by default) and
/// with trailing dots and spaces dropped (NTFS drops them on open).
fn names_git_state(path: &Path) -> bool {
    path.components().any(|c| match c {
        std::path::Component::Normal(name) => name
            .to_str()
            .map(|n| n.trim_end_matches(['.', ' ']).eq_ignore_ascii_case(".git"))
            .unwrap_or(true),
        _ => false,
    })
}

impl WorkspaceSeam {
    /// Remove one file under the root, by the same guard every write
    /// takes (an approved change set's deletions). The body's tools have
    /// no delete; only the kernel's apply calls this.
    pub fn remove(&self, path: &str) -> Result<(), EnvError> {
        let p = self.resolve(path)?;
        std::fs::remove_file(&p).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => EnvError::NotFound(path.to_string()),
            _ => EnvError::Internal(format!("{e}")),
        })
    }
}

/// The largest file the workspace seam reads, in bytes. The tools show a
/// file 200 lines at a time, but the seam reads it whole; a larger file is
/// refused by name instead of being pulled into memory.
pub const SEAM_READ_CAP: u64 = 16 * 1024 * 1024;

impl FsSeam for WorkspaceSeam {
    fn read(&self, path: &str) -> Result<String, EnvError> {
        use std::io::Read as _;
        let p = self.resolve(path)?;
        let file = std::fs::File::open(&p).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => EnvError::NotFound(path.to_string()),
            _ => EnvError::Internal(format!("{e}")),
        })?;
        // Read one byte past the cap through a bounded reader: a file that
        // grows between a size check and the read cannot slip past.
        let mut bytes = Vec::new();
        file.take(SEAM_READ_CAP + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| EnvError::Internal(format!("{e}")))?;
        if bytes.len() as u64 > SEAM_READ_CAP {
            return Err(EnvError::Denied(format!(
                "{path} is larger than {} MiB; read refused",
                SEAM_READ_CAP / (1024 * 1024)
            )));
        }
        String::from_utf8(bytes)
            .map_err(|_| EnvError::Internal("stream did not contain valid UTF-8".into()))
    }

    fn write(&self, path: &str, content: &str) -> Result<(), EnvError> {
        let p = self.resolve(path)?;
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| EnvError::Internal(format!("{e}")))?;
        }
        std::fs::write(&p, content).map_err(|e| EnvError::Internal(format!("{e}")))
    }

    fn exec(&self, _: &str) -> Result<String, EnvError> {
        // This body ships NO exec path: the mediated exec tool is the
        // kernel's, and its signing act is the prerequisite for adding one.
        Err(EnvError::Denied("exec is not part of this body".into()))
    }
}

/// What a coding run's notes read found, and the audit row that says so.
pub(crate) struct NotesRead {
    pub(crate) notes: Option<brain_coder_core::prompt::ProjectNotes>,
    pub(crate) status: brain_engine_sdk::host::AuditStatus,
    /// The row's detail: the outcome and the file, never the text.
    pub(crate) detail: String,
}

/// The refusal class of a screen verdict for project notes: any flag is a
/// refusal. A quarantine refuses too, because the prompt is no review
/// surface: nobody sees a badge on it, so fail closed.
pub(crate) fn notes_refusal_class(verdict: crate::screen::ScreenResult) -> Option<&'static str> {
    match verdict {
        crate::screen::ScreenResult::Clean => None,
        crate::screen::ScreenResult::Quarantine => Some("quarantine"),
        crate::screen::ScreenResult::Reject => Some("reject"),
    }
}

/// The project's agent instructions for a coding run's prompt: the first
/// of `AGENTS.md` and `CLAUDE.md` at the workspace root, read through the
/// same rooted seam the tools use, invisible characters stripped, cut
/// on a char boundary at the crate's cap, then screened (hardening B1:
/// the file is repository content, so untrusted). A missing or unreadable
/// file is no notes, never an error: the run proceeds as it would without
/// one. A file the screen flags is no notes either, and the next file is
/// not tried: the project's notes were refused, not absent.
pub(crate) fn project_notes(seam: &dyn FsSeam) -> NotesRead {
    use brain_coder_core::prompt::{PROJECT_NOTES_CAP, ProjectNotes};
    use brain_engine_sdk::host::AuditStatus;
    for file in PROJECT_NOTE_FILES {
        let Ok(raw) = seam.read(file) else {
            continue;
        };
        let cleaned = crate::strip_invisible::strip_invisible(&raw);
        let cleaned = cleaned.trim();
        if cleaned.is_empty() {
            continue;
        }
        let truncated = cleaned.len() > PROJECT_NOTES_CAP;
        let mut end = cleaned.len().min(PROJECT_NOTES_CAP);
        while !cleaned.is_char_boundary(end) {
            end -= 1;
        }
        let text = &cleaned[..end];
        if let Some(class) = notes_refusal_class(crate::screen::screen(text, file)) {
            tracing::warn!(
                file,
                class,
                "coding run: the project's notes were refused by the screen"
            );
            return NotesRead {
                notes: None,
                status: AuditStatus::Denied,
                detail: format!("project notes refused: {file} ({class})"),
            };
        }
        return NotesRead {
            notes: Some(ProjectNotes {
                file: (*file).to_string(),
                text: text.to_string(),
                truncated,
            }),
            status: AuditStatus::Ok,
            detail: format!("project notes loaded: {file}"),
        };
    }
    NotesRead {
        notes: None,
        status: AuditStatus::Ok,
        detail: "project notes: none".into(),
    }
}

/// The instruction files a coding run looks for at its workspace root, in
/// order; the first that holds text wins.
pub const PROJECT_NOTE_FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

/// The native coding body: the crate's run loop behind the seam.
pub struct CoderExecutor {
    descriptor: ExecutorDescriptor,
    provider: CoderStreamHost,
    host: Arc<SqliteWorkflowHost>,
    /// The coding harness posture: `Some(model_id)` seeds the body with
    /// the coding system prompt and the task's objective, sends the
    /// caller's model id, and turns on the coding preset. `None` is the
    /// bare seam the RP6/RP7 pins hold: the packed bundle as the user
    /// message, the placeholder model id, every nudge off.
    harness: Option<String>,
}

impl CoderExecutor {
    pub fn new(provider: CoderStreamHost, host: Arc<SqliteWorkflowHost>) -> Self {
        Self {
            descriptor: ExecutorDescriptor {
                ownership: PromptOwnership::Executor,
                capabilities: brain_engine_sdk::executor::CapabilityEnvelope::default(),
                cost_class: CostClass::Local,
                supports_resume: false,
                supports_streaming: true,
            },
            provider,
            host,
            harness: None,
        }
    }

    /// Carry the coding harness (the bench's and `coder print`'s posture):
    /// the context leads with the coding system prompt and carries the
    /// objective, the model id is the caller's, and the coding preset is
    /// on (budget nudges, the repeat detector, the completion gate,
    /// tool-result clearing). Without it a run told to "write note.txt"
    /// is never told that: the seam's body seeds from the bundle alone.
    pub fn with_coding_harness(mut self, model_id: String) -> Self {
        self.harness = Some(model_id);
        self
    }
}

impl Executor for CoderExecutor {
    fn id(&self) -> &str {
        "native"
    }

    fn descriptor(&self) -> &ExecutorDescriptor {
        &self.descriptor
    }

    fn run(
        &self,
        task: ExecutorTask,
        cancel: CancellationToken,
    ) -> Result<mpsc::Receiver<Result<ExecutorEvent, ExecutorError>>, ExecutorError> {
        // A3: the seam enforces the envelope — the executor is not
        // trusted to self-limit. max_turns comes from the envelope;
        // max_wall becomes a deadline the cancel closure checks.
        if task.envelope.max_turns == 0 {
            // A3's deterministic arm: a zero-turn envelope is a refusal
            // before the body starts, never a racy zero-second wall.
            return Err(ExecutorError::Refused(
                "the envelope allows zero turns".into(),
            ));
        }
        // A wall the clock cannot represent is refused, never a panic (the
        // release profile aborts the process on one).
        let Some(deadline) = std::time::Instant::now().checked_add(task.envelope.max_wall) else {
            return Err(ExecutorError::Refused(
                "the envelope's wall clock is out of range".into(),
            ));
        };
        let cancelled = Arc::new(AtomicBool::new(false));

        let (tx, rx) = mpsc::channel::<Result<ExecutorEvent, ExecutorError>>(64);

        let provider = Arc::clone(&self.provider);
        let host = Arc::clone(&self.host);
        // The mediated exec tool (RP7): the kernel's ONE process path,
        // argv-only, the operator allowlist its trust anchor, run in the
        // task's workspace under the coding time budget (never the
        // server's directory). On the bare seam the def rides always and
        // the ENV decides: an envelope without `exec` refuses at the
        // tool's first line. Under the harness it is offered only when it
        // can run something (exec granted and a non-empty allowlist), so
        // the prompt and the completion gate never point at a tool that
        // refuses everything.
        // The run's cancel and its wall deadline reach a running command
        // (hardening A2): a stopped run does not wait out a call, and no
        // call outlives the wall.
        let exec_stop: crate::workflow::sandbox::Stop = {
            let token = cancel.clone();
            let flag = Arc::clone(&cancelled);
            Arc::new(move || token.is_cancelled() || flag.load(Ordering::SeqCst))
        };
        let exec_def = crate::agentloop::exec::coding_exec_tool(
            Arc::clone(&self.host),
            "coder_executor",
            std::path::PathBuf::from(&task.workdir),
            Some(exec_stop),
            Some(deadline),
        );
        let exec_commands = crate::agentloop::exec::coding_exec_commands(task.envelope.exec);
        let cancelled_for_body = Arc::clone(&cancelled);
        let workspace = task.workdir.clone();
        let harness = self.harness.clone();

        // The run row comes first, through the WorkflowHost: a run that
        // cannot be audited never starts (the gjc body keeps the same law).
        self.host
            .audit(
                brain_engine_sdk::host::AuditKind::Workflow,
                "coder_executor",
                &audit_target("session", &task.session_id),
                brain_engine_sdk::host::AuditStatus::Ok,
                "coder run started",
            )
            .map_err(|_| ExecutorError::Unavailable("the run's audit row failed".into()))?;

        std::thread::spawn(move || {
            // The body's workspace seam: rooted at the task's workdir.
            // The envelope maps capability-by-capability (RP7): the
            // SDK's `read_only` IS the write gate (write_file/edit_file
            // refuse on it), so it maps from `write_files`; exec maps to
            // allow_process. The seam's law is the envelope's, enforced
            // HERE, not trusted to the body.
            let env = ExecutionEnv {
                fs: Arc::new(WorkspaceSeam::new(Path::new(&workspace))),
                read_only: !task.envelope.write_files,
                allow_process: task.envelope.exec,
                root: workspace.clone(),
                allowed_commands: Vec::new(),
            };

            // The cancel closure: the token, the wall clock, and the dead
            // receiver — one law, three tripwires.
            let cancelled_for_cancel = Arc::clone(&cancelled_for_body);
            let cancel_closure = move || {
                cancel.is_cancelled()
                    || cancelled_for_cancel.load(Ordering::SeqCst)
                    || std::time::Instant::now() > deadline
            };

            // The context: the task's packed bundle rides in as the user
            // message — the executor does not get raw recall (§A.1's
            // fourth boundary).
            let max_turns = task.envelope.max_turns as usize;
            let (mut context, config) = match &harness {
                Some(model_id) => {
                    // THE HARNESS: the coding system prompt leads, the
                    // objective is the task, the preset is the bench's.
                    // Hardening B1: one row per run says whether the
                    // project's notes were carried, absent or refused. A
                    // run whose row cannot be written does not start.
                    let notes = project_notes(env.fs.as_ref());
                    if host
                        .audit(
                            brain_engine_sdk::host::AuditKind::Workflow,
                            "coder_executor",
                            &audit_target("session", &task.session_id),
                            notes.status,
                            &notes.detail,
                        )
                        .is_err()
                    {
                        if tx
                            .blocking_send(Err(ExecutorError::Unavailable(
                                "the run's notes row could not be audited; the run did not start"
                                    .into(),
                            )))
                            .is_err()
                        {
                            tracing::warn!(
                                "coder_executor: the notes audit failure could not reach the consumer"
                            );
                        }
                        return;
                    }
                    let extras = brain_coder_core::prompt::SeedExtras {
                        exec_commands: exec_commands.clone(),
                        project_notes: notes.notes,
                    };
                    let context = brain_coder_core::prompt::seed_context_with(
                        &task.objective,
                        max_turns,
                        &extras,
                    );
                    let config = brain_coder_core::loop_::run_loop::LoopConfig {
                        model: model_id.clone(),
                        max_output_tokens: task.envelope.max_output_tokens.saturating_as_u32(),
                        max_wall: Some(task.envelope.max_wall),
                        ..brain_coder_core::loop_::run_loop::LoopConfig::coding(max_turns)
                    };
                    (context, config)
                }
                None => {
                    let mut context = brain_coder_core::context::AppendOnlyContext::new();
                    context.append(brain_coder_core::protocol::Message {
                        role: brain_coder_core::protocol::Role::User,
                        content: vec![brain_coder_core::protocol::ContentBlock::Text {
                            text: task.context_bundle.clone(),
                        }],
                    });
                    let config = brain_coder_core::loop_::run_loop::LoopConfig {
                        max_turns,
                        harmony_guard: false,
                        model: "coder".into(),
                        max_output_tokens: task.envelope.max_output_tokens.saturating_as_u32(),
                        max_retries: 2,
                        // Mid-run compaction armed (RP7's loop-completeness): an
                        // overflow consults the SDK's admission and, admitted,
                        // compacts and CONTINUES; only a refusal ends
                        // `Maintenance`.
                        compaction: Some(
                            brain_coder_core::loop_::compact::CompactionArms::default(),
                        ),
                        // The bare seam sends no coding system prompt (that is
                        // the harness's, rp8-replan P2.1), so it makes no
                        // budget promise to keep.
                        budget_nudges: false,
                        stall_detector: false,
                        no_edit_nudge_at: None,
                        unoffered_strikes: None,
                        output_cap_strikes: None,
                        completion_gate: false,
                        clear_tool_results: None,
                        // No loop-side wall clock here; the cancel closure
                        // keeps the deadline.
                        max_wall: None,
                        retry_backoff: None,
                    };
                    (context, config)
                }
            };

            // Tier 1 (RP7): the read-only set plus the write path
            // (write/edit through the RP4 engine — a read-only env
            // refuses them at env.write_file, typed), plus the kernel's
            // mediated exec def. Every effect refusal is typed.
            // The kernel's tool policy rides the hook (hardening B3).
            let mut registry = brain_coder_core::tools::ToolRegistry::tier1()
                .with_before(crate::agentloop::tool_policy::coding_tool_policy);
            if harness.is_none() || exec_commands.is_some() {
                registry.push_def(exec_def);
            }
            let queues = brain_coder_core::loop_::run_loop::LoopQueues::new();

            // Any tool-effect audit write that failed: the run stops and
            // the consumer is told, never a silent gap in the chain.
            let mut audit_failed = false;

            let mut tool_effects = 0u64;
            // The latest display preview per tool call, held until the
            // call ends: a tool's output rides its `ToolResult`, never a
            // `TextDelta` (which the chat route shows as the model's words).
            // Each call's effect-row detail, from its start event.
            let mut details: std::collections::HashMap<String, String> =
                std::collections::HashMap::new();
            let mut previews: std::collections::HashMap<String, String> =
                std::collections::HashMap::new();
            let outcome = brain_coder_core::loop_::run_loop::run_loop(
                brain_coder_core::loop_::run_loop::LoopDeps {
                    stream_fn: provider.as_ref(),
                    registry: &registry,
                    env: &env,
                    queues: &queues,
                    cancel: &cancel_closure,
                    config: &config,
                    emit: &mut |event: &brain_coder_core::events::AgentEvent| {
                        // The bridge: crate events → seam events. A send
                        // to a dead receiver trips the cancel flag — the
                        // body ends, never a detached producer (A4).
                        let seam_event = match event {
                            brain_coder_core::events::AgentEvent::TextDelta { text } => {
                                Some(ExecutorEvent::TextDelta { text: text.clone() })
                            }
                            brain_coder_core::events::AgentEvent::ThinkingDelta { .. } => None,
                            brain_coder_core::events::AgentEvent::ToolExecutionStart {
                                call_id,
                                name,
                                arguments,
                            } => {
                                // The effect row names the call (B4).
                                details.insert(call_id.clone(), effect_detail(name, arguments));
                                Some(ExecutorEvent::ToolCall {
                                    call_id: call_id.clone(),
                                    name: name.clone(),
                                    arguments_json: arguments.clone(),
                                })
                            }
                            brain_coder_core::events::AgentEvent::ToolExecutionUpdate {
                                call_id,
                                preview,
                            } => {
                                previews.insert(call_id.clone(), preview.clone());
                                None
                            }
                            brain_coder_core::events::AgentEvent::ToolExecutionEnd {
                                call_id,
                                ok,
                            } => {
                                // ONE audit row per tool effect (the gate's
                                // audit law), through the WorkflowHost.
                                tool_effects += 1;
                                let audited = host.audit(
                                    brain_engine_sdk::host::AuditKind::Workflow,
                                    "coder_executor",
                                    &audit_target("tool", call_id),
                                    if *ok {
                                        brain_engine_sdk::host::AuditStatus::Ok
                                    } else {
                                        brain_engine_sdk::host::AuditStatus::Denied
                                    },
                                    &details
                                        .remove(call_id)
                                        .unwrap_or_else(|| "tool ? -".to_string()),
                                );
                                if audited.is_err() {
                                    // An effect that cannot be audited is
                                    // not allowed to continue: the cancel
                                    // flag ends the loop at its next check.
                                    audit_failed = true;
                                    cancelled_for_body.store(true, Ordering::SeqCst);
                                    return;
                                }
                                // The receipt on the seam's own vocabulary:
                                // the effect's id and whether it succeeded.
                                // The audit Phase below it stays (the RP6
                                // pins count it). The preview is the
                                // crate's display cut: a successful result
                                // that reaches the cap was cut (a refusal
                                // is never cut).
                                let preview_text = previews.remove(call_id).unwrap_or_default();
                                let preview_cut = *ok
                                    && preview_text.len() + 4
                                        > brain_coder_core::loop_::run_loop::DISPLAY_PREVIEW_CAP;
                                let _ = tx.blocking_send(Ok(ExecutorEvent::ToolResult {
                                    call_id: call_id.clone(),
                                    ok: *ok,
                                    preview: preview_text,
                                    truncated: preview_cut,
                                }));
                                Some(ExecutorEvent::Phase {
                                    name: format!("audit:tool:{call_id}"),
                                })
                            }
                            brain_coder_core::events::AgentEvent::TurnEnd => {
                                Some(ExecutorEvent::Phase {
                                    name: "turn_end".into(),
                                })
                            }
                            brain_coder_core::events::AgentEvent::AgentEnd { .. } => None,
                            // non_exhaustive: a future crate variant is
                            // simply not bridged until this seam names it.
                            _ => None,
                        };
                        if let Some(seam_event) = seam_event
                            && tx.blocking_send(Ok(seam_event)).is_err()
                        {
                            cancelled_for_body.store(true, Ordering::SeqCst);
                        }
                    },
                },
                &mut context,
            );

            // The run's usage, folded by the loop from the engine's own
            // reports: one event, so the consumer's totals are the engine's.
            if (outcome.usage.input > 0 || outcome.usage.output > 0)
                && tx
                    .blocking_send(Ok(ExecutorEvent::Usage {
                        input_tokens: outcome.usage.input,
                        output_tokens: outcome.usage.output,
                    }))
                    .is_err()
            {
                cancelled_for_body.store(true, Ordering::SeqCst);
            }

            if audit_failed
                && tx
                    .blocking_send(Err(ExecutorError::Unavailable(
                        "a tool effect could not be audited; the run was stopped".into(),
                    )))
                    .is_err()
            {
                tracing::warn!("coder_executor: the audit failure could not reach the consumer");
            }

            // The run row's close: the terminal audit row names the stop.
            let closed = host.audit(
                brain_engine_sdk::host::AuditKind::Workflow,
                "coder_executor",
                &audit_target("session", &task.session_id),
                if audit_failed {
                    brain_engine_sdk::host::AuditStatus::Denied
                } else {
                    brain_engine_sdk::host::AuditStatus::Ok
                },
                &format!(
                    "coder run ended: {stop:?} after {turns} turn(s), {tool_effects} tool effect(s)",
                    stop = outcome.stop_reason,
                    turns = outcome.turns,
                ),
            );
            if closed.is_err()
                && tx
                    .blocking_send(Err(ExecutorError::Unavailable(
                        "the run's closing audit row failed".into(),
                    )))
                    .is_err()
            {
                tracing::warn!(
                    "coder_executor: the closing audit failure could not reach the consumer"
                );
            }

            // The terminal phase names the stop reason, then the channel
            // closes — dropping the sender is the close (A4's "no
            // detached producer").
            let _ = tx.blocking_send(Ok(ExecutorEvent::Phase {
                name: format!("run_end:{:?}", outcome.stop_reason),
            }));

            // The channel closes when the body ends — dropping the sender
            // is the close (A4's "no detached producer").
        });

        Ok(rx)
    }
}

/// The saturating u64 → u32 cast the envelope arithmetic needs.
trait SaturatingU32 {
    fn saturating_as_u32(&self) -> u32;
}

impl SaturatingU32 for u64 {
    fn saturating_as_u32(&self) -> u32 {
        u32::try_from(*self).unwrap_or(u32::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hardening B1: every screen flag refuses the notes, with its class;
    /// only a clean verdict carries them.
    #[test]
    fn every_screen_flag_refuses_the_notes() {
        use crate::screen::ScreenResult;
        assert_eq!(notes_refusal_class(ScreenResult::Clean), None);
        assert_eq!(
            notes_refusal_class(ScreenResult::Quarantine),
            Some("quarantine")
        );
        assert_eq!(notes_refusal_class(ScreenResult::Reject), Some("reject"));
    }

    /// Hardening B4: the effect row's detail is `tool <name> <target>`,
    /// the target the path or argv[0], cut at its cap, never the rest.
    #[test]
    fn the_effect_detail_names_tool_and_target_within_its_cap() {
        assert_eq!(
            effect_detail("edit", r#"{"file_path":"src/a.rs","old_string":"x"}"#),
            "tool edit src/a.rs"
        );
        assert_eq!(
            effect_detail("exec", r#"{"argv":["/usr/bin/cargo","test"]}"#),
            "tool exec /usr/bin/cargo"
        );
        assert_eq!(effect_detail("grep", r#"{"pattern":"x"}"#), "tool grep -");
        let long = effect_detail(
            "write",
            &serde_json::json!({ "path": "é".repeat(500) }).to_string(),
        );
        assert!(
            long.len() <= "tool write ".len() + EFFECT_TARGET_CAP,
            "{}",
            long.len()
        );
        assert_eq!(
            effect_detail("write", r#"{"path":"a:b\nc"}"#),
            "tool write a_b_c"
        );
    }
}
