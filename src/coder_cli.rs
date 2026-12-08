//! The coder CLI's governed entry (RP6) — the thin PUB surface the
//! `brain coder run` row calls: everything below this module is
//! pub(crate) (the seam, the executor, the WorkflowHost), and nothing
//! crosses the boundary but the report. Wiring-only, per the code-index
//! CLI precedent: parse → ports → crate → print.
//!
//! `coder run` drives the scripted provider (deterministic, zero egress);
//! `coder print --wire` and the chat route drive the live
//! `provider_wire::WireStream` built by [`live_wire_provider`]. The store
//! is REQUIRED: the run's lifecycle and tool
//! effects audit through the WorkflowHost (the gate's audit law); the
//! crate never opens the served store — the CLI opens what `--db` names
//! (RP-5).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use brain_engine_sdk::executor::ExecutorEvent;

use crate::agentloop::executor::Executor as _;
use crate::agentloop::executor_impl::{CoderExecutor, CoderStreamHost};
use crate::agentloop::provider_wire::{WireEndpoint, WireLimits, WireStream, WireTransport};
use crate::workflow::host::SqliteWorkflowHost;

use brain_engine_sdk::host::WorkflowHost as _;

/// The run's report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoderRunReport {
    pub stop_reason: String,
    pub turns: usize,
    pub audit_rows: u64,
}

/// Run one governed coding task end-to-end: the scripted provider (a
/// two-run demo — read `hello.txt`, then answer from it), the rooted
/// workspace seam, the crate's turn loop, the audit rows through the
/// WorkflowHost at `db`.
pub fn run_scripted_coder(
    objective: &str,
    workdir: &Path,
    max_turns: u32,
    db: &Path,
) -> Result<CoderRunReport, String> {
    let host = Arc::new(SqliteWorkflowHost::new(open_pool(db)?));
    let provider = scripted_demo_provider();
    let executor = CoderExecutor::new(Arc::new(provider), host);

    let task = brain_engine_sdk::executor::ExecutorTask {
        run_id: 0,
        session_id: format!("coder-cli-{}", std::process::id()),
        objective: objective.to_string(),
        context_bundle: objective.to_string(),
        envelope: brain_engine_sdk::executor::CapabilityEnvelope {
            read_files: true,
            write_files: false,
            exec: false,
            network: false,
            max_turns,
            max_input_tokens: 0,
            max_output_tokens: 8192,
            max_wall: std::time::Duration::from_secs(120),
        },
        evidence_root: workdir.to_string_lossy().into_owned(),
        workdir: workdir.to_string_lossy().into_owned(),
    };

    let token = tokio_util::sync::CancellationToken::new();
    let mut rx = executor
        .run(task, token)
        .map_err(|e| format!("coder run refused: {e}"))?;

    let mut audit_rows = 0u64;
    let mut stop_reason = String::from("unknown");
    while let Some(event) = rx.blocking_recv() {
        let event = event.map_err(|e| format!("coder run failed mid-stream: {e}"))?;
        match &event {
            ExecutorEvent::Phase { name } if name.starts_with("run_end:") => {
                stop_reason = name.trim_start_matches("run_end:").to_string();
            }
            ExecutorEvent::Phase { name } if name.starts_with("audit:") => {
                audit_rows += 1;
                println!("coder: {name}");
            }
            ExecutorEvent::TextDelta { text } => println!("coder: {text}"),
            ExecutorEvent::Phase { name } => println!("coder: phase {name}"),
            _ => {}
        }
    }

    Ok(CoderRunReport {
        stop_reason,
        turns: 0,
        audit_rows,
    })
}

