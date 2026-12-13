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
        // The targets (plan 02): the listing first (the Read row leads the
        // shared path), then the create; the {id} pair carries check-in and
        // abandon — one registration PER METHOD.
        .route(
            "/work/targets",
            get(crate::handlers::work_targets::list_targets),
        )
        .route(
            "/work/targets",
            post(crate::handlers::work_targets::create_target),
        )
        .route(
            "/work/targets/{id}/check-in",
            post(crate::handlers::work_targets::check_in),
        )
        .route(
            "/work/targets/{id}",
            delete(crate::handlers::work_targets::abandon_target),
        )
        // The day sheet (plan 03): the folded read and the explicit share.
        // Two distinct paths, no shared-path ordering question.
        .route(
            "/work/day-sheet",
            get(crate::handlers::work_sheet::get_day_sheet),
        )
        .route(
            "/work/day-sheet/share",
            post(crate::handlers::work_sheet::share_day_sheet),
        )
}
