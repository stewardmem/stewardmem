//! The work router — the day sheet's wire (plan 01 §4). Four routes over the
//! work-entry store, one registration PER METHOD (the /notes shape, the
//! chat-sessions shape): the authz matrix's registration scan sees every
//! method, and on the shared path the Read row comes FIRST in AUTHZ_GATES —
//! it is the row the RBAC middleware and the authz matrix read for the
//! path. PATCH registers before DELETE (the plan's registration order).
//!
//! The routes merge into `base` (the shared 1 MiB body limit and the shared
//! 30 s wall cover them — a day sheet is small, fast reads and writes).

use axum::Router;
use std::sync::Arc;

use axum::routing::{delete, get, patch, post};

use crate::AppState;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        // The listing FIRST (the Read row leads on the shared path), then
        // the create; the {id} pair carries PATCH before DELETE.
        .route(
            "/work/entries",
            get(crate::handlers::work_entries::list_entries),
        )
        .route(
            "/work/entries",
            post(crate::handlers::work_entries::create_entry),
        )
        .route(
            "/work/entries/{id}",
            patch(crate::handlers::work_entries::update_entry),
        )
        .route(
            "/work/entries/{id}",
            delete(crate::handlers::work_entries::delete_entry),
        )
}
