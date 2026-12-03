# W3: the local-profile security review (`BRAIN_PROVIDER_LOCAL_PROFILE`)

**Date:** 2026-12-02 · **Round:** rp8-replan · **Status:** SIGNED
(A-RP2, operator, in-session, 2026-12-02). The review was written and
presented before any W3 code existed; the code followed the signature.

**A-RP2, the act being signed (verbatim):** "Admit loopback-only hosts
(`127.0.0.0/8`, `::1`) when `BRAIN_PROVIDER_LOCAL_PROFILE=1`; every
non-local profile's refusal posture is untouched and re-pinned; DNS is
never consulted; userinfo is refused."

## 1. What exists today (W2, the baseline this act changes)

- `brain coder print --live` streams the named wire through
  `src/agentloop/provider_wire.rs`. Its only production constructor is
  `WireEndpoint::screened`: the `provider_http` shape law (https only, no
  userinfo, query or fragment, bounded, no control bytes), then
  `webhook::resolve_and_validate_sink(host, port, false)`: every resolved
  address must be globally routable. Loopback, private, link-local and
  metadata are refused.
- The client is pinned to the validated address set
  (`resolve_to_addrs`), redirects are off (`Policy::none`), ambient proxies
  are off (`no_proxy`), and the response is bounded (4 MiB total, 64 KiB
  per unbroken run, bounded channel, connect/read/total timeouts).
- The loopback witness today runs only through the `#[cfg(test)]`
  constructor `pinned_for_test`. No production path reaches loopback.
- Consequence: no local engine (llama-server, mlx-serve, Ollama on
  `127.0.0.1`) is reachable from the live path. That is the RP8 gate miss.

## 2. The change

One new env var, read in exactly one place (the `coder print --live`
wire construction), and one new constructor beside the production one.

- **Parse.** `config::provider_local_profile()`, the
  `BRAIN_EGRESS_ALLOW_PRIVATE` shape: unset or empty = off, `1` = on, any
  other value refuses the run with the bad value named. No `true`, `yes`,
  or `0`.
- **Constructor.** `WireEndpoint::local_loopback(url)`, used only when the
  profile is on. It accepts a URL only if ALL hold:
  1. scheme is exactly `http://` or `https://`;
  2. no `@` (userinfo), `?` (query), `#` (fragment), `\`, or `%` anywhere
     in the URL; no control bytes or spaces; at most 2048 bytes;
  3. the host is an IP literal, never a name: a dotted quad parsed by
     `std::net::Ipv4Addr` (strict: `127.1`, `0x7f.0.0.1`, `2130706433`,
     `0127.0.0.1` all refused), or a bracketed `[::1]`;
  4. the literal is canonical (re-printing the parsed address gives back
     the same text) and `is_loopback()`: `127.0.0.0/8` or `::1`.
     IPv4-mapped `::ffff:127.0.0.1` is refused (not `is_loopback` in v6);
  5. the port, if present, is decimal digits in `1..=65535`;
  6. a parser-differential cross-check: `reqwest::Url::parse` of the same
     URL must yield the same scheme, the same IP host, the same port, and
     an empty username and password. Any disagreement refuses.
- The endpoint is pinned to exactly that one `SocketAddr`. An IP-literal
  host is never resolved, so **no DNS query is made** on this path.
  `localhost` is a name and is refused, by design: `/etc/hosts` and the
  resolver are not consulted to decide trust.
- `http` is admitted ONLY by this constructor, therefore only for a
  loopback literal. `https` to a loopback literal is also admitted.
- **Dispatch.** Profile on and the URL passes `local_loopback` → that
  endpoint. Otherwise → `WireEndpoint::screened`, byte for byte the W2
  path. So with the profile on, `http://example.com`, `https://10.0.0.1`,
  `https://localhost` and every public host meet exactly the refusals
  they meet today.
- Redirect refusal, proxy bypass, the response bounds, the sampling
  contract and the cancel law are unchanged and apply to the local
  endpoint too.
- **Loud warning.** When the profile is on, the run prints one line to
  stderr before any request: that the local profile is active, that
  loopback http is admitted, and the endpoint's address (never the API
  key). stdout stays the print contract's.
