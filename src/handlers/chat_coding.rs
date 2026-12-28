//! `POST /chat/coding/runs` — one governed coding run, streamed on the
//! chat spine's framing with its OWN event vocabulary (the coding path in
//! one conversation, stage C2). The two vocabularies never blend: a
//! memory turn is `final` + `support`, a coding run is
//! `run_started` → (`delta` | `tool_call` | `tool_effect` | `diff`)* →
//! `proposal_ready`? → `run_ended`, or `error`.
//!
//! ```text
//! event: run_started   data: {session, project}
//! event: delta         data: {text}
//! event: tool_call     data: {call_id, name, arguments, arguments_truncated}
//! event: tool_effect   data: {call_id, ok, preview, truncated}
//! event: diff          data: {paths, diff_digest}
//! event: proposal_ready data: {proposal_id, digest, project, files, diff, diff_truncated, diff_digest}
//! event: run_ended     data: {stop_reason, tool_effects, input_tokens, output_tokens, proposal_id}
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
//!   approval: a run that ends with changes files them as a pending
//!   `coding_change_set` proposal, and only `/proposals/{id}/approve`
//!   applies it. This route cannot apply anything.
//! - The model's envelope is read + write in the worktree, no network;
//!   30 turns; one hour. Exec is off unless the operator sets
//!   `BRAIN_CODING_EXEC=1`; then allowlisted commands
//!   (`BRAIN_ENGINE_EXEC_ALLOWLIST`) run through the mediated path in the
//!   worktree, under the sandbox the operator selected.
//! - Every tool effect audits through the workflow host inside the
//!   executor (the standing law); the route adds one audit row for the
//!   run itself.
//! - A disconnect cancels the run: the route cancels the run's token and
//!   waits for the body to end before it removes the copy, so nothing is
//!   removed under a body that may still write.

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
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
use crate::handlers::jobs::KernelJob;
use crate::service::chat_route::ChatRoute;
use crate::service::front_door::{self, Evidence, FrontDoor};
use crate::service::grants::{GrantError, GrantKind, touch_root};
use crate::service::jobs::{JobKind, JobSource, JobState};
use brain_engine_sdk::host::WorkflowHost as _;

/// The turn budget and the wall cap the coding body runs under in the
/// product (the bench's own 30 turns and 3,600 s, measured in plan 13's
/// pilots). The body's loop enforces both; the wall cap ends a run
/// `wall_cap`.
pub const CODING_MAX_TURNS: u32 = 30;

/// The most characters of a tool call's arguments the `tool_call` event
/// shows; longer arguments are cut and `arguments_truncated` is set.
pub const TOOL_CALL_ARGUMENTS_CAP: usize = 2_000;

/// Whether a finished run may file its change set: only a run whose
/// executor sent its end record. A channel that closed without one is an
/// executor that died mid-run, and its copy may hold a half-made change.
fn may_file_change_set(run_end: Option<&str>) -> bool {
    run_end.is_some()
}

async fn stop_run<T>(
    cancel: &tokio_util::sync::CancellationToken,
    mut rx: tokio::sync::mpsc::Receiver<T>,
) {
    cancel.cancel();
    while rx.recv().await.is_some() {}
}

pub const CODING_MAX_WALL_SECS: u64 = 3600;
pub const CODING_MAX_OUTPUT_TOKENS: u64 = 8192;

/// The envelope: read + write in the worktree, no network. Exec only when
/// the operator opted in (`BRAIN_CODING_EXEC=1`); the mediated tool then
/// runs allowlisted commands in the worktree, never in the user's checkout.
pub fn coding_envelope() -> brain_engine_sdk::executor::CapabilityEnvelope {
    brain_engine_sdk::executor::CapabilityEnvelope {
        read_files: true,
        write_files: true,
        exec: crate::config::coding_exec_enabled(),
        network: false,
        max_turns: CODING_MAX_TURNS,
        max_input_tokens: 0,
        max_output_tokens: CODING_MAX_OUTPUT_TOKENS,
        max_wall: std::time::Duration::from_secs(CODING_MAX_WALL_SECS),
    }
}

