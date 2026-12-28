# The agent loops

An agent loop lets a model take more than one step: it asks the model, runs
the tools the model asked for, and asks again until the model stops or a limit
stops it. This server has four of them. This page says, for each one, who
starts it, what it can touch, what limits it, how it audits and how it fails.
It is checked against the v1.29.52 source; the chat route (the front door and
its two audit rows) against v1.29.57.

| Loop | Code | Started by |
|---|---|---|
| The kernel agent loop | `src/agentloop/run_loop.rs` (`LoopDriver`) | the GDL case runner only |
| GDL workflow cases | `src/handlers/case_run.rs`, `src/workflow/gdl.rs` | `POST /workflow/cases/{id}/gdl` |
| The native coding loop | `crates/brain-coder-core`, driven through `CoderExecutor` (`src/agentloop/executor_impl.rs`) | `POST /chat/coding/runs`; `brain coder print`, `coder run`, `coder bench --arm live` |
| gjc | `GjcExecutor` (`src/agentloop/executor_gjc.rs`) | `brain coder bench --arm gjc` only |

```mermaid
flowchart TD
    subgraph CALLERS["Who starts a loop"]
        direction LR
        R1["POST /workflow/cases/{id}/gdl"]
        R2["POST /chat/turns"]
        R3["POST /chat/coding/runs"]
        CLI1["brain coder print · run<br/>coder bench --arm live"]
        CLI2["brain coder bench --arm gjc"]
    end

    R1 -->|"Write + workflow role"| CASE["GDL case runner<br/>900 s wall · cancel on disconnect"]
    CASE --> KL["Kernel agent loop<br/>8 turns · no tools · deny-all env"]
    KL --> GP[("GDL provider<br/>http or afm-stdio")]
    KL --> RC["Adversarial recheck<br/>(one child loop)"]
    KL --> CAPT["Capture proposals<br/>for human review"]

    R2 --> FD{"Front door<br/>(no model): the decision row comes first"}
    FD -->|"recall (default)"| MEM["Memory answer"]
    FD -->|"coding · ask · unregistered · interview"| EV["One route event;<br/>the shell decides"]
    EV -. "user goes ahead" .-> R3

    R3 -->|"Write · one per project · two in all"| CX["CoderExecutor<br/>with_coding_harness"]
    CLI1 --> NL
    CX --> NL["Native coding loop<br/>brain-coder-core"]
    NL --> CE[("Coding engine<br/>BRAIN_CODER_*")]
    NL -->|"read + write only"| WT["Detached git worktree"]
    WT -->|"run ends with changes"| PR["Pending coding_change_set"]
    PR -->|"approve by digest"| CO["Project checkout"]
    PR -->|"reject · expire"| DEL["Worktree removed"]

    CLI2 --> GX["GjcExecutor"]
    GX --> GC["gjc child<br/>sandbox-exec on macOS"]
```

Every loop writes to the same hash-chained audit log, and every route passes
the same authz gate. None of them can publish to memory or write to a
project's files on its own: the kernel loop proposes, and a coding run's
change set waits for a person.

The rest of this page has one section per loop, then a section on the chat
coding route that drives the native loop from a conversation.

## The kernel agent loop

The kernel loop (`src/agentloop/`, 18 modules) runs one model exchange at a
time. It takes the caller's input and turns the saved session history into a
request of bounded size. It streams one assistant turn, runs any tool calls the
model asked for, and repeats until the model stops asking or a limit stops it. It is the engine inside the Solve stage's agentic
crank (see [Architecture](./architecture.md) §Where each stage is implemented).
It is not a route, a policy or a human.

The same directory also holds code that is not this loop: the coding
executors (`executor_impl.rs`, `executor_gjc.rs`), the on-device bridge
(`bridge_afm.rs`, `provider_afm.rs`), the coding engine's wire
(`provider_wire.rs`, `coder_provider.rs`), the tiered cascade (`cascade.rs`)
and the `/v1/pi/stream` proxy (`pi_proxy.rs`). Some of those start
processes. On the GDL route, this loop starts none.

> **One route.** The loop ships no wire tables of its own. The one production
> route that drives it is `POST /workflow/cases/{id}/gdl`
> (`src/handlers/case_run.rs`). No CLI command drives it. The
> `/workflow/delivery/*` family (e.g.
> `GET /workflow/delivery/runs/{id}/trace`,
> `GET /workflow/delivery/runs/{id}/replay-verify`,
> `POST /workflow/delivery/runs/{id}/advance`) belongs to the delivery loop, a
> different axis. It does not drive, read, or observe this loop's
> conversation.

**What it can touch on that route.** The GDL route gives the loop no tools
and the default `ExecutionEnv`, which denies all file access, process
spawning and commands. In practice the model can only answer; a tool call
gets the unknown-tool refusal. The phase's proficiency can narrow the
environment further, never widen it.

### What the kernel loop is and is not


**It is:**

- The five-step driver in `src/agentloop/run_loop.rs`: input → context →
  stream → tool-exec → loop. Each provider call is one harness turn
  (`start_run` snapshots config → stream → `message_end` persists → 
  `finish_run` settles and audits `RunEnd`).
