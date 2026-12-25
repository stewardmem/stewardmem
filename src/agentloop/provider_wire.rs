//! The live wire bridge (rp8-replan W2): the kernel half of the crate's
//! typed wires. The crate owns the wire table ([`Protocol`]: route,
//! headers, request encoder, response adapter) and stays a pure, sync pull
//! over a [`ByteSource`](brain_coder_core::stream::ByteSource); this module
//! owns the ONE thing the crate may not hold — the socket.
//!
//! ```text
//! loop (crate, sync pull)  ← AssistantMessageEvent
//! adapter (crate)          ← ByteSource            (Protocol::stream)
//! bridge (here)            ← ChannelByteSource over a bounded byte channel
//! transport (here)         ← WireTransport: screened, DNS-pinned reqwest
//! ```
//!
//! Unlike the buffering adapter it replaces on the live path
//! (`coder_provider::CoderHttpStream`, which collected the kernel dialect
//! into a `Vec` before the loop saw an event), bytes reach the adapter as
//! they arrive and every wire event — thinking, cache and reasoning usage —
//! survives to the loop. The `BRAIN_GDL_PROVIDER_*` chat path is untouched.
//!
//! Laws:
//! - **One screened endpoint.** [`WireEndpoint::screened`] is the only
//!   production constructor: the `provider_http` shape law (https only, no
//!   userinfo/query/fragment), the webhook address screen (private,
//!   loopback and metadata refused), and the client pinned to the validated
//!   address set — no redirects, no ambient proxy. The URL is fixed at
//!   construction, so [`WireTransport::open`] takes no URL: a per-call URL
//!   could name a host the pin never validated. W3's
//!   `BRAIN_PROVIDER_LOCAL_PROFILE=1` is a SECOND constructor
//!   (`WireEndpoint::for_profile`); the default posture is not widened.
//! - **Cancel law.** The pump selects on `tx.closed()` around the send and
//!   every body read: dropping the byte source drops the receiver, and the
//!   connection is released at the next await.
//! - **Bounded.** The whole response is capped
//!   ([`DEFAULT_MAX_RESPONSE_BYTES`]) and so is any run of bytes without a
//!   line break ([`MAX_SSE_LINE_BYTES`]) — the adapter's frame buffer can
//!   never grow past either. The channel is bounded ([`WIRE_CHANNEL_CAP`]).
//! - **Fail closed, typed.** Status, transport and bound failures map onto
//!   [`ProviderError`] in the pump and onto the crate's `StreamError` at the
//!   bridge; a body that simply ends is handed to the adapter, which owns
//!   the missing-terminal-event law.
//! - **Sampling contract.** Every body carries
//!   `SamplingContract::DECLARED`, stamped and checked at the send seam —
//!   the same law `provider_http` holds (greedy decoding is what lets a
//!   seed run repeat byte for byte).
//! - **Sync side.** [`ChannelByteSource`] pulls with `Handle::block_on`; it
//!   must run on a plain thread (the loop's body thread, the CLI's main
//!   thread), never on a runtime worker.

use std::net::SocketAddr;
use std::time::Duration;

use brain_coder_core::stream::{
    AssistantMessageEvent, Protocol, StreamError, StreamFn, StreamRequest,
};
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tokio_util::sync::CancellationToken;

use super::provider::ProviderError;
use super::provider_http::{DEFAULT_MAX_RESPONSE_BYTES, MAX_SSE_LINE_BYTES};

/// The byte channel's bound: chunks in flight between the pump and the
/// loop's pull. Backpressure, not buffering — a slow loop stalls the read.
pub(crate) const WIRE_CHANNEL_CAP: usize = 16;

/// One validated endpoint: the full request URL, the host the client is
/// pinned for, and the address set it may connect to.
#[derive(Clone)]
pub(crate) struct WireEndpoint {
    url: String,
    host: String,
    addrs: Vec<SocketAddr>,
    require_https: bool,
}

impl std::fmt::Debug for WireEndpoint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WireEndpoint")
            .field("url", &"[REDACTED]")
            .field("addrs", &self.addrs.len())
            .field("require_https", &self.require_https)
            .finish()
    }
}

impl WireEndpoint {
    /// The production screen — the same posture `HttpProvider::new` holds:
    /// endpoint shape first (no DNS, no secret work), then every resolved
    /// address must be globally routable. Loopback is refused here; W3's
    /// local profile is a separate constructor, never a flag on this one.
    pub(crate) fn screened(url: &str) -> Result<Self, ProviderError> {
        let (host, port) = super::provider_http::split_host_port(url)?;
        let addrs = crate::webhook::resolve_and_validate_sink(&host, port, false)
            .map_err(|_| ProviderError::Refused)?;
        Ok(Self {
            url: url.to_string(),
            host,
            addrs,
            require_https: true,
        })
    }

    /// The endpoint for a run under the given profile (rp8-replan W3).
    /// With the local profile ON and a URL that passes
    /// [`local_loopback`](Self::local_loopback), that endpoint; in EVERY
    /// other case the production screen, unchanged — so the profile never
    /// changes the answer for a name, a private address or a public host.
    pub(crate) fn for_profile(url: &str, local_profile: bool) -> Result<Self, ProviderError> {
        if local_profile && let Ok(endpoint) = Self::local_loopback(url) {
            return Ok(endpoint);
        }
        Self::screened(url)
    }

    /// The local profile's constructor (A-RP2, signed 2026-12-02): a
    /// loopback IP LITERAL only — `127.0.0.0/8` or `[::1]`, canonical text,
    /// http or https, no userinfo/query/fragment, no `%` or `\`, an explicit
    /// decimal port or the scheme default. Pinned to exactly that socket;
    /// no name is ever resolved, so DNS is never consulted. A
    /// parser-differential check against `reqwest::Url` refuses any URL the
    /// two parsers read differently. Reachable only through
    /// [`for_profile`](Self::for_profile) with the profile on.
    pub(crate) fn local_loopback(url: &str) -> Result<Self, ProviderError> {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
        if url.len() > super::provider_http::MAX_ENDPOINT_URL_BYTES
            || url
                .bytes()
                .any(|b| b <= b' ' || b == 0x7f || matches!(b, b'@' | b'?' | b'#' | b'%' | b'\\'))
        {
            return Err(ProviderError::Refused);
        }
        let (https, rest) = if let Some(rest) = url.strip_prefix("http://") {
            (false, rest)
        } else if let Some(rest) = url.strip_prefix("https://") {
            (true, rest)
        } else {
            return Err(ProviderError::Refused);
        };
        let (authority, _path) = match rest.find('/') {
            Some(i) => rest.split_at(i),
            None => (rest, ""),
        };
        let (ip, port_text): (IpAddr, Option<&str>) = if let Some(v6) = authority.strip_prefix('[')
        {
            let (literal, after) = v6.split_once(']').ok_or(ProviderError::Refused)?;
            let ip: Ipv6Addr = literal.parse().map_err(|_| ProviderError::Refused)?;
            if ip.to_string() != literal {
                return Err(ProviderError::Refused);
            }
            let port = match after {
                "" => None,
                p => Some(p.strip_prefix(':').ok_or(ProviderError::Refused)?),
            };
            (IpAddr::V6(ip), port)
        } else {
            let (literal, port) = match authority.split_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (authority, None),
            };
            let ip: Ipv4Addr = literal.parse().map_err(|_| ProviderError::Refused)?;
            if ip.to_string() != literal {
                return Err(ProviderError::Refused);
            }
            (IpAddr::V4(ip), port)
        };
        if !ip.is_loopback() {
            return Err(ProviderError::Refused);
        }
        let port: u16 = match port_text {
            None => {
                if https {
                    443
                } else {
                    80
                }
            }
            Some(p) => {
                if p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(ProviderError::Refused);
                }
                match p.parse::<u16>() {
                    Ok(0) | Err(_) => return Err(ProviderError::Refused),
                    Ok(port) => port,
                }
            }
        };
        // The parser-differential check: what the client will connect to
        // must be exactly what this screen admitted.
        let parsed = reqwest::Url::parse(url).map_err(|_| ProviderError::Refused)?;
        let same_host = match (parsed.host(), ip) {
            (Some(url::Host::Ipv4(a)), IpAddr::V4(b)) => a == b,
            (Some(url::Host::Ipv6(a)), IpAddr::V6(b)) => a == b,
            _ => false,
        };
        if !same_host
            || parsed.scheme() != if https { "https" } else { "http" }
            || parsed.port_or_known_default() != Some(port)
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(ProviderError::Refused);
        }
        Ok(Self {
            url: url.to_string(),
            host: ip.to_string(),
            addrs: vec![SocketAddr::new(ip, port)],
            require_https: false,
        })
    }

    /// The pinned address set (the operator's warning line names it).
    pub(crate) fn addrs(&self) -> &[SocketAddr] {
        &self.addrs
    }

    /// Test-only: pin an exact socket (an in-process loopback witness)
    /// WITHOUT the screen. The host may be a name that cannot resolve
    /// (`*.invalid`) — the pin answers for it, which is the witness that
    /// DNS is never consulted for a pinned endpoint.
    #[cfg(test)]
    pub(crate) fn pinned_for_test(url: &str, addr: SocketAddr) -> Self {
        let parsed = reqwest::Url::parse(url).expect("a test URL parses");
        let host = parsed
            .host_str()
            .expect("a test URL names a host")
            .to_ascii_lowercase();
        Self {
            url: url.to_string(),
            host,
            addrs: vec![addr],
            require_https: false,
        }
    }
}

