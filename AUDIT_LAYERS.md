# Audit Layer Map: brain-server

**Purpose:** categorize every tracked surface of this repo by software layer,
security layer, trust boundary, data lifecycle stage, and audit dimension, so
a deep audit can be executed section by section with no file, route, env var,
feature flag, binary, or process left unassigned. This file is the map, not
the audit. It asserts no bug and clears no bug. Each section below states
what to prove, which bug classes to hunt, and how.

**Companions (do not duplicate, do read):**

| Doc | Role | Why it is not enough alone |
|---|---|---|
| `AUDIT.md` | Findings register, per pass, with dispositions | Historical record. Tells you what was found, not what surface remains unexamined. |
| `SECURITY.md` | Controls, release ledger, known ceilings | Claims mapped to releases. A claim is a hypothesis to re-verify, not evidence. |
| `THREAT_MODEL.md` | STRIDE model, system boundaries | STRIDE covers one dimension (D-list below), not architecture or lifecycle. |
| `docs/OWASP_AGENTIC_2026.md` | OWASP Agentic / LLM classes, ATLAS mapping | LLM layer only. Web, host, crypto, and data-rights classes live elsewhere. |
| `docs/trust/proof-map.md` | Control to live `curl` proof | Proves listed controls run. Proves nothing about unlisted surfaces. |

**Stamp:** this map describes release **v1.29.52**, commit `ce6b89cd`
(§7a surfaces audited first). **v1.29.53 note (2026-12-08):** the dependency
refresh (`4ddaff9b`) ROLLED BACK to the v1.29.51 runtime stack — ort rc.13,
fastembed 7.1.0, rusqlite 0.42.0, model2vec-rs 0.5.1, chrono in the search
path — after rc.15's CoreML-default EP broke the recall budget on macOS
(the rollback stayed local and never released). **Re-cut note (2026-12-09):**
the full edge set re-lands WITH the answer — every ONNX session pinned
`AutoDevicePolicy::PreferCPU`, the golden fixture anchored to the shipped
embedder bytes, `scripts/ranker-canary.sh` gating any future lock movement,
and a boot probe naming a store/binary space mismatch. No surfaces moved:
every route, handler and guard in this map stands; only the dependency
layer under `search::rerank`, `screen::onnx`, `embed::neural` and the pool
changed, and the §7a audit order is unchanged.
(2026-12-07). Every count below was derived at that commit by the commands in
Appendix A; none is hand-typed. Counts are starting values only. Re-derive at
audit start; if a count moved, the map is stale and the diff is the first
audit input. Same stamp policy as `SECURITY.md`: a stamp N releases behind
HEAD is itself a finding (D18).

**What changed since the previous stamp (1.29.51 line, `c981e80a`):** the
loop-hardening round shipped as v1.29.52. Deleted: `src/agentloop/services.rs`,
`src/workflow/decide/{router,lang,presets}.rs`, `src/workflow/{driver,
entitlement,interview,recall,session}.rs`,
`src/workflow/harness/models/decide_adapter.rs`. Added surfaces: the gjc
sandbox, the coding-run concurrency caps, the session label cap, `tool_call`
arguments on the coding stream, the GDL case route's timeout, wall cap and
cancellation, diff screening before a change set is filed, proposal worktree
expiry, and `BRAIN_PROVIDER_LOCAL_PROFILE` restricted to loopback. Section 7a
lists each with its code, route, test and failure mode.

**Out of scope for this map:** private repos (engine IP, customer domain
assets). Never copy their content here. This repo is public.

---

## 1. How to use this map without missing anything

### 1.1 The completeness contract

An audit using this map is complete only if all of these hold. "We looked at
`src/`" fails items 1 to 9 by construction.

1. **Every tracked file is assigned** to exactly one primary section (S1 to
   S29), plus any number of dimension tags. Untracked and generated material
   goes to S29 explicitly, never silently ignored.
2. **Every route is accounted:** one row per registered route (278 `.route(`
   sites at stamp time; 251 unique paths by the brief's count; reconcile the delta,
   it is usually method or nesting duplication, and the reconciliation itself
   is audit evidence). Each row: handler, service core, authorize call,
   audit event (or justified read-only exemption), wire contract entry.
