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
//!   `BRAIN_PROVIDER_LOCAL_PROFILE=1` arrives as a SECOND constructor here;
//!   the default posture is not widened to make room for it.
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
    ) -> mpsc::Receiver<Result<Vec<u8>, ProviderError>> {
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
    tx: mpsc::Sender<Result<Vec<u8>, ProviderError>>,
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
            let _ = tx.send(Err(transport_failure(&error))).await;
            return;
        }
    };
    if let Err(failure) = status_failure(response.status()) {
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
                let _ = tx.send(Err(transport_failure(&error))).await;
                return;
            }
        };
        total = total.saturating_add(chunk.len());
        if total > max_bytes {
            let _ = tx.send(Err(ProviderError::Malformed)).await;
            return;
        }
        for &byte in chunk.iter() {
            if byte == b'\n' {
                unbroken = 0;
            } else {
                unbroken += 1;
                if unbroken > MAX_SSE_LINE_BYTES {
                    let _ = tx.send(Err(ProviderError::Malformed)).await;
                    return;
                }
            }
        }
        if tx.send(Ok(chunk.to_vec())).await.is_err() {
            return;
        }
    }
}

/// The kernel failure → the crate's stream failure. Labels only (the
/// failure code), never provider prose.
fn stream_error(failure: ProviderError) -> StreamError {
    let code = failure.code().to_string();
    match failure {
        ProviderError::Refused => StreamError::Upstream(code),
        ProviderError::Malformed => StreamError::Protocol(code),
        ProviderError::Unavailable | ProviderError::Timeout | ProviderError::Cancelled => {
            StreamError::Transport(code)
        }
    }
}

/// The sync side of the bridge: each pull blocks on the runtime handle for
/// the next chunk. An error ends the source (nothing after it is read);
/// dropping the source drops the receiver — the pump's cancel.
pub(crate) struct ChannelByteSource {
    handle: tokio::runtime::Handle,
    rx: mpsc::Receiver<Result<Vec<u8>, ProviderError>>,
    finished: bool,
}

impl Iterator for ChannelByteSource {
    type Item = Result<Vec<u8>, StreamError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        match self.handle.block_on(self.rx.recv()) {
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
        headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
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
        })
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
        let Some(fields) = body.as_object_mut() else {
            return Err(StreamError::Protocol(
                "the encoded body is not an object".into(),
            ));
        };
        fields.insert(
            "temperature".to_string(),
            serde_json::json!(super::provider::SamplingContract::DECLARED.temperature),
        );
        super::provider::SamplingContract::check(&body)
            .map_err(|reason| StreamError::Protocol(reason.to_string()))?;
        let bytes = serde_json::to_vec(&body)
            .map_err(|_| StreamError::Protocol("the request body did not serialize".into()))?;
        let source = self.transport.open_source(self.headers.clone(), bytes);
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
            &stream,
            &registry,
            &env,
            &config,
            &mut ctx,
            brain_coder_core::print::PrintMode::Json,
        );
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
        let _ = std::fs::remove_dir_all(&ws);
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
        for wire in [Protocol::OpenAiCompat, Protocol::Anthropic] {
            assert!(
                WireStream::new(wire, transport(&rt, url, addr, fast_limits()), None).is_err(),
                "{} has no encoder yet",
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
}
