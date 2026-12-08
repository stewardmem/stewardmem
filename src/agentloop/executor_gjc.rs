//! The second coding body (rp8-replan W7): gjc behind the executor seam.
//!
//! gjc (gajae-code's coding agent, shipped by W6) runs as a child process in
//! its headless JSON mode, `gjc --print --mode json`, one JSON object per
//! line. This body spawns it the bridge_afm way (std `Command`, piped
//! stdout, a reader on a plain thread), maps its events onto the seam's
//! `ExecutorEvent` vocabulary, and keeps the laws the native body keeps:
//!
//! - **The envelope, enforced here.** The envelope becomes gjc's `--tools`
//!   list (reads only with `read_files`, `edit`/`write` only with
//!   `write_files`, `bash` only with `exec`); `max_turns` (counted at each
//!   `turn_start`, so turn N+1 is killed as it opens) and `max_wall` are
//!   enforced HERE from the event stream, not trusted to the child. gjc's
//!   own `--tools` is the gate. A call to a tool outside the granted list
//!   that gjc refuses ("Tool X not found") never ran: it is counted
//!   (`unoffered:<tool>:<n>`) and the third ends the run
//!   (`run_end:unoffered_tools`). A tool outside the list that RAN (its
//!   end without that refusal) is a detected gate bypass: the run is
//!   killed and the bypass is named (`run_end:bypass:<tool>`).
//! - **The audit law.** One WorkflowHost audit row for the run's start, one
//!   per tool effect (`tool_execution_end`), one for the end (a spawn that
//!   fails still closes its start row). The `audit:tool:<id>` phase is sent
//!   only after that effect's row is written. An audit write that fails
//!   ends the run loudly (an error event, the child killed): an effect that
//!   cannot be audited is not allowed to continue.
//! - **The cancel law (A4).** The token, the wall clock, a dead receiver and
//!   the envelope's own limits all kill the child's whole process group
//!   (gjc's tools spawn their own children), and the child is reaped on
//!   every path out. The group is killed after a normal exit too, so no
//!   straggler outlives the run. The reader's own end (a bypass, an audit
//!   failure, a protocol fault, a terminal) outranks a tripwire that fired
//!   while it was being recorded.
//!   Known limit: a tool process that leaves the group (`setsid`) and keeps
//!   gjc's stdout open keeps the reader waiting after gjc exits; the group
//!   kill cannot reach it. The bench envelope grants no exec, so no tool
//!   there spawns processes.
//!
//! Child-controlled text on the seam is bounded: names, call ids and the
//! stop reason to 128 bytes, text deltas and arguments to 16 KiB, results
//! to a 2 KiB preview; the workdir (as given and canonicalized) is shown as
//! `.`.
//!
//! What the child sees: argv only (no shell), the task's workdir as its
//! cwd, and a cleared environment carrying only PATH, HOME, TMPDIR, the
//! locale, USER and `GJC_*` (gjc's own model configuration lives under
//! HOME). The prompt always starts `Task:`, so it can never be read as a
//! flag (`-`), a file include (`@`) or a slash command (`/`).
//!
//! The confinement (macOS only): gjc runs under `sandbox-exec` with a
//! profile that refuses file writes outside the workdir, the temp dir,
//! `~/.gjc`, `GJC_CODING_AGENT_DIR` and the standard device files, and refuses network use other
//! than loopback, outbound TCP to port 443 and unix sockets. Not confined:
//! reads (gjc can read any file the kernel's user can), HTTPS to any host
//! (Seatbelt cannot filter by host name), and everything on other systems,
//! where only the cleared environment and the `--tools` list apply.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use brain_engine_sdk::executor::{
    CapabilityEnvelope, CostClass, ExecutorDescriptor, ExecutorEvent, ExecutorTask, PromptOwnership,
};
use brain_engine_sdk::host::{AuditKind, AuditStatus, WorkflowHost as _};

use crate::agentloop::executor::{Executor, ExecutorError};
use crate::workflow::host::SqliteWorkflowHost;

/// One stdout line from gjc, at most. A longer line is a protocol failure.
pub(crate) const MAX_LINE_BYTES: usize = 1024 * 1024;
/// Everything one run may print on stdout.
pub(crate) const MAX_STDOUT_BYTES: usize = 64 * 1024 * 1024;
/// What stderr keeps (drained so the child never blocks on a full pipe).
const MAX_STDERR_BYTES: usize = 64 * 1024;
/// A tool result's preview on the seam.
pub(crate) const PREVIEW_BYTES: usize = 2048;
/// A name, call id or stop reason from the child, at most.
pub(crate) const IDENT_BYTES: usize = 128;
/// A text delta or a call's arguments, at most.
pub(crate) const TEXT_BYTES: usize = PREVIEW_BYTES * 8;
/// How often the watcher checks the cancel tripwires.
const WATCH_TICK: Duration = Duration::from_millis(20);
/// The audit actor for this body's rows.
const GJC_AUDIT_ACTOR: &str = "coder_executor_gjc";

