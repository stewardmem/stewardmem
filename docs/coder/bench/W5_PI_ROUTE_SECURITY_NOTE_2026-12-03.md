# W5: the pi-native route's security note (`POST /v1/pi/stream`)

**Date:** 2026-12-03 · **Round:** rp8-replan · **Stage:** W5 · **Status:**
a posture note, not a new named act. It records how the served kernel's
posture changes when the route lands, and why the change stays inside the
loopback law W3 (A-RP2) set. Read beside
`W3_LOCAL_PROFILE_SECURITY_REVIEW_2026-12-02.md`.

## 1. The posture change

Before W5 the served kernel opened no connection to a loopback model
engine. W3's local profile (`BRAIN_PROVIDER_LOCAL_PROFILE=1`) admitted a
loopback literal for ONE CLI command, and its review said the server does
not read that var (T12, held by a source pin).

W5 adds a route the server serves: an authenticated caller posts a
pi-native Context, and the server makes ONE outbound HTTP request to a
local engine and streams the reply back. So the served kernel now can
dial loopback. That is the change this note covers.

## 2. How the route is configured (and what it does NOT read)

- **Its own knob.** `BRAIN_PI_UPSTREAM_URL` (base URL) and
  `BRAIN_PI_UPSTREAM_WIRE` (default `openai-completions`), read in
  `config::pi_upstream()`. The server does not read
  `BRAIN_PROVIDER_LOCAL_PROFILE`; W3's source pin
  (`the_local_profile_is_read_in_exactly_one_place`) is unchanged and
  green, and the route's own source pin forbids the name in
  `agentloop/pi_proxy.rs` and `handlers/pi.rs`.
- **Unset = off.** No URL: every request is `503 pi_upstream_unconfigured`
  after the auth gate. A fresh install serves nothing new.