/// The demo script: the governed gate's deterministic task — read
/// `hello.txt` from the workspace, then answer from it. OpenAI wire
/// frames; the RP1 adapter translates. Two scripts = two invocations.
fn scripted_demo_provider() -> brain_coder_core::stream::FixtureStreamFn {
    use brain_coder_core::stream::Protocol;
    use serde_json::json;

    let frame_bytes = |frames: Vec<serde_json::Value>| {
        let mut bytes = String::new();
        for frame in frames {
            bytes.push_str(&format!("data: {frame}\n\n"));
        }
        bytes.push_str("data: [DONE]\n\n");
        bytes.into_bytes()
    };

    let run1 = frame_bytes(vec![
        json!({"choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read","arguments":""}}]}}]}),
        json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"path\":\"hello.txt\"}"}}]}}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":3}}),
    ]);
    let run2 = frame_bytes(vec![
        json!({"choices":[{"index":0,"delta":{"role":"assistant","content":"the file says hello"}}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":20,"completion_tokens":6}}),
    ]);
    brain_coder_core::stream::FixtureStreamFn::scripts(vec![
        (run1, Protocol::OpenAiCompat),
        (run2, Protocol::OpenAiCompat),
    ])
}

pub(crate) fn open_pool(path: &Path) -> Result<crate::Pool, String> {
    crate::register_sqlite_vec::register_sqlite_vec();
    let manager = crate::pool::SqliteConnectionManager::file(path);
    let pool = r2d2::Pool::builder()
        .max_size(2)
        .build(manager)
        .map_err(|e| format!("pool {}: {e}", path.display()))?;
    {
        let mut conn = pool
            .get()
            .map_err(|e| format!("connect {}: {e}", path.display()))?;
        crate::migration::run_migration(&mut conn, crate::config::DB_MMAP_SIZE_MIB)
            .map_err(|e| format!("migrate {}: {e}", path.display()))?;
    }
    Ok(pool)
}

/// The headless print mode (`--mode`): `text` puts the final message on
/// stdout; `json` streams one crate event per line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintMode {
    Text,
    Json,
}

/// The envelope the print run grants (fail-closed: reads only, unless
/// widened by the operator's flags — never by the model).
pub struct PrintEnvelope {
    pub write: bool,
    pub exec: bool,
}

/// The live wire the operator names on the command line (rp8-replan W2):
/// `--wire NAME --base-url URL --model ID [--api-key-file PATH]`. The
/// request goes to `base_url` + the wire's own route (`/responses`,
/// `/chat/completions`, `/messages`) — `--base-url` is the API root
/// (`https://host/v1`), never a full endpoint.
#[derive(Debug, Clone)]
pub struct LiveWire {
    pub wire: String,
    pub base_url: String,
    pub model: String,
    pub api_key_file: Option<PathBuf>,
}

/// The `coder --print` one-shot (RP7): the crate's headless contract
/// over the GOVERNED path — the workspace seam stays rooted, `--db`
/// stays required, and every tool effect still audits through the
/// WorkflowHost. Exit codes are the contract: 0 completed, 78
/// context-overflow (the admission-refused compact — the T1 bridge's
/// number), 1 anything else.
pub fn print_coder(
    objective: &str,
    workdir: &Path,
    max_turns: u32,
    db: &Path,
    mode: PrintMode,
    envelope: PrintEnvelope,
    live: Option<LiveWire>,
) -> Result<i32, String> {
    let host = Arc::new(SqliteWorkflowHost::new(open_pool(db)?));
    // The live wire's runtime: the CLI has none of its own. The transport's
    // pump tasks run on its workers; THIS thread (a plain thread, never a
    // worker) pulls the bytes through Handle::block_on. Declared before the
    // provider so it outlives every pull.
    let runtime = match &live {
        Some(_) => Some(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .map_err(|e| format!("live wire runtime: {e}"))?,
        ),
        None => None,
    };
    let provider: CoderStreamHost = match (&live, &runtime) {
        (Some(wire), Some(runtime)) => Arc::new(live_wire_for_cli(wire, runtime.handle().clone())?),
        _ => Arc::new(scripted_demo_provider()),
    };

    // The print run's env: the same rooted seam the executor builds,
    // widened only by the operator's explicit flags.
    let env = brain_engine_sdk::env::ExecutionEnv {
        fs: Arc::new(crate::agentloop::executor_impl::WorkspaceSeam::new(workdir)),
        read_only: !envelope.write,
        allow_process: envelope.exec,
        root: workdir.to_string_lossy().into_owned(),
        allowed_commands: Vec::new(),
    };

    // The kernel's tool policy rides the hook (hardening B3).
    let mut registry = brain_coder_core::tools::ToolRegistry::tier1()
        .with_before(crate::agentloop::tool_policy::coding_tool_policy);
    // The mediated exec def rides when (and only when) the operator
    // granted exec — its first line refuses otherwise, but a surface the
    // envelope denies is noise the model need not see.
    // It runs in the workdir under the coding time budget, and is offered
    // only when the allowlist can admit something.
    let exec_commands = crate::agentloop::exec::coding_exec_commands(envelope.exec);
    if exec_commands.is_some() {
        registry.push_def(crate::agentloop::exec::coding_exec_tool(
            Arc::clone(&host),
            "coder_print",
            workdir.to_path_buf(),
            None,
            std::time::Instant::now()
                .checked_add(std::time::Duration::from_secs(CODER_PRINT_MAX_WALL_SECS)),
        ));
    }

    // The coding system prompt leads (rp8-replan P2.1), the budget filled
    // in, the exec section when exec is offered, the project's AGENTS.md
    // or CLAUDE.md, then the objective.
    // Hardening B1: the notes are screened, and one row says whether
    // they were carried, absent or refused; no row, no run.
    let notes = crate::agentloop::executor_impl::project_notes(env.fs.as_ref());
    host.audit(
        brain_engine_sdk::host::AuditKind::Workflow,
        "coder_print",
        &format!("coder-print-{}", std::process::id()),
        notes.status,
        &notes.detail,
    )
    .map_err(|_| "the print run's notes row could not be written".to_owned())?;
    let extras = brain_coder_core::prompt::SeedExtras {
        exec_commands,
        project_notes: notes.notes,
    };
    let mut context =
        brain_coder_core::prompt::seed_context_with(objective, max_turns as usize, &extras);
    // The coding preset (rp8-replan P2-P4): compaction armed, the budget
    // nudges, the repeat detector.
    let config = print_loop_config(max_turns, live.as_ref().map(|w| w.model.as_str()));

    let mode_crate = match mode {
        PrintMode::Text => brain_coder_core::print::PrintMode::Text,
        PrintMode::Json => brain_coder_core::print::PrintMode::Json,
    };
    let out = brain_coder_core::print::print_run(
        provider.as_ref(),
        &registry,
        &env,
        &config,
        &mut context,
        mode_crate,
    );
    audit_print_run(&host, &out.json_lines, &format!("{:?}", out.stop_reason))?;

    match mode {
        PrintMode::Text => println!("{}", out.final_text),
        PrintMode::Json => {
            for line in &out.json_lines {
                println!("{line}");
            }
        }
    }
    Ok(out.exit_code)
}

/// The wall cap `coder print` runs under: the chat route's one hour, so a
/// headless run cannot spin forever. The loop ends `wall_cap` (paused)
/// before the next request once it is crossed.
pub const CODER_PRINT_MAX_WALL_SECS: u64 = crate::handlers::chat_coding::CODING_MAX_WALL_SECS;

/// The print run's loop preset: the coding preset, the live model id when
/// there is one, and the wall cap.
fn print_loop_config(
    max_turns: u32,
    live_model: Option<&str>,
) -> brain_coder_core::loop_::run_loop::LoopConfig {
    let mut config = brain_coder_core::loop_::run_loop::LoopConfig::coding(max_turns as usize);
    // The live run's model id rides the port (StreamRequest.model) — the
    // crate's encoder writes it; nothing kernel-side spells a body.
    if let Some(model) = live_model {
        config.model = model.to_owned();
    }
    config.max_wall = Some(std::time::Duration::from_secs(CODER_PRINT_MAX_WALL_SECS));
    config
}

/// The live wire fill (rp8-replan W2): the operator's named wire, the
/// production endpoint screen (https + a public address only), the
/// optional API key from an owner-only file, and the crate's own
/// encoder/adapter pair over the streaming transport. W3 (A-RP2):
/// `BRAIN_PROVIDER_LOCAL_PROFILE=1` additionally admits a loopback IP
/// literal (http or https), announced loudly on stderr; every other URL
/// meets the production screen unchanged. The `BRAIN_GDL_PROVIDER_*` chat
/// path is not read here.
/// The live wire and, when the local profile admitted a loopback endpoint,
/// the warning its caller must report (the CLI on stderr, the server in its
/// log). The constructor itself never prints: on the server, stderr is not
/// an operator channel.
pub(crate) fn live_wire_provider(
    wire: &LiveWire,
    handle: tokio::runtime::Handle,
) -> Result<(WireStream, Option<String>), String> {
    use brain_coder_core::stream::Protocol;
    let protocol = Protocol::from_name(&wire.wire).ok_or_else(|| {
        "unknown wire (openai-responses | openai-completions | anthropic-messages | ollama-chat | \
             pi-native)"
            .to_string()
    })?;
    if wire.model.trim().is_empty()
        || wire.model.len() > 256
        || wire.model.chars().any(char::is_control)
    {
        return Err(
            "the model id is refused (empty, over 256 bytes, or a control character)".into(),
        );
    }
    let url = format!(
        "{}{}",
        wire.base_url.trim_end_matches('/'),
        protocol.request_path()
    );
    let local_profile = crate::config::provider_local_profile()?;
    let endpoint = WireEndpoint::for_profile(&url, local_profile).map_err(|_| {
        if local_profile {
            "live wire endpoint refused (the local profile admits only a loopback IP \
             literal — 127.0.0.0/8 or [::1], never a name; anything else needs https \
             and a publicly routable address)"
                .to_string()
        } else {
            "live wire endpoint refused (https and a publicly routable address only; \
             a loopback literal needs BRAIN_PROVIDER_LOCAL_PROFILE=1)"
                .to_string()
        }
    })?;
    // The loud warning (A-RP2), handed back before any request; never the
    // key. The caller reports it.
    let warning = local_profile.then(|| {
        format!(
            "WARNING: BRAIN_PROVIDER_LOCAL_PROFILE=1 is set: the live wire admits \
             loopback endpoints (plain http allowed for loopback only). Endpoint \
             pinned to {:?}.",
            endpoint.addrs()
        )
    });
    let api_key = wire.api_key_file.as_deref().map(read_api_key).transpose()?;
    let transport = WireTransport::new(endpoint, WireLimits::default(), handle)
        .map_err(|_| "live wire transport refused".to_string())?;
    let stream = WireStream::new(protocol, transport, api_key.as_deref())
        .map_err(|e| format!("wire {} refused: {e:?}", protocol.name()))?;
    Ok((stream, warning))
}

/// The CLI's report of the live wire's warning: stderr, so stdout stays the
/// print contract's.
pub(crate) fn live_wire_for_cli(
    wire: &LiveWire,
    handle: tokio::runtime::Handle,
) -> Result<WireStream, String> {
    let (stream, warning) = live_wire_provider(wire, handle)?;
    if let Some(warning) = warning {
        eprintln!("{warning}");
    }
    Ok(stream)
}

/// The API key from an owner-only file (0600/0400), through the server's
/// confined secret reader with the file's own directory as the root: no
/// symlinks, bounded, one line.
fn read_api_key(path: &Path) -> Result<String, String> {
    let root = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| "the API key file path names no file".to_string())?;
    crate::secret_file::read_provider_secret(root, Path::new(name))
        .map_err(|e| format!("the API key file is refused: {e}"))
}

