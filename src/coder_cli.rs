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

use crate::agentloop::executor::Executor as _;
use crate::agentloop::executor_impl::CoderExecutor;
use crate::workflow::host::SqliteWorkflowHost;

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

fn open_pool(path: &Path) -> Result<crate::Pool, String> {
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