- **Loopback ONLY, no fallback.** The URL is admitted only through
  `WireEndpoint::local_loopback`, the constructor A-RP2 reviewed: a
  loopback IP literal (`127.0.0.0/8` or `[::1]`), canonical, http or
  https, no userinfo/query/fragment, no `%` or `\`, a parser-differential
  cross-check, pinned to exactly that socket. Names (`localhost`) are
  refused; DNS is never consulted. Unlike the CLI's `for_profile`, there is
  NO fall-through to the public screen: a public https host is refused
  too (`503 pi_upstream_not_loopback`) and never dialed.
- **No self-loop.** `pi-native` is refused as the upstream wire.

## 3. What the route does and does not do

- It is a MODEL PROXY. Tools ride to the engine as definitions; the
  engine's calls ride back as `toolcall_*` events; the CLIENT runs its own
  tools. The route holds no tool registry, workspace, executor, process
  spawn or store handle; a source pin
  (`the_route_has_no_tool_execution_surface`) forbids them, and an
  end-to-end pin proves a tool-call reply makes exactly one upstream
  request and produces no tool result.
- It reads and writes no store, so it writes no audit row (no write
  exists to audit; the `/chat/turns` precedent, which audits only its
  persisted turns).
- It ignores the client's sampling options: the kernel's sampling
  contract (`SamplingContract::DECLARED`) is stamped on the upstream body
  at the W2 send seam.
- It forwards the client's `modelId` (bounded: 256 bytes, no control
  characters). On a multi-model engine (Ollama) this lets an
  authenticated caller pick among models already installed there; it
  cannot install one.

## 4. Threats

| # | Threat | Answer |
|---|--------|--------|
| P1 | SSRF: a caller steers the server's request to another host | The caller names no URL. The upstream is the operator's env knob, admitted only as a loopback literal. |
| P2 | The operator points the knob at a public or private host by mistake | Refused at request time with a named 503, never dialed (pinned for a name, a private literal, a public https host, userinfo, a non-canonical literal). |
| P3 | DNS rebinding / `/etc/hosts` | Names are never admitted; no resolver call is made (A-RP2's T1/T2). |
| P4 | Unauthenticated use of local compute | The route sits behind the normal auth middleware and RBAC: `Read` on `global`, the `/chat/turns` posture. Pinned: no token and a wrong token are 401 and nothing is dialed. |
| P5 | Large request bodies | The shared 1 MiB request cap (`config::MAX_REQUEST_SIZE`) covers the route; pinned 413. The crate's decode refuses any shape the port cannot hold (`400 pi_request_invalid`). |
| P6 | Large or hostile engine replies, and output amplification | W2's bounds on the upstream: 4 MiB per response, 64 KiB per unbroken line, connect/read/total timeouts, a bounded channel; the crate's adapter parses fail-closed. The encoder never repeats `partial` on deltas (gjc's quadratic framing is off), but `partial` still rides every block boundary, so a reply of many small blocks emits more than it read: the route caps what ONE stream may emit at 16 MiB and then ends it with a fixed `error` terminal (pinned). |
| P7 | Resource exhaustion by many streams, or a client that stops reading | At most two streams run at once; a third is `503 pi_upstream_busy` (no queue; the slot is taken before any client is built). Every frame send has a 30 s deadline: a client that holds the connection open but stops reading is treated as gone and its slot is released (pinned). The whole pull has a 660 s wall clock, after which the stream ends with a fixed `error` terminal (pinned). The cap is global, not per caller: two legitimate long streams fill it. |
| P8 | A client that hangs up mid-stream | The next frame send fails, the pull stops, the byte source drops, and W2's cancel law closes the upstream request. Pinned at unit level (`a_closed_channel_stops_the_pull`). Limit: the hangup is seen at the NEXT send, so during a long prefill (no frames yet) the slot is held until the engine's first byte or W2's 120 s read timeout. |
| P9 | Hostile text in the reply (bidi, zero-width, control bytes, fence literals, script elements) | Every string of every emitted frame, object KEYS included (a tool call's `arguments` object carries the model's keys), passes `sanitize_read` after the JSON is decoded, so an escape like `\u003c` is screened as the character it means. `toolcall_delta` frames are not emitted at all: their `delta` is raw JSON text whose escapes the screen cannot see, and the pi-native client takes each call whole from `toolcall_end`. Pinned. Limitation: a construct split ACROSS two text deltas is screened per delta; the accumulated `*_end`/`done` content is screened whole. A client that concatenates raw deltas and renders them should re-screen. |
| P10 | Engine error prose leaking to the caller | An upstream failure becomes an `error` event naming its class only (the crate encoder's law). Pinned. |
| P11 | Redirect or ambient proxy moving the request off-host | Unchanged W2 client: no redirects, `no_proxy`. |
| P12 | Port squatting on the engine's loopback port | As A-RP2's T10: the operator names the port; replies are bounded and parsed fail-closed. Stated, not mitigated. |

## 5. A limit the operator should decide on

The read seam is a RENDER screen. On a model proxy it also runs over tool
call arguments, which the client executes: it removes elements such as
`<script>`, `<button>`, `<input>`, `<form>`, `<img>`, `<svg>`, `<style>`,
`on*` attributes, `\r`, and rewrites `[x](y)` to `x`. So a model asked to
write an HTML, JSX/TSX or Svelte file, or markdown with links, through this
route gets those bytes changed before the client writes them. The route
keeps the law as written ("every emitted text field passes
`sanitize_read`") and states the cost here. It does not affect the bench as
planned: the bench arms speak llama-server's own routes and gjc talks to
its engine directly; this route serves the pi-native wire's round trip.
The alternative (tool arguments byte-faithful under an `untrusted` label,
the `/export` precedent) is a change to that law and is the operator's
call, not this stage's.

## 6. Pins that ship with the route

`src/agentloop/pi_proxy.rs` unit tests (frames, read seam, error
terminal, missing terminal, closed channel, a client that stops reading,
the wall clock, the byte budget, tool arguments screened after decode with
keys, usage after the terminal, decode refusals, loopback-only admission,
knob parse, the no-tool source pin) and `tests/pi_route_pins.rs` through the composed router
(unconfigured, non-loopback never dialed, pi-native upstream refused, auth
gate, body bound and bad body, the round trip read back by the crate's
pi-native client, and the tool-call model-proxy law). The route tables
(`OPENAPI_ROUTES` 233 → 234, `AUTHZ_GATES` 222 → 223) move in
`tests/clean_cycle_pins.rs` with the round named.

## 7. Residual risk

The server can now dial one loopback socket the operator named, for an
authenticated caller, under the same literal-only screen A-RP2 signed.
Nothing new reaches beyond the host. Residual risks are P8's prefill window,
P9's per-delta limitation, P12, and §5's tool-argument rewriting, all
stated.