/// The transport's bounds. Local engines are slow to first byte on a long
/// prefill, so the per-read bound is generous; the total bound still ends
/// every exchange.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WireLimits {
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    pub total_timeout: Duration,
    pub max_response_bytes: usize,
}

impl Default for WireLimits {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(5),
            read_timeout: Duration::from_secs(120),
            total_timeout: Duration::from_secs(600),
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }
}

/// The screened, pinned, bounded streaming transport: one POST per
/// [`open`](Self::open), its body delivered as raw chunks over a bounded
/// channel. It knows nothing of any wire format.
pub(crate) struct WireTransport {
    url: String,
    client: reqwest::Client,
    max_response_bytes: usize,
    handle: tokio::runtime::Handle,
}

impl WireTransport {
    /// Build the pinned client for one endpoint. The runtime handle is where
    /// the pump tasks run; the sync side blocks on it.
    pub(crate) fn new(
        endpoint: WireEndpoint,
        limits: WireLimits,
        handle: tokio::runtime::Handle,
    ) -> Result<Self, ProviderError> {
        if limits.max_response_bytes == 0 || limits.total_timeout.is_zero() {
            return Err(ProviderError::Refused);
        }
        let mut builder = reqwest::Client::builder()
            // The screen validated ONE endpoint; a redirect is another.
            .redirect(reqwest::redirect::Policy::none())
            // The pin is meaningful only for a direct connection.
            .no_proxy()
            .connect_timeout(limits.connect_timeout)
            .read_timeout(limits.read_timeout)
            .timeout(limits.total_timeout)
            .resolve_to_addrs(&endpoint.host, &endpoint.addrs);
        if endpoint.require_https {
            builder = builder.https_only(true);
        }
        let client = builder.build().map_err(|_| ProviderError::Refused)?;
        Ok(Self {
            url: endpoint.url,
            client,
            max_response_bytes: limits.max_response_bytes,
            handle,
        })
    }

    /// POST `body` with `headers` to the pinned endpoint; the response body
    /// streams back as chunks. The receiver's drop is the cancel.
    pub(crate) fn open(
        &self,
        headers: HeaderMap,
        body: Vec<u8>,
    ) -> mpsc::Receiver<Result<Vec<u8>, WireFailure>> {
        let (tx, rx) = mpsc::channel(WIRE_CHANNEL_CAP);
        let request = self.client.post(&self.url).headers(headers).body(body);
        self.handle
            .spawn(pump(request, tx, self.max_response_bytes));
        rx
    }

    /// [`open`](Self::open), wrapped as the crate's byte source.
    pub(crate) fn open_source(&self, headers: HeaderMap, body: Vec<u8>) -> ChannelByteSource {
        ChannelByteSource {
            handle: self.handle.clone(),
            rx: self.open(headers, body),
            stop: None,
            finished: false,
        }
    }
}

/// The status law: 2xx streams; 3xx is a refusal (redirects are never
/// followed — the screen validated one endpoint); 4xx is the provider's
/// refusal; anything else is the provider being unavailable.
pub(crate) fn status_failure(status: reqwest::StatusCode) -> Result<(), ProviderError> {
    if status.is_success() {
        Ok(())
    } else if status.is_redirection() || status.is_client_error() {
        Err(ProviderError::Refused)
    } else {
        Err(ProviderError::Unavailable)
    }
}

fn transport_failure(error: &reqwest::Error) -> ProviderError {
    if error.is_timeout() {
        ProviderError::Timeout
    } else {
        ProviderError::Unavailable
    }
}

/// The async half: send, check the status, forward the body chunk by
/// chunk under both bounds. Every await that can block races `tx.closed()`.
async fn pump(
    request: reqwest::RequestBuilder,
    tx: mpsc::Sender<Result<Vec<u8>, WireFailure>>,
    max_bytes: usize,
) {
    let response = tokio::select! {
        biased;
        _ = tx.closed() => return,
        result = request.send() => result,
    };
    let response = match response {
        Ok(response) => response,
        Err(error) => {
            let _ = tx
                .send(Err(WireFailure::Provider(transport_failure(&error))))
                .await;
            return;
        }
    };
    let status = response.status();
    // A 429, or a 503 with a hint, is the server asking the client to
    // slow down: its `Retry-After` reaches the loop's retry wait (gjc
    // port 10). Only the parsed duration crosses, never header text.
    if let Err(failure) = status_failure(status)
        && let Some(retry_after) = throttle_hint(status, response.headers())
    {
        let _ = tx
            .send(Err(WireFailure::Throttled(failure, retry_after)))
            .await;
        return;
    }
    if let Err(failure) = status_failure(status) {
        // A 4xx that names the context window is the overflow the loop
        // can compact on (rp8-replan P0.2). Only a bounded prefix of the
        // body is read, and only the label crosses.
        let failure = if status.is_client_error() {
            let head = tokio::select! {
                biased;
                _ = tx.closed() => return,
                head = error_body_head(response) => head,
            };
            if names_context_overflow(&head) {
                WireFailure::ContextOverflow
            } else {
                WireFailure::Provider(failure)
            }
        } else {
            WireFailure::Provider(failure)
        };
        let _ = tx.send(Err(failure)).await;
        return;
    }
    let mut body = response.bytes_stream();
    let mut total = 0usize;
    let mut unbroken = 0usize;
    loop {
        let item = tokio::select! {
            biased;
            _ = tx.closed() => return,
            item = body.next() => item,
        };
        // The body ended: the adapter judges whether the wire's terminal
        // event arrived (a missing one is ITS typed error, not ours).
        let Some(item) = item else {
            return;
        };
        let chunk = match item {
            Ok(chunk) => chunk,
            Err(error) => {
                let _ = tx
                    .send(Err(WireFailure::Provider(transport_failure(&error))))
                    .await;
                return;
            }
        };
        total = total.saturating_add(chunk.len());
        if total > max_bytes {
            let _ = tx
                .send(Err(WireFailure::Provider(ProviderError::Malformed)))
                .await;
            return;
        }
        for &byte in chunk.iter() {
            if byte == b'\n' {
                unbroken = 0;
            } else {
                unbroken += 1;
                if unbroken > MAX_SSE_LINE_BYTES {
                    let _ = tx
                        .send(Err(WireFailure::Provider(ProviderError::Malformed)))
                        .await;
                    return;
                }
            }
        }
        if tx.send(Ok(chunk.to_vec())).await.is_err() {
            return;
        }
    }
}