/// The group kill runs by absolute path, never through PATH.
pub(crate) const KILL_BIN: &str = "/bin/kill";
/// The macOS confinement launcher.
#[cfg(target_os = "macos")]
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// gjc's Seatbelt profile (macOS). Everything gjc and its tools do is
/// allowed except: a file write outside the task's workdir, the temp dir,
/// gjc's state directories (`~/.gjc`, and `GJC_CODING_AGENT_DIR` when set)
/// and the standard device files; and any
/// network use other than loopback, outbound TCP to port 443, and unix
/// sockets. Seatbelt cannot filter by host name, so HTTPS to any host stays
/// open (gjc must reach its model provider); reads are not confined.
#[cfg(any(test, target_os = "macos"))]
const GJC_SEATBELT_PROFILE: &str = r#"(version 1)
(allow default)
(deny file-write*)
(allow file-write* (subpath "{WORKDIR}") (subpath "{TMPDIR}"){STATE} (literal "/dev/null") (literal "/dev/tty") (literal "/dev/dtracehelper") (regex #"^/dev/fd/"))
(deny network*)
(allow network-outbound (remote ip "localhost:*") (remote tcp "*:443") (remote unix-socket))
(allow system-socket)
"#;

/// Render the profile for these realized paths; a path carrying profile
/// syntax is refused, never rendered.
#[cfg(any(test, target_os = "macos"))]
pub(crate) fn gjc_profile(
    workdir: &Path,
    tmpdir: &Path,
    state_dirs: &[PathBuf],
) -> Result<String, String> {
    let mut state = String::new();
    for path in [workdir, tmpdir]
        .into_iter()
        .chain(state_dirs.iter().map(PathBuf::as_path))
    {
        crate::workflow::sandbox::check_profile_safe(path)?;
    }
    for dir in state_dirs {
        state.push_str(&format!(" (subpath \"{}\")", dir.to_string_lossy()));
    }
    Ok(GJC_SEATBELT_PROFILE
        .replace("{WORKDIR}", &workdir.to_string_lossy())
        .replace("{TMPDIR}", &tmpdir.to_string_lossy())
        .replace("{STATE}", &state))
}

/// The command that starts gjc. On macOS it is gjc under sandbox-exec with
/// [`GJC_SEATBELT_PROFILE`] (sandbox-exec applies the profile and then execs
/// gjc in place, so the child's pid and process group are gjc's own). On
/// other systems gjc runs unconfined beyond its cleared environment and its
/// `--tools` list.
fn confined_command(gjc: &Path, workdir: &Path) -> Result<Command, String> {
    #[cfg(target_os = "macos")]
    {
        let real = |p: &Path| {
            std::fs::canonicalize(p)
                .map_err(|e| format!("{} is not canonicalizable: {e}", p.display()))
        };
        let workdir_real = real(workdir)?;
        let tmpdir_real = real(&std::env::temp_dir())?;
        let home = std::env::var_os("HOME").ok_or("HOME is unset")?;
        let mut state_dirs = vec![real(Path::new(&home))?.join(".gjc")];
        if let Some(dir) = std::env::var_os("GJC_CODING_AGENT_DIR") {
            let dir = PathBuf::from(dir);
            if !dir.is_absolute() {
                return Err("GJC_CODING_AGENT_DIR must be an absolute path".into());
            }
            state_dirs.push(real(&dir)?);
        }
        let profile = gjc_profile(&workdir_real, &tmpdir_real, &state_dirs)?;
        let mut command = Command::new(SANDBOX_EXEC);
        command.arg("-p").arg(profile).arg(gjc);
        Ok(command)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = workdir;
        Ok(Command::new(gjc))
    }
}

/// gjc's tools for an envelope, in a fixed order.
pub(crate) fn envelope_tools(envelope: &CapabilityEnvelope) -> Vec<&'static str> {
    let mut tools = Vec::new();
    if envelope.read_files {
        tools.extend(["read", "search", "find"]);
    }
    if envelope.write_files {
        tools.extend(["edit", "write"]);
    }
    if envelope.exec {
        tools.push("bash");
    }
    tools
}

/// The child's argv (after the program name). Pure, so it is pinned.
pub(crate) fn gjc_argv(
    tools: &[&str],
    model: Option<&str>,
    system_prompt: Option<&str>,
    objective: &str,
) -> Vec<OsString> {
    let mut argv: Vec<OsString> = [
        "--print",
        "--mode",
        "json",
        "--no-session",
        "--no-mcp",
        "--no-rules",
        "--no-title",
        "--no-lsp",
        "--no-pty",
        "--tools",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    argv.push(OsString::from(tools.join(",")));
    if let Some(model) = model {
        argv.push(OsString::from("--model"));
        argv.push(OsString::from(model));
    }
    // rp8-replan P8: the caller's system prompt replaces gjc's lead
    // prompt part (its tool text stays). gjc reads a value without a
    // newline as a file path, so the value always carries one.
    if let Some(prompt) = system_prompt {
        let mut text = prompt.to_string();
        if !text.contains('\n') {
            text.push('\n');
        }
        argv.push(OsString::from("--system-prompt"));
        argv.push(OsString::from(text));
    }
    // A fixed lead word: the prompt can never start with `-` (a flag), `@`
    // (gjc's file include) or `/` (gjc's slash commands).
    argv.push(OsString::from(format!("Task:\n{objective}")));
    argv
}

/// The environment the child keeps (everything else is cleared).
fn passthrough_env() -> Vec<(OsString, OsString)> {
    std::env::vars_os()
        .filter(|(key, _)| {
            let k = key.to_string_lossy();
            matches!(
                k.as_ref(),
                "PATH" | "HOME" | "TMPDIR" | "LANG" | "LC_ALL" | "LC_CTYPE" | "USER"
            ) || k.starts_with("GJC_")
        })
        .collect()
}

/// Cut a string to at most `max` bytes on a char boundary.
fn cut_bounded(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_string(), false);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

/// Show each workdir prefix as `.`, only where the prefix ends at a path
/// boundary (`/ws-1` is not replaced inside `/ws-10`). Longest first, so a
/// canonical `/private/var/...` is replaced before its `/var/...` tail.
pub(crate) fn scrub_paths(text: &str, prefixes: &[String]) -> String {
    let mut out = text.to_string();
    for prefix in prefixes.iter().filter(|p| !p.is_empty()) {
        let mut res = String::with_capacity(out.len());
        let mut rest = out.as_str();
        let name_char = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-' | '_');
        while let Some(i) = rest.find(prefix.as_str()) {
            let after = &rest[i + prefix.len()..];
            let mut next = after.chars();
            let ends = match next.next() {
                None => true,
                // A sentence's full stop, not a longer name.
                Some('.') => next.next().is_none_or(char::is_whitespace),
                Some(c) => !name_char(c),
            };
            let prev = rest[..i]
                .chars()
                .next_back()
                .or_else(|| res.chars().next_back());
            let starts = prev.is_none_or(|c| !name_char(c) && c != '/');
            let boundary = starts && ends;
            res.push_str(&rest[..i]);
            res.push_str(if boundary { "." } else { prefix.as_str() });
            rest = after;
        }
        res.push_str(rest);
        out = res;
    }
    out
}

/// The workdir prefixes to scrub: as given and canonicalized, longest first.
fn workdir_prefixes(workdir: &Path) -> Vec<String> {
    let mut prefixes = vec![workdir.to_string_lossy().trim_end_matches('/').to_string()];
    if let Ok(canonical) = workdir.canonicalize() {
        prefixes.push(
            canonical
                .to_string_lossy()
                .trim_end_matches('/')
                .to_string(),
        );
    }
    prefixes.retain(|p| !p.is_empty() && p != "/");
    prefixes.sort_by_key(|p| std::cmp::Reverse(p.len()));
    prefixes.dedup();
    prefixes
}

/// The text of a gjc tool result (`{content: [{type: "text", text}]}`), or
/// the JSON itself when it has another shape.
fn result_text(result: &serde_json::Value) -> String {
    if let Some(parts) = result.get("content").and_then(|c| c.as_array()) {
        let texts: Vec<&str> = parts
            .iter()
            .filter(|p| p.get("type").and_then(|t| t.as_str()) == Some("text"))
            .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
            .collect();
        if !texts.is_empty() {
            return texts.join("\n");
        }
    }
    result.to_string()
}

/// What one gjc line means to the seam.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Mapped {
    pub events: Vec<ExecutorEvent>,
    /// A tool effect ended: (call id, tool name, ok). Checked against the
    /// envelope and audited by the caller.
    pub tool_end: Option<(String, String, bool)>,
    /// The ended call was gjc's own refusal of an unknown tool (an error
    /// end whose whole text is "Tool <name> not found"): it never ran
    /// (rp8-replan P6.6).
    pub tool_refused: bool,
    /// A tool call started: its name, checked against the envelope.
    pub tool_start: Option<String>,
    /// A turn opened (the turn budget counts these).
    pub turn_start: bool,
    pub turn_end: bool,
    /// The run's terminal: gjc's stop reason, or `failed`.
    pub stop: Option<String>,
}

/// Map one decoded gjc event. Pure: the vocabulary is pinned by test.
/// Each workdir prefix is shown as `.` in emitted text (no absolute host
/// paths on the seam); every child-controlled string is bounded.
pub(crate) fn map_event(value: &serde_json::Value, workdir: &[String]) -> Mapped {
    let mut mapped = Mapped::default();
    let field = |name: &str| value.get(name).and_then(|v| v.as_str()).unwrap_or("");
    let scrub = |text: &str| scrub_paths(text, workdir);
    let ident = |name: &str| cut_bounded(&scrub(field(name)), IDENT_BYTES).0;
    match field("type") {
        "message_update" => {
            let event = value.get("assistantMessageEvent");
            if event.and_then(|e| e.get("type")).and_then(|t| t.as_str()) == Some("text_delta")
                && let Some(delta) = event.and_then(|e| e.get("delta")).and_then(|d| d.as_str())
            {
                mapped.events.push(ExecutorEvent::TextDelta {
                    text: cut_bounded(&scrub(delta), TEXT_BYTES).0,
                });
            }
        }
        "message_end" => {
            let message = value.get("message");
            if message.and_then(|m| m.get("role")).and_then(|r| r.as_str()) == Some("assistant")
                && let Some(usage) = message.and_then(|m| m.get("usage"))
            {
                let count = |k: &str| usage.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
                mapped.events.push(ExecutorEvent::Usage {
                    input_tokens: count("input"),
                    output_tokens: count("output"),
                });
            }
        }
        "tool_execution_start" => {
            let call_id = ident("toolCallId");
            let name = ident("toolName");
            let args = value
                .get("args")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            let (arguments_json, _) = cut_bounded(&scrub(&args.to_string()), TEXT_BYTES);
            mapped.events.push(ExecutorEvent::Phase {
                name: format!("tool:{name}:{call_id}"),
            });
            mapped.events.push(ExecutorEvent::ToolCall {
                call_id,
                name: name.clone(),
                arguments_json,
            });
            mapped.tool_start = Some(name);
        }
        "tool_execution_end" => {
            let call_id = ident("toolCallId");
            let name = ident("toolName");
            let ok = !value
                .get("isError")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let text = value.get("result").map(result_text).unwrap_or_default();
            let (preview, truncated) = cut_bounded(&scrub(&text), PREVIEW_BYTES);
            mapped.events.push(ExecutorEvent::ToolResult {
                call_id: call_id.clone(),
                ok,
                preview,
                truncated,
            });
            // The refusal is gjc's whole result text, exactly: output that
            // merely contains it could come from a tool that ran.
            mapped.tool_refused = !ok && text.trim_end() == format!("Tool {name} not found");
            mapped.tool_end = Some((call_id, name, ok));
        }
        "turn_start" => mapped.turn_start = true,
        "turn_end" => {
            mapped.events.push(ExecutorEvent::Phase {
                name: "turn_end".into(),
            });
            mapped.turn_end = true;
        }
        "agent_end" => {
            // gjc always names its stop reason; an agent_end without one is
            // not a completion.
            let stop = ident("stopReason");
            mapped.stop = Some(if stop.is_empty() {
                "no_stop_reason".into()
            } else {
                stop
            });
        }
        "agent_failed" => mapped.stop = Some("failed".into()),
        _ => {}
    }
    mapped
}

/// Kill the child's whole process group, then the child, then reap it.
/// The group id is the child's pid (`process_group(0)` at spawn).
fn kill_and_reap(child: &mut Child) {
    #[cfg(unix)]
    {
        let group = format!("-{}", child.id());
        // A missing group (everything already exited) is not an error here:
        // the reap below is what must not be skipped.
        if let Err(e) = Command::new(KILL_BIN)
            .args(["-KILL", "--", &group])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            tracing::warn!(error = %e, "gjc: the process-group kill could not run");
        }
    }
    if let Err(e) = child.kill()
        && e.kind() != std::io::ErrorKind::InvalidInput
    {
        tracing::debug!(error = %e, "gjc: child already gone");
    }
    if let Err(e) = child.wait() {
        tracing::warn!(error = %e, "gjc: reap failed");
    }
}