- The owner of the loop's bounds: at most `DEFAULT_MAX_TURNS = 8` provider
  turns per exchange, tool output truncated to `TOOL_OUTPUT_CAP = 16 KiB`
  before it enters history or context, tool wall-clock cut at `TOOL_TIMEOUT
  = 30 s` and surfaced to the model as a tool error.
- The single provider-dispatch seam (`admitted_stream`): one root-owned
  dispatch permit shared by every view and child, short ledger admission
  under the budget mutex, cancellation rechecked immediately before the
  `provider.stream` call. No alternate dispatch path exists.
- The durability story: the session narrative lands in `agent_session_events`
  (append-only, audited in-tx, exactly-once by idempotency key) while the
  harness queue drains into the outbox: two consumers, two tables, one
  audit chain. A terminal exchange receipt certifies both writes completed.

**It is not:**

- A provider. The provider is a pluggable seam (`LlmProvider` in
  `src/agentloop/provider.rs`): constructor-injected, channel-based,
  and **dropping the receiver is the cancel**, so no detached producer can
  outlive a cancelled turn. Tests ride the loopback fixture
  (`LoopbackProvider`, scripted turns, never a production provider).
  Production egress is the HTTP adapter (`src/agentloop/provider_http.rs`,
  kind `http`) and the AFM-stdio bridge provider
  (`src/agentloop/provider_afm.rs`, kind `afm-stdio`;
  `BRAIN_GDL_PROVIDER_KIND` selects; see Gates).
- A shell, a filesystem, or a process spawner. The loop never spawns a
  process or opens a file itself. Tool execution rides the SDK registry over
  an injected `ExecutionEnv`; the only process path is the mediated `exec`
  bridge (`src/agentloop/exec.rs`), which takes an argv **array** (no shell)
  through `hostcalls::build_rooted` mediation (the run's worktree, its
  budget, cancel and wall deadline; an unrooted context refuses). The operator allowlist
  `BRAIN_ENGINE_EXEC_ALLOWLIST` is the trust anchor and empty means deny-all,
  fail-closed.
- A rewriter of history. Compaction appends one `compaction` event; rows are
  referenced, never mutated. Context assembly reshapes around the latest
  boundary.
- A human. Nothing in this directory approves, publishes, or resolves. On
  close the machine emits proposals; humans dispose. See Gates and human
  seams.

### Lifecycle and phases

One exchange (`run_turns_keyed`, with caller-persisted request keys for
explicit retries; convenience `run_turns` always mints a new exchange):

1. **Claim and admit.** `loop.before_start` policy runs before the claim and
   the invocation row. Then the case claim is acquired, the harness turn
   opens, and `loop.before_input` policy runs after the claim gate but
   before admission and any provider call. Admission is idempotent by
   request key: an exact retry returns the stored receipt; it dispatches
   nothing, debits nothing, reserves nothing.
2. **Context.** Replay (capped at `session_log::REPLAY_CAP = 500` rows,
   `PAYLOAD_CAP_BYTES = 64 KiB` per payload) is projected by
   `src/agentloop/context.rs` (`scoped-context-v2`) into the closed
   `ChatMessage` vocabulary: user, assistant (with re-keyed tool calls
   `e{exchange}:t{turn}:c{index}`), tool results, delegation summaries,
   compaction summaries. Complete tool groups only: a partial group, an
   orphan result, a mismatch, or a duplicate refuses loudly. `control:*`
   rows and `canceled` markers are not conversation; a `compaction` row in
   the projected window refuses (`CompactionBoundary`) so callers must route
   through `reconstruct`/`admit`, never drop the boundary to bypass it.
3. **Stream.** The assembled `ProviderRequest` (system prompt, messages,
   tools; value-typed, provider-neutral) is size-checked (`REQUEST_CAP =
   1 MiB`) and streamed as typed deltas. One provider call may overshoot a
   budget reservation; the actual usage still counts.
4. **Tool-exec.** Each requested call is journaled as `control:tool_intent`,
   executed via the registry under the loop's `ExecutionEnv`, truncated to
   the output cap, and appended as `tool_result` plus `control:tool_done`.
   New calls validate codec and shape only (`validate_calls`): syntax, not
   authorization; the registry and capability gate still decide what may run.
5. **Loop or settle.** Tool-free assistant turn → `Completed`. Turn cap →
   `TurnCapReached`. Token ceiling crossed → `BudgetExceeded`. Cancellation
   → `Canceled` (the harness is aborted on the same settlement path as
   finish; a `canceled` session event is appended). Provider failure after
   admission → `ProviderFailed`, durably finalized before the caller sees
   it. A partial write retains the claim and **refuses retry**. There is no
   automatic projection repair or tool replay.

The outcome vocabulary (`RunOutcome`) is terminal and typed; `LoopError`
(`Harness` / `Provider` / `Persist` / `Hook`) is for infrastructure and
contract breaches only. Cancellation and the turn cap are outcomes, not
errors.

Compaction rides the loop top at the Idle boundary (`just_before_call`,
all-on by default with `tool_result_clearing` and `selective_retention`):
pressure is the SDK's own numbers (compact at ≥ 16k window tokens, keep
~20k verbatim), the summary is produced by the loop's own provider under a
dedicated system prompt, and the result commits as one event with a
sequence manifest. Each committed compaction is then probed as an
experiment (`src/agentloop/compaction_probes.rs`): 10 deterministic lexical
probes, integer per-mille arithmetic, degradation at ≥ 500‰ lost latches
the conservative posture: no further auto-compaction this episode. A weak
baseline (fewer than half the probes hitting pre-compaction) is reported as
no signal, never as degraded. At most `max_events_per_episode = 16`
compactions per episode; past that the loop stops loudly at the
budget-exhausted terminal with a named session-log row.

