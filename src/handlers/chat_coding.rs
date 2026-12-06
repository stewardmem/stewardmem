//! `POST /chat/coding/runs` — one governed coding run, streamed on the
//! chat spine's framing with its OWN event vocabulary (the coding path in
//! one conversation, stage C2). The two vocabularies never blend: a
//! memory turn is `final` + `support`, a coding run is
//! `run_started` → (`delta` | `tool_call` | `tool_effect` | `diff`)* →
//! `run_ended`, or `error`.
//!
//! ```text
//! event: run_started   data: {session, project}
//! event: delta         data: {text}
//! event: tool_call     data: {call_id, name}
//! event: tool_effect   data: {call_id, ok, preview, truncated}
//! event: diff          data: {paths, diff_digest}
//! event: run_ended     data: {stop_reason, tool_effects, input_tokens, output_tokens}
//! event: error         data: {code, message?}   (terminal)
//! ```
//!
//! THE LAWS THIS ROUTE KEEPS (note 02 §2, §4):
//! - Authz is WRITE: the run changes files, so a read-only principal is
//!   refused by the gate (403), never by the stream.
//! - The project is one the operator registered; an unregistered name is
//!   refused by name (400), and with none registered every request is.
//! - The run works in a DETACHED WORKTREE of the project's HEAD, never in
//!   the checkout the user sees. Nothing reaches the user's files without
//!   approval (stage C3's proposal); this route cannot apply anything.
//! - The model's envelope is read + write in the worktree, no exec, no
//!   network; 30 turns; one hour. The kernel, not the model, runs nothing
//!   else.
//! - Every tool effect audits through the workflow host inside the
//!   executor (the standing law); the route adds one audit row for the
//!   run itself.
//! - A disconnect cancels the run: the receiver drops, the executor's
//!   sender observes it and the loop's cancel flag trips.

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use tokio_stream::Stream;
use tokio_stream::wrappers::ReceiverStream;

use crate::AppState;
use crate::agentloop::executor::Executor as _;
use crate::handlers::HandlerError;
use crate::handlers::auth::OptPrincipal;
use brain_engine_sdk::host::WorkflowHost as _;

/// The turn budget and the wall cap the coding body runs under in the
/// product (the bench's own 30 turns and 3,600 s, measured in plan 13's
/// pilots). The body's loop enforces both; the wall cap ends a run
/// `wall_cap`.
pub const CODING_MAX_TURNS: u32 = 30;
pub const CODING_MAX_WALL_SECS: u64 = 3600;

/// The envelope: read + write in the worktree, no exec, no network.
pub fn coding_envelope() -> brain_engine_sdk::executor::CapabilityEnvelope {
    brain_engine_sdk::executor::CapabilityEnvelope {
        read_files: true,
        write_files: true,
        exec: false,
        network: false,
        max_turns: CODING_MAX_TURNS,
        max_input_tokens: 0,
        max_output_tokens: 8192,
        max_wall: std::time::Duration::from_secs(CODING_MAX_WALL_SECS),
    }
}

#[derive(Debug, Deserialize)]
pub struct CodingRunRequest {
    /// The conversation this run belongs to (the chat's own session key).
    #[serde(default)]
    pub session: Option<String>,
    /// The registered project's name.
    pub project: String,
    /// What to do, in the user's words.
    pub objective: String,
}