3. **Every env var is accounted:** 168 distinct `BRAIN_*` tokens in `src/` +
   `crates/` at stamp time (167 in `src/` alone, the brief's scope). The grep
   counts tokens, not variables: at least two (`BRAIN_CODER_`, `BRAIN_UN`) are
   comment fragments, so reconcile the list before using it. Each row: parser, default, fail-closed or
   fail-open, documented where, tier-gated or not. Unknown values must refuse
   boot where the code claims fail-closed (loom, capacity).
4. **Every feature flag is built and audited:** 12 flags in root `Cargo.toml`
   (`bench`, `cascade-bench`, `migrate`, `compliance-pack`, `connector-github`,
   `connector-crm`, `multivec`, `injection-classifier`, `neural-embed`,
   `loom`, `rerank-tier`, `otel`). Code behind a flag that CI never builds is
   unaudited code by definition (D18). `multivec` is a declared no-op today;
   that is a finding shape to note, not a section to skip.
5. **Every binary is accounted:** 11 in `src/bin/` plus `tools/signal-gateway`,
   plus the Tauri shell binary, plus Swift executables. Each gets its own
   entry-point review: argv/env parsing is an attack surface.
6. **Every table is accounted:** 94 `CREATE TABLE` sites in `src/migration.rs`
   at stamp time, plus per-crate DDL in crates (S6). Each table: columns
   holding user text, PII class, tenant/domain keying, indexes, migration
   path from the oldest supported schema, erase path (forget/shred).
7. **Every write is accounted:** transaction + authorization + audit event +
   screening, in that commit. Repo law (AGENTS.md): handlers are adapters,
   SQL lives in service cores, every write audits inside its own transaction,
   `let _ =` on a write is forbidden, every emitted text field passes
   `sanitize_read`. Each law becomes a grep + a sampled manual trace (S7).
8. **Every external process is accounted:** sidecars and executors (GJC, AFM
   bridge, MLX, Apple FM, docling, GLM-OCR, embeddings, rerank, injection
   classifier). Each: how launched (argv construction), sandbox, env scrub,
   output validation, timeout/kill, failure mode (fail-open is a finding).
9. **Every model path is accounted:** where bytes enter a model, where model
   output returns, what egresses, what is pinned by digest. Two known local
   writer tiers and one optional network lane at stamp time per `SECURITY.md`;
   re-derive, do not trust the sentence.
10. **Every client is accounted:** served frontend, OpenClaw plugin, Tauri
    shell, two Swift shells, MCP. Wire parity is checked per client (D11),
    not assumed from one client passing.

### 1.2 Reading the tags

Each section carries four tags. Use all four; any one alone creates blind spots.

- **A = architecture layer** (where the code sits, A0 to A9, Section 2).
- **B = security layer** (concentric control, B1 to B10, Section 3).
- **C = data lifecycle stage** (C0 to C8, Section 4).
- **D = audit dimensions** (bug taxonomies applied to the section, D1 to D19,
  Section 5). Dimensions are orthogonal: the same file is audited once per
  dimension that plausibly touches it. That matrix is the work plan.

Priority in each section table: **P0** = internet- or agent-reachable, or
writes, or decides promotion; **P1** = authenticated-reachable or integrity
bearing; **P2** = operator-local, read-only, or test-only. Priority sets
order, never inclusion.

---

## 2. View A: software layers (vertical stack)

Bottom to top. A bug at a lower layer invalidates assurances at every layer
above it; audit bottom-up for trust, top-down for reachability.

| ID | Layer | Anchor paths | Trust note |
|---|---|---|---|
| A0 | Host / OS / process | `deploy/`, `Dockerfile`, `docker-compose.yml`, `scripts/install-service.sh`, launchd `com.brain.server`, systemd unit, entitlements plists | Assumed trusted only if file perms and supervision prove it (S1). |
| A1 | Build / supply chain | `Cargo.toml` x workspaces, `deny.toml`, `sbom/`, `.github/`, `scripts/release*`, vendored code | Everything above inherits this layer's integrity (S2). |
| A2 | Pure cores (no IO) | `crates/brain-*-core/`, `brain-engine-sdk`, `brain-evidence-core`, `legal-rules-db`, `gold-sets` | Purity is the security claim: no clock, no net, no SQL of their own, no tx (S4). |
| A3 | Kernel singletons | `src/*.rs` top level (71 files), `src/lib.rs`, `src/main.rs` (wiring only, <=300 lines law) | Config, screening, crypto-adjacent helpers live here (S3, S5, S16, S17). |
| A4 | Persistence | `src/migration.rs`, `src/pool.rs`, sqlite-vec registration, per-domain DBs, backups | Plaintext-on-disk ceiling lives here (S6, S18). |
| A5 | Service cores (SQL home) | `src/service/**` (41 files) | Handlers must not contain SQL: `no_sql_in_handlers_enforced` (S7). |
| A6 | Domain / workflow | `src/workflow/**` (85 files, largest area), `src/agentloop/**` (19 files) | Decision law, evidence gates, agent execution (S8, S10). |
| A7 | Transport / edge | `src/server/**`, `src/handlers/**` (58 files), `src/assets/**`, SSE | First code an attacker touches (S13). |
| A8 | Integrations | `src/connector/**`, `src/webhook.rs`, `tools/**` (205 files) | Remote systems' data enters trust here (S20). |
| A9 | Clients | `plugin/**`, `shell/**`, `shell-macos/**`, `shell-macos-mlx/**`, MCP bin | Model- and memory-shaped output rendered here (S22 to S24). |

Cross-cutting areas that do not sit in the stack: configuration/secrets (A0+A3,
S3), audit/observability (A3+A5, S17/S26), compliance/lifecycle (A4+A5+A6,
S18), tests/evals/fuzz (all layers, S27), docs/wire truth (all layers, S28),
generated/vendor/model artifacts (A1 bucket, S29).

## 3. View B: security layers (concentric controls)

Outer to inner. An attacker must defeat each; an auditor must verify each
independently, because inner layers must not assume outer ones held.

| ID | Control layer | Primary anchors | Failure shape |
|---|---|---|---|
| B1 | Network edge | reverse proxy assumption, bind address, CORS, rate limits, `src/http_limit.rs` | Loopback assumption violated by a bind/config change (S13, S3). |
| B2 | Transport | TLS termination (operator), loopback HTTP, SSE channel, WebSocket-free design | Plain HTTP opt-in abuse; SSE streams outliving revocation (S13, S14). |
| B3 | AuthN | `src/auth/**` (JWT/JWKS/revocation), opaque operator token, `src/testkeys.rs` | Forged/expired token accepted; test keys reaching prod (S14). |
| B4 | AuthZ + tenancy | `src/authz/**`, `src/role.rs`, `src/server/router/route_guards.rs`, domain keying | BOLA/IDOR across tenants or domains; empty-scope superuser (S15). |
| B5 | Input screening | `src/screen.rs`, `src/fence.rs`, `src/strip_invisible.rs`, injection classifier (feature) | Untrusted text reaching model, store, or renderer unfenced (S16). |
| B6 | Decision gates | human gate (`src/service/gate.rs`, `src/workflow/gdl.rs`, create loop), HITL approvals | Auto-promotion without approval; gate bypass via alternate route (S8, S9). |
| B7 | Agent/tool containment | `src/agentloop/**`, engine SDK sandbox/capability, executor cores | Excessive agency: shell/fs/net from model output (S10). |
| B8 | Data protection | `src/pii_mask.rs`, `src/vault.rs`, backup sealing, `sanitize_read` on emit | PII in logs/traces/audit text; erased data surviving in backups (S16, S18). |
| B9 | Audit + integrity | `src/audit/**`, `src/anchor.rs`, hash chain, `src/provenance.rs`, `src/otel.rs` | Write without audit; chain forgeable with host-held key (known ceiling, S17). |
| B10 | Lifecycle enforcement | forget/shred/purge/retention/legal-hold precedence (`src/service/**`, S18) | Erasure silently overridden by hold/consolidation/backup paths. |

## 4. View C: data lifecycle stages

Follow one malicious or sensitive datum through all nine stages. A control
checked at only one stage is a bypass waiting for the other eight.

| ID | Stage | Anchors | Core question |
|---|---|---|---|
| C0 | Authored elsewhere | humans, agents, connectors, webhooks, imported files/packs | Who asserts this text, under what credential? |
| C1 | Ingest + screen | `src/handlers/ingest.rs`, `src/ingest_document.rs`, `src/service/ingest.rs`, `screen.rs` | Screened before store? Sized, typed, fenced? |
| C2 | Store + embed | `src/chunker.rs`, `src/embed.rs`, `src/search/**`, `crates/brain-code-core` | Chunk boundaries, embedding provenance, tenant keying. |
| C3 | Recall + rank | `src/service/recall.rs`, `src/search/{query,rerank,packing,graph_ppr}.rs` | Can stored text steer rank (poisoning) or leak across domains? |
| C4 | Decide / gate | `src/workflow/gdl.rs`, `src/workflow/create/**`, `src/workflow/decide/**`, `src/service/gate.rs` | Evidence verified by hash/citation before promotion? |
| C5 | Act / deliver | `src/agentloop/**`, `src/workflow/delivery*.rs`, connectors | Tool calls validated, budgeted, approved before first write? |
| C6 | Audit + observe | `src/audit/**`, traces, metrics | Is the act reconstructable without leaking content? |
| C7 | Maintain | consolidate, decay, supersede, reindex (`src/service/lifecycle/**`) | Maintenance cannot resurrect erased or held data. |
| C8 | Erase / export / restore | forget, shred, DSAR, backup, restore, domain export/import | Erasure is total (incl. WAL, backups, vec tables) or it is a lie (S18, S19). |

## 5. View D: audit dimensions (apply to every section)

Each dimension: what counts as a bug, and the cheapest decisive check.
Section tables reference dimensions by code; check all referenced ones.

| ID | Dimension | Bug = | Decisive checks |
|---|---|---|---|
| D1 | AuthN/AuthZ/tenancy | Wrong principal, missing authorize, scope confusion, cross-domain read/write | Route-to-authz matrix (S15); empty-scope and `None`-principal behavior pinned by test, re-read the test. |
| D2 | Injection (all dialects) | SQLi, command injection via sidecar argv, path traversal, SSRF, template/markdown XSS, prompt injection, secondary injection via recalled/tool text | Parameterization census in service layer; argv construction audit (S21); render-path audit (S23, S25); fence coverage on every model-bound string. |
| D3 | Confidentiality / secrets | Secret in source, log, trace, error, audit text; token in URL; key file perms | `scripts/secrets-truth.sh`; grep for token shapes in tests/fixtures; file-mode check on secret files (0600 law). |
| D4 | Integrity / provenance | Stored text altered, citation forged, audit row edited, model swapped | Hash/citation verification path read end-to-end (S8); pin/digest enforcement (S11); chain verify on a tampered copy. |
| D5 | Availability / resource bounds | Unbounded size, count, time, fan-out; panic on adversarial input; lock held over IO | Size-limit census per endpoint; budget arithmetic (`fuzz_budget_predicate`); timeout presence on every network/sidecar call. |
| D6 | Cryptography | Weak/wrong primitive use, unverified JWT alg/kid, HMAC key misuse, unsigned artifact accepted | JWT verify path (S14); signature verify before install/exec (S19, S2); RNG source census. |
| D7 | Input validation / parsing | Parser differentials, integer overflow, recursion, decompression bombs, malformed corpus JSON accepted | Fuzz targets mapped to parsers (S27 lists gaps); bounds on every deserialized field that indexes or allocates. |
| D8 | LLM / agent safety | Prompt injection, memory poisoning, tool misuse, excessive agency, silent egress, output rendered raw | OWASP LLM + Agentic lists pinned to code paths (S10, S11, S16); egress inventory: every outbound HTTP caller listed with its trigger. |
| D9 | Privacy / data-rights correctness | Erasure incomplete, hold vs erase precedence wrong, export over-broad, retention never fires | Lifecycle precedence table traced in code (S18); erased-string grep across DB, WAL, backups, vec index after a drill. |
| D10 | Decision correctness / determinism | Evidence arithmetic wrong, calibration drift, rank nondeterminism, temporal/version errors | Pure-core property tests (S4); replay/golden tests (S27); saturating-arithmetic census on budget/score math. |
| D11 | Wire contract drift | Router vs `openapi.yaml` vs plugin vs shell `schema.d.ts` vs Swift wire vs docs disagree | `scripts/docs-truth.sh` (HIGH = route in one source only); generated-client regeneration diff (S23). |
| D12 | Error handling | Fail-open, swallowed write errors, info-leaking errors, panics across FFI/thread boundaries | `let _ =` census on writes; error-taxonomy test; every `unwrap`/`expect` reachable from input traced. |
| D13 | Concurrency / transactions / TOCTOU | Gate approves recalled-then-erased content; audit outside tx; SSE outlives revocation; domain switch mid-request | Tx-boundary trace per write (S7); lock-discipline pins re-read (S26); race drills in `tests/` (S27). |
| D14 | Supply chain | Unpinned or typosquat dep, model fetched without digest, sidecar binary unprovenanced, vendored code unreviewed | Lockfile coherence per workspace (S2); `cargo audit`/`deny`; model manifest vs loaded bytes (S11). |
| D15 | Host / OS boundary | Sandbox escape, symlink follow, world-readable secrets, entitlement over-grant, service runs as root | Entitlements/capabilities diff (S1, S23); path canonicalization census (S19, S21). |
| D16 | Client rendering safety | Memory/model text to `innerHTML`, markdown/mermaid XSS, SW cache poisoning, token stored in webview storage | Render sinks census (S23 to S25); CSP headers on served assets; SW update path. |
| D17 | Observability / forensics | Missing audit event, trace carrying PII/prompt text, alert never fires, logs forgeable position | Write-to-audit census (S17); trace payload sampling against B8. |
| D18 | Truth / drift / dead code | Docs claim a control code lacks; env/flag undocumented; feature never built in CI; stale marker (the brief's stale-marker probe flags 2 living docs at stamp) | `scripts/repo-brief.sh`, `docs-truth.sh`, `env-truth.sh`, `badges.sh --verify-count`; CI matrix vs feature list. |
| D19 | Performance envelope | Jetson/desktop/enterprise tier violated; unbounded fan-out (`loom` law); rerank/neural tier silently heavy | Capacity profile trace (S3, S26); `loom_preserves_fused_ranks` invariant re-verified after any fan-out change. |

## 6. View E: actors and trust boundaries

| ID | Actor | Reaches | Assumed trust | Audit implication |
|---|---|---|---|---|
| E1 | Remote network caller | S13, S14, S15, S26 | None | Everything at B1 to B4 is suspect until proven. |
| E2 | Authenticated tenant principal | S9, S13, S15, S18 | Own-domain data only | D1 is the whole game here: BOLA between domains/tenants. |
| E3 | Operator / admin (local) | S3, S6, S19, S21 | High, but fallible | Operator mistakes must fail closed (bad env refuses boot). |
| E4 | Agent / coding engine (incl. subagents) | S10, S11, S20 | None over host; outputs are untrusted input | Treat every engine emission as E1 input (B7). |
| E5 | Model provider output (local tiers + optional lane) | S11, S16, S23, S24 | None | Output handling (D8/D16) applies even when the model is "ours". |
| E6 | Webhook / connector upstream | S20, C0 | None until signature verified | Signature checks precede all parsing of body semantics. |
| E7 | Local filesystem attacker (stolen disk, other local user) | S6, S18, S19 | Bounded by disk encryption + perms | Known ceilings apply; verify the ceiling is the only exposure. |
| E8 | Supply-chain author (dep, model, sidecar binary) | S2, S11, S12 | None | Provenance or it does not ship (D14). |
| E9 | Sidecar subprocess (docling, OCR, GJC, AFM/MLX bridges) | S12, S10, S11 | None over its inputs | argv/env/output all hostile-input surfaces (D2, D15). |
| E10 | The repo itself (docs, tests, fixtures) | S27, S28 | None | Tests and docs can pin a bug as law; fixture secrets leak. Audit them too. |

## 7. Section catalogue (S1 to S29)

Format per section: paths and size at stamp time, tags, P0 bug classes with
dimension codes, invariants to prove, method. File counts re-derive cheaply:
`git ls-files <path> | wc -l`.

### S1. Host, OS, deployment, process supervision

Paths: `deploy/` (8 files: install/uninstall, systemd unit, tier envs,
clean-cycle check), `Dockerfile`, `docker-compose.yml`, `scripts/install-service.sh`,
`scripts/release-app-sign.sh`, `scripts/release-app-store.sh`,
`scripts/gjc-entitlements.plist`, `scripts/gjc-sidecar.sh`, `scripts/seal-gjc-in-app.sh`,
shell entitlements/Info.plist files, Gatekeeper provenance note in AGENTS.md.
Tags: A0, B1/B2, E3/E7. P0: service binds beyond loopback by default or by env
accident (D1, D15); secret/env files world-readable (D3); copied binary killed
or, worse, run unsigned (D14, D15); systemd/launchd unit grants excess rights
or `KeepAlive` resurrects a compromised config (D15).
Invariants: default bind is loopback; install strips quarantine and verifies
the binary it installs; tier envs (`deploy/tiers/t1..t4.env`) map to capacity
profiles with no silent escalation; removal actually removes supervision.
Method: read units as an attacker with E3-lite rights; boot each tier env
shape in a scratch HOME; diff entitlements against the minimum the binary uses.

**AUDIT_LAYER_1 S1 additions (2026-12-19; register `AUDIT.md`, rows `S1A-nn`).**
Surfaces the list above missed, and the bug classes the first pass found. Each
fixed row joined here in the commit that fixed it.

- Paths not listed above: `scripts/seal-talk-in-app.sh`,
  `scripts/stage-metallib-bundle.sh`, `.dockerignore`, `scripts/gen-model-manifest.sh`,
  `scripts/tools-pkg/build-tools-pkg.sh`.
- A set-but-blank token source is an operator-error shape, not "no auth": both
  blank branches of `auth_token_misconfigured` must sit before anything that
  reads a blank value as unset (`src/config.rs`; pin
  `a_blank_token_source_refuses_instead_of_disabling_auth`). D1, D12.
- The image's build context: every path dependency, every `[patch]` directory
  and every file the binary `include_str!`s from outside `src/` must reach the
  builder stage, and `.dockerignore` must hide none of them. The image could
  not build at all and no workflow builds it; `docker build` itself is owed on
  a docker host (`Dockerfile`, `.dockerignore`; pin
  `the_docker_build_context_carries_everything_the_binary_reads`). D14, D18.
- The compose file publishes the kernel on the host loopback unconditionally:
  under the `sso` profile anything on the host reaches it beside the proxy. A
  service that binds beyond loopback names an auth source (the kernel refuses
  the bind otherwise), and the SSO edge's email domains are `:?`-required
  (`docker-compose.yml`; pin
  `the_compose_defaults_boot_authenticated_and_say_where_the_server_listens`).
  D1, D18.
- `deploy/install.sh`: its stop must match the INSTALLED binary path (the one
  the unit runs), anchored so `brain` does not name `brain-server`. A stop
  that matches only the source tree replaces the binary under a live kernel.
  Its two operator paths reach `sed` and `install -d`, so they are validated
  before anything is written. (Pins
  `s1_the_install_stop_matches_the_installed_binary`,
  `s1_install_refuses_a_path_it_would_corrupt_or_reown`.) D12, D15.
- The morning check (`deploy/clean-cycle-check.sh`) runs as root against a
  stopped store. Its own `sqlite3` reads create a `-wal`/`-shm` pair owned by
  the caller, which the service user cannot write; and its pass line told the
  operator to record an anchor line it had just deleted. The pair is handed to
  the store's owner and never deleted; the line is printed. The step compares
  nothing: `brain anchor` without `--verify` is a fingerprint, not a check.
  (Pin `s1_the_morning_check_shows_the_anchor_and_leaves_the_store_writable`.)
  D5, D17.
- Carried from the same pass, named so the next one does not re-discover
  them (rows in `AUDIT.md`): the clean-shutdown stamp is written on every
  stop, crashes included, so the morning check's third question cannot fail
  (S1A-10); a blank `AGENT_TOKEN_FILE=` reads as unset and the legacy
  second-token rule takes over (S1A-02); the store edition's kernel listens
  on `127.0.0.1:18765`, the repo's documented drill port (S1A-18);
  `install-service.sh` runs no `codesign --verify` on the kernel or the CLIs
  it lands (S1A-19); the seal scripts pipe `codesign` into `grep -q` under
  `pipefail` (S1A-20); `uninstall.sh` and the morning check hardcode the
  default paths (S1A-12).
- Two invariants above read stronger than the tree. "Install … verifies the
  binary it installs": on macOS the installer re-signs ad-hoc and runs
  `codesign --verify` on the app alone, and checks a minisign signature only
  when `BRAIN_RELEASE_PUBKEY` is set; `deploy/install.sh` installs the local
  build and verifies nothing. "Tier envs map to capacity profiles": the four
  files carry posture flags and no capacity key; each boots. D14, D18.
- A pin can state a law and read the wrong file: the R48 stop pin reads
  `clean-cycle-check.sh` as "the stop" (E10). When a control is said not to
  be able to fail, read the pin's inputs before trusting its green.

### S2. Build, supply chain, release provenance

Paths: root `Cargo.toml`/`Cargo.lock`, `crates/Cargo.toml`/`Cargo.lock`,
`fuzz/Cargo.toml`, `tools/signal-gateway/Cargo.toml` (+ vendored
`vendor/presage-store-sqlite`), `shell/src-tauri/Cargo.lock` and manifests,
`plugin/package.json`/`shell/package.json` (+ lockfiles), Swift `Package.swift` x2
(+ `Package.resolved`), `deny.toml`, `clippy.toml`, `.lipstyk.toml`, `sbom/`
(75 files), `brain-server.cdx.xml`, `scripts/sbom.sh`, `scripts/stage-sbom.sh`,
`scripts/check-dist-sbom.sh`, `scripts/release*.sh` (chain, notes, page, sign,
watch), `scripts/badges.sh`, `.github/workflows/` (9: ci, codeql, docs, fuzz,
plugin, release, shell, shell-macos, shell-macos-mlx), `.github/actions/`,
`scripts/gen-model-manifest.sh`, `LICENSES.md`, `NOTICE`.
Tags: A1, B9 (provenance), E8. P0: lockfile incoherence across workspaces
(the rusqlite/r2d2_sqlite coupling in Cargo.toml is the worked example; audit
every such comment as a claim) (D14); tag-triggered release publishing a SHA
the public matrix did not pass (release law in AGENTS.md) (D14); SBOM not
matching the built artifact (D14, D18); CodeQL/fuzz workflows present but
non-blocking or not running on the classes in S27 (D18); vendored `[patch]`
entries unreviewed (D14).
Invariants: v* tag is the only publish trigger; private Actions disabled is
compensated by the tag gate; `cargo audit` and deny policy run on the same
lockfile that ships; model manifest digest equals loaded model digest (S11).
Method: rebuild from a clean checkout per workspace; diff SBOM vs lockfiles;
trace one release end to end (tag to artifact to signature to updater, S23).

### S3. Configuration, capacity profiles, feature flags, secrets at boot

Paths: `src/config.rs` (4,313 lines), `src/capacity.rs`, `src/secret_file.rs`,
`src/secrets.rs`, `src/testkeys.rs`, `deploy/tiers/*.env`, feature table in
root `Cargo.toml`, `scripts/env-truth.sh`, `scripts/secrets-truth.sh`.
Tags: A0/A3, B1, E3. P0: env parsed fail-open where fail-closed is claimed
(D12); stale env names still read or documented somewhere (the brief's
stale-marker probe flags 2 living docs at stamp; disposition each) (D18); test keys usable outside tests
(D3, D6); secret file accepted with loose perms or via symlink (D15); capacity
tier misread escalating memory/network exposure (D19); any of 12 feature flags
changing a security default silently (D18).
Invariants: unknown enum-like values refuse boot; CORS `*` stripped at the
choke point (historical G4, re-verify); each env name in the census has
exactly one parser and one documented default; `BRAIN_CODING_PROJECTS` is
today the only registration path for coding projects (AGENTS.md open
commitment: no Settings entry), so its parsing is a P0 trust decision;
`BRAIN_PROVIDER_LOCAL_PROFILE` accepts only `1` or unset and any other value
is an error (`src/config.rs:1199`), and when on it admits only a canonical
loopback IP literal, never a hostname (S11); `BRAIN_PROPOSAL_TTL_SECS`
(default 604800) falls back to the default on a non-positive value, which is
fail-safe for proposals but sets how long a coding worktree can sit on disk
(S10).
Method: generate the env census from source (Appendix A), diff against docs
(`env-truth.sh`); boot-matrix over tiers x profiles x features with hostile
values for the security-relevant subset.

### S4. Pure domain cores (`crates/`)

Paths (17 crates + 2 support): `brain-engine-sdk` (policy vocabulary, host
seam, sandbox/capability/trust types), `brain-evidence-core` (byte-range
citation to verdict) , `brain-code-core` + `brain-code-vec0` (code index),
`brain-coder-core` (the native coding loop; consumed by `src/agentloop/`,
`src/coder_cli.rs`, `src/coder_bench.rs` and `src/config.rs`, while the
root `Cargo.toml` comment still calls it consumer-less and machete-ignored: a
D18 drift to disposition),
`brain-consensus-core`, `brain-delivery-core`, `brain-executor-core`,
`brain-evolve-core`, `brain-scaffold-core`, `brain-aftersales-core`,
`brain-care-core`, `brain-interview-core`, `brain-troubleshoot-core`,
`legal-rules-db`, `gold-sets`, `brain-fuzz`. 422 tracked files, ~51,669 LOC
(source only; `crates/target/` is S29).
Tags: A2, B6/B7, E4. P0: a core grows IO, clock, network, SQL DDL, or its own
transaction, breaking the "server owns the transaction, core owns the law"
split (D4, D13); two implementations of the same verdict (e.g. citation
validity) diverge (D10); SDK capability/sandbox types are advisory and a host
adapter ignores them (B7) (D8); scaffold store SQL on caller connection
escapes the caller's transaction (D13).
Invariants per crate (from Cargo.toml contracts, re-verify in source): zero
DDL where claimed, zero transactions where claimed, no model/network path
where claimed, deterministic outputs for identical inputs.
Method: per-crate dependency and side-effect census (`grep` for net/clock/fs
APIs); consume each core through its server call site and trace one hostile
input end to end; check `tests/*_source_pins.rs` style guards actually pin
the claim (a pin that reads a comment is not a pin).

### S5. Kernel singletons (`src/*.rs` top level)

Paths: 71 files. Grouped assignment (every file named once):

- Runtime/config: `main.rs` (wiring law), `lib.rs`, `config.rs` (S3),
  `capacity.rs`, `concurrency.rs` (S26), `loom.rs` (S26), `pool.rs` (S6),
  `storage_layout.rs` (S6), `store_key.rs` (S17), `testkeys.rs` (S3/S14).
- Screening/emit: `screen.rs`, `fence.rs`, `strip_invisible.rs`,
  `pii_mask.rs`, `hygiene.rs` (S16), `doc_corrector.rs` (S28-adjacent).
- Memory/search helpers: `embed.rs` (S9/S11), `chunker.rs`, `linker.rs`,
  `consolidate.rs`, `kb.rs`, `temporal.rs`, `graph_read.rs`,
  `graph_supersede.rs`, `nearmiss.rs`, `sources.rs`, `procedural.rs`,
  `profile.rs`, `decision_class.rs`, `qa.rs` (S9).
- Integrity/audit: `anchor.rs`, `integrity.rs`, `provenance.rs`,
  `ump_integrity.rs`, `override_audit.rs`, `proposal_events.rs`, `trace.rs`,
  `alert.rs`, `breach.rs`, `census.rs`, `reg_watch.rs`, `watch.rs` (S17).
- Lifecycle/legal: `backup.rs`, `standby.rs`, `shred.rs`, `legal_hold.rs`,
  `ph.rs`, `ingest_document.rs` (S12), `scholar.rs` (S20), `census.rs` above.
- Migration/transfer: `migration.rs` (S6), `migrate_merge.rs` (S19),
  `transfers.rs` (S19).
- Guards/truth: `docs_truth.rs`, `dup_guard.rs`, `spire_inventory.rs` (S28),
  `register_sqlite_vec.rs` (S6), `http_limit.rs` (S13), `sse_reauth.rs` (S13/S14),
  `role.rs` (S15), `gate.rs` (S9), `secrets.rs`/`secret_file.rs`/`vault.rs` (S3),
  `coder_bench.rs`, `coder_bench_check.rs`, `coder_cli.rs` (S10/S21),
  `valet_style.rs` (S8).

Tags: A3, varies. P0: a singleton bypasses its layer law (e.g. SQL outside
service cores, text emitted without `sanitize_read`) (D2, D12); screening
helpers disagree (one path fences, a sibling does not) (D8).
Method: assign each file to its section above, then run the greps in
Appendix A across all of them; sample-trace one file per group fully.

### S6. Persistence, schema, migrations, storage layout

Paths: `src/migration.rs` (4,531 lines, 94 `CREATE TABLE` sites), `src/pool.rs`,
`src/storage_layout.rs`, `src/register_sqlite_vec.rs`, `crates/brain-code-vec0`,
`crates/brain-code-core/src/schema.rs`, `crates/legal-rules-db/src/db.rs`,
`src/backup.rs`, `src/standby.rs`, `.brain-code-index.db` at repo root is
untracked runtime state (S29), never audit it as source.
Tags: A4, B8/B10, C2/C7/C8, E2/E7. P0: migration that is not resumable or
downgradable across supported versions (1.28.x and 1.29.x per SECURITY.md)
(D10, D12); new table/column without tenant/domain keying (D1); vec0/FTS
index retaining erased text (D9); WAL/checkpoint leaking deleted pages into
backups or exports (D9); `refuse_newer_schema` boot refusal bypassed (SI0 D2
finding referenced in AGENTS.md; verify current disposition) (D12); bundled
SQLite version regressing below CVE-fixed floors (Cargo.toml pin history is
the audit trail) (D14).
Invariants: schema created only by migration (cores do zero DDL, S4);
per-domain DBs enforce isolation at the storage layer, not only in handlers;
restore path verifies integrity before serving (S17).
Method: migrate a scratch DB from oldest supported schema forward, then back;
insert canary strings, erase, then grep raw DB+WAL+backup bytes for canaries
(the D9 decisive check); review pool sizing against capacity tiers (D19).

### S7. Service layer: the SQL home and transaction boundary

Paths: `src/service/**` 41 files, ~28,051 LOC: `create`, `ingest`, `recall`,
`gate`, `forget`, `purge`, `retention`, `lifecycle` + `lifecycle/{decay,fetch,purge}`,
`dsar` + `dsar/sweep`, `chat_{answer_cache,route,sessions,support}`,
`chat_coding` (run slots, S10), `coding_change_set` (diff screening, apply,
restore, discard; S10),
`compliance`, `art30`, `domains_admin`, `edge_gate`, `entity_collisions`,
`journey`, `policy_anchor`, `procedure`, `quarantine`, `register`, `reindex`,
`review`, `routing`, `rules`, `scaffold`, `snapshot_probe`, `suggest`,
`ump_ops`, `webhook_ingest`, `write_deadline`, `drift_census`.
Tags: A5, B4/B6/B10, C1 to C8. P0: write without audit in same tx (D4, D13);
authorize missing at service entry for non-handler callers (CLI, MCP, jobs)
(D1); deadlined writes completing after deadline as success (D13);
quarantine release and DSAR sweep racing forget (D13, D9).
Invariants: `no_sql_in_handlers_enforced` holds by construction and by test;
engine/core SQL receives the caller's connection; every public service fn
states its tx, audit event, and principal requirements.
Method: census of `pub fn` in service vs handler call sites; absence-of-SQL
grep in handlers; fault-inject one write mid-tx and prove no partial state
and no orphan audit row (or the inverse) survives.

### S8. Workflow and decision domain

Paths: `src/workflow/**` 85 files (79 `.rs`), ~87,414 LOC (largest section).
Sub-areas: decision core (`gdl.rs` 16,746 lines, `gdl_checkpoint`,
`gdl_code_provider`, `gdl_eval`, `decide/{calibration,sequence,mod}.rs`,
`decision_eval`, `host.rs`, `hostcalls.rs`), create loop (`create.rs`,
`create/**`: corpus, disproof, disseminate, gap, promote, queue, replay_gate,
schema, verify), delivery (`delivery.rs`, `delivery_intents`,
`delivery_read`, `releases.rs`, `outbox.rs`, `scheduler.rs`),
eval/calibration (`kappa.rs`, `eval_kappa`, `calibration`, `certainty`,
`confidence`, `measurement`, `scoreboard`, `proficiency`, `drift_census`),
channels/frontdoor (`channel.rs`, `channels.rs`, `frontdesk.rs`,
`frontdoor.rs`, `wizard.rs`, `journey.rs`, `outreach`), harness
(`harness/**` incl. `models/corpus/*.json` hostile fixtures), misc
(`accounts`, `agreement`, `attestations`, `case_status`, `complaint`, `crew`,
`evidence`, `hand_down`, `kcs`, `mesh`, `parcels`, `pipeline`, `ranking`,
`redflags_domains.json`, `reflection`, `registry`, `relay`, `report`,
`routing`, `sandbox.rs`, `session_log`, `separation`, `shifts`, `state`,
`tiers`, `tx`, `valet`, `wfm`, `workload`). The GDL case route's handler is
`src/handlers/case_run.rs` (wall cap and cancellation, Section 7a).
Tags: A6, B6/B7, C4/C5, E4/E5. P0: promotion without verified evidence (D4,
D10); GDL provider output reaching promotion without the human gate (D8);
signed parcels (`parcels.rs`) verified on one path, trusted on another (D6);
session/hostcall mediation skipped by a new tool kind (D1, D8); scheduler or
outbox double-delivering an act (D13); calibration/kappa arithmetic used as a
gate while measured on in-tree data only (the SI held-out law in AGENTS.md:
signs refuse `held_out_not_measured`; verify no path manufactures a sign).
Invariants: gate consumes core verdicts, never re-derives arithmetic;
provider lane is ticket-only, server-owned profile, output never
auto-promoting; every phase transition is a closed vocabulary in a core (S4);
a GDL case stopped by its wall cap, a client disconnect or the route timeout
settles `Canceled` and never leaves a running task behind (Section 7a).
Known open items at stamp (AGENTS.md, CHANGELOG §[1.29.52]): the case recheck
reports every hypothesis as confirmed (no status field); a case ticket
carrying a credential-shaped key is refused by the secret tripwire, as all
loop input is.
Method: enumerate phase machines from cores, then hunt for transitions in
`src/workflow` not in that vocabulary; trace one parcel and one GDL run
byte-exact; treat harness corpus JSON as hostile input (D7).

### S9. Memory core: ingest, embed, search, recall, gate

Paths: `src/handlers/{ingest,recall,forget,consolidate,gate, sources}.rs`,
`src/service/{ingest,recall,gate,consolidate handlers analogs}`, `src/search/**`
(`query`, `rerank`, `rerank_health`, `packing`, `quality`, `graph_ppr`),
`src/embed.rs`, `src/chunker.rs`, `src/linker.rs`, `src/consolidate.rs`,
`src/graph_read.rs`, `src/graph_supersede.rs`, feature lanes
`neural-embed`/`rerank-tier`/`loom`/`multivec` (S11).
Tags: A5/A6, B5/B6, C1 to C7, E2/E4. P0: stored prompt injection recalled into
model context unfenced (D2, D8); recall crossing domain/tenant (D1);
consolidate resurrecting superseded/erased chunks (D9, D13); graph traversal
(`graph_ppr`) leaking via relation names (D3); rerank failure mode silently
serving unranked or wrong-domain results (D12, cf. `rerank_failsoft_pins`).
Invariants: screening at write, fencing at read, `sanitize_read` at emit;
recall is deterministic tier behaviour is documented per profile (S3);
supersede never deletes history needed for audit/disproof (C6 vs C8 tension
is resolved in code, not in prose).
Method: plant canary instructions and canary secrets per domain, recall from
every surface (HTTP, MCP, plugin, shell, chat), assert fencing and domain
containment; fuzz `chunker` and query compile (`fuzz_chunker`,
`fuzz_lex_compile` exist; extend coverage per S27).

### S10. Agent execution, coding engine, subagents

Paths: `src/agentloop/**` 19 files, ~22,704 LOC (`run_loop.rs` 5,341,
`subagents.rs` 3,007, `executor.rs`, `executor_impl.rs` (CoderExecutor),
`executor_gjc.rs` (GjcExecutor and its sandbox), `provider.rs`,
`provider_afm.rs`, `provider_http.rs`, `provider_wire.rs`, `coder_provider.rs`,
`bridge_afm.rs`, `cascade.rs`, `compaction.rs`, `compaction_probes.rs`,
`context.rs`, `exec.rs`, `hooks.rs`, `pi_proxy.rs`, `mod.rs`),
`crates/brain-coder-core` (the native coding loop: `loop_/`, `edit/`,
`tools/`, `provider/`), `crates/brain-executor-core`,
`crates/brain-engine-sdk` executor/hostcall surface, `src/handlers/chat_coding.rs`,
`src/handlers/chat.rs` (session label cap), `src/handlers/gate.rs` (apply on
approve), `src/service/chat_coding.rs`, `src/service/coding_change_set.rs`,
`src/service/review.rs` (proposal expiry), `src/coder_cli.rs`,
`src/coder_bench.rs`, `src/handlers/pi.rs`, scripts `gjc-sidecar.sh`,
`seal-gjc-in-app.sh`, `gjc-entitlements.plist`. Four agent loops share this
section: the native coding loop (CoderExecutor over `brain-coder-core`), gjc
(GjcExecutor), the kernel loop (`src/agentloop/run_loop.rs`) and GDL workflow
cases (S8). The coding route is `POST /chat/coding/runs`; the pi proxy is
`POST /v1/pi/stream`.
Tags: A6, B7, C5, E4 (primary), E9. P0: approval not obtained before first
write (the chat truth contract in AGENTS.md claims approval-before-first-write
and a shell block; re-prove both against a stub engine and hunt for a second
write path) (D8, D1); exec sandbox escape via argv, cwd, or env (D2, D15);
subagent delegation without depth/budget cap (D8, D5); compaction dropping
the gate/approval context (D8); engine events trusted for state transitions
that must be server-owned (D4); `BRAIN_CODING_PROJECTS` allowlist matched by
prefix-slip (path traversal into an approved project root) (D15).
Invariants: product does not launch the engine by itself (open commitment;
verify no library path launches it); classifier unmeasured means classifier
output cannot be load-bearing anywhere (verify); span matcher floor and other
magic numbers have tests that would fail if loosened silently (D18); a change
set is applied only in `approve_proposal`, and the project root comes from the
`BRAIN_CODING_PROJECTS` registry, never from the proposal row; the gjc child
on macOS writes only inside its allowed paths (Section 7a).
Known open items at stamp (AGENTS.md, CHANGELOG §[1.29.52]), each an audit
input, not a cleared item: an untouched expired change set is never swept
(expiry is lazy); the approve holds its write lock across git; `coder print
--write` in text mode writes no per-effect rows; the seam's read has no size
cap; the AFM bridge's reader has no line cap and its stdin write blocks a
worker; gjc's bench has no Ctrl-C handler and its audit rows are thin; on
non-macOS hosts the gjc child runs unconfined; the kernel loop has turn,
tool-output and tool-timeout caps (`run_loop.rs`) but no whole-run wall cap.
Not verified at stamp: the real AFM bridge, and a real gjc run under the new
sandbox profile.
Method: stub-engine drills per `tests/chat_coding_route.rs` style, plus
adversarial engine: emit tool calls with traversal paths, oversized frames,
and approval-skipping sequences; diff the events the server accepts vs the
SDK vocabulary (S4).

### S11. Model providers, ML tiers, model provenance

Paths: `src/agentloop/provider*.rs`, `coder_provider.rs`, `cascade.rs`, `pi_proxy.rs`,
`src/workflow/gdl_code_provider.rs`, `src/embed.rs`, `src/model_pin.rs`,
`src/handlers/model_registry.rs`, `src/coder_bench*.rs`, features
`neural-embed`, `rerank-tier`, `injection-classifier` (ort + tokenizers),
`src/bin/cascade_bench.rs`, `src/bin/classify_probe.rs`,
`scripts/gen-model-manifest.sh`, `models/` (S29 for bytes), shell tiers in
S24, `docs/TIERED_CASCADE.md`, `docs/KT_TIER_*`.
Tags: A6/A3, B5/B7, E5/E8. P0: model bytes fetched or loaded without digest
pin (D14, D6); ONNX `ort` version coupling (fastembed exact-pins; see the
2026-10-04/21 Cargo.toml record) breaking or silently downgrading (D14);
network provider reachable when no operator configured it (egress, D8);
classifier/rerank failure serving overconfident or unfiltered output (D12);
cost/token budget bypass via retries, cascade fallthrough, or subagents (D5).
Invariants: local tiers are zero-egress by construction (prove with egress
census: every outbound HTTP call site listed with its gating env); with
`BRAIN_PROVIDER_LOCAL_PROFILE=1` the wire endpoint admits only a canonical
loopback IP literal (`127.0.0.0/8` or `[::1]`) and refuses hostnames, `@ ? #
% \`, control characters and non-canonical forms without a DNS lookup
(`src/agentloop/provider_wire.rs:124`), and anything else falls back to the
production check (https, public address); `/v1/pi/stream` refuses a
non-loopback upstream (`pi_upstream_not_loopback`) and is off when
`BRAIN_PI_UPSTREAM_URL` is unset; pins are
digest comparisons in code, not comments; feature-off default build contains
no model download path.
Method: egress census (`grep` reqwest/client call sites), boot each tier in a
network-blocked sandbox and record failures; swap a model file and prove
refusal.

### S12. Document ingestion and parsing sidecars

Paths: `src/ingest_document.rs`, `src/bin/extract-document.rs`,
`scripts/docling-kernel.py`, `scripts/docling-rs-kernel.sh`,
`scripts/glm-ocr-kernel.sh`, `scripts/glm-ocr-mlx.py`, `docs/OCR_SIDECAR_PROTOCOL.md`,
`docs/DOCLING_TOOL_PROTOCOL.md`, `docs/DOCUMENT_INGESTION_CONTRACT.md`,
`docs/VLM_OCR_TIER.md`, `tests/document_ingestion*.rs`, `tests/docling_pins.rs`,
`tests/ocr_sidecar_pins.rs`, `tests/glm_ocr_shim_pins.rs`.
Tags: A8, B5, C0/C1, E9. P0: parser memory/corruption bugs in sidecars fed
hostile files (D7); sidecar output (extracted text) stored unscreened (D2,
D8); temp-file races and symlink follows in extraction dirs (D15);
decompression/archive bombs (D5); Python kernels accepting flags/paths from
document metadata (D2).
Invariants: extracted text is untrusted text (C0 rules apply after parsing);
sidecar runs with least privilege and scrubbed env; size/page/time caps
enforced server-side, not only in the sidecar.
Method: hostile corpus per format (truncated, polyglot, bomb, traversal
names); run sidecars under resource limits; trace extracted text into S9
screening with a canary instruction.

### S13. HTTP transport, routing, edge behaviour, SSE, served assets

Paths: `src/server/**` 12 files (`bootstrap.rs`, `mod.rs`, `router/{mod,core,memory,
workflow,chat,pi,ump,compliance,auth,route_guards}.rs`; `memory.rs` alone is
6,615 lines), `src/handlers/frontend.rs`, `src/assets/{boot.js,sw.js,
sw-register.js}`, `src/http_limit.rs`, `src/sse_reauth.rs`, `src/main.rs`
middleware wiring, `tests/cors_wire_pins.rs`.
Tags: A7, B1/B2/B3, E1. P0: route registered without `route_guards` coverage
(D1, D18); CORS origin slip (exact-match law, historical G4) (D3);
compression/trace timeouts absent on a new router file (D5); SSE stream
surviving revocation or domain switch mid-stream (D13, B2); service worker
serving stale or attacker-influenced cache (D16); legacy routes keeping
HTTP-200-with-error shapes being used to bypass UI authorization assumptions
(the `/add` family precedent in AUDIT.md; census every legacy shape) (D1);
a route merged outside the shared 30 s timeout (the GDL case route,
`src/server/router/workflow.rs`, with its own 930 s timeout and 1 MiB body
limit) losing the layers the shared stack gives (D5).
Invariants: 278 `.route(` sites each map to one `spire_inventory` row with an
authz action; every mutating route calls authorize at handler entry even
under `None` principal semantics documented per route (S15); sensitive
headers stripped on every router composition.
Method: build the route census (Appendix A) and diff vs `spire_inventory`,
`openapi.yaml`, docs route rows (`docs/ROUTE_ROWS_2026-11-15.jsonl` is dated;
drift is D18); probe each P0 route unauthenticated, wrong-domain, and
oversized.

### S14. Authentication (AuthN)

Paths: `src/auth/**` 6 files, ~4,078 LOC (`jwt.rs`, `jwks.rs`, `policy.rs`,
`principals.rs`, `revocation.rs`), `src/handlers/auth.rs`, `src/sse_reauth.rs`,
`src/testkeys.rs`, `tests/azp_enforcement_pins.rs`, `tests/operator_key_discipline.rs`.
Tags: B3, E1/E2. P0: alg confusion, `kid` traversal/SSRF via JWKS fetch, clock
skew accepted silently (D6); revocation checked on REST but not on SSE or
long-lived streams (D13); `azp`/issuer confusion across deployments (D1);
opaque-token back-compat path becoming a superuser shortcut when JWT is
partially configured (D1, historical G2 shape); test keys linked into a
release binary (D3).
Invariants: empty scopes deny (never superuser); explicit superuser only via
the documented wildcard scope; revocation is `(jti, iss)` keyed and checked
at every entry incl. streams; JWKS fetch is pinned, timed out, and cached
safely.
Method: token fuzzing per claim (alg, kid, iss, azp, exp, jti replay);
revoke mid-session and mid-SSE drills; binary strings scan for test-key
material in release builds.

### S15. Authorization, roles, tenancy, domain isolation

Paths: `src/authz/**` (`gates.rs`, `policy.rs`), `src/role.rs`,
`src/server/router/route_guards.rs`, `src/domain_registry.rs`,
`src/domain_router.rs`, `src/spire_inventory.rs`, `tests/authz_matrix.rs`,
`tests/rbac_evaluation_pins.rs`, `tests/roleless_seam_pins.rs`,
`tests/private_memory_pins.rs`, `tests/per_domain_axis_pins.rs`.
Tags: B4, E2. P0: handler returning content without `Action::Read` (historical
S1 pattern: `/suggest`, `/classify`, export) (D1); domain name from user input
used as path/DB selector without canonicalization (D15, D1); roleless seam
granting default role (D1); inventory guard (`spire_inventory`) passing
because the new route was added to the inventory without an authz row (D18:
the guard proves registration, the audit must prove correctness).
Invariants: one row per route: principal requirement, action, domain scope,
test pin. Write routes: `Action::Write` or `Admin` as classified in the
matrix, re-derived, not copied from AUDIT.md's historical table.
Method: execute `tests/authz_matrix.rs` adversarially (each route x {no auth,
empty scope, read-only, wrong domain, admin}); extend matrix with any route
it omits before trusting it.

### S16. Text screening, fencing, sanitization (LLM input/output hygiene)

Paths: `src/screen.rs`, `src/fence.rs`, `src/strip_invisible.rs`,
`src/pii_mask.rs` (also S18), `src/hygiene.rs`, `src/handlers/frontend.rs`
emit paths, `sanitize_read` census, `src/eval/safety.rs`, injection
classifier feature (S11), `tests/recall_injection_flow.rs`, plugin
`fence-parity` test (S22).
Tags: B5/B8, C1/C3, D2/D8/D16. P0: one emit path missing `sanitize_read`
(D3, D2); invisible/unicode smuggling surviving `strip_invisible` via a
second encoding (entity, markdown, JSON string) (D8); fence escape via
fence-shaped content in the fenced payload (D8); PII masking applied at
store but not at recall/trace/log re-emit (D3); secondary injection: recalled
text instructing the chat/coding tiers (historical class; re-prove per tier)
(D8).
Invariants: screening at write time and fencing at model-read time on every
path (HTTP, MCP, CLI, plugin, shell, Swift bridges); blocklist is layer 1,
classifier is optional layer 2 and never load-bearing alone (Cargo feature
contract).
Method: canary battery (instructions, secrets, invisible unicode, fence
breakouts) through every read surface; diff plugin fence implementation
against kernel fence (parity test exists; read it for gaps, e.g. untested
encodings).

### S17. Audit log, integrity chain, provenance, observability

Paths: `src/audit/{mod.rs,decision.rs}` (mod is 3,934 lines), `src/anchor.rs`,
`src/integrity.rs`, `src/provenance.rs`, `src/ump_integrity.rs`,
`src/override_audit.rs`, `src/proposal_events.rs`, `src/trace.rs`,
`src/otel.rs` (feature), `src/alert.rs`, `src/breach.rs`,
`src/handlers/{observe,breaches}.rs`, `tests/audit_r2_chain_and_hash.rs`,
`tests/audit_poc*.rs`.
Tags: B9, C6, E7. P0: write paths missing audit events (census in S7) (D17);
audit text carrying raw user content/PII (D3, D17); chain verification
accepting truncated tail or forged head within the known ceiling (ceiling:
host-held HMAC key detects app/SQL tampering, not host compromise; audit
must prove no path widens the ceiling, e.g. key readable via a route) (D4);
`brain anchor` off-host fingerprint actually anchored (operator procedure,
verify instructions match code) (D4); OTel export leaking prompt/memory text
when the feature is on (D3).
Invariants: audit inside the write tx; verify path recomputes over stored
bytes, not re-serialized structs; both pins MAC-protected.
Method: tamper drills on a copied DB (edit row, delete head, truncate tail,
forge pin, destroy all rows+pins and confirm the documented fresh-install
reading); event census: every service write fn maps to an event kind.

### S18. Privacy, compliance, data rights, retention (GDPR / AI Act surface)

Paths: `src/service/{dsar,dsar/sweep,art30,compliance,forget,purge,retention,
quarantine,lifecycle/**}.rs`, `src/shred.rs`, `src/legal_hold.rs`, `src/ph.rs`,
`src/handlers/{legal,compliance,forget,holds}.rs`, compliance-pack feature,
`crates/legal-rules-db` (read side), `COMPLIANCE.md`, `COMPLIANCE_PH.md`,
`PIA_TEMPLATE.md`, `docs/AI_ACT_*_REGISTER_2026-11-10.md`,
`docs/CRA_DSAR_DRILL_20260808.md`, `tests/clean_cycle_pins.rs`.
Tags: B8/B10, C7/C8, E2/E7. P0: erasure incomplete across DB, WAL, vec/FTS,
graph tables, code index, caches (`chat_answer_cache`), backups and standby
(D9); legal hold silently defeating erasure or the reverse (precedence must
be explicit in code and tested both ways) (D9); DSAR export over-broad across
domains (D1, D9); rolling integrity snapshots retaining erased content
(SECURITY.md states sealed-or-not-retained posture; re-verify the `BRAIN_BACKUP_*`
gating) (D9); retention purge deleting held or audit-required records (D10).
Invariants: forget is crypto- or byte-level complete in primary store;
backup sealing law holds when passphrase file is set and absence means no
rolling retention; hold release is audited (S17).
Method: clean-cycle drill with canaries (S6 method) extended to backup,
standby, export, and re-import; precedence matrix (erase x hold x quarantine
x consolidate) executed as tests, not read as prose.

### S19. Packs, transfers, import/export, migration tooling (file-format boundary)

Paths: `src/packs/**` 5 files (`archive`, `install`, `signature`,
`uninstall`, mod), `src/transfers.rs`, `src/migrate_merge.rs`,
`src/bin/brain_migrate_rehearse.rs` (migrate feature), `src/handlers/{parcels,
domains}.rs` import/export arms, `shell/src-tauri/src/import.rs` (S23),
`tests/pack_format_pins.rs`, `tests/parcels_signer_pin.rs`.
Tags: A8, B5/B8, C0/C8, E1/E3/E6. P0: archive traversal/zip-slip on unpack
(D15, D2); signature verified after partial install (D6, D13); pack manifest
fields (paths, ids, sizes) trusted into SQL/FS (D2, D7); domain import
overwriting live data without gate/audit (D4); merge tool (`migrate_merge`)
confusing tenant keys (D9); rehearsal binary run against the live store by
env accident (D1).
Invariants: verify-then-install atomically; unpacked paths canonicalized
under the target root; import is a gated write like any other (S7, S15).
Method: hostile packs (traversal names, lying sizes, bad signatures, valid
signature over tampered payload); import into scratch domain and diff against
source domain byte-for-byte, then erase and canary-grep (S18).

### S20. Connectors, webhooks, federation, external tools

Paths: `src/connector/**` 18 files, ~5,516 LOC (`github/{client,translate}`,
`crm/{salesforce,zendesk,genesys,http}`, `delivery/{ci,vcs}`, `auth/{github_app,
store}`, `pipeline`, `supervisor`, `kind`); `src/webhook.rs`,
`src/service/webhook_ingest.rs`, `src/handlers/{webhooks,channel_webhook,
mesh,relay,connectors}.rs`; binaries `brain-connector-gh.rs`,
`brain-connector-crm.rs`, `brain-connector-stub.rs` (features
`connector-github`, `connector-crm`); `tools/signal-gateway/**` (175 files,
own workspace: Signal API, cache, ratelimit, state, validation; `vendor/`
is S29/S2), `tools/channel-bridge/`, `tools/valet-relay/`,
`tools/steward-harness/`, `tools/loop-census.py`; A2A/mesh surfaces in S8/S13.
Tags: A8, B3/B5, C0/C5, E6 (primary). P0: webhook signature absent/wrong-order
(parse before verify) (D6, D2); GitHub App/JWT for connectors reusing server
JWT paths with different trust (D1, D6); connector cursor/state replay or
skip duplicating or losing records (D13, D10); CRM translation mapping
attacker fields into model/store context unfenced (D8); signal-gateway
bind-coupled auth and cache wiring (`tests/s8_01`, `s8_04`, `s9_02` exist;
audit the vendored presage store queries as SQL input surface) (D1, D2);
supervisor restarting a wedged connector into a hot loop (D5).
Invariants: verify signature, then size-cap, then parse, then screen (C0);
connector credentials held like server secrets (S3); outbound calls pinned
to configured endpoints (no URL from payload) (D2 SSRF).
Method: replay and tamper webhook fixtures; run each connector binary with
stub upstream; audit `tools/` as a separate service, not as scripts.

### S21. CLI, MCP, operator binaries and scripts

Paths: `src/bin/**` 11 files, ~21,134 LOC (`brain.rs` 10,731 lines / 50
commands, `mcp.rs` 2,929, `bench.rs`, `cascade_bench.rs` 3,032,
`brain-connector-*` x2 + stub, `brain_migrate_rehearse.rs`,
`classify_probe.rs`, `extract-document.rs`, `portal.rs`), `src/bin_common/**`,
`src/portal/mod.rs`, `scripts/**` 62 files (release S2, install S1, truth
guards S28, kernels S12, drills), `.audit/*.sh` operator scripts (mostly
untracked working notes; treat as E10, never as evidence), `tests/fixtures`
generators.
Tags: A9 (operator face), B3/B4, E3/E4. P0: CLI/MCP path performing writes
without the HTTP path's authorize/audit/screen (D1, D4); MCP tool schemas
accepting unvalidated inputs or returning unfenced memory (secondary
injection into the host agent) (D8; MCP law in ai-security terms: schema
validate, allowlist, sandbox, sanitize results, audit tool/input hash/actor);
bench/probe binaries shipping in release artifacts with live-store defaults
(D3); scripts constructing shell commands from env/argv (D2); `brain` CLI
token handling printing or storing secrets loosely (D3).
Invariants: every bin resolves the same config/secrets (S3) and reaches data
only through service cores (S7); bench binaries require explicit target and
refuse the live store unless told twice; MCP tools are individually
allowlisted with audited parameters.
Method: per-binary argv/env census; MCP tool-by-tool hostile-input pass;
run each script with `sh -x` on scratch dirs and grep for unquoted expansion.

### S22. Client: OpenClaw plugin (TypeScript)

Paths: `plugin/src/**` 13 files, ~5,496 LOC (`brain-client.ts`, `tools.ts`,
`gating.ts`, `procedural.ts`, `team-bridge.ts`, `format.ts`, `config.ts`),
`plugin/test/**` 7 files (`fence-parity`, `lane-pins`, `integration-drill-pins`,
contract specs), `openclaw.plugin.json`, `plugin/scripts/`.
Tags: A9, B5/B7, C3/C5, E4 (host agent is the caller). P0: plugin gating
diverging from kernel gating (plugin is a second policy implementation; any
divergence is a bypass) (D1, D11); tool definitions exposing write/forget to
the host agent beyond intended scope (D8); team-bridge forwarding memory
across trust boundaries unfenced (D3); config token handling (D3).
Invariants: kernel remains the enforcement point; plugin gating is UX, never
the control. Fence parity is byte-parity or the diff is documented.
Method: contract tests per tool; run the plugin against a kernel with authz
denying half the tools and prove denial; diff `fence` and gating logic line
by line against S16/S15.

### S23. Client: Tauri desktop shell (Svelte 5 + Rust)

Paths: `shell/src/**` 134 files, ~36,584 LOC (TS/Svelte) incl.
`lib/api/*` (typed wire client, generated `schema.d.ts`), `lib/chat/*`
(spine, markdown, claims, provenance, replay), `lib/components/**`
(incl. chat `Markdown.svelte`, `Mermaid.svelte`, `CodeBlock.svelte`),
`shell/src-tauri/src/**` 26 files, ~14,683 LOC (`token.rs`, `updater.rs`,
`sidecar.rs`, `service.rs`, `detect.rs`, `forget.rs`, `heal.rs`, `import.rs`,
`recall.rs`, `rerank.rs`, `verify.rs`, each with `*_pins.rs`), Tauri
`capabilities/main.json`, `Entitlements.plist`, `Info.plist`,
`shell/e2e/**` (Playwright), `shell/tests/**`, i18n (`project.inlang`),
`scripts/` in shell.
Tags: A9, B3/B8, D16 primary, E2/E5. P0: memory/model text reaching
`innerHTML` via markdown/mermaid/code rendering (D16, D2); token stored in
webview-accessible storage or logged (D3); updater accepting unsigned or
rollback packages (D6, D14); sidecar launch argv/env injection and
over-privileged sidecar (D15); Tauri capability allowlist granting fs/shell/
http beyond need (D15); SSE/chat spine re-auth gaps mirroring S13 (D13);
generated `schema.d.ts` drifting from kernel wire (D11).
Invariants: renderer treats all kernel-returned text as untrusted (B8 at the
last mile); updater verifies signature and version monotonicity; Tauri
commands validate every argument as if called by compromised JS.
Method: XSS canary battery through recall/chat/import into the real renderer
(e2e), capability diff against command inventory, updater downgrade/tamper
drills, token-at-rest inspection on a test profile.

### S24. Clients: native Swift shells (Apple FM bridge, MLX tier)

Paths: `shell-macos/Sources/**` 7 files, ~3,896 LOC (`AppleFMProbe`,
`ChatModelLayer`, `GroundedAnswer`, `RecallWire`, `WireSchemaConverter`,
`brain-afm/main.swift`, `shell-vision/main.swift`), tests incl. golden
fixtures; `shell-macos-mlx/Sources/**` 11 files, ~3,274 LOC (`MLXChatTier`,
`MLXBridge`, `Harness`, `Degeneracy`, `GuidedMaskProcessor`,
`ConversationStore`, probes), tests (`KVSchemePins`, `PrefixCachePins`,
`ThinkFilterPins`, `SpecDecodePins`, degeneracy pins).
Tags: A9, B5/B7, E5/E9. P0: bridge JSONL protocol frames trusted without
schema/size validation (D7, D2); guided-mask/schema conversion letting model
output escape the intended shape into chat/store paths (D8); KV/prefix cache
crossing conversation or domain boundaries (D1, D3); degeneracy/thinking
filters suppressing refusal or gate text (D8); vision sidecar feeding OCR-like
untrusted text straight to the model (S12 rules) (D8).
Invariants: Swift shells are model tiers, not trust tiers: kernel-side gates
(S8, S10) still decide; wire conversion is total (unknown fields refused or
dropped by rule, per `GuidedSchemaPins` intent, re-verified).
Method: frame fuzzing of the bridge protocol; cache-poisoning drills across
conversations; golden-fixture diff review (fixtures are E10: a wrong golden
pins wrong behaviour).

### S25. Served frontend and static assets

Paths: `src/assets/{boot.js,sw-register.js,sw.js}`, `src/handlers/frontend.rs`,
`src/handlers/well_known.rs`, `theme/**` (book assets; mermaid UMD is S29
vendor), `docs/product-site/**`, `docs` site config in S28. No landing or
marketing HTML is tracked at the repo root at stamp; if one appears, it
lands here.
Tags: A7, B1/B8, D16. P0: CSP absent or `unsafe-inline` creep on served app
(D16); service worker cache-key/update logic serving stale app shell after a
revocation-relevant change (D13, D16); `/.well-known/security.txt` fields
driven by unvalidated env (`BRAIN_SECURITY_CONTACT`, `BRAIN_PUBLIC_BASE_URL`)
(D2, D18); product-site pages fetching remote beacons with kernel data
in URLs (image/beacon exfiltration shape named in SECURITY.md) (D3, D8).
Invariants: security headers uniform across frontend routes; SW versioned
and killable; no remote fetch influenced by stored/model content anywhere.
Method: header census per route; SW update/offline drills; grep for remote
URLs in render paths reachable from stored content.

### S26. Abuse resistance, concurrency, capacity, performance envelope

Paths: `src/capacity.rs`, `src/concurrency.rs`, `src/loom.rs`,
`src/http_limit.rs`, `src/service/write_deadline.rs`,
`src/service/chat_answer_cache.rs`, `src/pool.rs` (locking half),
`src/watch.rs`, `src/alert.rs`, `metrics/**`, tiers in S3, benches in S21,
`tests/lock_discipline_pins.rs`.
Tags: B1, D5/D13/D19, E1. P0: per-tenant/IP limits bypassable via domain or
route switching (D5); cache serving cross-domain or post-forget answers
(D1, D9); loom fan-out adding cross-chunk reduction (the named invariant
`loom_preserves_fused_ranks`) (D10, D19); lock held across network/LLM calls
starving writers (D5); write deadline returning success after timeout (D13);
alert/watch suppression hiding saturation (D17).
Invariants: caps are server-enforced on every tier; cache keys include
principal+domain+version; budgets saturate, never wrap (S4 cores).
Method: load-shape probes per endpoint class (ingest, recall, chat, export);
cache-poison and post-forget cache drills; lock-order review against
`lock_discipline_pins` (read the pin for what it does not cover).

### S27. Tests, evals, fuzzing, benchmarks (the evidence layer)

Paths: `tests/**` 198 tracked files, ~89,992 LOC (119 root `*.rs` incl.
`*_pins.rs`, `audit_poc*`, `pen_test.rs`, `authz_matrix.rs`, `main_suite.rs`,
`common/`, fixtures), in-crate tests, `fuzz/fuzz_targets/**` 9 targets
(budget predicate, chunker, evidence reduce, hypothesis status, lex compile,
parse-and-gate, qa score, query doc, validator), `crates/brain-fuzz`,
`proptest-regressions/`, `evals/`, `shell/e2e/**`, `plugin/test/**`, Swift
`Tests/**`, benches (`src/bin/bench.rs`, `cascade_bench.rs`).
Tags: all A layers, E10. P0: pin tests enshrining current (buggy) behaviour as
law; the audit must read pins as claims and break them deliberately (D18);
fuzz coverage gaps: parsers and protocols without targets include pack
archive, import files, bridge JSONL (S24), sidecar protocols (S12), JWT/JWKS
(S14), markdown/HTML ingestion, CRM translation (S20) (D7); `pen_test.rs` /
`audit_poc.rs` testing yesterday's bypass while route surface grew (D18);
eval gold sets (`crates/gold-sets`, harness corpus) authored in-tree where
held-out law applies to decisions that consume them (D10); test fixtures
containing real-shaped secrets or PII (D3); `testkeys.rs` reachable in
non-test builds (S14).
Invariants: CI runs the gate suite, not only unit tests (AGENTS.md release
law); fuzz findings enter the register (AUDIT.md) with the target that
reproduces them; test count comes from `badges.sh --verify-count`, never
hand-typed.
Method: map each fuzz target to its parser and list parsers with none; pick
ten `*_pins.rs` at random and try to falsify the pinned claim; run the pen
test battery against routes added since its last update.

### S28. Docs, wire contract, truth guards

Paths: `docs/**` 277 tracked md files (incl. `SUMMARY.md` book tree,
`trust/proof-map.md`, dated evidence files, `SECURITY_AUDIT_*` passes,
`ROUTE_ROWS_2026-11-15.jsonl`, `TRAP_ROWS_*`), root `*.md` (`README`,
`API_CONTRACT.md`, `SPECS.md`, `SECURITY.md`, `THREAT_MODEL.md`, `AUDIT.md`,
`CHANGELOG.md` ~1.8 MB, `COMPLIANCE*.md`, `RESEARCH.md`, `BENCHMARKS.md`, `CONTRIBUTING.md`, `SUPPORT.md`,
`CODE_OF_CONDUCT.md`, `PIA_TEMPLATE.md`, the root `IMPROVE04_EVIDENCE_*` file),
`openapi.yaml`, `API_CONTRACT.md`, `book.toml`, guards
`src/docs_truth.rs`, `src/dup_guard.rs`, `src/spire_inventory.rs`,
scripts `docs-truth.*`, `check-openapi-version.py`, `check-doc-links.py`,
`repo-brief.sh`, `badges.sh`, `test-census.py`, this file (`AUDIT_LAYERS.md`,
also reachable as `docs/AUDIT_LAYERS.md`).
Tags: all layers, D11/D18, E10. P0: openapi vs router drift on method, path,
request/response shape, or auth requirement (D11); docs describing a control
the gate guards do not enforce (guards prove presence, not semantics; e.g.
route inventory proves a row exists, S15) (D18); dated evidence files
(`*_EVIDENCE_2026-*`) treated as current proof for changed code (D18);
CHANGELOG/test-count hand edits drifting from derived counts (D18);
`docs-truth.py` HIGH-only failure mode hiding LOW drift accumulation (read
its LOW output as audit backlog) (D18).
Invariants: wire change ships `openapi.yaml` + route-coverage + authz rows in
one commit (AGENTS.md); `x-api-version` moves only when the wire moves;
stamp policy on SECURITY/THREAT_MODEL headers.
Method: regenerate route rows from router source and diff all three sources;
sample ten dated evidence claims and re-run their proofs at HEAD; treat every
LOW from `docs-truth.sh` as an S28 finding until dispositioned.

### S29. Generated, vendored, model and runtime artifacts (provenance bucket)

Paths: everything `git ls-files` excludes by construction and everything
vendored: `target/`, `crates/target/`, `fuzz/target/`, `shell-macos/.build/`,
`shell-macos-mlx/.build/`, `node_modules/` in shell and plugin, `.venv-docling/`,
`.fastembed_cache/`, `models/`, `sbom/` payloads, `*.db`/`*.db-wal` at root
(`brain-smoke.db`, `.brain-code-index.db` ~288 MB at stamp), `theme/js/mermaid.min.js`,
`tools/signal-gateway/vendor/**` (presage-store-sqlite + sqlx caches),
`shell/src/lib/api/schema.d.ts` (generated; source is the wire), icons/images,
`.ci-*.log` dumps at root, `dist/`.
Tags: A1 bucket, D14/D18, E7/E8/E10. Rule: **never line-audit generated
bytes; always audit their provenance and regeneration.** P0: generated client
hand-edited instead of regenerated (D11); vendored code patched without a
record (the `[patch]` supply-chain posture in THREAT_MODEL.md is the claim
set to verify) (D14); model files present without manifest digest (S11)
(D14); a runtime DB committed or shipped by accident (D3, D9); CI logs at
root containing tokens or tenant data (D3); `.build` checkouts (`swift-syntax`)
shadowing edited sources in audits (E10).
Method: for each artifact class, name its generator command and run it in a
scratch tree; diff. `git ls-files` is the source-of-truth list for S1 to S28;
anything not in it and not in S29 is an unassigned-file finding on the spot.

---

## 7a. Surfaces added in v1.29.52 (audit these first)

Each row was located in the tree at `ce6b89cd`, except the rows marked
"parity harden", located at `869a363b`. "Fails" says what happens when the
control trips. Line numbers are starting points, not pins.

| Surface | Code | Env / constant | Route or CLI | Pinning tests | Fails |
|---|---|---|---|---|---|
| gjc sandbox | `src/agentloop/executor_gjc.rs:106` (`GJC_SEATBELT_PROFILE`, run by `/usr/bin/sandbox-exec`; no `.sb` file) | `BRAIN_GJC_PATH` (default: `gjc` beside the running binary; relative path refused); `GJC_CODING_AGENT_DIR` must be absolute | `brain coder bench --arm gjc` | unit tests in `executor_gjc.rs` (`the_child_writes_only_inside_its_allowed_paths`, `the_confinement_profile_is_pinned`, `refusals_before_the_child_starts`); none under `tests/` | Closed on macOS (unresolvable path or profile syntax refuses start). Reads are not confined; network allows localhost, TCP 443 and unix sockets. Open on other hosts: the child runs unconfined. |
| Coding-run concurrency caps | `src/service/chat_coding.rs:144` (`MAX_CONCURRENT_CODING_RUNS = 2`, in-process slot table), called from `src/handlers/chat_coding.rs:236` | constant, no env | `POST /chat/coding/runs` | `tests/chat_coding_route.rs` (`a_second_run_on_a_busy_project_is_refused_by_name`) | Closed: 409 `coding_run_in_progress` (busy project), 429 `coding_runs_at_capacity`, before any worktree is cut. Process-local: a second kernel process has its own table. |
| Session label cap | `src/handlers/chat.rs:168` (`MAX_SESSION_BYTES = 64`, `bounded_session_label`) | constant | `POST /chat/coding/runs` | `tests/chat_coding_route.rs` (`an_unbounded_session_label_is_refused_by_name`) | Closed: 400 `coding_session_invalid`; empty label becomes `default`. |
| `tool_call` arguments | `src/handlers/chat_coding.rs:66` (`TOOL_CALL_ARGUMENTS_CAP = 2_000` chars) | constant | SSE stream of `POST /chat/coding/runs` | `tests/chat_coding_route.rs` (`a_tool_call_carries_its_arguments_capped_and_cleaned`) | Truncates on a char boundary, passes `sanitize_read`, sets `arguments_truncated`. Does not refuse. Wire field is in `openapi.yaml`. |
| Diff screening | `src/service/coding_change_set.rs:279` (`file_change_set` runs paths and added lines through `screen::screen`) | none | filing step of `POST /chat/coding/runs` | `tests/chat_coding_route.rs` (`a_change_set_the_screen_refuses_is_never_filed`) | Closed: a `Reject` files nothing; a `Quarantine` is stored and badged at read time. Only paths and added lines are screened, not removed or context lines; check whether that matters. |
| Proposal worktree expiry | `src/service/review.rs:645` (`expire_if_stale`, then `coding_change_set::discard_rejected`) | `BRAIN_PROPOSAL_TTL_SECS`, default 604800 | `POST /proposals/{id}/approve`, `/reject`, `/edit` | `tests/chat_coding_route.rs` (`an_expired_change_set_removes_the_copy`, `an_expiry_that_changed_nothing_leaves_the_copy`) | The proposal fails closed. Expiry is lazy: no sweeper, so an untouched expired worktree stays on disk (D9, D5). |
| Approval before first write (C3) | `src/service/coding_change_set.rs:511` (`apply_change_set`, `restore_written`), applied only from `approve_proposal` in `src/handlers/gate.rs` | `BRAIN_CODING_PROJECTS` (root from the registry, never the row) | `POST /chat/coding/runs`, then `POST /proposals/{id}/approve` or `/reject` | `tests/chat_coding_route.rs` (`a_run_with_changes_files_a_proposal_and_writes_nothing`, `approving_the_change_set_applies_it_and_audits_each_file`, `rejecting_the_change_set_writes_nothing_and_removes_the_copy`) | Closed: a failed apply restores what it wrote. The approve holds its write lock across git (open item). |
| GDL case timeout, wall cap, cancellation | `src/handlers/case_run.rs:252` (spawned task with a `CancellationToken`, `drive_with_wall`); route merged outside the shared timeout in `src/server/router/workflow.rs:25` | `GDL_CASE_WALL_SECS = 900`, `GDL_CASE_TIMEOUT_SECS = 930` (`src/config.rs:42`); `BRAIN_GDL_CASE_TOKEN_BUDGET` (older) | `POST /workflow/cases/{id}/gdl` | unit tests in `case_run.rs` (`the_wall_cap_and_a_drop_cancel_the_case_and_let_it_settle`, `the_gdl_provider_deadlines_nest`, `the_gdl_route_budget_exceeds_the_wall_cap`, `the_case_route_refuses_a_body_past_the_shared_limit`) | Closed: wall cap answers 503 `gdl_case_wall_cap`; route timeout answers 408; disconnect or drop cancels and the case settles `Canceled`. |
| `BRAIN_PROVIDER_LOCAL_PROFILE` loopback-only | parsed at `src/config.rs:1199`; enforced by `WireEndpoint::for_profile` in `src/agentloop/provider_wire.rs:109` | `1` or unset; anything else is an error | `POST /chat/coding/runs` (503 `coding_engine_refused`), `brain coder` CLI | `tests/chat_coding_route.rs` (`the_local_profile_is_off_by_default_and_loopback_only`, `the_live_wire_constructor_never_writes_stderr`); unit tests in `provider_wire.rs` incl. `the_local_profile_is_read_in_exactly_one_place` | Closed: only a canonical loopback IP literal passes; no DNS lookup; the worktree is discarded before the 503. |
| Coding exec tool (parity harden A1, A2) | `src/agentloop/exec.rs` (`coding_exec_tool`, `coding_exec_commands`), `src/workflow/hostcalls.rs` (`exec_effect_in`, `ExecRoot`), `src/workflow/sandbox.rs` (`exec_boundary`, `seatbelt_profile`, `secret_read_denies`, `enforcement_decision`) | `BRAIN_CODING_EXEC=1`, `BRAIN_ENGINE_EXEC_ALLOWLIST`, `BRAIN_ENGINE_SANDBOX_BACKEND` (unset: the platform's), `BRAIN_CODER_EXEC_TIMEOUT_SECS` (300, 1..=1800) | `POST /chat/coding/runs`, `brain coder print` | unit tests in `hostcalls.rs` (`exec_kills_the_group_a_command_leaves_behind`, `exec_ends_when_the_run_is_cancelled`, `exec_stops_at_the_run_wall_deadline`), `sandbox.rs` (`seatbelt_denies_reading_the_secret_dirs`, macOS only), `exec.rs` (`coding_exec_refuses_an_unconfined_run`, `an_unparseable_exec_timeout_refuses_by_name`) | Closed: no boundary, a bad timeout or an empty allowlist means the tool is not offered and a call refuses by name; the group is killed on exit, deadline or cancel. Arguments are not restricted; the store is not on the Seatbelt read-deny list. Linux results come from CI only. |
| Project notes (parity harden B1) | `src/agentloop/executor_impl.rs` (`project_notes`, `NotesRead`), `crates/brain-coder-core/src/prompt.rs` (`seed_context_with`) | none (the first of `AGENTS.md`, `CLAUDE.md` at the workspace root, 16 KiB) | `POST /chat/coding/runs`, `brain coder print` | `tests/coder_executor_pins.rs` (`harness_screens_the_projects_agents_md`); `prompt.rs` (`project_notes_ride_in_the_user_message_not_the_system_message`) | Closed: a quarantine or reject drops the notes and the run proceeds; one audit row per run; a run whose row cannot be written does not start. |
| Tool policy hook (parity harden B3) | `src/agentloop/tool_policy.rs` (`coding_tool_policy`), attached by `crates/brain-coder-core/src/tools/mod.rs` (`with_before`) | constants only | `POST /chat/coding/runs`, `brain coder print` (not the bench registry) | `tool_policy.rs` unit tests; `tests/coder_executor_pins.rs` (`harness_refuses_writes_to_ci_configuration`) | Closed: `write` and `edit` on CI configuration refuse before any effect. One rule; reads allowed. |
| Coding tool arguments (gjc ports, parity harden 4.1) | `crates/brain-coder-core/src/tools/mod.rs` (`TOOL_ARGS_CAP`, 16 KiB, `write` and `edit` exempt), `tools/read.rs` (`READ_RESOLVE_DEPTH` = 4, line selectors, suffix match) | constants | the coding tools | `tools/mod.rs` (`a_call_past_the_argument_cap_is_refused_before_any_tool`), `tools/read.rs` (`many_line_selectors_do_not_overflow_the_run_stack`, `a_huge_line_count_saturates`) | Closed: refused by name before the probe, hook or tool. |
| Effect and exec audit detail (parity harden B4) | `src/agentloop/executor_impl.rs` (`effect_detail`, 128 bytes), `src/workflow/hostcalls.rs` (`argv_for_audit`, 512 bytes) | constants | every coding run | `tests/coder_executor_pins.rs` (`tool_effect_rows_name_the_tool_and_target`), `hostcalls.rs` (`exec_rows_name_the_argv`) | The row is written after the effect (a file write is outside SQLite); a crash between them leaves an effect with no row (`SECURITY.md`). |
| Approve applies only what was seen (parity harden B5) | `src/service/coding_change_set.rs` (`apply_change_set`, `ApplyError::Unseen`, `proposal_title`) | proposal ceiling | `POST /proposals/{id}/approve` | `tests/chat_coding_route.rs` (`a_change_set_larger_than_its_preview_cannot_be_approved`); unit `a_stopped_runs_change_set_says_it_is_unfinished` | Closed: 409 `coding_change_set_unseen`, nothing written, the copy kept. A stopped run's set is titled unfinished; no separate shell badge. |
| Coding git children and run dir (parity harden B7) | `src/service/chat_coding.rs` (`git_command`, `make_run_dir`) | `PATH`, `HOME`, `TMPDIR` kept | `POST /chat/coding/runs`, approve | `chat_coding.rs` unit tests (`a_planted_env_var_does_not_reach_a_git_child`, `the_run_directory_is_new_and_private`) | Closed: an existing run dir refuses the cut; the dir is 0700. The bench and CLI git calls are outside this row. |
| `/v1/pi/stream` (model proxy, runs no tool) | `src/handlers/pi.rs`, `src/agentloop/pi_proxy.rs` (`PI_MAX_CONCURRENT = 2`, output tokens default 4096, max 32768) | `BRAIN_PI_UPSTREAM_URL` (unset: 503), `BRAIN_PI_UPSTREAM_WIRE` | `POST /v1/pi/stream` (authz `Read`) | `tests/pi_route_pins.rs` | Closed: non-loopback upstream answers 503 `pi_upstream_not_loopback` and is never dialed. New in the v1.29.52 release line (`6ea4ed04`), before the hardening round. |

## 8. Cross-layer traces (run these; they catch what sections cannot)

Each trace follows one datum/actor across sections. A failure at any hop is a
finding in both sections' registers.

1. **Hostile memory:** plant instruction + secret canaries via HTTP ingest,
   MCP, plugin, CLI, pack import, connector webhook (S9, S16, S19, S20, S21,
   S22). Then recall via every read surface incl. chat tiers, Swift bridges,
   shell renderer (S10, S11, S23, S24). Assert: fenced everywhere, masked
   where required, never executed, never rendered as HTML/script.
2. **Erasure completeness:** ingest canaries, let them embed, graph-link,
   cache, back up, replicate to standby (S6, S9, S18, S26). Forget a subset.
   Grep raw bytes of DB, WAL, vec indexes, backups, exports, traces, audit
   text. Assert absence; assert audit records the act without retaining the
   canary.
3. **Approval before write (coding):** adversarial stub engine attempts
   writes without approval, with expired approval, for a neighbouring
   project path, and via a second tool kind (S10, S4). Add: a third run while
   two are live, an oversized session label, a diff the screen should refuse,
   and an expired proposal nobody touches. Assert refusal at the server, not
   the engine, and check what stays on disk.
4. **Revocation mid-flight:** authenticate, open SSE/chat stream, revoke,
   assert stream death and next-request denial (S13, S14). Repeat with
   domain switch instead of revocation.
5. **Gate integrity:** fabricate evidence (bad byte range, wrong hash, replay
   of a promoted citation) through create loop and GDL lane (S8, S4). Assert
   promotion requires fresh verified evidence plus human gate.
6. **Supply swap:** replace a dep version, a model file, a sidecar binary,
   and the shell updater payload, one at a time (S2, S11, S12, S23). Assert
   each is refused by pin/signature/digest, loudly.
7. **Contract drift:** add a scratch route in a branch; confirm every guard
   (inventory, openapi, authz matrix, docs-truth, plugin/shell clients)
   fires. Any silent pass is an S28 finding against the guard.
8. **Operator error:** boot with each hostile env shape (unknown tier, `*` CORS, missing secret file, a set-but-blank secret source (`AUTH_TOKEN=`, `AUTH_TOKEN_FILE=` read as unset and booted unauthenticated until AUDIT_LAYER_1 S1, 2026-12-19; `AGENT_TOKEN_FILE=` still reads as unset, carried), loose perms, projects path traversal) and
   assert fail-closed refusal with a comprehensible error (S3, S1).

## 9. Audit execution order and sign-off

| Phase | Work | Exit evidence |
|---|---|---|
| 0. Freeze | Re-derive Appendix A inventories at audit HEAD; diff vs this stamp | Inventory diff appended to the audit register; deltas assigned to sections |
| 1. Automated sweeps | Greps and guards: SQL-in-handlers, `let _ =` on writes, `sanitize_read` coverage, env census, route census, secret scan, dependency audit | Sweep outputs saved; every hit dispositioned or filed |
| 2. Section audits | S1 to S29 in layer order (A0 up for trust, S13/S16/S10 first for reachability), dimensions per section table | Per-section notes with D-codes; P0 items traced, not sampled |
| 3. Cross-layer traces | Section 8 traces 1 to 8 | Trace transcripts (canary in, assertions out) |
| 4. Dynamic | Pen-test battery extended to current routes; fuzz runs on existing targets plus gap list (S27) | New routes/targets added by the audit, with register entries |
| 5. Regression pins | Each confirmed bug gets a failing-first pin in the repo's pin style, then the fix | Pins named in register; `badges.sh --verify-count` passes |
| 6. Sign-off | Residuals and known ceilings restated from SECURITY.md with re-verification notes; open commitments from AGENTS.md checked for security relevance | Register entry stating coverage by section and dimension, and explicitly what was sampled vs traced |

Rules: a section is not "done" because its tests pass; tests are E10 claims.
Known ceilings (host-held audit key, plaintext primary DB) bound findings;
they do not excuse any path that widens them. Anything found that this map
did not predict is added to the map in the same commit as its fix.

## Appendix A. Regenerate the inventories (completeness commands)

Run at audit start; expected values at stamp time in brackets. Deviations are
Phase 0 findings, not reasons to re-stamp silently.

```sh
scripts/repo-brief.sh                                     # [ce6b89cd, 278 route sites, 251 unique paths, 167 env in src/, 50 CLI commands]
git ls-files | wc -l                                      # [2101, before this file was added]
grep -rn '\.route(' src/server --include='*.rs' | wc -l   # [278]
grep -rhoE 'BRAIN_[A-Z0-9_]+' src crates --include='*.rs' | sort -u | wc -l  # [168 tokens]
git ls-files 'src/*.rs' | grep -cv 'src/.*/'              # [71 top-level singletons]
ls src/bin .github/workflows fuzz/fuzz_targets            # [11, 9, 9]
sed -n '/^\[features\]/,/^\[/p' Cargo.toml                # [12 flags]
grep -c 'CREATE TABLE' src/migration.rs                   # [94]
scripts/docs-truth.sh; scripts/env-truth.sh; scripts/secrets-truth.sh
scripts/badges.sh --verify-count
cargo audit                                               # per workspace lockfile (S2)
```

Section size spot values at stamp (tracked source lines, for orientation),
from `git ls-files <dir> | grep -E '\.(rs|ts|svelte|swift|py|sh|js|tsx)$' |
xargs cat | wc -l`: `src/workflow` ~87,414; `src/handlers` ~42,789; `tests`
~89,992; `src/service` ~28,051; `src/agentloop` ~22,704; `crates` ~51,840;
`shell/src` ~36,584; `shell/src-tauri/src` ~14,683; `tools` all ~26,701 of
which `signal-gateway` is ~17,017; `plugin/src`+`test` ~8,063; Swift sources
~7,170 combined. Re-derive; do not quote these as current.

## Appendix B. Assignment checklist by top-level area

Every tracked top-level area must resolve to a primary section. At stamp:

| Area | Primary section(s) |
|---|---|
| `src/agentloop/` | S10 (+ S11 providers) |
| `src/auth/`, `src/authz/`, `src/role.rs` | S14, S15 |
| `src/handlers/` | S13 router-facing; each handler also in its domain section (S8/S9/S18/S20) |
| `src/service/` | S7 (+ S18 lifecycle, S9 memory) |
| `src/workflow/` | S8 (+ S10 GDL providers via S11) |
| `src/server/` | S13, S15 guards |
| `src/connector/`, webhook files | S20 |
| `src/search/`, `src/embed.rs`, `src/chunker.rs`, `src/linker.rs` | S9, S11 |
| `src/packs/` | S19 |
| `src/audit/` | S17 |
| `src/eval/` | S16 (`safety.rs`), S27 (harness) |
| `src/portal/`, `src/bin/`, `src/bin_common/` | S21 |
| `src/*.rs` singletons | S5 group table (each file named there) |
| `src/assets/` | S25 |
| `crates/*` | S4 (census in S2 for manifests) |
| `shell/`, `shell-macos/`, `shell-macos-mlx/`, `plugin/` | S23, S24, S22 |
| `tools/` | S20 (signal-gateway, bridges) + S21 (harness scripts) |
| `tests/`, `fuzz/`, `evals/`, `proptest-regressions/` | S27 |
| `docs/`, root `*.md`, `openapi.yaml`, `book.toml`, `theme/` | S28 (+ S25 for served pages) |
| `scripts/` | split by name: install/release/sign to S1/S2; kernels to S12; truth guards to S28; drills to S27 |
| `deploy/`, `Dockerfile`, `docker-compose.yml`, `.github/` | S1, S2 |
| `sbom/`, `brain-server.cdx.xml`, `models/`, generated/vendor/build outputs | S29 (+ S2 provenance) |
| `examples/`, `plans/`, `metrics/`, `.agents/`, `.zed/`, `docs/product-site/` | S28 (docs) or S25 (served pages); `metrics/` also S26 |
| `.cargo/`, `.dockerignore`, `.gitignore`, `.lipstyk.toml`, `clippy.toml`, `tsconfig.package-boundary.base.json`, `.plugin-sync-baseline` | S2 (build config); `.plugin-sync-baseline` also S22 |

Anything `git ls-files` returns that this table does not resolve is a Phase 0
finding against this map.
