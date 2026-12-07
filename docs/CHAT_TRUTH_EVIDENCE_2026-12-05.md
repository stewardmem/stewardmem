# The chat's truth guarantee — the evidence file (2026-12-05)

**The round:** `chat-truth-contract`, base `ee9ed41e`. Two passes on
2026-12-05, both landed on `main`. **The law in one sentence:** the chat
model is chosen by its truth guarantee, and every label the kernel puts on
an answer is backed by something the kernel checked.

Nothing here is a claim about answer quality on a real store. Every
measurement is of fixed prompts on written memories, through the real
kernel, the real recall core and the real bridge, on macOS 27.2.1.

## 1 · What was wrong, measured

Four ways an answer could carry a label it had not earned:

| # | The shape | What the user saw | How it was shown |
|---|---|---|---|
| 1 | The default chat tier sends `abstain:false, claims:[]` (no claim schema) | "Grounded: every claim cites the memory it came from" — with nothing checked | The verdict over an empty list falls through to `supported`; a route pin with a stub bridge, half the answer invented, came back `supported` |
| 2 | Zero hits with an `ok` recall decision | The model's own knowledge as a memory answer | Asked with an empty fence the on-device tier answered "Sophocles" with `abstain:false`; the live follow-up pin's own words: "turn 1 answers through the bridge (empty store, honest ok)" |
| 3 | The fence labels a hit with its row id; the claims ask for a 0-based index | A faithful answer labelled `unsupported` | The green-tea golden replayed: one hit, row id 1, every claim `[1]`, cited 0, unknown 4 |
| 4 | `abstain:true` together with claims | "Grounded" on an answer the model flagged as a decline | A 600-word guide asked of five sentences: `abstain:true`, five claims, `supported` |
| 5 | A reply cap too small for the typed answer | A failed turn where a short answer was asked for | With the guides a one-question turn needs about 117 output tokens: every cap from 16 to 96 ended `generation_failed`, and the kernel used to clamp a too-small request up to 16 and send it |

## 2 · What was built, and what was red first

