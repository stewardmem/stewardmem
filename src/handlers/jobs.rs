use std::cell::Cell;
use std::ops::ControlFlow;
use std::sync::Arc;

use anyhow::Context;
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::Event;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;

use super::{HandlerError, authorize, owner_scope, owner_stamp, typed_body};
use crate::AppState;
use crate::auth::{Action, Principal};
use crate::handlers::auth::OptPrincipal;
use crate::service::chat_sessions::OwnerScope;
use crate::service::jobs::{
    self, Caller, Ending, Job, JobError, JobKind, JobSource, JobState, Report,
};

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartJobRequest {
    kind: String,
    #[serde(default)]
    source: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportJobRequest {
    #[serde(default)]
    phase: String,
    #[serde(default)]
    done: i64,
    #[serde(default)]
    total: i64,
    #[serde(default)]
    message: String,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    error: String,
}

impl From<JobError> for HandlerError {
    fn from(e: JobError) -> Self {
        let message = e.to_string();
        match e {
            JobError::Unknown => HandlerError::not_found("job_unknown"),
            JobError::StateInvalid | JobError::NotCancellable | JobError::ReindexRunning => {
                HandlerError::conflict_with(e.code(), message, json!({}))
            }
            JobError::ProgressNonMonotonic
            | JobError::PhaseTooLong(_)
            | JobError::MessageTooLong(_) => HandlerError::bad_request(e.code(), message),
            JobError::Storage(_) | JobError::Audit(_) => HandlerError::internal(message),
        }
    }
}

fn job_json(job: &Job, principal: &Option<Principal>) -> Value {
    let clean = |text: &str| crate::gate::sanitize_read(text, false, principal);
    json!({
        "id": job.id,
        "kind": job.kind.as_str(),
        "state": job.state.as_str(),
        "phase": clean(&job.phase),
        "done": job.done,
        "total": job.total,
        "message": clean(&job.message),
        "source": job.source.as_str(),
        "error": clean(&job.error),
        "created_at": job.created_at,
        "updated_at": job.updated_at,
        "finished_at": job.finished_at,
    })
}

pub(super) fn now() -> jiff::Timestamp {
    jiff::Timestamp::now()
}

pub(crate) fn announce(state: &AppState, job: &Job) {
    if state.job_events.send(Arc::new(job.clone())).is_err() {
        tracing::trace!("no one is listening to the job stream");
    }
}

pub(super) async fn blocking<T: Send + 'static>(
    act: impl FnOnce() -> Result<T, HandlerError> + Send + 'static,
) -> Result<T, HandlerError> {
    tokio::task::spawn_blocking(act)
        .await
        .map_err(|e| HandlerError::internal(format!("the task failed: {e}")))?
}

