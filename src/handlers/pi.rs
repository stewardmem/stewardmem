//! `POST /v1/pi/stream` (rp8-replan W5): the pi-native model proxy. An
//! adapter over `agentloop::pi_proxy`, which owns the wire: this handler
//! gates, maps refusals to named HTTP answers, and wraps the frame channel
//! as an SSE body. It holds no SQL, writes nothing, and runs no tool — the
//! client runs its own tools; the model's calls ride back as events.

use std::convert::Infallible;

use axum::{
    body::{Body, Bytes},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;

use crate::agentloop::pi_proxy::{self, PiRefusal};
use crate::handlers::auth::OptPrincipal;
use crate::handlers::{ApiError, HandlerError};

fn pi_refusal_response(
    status: StatusCode,
    code: &'static str,
    message: impl Into<String>,
) -> Response {
    HandlerError {
        status,
        inner: ApiError::new(code, message.into()),
    }
    .into_response()
}

fn pi_refused(why: PiRefusal) -> Response {
    match why {
        PiRefusal::Unconfigured => pi_refusal_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "pi_upstream_unconfigured",
            "the pi-native route is off: no local engine is configured (BRAIN_PI_UPSTREAM_URL)",
        ),
        PiRefusal::Misconfigured(reason) => {
            // The detail names the operator's env value: the log, not the
            // caller, gets it.
            tracing::warn!(reason = %reason, "pi-native route refused: upstream misconfigured");
            pi_refusal_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "pi_upstream_misconfigured",
                "the pi-native route's upstream knobs do not parse (see the server log)",
            )
        }
        PiRefusal::NotLoopback => pi_refusal_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "pi_upstream_not_loopback",
            "the configured upstream is not a loopback IP literal (127.0.0.0/8 or [::1]); \
             the pi-native route proxies only to a local engine",
        ),
        PiRefusal::Busy => pi_refusal_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "pi_upstream_busy",
            format!(
                "{} pi-native streams are already running; retry when one ends",
                pi_proxy::PI_MAX_CONCURRENT
            ),
        ),
        PiRefusal::BadRequest(reason) => {
            pi_refusal_response(StatusCode::BAD_REQUEST, "pi_request_invalid", reason)
        }
    }
}

/// One model turn, streamed. Read on `global` (the `/chat/turns` posture: a
/// model call over the operator's own engine, no store read or write).
pub async fn pi_stream(principal: OptPrincipal, body: Bytes) -> Response {
    if let Err(e) =
        crate::handlers::authorize(&principal.0, crate::auth::Action::Read, "", "global")
    {
        return e.into_response();
    }
    let upstream = match pi_proxy::configured_upstream() {
        Ok(upstream) => upstream,
        Err(why) => return pi_refused(why),
    };
    let request = match pi_proxy::decode_pi_request(&body) {
        Ok(request) => request,
        Err(why) => return pi_refused(why),
    };
    let permit = match pi_proxy::try_permit() {
        Ok(permit) => permit,
        Err(why) => return pi_refused(why),
    };
    let stream = match pi_proxy::open(&upstream, tokio::runtime::Handle::current()) {
        Ok(stream) => stream,
        Err(why) => return pi_refused(why),
    };
    let frames = pi_proxy::spawn(stream, request, principal.0, permit);
    let body = Body::from_stream(crate::server::shutdown::until_shutdown(
        ReceiverStream::new(frames).map(Ok::<_, Infallible>),
    ));
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}
