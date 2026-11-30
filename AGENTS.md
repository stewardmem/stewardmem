# brain-server — agent instructions

**Release:** v1.29.50 (2026-11-28) · notes in `CHANGELOG.md` §[1.29.50].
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

## Before any push

The local suite does not cover CI. Run the gate suite — commands, the CI
dry-run, and the release ritual are in `.agents/skills/release/SKILL.md`.

## Open commitments

- **v1.29.49** — the claim gate should also scan the newest changelog section.
- **SI0 CLOSED (2026-11-29)** — the sign core, the four routes, the wire, the
  drill, and the close all landed; the registry ended as built: zero `active`
  rows, every refusal real. The round's D2 finding — the newer-schema guard
  exists only on the merge/rehearse paths, NOT at server boot (the old binary
  silently re-stamps a newer store down) — is recorded in CHANGELOG
  [Unreleased]; wiring `refuse_newer_schema` into the boot path is a candidate
  round. **SI1–SI6** (split loader, live retrieval seam, trace verification)
  are planned and NOT started; none may start without the operator's named
  round.
- **c0-close S4–S7 — CLOSED (2026-11-30)** — sha2 0.11.2, model2vec-rs
  0.5.1 (the aqueduct golden byte-identical), jsonwebtoken 12 + rsa
  0.10 stable, curve25519-dalek 5.1.0; `cargo audit` silent
  (RUSTSEC-2026-0620 cleared); three dead SDK manifests out; the
  machete-ignore scan armed; lipstyk 0.3.0 measured as
  unscopeable-per-path (disable stays). The original `/tmp/c0close/` S0
  baselines are superseded by fresh baselines derived at `72726a4a`
  (`/tmp/c0close-72726a4a/`; ephemeral — re-derive per future bump
  round).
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
