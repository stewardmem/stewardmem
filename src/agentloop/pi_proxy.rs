//! The pi-native route's core (rp8-replan W5): `POST /v1/pi/stream` as a
//! MODEL PROXY. A canonical pi-native Context comes in; the configured
//! local engine is asked over the live wire; its events go back out as
//! canonical `AssistantMessageEvent` SSE frames. The handler is an adapter
//! over this module.
//!
//! ```text
//! client (gjc, brain coder --wire pi-native)
//!   → decode_pi_native_request (crate)          the Context, typed
//!   → WireStream over the upstream wire (W2)    loopback literal only
//!   → PiEventEncoder (crate)                    canonical frames
//!   → sanitize_read on every string in a frame  → SSE body
//! ```
//!
//! Laws:
//! - **No tool runs here.** Tools ride as definitions to the engine; the
//!   engine's calls ride back as events; the CLIENT runs its own tools.
//!   This module holds no tool registry, no workspace, no executor, and
//!   its source pin forbids them.
//! - **Loopback only.** The upstream URL is admitted ONLY through
//!   [`WireEndpoint::local_loopback`]: a loopback IP literal, no name, no
//!   DNS, no userinfo/query/fragment. There is no fallback to the public
//!   screen: a public host is refused too. Unconfigured = the route is off.
//!   This is the route's own knob (`BRAIN_PI_UPSTREAM_URL`); the coder
//!   CLI's local profile is not read by the server.
//! - **Bounded.** The request body rides the shared 1 MiB cap; the
//!   upstream response rides W2's bounds (4 MiB, 64 KiB per line,
//!   timeouts); the frame channel is bounded; at most
//!   [`PI_MAX_CONCURRENT`] streams run at once (a busy route refuses by
//!   name rather than queueing).
//! - **Read seam.** Every string in every emitted frame, object keys
//!   included, passes `sanitize_read` after the JSON is decoded (deltas,
//!   the rolling `partial`, `*_end` content, the tool call's
//!   id/name/arguments, error messages). `toolcall_delta` frames are not
//!   sent: their raw JSON escapes would pass the screen unseen, and the
//!   client takes a call whole from `toolcall_end`.
//! - **Cancel and bounds on the way out.** Each frame send has a deadline
//!   (a client that stops reading is gone); the stream has a wall clock
//!   and an emitted-byte budget, each ending it with a fixed `error`
//!   terminal. A client that hangs up drops the body; the pull stops at
//!   once, also while the engine is silent, and drops the byte source,
//!   which closes the upstream connection (W2's cancel law).

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use brain_coder_core::provider::{PiEventEncoder, PiNativeRequest, decode_pi_native_request};
use brain_coder_core::stream::{AssistantMessageEvent, Protocol, StreamError, StreamFn};
use serde_json::Value;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

use super::provider_wire::{WireEndpoint, WireLimits, WireStream, WireTransport};
use crate::config::PiUpstream;

/// The output cap when the client states none.
pub const PI_DEFAULT_MAX_OUTPUT_TOKENS: u32 = 4096;
/// The ceiling on a client's `options.maxTokens`.
pub const PI_MAX_OUTPUT_TOKENS: u32 = 32_768;
/// Streams in flight at once. A local engine serves one or two requests at
/// a time; a third waits behind them for minutes, so it is refused.
pub const PI_MAX_CONCURRENT: usize = 2;
/// Frames in flight between the pull thread and the response body.
const FRAME_CHANNEL_CAP: usize = 64;
/// The longest model id the route forwards (the CLI's `--model` bound).
const MAX_MODEL_ID_BYTES: usize = 256;

/// Why the route refuses before any frame is written. Each maps to one
/// named HTTP refusal in the handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PiRefusal {
    /// `BRAIN_PI_UPSTREAM_URL` is unset: the route is off.
    Unconfigured,
    /// The upstream knobs do not parse (the reason names the knob).
    Misconfigured(String),
    /// The upstream URL is not a loopback IP literal.
    NotLoopback,
    /// [`PI_MAX_CONCURRENT`] streams are already running.
    Busy,
    /// The request body is not a pi-native request the port can hold.
    BadRequest(String),
}

/// The route's upstream from its knobs: unset is [`PiRefusal::Unconfigured`].
pub fn configured_upstream() -> Result<PiUpstream, PiRefusal> {
    match crate::config::pi_upstream() {
        Ok(Some(upstream)) => Ok(upstream),
        Ok(None) => Err(PiRefusal::Unconfigured),
        Err(reason) => Err(PiRefusal::Misconfigured(reason)),
    }
}