/// The second coding body: gjc behind the seam.
pub struct GjcExecutor {
    descriptor: ExecutorDescriptor,
    gjc: PathBuf,
    model: Option<String>,
    /// Replaces gjc's lead system prompt when set (rp8-replan P8: the
    /// bench gives both bodies the same coding prompt).
    system_prompt: Option<String>,
    host: Arc<SqliteWorkflowHost>,
}

impl GjcExecutor {
    /// `gjc` is the binary to run (`config::gjc_path()` resolves it);
    /// `model` is passed as `--model` when given (gjc's own configuration
    /// under HOME names the engine).
    pub fn new(gjc: PathBuf, model: Option<String>, host: Arc<SqliteWorkflowHost>) -> Self {
        Self {
            descriptor: ExecutorDescriptor {
                ownership: PromptOwnership::Executor,
                capabilities: CapabilityEnvelope::default(),
                cost_class: CostClass::Local,
                supports_resume: false,
                supports_streaming: true,
            },
            gjc,
            model,
            system_prompt: None,
            host,
        }
    }

    /// Run gjc with this system prompt in place of its own lead prompt.
    pub fn with_system_prompt(mut self, prompt: String) -> Self {
        self.system_prompt = Some(prompt);
        self
    }
}

/// The refused calls to un-granted tools that end a run (the native
/// loop's `unoffered_strikes` in the coding preset).
const UNOFFERED_STRIKES: usize = 3;

/// How a run ended, from the seam's seat.
#[derive(Debug, Clone, PartialEq, Eq)]
enum End {
    Stop(String),
    Cancelled,
    Deadline,
    MaxTurns,
    Bypass(String),
    /// Too many refused calls to un-granted tools.
    UnofferedTools,
    Protocol(&'static str),
    AuditFailed,
    NoTerminal,
}

impl End {
    fn label(&self) -> String {
        match self {
            End::Stop(stop) => stop.clone(),
            End::Cancelled => "cancelled".into(),
            End::Deadline => "deadline".into(),
            End::MaxTurns => "max_turns".into(),
            End::Bypass(tool) => format!("bypass:{tool}"),
            End::UnofferedTools => "unoffered_tools".into(),
            End::Protocol(why) => format!("protocol:{why}"),
            End::AuditFailed => "audit_failed".into(),
            End::NoTerminal => "no_terminal".into(),
        }
    }
}

impl Executor for GjcExecutor {
    fn id(&self) -> &str {
        "gjc"
    }

    fn descriptor(&self) -> &ExecutorDescriptor {
        &self.descriptor
    }