/// THE FRONT DOOR on the memory route (`POST /chat/turns`): where the message
/// goes, decided and on record before any model runs. The first cut reads the
/// registered projects; while there are none, it leaves every message to
/// memory. What cannot be read is treated as not declared, so a turn falls
/// back to memory. A decision that cannot be recorded ends the turn.
pub(crate) async fn front_door(
    state: &Arc<AppState>,
    principal: &OptPrincipal,
    session: &str,
    message: &str,
    from_memory: bool,
    reply_tokens: i64,
) -> Result<FrontDoor, HandlerError> {
    let pool = state.pool.clone();
    let scope = crate::handlers::own_chats(principal, &pool);
    let actor = crate::handlers::owner_stamp(principal);
    let (session, message) = (session.to_owned(), message.to_owned());
    super::jobs::blocking(move || {
        let conn = pool.get().map_err(|e| {
            crate::concurrency::note_pool_timeout();
            unrecorded(&e)
        })?;
        let projects = declared_or_none(crate::service::grants::registered_projects(&conn));
        let first_cut = if from_memory || projects.is_empty() {
            ChatRoute::Recall
        } else {
            let prior = crate::service::chat_coding::prior_coding_project(&conn, &scope, &session);
            crate::service::chat_route::classify(&message, prior.as_deref(), &projects)
        };
        let examples = declared_or_none(front_door::declared_examples(&conn));
        let edition = crate::config::edition();
        let evidence = Evidence {
            first_cut,
            from_memory,
            reply_tokens,
        };
        let door = front_door::choose_path(&message, evidence, &examples, edition);
        front_door::record_route(&conn, &actor, &message, &door, edition)
            .map_err(|e| unrecorded(&e))?;
        Ok(door)
    })
    .await
}

fn unrecorded(why: &dyn std::fmt::Display) -> HandlerError {
    tracing::error!(
        error = %crate::server::router::memory::LogValue::new(&why.to_string()),
        "the chat route's audit row was not written"
    );
    HandlerError::internal_with(
        "chat_route_unrecorded",
        "where this message goes could not be recorded, so no model was asked; try again",
        StatusCode::SERVICE_UNAVAILABLE,
    )
}

fn declared_or_none<T, E: std::fmt::Display>(read: Result<Vec<T>, E>) -> Vec<T> {
    read.unwrap_or_else(|e| {
        tracing::warn!(
            error = %crate::server::router::memory::LogValue::new(&e.to_string()),
            "the chat route reads as if nothing were declared"
        );
        Vec::new()
    })
}

/// The answer to a message that does not go to memory: ONE SSE event,
/// `route`, and the end. The coding outcome names the project and the
/// objective the shell starts the run with; a tie asks; an unregistered path
/// is named back; an interview is named and not opened. The memory route
/// never starts anything itself, so its Read gate is never the gate on a
/// write. `None` for a memory turn.
pub(crate) fn route_outcome(
    door: &FrontDoor,
    principal: &OptPrincipal,
    message: &str,
) -> Option<Response> {
    let clean = |s: &str| crate::gate::sanitize_read(s, false, &principal.0);
    let text = crate::service::chat_coding::route_message(&door.path)?;
    let mut payload = json!({
        "path": door.path.name(),
        "worktype": door.worktype.as_deref().map(clean),
        "tier_ceiling": door.tier_ceiling,
        "budget": door.budget,
        "message": clean(&text),
    });
    match &door.path {
        ChatRoute::Recall => return None,
        ChatRoute::Coding { project } => {
            payload["project"] = json!(clean(&project.name));
            payload["objective"] = json!(clean(message));
        }
        ChatRoute::Ask { candidates } => {
            let names: Vec<String> = candidates.iter().map(|p| clean(&p.name)).collect();
            payload["candidates"] = json!(names);
            payload["objective"] = json!(clean(message));
        }
        ChatRoute::Unregistered { named } => payload["named"] = json!(clean(named)),
        ChatRoute::Interview => payload["objective"] = json!(clean(message)),
    }
    let event = Event::default()
        .event("route")
        .json_data(payload)
        .unwrap_or_default();
    let stream: Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>> =
        Box::pin(tokio_stream::iter(vec![Ok(event)]));
    Some(Sse::new(crate::server::shutdown::until_shutdown(stream)).into_response())
}