/// Decode a request body: JSON, then the crate's pi-native decode (which
/// refuses any shape the port cannot hold), then the route's own bounds.
pub fn decode_pi_request(body: &[u8]) -> Result<PiNativeRequest, PiRefusal> {
    let value: Value = serde_json::from_slice(body)
        .map_err(|_| PiRefusal::BadRequest("the request body is not JSON".into()))?;
    let request = decode_pi_native_request(&value)
        .map_err(|error| PiRefusal::BadRequest(refusal_label(&error)))?;
    if request.model_id.len() > MAX_MODEL_ID_BYTES || request.model_id.chars().any(char::is_control)
    {
        return Err(PiRefusal::BadRequest(
            "the model id is over 256 bytes or holds a control character".into(),
        ));
    }
    if !request.stream {
        return Err(PiRefusal::BadRequest(
            "this route only streams (stream: false is not served)".into(),
        ));
    }
    Ok(request)
}

/// The crate's refusal text is the port's own fixed vocabulary (never
/// request bytes), so it may ride the 400.
fn refusal_label(error: &StreamError) -> String {
    match error {
        StreamError::Protocol(why) | StreamError::Upstream(why) | StreamError::Transport(why) => {
            why.clone()
        }
        _ => "the request is not a pi-native request".to_string(),
    }
}

/// Bind the upstream wire: the URL through the loopback-literal
/// constructor ONLY (no public fallback), W2's transport and limits.
pub(crate) fn open(
    upstream: &PiUpstream,
    handle: tokio::runtime::Handle,
) -> Result<WireStream, PiRefusal> {
    let protocol = Protocol::from_name(&upstream.wire)
        .filter(|p| *p != Protocol::PiNative)
        .ok_or_else(|| PiRefusal::Misconfigured("the upstream wire is not servable".into()))?;
    let url = format!("{}{}", upstream.base_url, protocol.request_path());
    let endpoint = WireEndpoint::local_loopback(&url).map_err(|_| PiRefusal::NotLoopback)?;
    let transport = WireTransport::new(endpoint, WireLimits::default(), handle)
        .map_err(|_| PiRefusal::Misconfigured("the upstream transport did not build".into()))?;
    WireStream::new(protocol, transport, None)
        .map_err(|_| PiRefusal::Misconfigured("the upstream wire did not bind".into()))
}

/// One stream slot, or [`PiRefusal::Busy`]. The permit rides the pull
/// thread and is released when it ends.
pub fn try_permit() -> Result<OwnedSemaphorePermit, PiRefusal> {
    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    Arc::clone(SLOTS.get_or_init(|| Arc::new(Semaphore::new(PI_MAX_CONCURRENT))))
        .try_acquire_owned()
        .map_err(|_| PiRefusal::Busy)
}

/// Start the pull on a blocking thread (the bridge's byte source blocks on
/// the runtime handle, so it must not run on a runtime worker) and return
/// the frame receiver the response body reads.
pub(crate) fn spawn(
    stream: WireStream,
    request: PiNativeRequest,
    principal: Option<crate::auth::Principal>,
    permit: OwnedSemaphorePermit,
) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel(FRAME_CHANNEL_CAP);
    let over = CancellationToken::new();
    let (reader, left) = (tx.clone(), over.clone());
    tokio::spawn(async move {
        tokio::select! {
            () = reader.closed() => left.cancel(),
            () = left.cancelled() => {}
        }
    });
    let stream = stream.until(over.clone());
    let handle = tokio::runtime::Handle::current();
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let _over = over.drop_guard();
        let encoder = PiEventEncoder::new(
            stream.protocol().name(),
            "brain-server",
            &request.model_id,
            timestamp,
        );
        // Every send has a deadline: a client that stops READING (its
        // socket window and then the channel fill) is treated as gone, so
        // it cannot hold a stream slot past SEND_DEADLINE.
        let mut emit = |frame: String| -> bool {
            matches!(
                handle
                    .block_on(async { tokio::time::timeout(SEND_DEADLINE, tx.send(frame)).await }),
                Ok(Ok(()))
            )
        };
        pump_frames(&stream, &request, encoder, &principal, &mut emit, PULL_WALL);
    });
    rx
}

