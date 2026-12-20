use axum::Router;
use axum::routing::{delete, get, post};
use std::sync::Arc;

use crate::AppState;
use crate::handlers::grants;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/grants", get(grants::list_grants))
        .route("/grants", post(grants::create_grant))
        .route("/grants/{id}", delete(grants::revoke_grant))
        .route("/grants/{id}/report", post(grants::report_grant))
        .route("/coding/projects", get(grants::list_coding_projects))
}