/// The print run's audit rows, the same law as the executor's: one per
/// tool effect (the JSON stream's `tool_execution_end` events are the
/// facts) and one for the run's end. A row that cannot be written fails
/// the command loudly; it is never dropped.
fn audit_print_run(
    host: &SqliteWorkflowHost,
    json_lines: &[String],
    stop: &str,
) -> Result<(), String> {
    let failed = |_: brain_engine_sdk::host::HostError| {
        "the print run's audit row could not be written".to_owned()
    };
    let mut tool_effects = 0u64;
    for line in json_lines {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(line)
            && v.get("type").and_then(|t| t.as_str()) == Some("tool_execution_end")
        {
            tool_effects += 1;
            host.audit(
                brain_engine_sdk::host::AuditKind::Workflow,
                "coder_print",
                &crate::agentloop::executor_impl::audit_target(
                    "tool",
                    v.get("call_id").and_then(|c| c.as_str()).unwrap_or("?"),
                ),
                if v.get("ok").and_then(|o| o.as_bool()).unwrap_or(false) {
                    brain_engine_sdk::host::AuditStatus::Ok
                } else {
                    brain_engine_sdk::host::AuditStatus::Denied
                },
                "coder print tool effect",
            )
            .map_err(failed)?;
        }
    }
    host.audit(
        brain_engine_sdk::host::AuditKind::Workflow,
        "coder_print",
        &format!("coder-print-{}", std::process::id()),
        brain_engine_sdk::host::AuditStatus::Ok,
        &format!("coder print ended: {stop}, {tool_effects} tool effect(s)"),
    )
    .map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// loops-harden item 10: `coder print` runs under a wall cap.
    #[test]
    fn a_print_run_has_a_wall_cap() {
        let config = print_loop_config(30, Some("m"));
        assert_eq!(
            config.max_wall,
            Some(std::time::Duration::from_secs(CODER_PRINT_MAX_WALL_SECS))
        );
        assert_eq!(config.model, "m");
        assert!(print_loop_config(5, None).max_wall.is_some());
    }

    /// loops-harden item 8: the live wire's refusals reach the chat route,
    /// so they name the setting, never a CLI flag.
    #[test]
    fn the_live_wire_refusals_name_no_cli_flag() {
        let rt = tokio::runtime::Runtime::new().expect("rt");
        let base = LiveWire {
            wire: "openai-completions".into(),
            base_url: "https://1.1.1.1/v1".into(),
            model: "m".into(),
            api_key_file: None,
        };
        let cases = [
            LiveWire {
                wire: "nope".into(),
                ..base.clone()
            },
            LiveWire {
                model: String::new(),
                ..base.clone()
            },
            LiveWire {
                api_key_file: Some(std::path::PathBuf::from("/")),
                ..base.clone()
            },
        ];
        for wire in cases {
            let err = live_wire_provider(&wire, rt.handle().clone())
                .err()
                .expect("refused");
            assert!(!err.contains("--"), "{err}");
        }
    }

    /// A print run whose audit rows cannot be written fails loudly: the
    /// pool's one connection is held, so the host's audit cannot check
    /// one out.
    #[test]
    fn a_print_run_that_cannot_audit_fails_loudly() {
        let dir = tempfile::TempDir::new().expect("tmp");
        let db = dir.path().join("audit.db");
        drop(open_pool(&db).expect("migrated pool"));
        let short = r2d2::Pool::builder()
            .max_size(1)
            .connection_timeout(std::time::Duration::from_millis(200))
            .build(crate::pool::SqliteConnectionManager::file(&db))
            .expect("pool");
        let held = short.get().expect("the one connection");
        let host = SqliteWorkflowHost::new(short.clone());
        let lines = vec![r#"{"type":"tool_execution_end","call_id":"c1","ok":true}"#.to_owned()];
        assert!(audit_print_run(&host, &lines, "Completed").is_err());
        drop(held);
        audit_print_run(&host, &lines, "Completed").expect("with a connection, the rows land");
    }
}