Delegation (`src/agentloop/subagents.rs`) is a child `LoopDriver` over the
same host and the same run: same audit chain, kind-prefixed narrative
(`child:<name>:`), one parent-visible `subagent_result` event. The child
gets a **narrowed** environment (capability subtraction, never addition;
the process grant dies on a disjoint command ask) and a subset of the
parent's tools. Budgets reserve from the root only (depth-bounded; deeper
nesting refuses structurally), and a started call that ends without
`MessageEnd` marks the shared authority accounting-incomplete and refuses
further dispatch rather than inventing a number. There are no nested
fibers and no parallel identity: the child rides the parent's principal.
Outcomes mirror the loop's: `Completed` / `BudgetExceeded` / `Capped` /
`Canceled` / `ProviderFailed`.

In production the only delegation is the GDL adversarial recheck
(`delegate_owned_budgeted`, reached from `src/workflow/gdl.rs`); the general
`delegate` and `delegate_owned` entry points are test-only.

### Gates and human seams

Three policy boundaries, all constructor-injected (`LoopHooks`), never
env-driven, each denied loudly with one coarse audit row and no payload
echo: `loop.before_start` (before claim and invocation row),
`loop.before_input` (after claim, before admission/provider; deny retains
the claim), `loop.before_compaction` (only when a cycle is genuinely
pending; deny skips it and pressure re-evaluates next exchange). Dispatch
runs under a deny-closed 500 ms deadline (`HOOK_DEADLINE`); expiry denies,
a late verdict can never be applied, listener panics are contained (counted,
never a denial, never a bypass), and deny reasons are bounded to 160 chars.
With no operator policy supplied the driver is built `pass_through()`:
an empty registry whose waterfall is `Ok`.