/// What the pump can report: a kernel provider failure, or a 4xx whose
/// body names the context window (rp8-replan P0.2). Local to the coder
/// wire: [`ProviderError`] stays closed for every other caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WireFailure {
    Provider(ProviderError),
    ContextOverflow,
    /// A 429, or a 503 with a hint, and the server's `Retry-After`.
    Throttled(ProviderError, Option<std::time::Duration>),
}

/// `Some(hint)` when the status is a throttle: 429 always (the hint may
/// be absent), 503 only when the server sent a hint (RFC 9110 §15.6.4:
/// a 503 may carry `Retry-After`; one without stays a transport fault).
fn throttle_hint(
    status: reqwest::StatusCode,
    headers: &HeaderMap,
) -> Option<Option<std::time::Duration>> {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let hint = brain_coder_core::provider::retry_after_hint(
        header("retry-after"),
        header("retry-after-ms"),
        now,
    );
    match status.as_u16() {
        429 => Some(hint),
        503 if hint.is_some() => Some(hint),
        _ => None,
    }
}

/// The most of a refusal's body the pump reads to classify it.
const ERROR_BODY_HEAD_BYTES: usize = 8 * 1024;

/// Read at most [`ERROR_BODY_HEAD_BYTES`] of a refusal's body; a read
/// error ends the read with what arrived.
async fn error_body_head(response: reqwest::Response) -> String {
    let mut body = response.bytes_stream();
    let mut head: Vec<u8> = Vec::new();
    while head.len() < ERROR_BODY_HEAD_BYTES {
        match body.next().await {
            Some(Ok(chunk)) => head.extend_from_slice(&chunk),
            _ => break,
        }
    }
    head.truncate(ERROR_BODY_HEAD_BYTES);
    String::from_utf8_lossy(&head).to_ascii_lowercase()
}

/// The context-length refusals of llama-server ("exceeds the available
/// context size", `n_ctx`), OpenAI (`context_length_exceeded`, "maximum
/// context length") and Anthropic ("prompt is too long"). `lower` is
/// already lowercased.
fn names_context_overflow(lower: &str) -> bool {
    [
        "exceeds the available context size",
        "exceed_context_size",
        "context_length_exceeded",
        "maximum context length",
        "context length",
        "prompt is too long",
        "\"n_ctx\"",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// The kernel failure → the crate's stream failure. Labels only (the
/// failure code), never provider prose.
fn stream_error(failure: WireFailure) -> StreamError {
    let failure = match failure {
        WireFailure::ContextOverflow => {
            return StreamError::Upstream("context_overflow".to_string());
        }
        WireFailure::Provider(failure) => failure,
        WireFailure::Throttled(failure, retry_after) => {
            return StreamError::Throttled {
                code: failure.code().to_string(),
                retry_after,
            };
        }
    };
    let code = failure.code().to_string();
    match failure {
        ProviderError::Refused | ProviderError::ContentRefused => StreamError::Upstream(code),
        ProviderError::Malformed => StreamError::Protocol(code),
        ProviderError::Unavailable | ProviderError::Timeout | ProviderError::Cancelled => {
            StreamError::Transport(code)
        }
    }
}

/// The sync side of the bridge: each pull blocks on the runtime handle for
/// the next chunk. An error ends the source (nothing after it is read);
/// dropping the source drops the receiver — the pump's cancel. With a
/// `stop`, a pull that waits on a silent upstream also ends when it fires.
pub(crate) struct ChannelByteSource {
    handle: tokio::runtime::Handle,
    rx: mpsc::Receiver<Result<Vec<u8>, WireFailure>>,
    stop: Option<CancellationToken>,
    finished: bool,
}

impl Iterator for ChannelByteSource {
    type Item = Result<Vec<u8>, StreamError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        let (rx, stop) = (&mut self.rx, &self.stop);
        let next = self.handle.block_on(async {
            match stop {
                Some(stop) => tokio::select! {
                    biased;
                    next = rx.recv() => next,
                    () = stop.cancelled() => Some(Err(WireFailure::Provider(ProviderError::Cancelled))),
                },
                None => rx.recv().await,
            }
        });
        match next {
            Some(Ok(bytes)) => Some(Ok(bytes)),
            Some(Err(failure)) => {
                self.finished = true;
                Some(Err(stream_error(failure)))
            }
            None => {
                self.finished = true;
                None
            }
        }
    }
}

/// The live [`StreamFn`]: the crate encodes, the transport carries, the
/// crate's adapter translates — selected by name, dispatched through the
/// crate's own table, never through a match here.
pub(crate) struct WireStream {
    protocol: Protocol,
    transport: WireTransport,
    headers: HeaderMap,
    stop: Option<CancellationToken>,
}

impl WireStream {
    /// Bind a wire to a transport. Refuses a wire whose request encoder has
    /// not landed (the crate's typed refusal, surfaced at construction so
    /// the operator hears it before the run) and an API key that is not a
    /// valid header value (no line breaks ride out).
    pub(crate) fn new(
        protocol: Protocol,
        transport: WireTransport,
        api_key: Option<&str>,
    ) -> Result<Self, StreamError> {
        protocol.encode_request(&StreamRequest {
            model: "probe",
            messages: &[],
            max_output_tokens: 1,
            tools: &[],
        })?;
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            ACCEPT,
            HeaderValue::from_static(protocol.response_media_type()),
        );
        for (name, value) in protocol.request_headers(api_key) {
            let mut value = HeaderValue::from_str(&value).map_err(|_| {
                StreamError::Protocol("a wire header value is not a valid header".into())
            })?;
            if name == "authorization" || name == "x-api-key" {
                value.set_sensitive(true);
            }
            headers.insert(HeaderName::from_static(name), value);
        }
        Ok(Self {
            protocol,
            transport,
            headers,
            stop: None,
        })
    }

    pub(crate) fn until(mut self, stop: CancellationToken) -> Self {
        self.stop = Some(stop);
        self
    }

    pub(crate) fn protocol(&self) -> Protocol {
        self.protocol
    }
}

impl StreamFn for WireStream {
    fn stream(
        &self,
        request: &StreamRequest<'_>,
    ) -> Result<
        Box<dyn Iterator<Item = Result<AssistantMessageEvent, StreamError>> + '_>,
        StreamError,
    > {
        let mut body = self.protocol.encode_request(request)?;
        // The kernel's sampling contract rides EVERY outbound provider body
        // (provider_http's law, carried onto the wire path): stamped here at
        // the send seam and checked before the bytes leave — a body without
        // it is refused, never sent to inherit an upstream default.
        // The crate's table places it where the wire reads it (Ollama:
        // `options.temperature` too); the check below reads the top level.
        self.protocol.stamp_temperature(
            &mut body,
            f64::from(super::provider::SamplingContract::DECLARED.temperature),
        )?;
        super::provider::SamplingContract::check(&body)
            .map_err(|reason| StreamError::Protocol(reason.to_string()))?;
        let bytes = serde_json::to_vec(&body)
            .map_err(|_| StreamError::Protocol("the request body did not serialize".into()))?;
        let mut source = self.transport.open_source(self.headers.clone(), bytes);
        source.stop.clone_from(&self.stop);
        Ok(self.protocol.stream(source))
    }
}

