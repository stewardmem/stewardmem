use axum::Router;
use axum::routing::{get, patch, post};
use std::sync::Arc;

use crate::AppState;
use crate::handlers::jobs;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/jobs", get(jobs::list_jobs))
        .route("/jobs", post(jobs::start_job))
        .route("/jobs/events", get(jobs::job_events))
        .route("/jobs/{id}", get(jobs::get_job))
        .route("/jobs/{id}", patch(jobs::report_job))
        .route("/jobs/{id}/cancel", post(jobs::cancel_job))
}