    fn run(
        &self,
        task: ExecutorTask,
        cancel: CancellationToken,
    ) -> Result<mpsc::Receiver<Result<ExecutorEvent, ExecutorError>>, ExecutorError> {
        if task.envelope.max_turns == 0 {
            return Err(ExecutorError::Refused(
                "the envelope allows zero turns".into(),
            ));
        }
        // A wall the clock cannot represent is refused before anything
        // starts; `Instant + Duration` would panic, and the release
        // profile aborts the process on a panic.
        let Some(deadline) = Instant::now().checked_add(task.envelope.max_wall) else {
            return Err(ExecutorError::Refused(
                "the envelope's wall clock is out of range".into(),
            ));
        };
        let tools = envelope_tools(&task.envelope);
        if tools.is_empty() {
            return Err(ExecutorError::Refused(
                "the envelope grants gjc no tool".into(),
            ));
        }
        if !self.gjc.is_file() {
            return Err(ExecutorError::NotConfigured(
                "gjc is not installed (BRAIN_GJC_PATH, or gjc beside the kernel)".into(),
            ));
        }
        let workdir = Path::new(&task.workdir);
        if !workdir.is_dir() {
            return Err(ExecutorError::Unavailable(
                "the task's workdir is absent".into(),
            ));
        }

        let mut command = confined_command(&self.gjc, workdir).map_err(|why| {
            ExecutorError::Refused(format!("gjc's confinement could not be set up: {why}"))
        })?;
        command
            .args(gjc_argv(
                &tools,
                self.model.as_deref(),
                self.system_prompt.as_deref(),
                &task.context_bundle,
            ))
            .current_dir(workdir)
            .env_clear()
            .envs(passthrough_env())
            .env("GJC_NO_PTY", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }

        // The run row comes first: a run that cannot be audited never starts.
        self.host
            .audit(
                AuditKind::Workflow,
                GJC_AUDIT_ACTOR,
                &crate::agentloop::executor_impl::audit_target("session", &task.session_id),
                AuditStatus::Ok,
                &format!("gjc run started (tools {})", tools.join(",")),
            )
            .map_err(|_| ExecutorError::Unavailable("the run's audit row failed".into()))?;

        // A run that fails before its reader starts still closes its row.
        let close_early = |why: &str| -> ExecutorError {
            let closed = self.host.audit(
                AuditKind::Workflow,
                GJC_AUDIT_ACTOR,
                &crate::agentloop::executor_impl::audit_target("session", &task.session_id),
                AuditStatus::Denied,
                &format!("gjc run ended: {why}"),
            );
            ExecutorError::Unavailable(if closed.is_ok() {
                why.to_string()
            } else {
                format!("{why}; the run's closing audit row also failed")
            })
        };
        let mut child = command
            .spawn()
            .map_err(|e| close_early(&format!("gjc would not start ({:?})", e.kind())))?;
        let Some(stdout) = child.stdout.take() else {
            kill_and_reap(&mut child);
            return Err(close_early("gjc's stdout was not piped"));
        };
        let stderr = child.stderr.take();

        let (tx, rx) = mpsc::channel::<Result<ExecutorEvent, ExecutorError>>(64);
        let host = Arc::clone(&self.host);
        let max_turns = task.envelope.max_turns;
        let workdir_text = workdir_prefixes(workdir);
        let session = task.session_id.clone();

        std::thread::spawn(move || {
            // stderr is drained so the child never blocks on a full pipe;
            // what it said is for the log only.
            let err_drain = stderr.map(|mut pipe| {
                std::thread::spawn(move || {
                    let mut kept = Vec::new();
                    let mut buf = [0u8; 8192];
                    while let Ok(n) = pipe.read(&mut buf) {
                        if n == 0 {
                            break;
                        }
                        if kept.len() < MAX_STDERR_BYTES {
                            kept.extend_from_slice(&buf[..n.min(MAX_STDERR_BYTES - kept.len())]);
                        }
                    }
                    kept
                })
            });

            // The watcher owns the child: it trips on the token, the wall
            // clock, a dead receiver or the reader's `stop`, kills the group
            // and reaps. It also reaps after a normal exit (and kills the
            // group then, so no straggler survives).
            let stop = Arc::new(AtomicBool::new(false));
            let tripped = Arc::new(std::sync::Mutex::new(None::<End>));
            let watcher = {
                let stop = Arc::clone(&stop);
                let tripped = Arc::clone(&tripped);
                let tx_watch = tx.clone();
                std::thread::spawn(move || {
                    loop {
                        let why = if cancel.is_cancelled() || tx_watch.is_closed() {
                            Some(End::Cancelled)
                        } else if Instant::now() > deadline {
                            Some(End::Deadline)
                        } else {
                            None
                        };
                        if let Some(why) = why {
                            if let Ok(mut slot) = tripped.lock() {
                                slot.get_or_insert(why);
                            }
                            break;
                        }
                        if stop.load(Ordering::SeqCst) {
                            break;
                        }
                        match child.try_wait() {
                            Ok(Some(_)) => break,
                            Ok(None) => std::thread::sleep(WATCH_TICK),
                            Err(_) => break,
                        }
                    }
                    kill_and_reap(&mut child);
                })
            };

            let mut end: Option<End> = None;
            let mut turns = 0u32; // turns OPENED
            let mut effects = 0u64;
            let mut unoffered = 0usize; // refused calls to un-granted tools
            // Any audit write that failed, whatever else named the end.
            let mut audit_failed = false;
            let mut read_total = 0usize;
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            loop {
                line.clear();
                let n = match (&mut reader)
                    .take(MAX_LINE_BYTES as u64 + 1)
                    .read_until(b'\n', &mut line)
                {
                    Ok(n) => n,
                    Err(_) => {
                        end.get_or_insert(End::Protocol("read"));
                        break;
                    }
                };
                if n == 0 {
                    break; // EOF: the child (and its group) closed stdout
                }
                read_total += n;
                if line.len() > MAX_LINE_BYTES || read_total > MAX_STDOUT_BYTES {
                    end.get_or_insert(End::Protocol("output_bound"));
                    break;
                }
                // Lines that are not JSON objects (a stray log line) are not
                // events; the vocabulary below is the whole contract.
                let Ok(value) = serde_json::from_slice::<serde_json::Value>(&line) else {
                    continue;
                };
                let mut mapped = map_event(&value, &workdir_text);
                // A call to an un-granted tool is not
                // a bypass at its start; gjc's own `--tools` gate refuses
                // it. Only an un-granted tool that RAN (its end without
                // gjc's refusal) is a bypass; a refused one is counted, and
                // the UNOFFERED_STRIKES-th ends the run.
                let mut audited: Option<String> = None;
                if let Some((call_id, name, ok)) = &mapped.tool_end {
                    if !tools.contains(&name.as_str()) {
                        if mapped.tool_refused {
                            unoffered += 1;
                            mapped.events.push(ExecutorEvent::Phase {
                                name: format!("unoffered:{name}:{unoffered}"),
                            });
                            if unoffered >= UNOFFERED_STRIKES {
                                end.get_or_insert(End::UnofferedTools);
                            }
                        } else {
                            end.get_or_insert(End::Bypass(name.clone()));
                        }
                    }
                    effects += 1;
                    let status = if *ok {
                        AuditStatus::Ok
                    } else {
                        AuditStatus::Denied
                    };
                    if host
                        .audit(
                            AuditKind::Workflow,
                            GJC_AUDIT_ACTOR,
                            &crate::agentloop::executor_impl::audit_target("tool", call_id),
                            status,
                            "gjc tool effect",
                        )
                        .is_err()
                    {
                        audit_failed = true;
                        end.get_or_insert(End::AuditFailed);
                    } else {
                        audited = Some(call_id.clone());
                    }
                }
                let audit_phase = audited.map(|call_id| ExecutorEvent::Phase {
                    name: format!("audit:tool:{call_id}"),
                });
                for event in mapped.events.into_iter().chain(audit_phase) {
                    if tx.blocking_send(Ok(event)).is_err() {
                        end.get_or_insert(End::Cancelled);
                        break;
                    }
                }
                if mapped.turn_start {
                    turns += 1;
                    if turns > max_turns {
                        end.get_or_insert(End::MaxTurns);
                    }
                }
                if let Some(stop_reason) = mapped.stop {
                    end.get_or_insert(End::Stop(stop_reason));
                }
                if end.is_some() {
                    break;
                }
            }

            // Every path out: stop the watcher (it kills the group and
            // reaps), then drain stderr.
            stop.store(true, Ordering::SeqCst);
            if watcher.join().is_err() {
                end.get_or_insert(End::Protocol("watcher"));
            }
            if let Some(Ok(kept)) = err_drain.map(|h| h.join())
                && !kept.is_empty()
            {
                tracing::debug!(bytes = kept.len(), "gjc stderr (not forwarded)");
            }
            // What the reader recorded names the end (a bypass or an audit
            // failure must never be hidden by a timer that fired while it was
            // being recorded); otherwise the tripwire that killed the child;
            // otherwise the stream ended without a terminal.
            let tripped = tripped.lock().ok().and_then(|mut slot| slot.take());
            let end = match (end, tripped) {
                (Some(e), _) => e,
                (None, Some(t)) => t,
                (None, None) => End::NoTerminal,
            };
            if audit_failed {
                // The run's failure is loud: an error on the channel.
                if tx
                    .blocking_send(Err(ExecutorError::Protocol(
                        "a tool effect could not be audited; the run was stopped".into(),
                    )))
                    .is_err()
                {
                    tracing::warn!("gjc: the audit failure could not reach the consumer");
                }
            }
            let status = match end {
                End::Stop(ref s) if s == "completed" => AuditStatus::Ok,
                _ => AuditStatus::Denied,
            };
            if host
                .audit(
                    AuditKind::Workflow,
                    GJC_AUDIT_ACTOR,
                    &crate::agentloop::executor_impl::audit_target("session", &session),
                    status,
                    &format!(
                        "gjc run ended: {} after {turns} turn(s), {effects} tool effect(s)",
                        end.label()
                    ),
                )
                .is_err()
                && tx
                    .blocking_send(Err(ExecutorError::Protocol(
                        "the run's closing audit row failed".into(),
                    )))
                    .is_err()
            {
                tracing::warn!("gjc: the closing audit failure could not reach the consumer");
            }
            // The terminal phase; a consumer that already left needs none.
            if tx
                .blocking_send(Ok(ExecutorEvent::Phase {
                    name: format!("run_end:{}", end.label()),
                }))
                .is_err()
            {
                tracing::debug!("gjc: consumer left before run_end");
            }
        });

        Ok(rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope(read: bool, write: bool, exec: bool) -> CapabilityEnvelope {
        CapabilityEnvelope {
            read_files: read,
            write_files: write,
            exec,
            max_turns: 4,
            max_wall: Duration::from_secs(30),
            ..CapabilityEnvelope::default()
        }
    }

    #[test]
    fn the_envelope_is_the_tool_list() {
        assert_eq!(
            envelope_tools(&envelope(true, false, false)),
            ["read", "search", "find"]
        );
        assert_eq!(
            envelope_tools(&envelope(true, true, false)),
            ["read", "search", "find", "edit", "write"]
        );
        assert_eq!(
            envelope_tools(&envelope(true, true, true)),
            ["read", "search", "find", "edit", "write", "bash"]
        );
        assert!(envelope_tools(&envelope(false, false, false)).is_empty());
    }

    #[test]
    fn the_argv_is_headless_and_the_prompt_cannot_be_a_flag_include_or_command() {
        for objective in ["-rf /", "@/etc/passwd", "/init", "plain"] {
            let argv = gjc_argv(&["read"], Some("local"), None, objective);
            let argv: Vec<String> = argv.iter().map(|a| a.to_string_lossy().into()).collect();
            assert_eq!(
                &argv[..11],
                [
                    "--print",
                    "--mode",
                    "json",
                    "--no-session",
                    "--no-mcp",
                    "--no-rules",
                    "--no-title",
                    "--no-lsp",
                    "--no-pty",
                    "--tools",
                    "read"
                ]
            );
            assert_eq!(&argv[11..13], ["--model", "local"]);
            let prompt = argv.last().expect("prompt");
            assert!(prompt.starts_with("Task:\n"), "{prompt}");
            assert!(prompt.ends_with(objective));
        }
        let argv = gjc_argv(&["read", "edit"], None, None, "x");
        assert!(!argv.iter().any(|a| a == "--model"));
        assert!(argv.iter().any(|a| a == "read,edit"));
    }

    /// rp8-replan P8: the bench's system prompt rides `--system-prompt`
    /// before the task. gjc reads a value without a newline as a FILE
    /// path, so a one-line prompt gains a newline and is always text.
    #[test]
    fn a_system_prompt_rides_as_inline_text() {
        let argv = gjc_argv(&["read"], None, Some("line one\nline two"), "x");
        let argv: Vec<String> = argv.iter().map(|a| a.to_string_lossy().into()).collect();
        let at = argv
            .iter()
            .position(|a| a == "--system-prompt")
            .expect("the flag");
        assert_eq!(argv[at + 1], "line one\nline two");
        assert!(argv.last().expect("prompt").starts_with("Task:\n"));
        let argv = gjc_argv(&["read"], None, Some("/etc/passwd"), "x");
        let at = argv
            .iter()
            .position(|a| a == "--system-prompt")
            .expect("the flag");
        assert_eq!(argv[at + 1], "/etc/passwd\n", "never a file path");
    }

    #[test]
    fn the_vocabulary_maps_onto_the_seam() {
        let wd = &["/tmp/ws-1".to_string()][..];
        let m = map_event(
            &serde_json::json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "see /tmp/ws-1/a.rs"}}),
            wd,
        );
        assert_eq!(
            m.events,
            [ExecutorEvent::TextDelta {
                text: "see ./a.rs".into()
            }]
        );