async fn changed(
    state: Arc<AppState>,
    principal: OptPrincipal,
    act: impl FnOnce(&rusqlite::Connection, &Caller<'_>) -> Result<Job, JobError> + Send + 'static,
) -> Result<Json<Value>, HandlerError> {
    let scope = owner_scope(&principal, &state.pool)?;
    let actor = owner_stamp(&principal);
    blocking(move || {
        let conn = state.pool.get().map_err(HandlerError::db_down)?;
        let by = Caller {
            scope: &scope,
            actor: &actor,
        };
        let job = act(&conn, &by)?;
        announce(&state, &job);
        Ok(Json(job_json(&job, &principal.0)))
    })
    .await
}

pub async fn start_job(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    req: Result<Json<StartJobRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), HandlerError> {
    authorize(&principal.0, Action::Write, "", "global")?;
    let req = typed_body(
        req,
        "job_invalid",
        "the body must be a JSON object naming a kind",
        "a job",
    )?;
    let kind = JobKind::parse(&req.kind)
        .filter(|kind| *kind != JobKind::Coding)
        .ok_or_else(|| {
            HandlerError::bad_request(
                "job_kind_invalid",
                "the kind is one of import, reindex, index, mirror",
            )
        })?;
    let source = match req.source.as_deref() {
        None | Some("api") => JobSource::Api,
        Some("shell") => JobSource::Shell,
        Some(_) => {
            return Err(HandlerError::bad_request(
                "job_source_invalid",
                "the source is one of api, shell",
            ));
        }
    };
    if kind == JobKind::Reindex {
        authorize(&principal.0, Action::Admin, "", "global")?;
    }
    let job = KernelJob::open(&state, kind, source, owner_stamp(&principal)).await?;
    let id = job.id.clone();
    if kind == JobKind::Reindex {
        tokio::spawn(job.reindex());
    }
    Ok((StatusCode::ACCEPTED, Json(json!({ "id": id }))))
}

pub async fn list_jobs(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Query(q): Query<ListQuery>,
) -> Result<Json<Value>, HandlerError> {
    authorize(&principal.0, Action::Read, "", "global")?;
    let scope = owner_scope(&principal, &state.pool)?;
    let limit = q.limit.unwrap_or(jobs::MAX_LISTED_JOBS);
    blocking(move || {
        let conn = state.pool.get().map_err(HandlerError::db_down)?;
        let rows: Vec<Value> = jobs::newest(&conn, &scope, limit)?
            .iter()
            .map(|job| job_json(job, &principal.0))
            .collect();
        Ok(Json(json!({ "jobs": rows })))
    })
    .await
}

pub async fn get_job(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(id): Path<String>,
) -> Result<Json<Value>, HandlerError> {
    authorize(&principal.0, Action::Read, "", "global")?;
    let scope = owner_scope(&principal, &state.pool)?;
    blocking(move || {
        let conn = state.pool.get().map_err(HandlerError::db_down)?;
        Ok(Json(job_json(
            &jobs::find(&conn, &scope, &id)?,
            &principal.0,
        )))
    })
    .await
}

pub async fn report_job(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(id): Path<String>,
    req: Result<Json<ReportJobRequest>, JsonRejection>,
) -> Result<Json<Value>, HandlerError> {
    authorize(&principal.0, Action::Write, "", "global")?;
    let req = typed_body(
        req,
        "job_report_invalid",
        "the body must be a JSON object naming a phase and a count",
        "a job report",
    )?;
    let ends = match req.state.as_deref() {
        None | Some("running") => None,
        Some("completed") => Some(JobState::Completed),
        Some("failed") => Some(JobState::Failed),
        Some(_) => return Err(JobError::StateInvalid.into()),
    };
    changed(state, principal, move |conn, by| {
        let before = jobs::find(conn, by.scope, &id)?;
        if before.kind.runs_in_the_kernel() {
            return Err(JobError::StateInvalid);
        }
        let report = Report {
            phase: &req.phase,
            done: req.done,
            total: req.total,
            message: &req.message,
        };
        match ends {
            Some(state) => {
                let ending = Ending {
                    state,
                    error: &req.error,
                    last: Some(report),
                };
                jobs::finish(conn, by, &id, &ending, now().as_second())
            }
            None => Ok(
                jobs::progress(conn, by, &id, &report, now().as_millisecond())?.unwrap_or(before),
            ),
        }
    })
    .await
}

pub async fn cancel_job(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
    Path(id): Path<String>,
) -> Result<Json<Value>, HandlerError> {
    authorize(&principal.0, Action::Write, "", "global")?;
    changed(state, principal, move |conn, by| {
        jobs::cancel(conn, by, &id, now().as_second())
    })
    .await
}

pub async fn job_events(
    State(state): State<Arc<AppState>>,
    principal: OptPrincipal,
) -> Result<crate::sse_reauth::GuardedSse, HandlerError> {
    authorize(&principal.0, Action::Read, "", "global")?;
    let scope = owner_scope(&principal, &state.pool)?;
    let sub = principal.0.as_ref().map(|p| p.sub.clone());
    let live = state.job_events.subscribe();
    let as_event = move |job: &Job| {
        Event::default()
            .event("job")
            .json_data(job_json(job, &principal.0))
            .unwrap_or_default()
    };
    let mut prelude = vec![
        Event::default()
            .event("pending")
            .data("{\"feed\":\"jobs\"}"),
    ];
    let snapshot = {
        let (pool, scope) = (state.pool.clone(), scope.clone());
        blocking(move || {
            let conn = pool.get().map_err(HandlerError::db_down)?;
            Ok(jobs::unfinished(&conn, &scope)?)
        })
        .await?
    };
    prelude.extend(snapshot.iter().map(&as_event));
    Ok(crate::sse_reauth::guarded_sse(
        state.pool.clone(),
        sub,
        live,
        prelude,
        move |job: Arc<Job>| scope.admits(&job.owner).then(|| as_event(&job)),
    ))
}

fn end_job(
    state: &AppState,
    conn: &rusqlite::Connection,
    actor: &str,
    id: &str,
    ending: &Ending<'_>,
) {
    let scope = OwnerScope::unrestricted();
    let by = Caller {
        scope: &scope,
        actor,
    };
    match jobs::finish(conn, &by, id, ending, now().as_second()) {
        Ok(job) => announce(state, &job),
        Err(JobError::StateInvalid) => tracing::debug!("the job had already ended"),
        Err(e) => tracing::warn!("a job's end was not recorded: {e}"),
    }
}

pub(crate) fn settle_coding(
    state: &AppState,
    conn: &rusqlite::Connection,
    proposal: i64,
    actor: &str,
    ending: &Ending<'_>,
) {
    if let Some(id) = crate::service::coding_change_set::job_of(conn, proposal) {
        end_job(state, conn, actor, &id, ending);
    }
}

#[derive(Clone)]
pub(crate) struct KernelJob {
    state: Arc<AppState>,
    pub(crate) id: String,
    owner: String,
}

impl KernelJob {
    pub(crate) async fn open(
        state: &Arc<AppState>,
        kind: JobKind,
        source: JobSource,
        owner: String,
    ) -> Result<Self, HandlerError> {
        let state = Arc::clone(state);
        blocking(move || {
            let conn = state.pool.get().map_err(HandlerError::db_down)?;
            let job = jobs::create(&conn, kind, source, &owner, now().as_second())?;
            announce(&state, &job);
            drop(conn);
            Ok(KernelJob {
                state,
                id: job.id,
                owner,
            })
        })
        .await
    }

    fn act(
        &self,
        act: impl FnOnce(&Caller<'_>) -> Result<Option<Job>, JobError>,
    ) -> Result<(), JobError> {
        let scope = OwnerScope::unrestricted();
        let written = act(&Caller {
            scope: &scope,
            actor: &self.owner,
        })?;
        if let Some(job) = written {
            announce(&self.state, &job);
        }
        Ok(())
    }

    pub(crate) fn report(
        &self,
        conn: &rusqlite::Connection,
        phase: &str,
        done: i64,
        total: i64,
    ) -> Result<(), JobError> {
        let report = Report {
            phase,
            done,
            total,
            message: "",
        };
        self.act(|by| jobs::progress(conn, by, &self.id, &report, now().as_millisecond()))
    }

    pub(crate) fn await_approval(&self, conn: &rusqlite::Connection) -> Result<(), JobError> {
        self.act(|by| jobs::await_approval(conn, by, &self.id, now().as_second()).map(Some))
    }

    pub(crate) async fn close(&self, state: JobState, error: &str, done: i64) {
        let (job, error) = (self.clone(), error.to_owned());
        let closed = blocking(move || {
            let conn = job.state.pool.get().map_err(HandlerError::db_down)?;
            let ending = Ending::new(state, &error).after(done);
            end_job(&job.state, &conn, &job.owner, &job.id, &ending);
            Ok(())
        })
        .await;
        if let Err(e) = closed {
            tracing::warn!("a job's end was not recorded: {}", e.inner.message);
        }
    }

    pub(crate) async fn note(&self, phase: &'static str, done: i64) {
        let job = self.clone();
        let noted = blocking(move || {
            let conn = job.state.pool.get().map_err(HandlerError::db_down)?;
            Ok(job.report(&conn, phase, done, 0)?)
        })
        .await;
        if let Err(e) = noted {
            tracing::debug!("a job report was not recorded: {}", e.inner.message);
        }
    }

    pub(crate) fn cancels(
        &self,
        run: CancellationToken,
        mut live: tokio::sync::broadcast::Receiver<Arc<Job>>,
    ) {
        let job = self.clone();
        tokio::spawn(async move {
            loop {
                let state = match live.recv().await {
                    Ok(seen) if seen.id == job.id => seen.state,
                    Ok(_) => continue,
                    Err(RecvError::Lagged(_)) => job.stored_state().await,
                    Err(RecvError::Closed) => return,
                };
                if state == JobState::Cancelled {
                    run.cancel();
                }
                if !state.is_working() {
                    return;
                }
            }
        });
    }

    async fn stored_state(&self) -> JobState {
        let job = self.clone();
        let stored = blocking(move || {
            let conn = job.state.pool.get().map_err(HandlerError::db_down)?;
            Ok(jobs::find(&conn, &OwnerScope::unrestricted(), &job.id)?.state)
        });
        stored.await.unwrap_or(JobState::Running)
    }

    pub(crate) async fn reindex(self) -> Result<Reindexed, String> {
        let worker = self.clone();
        let outcome = tokio::task::spawn_blocking(move || worker.reindex_now())
            .await
            .map_err(|e| format!("task join error: {e}"))
            .and_then(|r| r.map_err(|e| e.to_string()));
        if let Err(why) = &outcome {
            self.close(JobState::Failed, why, 0).await;
        }
        outcome
    }

    fn reindex_now(&self) -> anyhow::Result<Reindexed> {
        let conn = self.state.pool.get().context("DB connection failed")?;
        let cancelled = Cell::new(false);
        let (reembedded, skipped) = crate::service::reindex::reindex_all(
            &conn,
            self.state.model.as_ref(),
            &|done, total| match self.report(&conn, "embedding", done as i64, total as i64) {
                Err(JobError::StateInvalid | JobError::Unknown) => {
                    cancelled.set(true);
                    ControlFlow::Break(())
                }
                Err(e) => {
                    tracing::warn!("a reindex report was not recorded: {e}");
                    ControlFlow::Continue(())
                }
                Ok(()) => ControlFlow::Continue(()),
            },
        )?;
        crate::domain_router::recompute_all_centroids(&self.state.pool)?;
        if !cancelled.get() {
            let ending = Ending::new(JobState::Completed, "");
            end_job(&self.state, &conn, &self.owner, &self.id, &ending);
        }
        Ok(Reindexed {
            reembedded,
            skipped,
            cancelled: cancelled.get(),
        })
    }
}

pub(crate) struct Reindexed {
    pub(crate) reembedded: usize,
    pub(crate) skipped: usize,
    pub(crate) cancelled: bool,
}