/// How long one frame may wait for the client to read.
const SEND_DEADLINE: Duration = Duration::from_secs(30);
/// The pull's own wall clock (W2's transport total is 600 s; this bounds
/// the whole stream, held terminal included).
const PULL_WALL: Duration = Duration::from_secs(660);
/// The most bytes one stream may emit. The rolling `partial` rides every
/// block boundary, so a reply of many small blocks grows faster than the
/// upstream bytes; past this budget the stream ends with an error.
const MAX_EMITTED_BYTES: usize = 16 * 1024 * 1024;

/// The fixed terminal for a stream the route itself ends (budget or wall).
fn route_error_frames(why: &str) -> Vec<String> {
    let event = serde_json::json!({
        "type": "error",
        "reason": "error",
        "error": {
            "role": "assistant",
            "content": [],
            "stopReason": "error",
            "errorMessage": why,
        },
    });
    vec![format!("data: {event}\n\n"), "data: [DONE]\n\n".to_string()]
}

/// Why a send loop stopped early.
enum Halt {
    /// The client is gone (or stopped reading past the deadline).
    Closed,
    /// The emitted-byte budget ran out.
    Budget,
}

/// The sync pull: each upstream event → frames → the read seam → `emit`.
/// Ends at the terminal frame, when `emit` refuses (the client left), at
/// the byte budget or the wall clock (a fixed error terminal), or with
/// `[DONE]` when the upstream ended without a terminal.
fn pump_frames(
    stream: &dyn StreamFn,
    request: &PiNativeRequest,
    mut encoder: PiEventEncoder,
    principal: &Option<crate::auth::Principal>,
    emit: &mut dyn FnMut(String) -> bool,
    wall: Duration,
) {
    let started = Instant::now();
    let cap = request
        .max_output_tokens
        .unwrap_or(PI_DEFAULT_MAX_OUTPUT_TOKENS)
        .min(PI_MAX_OUTPUT_TOKENS);
    let mut wire_request = request.as_request(cap);
    wire_request.max_output_tokens = cap;
    let mut emitted = 0usize;
    let mut send =
        |frames: Vec<String>, emit: &mut dyn FnMut(String) -> bool| -> Result<(), Halt> {
            for frame in frames {
                let Some(clean) = sanitize_frame(&frame, principal) else {
                    continue;
                };
                emitted = emitted.saturating_add(clean.len());
                if emitted > MAX_EMITTED_BYTES {
                    return Err(Halt::Budget);
                }
                if !emit(clean) {
                    return Err(Halt::Closed);
                }
            }
            Ok(())
        };
    let finish = |halt: Halt, emit: &mut dyn FnMut(String) -> bool| {
        if let Halt::Budget = halt {
            for frame in route_error_frames("the reply exceeded the route's frame budget") {
                if !emit(frame) {
                    return;
                }
            }
        }
    };
    let events = match stream.stream(&wire_request) {
        Ok(events) => events,
        Err(error) => {
            if let Err(halt) = send(encoder.fail(&error), emit) {
                finish(halt, emit);
            }
            return;
        }
    };
    // The terminal is HELD until the upstream ends: the completions wire
    // ends its message at `finish_reason` and sends usage in a later chunk
    // (`stream_options.include_usage`), so writing `done` at once would
    // drop the usage. After the terminal only usage is read; anything else,
    // an error included, cannot change a finished message.
    let mut held: Option<AssistantMessageEvent> = None;
    for item in events {
        if started.elapsed() > wall {
            for frame in route_error_frames("the stream ran past the route's wall clock") {
                if !emit(frame) {
                    return;
                }
            }
            return;
        }
        let frames = match (item, &held) {
            (Ok(event @ AssistantMessageEvent::Done { .. }), None) => {
                held = Some(event);
                continue;
            }
            (Ok(event @ AssistantMessageEvent::Usage { .. }), _) => encoder.encode(&event),
            (_, Some(_)) => continue,
            (Ok(event), None) => encoder.encode(&event),
            (Err(error), None) => encoder.fail(&error),
        };
        if let Err(halt) = send(frames, emit) {
            finish(halt, emit);
            return;
        }
        if encoder.is_finished() {
            return;
        }
    }
    let tail = match held {
        Some(done) => encoder.encode(&done),
        None => encoder.end_without_terminal(),
    };
    if let Err(halt) = send(tail, emit) {
        finish(halt, emit);
    }
}