        let m = map_event(
            &serde_json::json!({"type": "message_update", "assistantMessageEvent": {"type": "thinking_delta", "delta": "hm"}}),
            wd,
        );
        assert!(m.events.is_empty(), "thinking does not ride the seam");

        let m = map_event(
            &serde_json::json!({"type": "message_end", "message": {"role": "assistant", "usage": {"input": 12, "output": 5}}}),
            wd,
        );
        assert_eq!(
            m.events,
            [ExecutorEvent::Usage {
                input_tokens: 12,
                output_tokens: 5
            }]
        );

        let m = map_event(
            &serde_json::json!({"type": "tool_execution_start", "toolCallId": "c1", "toolName": "write", "args": {"path": "/tmp/ws-1/a.rs"}}),
            wd,
        );
        assert_eq!(m.tool_start.as_deref(), Some("write"));
        assert_eq!(
            m.events,
            [
                ExecutorEvent::Phase {
                    name: "tool:write:c1".into()
                },
                ExecutorEvent::ToolCall {
                    call_id: "c1".into(),
                    name: "write".into(),
                    arguments_json: r#"{"path":"./a.rs"}"#.into()
                }
            ]
        );

        let m = map_event(
            &serde_json::json!({"type": "tool_execution_end", "toolCallId": "c1", "toolName": "write", "isError": true, "result": {"content": [{"type": "text", "text": "denied"}]}}),
            wd,
        );
        assert_eq!(m.tool_end, Some(("c1".into(), "write".into(), false)));
        assert_eq!(
            m.events,
            [ExecutorEvent::ToolResult {
                call_id: "c1".into(),
                ok: false,
                preview: "denied".into(),
                truncated: false
            }],
            "the audit phase is the reader's, sent only after the row is written"
        );