#[cfg(test)]
mod tests {
    //! The network witness: an in-process loopback server that counts
    //! every connection it accepts and records every request it reads.
    //! Each test builds its own runtime and pulls on the TEST thread — the
    //! plain-thread contract `ChannelByteSource` documents.

    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const RESPONSES_PLAIN: &[u8] = include_bytes!(
        "../../crates/brain-coder-core/tests/fixtures/openai-responses/plain_text_with_usage.sse"
    );
    const MESSAGES_PLAIN: &[u8] = include_bytes!(
        "../../crates/brain-coder-core/tests/fixtures/anthropic/happy_path_thinking_text.sse"
    );
    const COMPLETIONS_PLAIN: &[u8] = include_bytes!(
        "../../crates/brain-coder-core/tests/fixtures/openai/plain_text_with_usage.sse"
    );
    const OLLAMA_PLAIN: &[u8] = include_bytes!(
        "../../crates/brain-coder-core/tests/fixtures/ollama-chat/plain_text_with_usage.ndjson"
    );
    const PI_NATIVE_PLAIN: &[u8] = include_bytes!(
        "../../crates/brain-coder-core/tests/fixtures/pi-native/plain_text_with_usage.sse"
    );

    #[derive(Default)]
    struct WitnessLog {
        accepts: AtomicUsize,
        /// (lowercased request head, raw body) per request read.
        requests: Mutex<Vec<(String, Vec<u8>)>>,
        client_closed: AtomicBool,
    }

    enum Reply {
        /// Write the bytes, then close.
        Whole(Vec<u8>),
        /// Write the bytes, then hold the connection until the CLIENT
        /// closes it (the cancel witness).
        Hold(Vec<u8>),
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("test runtime")
    }

    fn sse_reply(body: &[u8]) -> Vec<u8> {
        let mut out = b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                        connection: close\r\n\r\n"
            .to_vec();
        out.extend_from_slice(body);
        out
    }

    fn bare_reply(status_line: &str, extra: &str) -> Vec<u8> {
        format!("HTTP/1.1 {status_line}\r\n{extra}content-length: 0\r\nconnection: close\r\n\r\n")
            .into_bytes()
    }

    async fn read_request(sock: &mut tokio::net::TcpStream) -> Option<(String, Vec<u8>)> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let head_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            let n = sock.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_ascii_lowercase();
        let len: usize = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        while buf.len() < head_end + len {
            let n = sock.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        Some((head, buf[head_end..head_end + len].to_vec()))
    }