The model-facing boundaries are equally explicit. Context shaping masks PII
unconditionally before the read seam and refuses credential tripwires and
suspicious patterns, but detection is bounded markers, not a scanner, and
framing does not guarantee model obedience (see Limits). The HTTP provider
adapter requires HTTPS, screens the endpoint for SSRF with DNS pinning,
follows no redirects, retries nothing, keeps key material on the
server-owned root-confined secret path, and carries the declared sampling
contract (`temperature: 0.0`) on every request, refused before the send if
absent, which buys attribution ("the contract was honoured; upstream
moved"), not determinism.

Humans enter at the edges this loop deliberately leaves open:

- **Launch is operator-only.** `POST /workflow/cases/{id}/gdl` launches one
  episode on a fresh `troubleshoot` run with a bounded `{ticket}` body
  only; caller-selected provider fields get `400 gdl_request_migrated`.
  Provider destination, model, and secret are server-owned via
  `BRAIN_GDL_PROVIDER_BASE_URL`, `BRAIN_GDL_PROVIDER_MODEL`,
  `BRAIN_GDL_PROVIDER_SECRET_FILE`, and `BRAIN_GDL_PROVIDER_SECRET_ROOT`.
  JWT callers need domain Write plus the `workflow` role; role-less JWTs,
  unknown roles, and `agent@loopback` bearers are refused before any
  secret, DNS, or provider work (era-pin: v1.29.0, 2026-09-25, "GDL
  boundary, governed decisions, and model identity").
- **Stuck is human-routed, not machine-resolved.** The operator answers
  through `POST /workflow/runs/{id}/handoff/decision` and
  `POST /workflow/runs/{id}/back-referral/return` (era-pin: v1.28.92,
  2026-09-22).
- **Close proposes; only the gate disposes.** On resolve the loop enqueues
  capture proposals on the pending `/proposals` queue
  (`capture_proposals_on_resolve`): proposals only, never publication.
  What meaningful control over those proposals looks like is the subject of
  [Human in the loop](./human-in-the-loop.md): comprehensibility,
  reviewability, actionability, consequentiality. The promotion path's
  disabled-by-construction posture is documented in [The create
  loop](./create-loop.md). It is a different loop, but the same moral: an
  unmeasured gate presented as a safety property is a claim nobody has
  demonstrated. For the team habits that keep proposals and domains
  trustworthy (write-location conventions, review as gate), see [One Brain
  for the Whole Team](./team-workflow.md).

### How to operate and observe it

- **Configure the provider profile or run deterministic.**
  `BRAIN_GDL_PROVIDER_KIND` picks the provider: `http` (the default) or
  `afm-stdio` (the on-device bridge). For `http`, set all four
  `BRAIN_GDL_PROVIDER_*` connection variables together, or none. For
  `afm-stdio`, leave those four unset. Partial profiles refuse bootstrap; readiness reports `gdl_provider:
  disabled|configured|invalid` with no URL, path, model, or credential
  retained. A deployment that never configures the profile runs the
  deterministic posture only. `BRAIN_ENGINE_EXEC_ALLOWLIST` governs the exec
  bridge independently: unset or empty denies all exec.
- **Launch and read the terminal.** `POST /workflow/cases/{id}/gdl` with
  `{"ticket": "…"}` (1 to 8,192 bytes after trimming). See the GDL section below
  for the limits and the full list of refusals.
- **Verify, don't re-run.** The audit chain verifies offline
  (`verify_chain`; mediated exec writes land in the same chain the loop
  writes). Session history replays from `agent_session_events` via
  `session_log::replay`. Delivery's `replay-verify` comparator is the model
  for this posture: it recomputes addresses from stored columns and never
  re-runs a model, and it reads `delivery_traces`, not the conversation
  log.
- **Watch the meters.** Every provider call is token-metered (per-class
  telemetry is recorded adjacent to the call in `admitted_stream`, so the
  counter and the guard read off one place); deployments surface this on
  `/metrics`. Hook denies and steers land as coarse audit rows
  (`loop.before_start` / `loop.before_input` / `loop.before_compaction`,
  fixed kernel reasons only). Compaction commits carry their probe report
  (`control:compaction_probe`: probes, pre/post hits, lost-per-mille,
  degraded) beside the summary event.

### Honest limits

- **The loop is unprivileged by construction, and that is load-bearing.**
  Deny-all scoped envs, empty tool registries (an unknown tool is a loud
  refusal), capability subtraction on delegation, fail-closed exec. Any
  deployment that widens these to "make the demo work" has left the
  documented posture. Say so out loud.
- **Provider output is untrusted input.** Masking, tripwires, framing, and
  the sampling contract raise the cost of misuse; none of them prove safety
  or obedience. Encoded or unmarked secrets are an explicit ceiling of the
  marker-based tripwire, and a confident summary is unverified prose until a
  human or a check says otherwise.
- **Budgets bound dispatch, not physics.** One in-flight provider call may
  overshoot its reservation; unknown spend (a call ending without
  `MessageEnd`) refuses the whole authority rather than guessing. The turn
  cap, token budget, output cap, request cap, payload cap, and compaction
  quota are stops, not guarantees about what happens before the stop.
- **No automatic repair.** A partial write keeps the claim and refuses
  retry; there is no projection repair, no tool replay, no silent fallback
  provider, no in-seam retry loop. A stuck claim is an operator problem
  with an audit trail, not a self-healing system.
- **Compaction forgets on purpose.** A summary preserves decisions, open
  questions, and intent. It does not preserve evidence bytes. Retrieval
  against compacted history is measured per-compaction by the probes, and a
  degraded window latches conservative for the episode; but the probes are
  lexical, local, and integer. A faithful-looking summary that drops
  meaning without dropping tokens is outside what they can see.
- **History.** The GDL launch boundary and provider/secret hardening closed
  in v1.29.0 (2026-09-25); the exec OS boundary and the human
  handoff-decision routes landed in v1.28.92 (2026-09-22); the case runner's
  own wall cap and cancellation, and the native coding loop's chat route,
  landed in v1.29.52 (2026-12-07); the front door, its two audit rows and the
  editions landed in v1.29.57 (2026-12-28). Correct this page when the tree moves,
  never the other way round.

## GDL workflow cases

`POST /workflow/cases/{id}/gdl` (`src/handlers/case_run.rs`) runs one case
of the GDL troubleshooting machine (`src/workflow/gdl.rs`) on top of the
kernel loop.

**Who can start it.** A JWT caller needs domain Write and the `workflow` role.
Role-less JWTs, unknown roles and `agent@loopback` bearers are refused before
any secret, DNS or provider work. The body is `{ticket}` only; a caller that
sends provider fields gets `400 gdl_request_migrated`.

**What it runs on.** A fresh `troubleshoot` run: status `active`, revision 0,
and state `{}` or a seeded split child. The provider is the server's, chosen by
`BRAIN_GDL_PROVIDER_KIND` (`http` or `afm-stdio`). The case's token budget is
`BRAIN_GDL_CASE_TOKEN_BUDGET` (default 11,961, three times the measured
per-case figure).

**Its limits.**

| Limit | Value | Where |
|---|---|---|
| Case wall cap | 900 s | `GDL_CASE_WALL_SECS`, `src/config.rs` |
| Route timeout | 930 s (the wall cap plus the shared 30 s), outside the shared 30 s layer | `GDL_CASE_TIMEOUT_SECS`; `src/server/router/workflow.rs` |
| Body limit | 1 MiB, kept on the route itself | `src/server/router/workflow.rs` |
| Provider request | 5 s to connect, 20 s to the first byte, 25 s in total | `src/handlers/case_run.rs` |
| Ticket | 1 to 8,192 bytes after trimming | `src/handlers/case_run.rs` |

**How it stops.** The case runs in its own task. The wall cap, a client
disconnect or the route timeout cancels its token, and the case settles
`Canceled` on its own. That matters: a dropped future would keep the claim,
and the run could never be launched again.

**How it fails.** Each refusal has a name:

- `403` for an agent bearer or a JWT without the `workflow` role;
- `422 run_kind_invalid` and `422 context_content_refused` (the ticket tripped
  the secret tripwire);
- `409 run_not_fresh`, and `409 gdl_provider_failed` for a run whose provider
  already failed;
- `503 gdl_case_wall_cap`, `503 gdl_provider_failed`,
  `503 provider_cancelled`, `503 gdl_episode_unavailable` and
  `503 gdl_bridge_unavailable`.

A provider failure after admission is final: the first launch returns `503`,
a later launch against that run returns `409`, and no provider work is
replayed.

**How it audits.** Phase transitions, checkpoints and the session-log append
write their audit row in the same transaction as the write, and fail the
write if the row fails. On resolve the case files capture proposals for a
person to review; nothing publishes on its own.

## The native coding loop

The native coding loop lives in `crates/brain-coder-core`. It reads and edits
files in one directory on a model's instructions. `CoderExecutor`
(`src/agentloop/executor_impl.rs`) puts it behind the kernel's executor seam.
`with_coding_harness(model)` turns on the coding posture: the fixed coding
system prompt, the task's objective, the caller's model id, and the coding
preset (budget nudges, the repeat detector, the completion gate and
tool-result clearing).

**Who starts it.**

- `POST /chat/coding/runs`, through `CoderExecutor` with the coding harness
  (see the next section).
- `brain coder print`, the headless one-shot. It calls the crate's loop with
  the coding preset and a one-hour wall cap. `--write` and `--exec` widen its
  envelope only when given; `--live` drives a real engine.
- `brain coder run`, through `CoderExecutor` without the harness: a scripted
  provider, read-only, 120 s.
- `brain coder bench --arm scripted|live`, the preregistered bench.

**What it can touch.** Only its workspace, through `WorkspaceSeam`. The seam
refuses `..`, any path outside the root (checked against the root as given and
as resolved), dangling symlinks, a fresh write through a symlinked directory
that leaves the root, and any `.git` path. The seam itself never runs a
command; it refuses to read a file larger than 16 MiB. The tools are `read`,
`glob`, `find`, `grep`, `write` and `edit`.

`edit` takes one replacement or a list of them (`edits`). Every edit in
a list is matched against the file as it was before the call, the edits
must not overlap, and either all of them land or none does. It also
takes pi's (`oldText`/`newText`) and gjc's (`old_text`/`new_text`/`all`)
spellings. The read, the splice and the write all happen under the
file's mutation lock, keyed by its absolute path.

`edit` and `write` refuse a generated file: one whose name is a
generated-file name (`*.pb.go`, `*_pb2.py`, `zz_generated.*`, and the
rest of gjc's list) or whose leading comment block, within the first
1,024 bytes, carries a generator marker such as `Code generated by` or
`@generated`. The check reads the file as it is on disk under the lock,
every time; a new file is checked by name only. `write` takes the same
lock as `edit`.

A clearing batch first clears every tool result a later one superseded:
a read of a file a later `edit` or `write` changed, a read whose lines a
later read of the same file showed in full, an earlier identical call of
any other tool, and an earlier run of the same build, test or status
command through `exec`. The results it keeps whole are the last ones
still current. Paths are compared root-relative and normalized. Refused
results are never superseded. A batch still fires only at the threshold,
so the prompt prefix stays stable between batches.

A `read` of a file with unresolved git merge conflicts ends in a note that
names the lines of every conflict block in the file, inside the window
or not, and says to resolve each one with `edit` by replacing the whole
block. Markers count only at column 0, alone or followed by one space
and a label, and a block counts only when it closes. CRLF files are
scanned the same way.

`read` also takes gjc's line selectors on the path (`<path>:10-20`,
`:10+5`, `:L10-L20`, `:10-`, and an ignored `:raw`), gjc's `sel`
argument, and pi's `file_path`. A selector is tried only after the path
as written is not found, so a file whose name holds a colon still reads.
Re-resolving one path (a selector or a suffix match) stops at 4, and one
call's arguments are capped at 16 KiB (`write` and `edit` exempt).
A directory path lists its entries two levels deep, a subdirectory's
first 12 entries shown and the rest counted. A missing path that exactly
one workspace path ends with (on a component boundary, compared as
text) is read from there, and the output's first line says so; when
several end with it, the refusal names them.

`grep` searches for literal text unless the call passes `regex: true`.
It takes the argument names gjc and upstream pi use as well as its own
(`paths`, `i`, `skip` from gjc; `glob`, `ignoreCase`, `literal`, `context`,
`limit` from pi), so a model prompted for either agent calls it
correctly. Files are walked in sorted order, so `skip` pages are stable,
and the footer says when a file hit the per-file cap and which `skip`
shows the next files.

**Running commands.** The kernel's mediated `exec` tool takes an argv array
(no shell) and admits only `BRAIN_ENGINE_EXEC_ALLOWLIST`'s entries by
argv[0], after the danger screen; the arguments are not restricted. It runs
under the OS sandbox `BRAIN_ENGINE_SANDBOX_BACKEND` selects, by default the
platform's (macOS `sandbox-exec`, Linux Landlock): no network, and writes
only in the workspace and the temp directory. On macOS it also cannot read
the places secrets are kept or the brain store; on Linux it can. A coding run never runs exec
without one: with `inherited` the tool is not offered and refuses by name. In a coding run it
runs in the run's own workspace (for a chat run, the detached worktree), never
in the server's directory, for at most `BRAIN_CODER_EXEC_TIMEOUT_SECS`
(default 300 s) per call. Under the coding harness, and in `brain coder
print`, the tool is offered only when it can run something: the envelope
grants exec and the allowlist is not empty. The system prompt then names the
allowed commands, and the completion gate asks the model to run the build and
tests before it finishes. A command that one of the coding tools serves is refused
before it runs, with the tool's name: `cat`, `head`, `tail`, `less` and
`more` on a file go to `read`; `grep`, `rg`, `ag` and `ack` to `grep`;
`find`, `fd` and `locate` with a name or type filter to `find`; and
in-place `sed`, `perl` and `awk` to `edit`. The check reads `argv`, so
`/usr/bin/cat` is `cat`. The chat route grants exec only with
`BRAIN_CODING_EXEC=1`; `brain coder print` only with `--exec`. On the bare
seam (`CoderExecutor` without the harness) the tool stays on the list and
refuses at its first line unless the envelope grants exec.

**Tool policy.** Every tool call in a coding run (`CoderExecutor` and
`brain coder print`) passes the kernel's policy before it runs
(`src/agentloop/tool_policy.rs`, attached through the coder crate's `before`
hook). It has one rule: `write` and `edit` may not change CI configuration
(anything under `.github/workflows/` or `.circleci/`, or a `.gitlab-ci.yml`),
because a change there runs code on the next push. The path is compared on
its components, lower-cased, in every argument spelling the tools accept;
reading those files stays allowed. The rule is a constant: no argument turns
it off.

**Project instructions.** Under the harness, and in `brain coder print`, the
first of `AGENTS.md` and `CLAUDE.md` at the workspace root that holds text is
put in the user message ahead of the task (not in the system prompt: it is
the repository's text, not the operator's), fenced, with invisible characters
stripped, cut at 16 KiB. It is screened first, like any untrusted write: a
file the screen quarantines or rejects is not carried at all, the next file
is not tried, and the run goes on without notes. One audit row per run says
`project notes loaded`, `project notes: none` or `project notes refused`
with the screen's class, never the text. Under compaction the notes are
summarized with the rest of the conversation, as the task is. The bench's
seed does not carry them, so the preregistered runs are unchanged.

**Retries.** The coding preset retries a retryable provider fault three times,
waiting 2 s, 4 s and 8 s (at most 30 s per wait); a cancel ends the wait at
once. An overflow compaction and the invalid-prompt resend do not wait.
When the server answers 429, or 503 with a hint, the wait is the longer
of the backoff and the server's `Retry-After` (seconds or an HTTP-date)
or `retry-after-ms`, still capped at 30 s. The hint is honored even in a
config with no backoff.

**Its limits** (from `crates/brain-coder-core/src/loop_/run_loop.rs` and
`tools/mod.rs`):

| Limit | Value |
|---|---|
| What the model sees of one tool result | 16 KiB |
| A tool's own output cap | 16 KiB |
| Tool-call slots per message | 64 |
| Tool-result clearing (coding preset) | starts at 52,000 tokens, clears every superseded result and keeps the last 4 live ones, re-arms after 8,000 tokens of growth |
| Token estimate (clearing, compaction) | UTF-8 bytes over 4, with each CJK, Kana or Hangul character charged 1 token; ASCII text estimates as bytes over 4 exactly |
| Repeat detector | warns at 3 identical calls, ends the run at 4 |
| Calls to a tool that was not offered | the third ends the run |
| Replies cut off at the output cap | recovered; three in a row end the run |
| Malformed turns in a row | 5 |
| No-edit nudge | once, at turn 15 |
| `grep`/`find` rows, files walked | 500, 20,000 |
| `grep` matches kept per file | 20 when the search covers several files, 200 for one file |
| `grep` context lines, compiled regex size | 10, 1 MiB |
| `read` default | 200 lines |

The wall cap is checked at the start of each turn, so a run can overrun it by
at most one turn. Behind `CoderExecutor` the cancel check also watches the
deadline, and it reaches a running command: each `exec` call's budget is the
smaller of `BRAIN_CODER_EXEC_TIMEOUT_SECS` and the wall time left, and a
cancelled run ends a running command within one 25 ms poll. The command
leads its own process group; on exit, deadline or cancel the whole group is
killed, so what it started in the background does not outlive the call or
hold its output pipes (each pipe reader gets at most 1 s after that).

**How it audits.** `CoderExecutor` writes one row when the run starts (a
failure refuses the run), one per tool effect, and one when it ends. A tool
effect whose audit row fails cancels the run and sends an error. `brain coder
print` fails the command when its audit rows fail. It takes its per-effect
rows from the JSON event stream, so in text mode it writes the end row but no
per-effect rows.

## gjc

gjc is a second coding agent, run as a child process for comparison on the
bench. `GjcExecutor` (`src/agentloop/executor_gjc.rs`) runs it as
`gjc --print --mode json` and maps its JSON events onto the same executor
seam. Only `brain coder bench --arm gjc` starts it; no route does.

**Where gjc comes from.** `BRAIN_GJC_PATH` names the binary and must be
absolute. Unset, the kernel looks for gjc beside its own executable. If gjc is
missing, the run is refused as not configured.

**What it can touch.**

- Argv only, no shell. The prompt always starts with `Task:`, so it can never
  be read as a flag, a file include or a slash command.
- A cleared environment: `PATH`, `HOME`, `TMPDIR`, the locale, `USER` and
  `GJC_*` only.
- Its tools come from the envelope: read tools with read access, `edit` and
  `write` with write access, `bash` only with exec. The bench grants read and
  write, no exec and no network.
- On macOS gjc runs under `/usr/bin/sandbox-exec` with a profile that allows
  everything except what it denies. It denies file writes outside the
  workdir, the temp dir, `~/.gjc`, `GJC_CODING_AGENT_DIR` and a few device
  files. It denies network use except loopback, outbound TCP to port 443 and
  unix sockets. A path that would inject profile syntax is refused.

**Not confined:** reads (gjc can read any file the kernel's user can), HTTPS
to any host (the sandbox cannot filter by host name), and everything on
other systems, where only the cleared environment and the `--tools` list
apply.

**Its limits.** The envelope's turns are counted at each `turn_start`, so an
extra turn is killed as it opens. The wall cap is enforced by the kernel, not
trusted to gjc. Child output is bounded: 1 MiB per line, 64 MiB of stdout in
all, 64 KiB of stderr kept, a 2 KiB result preview, 128-byte names and 16 KiB
of text or arguments.

**How it audits.** One row at the start, one per finished tool, one at the
end. A failed audit write kills the child and ends the run with an error.

**How it fails.**

- gjc may ask for a tool it was not given. gjc refuses that call, so it
  never runs. The kernel counts these, and the third ends the run
  (`unoffered_tools`).
- A tool outside the grant that did run is a bypass. The child is killed and
  the run names it (`bypass:<tool>`).
- Cancel, the wall cap or a dead receiver kills gjc's whole process group and
  reaps it.
- Known limit: a tool process that leaves the group (`setsid`) and keeps
  gjc's stdout open keeps the reader waiting after gjc exits.

## Coding runs from the chat

The chat can start a native coding run in a copy of a project the operator
registered, and nothing reaches the project's files until a person approves
the change.

```mermaid
sequenceDiagram
    participant U as Shell (chat)
    participant K as Kernel
    participant L as Native coding loop
    participant W as Detached worktree
    participant P as Proposal queue
    U->>K: POST /chat/turns {message}
    K->>K: route classifier (no model)
    K-->>U: event route {path: coding, project, objective}
    U->>K: POST /chat/coding/runs {project, objective, session}
    K->>K: Write gate, project registered, slot free, engine set
    K->>W: git worktree of the project's HEAD
    K->>K: audit row for the run
    K->>L: CoderExecutor + with_coding_harness
    loop up to 30 turns, one hour
        L->>W: read / write / edit
        L-->>U: delta · tool_call · tool_effect · diff
    end
    L-->>K: end record
    K->>K: screen the change set, file it
    K->>P: pending coding_change_set (digest)
    K-->>U: proposal_ready, then run_ended
    U->>K: POST /proposals/{id}/approve?digest=…
    K->>K: re-check digest, drift, base files
    K->>U: files written to the checkout, one audit row each
```

**1. The front door.** Before any model runs, `POST /chat/turns` decides where
the message goes in `src/service/front_door.rs`, and writes the decision to
the audit log as one row of two hashes: one of the message, and one of the
decision, which names the path, the tier ceiling, the budget and the edition.
Both can be checked and never read. If that row cannot be written, for example because the
store is locked, the turn ends with 503 `chat_route_unrecorded` and no model
is asked. The approval of a coding change holds the store's write lock while
it applies the change, so a message sent then can meet this refusal; send it
again.

A turn answered by Apple's cloud gets a second row. So does one that failed,
was stopped or lost its bridge while the cloud was permitted, because nobody
can say that its text stayed here. That second row is best-effort: it is
written after the bridge was asked, a write that fails is logged and the turn
goes on, and a turn cut off while the kernel itself stops may miss it. The
cascade (`BRAIN_CHAT_CASCADE`, off by default) asks a model up to twice before
this row can exist; those calls stay on this machine because each opens a new
bridge session, and the bridge never sends a session's first turn to the
cloud. The first cut is the coding classifier,
`src/service/chat_route.rs`. It is a pure function with no model, no I/O and
no SQL. It follows these rules, in order:

1. With no project registered, every message is a memory question (the
   classifier is not even called).
2. If this conversation already had a coding run, and the new message reads as
   an instruction to change something ("and add a test"), it stays on that
   project. A plain question ("what did you find?") goes back to recall.
3. A message that does not read as an instruction to change files goes to
   recall. "Reads as an instruction" means it contains one of 14 fixed verbs
   (fix, add, write, change, refactor, remove, delete, rename, implement,
   update, create, build, run, extract) and none of the question markers
   (what, how, why, explain, tell me, or a `?`). So "how do I fix a leaking
   tap?" is a question, not an instruction.
4. An instruction that names exactly one registered project is a coding
   request. A project is named by its registered name or by the last folder
   of its root, matched without regard to case. If it names more than one,
   the kernel asks which.
5. An instruction that names no registered project but contains a path-like
   word (one with a `/` or starting with `~`) is refused as unregistered.
   Without such a word it goes to recall.

A message the classifier leaves to recall can still be a problem to work
through with questions. The words that say so are never in the source. They
come from approved proposals of kind `route_example`: words, and the path a
message that holds them takes (`memory` or `interview`). A question holds no
example, and a message that examples of both paths hold goes to memory: the
kernel does not ask. No route files or approves an example yet, so today no
message takes that path. When one does, the kernel says that it cannot open
an interview yet.

Recall is the default for a reason. If the classifier guesses wrong, the
worst case is a memory answer to a coding request, never a file edit in answer
to a question. For every path but recall, the turn sends one `route` event
and ends. The shell, not the kernel, starts the run. `from_memory:true` skips
the classifier and every example.

The event names the highest model the turn's data may reach (`tier_ceiling`)
and a budget. The ceiling follows the edition in `BRAIN_EDITION`. A path that
asks no model is `code_only` in all of them:

| Edition | Evidence and interview answers | Project files |
|---|---|---|
| `mas`, unset, or any other word | `local_model` | `local_model` |
| `direct` | `local_model` | `own_provider` |
| `care` | `organisation_host` | `organisation_host` |

`organisation_host` is a model the organisation pins, on a host it controls. No
app built here sends `care` yet, and naming it does not make a kernel a care
build. The ceiling is recorded and sent; nothing enforces it yet. The decision
row also names the edition itself, as `unknown` for a kernel that was told
nothing or any other word. The kernel takes `BRAIN_EDITION` as the statement
of whoever started it; nothing signs that word.

**2. `POST /chat/coding/runs`.** The gate is Write. The checks, in order:

- the body (64 KiB at most) names a project and an objective of 1 to 4,000
  bytes;
- the session label is one token of 64 bytes at most;
- the project is in `BRAIN_CODING_PROJECTS` (a JSON list of `{name, root}`,
  empty by default) or is a live `coding` folder grant (`POST /grants`, Admin).
  `GET /coding/projects` lists both. The approval checks again, in its own
  transaction, so a change set for a revoked folder is refused;
- a slot is free: one run per project (`409 coding_run_in_progress`) and two
  in all (`429 coding_runs_at_capacity`);
- an engine is configured (`BRAIN_CODER_WIRE`, `BRAIN_CODER_BASE_URL`,
  `BRAIN_CODER_MODEL`, optional `BRAIN_CODER_API_KEY_FILE`). A loopback engine
  is refused unless `BRAIN_PROVIDER_LOCAL_PROFILE=1`, which is off by default
  and admits loopback IP literals only.

The kernel then cuts a detached git worktree of the project's HEAD in the temp
directory and writes one audit row for the run. If that row fails, the run
does not start. The envelope is read and write in the worktree, no exec, no
network, 30 turns, one hour and 8,192 output tokens.

**3. The stream.** Events, in order: `run_started`, then any of `delta`,
`tool_call`, `tool_effect` and `diff`, then `proposal_ready` if there are
changes, then exactly one `run_ended` or `error`.

- `delta` is the model's own text.
- `tool_call` carries the call's `arguments`, cut to 2,000 characters and
  passed through `sanitize_read`, with `arguments_truncated`.
- A tool's output reaches the chat only as `tool_effect.preview`, sanitized.
  It never appears in `delta`.
- Errors inside the stream are `coding_run_failed` (the run failed or ended
  without its end record), `coding_run_cancelled` (its job was cancelled) and
  `coding_change_set_refused`.

**The run is a job.** A run that starts opens a `coding` job (`GET /jobs`,
`GET /jobs/events`). Its `done` is the number of tool effects so far.
`POST /jobs/{id}/cancel` ends the run, files nothing and removes the copy.
A run that files a change set waits in the phase `review` as
`waiting_approval`. The approval that applies the change completes the job; a
rejection or an expiry cancels it, and it can no longer be cancelled by hand.

**4. The approval (C3).** A run that ends with changes files them as a pending
`coding_change_set` proposal. The change set is screened for injection when it
is filed, and under `INJECTION_POLICY=reject` it is not stored. It holds at
most 200 files and can never be edited. Only
`POST /proposals/{id}/approve?digest=…` writes to the project's checkout. At
approval the kernel checks four things again:

- the project is still registered;
- the worktree still digests to what was shown;
- the file list is exactly the run's;
- each file in the checkout still matches the run's base.

Any miss refuses by name and writes nothing. The writes, the approval and one audit row per file share one
transaction; a failure restores every file already written.

**5. Cleanup.** The run's worktree is removed when:

- the client disconnects (the run is cancelled first, and the kernel waits for
  it to end);
- the run fails, or ends without its end record;
- the change set is empty;
- the change set is rejected;
- the change set expires (the proposal TTL, `BRAIN_PROPOSAL_TTL_SECS`, default
  seven days).

Expiry is lazy: it happens when someone next acts on the proposal. An expired
change set nobody touches keeps its worktree until then.

**What this route does not do.** It has no agent-class refusal of its own;
the Write gate decides. It does not run the kernel loop's secret tripwire.
The run's conversation turn is saved after the run, and a failure there only
logs a warning.

## The model proxy (not a loop)

`POST /v1/pi/stream` (`src/agentloop/pi_proxy.rs`) passes a conversation to
one loopback engine (`BRAIN_PI_UPSTREAM_URL`, a loopback IP literal) and
streams the answer back. It returns the model's tool calls as events and runs
none of them. It is Read-gated, allows two streams at a time, and stops a
stream at 16 MiB or 660 s. See [the API reference](./api.md).
