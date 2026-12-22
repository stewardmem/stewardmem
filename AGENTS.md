# brain-server — agent instructions

**Release:** v1.29.56 (2026-12-16) · notes in `CHANGELOG.md` §[1.29.56].
Round history is `docs/AGENTS_HISTORY.md` (append-only, load on demand).
New rounds are appended there — not here.

**Start every session with `scripts/repo-brief.sh`** — versions, HEAD, dirty
paths, guard inventory, stale-marker probe. Under a second.

## Environment truths (not discoverable from the tree)

- macOS dev machine. The kernel is a launchd service on `127.0.0.1:8765`
  (`com.brain.server`, KeepAlive, RunAtLoad).
- On this deployment the **served store is `~/.openclaw/workspace/brain.db`** —
  the same store the workspace uses. Not a copy.
- Newly copied macOS executables carry `com.apple.provenance`; Gatekeeper
  SIGKILLs them on first exec (exit 137). `scripts/install-service.sh` strips
  it; manual `cp` does not.
- Private-repo Actions are disabled (billing). **The `v*` tag is the CI
  trigger**; main is never pushed public. Nothing publishes unless the public
  matrix is green for the tagged SHA.
- Customer-domain assets and StewardMem engine IP live in private repos.
  Never commit them here — this repo is public.

## Non-standard practices (the code cannot show these)

- Handlers are adapters; SQL lives in service cores. Enforced by
  `no_sql_in_handlers_enforced` — any statement under `src/handlers/**` fails CI.
- `main.rs` is wiring only (≤300 lines, no `cfg(test)`); routes live only under
  `src/server/router/**`.
- Every write audits inside its own transaction. Error paths deny loudly;
  `let _ =` on a write is forbidden.
- Every emitted text field passes `sanitize_read`; untrusted content is
  screened at write time; LLM-facing payloads are fenced.
- A wire change ships `openapi.yaml` + route-coverage + authz rows in the same
  commit. `x-api-version` moves only when the wire shape moves.
- Never hand-type a test count. `scripts/badges.sh --verify-count` derives it
  and refuses on drift.
- A `Cargo.lock` movement on ort / fastembed / model2vec-rs / rusqlite runs
  `scripts/ranker-canary.sh` before the tag; the boot probe's embedding-space
  error means the store and the binary disagree — run `POST /reindex` as Admin.

## Before any push

The local suite does not cover CI. Run the gate suite — commands, the CI
dry-run, and the release ritual are in `.agents/skills/release/SKILL.md`.

## Open commitments

- **loops-harden-release (2026-12-07)**: every agent loop hardened and
  released as v1.29.52 (tag local, not pushed). Left for the operator,
  with reasons in `CHANGELOG.md` §[1.29.52] and the round record: the
  case recheck shows every hypothesis as confirmed (no status field);
  an untouched expired change set is never swept (expiry is lazy); the
  approve holds its write lock across git; `coder print --write` in
  text mode writes no per-effect rows; the seam's read has no size cap;
  the AFM bridge's reader has no line cap and its stdin write blocks a
  worker; gjc's bench has no Ctrl-C handler and its audit rows are
  thin; a case ticket carrying a credential key (`password:`) is
  refused by the secret tripwire, as all loop input is. Not verified here: the real AFM bridge and a real gjc run
  under the new sandbox profile.
- **v1.29.49** — the claim gate should also scan the newest changelog section.
- **chat-truth-contract (2026-12-06)**: the coding path is wired end
  to end (route, run, approval before the first write, the shell
  block), pinned against a stub engine.
  Closed since: one live run against a real engine (evidence §4c),
  `tool_call` arguments (v1.29.52), a Settings entry for projects
  (Advanced, Projects StewardMem may change, 2026-12-22).
  Open: the product does not launch the coding engine; the classifier
  is unmeasured; T3 reopens only
  if the chat default moves to an MLX tier; the span matcher's six-word
  floor.
- **SI0 CLOSED (2026-11-29); SI1+SI2 LANDED (2026-11-30); SI3–SI6
  RE-PLANNING-PENDING** — si1: the bench runner computes (`brain
  scaffold-bench`), the route records (`POST /workflow/scaffolds/
  bench-runs`, the digest recomputed, the authz ledger 221→222 named),
  the split loader's law (in-tree held-out refused
  `split_not_held_out`). si2: A-7's seam (`run_with_depth` beside the
  untouched frozen baseline; `--depth` plumbed). THE CHAIN STOPS: no
  operator held-out set exists (A-2: ≥ 200 hand-authored entries
  outside any work tree) — every sign still refuses
  `held_out_not_measured`, and SI3–SI6 wait per stage plans §1's own
  law. THE RE-PLANNING DEPENDENCY IS THE OPERATOR'S SET. The SI0 D2
  finding stands (the boot-path `refuse_newer_schema` candidate round).