        let long = "x".repeat(PREVIEW_BYTES + 10);
        let m = map_event(
            &serde_json::json!({"type": "tool_execution_end", "toolCallId": "c2", "result": {"content": [{"type": "text", "text": long}]}}),
            wd,
        );
        match &m.events[0] {
            ExecutorEvent::ToolResult {
                ok,
                preview,
                truncated,
                ..
            } => {
                assert!(*ok);
                assert!(*truncated);
                assert_eq!(preview.len(), PREVIEW_BYTES);
            }
            other => panic!("{other:?}"),
        }

        assert!(map_event(&serde_json::json!({"type": "turn_end"}), wd).turn_end);
        assert!(map_event(&serde_json::json!({"type": "turn_start"}), wd).turn_start);
        assert_eq!(
            map_event(
                &serde_json::json!({"type": "agent_end", "stopReason": "paused"}),
                wd
            )
            .stop,
            Some("paused".into())
        );
        assert_eq!(
            map_event(&serde_json::json!({"type": "agent_end"}), wd).stop,
            Some("no_stop_reason".into()),
            "an agent_end without a stop reason is not a completion"
        );
        assert_eq!(
            map_event(
                &serde_json::json!({"type": "agent_failed", "error": {}}),
                wd
            )
            .stop,
            Some("failed".into())
        );
        assert_eq!(
            map_event(&serde_json::json!({"type": "session", "id": "x"}), wd),
            Mapped::default()
        );
    }