/// The read seam over one `data: …\n\n` frame: every string in the JSON
/// event, keys included (a tool call's `arguments` object carries the
/// MODEL's keys), passes `sanitize_read` after the JSON is decoded, so an
/// escape such as `\u003c` is screened as the character it means.
/// `toolcall_delta` frames are DROPPED: their `delta` is raw JSON text
/// whose escapes the screen cannot see, and the pi-native client takes a
/// call whole from its `toolcall_end` (screened, parsed arguments).
/// `[DONE]` passes as the exact literal; anything else that is not a JSON
/// frame becomes an empty comment line (fail closed). `None` = drop.
pub(crate) fn sanitize_frame(
    frame: &str,
    principal: &Option<crate::auth::Principal>,
) -> Option<String> {
    const DONE: &str = "data: [DONE]\n\n";
    if frame == DONE {
        return Some(frame.to_string());
    }
    let Some(payload) = frame
        .strip_prefix("data: ")
        .and_then(|rest| rest.strip_suffix("\n\n"))
    else {
        return Some(":\n\n".to_string());
    };
    let Ok(mut event) = serde_json::from_str::<Value>(payload) else {
        return Some(":\n\n".to_string());
    };
    if event.get("type").and_then(Value::as_str) == Some("toolcall_delta") {
        return None;
    }
    sanitize_value(&mut event, principal);
    Some(format!("data: {event}\n\n"))
}

fn sanitize_text(text: &str, principal: &Option<crate::auth::Principal>) -> Option<String> {
    match crate::gate::sanitize_read_cow(text, false, principal) {
        std::borrow::Cow::Owned(clean) => Some(clean),
        std::borrow::Cow::Borrowed(_) => None,
    }
}