| Commit (first pass, rebased) | The act | The red |
|---|---|---|
| `d52794ad` | The default chat model is the on-device tier (`afm3-core`), the tier whose answers carry abstain and claims | The tier-selection pin named the 4B MLX writer as the chat default |
| `30510e30` | A zero-claim answer is judged by claims the kernel derives from its own sentences (the cascade judge's span law), on both the live arm and the answer cache | A stub-bridge route pin: one sentence carried, one invented → `supported` |
| `4d0c515f` | Zero hits, whatever the decision: the kernel's own notice; the model is never asked | The gate's unit pin asserted `ok` with zero hits reaches the model; the empty-store route pin came back `{"abstain":false,"text":"Sophocles"}` |

| Commit (closing pass) | The act | The red |
|---|---|---|
| `7509cdec` | The fence leads each hit with `hit <index>` | A unit pin: each hit carries its index in list order |
| `a3d8b341` | The model's abstain flag wins, claims or not; a fabricated citation still outranks it. A decimal is not a sentence end | `left: Supported, right: Abstained`; "The array is 4." split from "4.2" |
| `4f00e1a4` | The typed answer's guides (`answer` described as the complete answer, claims capped at six); the prompt version `chat-27v3`; the two golden sessions replayed through the kernel | The replays were a reviewed record nothing executed |
| `f256e724` | The prose-coverage measurement, and the law it pins | — (a record; its pin: a Supported answer has every claim carried) |
| `e7769b4d` | A reply cap below 128 or above the reserve is refused by name, `chat_reply_cap_invalid`, before the model is asked | A route pin: a 64-token request streamed a turn (200) instead of refusing (400) |

One accessor (`handlers::chat::prompt_version`) and the three selectors
in `chat_support` were added with their tests in the same edit and never
ran red; each is a short pure function over pieces that were red first.
So was the reply cap's unit pin; the route pin for it was red first, and
its red was taken after the fact by restoring the old clamp.

**A pin this file first listed was not in the tree.** The commit that
made the abstain flag win (`a3d8b341`) says a decline with a fabricated
citation is pinned Unsupported. That pin was written, then dropped by a
rewrite of the same file before it was committed. It is restored
(`7ffdd178`), and its red was taken afterwards.

## 3 · The measurements

**The reply cap is not what limits an answer.** One request, three runs:
409 output tokens at cap 512, cap 1,024 and no cap. The real budget is the
4,096-token window; the planner holds 1,024 as the reply reserve.

**The typed answer's guides move the prose, not the question's own length
request.** Words of prose / claims sent, before → after:

| Prompt | Before | After |
|---|---|---|
| Plain question | 19 / 5 | 103 / 6 |
| "In three sentences…" | 36 / 3 | 39 / 3 |
| "About 900 words" | 43 / 7 | 94 / 6 |
| "Prose first…" | 163 / 6 | 181 / 6 |

**The abstention battery, on the shipped build.** 16 of 20 correct:
answerable 10 of 10 answered, unanswerable 6 of 10 abstained (was 14 of
20: 8 of 10, 6 of 10). Cold control 10 of 10. Reported, not gated.

**The goldens, executed.** Both sessions replay green: each turn's recall
decision is the golden's, the top hit is a stored row, the answer speaks
in its memory's terms. The green-tea session: `unsupported` →
`supported` (3 cited, 3 quoted) with the fence's index.

**Prose the claims do not cover.** 18 turns over six memories and three
question shapes: 67 prose sentences, 48 among the tier's own claims, 58
carried by the memory, 8 uncovered. All eight are the model stating what
the memory does not hold ("the provided memory contains only emergency
first aid instructions for minor burns"). One ("Do not burst blisters.")
is in the memory and was missed by the span matcher's six-word floor. No
invented fact appeared in prose. The prose is left as it is.

**The on-device model on this machine.** `contextSize 4096`; 24 supported
languages including Dutch; `supportsLocale` true for all five shell
locales. The language list is OS-version dependent.

## 4 · What was verified

- The combined tree (this round with the rp8-replan line): fmt, clippy
  (default and bench), the crates' clippy, census, deny and the full
  suite green. The badge derived by `scripts/badges.sh --verify-count`.
- The macOS lane: `swift test` in `shell-macos`, 44 AFM tests in 4
  suites and 9 vision-sidecar tests.
- Live pins on both tiers: the empty-store turn is the kernel's notice on
  the on-device tier and on the real MLX tier.

## 4a · The route classifier, the coding route, and two flakes, added 2026-12-06

- **The route classifier** (D6 stage C1, 848c0777):
  `src/service/chat_route.rs`, a pure function from a message to recall,
  coding, ask or unregistered, decided before any model runs. Recall is
  the default; coding needs an imperative AND a registered project; two
  named projects ask; an unregistered path is named back and never
  searched for; a follow-up instruction stays on the coding path. Eight
  truth-table pins. The table was red first on a possessive ("fix brain
  server's read path"), so the matcher treats any non-alphanumeric
  character as a word boundary.
- **The history-pressure pin, fixed** (0dd83cd4). The macOS lane's test
  was refused intermittently by Apple's guardrail ("May contain unsafe
  content": 2 passes in 5 with the guides, 3 in 4 without). Its filler
  was one word repeated over a thousand times. It is now prose, sized so
  the trimmer can drop every exchange (a first prose attempt at twelve
  repeats failed 6 of 6 with a raw overflow). 8 of 8 runs pass, no
  guardrail refusals, and the anti-vacuity assertion still holds.

- **The route.** `POST /chat/coding/runs` (aeab6d25, 8d2145ab): Write
  gate, registered projects only (`BRAIN_CODING_PROJECTS`, empty by
  default), a detached worktree of the project's HEAD, read and write
  there, no exec, no network, 30 turns, one hour, every tool effect
  audited, its own SSE vocabulary, named 400 and 503 refusals. The route
  lane passes 4 of 4 and proves the worktree law end to end: the write
  lands in the worktree and the user's checkout is untouched. The authz
  matrix passes 62 of 62.
- **Two findings that shaped it.** The executor body was not the
  harness: it never used the task's objective and sent the model id
  `coder`, so `with_coding_harness` was added first (db1ba266). And the
  seam had no effect receipt, so the body now emits
  `ToolResult { call_id, ok }`.
- **The inventories a wire change moves.** The full gate run refused the
  route three times, each by name: the three-way doc gate could not see
  a fully qualified `axum::routing::post(...)` call (now written in the
  house shape, routes 250 to 251); `r48` pins both route tables (moved,
  round named); the error taxonomy needed `ResolveError` classified
  (`input`, with the `Display` its renderer requires).
- **The OCR bound** (835477a1): 30 s to 120 s. A cold Vision OCR took
  27.7 s alone and 34 s under suite load; the pin failed in three loaded
  runs before the change and passed in two after.
- **A leaked test process** (e7b2e7a7): the route lane's stub engine was
  never killed; 18 had accumulated and one held the pipe that
  `badges.sh --verify-count` reads, so the badge hung. The stub is now
  killed and reaped by a guard; the lane leaves zero processes.
- **Verified on the final tree:** fmt, clippy (default and bench), the
  crates' clippy, census, deny, the full suite (4,467 passed), and the
  badge by `scripts/badges.sh --verify-count`.

## 4b · The coding path end to end, added 2026-12-06

- **The dispatch** (9f8854aa). The classifier is now called by
  `POST /chat/turns`, before any model and before the bridge. Red first:
  four of six new route-lane pins failed (the coding outcome, the tie,
  the unregistered path, the follow-up after a run); the two that passed
  are the guards (a question and `from_memory` reach the memory path).
- **The approval before the first write** (dd828e14). Red first: six of
  seven new route-lane pins failed (the filing, the apply with its audit
  rows, drift, a conflict in the checkout, the rejection, an edited set
  naming a file the run did not change); the ingest guard passed, as it
  should. Through the real router, a real git repository, the real
  executor and a stub engine: the approval writes the run's bytes to the
  checkout with two audit rows (the file, the approval), and every
  refusal leaves the checkout as it was.
- **The shell** (42b16c21). Ten new pins; written after the spine
  change, so their red was taken by drill (the `route` payload arm off:
  three fail). check, lint and the full vitest suite green (466 passed).
- **Two guards earned their keep.** The duplicate-helper guard caught
  two helper names in the new service module; the error taxonomy made
  the apply's error enum classify itself (the internal cause of a failed
  apply goes to the log, not the wire).
- **One pin read past its row.** A review-queue pin read the last census
  row to the end of the test file, so a `reject` path listed later in
  the file counted as that row's claim. It now stops at the row's close.
- **The full suite caught one more.** The R70 pin found the approve
  branch's warning interpolating the apply's internal cause outside the
  LogValue seam; it now rides the seam (c5ff4351).
- **Verified on the final tree:** fmt, clippy (default and bench), the
  crates' clippy, census (re-derived), deny, the full suite (4,485
  passed), the badge by `scripts/badges.sh --verify-count`, and the
  shell's check, lint and vitest suite.
- **Not verified here:** a coding run against a real engine from the
  app. Every pin uses a stub engine.

## 4c · One coding run against a real engine, added 2026-12-07

Run on 2026-12-06 at `029b1432`: a test kernel with its own scratch
store, the pinned llama-server serving Arm 2 on loopback, one registered
project (a small Rust crate). Driven over HTTP, not from the app.

- `POST /chat/turns` with an imperative naming the project: `route`,
  path coding, that project.
- `POST /chat/coding/runs`: 78 s, stop reason `Completed`, 8 tool calls
  (glob 3, read 3, edit 2), every effect ok, one proposal (one file
  modified). The project's checkout was unchanged until the approval.
- The approval (`/proposals/1/approve?digest=…`): 200, one file applied.
  The checkout's diff hashes to the proposal's `diff_digest`; the
  crate's tests pass 2 of 2, one of them written by the model.
- The scratch store's audit chain: 16 rows (the run, 8 tool effects,
  the run's end, the turn, the file, the approval); `/audit/verify` ok.
- **Three findings, handled in the loop-wiring audit** (`16f0cd63` to
  `bb9b26db`): `run_ended` reported 0 tokens (the executor never sent
  the loop's usage; fixed, `4c742b83`); a tool's output reached the user
  as a `delta`, as if the model had said it, and `tool_effect.preview`
  was always empty (fixed, `6f8f2964`); `tool_call` carries no arguments
  (a wire change, owed to a later round; closed in the loops-harden
  round, see §5).

## 4d · The chat run, the CLI and the bench: what differs

Recorded on 2026-12-07 (loops-harden round). The three callers of the
native coding loop do not offer the model the same tools:

| Caller | Tools offered | exec | Wall cap |
|---|---|---|---|
| `POST /chat/coding/runs` | tier 1 + the mediated `exec` definition | offered, refused at the tool's first line (the envelope has no exec) | 1 hour |
| `brain coder print` | tier 1; `exec` only with `--exec` | only with `--exec` | 1 hour (new this round; before, none) |
| `brain coder bench` native arms | tier 1 | never offered | 1 hour |

So a chat run can spend a turn calling `exec` and getting the named
refusal, which a bench run never sees. The bench is unchanged on purpose:
its measured arms stay comparable. A chat number is therefore not a bench
number.

## 5 · Recorded, not fixed here

Closed since this record was written (loops-harden round, v1.29.52):

- **`tool_call` carries its arguments.** The SSE event now has
  `arguments` (the model's JSON, cut to 2,000 characters and passed
  through `sanitize_read`) and `arguments_truncated`; the shell shows the
  first 120 characters under the tool's name.
- **The refusals name `BRAIN_CODING_PROJECTS`** and show no CLI flag.
- **`coder print` has a wall cap** (one hour, as the chat run), and the
  exec difference between the three callers is recorded in §4d.

Still open:

- **Projects are registered by environment only.** `BRAIN_CODING_PROJECTS`
  is the registry; the Settings entry the design names (a folder picker)
  is not built.
- **The engine is the operator's to start.** The kernel reads
  `BRAIN_CODER_*`; launching Arm 2 beside the on-device model, and the
  pin check before it runs, are not wired into the product.
- **The classifier is unmeasured.** No labelled set of real-shaped
  messages exists yet, so its confusion is not known.

- **The span matcher's floor.** A sentence under six words shared with a
  long memory is not matched ("Do not burst blisters."). It predates this
  round.
- **An empty-store turn now files a capture proposal**, as every
  abstaining turn does. Visible in the review queue, and intended: a
  question memory cannot answer is governed work.