/// A refused run's worktree, removed off the async workers (git is a
/// blocking child). A removal that fails is named in the log and left for
/// `git worktree prune`; it never changes the refusal.
async fn discard_worktree(root: &str, worktree: &std::path::Path) {
    let root = std::path::PathBuf::from(root);
    let worktree = worktree.to_path_buf();
    let removed = tokio::task::spawn_blocking(move || {
        crate::service::chat_coding::remove_worktree(&root, &worktree)
    })
    .await;
    match removed {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!(
            error = %crate::server::router::memory::LogValue::new(&e),
            "a refused coding run's worktree was not removed"
        ),
        Err(e) => tracing::warn!(error = %e, "the worktree removal task failed"),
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
    // The session label takes the memory route's bound (one token, within
    // the byte ceiling), refused by name before anything is cut.
    let session = match crate::handlers::chat::bounded_session_label(req.session.as_deref()) {
        Ok(session) => session,
        Err(message) => {
            return HandlerError::bad_request("coding_session_invalid", message).into_response();
        }
    };

    // The project, among the registered ones.
    let listing = state.clone();
    let listed = super::jobs::blocking(move || {
        let conn = listing.pool.get().map_err(HandlerError::db_down)?;
        Ok(crate::service::grants::registered_projects(&conn).map_err(GrantError::from)?)
    });
    let projects = match listed.await {
        Ok(projects) => projects,
        Err(e) => return e.into_response(),
    };
    let project = match crate::service::chat_coding::resolve_project(&req.project, &projects) {
        Ok(p) => p.clone(),
        Err(e) => {
            return HandlerError::bad_request(e.code(), e.message()).into_response();
        }
    };

    // One run per project, a small cap in all: a named refusal before any
    // worktree is cut. The slot rides the run's stream task and frees when
    // the run ends, fails or is cancelled.
    let slot = match crate::service::chat_coding::acquire_run_slot(&project.name) {
        Ok(slot) => slot,
        Err(refusal) => {
            let status = match refusal {
                crate::service::chat_coding::SlotRefusal::ProjectBusy => {
                    axum::http::StatusCode::CONFLICT
                }
                crate::service::chat_coding::SlotRefusal::AtCapacity => {
                    axum::http::StatusCode::TOO_MANY_REQUESTS
                }
            };
            return HandlerError::internal_with(refusal.code(), refusal.message(), status)
                .into_response();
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
    let run_id = crate::service::chat_coding::next_run_key();
    let run_key = run_id.to_string();
    let parent = std::env::temp_dir();
    let cut_root = std::path::PathBuf::from(&project.root);
    let cut = tokio::task::spawn_blocking(move || {
        crate::service::chat_coding::create_worktree(&cut_root, &parent, &run_key)
    })
    .await;
    let worktree = match cut {
        Ok(Ok(dir)) => dir,
        Ok(Err(message)) => {
            return HandlerError::bad_request("coding_workspace_refused", message).into_response();
        }
        Err(e) => {
            return HandlerError::internal(format!("the worktree task failed: {e}"))
                .into_response();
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
    // DNS resolution and the key-file read block: off the async workers.
    let handle = tokio::runtime::Handle::current();
    let cancel = tokio_util::sync::CancellationToken::new();
    let built =
        tokio::task::spawn_blocking(move || crate::coder_cli::live_wire_provider(&wire, handle))
            .await
            .unwrap_or_else(|e| Err(format!("the provider task failed: {e}")));
    let provider = match built {
        Ok((p, warning)) => {
            if let Some(warning) = warning {
                tracing::warn!(
                    warning = %crate::server::router::memory::LogValue::new(&warning),
                    "the coding engine runs on the local profile"
                );
            }
            Arc::new(p.until(cancel.clone()))
        }
        Err(message) => {
            discard_worktree(&project.root, &worktree).await;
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
        run_id,
        session_id: session.clone(),
        objective: objective.to_owned(),
        // No memory rides the coding run at this stage: the envelope is
        // the project. A packed, fenced bundle is a later stage's act.
        context_bundle: String::new(),
        envelope: coding_envelope(),
        evidence_root: worktree.to_string_lossy().into_owned(),
        workdir: worktree.to_string_lossy().into_owned(),
    };

    // One audit row for the run itself, written BEFORE the run starts; the
    // executor audits each tool effect through the same host. A run whose
    // own audit row cannot land does not start (error paths deny loudly).
    let audit_host = crate::workflow::host::SqliteWorkflowHost::new(state.pool.clone());
    let audit_project = project.name.clone();
    let audited = tokio::task::spawn_blocking(move || {
        audit_host.audit(
            brain_engine_sdk::host::AuditKind::Workflow,
            "chat_coding_run",
            &format!("chat-coding-{audit_project}"),
            brain_engine_sdk::host::AuditStatus::Ok,
            "a coding run started in a detached worktree",
        )
    })
    .await;
    if !matches!(audited, Ok(Ok(()))) {
        discard_worktree(&project.root, &worktree).await;
        return HandlerError::internal("the coding run's audit row could not be written")
            .into_response();
    }

    let run_cancel = cancel.clone();
    let mut rx = match executor.run(task, cancel) {
        Ok(rx) => rx,
        Err(e) => {
            discard_worktree(&project.root, &worktree).await;
            return HandlerError::bad_request("coding_run_refused", e.to_string()).into_response();
        }
    };
    let job_changes = state.job_events.subscribe();
    let job = match KernelJob::open(
        &state,
        JobKind::Coding,
        JobSource::Api,
        crate::handlers::owner_stamp(&principal),
    )
    .await
    {
        Ok(job) => job,
        Err(e) => {
            stop_run(&run_cancel, rx).await;
            discard_worktree(&project.root, &worktree).await;
            return e.into_response();
        }
    };
    job.cancels(run_cancel.clone(), job_changes);
    let (stamping, stamped_root) = (state.clone(), project.root.clone());
    let actor = crate::handlers::owner_stamp(&principal);
    let stamped = super::jobs::blocking(move || {
        let conn = stamping.pool.get().map_err(HandlerError::db_down)?;
        let now = super::jobs::now().as_second();
        Ok(touch_root(
            &conn,
            &stamped_root,
            GrantKind::Coding,
            &actor,
            now,
        )?)
    });
    if let Err(e) = stamped.await {
        stop_run(&run_cancel, rx).await;
        discard_worktree(&project.root, &worktree).await;
        job.close(JobState::Failed, "the folder grant was not stamped", 0)
            .await;
        return e.into_response();
    }

    let (tx, tx_rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);
    let stream_project = project.name.clone();
    let stream_session = session.clone();
    let persist_pool = state.pool.clone();
    let persist_owner = crate::handlers::gate::content_owner_stamp(&principal.0)
        .unwrap_or_else(|| crate::handlers::gate::LOOPBACK_OPERATOR_OWNER.to_owned());
    let persist_objective = objective.to_owned();
    let run_root = project.root.clone();
    let run_worktree = worktree.clone();
    let reader = principal.0.clone();
    tokio::spawn(async move {
        let _slot = slot;
        let send = |event: Event| async { tx.send(Ok(event)).await.is_ok() };
        let clean = |s: &str| crate::gate::sanitize_read(s, false, &reader);
        let mut tool_effects = 0u64;
        let discard = || discard_worktree(&run_root, &run_worktree);
        let fail = async |code: &str, message: &str, effects: u64| {
            let code = if run_cancel.is_cancelled() {
                "coding_run_cancelled"
            } else {
                code
            };
            discard().await;
            job.close(JobState::Failed, message, effects as i64).await;
            let _ = send(
                Event::default()
                    .event("error")
                    .json_data(json!({ "code": code, "message": clean(message) }))
                    .unwrap_or_default(),
            )
            .await;
        };
        // A disconnect cancels the run and WAITS for the body to end (the
        // executor closes its channel last), so the copy is never removed
        // under a body that may still write, and the slot frees only then.
        let abandon = async |rx, effects: u64| {
            stop_run(&run_cancel, rx).await;
            discard().await;
            job.close(JobState::Cancelled, "", effects as i64).await;
        };
        job.note("working", 0).await;
        if !send(
            Event::default()
                .event("run_started")
                .json_data(
                    json!({"session": clean(&stream_session), "project": clean(&stream_project)}),
                )
                .unwrap_or_default(),
        )
        .await
        {
            abandon(rx, tool_effects).await;
            return;
        }
        let mut input_tokens = 0u64;
        let mut output_tokens = 0u64;
        let mut run_end: Option<String> = None;
        loop {
            let next = tokio::select! {
                biased;
                item = rx.recv() => Some(item),
                () = tx.closed() => None,
            };
            let Some(item) = next else {
                abandon(rx, tool_effects).await;
                return;
            };
            let Some(item) = item else { break };
            let event = match item {
                Ok(e) => e,
                Err(e) => {
                    // A failed run files nothing: its copy is removed.
                    fail("coding_run_failed", &e.to_string(), tool_effects).await;
                    return;
                }
            };
            use brain_engine_sdk::executor::ExecutorEvent;
            let sse = match event {
                ExecutorEvent::TextDelta { text } => Event::default()
                    .event("delta")
                    .json_data(json!({ "text": clean(&text) }))
                    .unwrap_or_default(),
                ExecutorEvent::ToolCall {
                    call_id,
                    name,
                    arguments_json,
                } => {
                    // The model wrote these arguments: cut to the cap on a
                    // char boundary, then through `sanitize_read`.
                    let truncated = arguments_json.chars().count() > TOOL_CALL_ARGUMENTS_CAP;
                    let shown: String = arguments_json
                        .chars()
                        .take(TOOL_CALL_ARGUMENTS_CAP)
                        .collect();
                    let mut shown = clean(&shown);
                    if shown.chars().count() > TOOL_CALL_ARGUMENTS_CAP {
                        shown = shown.chars().take(TOOL_CALL_ARGUMENTS_CAP).collect();
                    }
                    Event::default()
                        .event("tool_call")
                        .json_data(json!({
                            "call_id": clean(&call_id),
                            "name": clean(&name),
                            "arguments": shown,
                            "arguments_truncated": truncated,
                        }))
                        .unwrap_or_default()
                }
                ExecutorEvent::ToolResult {
                    call_id,
                    ok,
                    preview,
                    truncated,
                } => {
                    tool_effects += 1;
                    job.note("working", tool_effects as i64).await;
                    Event::default()
                        .event("tool_effect")
                        .json_data(json!({ "call_id": clean(&call_id), "ok": ok, "preview": clean(&preview), "truncated": truncated }))
                        .unwrap_or_default()
                }
                ExecutorEvent::DiffProduced { paths, diff_digest } => Event::default()
                    .event("diff")
                    .json_data(json!({ "paths": paths.iter().map(|p| clean(p)).collect::<Vec<_>>(), "diff_digest": diff_digest }))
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
                    if let Some(reason) = name.strip_prefix("run_end:") {
                        run_end = Some(reason.to_owned());
                    }
                    continue;
                }
                _ => continue,
            };
            if !send(sse).await {
                // A disconnect cancels the run, and a cancelled run files
                // nothing: its copy is removed once the body has ended.
                abandon(rx, tool_effects).await;
                return;
            }
        }

        if run_cancel.is_cancelled() {
            let why = "the run was cancelled; nothing was filed";
            fail("coding_run_cancelled", why, tool_effects).await;
            return;
        }
        if !may_file_change_set(run_end.as_deref()) {
            let why = "the run ended without its end record; nothing was filed";
            fail("coding_run_failed", why, tool_effects).await;
            return;
        }
        let stop_reason = run_end.unwrap_or_default();

        // THE APPROVAL BEFORE THE FIRST WRITE: the run has ended, and its
        // change set is read from the worktree and filed as a pending
        // proposal. Nothing reaches the user's files until a person
        // approves it; the model never sees that decision. An empty change
        // set files nothing and removes the copy.
        let filing_pool = persist_pool.clone();
        let filing_owner = persist_owner.clone();
        let filing_session = stream_session.clone();
        let filing_project = stream_project.clone();
        let filing_worktree = run_worktree.clone();
        let filing_root = std::path::PathBuf::from(&run_root);
        // A run that stopped before completing files its change set marked
        // unfinished (hardening B5): the copy may hold a half-made change.
        let filing_stopped = (stop_reason != "Completed").then(|| stop_reason.clone());
        let filing_job = job.clone();
        let filed = tokio::task::spawn_blocking(move || -> Result<Option<(i64, String, crate::service::coding_change_set::ChangeSetBody)>, String> {
            use crate::service::coding_change_set as cs;
            let set = cs::change_set(&filing_root, &filing_worktree)?;
            if set.files.is_empty() {
                return Ok(None);
            }
            let body = cs::proposal_body(
                &filing_project,
                &filing_worktree,
                &set,
                crate::handlers::MAX_PROPOSAL_CONTENT,
                filing_stopped.as_deref(),
                Some(&filing_job.id),
            )?;
            let parsed: cs::ChangeSetBody =
                serde_json::from_str(&body).map_err(|e| e.to_string())?;
            let mut conn = filing_pool.get().map_err(|e| e.to_string())?;
            filing_job
                .report(&conn, "review", tool_effects as i64, 0)
                .and_then(|()| filing_job.await_approval(&conn))
                .map_err(|e| e.to_string())?;
            let (id, digest) = cs::file_change_set(
                &mut conn,
                &filing_owner,
                &filing_session,
                &filing_project,
                &body,
                set.files.len(),
                jiff::Timestamp::now().as_second(),
            )?;
            Ok(Some((id, digest, parsed)))
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
        let proposal = match filed {
            Ok(Some(filed)) => Some(filed),
            Ok(None) => {
                discard().await;
                let (ended, why) = match stop_reason.as_str() {
                    "Completed" => (JobState::Completed, ""),
                    stopped => (JobState::Failed, stopped),
                };
                job.close(ended, why, tool_effects as i64).await;
                None
            }
            Err(e) => {
                fail("coding_change_set_refused", &e, tool_effects).await;
                return;
            }
        };
        let proposal_id = proposal.as_ref().map(|(id, _, _)| *id);
        if let Some((id, digest, body)) = &proposal
            && !send(
                Event::default()
                    .event("proposal_ready")
                    .json_data(json!({
                        "proposal_id": id,
                        "digest": digest,
                        "project": clean(&body.project),
                        "files": body.files.iter().map(|f| json!({"path": clean(&f.path), "status": f.status})).collect::<Vec<_>>(),
                        "diff": clean(&body.diff),
                        "diff_truncated": body.diff_truncated,
                        "diff_digest": body.diff_digest,
                    }))
                    .unwrap_or_default(),
            )
            .await
        {
            // The proposal stands on the review surface; only the stream
            // is gone.
            return;
        }

        // THE RUN IS A TURN OF THE CONVERSATION: the objective and the
        // kernel's one-line summary persist as a turn pair under the
        // session, tier `coding`, so the next message's classifier knows
        // the conversation is on the coding path (the follow-up law) and
        // the transcript keeps the run. The same service transaction, and
        // its audit row, as every memory turn.
        let summary = match &proposal {
            Some((_, _, body)) => format!(
                "The coding run on {stream_project} changed {} file(s) in a copy of the project. Nothing in your files changes until you approve.",
                body.files.len()
            ),
            None => format!(
                "The coding run on {stream_project} ended ({stop_reason}) without changing a file."
            ),
        };
        let grounding =
            crate::service::chat_coding::coding_turn_grounding(&stream_project, proposal_id);
        let persist_session = stream_session.clone();
        let persisted = tokio::task::spawn_blocking(move || -> Result<i64, String> {
            let mut conn = persist_pool.get().map_err(|e| e.to_string())?;
            crate::service::chat_sessions::persist_turn_pair(
                &mut conn,
                &persist_session,
                &persist_owner,
                &persist_objective,
                &summary,
                Some(&grounding),
                Some(crate::service::chat_coding::CODING_TURN_TIER),
                None,
                jiff::Timestamp::now().as_second(),
            )
            .map_err(|e| e.to_string())
        })
        .await;
        match persisted {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => tracing::warn!("the coding turn did not persist: {e}"),
            Err(e) => tracing::warn!("the coding turn's persist task failed: {e}"),
        }
        let _ = send(
            Event::default()
                .event("run_ended")
                .json_data(json!({
                    "stop_reason": stop_reason,
                    "tool_effects": tool_effects,
                    "input_tokens": input_tokens,
                    "output_tokens": output_tokens,
                    "proposal_id": proposal_id,
                }))
                .unwrap_or_default(),
        )
        .await;
    });

    let stream: Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>> =
        Box::pin(ReceiverStream::new(tx_rx));
    Sse::new(crate::server::shutdown::until_shutdown(stream))
        .keep_alive(axum::response::sse::KeepAlive::default())
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run that never sent its end record (the executor died) files
    /// nothing; any run that ended by name may file its change set.
    #[test]
    fn a_run_without_its_end_record_files_nothing() {
        assert!(!may_file_change_set(None));
        assert!(may_file_change_set(Some("completed")));
        assert!(may_file_change_set(Some("paused")));
    }
}