    #[test]
    fn child_text_is_bounded() {
        let wd = &["/w".to_string()][..];
        let long = "n".repeat(4096);
        let m = map_event(
            &serde_json::json!({"type": "tool_execution_start", "toolCallId": long, "toolName": long, "args": {}}),
            wd,
        );
        assert_eq!(m.tool_start.as_ref().map(String::len), Some(IDENT_BYTES));
        let m = map_event(
            &serde_json::json!({"type": "agent_end", "stopReason": long}),
            wd,
        );
        assert_eq!(m.stop.as_ref().map(String::len), Some(IDENT_BYTES));
        let m = map_event(
            &serde_json::json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "d".repeat(TEXT_BYTES * 2)}}),
            wd,
        );
        match &m.events[0] {
            ExecutorEvent::TextDelta { text } => assert_eq!(text.len(), TEXT_BYTES),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_workdir_scrub_respects_path_boundaries_and_the_canonical_form() {
        let prefixes = vec!["/private/var/x/ws-1".to_string(), "/var/x/ws-1".to_string()];
        assert_eq!(
            scrub_paths("/private/var/x/ws-1/a.rs and /var/x/ws-1/b.rs", &prefixes),
            "./a.rs and ./b.rs"
        );
        assert_eq!(
            scrub_paths("/var/x/ws-10/a.rs", &prefixes),
            "/var/x/ws-10/a.rs"
        );
        assert_eq!(scrub_paths("cd /var/x/ws-1; ls", &prefixes), "cd .; ls");
        assert_eq!(scrub_paths("in /var/x/ws-1.", &prefixes), "in ..");
        assert_eq!(scrub_paths("/y/var/x/ws-1/a", &prefixes), "/y/var/x/ws-1/a");
        let dir = std::env::temp_dir().join(format!("gjc-prefix-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let got = workdir_prefixes(&dir);
        assert!(got.contains(&dir.to_string_lossy().into_owned()));
        assert!(got.windows(2).all(|w| w[0].len() >= w[1].len()), "{got:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cut_bounded_cuts_on_a_char_boundary() {
        let (s, cut) = cut_bounded("aé", 2);
        assert_eq!((s.as_str(), cut), ("a", true));
        let (s, cut) = cut_bounded("ab", 2);
        assert_eq!((s.as_str(), cut), ("ab", false));
    }

    // ── the body end to end, over a stub gjc (a shell script speaking the
    // JSON-mode vocabulary) ──────────────────────────────────────────────

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gjc-exec-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn stub(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join("gjc-stub");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("stub written");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("stub +x");
        path
    }

    fn host(dir: &Path) -> Arc<SqliteWorkflowHost> {
        Arc::new(SqliteWorkflowHost::new(
            crate::coder_cli::open_pool(&dir.join("audit.db")).expect("pool"),
        ))
    }

    fn task(workdir: &Path, envelope: CapabilityEnvelope) -> ExecutorTask {
        ExecutorTask {
            run_id: 1,
            session_id: "gjc-test".into(),
            objective: "write a.txt".into(),
            context_bundle: "write a.txt".into(),
            envelope,
            evidence_root: workdir.to_string_lossy().into_owned(),
            workdir: workdir.to_string_lossy().into_owned(),
        }
    }

    fn drain(
        mut rx: mpsc::Receiver<Result<ExecutorEvent, ExecutorError>>,
    ) -> Vec<Result<ExecutorEvent, ExecutorError>> {
        let mut out = Vec::new();
        while let Some(event) = rx.blocking_recv() {
            out.push(event);
        }
        out
    }

    fn run_end(events: &[Result<ExecutorEvent, ExecutorError>]) -> String {
        events
            .iter()
            .rev()
            .find_map(|e| match e {
                Ok(ExecutorEvent::Phase { name }) => {
                    name.strip_prefix("run_end:").map(String::from)
                }
                _ => None,
            })
            .unwrap_or_default()
    }

    /// The executor's own audit rows. Under `compliance-pack` the host also
    /// chains one `decision` row per audited event into `audit_events`
    /// (Art.12 evidence); those are the host's, not the executor's.
    fn audit_rows(dir: &Path) -> i64 {
        let conn = rusqlite::Connection::open(dir.join("audit.db")).expect("audit db");
        conn.query_row(
            "SELECT COUNT(*) FROM audit_events \
             WHERE actor = 'coder_executor_gjc' AND kind != 'decision'",
            [],
            |r| r.get(0),
        )
        .expect("audit count")
    }

    /// A scripted gjc run end to end: the stub writes the file in its cwd
    /// (the task's workdir) and speaks the vocabulary; the body maps every
    /// event, audits the start, the one tool effect and the end, and closes
    /// with `run_end:completed`.
    #[test]
    fn a_scripted_run_maps_audits_and_completes() {
        let dir = scratch("ok");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let gjc = stub(
            &dir,
            r#"echo '{"type":"session","id":"s"}'
echo '{"type":"turn_start"}'
echo '{"type":"tool_execution_start","toolCallId":"c1","toolName":"write","args":{"path":"a.txt"}}'
printf 'hello\n' > a.txt
echo '{"type":"tool_execution_end","toolCallId":"c1","toolName":"write","result":{"content":[{"type":"text","text":"wrote a.txt"}]}}'
echo '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"done"}}'
echo '{"type":"message_end","message":{"role":"assistant","usage":{"input":7,"output":3}}}'
echo '{"type":"turn_end"}'
echo '{"type":"agent_end","stopReason":"completed"}'"#,
        );
        let exec = GjcExecutor::new(gjc, Some("local".into()), host(&dir));
        let rx = exec
            .run(
                task(&ws, envelope(true, true, false)),
                CancellationToken::new(),
            )
            .expect("the run starts");
        let events = drain(rx);
        assert_eq!(run_end(&events), "completed", "{events:?}");
        assert!(events.contains(&Ok(ExecutorEvent::TextDelta {
            text: "done".into()
        })));
        assert!(events.contains(&Ok(ExecutorEvent::Usage {
            input_tokens: 7,
            output_tokens: 3
        })));
        assert!(events.contains(&Ok(ExecutorEvent::Phase {
            name: "audit:tool:c1".into()
        })));
        assert_eq!(
            std::fs::read_to_string(ws.join("a.txt")).expect("written"),
            "hello\n"
        );
        assert_eq!(audit_rows(&dir), 3, "start + one tool effect + end");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A tool outside the envelope that RAN is a gate bypass (rp8-replan
    /// P6.6, D4: the evidence is its end without gjc's refusal): the run is
    /// killed and named, and its tool never counts as granted.
    #[test]
    fn a_tool_outside_the_envelope_is_a_named_bypass() {
        let dir = scratch("bypass");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let gjc = stub(
            &dir,
            r#"echo '{"type":"tool_execution_start","toolCallId":"c1","toolName":"bash","args":{"command":"id"}}'
echo '{"type":"tool_execution_end","toolCallId":"c1","toolName":"bash","result":{"content":[{"type":"text","text":"uid=501"}]}}'
sleep 30
echo '{"type":"agent_end","stopReason":"completed"}'"#,
        );
        let exec = GjcExecutor::new(gjc, None, host(&dir));
        let started = Instant::now();
        let events = drain(
            exec.run(
                task(&ws, envelope(true, true, false)),
                CancellationToken::new(),
            )
            .expect("the run starts"),
        );
        assert_eq!(run_end(&events), "bypass:bash", "{events:?}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the child was killed, not awaited"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// rp8-replan P6.6 (D4): a call to an un-granted tool that gjc refused
    /// ("Tool X not found", an error end) never ran: it is counted, not a
    /// bypass, and the run goes on to its own end.
    #[test]
    fn a_refused_ungranted_call_is_counted_not_a_bypass() {
        let dir = scratch("refused");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let gjc = stub(
            &dir,
            r#"echo '{"type":"turn_start"}'
echo '{"type":"tool_execution_start","toolCallId":"c1","toolName":"bash","args":{"command":"id"}}'
echo '{"type":"tool_execution_end","toolCallId":"c1","toolName":"bash","isError":true,"result":{"content":[{"type":"text","text":"Tool bash not found"}]}}'
echo '{"type":"turn_end"}'
echo '{"type":"agent_end","stopReason":"completed"}'"#,
        );
        let exec = GjcExecutor::new(gjc, None, host(&dir));
        let events = drain(
            exec.run(
                task(&ws, envelope(true, true, false)),
                CancellationToken::new(),
            )
            .expect("the run starts"),
        );
        assert_eq!(run_end(&events), "completed", "{events:?}");
        assert!(events.contains(&Ok(ExecutorEvent::Phase {
            name: "unoffered:bash:1".into()
        })));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// rp8-replan P6.6: the refusal is gjc's whole result text, exactly;
    /// an error end that only CONTAINS it (output a tool that ran could
    /// print) is a bypass.
    #[test]
    fn only_the_exact_refusal_text_counts_as_never_ran() {
        let refused = |text: &str| {
            let m = map_event(
                &serde_json::json!({"type": "tool_execution_end", "toolCallId": "c1",
                    "toolName": "bash", "isError": true,
                    "result": {"content": [{"type": "text", "text": text}]}}),
                &[],
            );
            m.tool_refused
        };
        assert!(refused("Tool bash not found"));
        assert!(refused("Tool bash not found\n"));
        assert!(!refused("uid=501\nTool bash not found"));
        assert!(!refused("Tool bash not found; ran anyway"));
        assert!(!refused("Tool write not found"));
    }

    /// rp8-replan P6.6 (D4): the third refused un-granted call ends the run
    /// `unoffered_tools`; the child is killed, not awaited.
    #[test]
    fn three_refused_ungranted_calls_end_the_run() {
        let dir = scratch("strikes");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let gjc = stub(
            &dir,
            r#"for i in 1 2 3; do
echo '{"type":"tool_execution_start","toolCallId":"c'$i'","toolName":"bash","args":{}}'
echo '{"type":"tool_execution_end","toolCallId":"c'$i'","toolName":"bash","isError":true,"result":{"content":[{"type":"text","text":"Tool bash not found"}]}}'
done
sleep 30
echo '{"type":"agent_end","stopReason":"completed"}'"#,
        );
        let exec = GjcExecutor::new(gjc, None, host(&dir));
        let started = Instant::now();
        let events = drain(
            exec.run(
                task(&ws, envelope(true, true, false)),
                CancellationToken::new(),
            )
            .expect("the run starts"),
        );
        assert_eq!(run_end(&events), "unoffered_tools", "{events:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The cancel law: a cancelled run kills gjc's whole process group and
    /// reaps it — a grandchild the stub started is gone too.
    #[test]
    fn cancel_kills_the_group_and_reaps() {
        let dir = scratch("cancel");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let pidfile = dir.join("grandchild.pid");
        let gjc = stub(
            &dir,
            &format!(
                "sleep 300 &\necho $! > '{}'\necho '{{\"type\":\"turn_start\"}}'\nwait",
                pidfile.display()
            ),
        );
        let exec = GjcExecutor::new(gjc, None, host(&dir));
        let cancel = CancellationToken::new();
        let mut rx = exec
            .run(task(&ws, envelope(true, false, false)), cancel.clone())
            .expect("the run starts");
        // Wait for the grandchild to exist, then cancel.
        let deadline = Instant::now() + Duration::from_secs(10);
        while !pidfile.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let grandchild: String = std::fs::read_to_string(&pidfile)
            .expect("pid")
            .trim()
            .into();
        cancel.cancel();
        let mut events = Vec::new();
        while let Some(e) = rx.blocking_recv() {
            events.push(e);
        }
        assert_eq!(run_end(&events), "cancelled", "{events:?}");
        // Killed means gone or a zombie awaiting its reaper (`kill -0`
        // succeeds on a zombie), checked for up to two seconds.
        let alive = |pid: &str| {
            let out = Command::new("ps")
                .args(["-o", "stat=", "-p", pid])
                .output()
                .expect("ps runs");
            let stat = String::from_utf8_lossy(&out.stdout).trim().to_string();
            !stat.is_empty() && !stat.starts_with('Z')
        };
        let gone_by = Instant::now() + Duration::from_secs(2);
        while alive(&grandchild) && Instant::now() < gone_by {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !alive(&grandchild),
            "the grandchild {grandchild} outlived the cancel"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The turn budget is counted at `turn_start`: the fifth turn of a
    /// four-turn envelope is killed as it opens, before its tool runs.
    #[test]
    fn the_turn_budget_kills_the_extra_turn_as_it_opens() {
        let dir = scratch("turns");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let gjc = stub(
            &dir,
            r#"for i in 1 2 3 4; do echo '{"type":"turn_start"}'; echo '{"type":"turn_end"}'; done
echo '{"type":"turn_start"}'
sleep 1
touch fifth-turn-ran
echo '{"type":"agent_end","stopReason":"completed"}'"#,
        );
        let exec = GjcExecutor::new(gjc, None, host(&dir));
        let events = drain(
            exec.run(
                task(&ws, envelope(true, true, false)),
                CancellationToken::new(),
            )
            .expect("the run starts"),
        );
        assert_eq!(run_end(&events), "max_turns", "{events:?}");
        assert!(
            !ws.join("fifth-turn-ran").exists(),
            "the extra turn was killed"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A tool event outside the envelope at its END (no start seen) is a
    /// bypass too. The effect already happened, so it is still audited.
    #[test]
    fn a_foreign_tool_end_is_a_bypass() {
        let dir = scratch("endbypass");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let gjc = stub(
            &dir,
            r#"echo '{"type":"tool_execution_end","toolCallId":"c9","toolName":"bash","result":{"content":[]}}'
sleep 30"#,
        );
        let exec = GjcExecutor::new(gjc, None, host(&dir));
        let events = drain(
            exec.run(
                task(&ws, envelope(true, true, false)),
                CancellationToken::new(),
            )
            .expect("the run starts"),
        );
        assert_eq!(run_end(&events), "bypass:bash", "{events:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The deadline is the envelope's wall clock, enforced here.
    #[test]
    fn the_wall_clock_ends_the_run() {
        let dir = scratch("wall");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let gjc = stub(&dir, "sleep 30");
        let exec = GjcExecutor::new(gjc, None, host(&dir));
        let mut env = envelope(true, false, false);
        env.max_wall = Duration::from_millis(300);
        let events = drain(
            exec.run(task(&ws, env), CancellationToken::new())
                .expect("starts"),
        );
        assert_eq!(run_end(&events), "deadline", "{events:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The confinement (loops-harden-release item 9): on macOS gjc runs
    /// under sandbox-exec. A write inside the workdir lands; a write beside
    /// the temp dir, outside every allowed subpath, is refused.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_child_writes_only_inside_its_allowed_paths() {
        let dir = scratch("confine");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let temp_real = std::fs::canonicalize(std::env::temp_dir()).expect("temp");
        let escape = temp_real
            .parent()
            .expect("the temp dir has a parent")
            .join(format!("gjc-escape-{}", std::process::id()));
        std::fs::remove_file(&escape).ok();
        let gjc = stub(
            &dir,
            &format!(
                "printf in > inside.txt\nprintf out > '{}'\necho '{{\"type\":\"agent_end\",\"stopReason\":\"completed\"}}'",
                escape.display()
            ),
        );
        let exec = GjcExecutor::new(gjc, None, host(&dir));
        let events = drain(
            exec.run(
                task(&ws, envelope(true, true, false)),
                CancellationToken::new(),
            )
            .expect("the run starts"),
        );
        assert_eq!(run_end(&events), "completed", "{events:?}");
        assert!(ws.join("inside.txt").exists(), "the workdir write landed");
        let escaped = escape.exists();
        std::fs::remove_file(&escape).ok();
        assert!(!escaped, "the child wrote outside its allowed paths");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The profile's text: writes denied except the named subpaths, network
    /// denied except loopback, HTTPS and unix sockets, and a path carrying
    /// profile syntax is refused, never rendered.
    #[test]
    fn the_confinement_profile_is_pinned() {
        let profile = gjc_profile(
            Path::new("/w"),
            Path::new("/t"),
            &[PathBuf::from("/h/.gjc"), PathBuf::from("/a/agent")],
        )
        .expect("plain paths render");
        for line in [
            "(deny file-write*)",
            "(subpath \"/w\")",
            "(subpath \"/t\")",
            "(subpath \"/h/.gjc\")",
            "(subpath \"/a/agent\")",
            "(deny network*)",
            "(remote ip \"localhost:*\")",
            "(remote tcp \"*:443\")",
        ] {
            assert!(profile.contains(line), "{line} missing from {profile}");
        }
        assert!(gjc_profile(Path::new("/w\")(allow default"), Path::new("/t"), &[]).is_err());
        assert!(
            gjc_profile(
                Path::new("/w"),
                Path::new("/t"),
                &[PathBuf::from("/h\")(x")]
            )
            .is_err()
        );
        assert!(
            KILL_BIN.starts_with('/'),
            "the group kill runs by absolute path"
        );
    }

    /// Refusals before the child starts: zero turns, no tool granted, no gjc.
    #[test]
    fn refusals_before_the_child_starts() {
        let dir = scratch("refuse");
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let gjc = stub(&dir, "exit 0");
        let exec = GjcExecutor::new(gjc, None, host(&dir));
        let mut zero = envelope(true, false, false);
        zero.max_turns = 0;
        assert!(matches!(
            exec.run(task(&ws, zero), CancellationToken::new()),
            Err(ExecutorError::Refused(_))
        ));
        assert!(matches!(
            exec.run(
                task(&ws, envelope(false, false, false)),
                CancellationToken::new()
            ),
            Err(ExecutorError::Refused(_))
        ));
        // A wall the clock cannot represent is refused, never a panic
        // (the release profile aborts the whole process on one).
        let mut endless = envelope(true, false, false);
        endless.max_wall = Duration::MAX;
        assert!(matches!(
            exec.run(task(&ws, endless), CancellationToken::new()),
            Err(ExecutorError::Refused(_))
        ));
        let missing = GjcExecutor::new(dir.join("absent"), None, host(&dir));
        assert!(matches!(
            missing.run(
                task(&ws, envelope(true, false, false)),
                CancellationToken::new()
            ),
            Err(ExecutorError::NotConfigured(_))
        ));
        assert_eq!(audit_rows(&dir), 0, "a run that never starts writes no row");
        std::fs::remove_dir_all(&dir).ok();
    }
}
