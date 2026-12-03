//! The pi-native router (rp8-replan W5): `POST /v1/pi/stream`, gjc's
//! model-proxy wire served by the kernel. Context in, canonical
//! `AssistantMessageEvent` SSE out; the route executes no tool. It merges
//! INSIDE the shared 1 MiB body cap and the shared timeout: the handler
//! returns the streaming response at once (the timeout bounds the response
//! head, not the body), and the upstream transport carries its own read
//! and total bounds. See `handlers::pi` and `agentloop::pi_proxy`.

use axum::Router;
use axum::routing::post;
use std::sync::Arc;

use crate::AppState;

pub(crate) fn router() -> Router<Arc<AppState>> {
    Router::new().route("/v1/pi/stream", post(crate::handlers::pi::pi_stream))
}