fn sanitize_value(value: &mut Value, principal: &Option<crate::auth::Principal>) {
    match value {
        Value::String(text) => {
            if let Some(clean) = sanitize_text(text, principal) {
                *text = clean;
            }
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| sanitize_value(item, principal)),
        Value::Object(fields) => {
            let taken = std::mem::take(fields);
            for (key, mut item) in taken {
                sanitize_value(&mut item, principal);
                let key = sanitize_text(&key, principal).unwrap_or(key);
                fields.insert(key, item);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use brain_coder_core::events::StopReason;
    use brain_coder_core::stream::StreamRequest;

    /// A scripted upstream: the events it yields, in order.
    struct Scripted(Vec<Result<AssistantMessageEvent, StreamError>>);
    impl StreamFn for Scripted {
        fn stream(
            &self,
            _request: &StreamRequest<'_>,
        ) -> Result<
            Box<dyn Iterator<Item = Result<AssistantMessageEvent, StreamError>> + '_>,
            StreamError,
        > {
            Ok(Box::new(self.0.clone().into_iter()))
        }
    }

    fn request() -> PiNativeRequest {
        decode_pi_request(
            br#"{"modelId":"local","context":{"messages":[{"role":"user","content":"hi"}]}}"#,
        )
        .expect("a minimal request decodes")
    }

    fn frames(events: Vec<Result<AssistantMessageEvent, StreamError>>) -> Vec<String> {
        let mut out = Vec::new();
        pump_frames(
            &Scripted(events),
            &request(),
            PiEventEncoder::new("openai-completions", "brain-server", "local", 0),
            &None,
            &mut |frame| {
                out.push(frame);
                true
            },
            PULL_WALL,
        );
        out
    }

    #[test]
    fn a_text_reply_streams_canonical_frames_and_ends_done() {
        let out = frames(vec![
            Ok(AssistantMessageEvent::TextDelta {
                text: "Hello".into(),
            }),
            Ok(AssistantMessageEvent::Done {
                stop_reason: StopReason::Completed,
            }),
        ]);
        assert!(out[0].starts_with("data: {") && out[0].contains(r#""type":"start""#));
        assert!(out.iter().any(|f| f.contains(r#""type":"text_delta""#)));
        assert!(out.iter().any(|f| f.contains(r#""type":"done""#)));
        assert_eq!(out.last().map(String::as_str), Some("data: [DONE]\n\n"));
    }

    /// THE READ SEAM: a hostile delta (bidi override, zero-width, a fence
    /// literal, a script element) is stripped in the delta AND in the
    /// rolling content the `*_end` and `done` frames carry.
    #[test]
    fn every_emitted_string_passes_the_read_seam() {
        let hostile = format!(
            "ok\u{202e}\u{200b}<script>x</script>{}",
            crate::fence::FENCE_BEGIN
        );
        let out = frames(vec![
            Ok(AssistantMessageEvent::TextDelta { text: hostile }),
            Ok(AssistantMessageEvent::ToolCallStart {
                index: 0,
                id: "c\u{200b}1".into(),
                name: "read\u{202e}".into(),
            }),
            Ok(AssistantMessageEvent::ToolCallArgsDelta {
                index: 0,
                args_fragment: "{\"path\":\"a\u{200b}.rs\"}".into(),
            }),
            Ok(AssistantMessageEvent::ToolCallEnd { index: 0 }),
            Ok(AssistantMessageEvent::Done {
                stop_reason: StopReason::Completed,
            }),
        ]);
        let all = out.concat();
        for bad in [
            "\u{202e}",
            "\u{200b}",
            "<script>",
            crate::fence::FENCE_BEGIN,
        ] {
            assert!(!all.contains(bad), "{bad:?} rode out: {all}");
        }
        assert!(all.contains(r#""name":"read""#), "{all}");
    }

    /// Usage that arrives AFTER the upstream's terminal (the completions
    /// wire's `include_usage` chunk) lands in the `done` message.
    #[test]
    fn usage_after_the_terminal_rides_the_done_message() {
        let out = frames(vec![
            Ok(AssistantMessageEvent::TextDelta { text: "hi".into() }),
            Ok(AssistantMessageEvent::Done {
                stop_reason: StopReason::Completed,
            }),
            Ok(AssistantMessageEvent::Usage {
                usage: brain_coder_core::protocol::Usage {
                    input: 11,
                    output: 7,
                    ..Default::default()
                },
            }),
            Err(StreamError::Transport("after the end".into())),
        ]);
        let done = out
            .iter()
            .find(|f| f.contains(r#""type":"done""#))
            .expect("a done frame");
        assert!(done.contains(r#""output":7"#), "{done}");
        assert!(!out.concat().contains(r#""type":"error""#));
        assert_eq!(out.last().map(String::as_str), Some("data: [DONE]\n\n"));
    }

    #[test]
    fn an_upstream_failure_is_an_error_terminal_without_its_prose() {
        let out = frames(vec![
            Ok(AssistantMessageEvent::TextDelta { text: "par".into() }),
            Err(StreamError::Transport("secret upstream prose".into())),
        ]);
        let all = out.concat();
        assert!(all.contains(r#""type":"error""#), "{all}");
        assert!(!all.contains("secret upstream prose"));
        assert_eq!(out.last().map(String::as_str), Some("data: [DONE]\n\n"));
    }

    #[test]
    fn an_upstream_without_a_terminal_ends_with_done_marker_only() {
        let out = frames(vec![Ok(AssistantMessageEvent::TextDelta {
            text: "cut".into(),
        })]);
        assert_eq!(out.last().map(String::as_str), Some("data: [DONE]\n\n"));
        assert!(!out.concat().contains(r#""type":"done""#));
    }

    /// The client hung up: the pull stops at the first failed send and
    /// never drains the rest of the upstream.
    #[test]
    fn a_closed_channel_stops_the_pull() {
        struct Counting(std::sync::atomic::AtomicUsize);
        impl StreamFn for Counting {
            fn stream(
                &self,
                _request: &StreamRequest<'_>,
            ) -> Result<
                Box<dyn Iterator<Item = Result<AssistantMessageEvent, StreamError>> + '_>,
                StreamError,
            > {
                Ok(Box::new(std::iter::from_fn(move || {
                    self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Some(Ok(AssistantMessageEvent::TextDelta { text: "x".into() }))
                })))
            }
        }
        let upstream = Counting(std::sync::atomic::AtomicUsize::new(0));
        pump_frames(
            &upstream,
            &request(),
            PiEventEncoder::new("openai-completions", "brain-server", "local", 0),
            &None,
            &mut |_| false,
            PULL_WALL,
        );
        assert_eq!(upstream.0.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// A client that stops READING is gone after the send deadline: the
    /// production emit (a bounded channel nobody drains) refuses, so the
    /// pull ends and its stream slot is released.
    #[test]
    fn a_client_that_stops_reading_is_dropped_at_the_send_deadline() {
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let (tx, _rx_never_read) = mpsc::channel::<String>(1);
        let handle = rt.handle().clone();
        let deadline = Duration::from_millis(50);
        let started = Instant::now();
        let mut sent = 0usize;
        pump_frames(
            &Scripted(
                (0..50)
                    .map(|_| Ok(AssistantMessageEvent::TextDelta { text: "x".into() }))
                    .collect(),
            ),
            &request(),
            PiEventEncoder::new("openai-completions", "brain-server", "local", 0),
            &None,
            &mut |frame| {
                let ok = matches!(
                    handle.block_on(async { tokio::time::timeout(deadline, tx.send(frame)).await }),
                    Ok(Ok(()))
                );
                sent += usize::from(ok);
                ok
            },
            PULL_WALL,
        );
        assert_eq!(
            sent, 1,
            "the channel holds one frame; the next send times out"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// The wall clock ends a stream that runs too long with a fixed error.
    #[test]
    fn the_wall_clock_ends_the_stream_with_a_named_error() {
        let mut out = Vec::new();
        pump_frames(
            &Scripted(vec![
                Ok(AssistantMessageEvent::TextDelta { text: "a".into() }),
                Ok(AssistantMessageEvent::TextDelta { text: "b".into() }),
            ]),
            &request(),
            PiEventEncoder::new("openai-completions", "brain-server", "local", 0),
            &None,
            &mut |frame| {
                out.push(frame);
                true
            },
            Duration::ZERO,
        );
        let all = out.concat();
        assert!(all.contains("wall clock"), "{all}");
        assert_eq!(out.last().map(String::as_str), Some("data: [DONE]\n\n"));
    }

    /// The emitted-byte budget: `partial` on every block boundary can
    /// outgrow the upstream bytes; past the budget the stream ends.
    #[test]
    fn the_byte_budget_ends_an_amplified_stream() {
        let big = "y".repeat(64 * 1024);
        let mut events = Vec::new();
        for i in 0..200u32 {
            events.push(Ok(AssistantMessageEvent::ToolCallStart {
                index: i,
                id: format!("c{i}"),
                name: "read".into(),
            }));
            events.push(Ok(AssistantMessageEvent::TextDelta { text: big.clone() }));
        }
        let mut out = Vec::new();
        let mut total = 0usize;
        pump_frames(
            &Scripted(events),
            &request(),
            PiEventEncoder::new("openai-completions", "brain-server", "local", 0),
            &None,
            &mut |frame| {
                total += frame.len();
                out.push(frame);
                true
            },
            PULL_WALL,
        );
        assert!(total <= MAX_EMITTED_BYTES + 4096, "{total}");
        assert!(out.concat().contains("frame budget"));
    }

    /// Argument deltas never ride out (their JSON escapes would pass the
    /// screen unseen); the call rides whole in `toolcall_end`, its parsed
    /// arguments screened, KEYS included.
    #[test]
    fn tool_arguments_are_screened_after_decode_keys_included() {
        let out = frames(vec![
            Ok(AssistantMessageEvent::ToolCallStart {
                index: 0,
                id: "c1".into(),
                name: "write".into(),
            }),
            Ok(AssistantMessageEvent::ToolCallArgsDelta {
                index: 0,
                args_fragment: r#"{"p\u202eath":"\u003cscript\u003ex\u003c/script\u003eok"}"#
                    .into(),
            }),
            Ok(AssistantMessageEvent::ToolCallEnd { index: 0 }),
            Ok(AssistantMessageEvent::Done {
                stop_reason: StopReason::Completed,
            }),
        ]);
        let all = out.concat();
        assert!(!all.contains("toolcall_delta"), "{all}");
        assert!(
            !all.contains("\u{202e}") && !all.contains("<script>"),
            "{all}"
        );
        assert!(!all.contains("\\u003cscript"), "{all}");
        assert!(all.contains(r#""path":"#), "{all}");
        assert!(all.contains("toolcall_end"), "{all}");
    }

    #[test]
    fn decode_refuses_what_the_route_does_not_serve() {
        for (body, why) in [
            (&b"not json"[..], "not JSON"),
            (br#"{"context":{"messages":[]}}"#, "no model"),
            (
                br#"{"modelId":"m","stream":false,"context":{"messages":[]}}"#,
                "only streams",
            ),
            (
                br#"{"modelId":"m\u0007","context":{"messages":[]}}"#,
                "control character",
            ),
        ] {
            match decode_pi_request(body) {
                Err(PiRefusal::BadRequest(reason)) => {
                    assert!(reason.contains(why), "{why}: {reason}")
                }
                other => panic!("{why}: {other:?}"),
            }
        }
    }

    #[test]
    fn a_client_that_leaves_closes_an_engine_that_is_still_silent() {
        use std::io::Read;
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let upstream = PiUpstream {
            base_url: format!("http://{}/v1", listener.local_addr().expect("addr")),
            wire: "openai-completions".into(),
        };
        let stream = open(&upstream, rt.handle().clone()).expect("opens");
        let slots = Arc::new(Semaphore::new(1));
        let permit = Arc::clone(&slots).try_acquire_owned().expect("a slot");
        let guard = rt.enter();
        let frames = spawn(stream, request(), None, permit);
        drop(guard);

        let (mut engine, _) = listener.accept().expect("the engine is asked");
        engine
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("a read limit");
        let mut asked = [0u8; 4096];
        assert!(engine.read(&mut asked).expect("the request") > 0);
        drop(frames);
        loop {
            match engine.read(&mut asked) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => panic!("the engine is still held: {e}"),
            }
        }
        let freed = rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), slots.acquire()).await
        });
        assert!(freed.is_ok(), "the stream slot is still held");
    }

    /// Loopback ONLY: no public fallback, no name, no pi-native upstream.
    #[test]
    fn the_upstream_is_admitted_only_as_a_loopback_literal() {
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let open_url = |base: &str, wire: &str| {
            open(
                &PiUpstream {
                    base_url: base.into(),
                    wire: wire.into(),
                },
                rt.handle().clone(),
            )
            .map(|_| ())
        };
        assert_eq!(
            open_url("http://127.0.0.1:8080/v1", "openai-completions"),
            Ok(())
        );
        assert_eq!(open_url("http://[::1]:8080", "ollama-chat"), Ok(()));
        for base in [
            "https://api.example.com/v1",
            "https://1.1.1.1/v1",
            "http://localhost:8080/v1",
            "http://10.0.0.1:8080/v1",
            "http://169.254.169.254",
            "http://user@127.0.0.1:8080/v1",
            "http://127.1:8080/v1",
            "http://[::ffff:127.0.0.1]:8080",
        ] {
            assert_eq!(
                open_url(base, "openai-completions"),
                Err(PiRefusal::NotLoopback),
                "{base}"
            );
        }
        assert!(matches!(
            open_url("http://127.0.0.1:8080", "pi-native"),
            Err(PiRefusal::Misconfigured(_))
        ));
    }

    #[test]
    fn the_upstream_knobs_parse_strictly() {
        use crate::config::parse_pi_upstream as parse;
        assert_eq!(parse(None, None), Ok(None));
        assert_eq!(parse(Some(""), Some("ollama")), Ok(None));
        assert_eq!(
            parse(Some("http://127.0.0.1:8080/v1/"), None),
            Ok(Some(PiUpstream {
                base_url: "http://127.0.0.1:8080/v1".into(),
                wire: "openai-completions".into(),
            }))
        );
        assert_eq!(
            parse(Some("http://127.0.0.1:11434"), Some("ollama")).map(|u| u.map(|u| u.wire)),
            Ok(Some("ollama-chat".into()))
        );
        for (url, wire) in [
            ("http://127.0.0.1:8080", Some("pi-native")),
            ("http://127.0.0.1:8080", Some("gemini")),
            ("http://127.0.0.1:8080 x", None),
            ("http://127.0.0.1:8080\n", None),
        ] {
            assert!(parse(Some(url), wire).is_err(), "{url} {wire:?}");
        }
    }

    /// The model-proxy law, at source level: this module and its handler
    /// reach no tool runner, no workspace, no executor, no store.
    #[test]
    fn the_route_has_no_tool_execution_surface() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for rel in ["agentloop/pi_proxy.rs", "handlers/pi.rs"] {
            let text = std::fs::read_to_string(root.join(rel)).expect("read source");
            let code = text.split("#[cfg(test)]").next().unwrap_or_default();
            for banned in [
                "brain_coder_core::tools",
                "brain_coder_core::loop_",
                "brain_coder_core::print",
                "executor::",
                "executor_impl",
                "Workspace",
                "ToolRegistry",
                "std::process",
                "rusqlite",
                "state.pool",
                "PROVIDER_LOCAL",
            ] {
                assert!(!code.contains(banned), "{rel} names {banned}");
            }
        }
    }
}