pub async fn coding_run(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    req: Result<Json<CodingRunRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(req)) = req else {
        return HandlerError::bad_request(
            "coding_request_invalid",
            "the body must name a project and an objective",
        )
        .into_response();
    };
    // THE GATE, first: a coding run is a write.
    if let Err(e) =
        crate::handlers::authorize(&principal.0, crate::auth::Action::Write, "", "global")
    {
        return e.into_response();
    }
    let objective = req.objective.trim();
    if objective.is_empty() || objective.len() > 4_000 {
        return HandlerError::bad_request(
            "coding_objective_invalid",
            "the objective is empty or over 4,000 bytes",
        )
        .into_response();
    }
    let session = req
        .session
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_owned();

    // The project, among the registered ones.
    let projects = crate::config::coding_projects();
    let project = match crate::service::chat_coding::resolve_project(&req.project, &projects) {
        Ok(p) => p.clone(),
        Err(e) => {
            return HandlerError::bad_request(e.code(), e.message()).into_response();
        }
    };

    // The engine, configured by the operator.
    let Some(engine) = crate::config::coding_engine() else {
        return HandlerError::coding_engine_unconfigured(
            "no coding engine is configured; set BRAIN_CODER_WIRE, BRAIN_CODER_BASE_URL and BRAIN_CODER_MODEL",
        )
        .into_response();
    };

    // The worktree: the run's workspace, never the user's checkout.
    let run_key = format!(
        "{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    );
    let parent = std::env::temp_dir();
    let worktree = match crate::service::chat_coding::create_worktree(
        std::path::Path::new(&project.root),
        &parent,
        &run_key,
    ) {
        Ok(dir) => dir,
        Err(message) => {
            return HandlerError::bad_request("coding_workspace_refused", message).into_response();
        }
    };

    // The provider and the executor: the same live wire the CLI's
    // `coder --print --live` drives.
    let wire = crate::coder_cli::LiveWire {
        wire: engine.wire,
        base_url: engine.base_url,
        model: engine.model.clone(),
        api_key_file: engine.api_key_file,
    };
    let provider =
        match crate::coder_cli::live_wire_provider(&wire, tokio::runtime::Handle::current()) {
            Ok(p) => Arc::new(p),
            Err(message) => {
                let _ = crate::service::chat_coding::remove_worktree(
                    std::path::Path::new(&project.root),
                    &worktree,
                );
                return HandlerError::coding_engine_refused(message).into_response();
            }
        };
    let host = Arc::new(crate::workflow::host::SqliteWorkflowHost::new(
        state.pool.clone(),
    ));
    // The coding harness posture: the body carries the coding system prompt,
    // the objective and the engine's model id (the bare seam would never
    // tell the model what to do).
    let executor = crate::agentloop::executor_impl::CoderExecutor::new(provider, host)
        .with_coding_harness(engine.model.clone());

    let task = brain_engine_sdk::executor::ExecutorTask {
        run_id: run_key.parse::<i64>().unwrap_or(0),
        session_id: session.clone(),
        objective: objective.to_owned(),
        // No memory rides the coding run at this stage: the envelope is
        // the project. A packed, fenced bundle is a later stage's act.
        context_bundle: String::new(),
        envelope: coding_envelope(),
        evidence_root: worktree.to_string_lossy().into_owned(),
        workdir: worktree.to_string_lossy().into_owned(),
    };

    let cancel = tokio_util::sync::CancellationToken::new();
    let mut rx = match executor.run(task, cancel) {
        Ok(rx) => rx,
        Err(e) => {
            let _ = crate::service::chat_coding::remove_worktree(
                std::path::Path::new(&project.root),
                &worktree,
            );
            return HandlerError::bad_request("coding_run_refused", e.to_string()).into_response();
        }
    };

    // One audit row for the run itself; the executor audits each tool
    // effect through the same host.
    let audit_host = crate::workflow::host::SqliteWorkflowHost::new(state.pool.clone());
    let audit_pool = state.pool.clone();
    let audit_project = project.name.clone();
    tokio::task::spawn_blocking(move || {
        let host = audit_host;
        let _ = host.audit(
            brain_engine_sdk::host::AuditKind::Workflow,
            "chat_coding_run",
            &format!("chat-coding-{audit_project}"),
            brain_engine_sdk::host::AuditStatus::Ok,
            "a coding run started in a detached worktree",
        );
        drop(audit_pool);
    });

    let (tx, tx_rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);
    let stream_project = project.name.clone();
    let stream_session = session.clone();
    tokio::spawn(async move {
        let send = |event: Event| async { tx.send(Ok(event)).await.is_ok() };
        if !send(
            Event::default()
                .event("run_started")
                .json_data(json!({"session": stream_session, "project": stream_project}))
                .unwrap_or_default(),
        )
        .await
        {
            return;
        }
        let mut tool_effects = 0u64;
        let mut input_tokens = 0u64;
        let mut output_tokens = 0u64;
        let mut stop_reason = "ended".to_owned();
        while let Some(item) = rx.recv().await {
            let event = match item {
                Ok(e) => e,
                Err(e) => {
                    let _ = send(
                        Event::default()
                            .event("error")
                            .json_data(
                                json!({"code": "coding_run_failed", "message": e.to_string()}),
                            )
                            .unwrap_or_default(),
                    )
                    .await;
                    return;
                }
            };
            use brain_engine_sdk::executor::ExecutorEvent;
            let sse = match event {
                ExecutorEvent::TextDelta { text } => Event::default()
                    .event("delta")
                    .json_data(json!({ "text": text }))
                    .unwrap_or_default(),
                ExecutorEvent::ToolCall { call_id, name, .. } => Event::default()
                    .event("tool_call")
                    .json_data(json!({ "call_id": call_id, "name": name }))
                    .unwrap_or_default(),
                ExecutorEvent::ToolResult {
                    call_id,
                    ok,
                    preview,
                    truncated,
                } => {
                    tool_effects += 1;
                    Event::default()
                        .event("tool_effect")
                        .json_data(json!({ "call_id": call_id, "ok": ok, "preview": preview, "truncated": truncated }))
                        .unwrap_or_default()
                }
                ExecutorEvent::DiffProduced { paths, diff_digest } => Event::default()
                    .event("diff")
                    .json_data(json!({ "paths": paths, "diff_digest": diff_digest }))
                    .unwrap_or_default(),
                ExecutorEvent::Usage {
                    input_tokens: i,
                    output_tokens: o,
                } => {
                    input_tokens += i;
                    output_tokens += o;
                    continue;
                }
                ExecutorEvent::Phase { name } => {
                    if let Some(rest) = name.strip_prefix("tool:") {
                        // `tool:<name>:<call_id>`: the seam's announcement
                        // that a tool is about to run — the receipt of
                        // what the run is doing to the worktree.
                        if let Some((tool, call_id)) = rest.rsplit_once(':') {
                            let sse = Event::default()
                                .event("tool_call")
                                .json_data(json!({ "call_id": call_id, "name": tool }))
                                .unwrap_or_default();
                            if !send(sse).await {
                                return;
                            }
                        }
                    } else if let Some(reason) = name.strip_prefix("run_end:") {
                        stop_reason = reason.to_owned();
                    }
                    continue;
                }
                _ => continue,
            };
            if !send(sse).await {
                return;
            }
        }
        let _ = send(
            Event::default()
                .event("run_ended")
                .json_data(json!({
                    "stop_reason": stop_reason,
                    "tool_effects": tool_effects,
                    "input_tokens": input_tokens,
                    "output_tokens": output_tokens,
                }))
                .unwrap_or_default(),
        )
        .await;
    });

    let stream: Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>> =
        Box::pin(ReceiverStream::new(tx_rx));
    Sse::new(stream)
        .keep_alive(axum::response::sse::KeepAlive::default())
        .into_response()
}