- **Docs.** `docs/configuration.md` gains the env-truth row (the var is
  read with a direct `std::env::var`, so `scripts/env-truth.sh` sees it);
  `docs/cli-reference.md` and the CLI usage text say what the profile
  admits.

## 3. What this does NOT change

- `HttpProvider::new` / `validate_endpoint` (the GDL chat path,
  `BRAIN_GDL_PROVIDER_*`): untouched, still https and public only.
- The webhook and egress screens (`resolve_and_validate_sink`,
  `BRAIN_EGRESS_ALLOW_PRIVATE`): untouched.
- The served kernel (`brain-server` on `127.0.0.1:8765`) does not read the
  var. It is a CLI-run knob, not a server posture.
- No new crate, no new dependency, no change in `brain-coder-core`.

## 4. Threats considered

| # | Threat | Answer |
|---|--------|--------|
| T1 | DNS rebinding: a name that resolves to loopback now, elsewhere later | Names are never admitted by the local constructor; only IP literals. No resolution happens. |
| T2 | `localhost` mapped to a non-loopback address via `/etc/hosts` | `localhost` is refused; the operator writes `127.0.0.1` or `[::1]`. |
| T3 | Parser differential (our parse vs reqwest's) sends bytes to a different host | Strict std parse + canonical-text check + reqwest cross-check (§2 rule 6); `\`, `%`, `@` refused before either parser. |
| T4 | Non-canonical IPv4 (`127.1`, octal, hex, integer) smuggling a non-loopback address | std's parser refuses them; canonical check refuses the rest. |
| T5 | IPv4-mapped / embedded v6 forms (`::ffff:127.0.0.1`, `::ffff:10.0.0.1`) | Not `is_loopback` in v6, refused. |
| T6 | Redirect from the local engine to an external host | Redirects are never followed (W2's `Policy::none`, pinned by `a_redirect_is_refused_and_its_target_never_dialed`). |
| T7 | Ambient `HTTP_PROXY` / `ALL_PROXY` routing loopback traffic off-host | `no_proxy()` on the client (W2). |
| T8 | Credentials in the URL leaking into logs or Host headers | Userinfo refused; `WireEndpoint`'s Debug redacts the URL; the key rides only as a sensitive header. |
| T9 | Cleartext API key over loopback http | Loopback traffic does not leave the host. The key is optional; local engines need none. Accepted risk, stated: another local user able to sniff loopback could read a key the operator chose to send. |
| T10 | Another local process listening on the port (port squatting) | Out of scope for a network screen: the operator names the port. The response is still bounded and parsed fail-closed by the crate's adapter. Stated, not mitigated. |
| T11 | The knob silently enabled by a typo (`true`, `yes`) or disabled by `0` | Only `1` or unset; anything else refuses the run with the value named. |
| T12 | The profile widening the server or other egress | The var is read only by the coder CLI's live-wire construction. A source pin holds exactly one `std::env::var` read of it (in `config.rs`) and forbids its name in `provider_http.rs`, `webhook.rs`, `main.rs` and `server/`; with the profile off, `for_profile` and `screened` refuse loopback as before. |
| T13 | Hostile response from a local engine (huge body, long line, malformed frames) | Unchanged W2 bounds plus the crate's fail-closed adapter (W-L2, W-L3). |

## 5. Tests that ship with the code (red before green where possible)

- Default posture re-pinned: with the var unset, every URL in W2's
  `the_production_screen_refuses_loopback_http_and_userinfo` still refuses,
  plus `http://127.0.0.1` through the dispatch.
- Var set: `http://127.0.0.1:PORT`, `http://127.5.6.7:PORT`,
  `http://[::1]:PORT`, `https://127.0.0.1:PORT` admitted and pinned to the
  exact literal.
- Var set, still refused: `localhost`, `127.1`, `0127.0.0.1`, `0x7f.0.0.1`,
  `2130706433`, `[::ffff:127.0.0.1]`, `[0:0:0:0:0:0:0:1]` (non-canonical),
  `10.0.0.1`, `169.254.169.254`, `192.168.1.1`, `http://example.com`,
  userinfo (`user@`, `user:pw@`), query, fragment, `%`-encoded host,
  backslash, port `0`, port `65536`, non-digit port.
- Var values: `1` on; unset and empty off; `0`, `true`, `yes`, ` 1`
  refuse.
- The GDL path and the webhook screen refuse loopback, and a source pin
  proves the var is read by exactly one `std::env::var` call in `src/`
  (`config::provider_local_profile`), so no other path can see it.
  (Amended at implementation: the parse is a pure function tested over
  its inputs, rather than tests that mutate the process env and race
  the rest of the suite.)
- An end-to-end loopback witness through the PRODUCTION dispatch (not the
  test constructor): one coder turn, exactly one connection, to the named
  literal.
- `cargo deny check` and the gate suite before the commit.

## 6. Finding recorded at implementation (not changed by A-RP2)

The shared shape screen (`provider_http::split_host_port`, used by the GDL
chat path and by `WireEndpoint::screened`) returns an IPv6 host WITH its
brackets (`[::1]`). `resolve_and_validate_sink` cannot parse that as an IP
literal and hands it to the system resolver, which fails after a timeout.
The URL is refused (fail closed), but the production screen consults the
resolver for an IPv6 literal, and a public IPv6 literal can never pass.
The webhook path strips the brackets itself (`webhook.rs:703`). A-RP2
leaves every non-local refusal untouched, so W3 does not change this; it
is named here as a separate follow-up. The local profile's own
constructor parses brackets itself and never reaches the resolver.

**Resolved (2026-12-02, operator OK, a separate commit after W3).**
`split_host_port` now strips the brackets before the address screen, the
same way `webhook::sink_host_port` does, so both callers
(`HttpProvider::new`, `WireEndpoint::screened`) hand
`resolve_and_validate_sink` a bare literal it parses as an `IpAddr` and
validates directly. No resolver call happens for an IPv6 literal.

- **Refusals kept.** Every non-public IPv6 class still refuses, now at the
  address screen instead of after a resolver timeout: `::1`, `::`,
  `fe80::/10`, ULA `fc00::/7` (including AWS IMDS `fd00:ec2::254`),
  IPv4-mapped private and metadata forms (`::ffff:169.254.169.254`,
  `::ffff:10.0.0.1`), and the documentation range `2001:db8::/32`, which
  is in the IPv6 deny table.
- **Posture change (the reason for the operator's OK).** A public IPv6
  literal (for example `https://[2606:4700:4700::1111]`) now PASSES the
  non-local production screen and is pinned to exactly that socket. Before
  this change no IPv6 literal could pass. It gets the same screen a public
  IPv4 literal or a public name already gets: https only, no
  userinfo/query/fragment, every address checked against the deny table,
  no redirects, no proxy. The local profile (A-RP2) is unchanged.
- **Tests.** `provider_http::tests::screen_parses_ipv6_literals_without_the_resolver`
  and `provider_wire::tests::the_production_screen_parses_ipv6_literals_without_the_resolver`
  pin each refusal under 100 ms and the public admission;
  `with_the_profile_off_loopback_is_refused_as_before` has its
  `https://[::1]` case back.

## 7. Residual risk and the reviewer's call

The change admits cleartext http to the local host for one CLI command,
under an explicit opt-in that fails closed on any value but `1`. It
consults no resolver, follows no redirect, and leaves every other screen
exactly as it is. Residual risks are T9 and T10, both local-host
conditions an operator controls.

**Reviewer's recommendation:** sign A-RP2.

**Operator signature (A-RP2):** signed in-session, 2026-12-02 ("Sign
A-RP2"), against the wording at the top of this record.

## 8. Addendum (2026-12-03, rp8-replan W7): a second caller, no new reader

`brain coder bench --arm live` (W7) builds its provider with the same
function `brain coder print --live` uses (`coder_cli::live_wire_provider`,
now `pub(crate)` for that reason). The variable is still read by exactly
one `std::env::var` call (`config::provider_local_profile`), from that one
function, so the source pin in section 5 still holds. What changed is that
two CLI commands now reach it, not one: section 2's "read in exactly one
place (the `coder print --live` wire construction)" stays true of the
place and no longer of the command. The act signed (A-RP2, verbatim at the
top) names no command, and nothing about the screen moved: the same
constructor, the same refusals, the same stderr warning, the same
loopback-literal-only admission. The bench is the use the round's own
runbook names for the profile (`--arm live` against llama-server on
`127.0.0.1`). Recorded here for the operator; nothing new is signed.