- **c0-close S4–S7 — CLOSED (2026-11-30)** — sha2 0.11.2, model2vec-rs
  0.5.1 (the aqueduct golden byte-identical), jsonwebtoken 12 + rsa
  0.10 stable, curve25519-dalek 5.1.0; `cargo audit` silent
  (RUSTSEC-2026-0620 cleared); three dead SDK manifests out; the
  machete-ignore scan armed; lipstyk 0.3.0 measured as
  unscopeable-per-path (disable stays). The original `/tmp/c0close/` S0
  baselines are superseded by fresh baselines derived at `72726a4a`
  (`/tmp/c0close-72726a4a/`; ephemeral — re-derive per future bump
  round).
- **RP CHAIN — OPTION C EXECUTED (2026-11-30)** — RP0–RP8 landed
  (the seam, the loop, the write path, the headless contract, the
  preregistered bench); the gate MISSED structurally (no local engine
  the screened provider can reach; gjc absent; BRAIN_GDL unset is the
  L-1 witness) → T1 stays the governed carrier, native stays the
  governed second body, the RP chain stops for re-planning. The gap
  analysis: `docs/coder/bench/RP8_GATE_RECORD_2026-11-30.md`.
- **GRAPH S3–S5 LANDED (2026-11-30)** — the validity window on Triage
  (Option A), the collision report produced and read (one topic's
  evidence spread — the split stays parked), the code index's
  cross-file edges (INDEX_VERSION 2; 2,096 call + 1,052 import edges;
  the dense arm STANDALONE — the frozen arms untouched). S6 parked (S0's
  gate never met).
- **UI2** — the sessions e2e drill proof rides the next bridge-available session.
- **R152** — the next stage run exercises the cryptex guard and the arm64 build
  natively; the site copy syncs to the front door's voice.
- **R149/R150** — the operator's first real workspace import is ASKED and OWED.
- **R148/R145/R144** — Windows presence, the x86_64 Tools variant, the arm64-VM
  clean-machine witness, and the release lane's Tools-step e2e.

## History

Per-release detail: `CHANGELOG.md` §[version]. Per-round detail:
`docs/AGENTS_HISTORY.md` (load on demand). Nothing older than the open
commitments above is kept here.
>
> **THE 18-KV TAG-ERA RE-POINT (2026-12-16):** the watch caught the cut —
> `3.33.0` = `ca661dc6885f8603e911746838b60d312439a368` is the newest tag
> (#648 closed 27/27; the maintainer cut it the week he committed to on
> #797). The adoption's return-to-tags law executed: `Package.swift:81`
> `from: "3.33.0"`, the stamps name the release; the snapshot→tag delta is
> **17 commits, fast-forward only** (nothing measured on was revised away);
> the resolved diff disclosed (sibling 0.33.0 unchanged, swift-jinja
> 3.0.0→3.3.0, the floor holds, transformers unchanged). The tag-era S0
> landed BEFORE any matrix run (`docs/REKRA_PLAN_PREREGISTRATION_2026-12-16.md`:
> weights pin three-way fetch agreement — zero drift in a month; the
> arithmetic's third derivation agreeing; THE DECEMBER AMENDMENTS as the
> preregistered conscious moves: the kill-arm re-pointed to the
> 9B-heretic-5bit battery tier, the 8B leaves the rotation but stays in the
> registry AND the measured set, AFM-first already the kernel default, the
> uncensored MLX fallback flip recorded as a battery-gated named act, and
> the measurement law superseded — the tag-era matrix IS the measurement of
> record). The conscious pin move, third iteration (3.32.3 → main-63529075
> → 3.33.0): kv_ratchet_pins 8/8. Gates: swift build ZERO ERRORS (110 s
> fresh resolve), swift test **52/52** in 14 suites (plan 19's thinking-
> budget seam carried through the re-point untouched), census/badges
> untouched (no Rust surface). The GPU acts (B0's battery + the C-6
> re-probe + the MTP ≥40% measurement + the KV matrix per the unchanged
> bump prompt §0→S4) schedule on the operator's go.
