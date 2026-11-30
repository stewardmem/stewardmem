//! The coder CLI's governed entry (RP6) — the thin PUB surface the
//! `brain coder run` row calls: everything below this module is
//! pub(crate) (the seam, the executor, the WorkflowHost), and nothing
//! crosses the boundary but the report. Wiring-only, per the code-index
//! CLI precedent: parse → ports → crate → print.
//!
//! The scripted provider is RP6's ONLY provider (the governed gate runs
//! deterministic; zero egress) — the live provider_http fill is RP7's
//! named act. The store is REQUIRED: the run's lifecycle and tool
//! effects audit through the WorkflowHost (the gate's audit law); the
//! crate never opens the served store — the CLI opens what `--db` names
//! (RP-5).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use brain_engine_sdk::executor::ExecutorEvent;

use crate::agentloop::coder_provider::CoderHttpStream;
use crate::agentloop::executor::Executor as _;
use crate::agentloop::executor_impl::{CoderExecutor, CoderStreamHost};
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

/// The executor's audit events ride the stream as `audit:` phases; the
/// run's terminal line as `run_end:`. The PathBuf import anchors the
/// workdir types this module names.
#[allow(dead_code)]
fn type_anchor(p: PathBuf) -> PathBuf {
    p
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
    live: bool,
) -> Result<i32, String> {
    let host = Arc::new(SqliteWorkflowHost::new(open_pool(db)?));
    let provider: CoderStreamHost = if live {
        Arc::new(live_provider()?)
    } else {
        Arc::new(scripted_demo_provider())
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

    let mut registry = brain_coder_core::tools::ToolRegistry::tier1();
    // The mediated exec def rides when (and only when) the operator
    // granted exec — its first line refuses otherwise, but a surface the
    // envelope denies is noise the model need not see.
    if envelope.exec {
        registry.push_def(crate::agentloop::exec::mediated_exec_tool(
            Arc::clone(&host),
            "coder_print",
        ));
    }

    let mut context = brain_coder_core::context::AppendOnlyContext::new();
    context.append(brain_coder_core::protocol::Message {
        role: brain_coder_core::protocol::Role::User,
        content: vec![brain_coder_core::protocol::ContentBlock::Text {
            text: objective.to_string(),
        }],
    });
    let config = brain_coder_core::loop_::run_loop::LoopConfig {
        max_turns: max_turns as usize,
        compaction: Some(brain_coder_core::loop_::compact::CompactionArms::default()),
        ..Default::default()
    };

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
    // The audit rows ride the same law as the executor's: one per tool
    // effect. The JSON stream's tool_execution_end events are the facts.
    let mut tool_effects = 0u64;
    for line in &out.json_lines {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(line)
            && v.get("type").and_then(|t| t.as_str()) == Some("tool_execution_end")
        {
            tool_effects += 1;
            let _ = host.audit(
                brain_engine_sdk::host::AuditKind::Workflow,
                "coder_print",
                v.get("call_id").and_then(|c| c.as_str()).unwrap_or("?"),
                if v.get("ok").and_then(|o| o.as_bool()).unwrap_or(false) {
                    brain_engine_sdk::host::AuditStatus::Ok
                } else {
                    brain_engine_sdk::host::AuditStatus::Denied
                },
                "coder print tool effect",
            );
        }
    }
    let _ = host.audit(
        brain_engine_sdk::host::AuditKind::Workflow,
        "coder_print",
        &format!("coder-print-{}", std::process::id()),
        brain_engine_sdk::host::AuditStatus::Ok,
        &format!(
            "coder print ended: {stop:?}, {tool_effects} tool effect(s)",
            stop = out.stop_reason
        ),
    );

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

/// The live provider fill (RP7's named act): the GDL profile from env,
/// the secret from its root-confined file, `provider_http`'s screened
/// client — the ONE HTTP stack. Zero egress configuration lives here.
fn live_provider() -> Result<CoderHttpStream, String> {
    let profile = crate::config::GdlProviderProfile::from_env()
        .map_err(|_| "live provider env invalid".to_string())?
        .ok_or_else(|| {
            "live provider needs BRAIN_GDL_PROVIDER_BASE_URL/_MODEL/_SECRET_FILE set".to_string()
        })?;
    crate::agentloop::provider_http::HttpProvider::validate_endpoint(&profile.base_url)
        .map_err(|_| "live provider endpoint refused".to_string())?;
    let secret =
        crate::secret_file::read_provider_secret(&profile.secret_root, &profile.secret_file)
            .map_err(|_| "live provider secret invalid".to_string())?;
    let cfg = crate::agentloop::provider_http::HttpProviderConfig {
        base_url: profile.base_url,
        model: profile.model,
        auth_header: format!("Bearer {secret}"),
        connect_timeout: std::time::Duration::from_secs(5),
        first_byte_timeout: std::time::Duration::from_secs(30),
        total_timeout: std::time::Duration::from_secs(120),
        max_response_bytes: crate::agentloop::provider_http::DEFAULT_MAX_RESPONSE_BYTES,
    };
    let http: Arc<dyn crate::agentloop::provider::LlmProvider> =
        crate::agentloop::provider_http::HttpProvider::new(cfg)
            .map_err(|_| "live provider construction refused".to_string())?;
    Ok(crate::agentloop::coder_provider::CoderHttpStream::new(
        http,
        Vec::new(),
    ))
}