    /// Bind 127.0.0.1:0 and answer each accepted connection with the next
    /// scripted reply. A connection beyond the script is counted and
    /// dropped unanswered.
    fn spawn_witness(
        rt: &tokio::runtime::Runtime,
        replies: Vec<Reply>,
    ) -> (SocketAddr, Arc<WitnessLog>) {
        let listener = rt
            .block_on(TcpListener::bind("127.0.0.1:0"))
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let log = Arc::new(WitnessLog::default());
        let server_log = Arc::clone(&log);
        rt.spawn(async move {
            let mut replies = VecDeque::from(replies);
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                server_log.accepts.fetch_add(1, Ordering::SeqCst);
                let Some(reply) = replies.pop_front() else {
                    continue;
                };
                if let Some(request) = read_request(&mut sock).await {
                    server_log
                        .requests
                        .lock()
                        .expect("witness log")
                        .push(request);
                }
                match reply {
                    Reply::Whole(bytes) => {
                        let _ = sock.write_all(&bytes).await;
                        let _ = sock.shutdown().await;
                    }
                    Reply::Hold(bytes) => {
                        let _ = sock.write_all(&bytes).await;
                        let mut sink = [0u8; 1024];
                        loop {
                            match sock.read(&mut sink).await {
                                Ok(0) | Err(_) => break,
                                Ok(_) => {}
                            }
                        }
                        server_log.client_closed.store(true, Ordering::SeqCst);
                    }
                }
            }
        });
        (addr, log)
    }

    fn transport(
        rt: &tokio::runtime::Runtime,
        url: &str,
        addr: SocketAddr,
        limits: WireLimits,
    ) -> WireTransport {
        WireTransport::new(
            WireEndpoint::pinned_for_test(url, addr),
            limits,
            rt.handle().clone(),
        )
        .expect("test transport")
    }

    fn fast_limits() -> WireLimits {
        WireLimits {
            connect_timeout: Duration::from_secs(5),
            read_timeout: Duration::from_secs(10),
            total_timeout: Duration::from_secs(20),
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }

    fn first_error(source: ChannelByteSource) -> Option<StreamError> {
        source.filter_map(Result::err).next()
    }

    /// One coder turn over `stream` in a throwaway read-only workspace.
    fn coder_turn(stream: &WireStream) -> brain_coder_core::print::PrintOutput {
        let ws = std::env::temp_dir().join(format!(
            "rp8w2-witness-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&ws).expect("workspace");
        let registry = brain_coder_core::tools::ToolRegistry::tier1();
        let env = brain_engine_sdk::env::ExecutionEnv {
            fs: Arc::new(crate::agentloop::executor_impl::WorkspaceSeam::new(&ws)),
            read_only: true,
            allow_process: false,
            root: ws.to_string_lossy().into_owned(),
            allowed_commands: Vec::new(),
        };
        let config = brain_coder_core::loop_::run_loop::LoopConfig {
            max_turns: 2,
            model: "witness-model".into(),
            ..Default::default()
        };
        let mut ctx = brain_coder_core::context::AppendOnlyContext::new();
        ctx.append(brain_coder_core::protocol::Message {
            role: brain_coder_core::protocol::Role::User,
            content: vec![brain_coder_core::protocol::ContentBlock::Text {
                text: "say hello to the witness".into(),
            }],
        });
        let out = brain_coder_core::print::print_run(
            stream,
            &registry,
            &env,
            &config,
            &mut ctx,
            brain_coder_core::print::PrintMode::Json,
        );
        let _ = std::fs::remove_dir_all(&ws);
        out
    }

    /// THE NETWORK WITNESS (W2's verify): a real coder run over the live
    /// wire — the crate encodes the Responses body, the pinned transport
    /// streams it to the ONE named loopback host, the crate's adapter
    /// translates, the loop completes. The host is a `.invalid` name that
    /// no resolver can answer: the run reaching the witness proves DNS was
    /// never consulted, and the witness counting exactly one connection
    /// proves nothing else was dialed.
    #[test]
    fn the_live_wire_runs_a_coder_turn_and_never_leaves_the_named_loopback_host() {
        let rt = runtime();
        let (addr, log) = spawn_witness(&rt, vec![Reply::Whole(sse_reply(RESPONSES_PLAIN))]);
        let url = format!("http://wire-witness.invalid:{}/v1/responses", addr.port());
        let stream = WireStream::new(
            Protocol::OpenAiResponses,
            transport(&rt, &url, addr, fast_limits()),
            Some("witness-key"),
        )
        .expect("the responses wire binds");

        let out = coder_turn(&stream);
        assert_eq!(
            out.exit_code, 0,
            "the live run completes (stop {:?}): {}",
            out.stop_reason, out.final_text
        );
        assert_eq!(out.final_text, "Hello there.");
        assert!(
            out.usage.input > 0 && out.usage.output > 0,
            "the wire's usage reached the loop: {:?}",
            out.usage
        );

        assert_eq!(
            log.accepts.load(Ordering::SeqCst),
            1,
            "exactly one connection — to the named host, nowhere else"
        );
        let requests = log.requests.lock().expect("witness log");
        assert_eq!(requests.len(), 1);
        let (head, body) = &requests[0];
        assert!(
            head.starts_with("post /v1/responses http/1.1\r\n"),
            "{head}"
        );
        assert!(
            head.contains(&format!("host: wire-witness.invalid:{}\r\n", addr.port())),
            "the Host header names the pinned endpoint: {head}"
        );
        assert!(head.contains("authorization: bearer witness-key\r\n"));
        assert!(head.contains("accept: text/event-stream\r\n"));
        assert!(head.contains("content-type: application/json\r\n"));
        let body: serde_json::Value = serde_json::from_slice(body).expect("a JSON body");
        assert_eq!(body["model"], "witness-model");
        assert_eq!(body["stream"], true);
        assert_eq!(body["store"], false);
        assert_eq!(
            body["temperature"].as_f64(),
            Some(0.0),
            "the sampling contract rode the wire body"
        );
        assert!(
            body["input"]
                .to_string()
                .contains("say hello to the witness"),
            "the objective rode in the encoded input: {body}"
        );
        drop(requests);
    }

    /// W4: a coder turn over the chat-completions wire, end to end — the
    /// crate's completions encoder writes the body, the kernel stamps the
    /// sampling contract, the request lands on the wire's own route.
    #[test]
    fn the_completions_wire_runs_a_coder_turn() {
        let rt = runtime();
        let (addr, log) = spawn_witness(&rt, vec![Reply::Whole(sse_reply(COMPLETIONS_PLAIN))]);
        let url = format!(
            "http://127.0.0.1:{}/v1{}",
            addr.port(),
            Protocol::OpenAiCompat.request_path()
        );
        let stream = WireStream::new(
            Protocol::OpenAiCompat,
            transport(&rt, &url, addr, fast_limits()),
            None,
        )
        .expect("the completions wire binds");
        let out = coder_turn(&stream);
        assert_eq!(
            out.exit_code, 0,
            "{:?}: {}",
            out.stop_reason, out.final_text
        );
        assert_eq!(out.final_text, "Hello world");
        assert_eq!(log.accepts.load(Ordering::SeqCst), 1);
        let requests = log.requests.lock().expect("witness log");
        let (head, body) = &requests[0];
        assert!(
            head.starts_with("post /v1/chat/completions http/1.1\r\n"),
            "{head}"
        );
        let body: serde_json::Value = serde_json::from_slice(body).expect("a JSON body");
        assert_eq!(body["model"], "witness-model");
        assert_eq!(body["stream"], true);
        assert_eq!(body["stream_options"]["include_usage"], true);
        assert!(body["max_tokens"].as_u64().is_some_and(|n| n > 0), "{body}");
        assert_eq!(body["temperature"].as_f64(), Some(0.0));
        assert!(
            body["messages"]
                .to_string()
                .contains("say hello to the witness"),
            "{body}"
        );
    }

    /// W4: a coder turn over the Messages wire — the version header and the
    /// key in this wire's spelling, the body on /v1/messages, the signed
    /// fixture's text reaching the loop.
    #[test]
    fn the_messages_wire_runs_a_coder_turn() {
        let rt = runtime();
        let (addr, log) = spawn_witness(&rt, vec![Reply::Whole(sse_reply(MESSAGES_PLAIN))]);
        let url = format!(
            "http://127.0.0.1:{}/v1{}",
            addr.port(),
            Protocol::Anthropic.request_path()
        );
        let stream = WireStream::new(
            Protocol::Anthropic,
            transport(&rt, &url, addr, fast_limits()),
            Some("witness-key"),
        )
        .expect("the messages wire binds");
        let out = coder_turn(&stream);
        assert_eq!(
            out.exit_code, 0,
            "{:?}: {}",
            out.stop_reason, out.final_text
        );
        assert_eq!(out.final_text, "Answer");
        assert_eq!(log.accepts.load(Ordering::SeqCst), 1);
        let requests = log.requests.lock().expect("witness log");
        let (head, body) = &requests[0];
        assert!(head.starts_with("post /v1/messages http/1.1\r\n"), "{head}");
        assert!(head.contains("anthropic-version: 2023-06-01\r\n"), "{head}");
        assert!(head.contains("x-api-key: witness-key\r\n"), "{head}");
        assert!(!head.contains("authorization:"), "{head}");
        let body: serde_json::Value = serde_json::from_slice(body).expect("a JSON body");
        assert_eq!(body["model"], "witness-model");
        assert!(body["max_tokens"].as_u64().is_some_and(|n| n > 0), "{body}");
        assert_eq!(body["temperature"].as_f64(), Some(0.0));
        assert!(body.get("cache_control").is_none());
    }

    /// W4: a coder turn over Ollama's native chat wire — the NDJSON body
    /// (not SSE) on the server-root route `/api/chat`, the ndjson accept
    /// header, the cap as `options.num_predict` and the sampling contract
    /// stamped where Ollama reads it (`options.temperature`) as well as at
    /// the top level the send seam checks.
    #[test]
    fn the_ollama_chat_wire_runs_a_coder_turn() {
        let rt = runtime();
        let mut reply = b"HTTP/1.1 200 OK\r\ncontent-type: application/x-ndjson\r\n\
                          connection: close\r\n\r\n"
            .to_vec();
        reply.extend_from_slice(OLLAMA_PLAIN);
        let (addr, log) = spawn_witness(&rt, vec![Reply::Whole(reply)]);
        let url = format!(
            "http://127.0.0.1:{}{}",
            addr.port(),
            Protocol::OllamaChat.request_path()
        );
        let stream = WireStream::new(
            Protocol::OllamaChat,
            transport(&rt, &url, addr, fast_limits()),
            None,
        )
        .expect("the ollama chat wire binds");
        let out = coder_turn(&stream);
        assert_eq!(
            out.exit_code, 0,
            "{:?}: {}",
            out.stop_reason, out.final_text
        );
        assert_eq!(out.final_text, "Hello there.");
        assert_eq!(out.usage.input, 26, "{:?}", out.usage);
        assert_eq!(out.usage.output, 9, "{:?}", out.usage);
        assert_eq!(log.accepts.load(Ordering::SeqCst), 1);
        let requests = log.requests.lock().expect("witness log");
        let (head, body) = &requests[0];
        assert!(head.starts_with("post /api/chat http/1.1\r\n"), "{head}");
        assert!(head.contains("accept: application/x-ndjson\r\n"), "{head}");
        assert!(!head.contains("authorization:"), "{head}");
        let body: serde_json::Value = serde_json::from_slice(body).expect("a JSON body");
        assert_eq!(body["model"], "witness-model");
        assert_eq!(body["stream"], true);
        assert!(
            body["options"]["num_predict"]
                .as_u64()
                .is_some_and(|n| n > 0),
            "{body}"
        );
        assert_eq!(body["options"]["temperature"].as_f64(), Some(0.0));
        assert_eq!(body["temperature"].as_f64(), Some(0.0));
        assert!(body.get("tool_choice").is_none(), "{body}");
        assert!(
            body["messages"]
                .to_string()
                .contains("say hello to the witness"),
            "{body}"
        );
    }

    /// W4: a coder turn over the pi-native wire as its CLIENT — the
    /// canonical Context body on `/v1/pi/stream`, the cap and the sampling
    /// contract in `options`, the bearer, and the canonical event stream
    /// translated back. The server side (the route) is W5's; this run
    /// only proves the client half against a scripted gjc-shaped server.
    #[test]
    fn the_pi_native_wire_runs_a_coder_turn() {
        let rt = runtime();
        let (addr, log) = spawn_witness(&rt, vec![Reply::Whole(sse_reply(PI_NATIVE_PLAIN))]);
        let url = format!(
            "http://127.0.0.1:{}{}",
            addr.port(),
            Protocol::PiNative.request_path()
        );
        let stream = WireStream::new(
            Protocol::PiNative,
            transport(&rt, &url, addr, fast_limits()),
            Some("gw-bearer"),
        )
        .expect("the pi-native wire binds");
        let out = coder_turn(&stream);
        assert_eq!(
            out.exit_code, 0,
            "{:?}: {}",
            out.stop_reason, out.final_text
        );
        assert_eq!(out.final_text, "hi there");
        assert_eq!(out.usage.input, 4, "{:?}", out.usage);
        assert_eq!(out.usage.output, 2, "{:?}", out.usage);
        assert_eq!(log.accepts.load(Ordering::SeqCst), 1);
        let requests = log.requests.lock().expect("witness log");
        let (head, body) = &requests[0];
        assert!(
            head.starts_with("post /v1/pi/stream http/1.1\r\n"),
            "{head}"
        );
        assert!(
            head.contains("authorization: bearer gw-bearer\r\n"),
            "{head}"
        );
        assert!(head.contains("accept: text/event-stream\r\n"), "{head}");
        let body: serde_json::Value = serde_json::from_slice(body).expect("a JSON body");
        assert_eq!(body["modelId"], "witness-model");
        assert_eq!(body["stream"], true);
        assert!(
            body["options"]["maxTokens"].as_u64().is_some_and(|n| n > 0),
            "{body}"
        );
        assert_eq!(body["options"]["temperature"].as_f64(), Some(0.0));
        assert!(
            body["context"]["messages"]
                .to_string()
                .contains("say hello to the witness"),
            "{body}"
        );
        assert!(
            body["context"]["tools"].is_array(),
            "tools ride as definitions: {body}"
        );
    }

    /// A redirect is a different endpoint: refused, and the redirect target
    /// is never dialed (its witness counts zero connections).
    #[test]
    fn a_redirect_is_refused_and_its_target_never_dialed() {
        let rt = runtime();
        let (decoy, decoy_log) = spawn_witness(&rt, Vec::new());
        let location = format!(
            "location: http://127.0.0.1:{}/v1/responses\r\n",
            decoy.port()
        );
        let (addr, log) = spawn_witness(
            &rt,
            vec![Reply::Whole(bare_reply(
                "307 Temporary Redirect",
                &location,
            ))],
        );
        let url = format!("http://127.0.0.1:{}/v1/responses", addr.port());
        let transport = transport(&rt, &url, addr, fast_limits());
        let err = first_error(transport.open_source(HeaderMap::new(), b"{}".to_vec()));
        assert!(matches!(err, Some(StreamError::Upstream(_))), "{err:?}");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(log.accepts.load(Ordering::SeqCst), 1);
        assert_eq!(
            decoy_log.accepts.load(Ordering::SeqCst),
            0,
            "the redirect target was never dialed"
        );
    }

    /// The status law is closed: 2xx streams, 3xx/4xx refuse, the rest is
    /// unavailable — and a 5xx surfaces at the crate as a transport error.
    #[test]
    fn status_mapping_is_closed() {
        use reqwest::StatusCode;
        assert_eq!(status_failure(StatusCode::OK), Ok(()));
        for refused in [301u16, 307, 400, 401, 403, 404, 429] {
            assert_eq!(
                status_failure(StatusCode::from_u16(refused).expect("status")),
                Err(ProviderError::Refused),
                "{refused}"
            );
        }
        for unavailable in [500u16, 502, 503, 504] {
            assert_eq!(
                status_failure(StatusCode::from_u16(unavailable).expect("status")),
                Err(ProviderError::Unavailable),
                "{unavailable}"
            );
        }

        let rt = runtime();
        let (addr, _log) = spawn_witness(
            &rt,
            vec![Reply::Whole(bare_reply("503 Service Unavailable", ""))],
        );
        let url = format!("http://127.0.0.1:{}/v1/responses", addr.port());
        let transport = transport(&rt, &url, addr, fast_limits());
        let err = first_error(transport.open_source(HeaderMap::new(), b"{}".to_vec()));
        assert!(matches!(err, Some(StreamError::Transport(_))), "{err:?}");
    }

    /// rp8-replan P0.2: a 4xx whose body names the context window reaches
    /// the crate as `context_overflow`, so the loop's compaction can fire.
    /// The bodies are the shapes llama-server, OpenAI and Anthropic send;
    /// only the label crosses, never the provider's prose. Any other 4xx
    /// stays `provider_refused`.
    #[test]
    fn a_context_length_refusal_maps_to_context_overflow() {
        let overflow_bodies = [
            r#"{"error":{"code":400,"message":"the request exceeds the available context size, try increasing it","type":"exceed_context_size_error","n_prompt_tokens":33012,"n_ctx":32768}}"#,
            r#"{"error":{"message":"This model's maximum context length is 8192 tokens. However, your messages resulted in 9000 tokens.","type":"invalid_request_error","param":"messages","code":"context_length_exceeded"}}"#,
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 208000 tokens > 200000 maximum"}}"#,
        ];
        let rt = runtime();
        for body in overflow_bodies {
            let reply = format!(
                "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let (addr, _log) = spawn_witness(&rt, vec![Reply::Whole(reply.into_bytes())]);
            let url = format!("http://127.0.0.1:{}/v1/chat/completions", addr.port());
            let transport = transport(&rt, &url, addr, fast_limits());
            let err = first_error(transport.open_source(HeaderMap::new(), b"{}".to_vec()));
            assert_eq!(
                err,
                Some(StreamError::Upstream("context_overflow".into())),
                "{body}"
            );
        }
        let other = r#"{"error":{"message":"invalid api key","type":"auth"}}"#;
        let reply = format!(
            "HTTP/1.1 401 Unauthorized\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{other}",
            other.len()
        );
        let (addr, _log) = spawn_witness(&rt, vec![Reply::Whole(reply.into_bytes())]);
        let url = format!("http://127.0.0.1:{}/v1/chat/completions", addr.port());
        let transport = transport(&rt, &url, addr, fast_limits());
        let err = first_error(transport.open_source(HeaderMap::new(), b"{}".to_vec()));
        assert_eq!(err, Some(StreamError::Upstream("provider_refused".into())));
    }

    /// gjc port 10: a 429 reaches the crate as `Throttled` with the
    /// server's `Retry-After` (seconds, or `retry-after-ms`); a 503 with
    /// a hint does too, and a 503 without one stays a transport fault.
    #[test]
    fn a_throttle_carries_the_servers_retry_after() {
        let rt = runtime();
        let cases: [(&str, &str, Option<StreamError>); 4] = [
            (
                "429 Too Many Requests",
                "retry-after: 7\r\n",
                Some(StreamError::Throttled {
                    code: "provider_refused".into(),
                    retry_after: Some(std::time::Duration::from_secs(7)),
                }),
            ),
            (
                "429 Too Many Requests",
                "retry-after: 7\r\nretry-after-ms: 1500\r\n",
                Some(StreamError::Throttled {
                    code: "provider_refused".into(),
                    retry_after: Some(std::time::Duration::from_millis(1500)),
                }),
            ),
            (
                "429 Too Many Requests",
                "",
                Some(StreamError::Throttled {
                    code: "provider_refused".into(),
                    retry_after: None,
                }),
            ),
            (
                "503 Service Unavailable",
                "retry-after: 2\r\n",
                Some(StreamError::Throttled {
                    code: "provider_unavailable".into(),
                    retry_after: Some(std::time::Duration::from_secs(2)),
                }),
            ),
        ];
        for (status, extra, want) in cases {
            let (addr, _log) = spawn_witness(&rt, vec![Reply::Whole(bare_reply(status, extra))]);
            let url = format!("http://127.0.0.1:{}/v1/chat/completions", addr.port());
            let transport = transport(&rt, &url, addr, fast_limits());
            let err = first_error(transport.open_source(HeaderMap::new(), b"{}".to_vec()));
            assert_eq!(err, want, "{status} {extra}");
        }
    }

    /// The cancel law: dropping the byte source mid-body releases the
    /// connection — the witness sees the client close.
    #[test]
    fn dropping_the_source_cancels_the_exchange() {
        let rt = runtime();
        let (addr, log) = spawn_witness(&rt, vec![Reply::Hold(sse_reply(b"event: ping\n"))]);
        let url = format!("http://127.0.0.1:{}/v1/responses", addr.port());
        let transport = transport(&rt, &url, addr, fast_limits());
        let mut source = transport.open_source(HeaderMap::new(), b"{}".to_vec());
        let first = source.next().expect("a first chunk").expect("not an error");
        assert_eq!(first, b"event: ping\n");
        drop(source);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !log.client_closed.load(Ordering::SeqCst) {
            assert!(
                std::time::Instant::now() < deadline,
                "the dropped source must release the connection"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The bounds: a line longer than MAX_SSE_LINE_BYTES and a response
    /// longer than the configured total are both typed protocol errors.
    #[test]
    fn unbroken_runs_and_oversized_bodies_are_refused() {
        let rt = runtime();
        let wall = vec![b'a'; MAX_SSE_LINE_BYTES + 1024];
        let (addr, _log) = spawn_witness(&rt, vec![Reply::Whole(sse_reply(&wall))]);
        let url = format!("http://127.0.0.1:{}/v1/responses", addr.port());
        let err = first_error(
            transport(&rt, &url, addr, fast_limits()).open_source(HeaderMap::new(), Vec::new()),
        );
        assert!(matches!(err, Some(StreamError::Protocol(_))), "{err:?}");

        let lines = b"data: {}\n".repeat(64);
        let (addr, _log) = spawn_witness(&rt, vec![Reply::Whole(sse_reply(&lines))]);
        let url = format!("http://127.0.0.1:{}/v1/responses", addr.port());
        let small = WireLimits {
            max_response_bytes: 100,
            ..fast_limits()
        };
        let err = first_error(
            transport(&rt, &url, addr, small).open_source(HeaderMap::new(), Vec::new()),
        );
        assert!(matches!(err, Some(StreamError::Protocol(_))), "{err:?}");
    }

    /// The production screen is the default posture and stays it: plain
    /// http, a loopback literal over https, and userinfo are all refused
    /// before any socket (W3 adds the local profile as its own
    /// constructor; these pins must not move).
    #[test]
    fn the_production_screen_refuses_loopback_http_and_userinfo() {
        for url in [
            "http://127.0.0.1:8080/v1/responses",
            "https://127.0.0.1:8080/v1/responses",
            "https://127.1.2.3/v1/responses",
            "https://10.0.0.1/v1/responses",
            "https://169.254.169.254/v1/responses",
            "https://user@example.com/v1/responses",
            "https://user:pw@example.com/v1/responses",
            "https://example.com/v1/responses?x=1",
        ] {
            assert!(
                matches!(WireEndpoint::screened(url), Err(ProviderError::Refused)),
                "{url} must be refused by the production screen"
            );
        }
    }

    /// A wire without an encoder refuses at construction; an API key that
    /// is not a header value never rides out.
    #[test]
    fn construction_refuses_unencodable_wires_and_unsafe_keys() {
        let rt = runtime();
        let addr: SocketAddr = "127.0.0.1:9".parse().expect("addr");
        let url = "http://127.0.0.1:9/v1/x";
        for wire in [
            Protocol::OpenAiCompat,
            Protocol::Anthropic,
            Protocol::OllamaChat,
            Protocol::PiNative,
        ] {
            assert!(
                WireStream::new(wire, transport(&rt, url, addr, fast_limits()), None).is_ok(),
                "{} encodes since W4",
                wire.name()
            );
        }
        assert!(
            WireStream::new(
                Protocol::OpenAiResponses,
                transport(&rt, url, addr, fast_limits()),
                Some("key\r\nx-injected: 1"),
            )
            .is_err()
        );
        let ok = WireStream::new(
            Protocol::OpenAiResponses,
            transport(&rt, url, addr, fast_limits()),
            Some("key"),
        )
        .expect("a clean key binds");
        assert_eq!(ok.protocol(), Protocol::OpenAiResponses);
        assert!(
            ok.headers
                .get("authorization")
                .expect("auth")
                .is_sensitive()
        );
    }

    // ---- W3: the local profile (A-RP2, signed 2026-12-02) ----

    /// The profile admits loopback IP literals only, http or https, each
    /// pinned to exactly the literal's socket.
    #[test]
    fn the_local_profile_admits_loopback_literals_pinned_exactly() {
        for (url, pin) in [
            ("http://127.0.0.1:8080/v1/responses", "127.0.0.1:8080"),
            ("http://127.5.6.7:9/v1/responses", "127.5.6.7:9"),
            ("http://127.0.0.1/v1/responses", "127.0.0.1:80"),
            ("https://127.0.0.1/v1/responses", "127.0.0.1:443"),
            ("https://127.0.0.1:8443/v1/responses", "127.0.0.1:8443"),
            ("http://[::1]:8080/v1/responses", "[::1]:8080"),
            ("http://127.0.0.1:65535", "127.0.0.1:65535"),
        ] {
            let endpoint = WireEndpoint::for_profile(url, true)
                .unwrap_or_else(|e| panic!("{url} must be admitted: {e:?}"));
            let want: SocketAddr = pin.parse().expect("pin");
            assert_eq!(endpoint.addrs(), &[want], "{url}");
            assert!(!endpoint.require_https, "{url}");
        }
    }

    /// The profile is NOT a relaxation: names, non-canonical literals,
    /// mapped forms, non-loopback addresses, userinfo, query, fragment,
    /// escapes and bad ports are all refused with it on.
    #[test]
    fn the_local_profile_still_refuses_everything_but_a_loopback_literal() {
        for url in [
            "http://localhost:8080/v1/responses",
            "https://localhost:8080/v1/responses",
            "http://127.1:8080/v1/responses",
            "http://0127.0.0.1:8080/v1/responses",
            "http://0x7f.0.0.1:8080/v1/responses",
            "http://2130706433:8080/v1/responses",
            "http://127.000.0.1:8080/v1/responses",
            "http://[::ffff:127.0.0.1]:8080/v1/responses",
            "http://[0:0:0:0:0:0:0:1]:8080/v1/responses",
            "http://[::1%lo0]:8080/v1/responses",
            "http://10.0.0.1:8080/v1/responses",
            "http://192.168.1.1/v1/responses",
            "http://169.254.169.254/latest/meta-data",
            "http://0.0.0.0:8080/v1/responses",
            "http://example.com/v1/responses",
            "http://user@127.0.0.1:8080/v1/responses",
            "http://user:pw@127.0.0.1:8080/v1/responses",
            "http://127.0.0.1:8080/v1/responses?x=1",
            "http://127.0.0.1:8080/v1/responses#f",
            "http://%31%32%37.0.0.1:8080/v1/responses",
            "http://127.0.0.1:8080\\@example.com/v1",
            "http://127.0.0.1:0/v1/responses",
            "http://127.0.0.1:65536/v1/responses",
            "http://127.0.0.1:80a/v1/responses",
            "http://127.0.0.1:/v1/responses",
            "http://127.0.0.1:+80/v1/responses",
            "ftp://127.0.0.1/v1/responses",
            "HTTP://127.0.0.1/v1/responses",
            "http:/127.0.0.1/v1/responses",
            "http://127.0.0.1 /v1/responses",
        ] {
            assert!(
                matches!(
                    WireEndpoint::for_profile(url, true),
                    Err(ProviderError::Refused)
                ),
                "{url} must be refused even with the local profile on"
            );
        }
    }

    /// The production screen reads an IPv6 literal as an IP: the
    /// non-public classes refuse with no resolver wait, a public literal
    /// is admitted and pinned to exactly that socket.
    #[test]
    fn the_production_screen_parses_ipv6_literals_without_the_resolver() {
        for url in [
            "https://[::1]/v1/responses",
            "https://[::1]:8080/v1/responses",
            "https://[fe80::1]/v1/responses",
            "https://[fd00:ec2::254]/v1/responses",
            "https://[::ffff:169.254.169.254]/v1/responses",
            "https://[2001:db8::1]/v1/responses",
        ] {
            let started = std::time::Instant::now();
            let refused = WireEndpoint::screened(url);
            let elapsed = started.elapsed();
            assert!(
                matches!(refused, Err(ProviderError::Refused)),
                "{url} must be refused"
            );
            assert!(
                elapsed < Duration::from_millis(100),
                "{url} refused in {elapsed:?}: the resolver was consulted"
            );
        }
        let started = std::time::Instant::now();
        let endpoint = WireEndpoint::screened("https://[2606:4700:4700::1111]:8443/v1/responses")
            .expect("a public IPv6 literal passes the shape and address screens");
        assert!(started.elapsed() < Duration::from_millis(100));
        assert_eq!(endpoint.host, "2606:4700:4700::1111");
        assert_eq!(
            endpoint.addrs,
            vec!["[2606:4700:4700::1111]:8443".parse::<SocketAddr>().unwrap()]
        );
        assert!(endpoint.require_https);
    }

    /// The default posture re-pinned: with the profile OFF, the dispatch is
    /// the production screen — every loopback form is refused, http or not.
    #[test]
    fn with_the_profile_off_loopback_is_refused_as_before() {
        for url in [
            "http://127.0.0.1:8080/v1/responses",
            "https://127.0.0.1:8080/v1/responses",
            "http://[::1]:8080/v1/responses",
            // The shared shape screen strips IPv6 brackets, so this refuses
            // at the address screen as a loopback literal, no resolver wait.
            "https://[::1]:8080/v1/responses",
            "https://localhost:8080/v1/responses",
        ] {
            assert!(
                matches!(
                    WireEndpoint::for_profile(url, false),
                    Err(ProviderError::Refused)
                ),
                "{url} must be refused with the profile off"
            );
            assert!(
                matches!(WireEndpoint::screened(url), Err(ProviderError::Refused)),
                "{url}: the production screen itself is unchanged"
            );
        }
        // The GDL chat path's shape screen does not know the profile
        // exists: plain http to loopback is refused there. (Its
        // address-level loopback refusal for https is pinned by
        // provider_http::tests::screen_refuses_loopback_endpoint; the
        // single-read pin below proves it cannot see the profile.)
        for url in ["http://127.0.0.1:8080/v1", "http://[::1]:8080/v1"] {
            assert!(
                crate::agentloop::provider_http::HttpProvider::validate_endpoint(url).is_err(),
                "{url}"
            );
        }
    }

    /// The env parse: only `1` or unset/empty; anything else refuses the
    /// run with the bad value named.
    #[test]
    fn the_local_profile_parse_accepts_only_one_or_unset() {
        use crate::config::parse_provider_local_profile as parse;
        assert_eq!(parse(None), Ok(false));
        assert_eq!(parse(Some("")), Ok(false));
        assert_eq!(parse(Some("1")), Ok(true));
        for bad in ["0", "true", "yes", "on", " 1", "1 ", "01", "TRUE"] {
            let err = parse(Some(bad)).expect_err(bad);
            assert!(err.contains("BRAIN_PROVIDER_LOCAL_PROFILE"), "{err}");
            assert!(err.contains(&format!("'{bad}'")), "{err}");
        }
    }

    /// The single-read law: exactly one `std::env::var` read of the profile
    /// in src/ (config.rs), and the GDL chat path, the webhook screen and
    /// the server never name it — so no other path can be widened by it.
    #[test]
    fn the_local_profile_is_read_in_exactly_one_place() {
        let needle = concat!("env::var(\"BRAIN_PROVIDER_", "LOCAL_PROFILE\")");
        let name = concat!("PROVIDER_", "LOCAL_PROFILE");
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut reads = Vec::new();
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("read src") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).expect("read file");
                let rel = path.strip_prefix(&root).expect("under src").to_path_buf();
                for _ in text.matches(needle) {
                    reads.push(rel.clone());
                }
                let rel_s = rel.to_string_lossy().replace('\\', "/");
                if rel_s == "agentloop/provider_http.rs"
                    || rel_s == "webhook.rs"
                    || rel_s.starts_with("server/")
                    || rel_s == "main.rs"
                {
                    assert!(
                        !text.contains(name),
                        "{rel_s} must not name the local profile"
                    );
                }
            }
        }
        assert_eq!(
            reads,
            vec![std::path::PathBuf::from("config.rs")],
            "exactly one env read of the local profile, in config.rs"
        );
    }

    /// THE W3 WITNESS: a coder turn through the PRODUCTION dispatch (not
    /// the test constructor) with the profile on, to a plain-http loopback
    /// literal — exactly one connection, to that literal.
    #[test]
    fn the_local_profile_runs_a_coder_turn_over_loopback_http() {
        let rt = runtime();
        let (addr, log) = spawn_witness(&rt, vec![Reply::Whole(sse_reply(RESPONSES_PLAIN))]);
        let url = format!("http://127.0.0.1:{}/v1/responses", addr.port());
        let endpoint =
            WireEndpoint::for_profile(&url, true).expect("the local profile admits the literal");
        assert_eq!(endpoint.addrs(), &[addr]);
        let transport =
            WireTransport::new(endpoint, fast_limits(), rt.handle().clone()).expect("transport");
        let stream = WireStream::new(Protocol::OpenAiResponses, transport, None)
            .expect("the responses wire binds");
        let out = coder_turn(&stream);
        assert_eq!(
            out.exit_code, 0,
            "{:?}: {}",
            out.stop_reason, out.final_text
        );
        assert_eq!(out.final_text, "Hello there.");
        assert_eq!(log.accepts.load(Ordering::SeqCst), 1);
        let requests = log.requests.lock().expect("witness log");
        assert_eq!(requests.len(), 1);
        assert!(requests[0].0.starts_with("post /v1/responses http/1.1\r\n"));
        assert!(
            !requests[0].0.contains("authorization:"),
            "no key configured, none sent"
        );
    }
}
