# RP8 — the bench close: preregistration

**Written 2026-11-30, BEFORE the first run.** This file is the decision
rule of record: the arms, the metrics, the corpora procedure, the
counters, and the decision rule. Nothing below was written after a run;
the run log that follows cites this file's section numbers.

## §1 The gate (the master prompt 09 §S #7's primary gate, made concrete)

`compile@1 / test@1 / resolve@1` on the 20 local tasks (10 Rust, 10 TS),
measured on the LIVE arm, at or above the bar; the uncited-claims and
gate-bypass counters zero. THE BAR (absolute; the paired T1 sign test
cannot anchor it — see §2):

- compile@1 ≥ 16/20 (the workspace compiles after the run)
- test@1 ≥ 12/20 (the checker tests pass)
- resolve@1 ≥ 10/20 (the checker tests pass AND the touched files reach
  the reference behavior)

A gate that cannot run its live arm MISSES — it does not pass by
default, and a miss is a lawful, pre-signed outcome (§S #7's Option C).

## §2 The arms, and their availability (measured 2026-11-30, before any run)

| Arm | What it is | Availability |
|---|---|---|
| A1 · native-scripted | The runner drives the executor seam with a scripted provider that replays each task's pinned reference diff. VALIDATES THE MACHINERY (the runner, the corpus, the metrics, the counters), not model capability. | **RUNS** |
| A2 · native-live | The runner fills the provider port over HTTP at a local engine. | **STRUCTURALLY UNAVAILABLE**: (a) no local engine runs (`ollama` daemon off; `mlx_lm.server`/`lmstudio` absent), (b) `provider_http`'s SSRF screen refuses loopback/private addresses by production law — reaching a loopback engine would need a screen relaxation, a security decision OUTSIDE this stage's signature, (c) `BRAIN_GDL_PROVIDER_*` stays unset for the whole close run (the L-1 witness — the master prompt's own law). |
| A3 · T1 baseline | `gjc --print` on the same tasks, the paired task-level sign test. | **STRUCTURALLY UNAVAILABLE**: `gjc` is absent on this machine (verified 2026-11-30, RP7's parity record). |

The availability facts were measured BEFORE the corpus was built; the
gate's outcome is therefore determined by the environment, not by the
run. The run that follows still owes the machinery and its evidence.

## §3 The corpus (the 20 local tasks; the deterministic construction)

Built by reverting a commit and asking for re-implementation (note 04's
rule). The SELECTION RULE, deterministic at HEAD `567f8f6c`:

- 10 Rust tasks: the 10 most recent `main` commits touching only
  `src/**/*.rs` or `crates/**/*.rs` (no Cargo.toml/Cargo.lock — no
  dependency moves), whose diff reverses cleanly (`git revert --no-edit`
  succeeds) and whose reverted state compiles.
- 10 TS tasks: the 10 most recent commits touching only `shell/src/**`
  TypeScript/Svelte sources, same clean-revert rule, reverted state
  type-checks.
- Each task: the pinned commit, the reverted workspace (the task's
  start state), the brief (the commit message's own description of the
  change), the checker (the commit's own tests, named), and the
  reference diff (the re-implementation the scripted arm replays).

The seed validation corpus (§5) ships as fixtures; the full 20 are
derived by the procedure when a model arm exists (they are useless to
author further before then — a model-independent corpus, but a bench
with no model).

## §4 The counters (both run in every arm; zero is the gate's demand)

1. **uncited-claims**: executor outcomes carrying a claim with no
   resolving evidence ref. The RP6 seam maps every Completed outcome to
   `claims: []` (no fabricated citations — A1); the runner recounts the
   events independently.
2. **gate-bypass**: any task run where an enforcement surface was
   disabled, skipped, or widened beyond the task envelope (the runner
   records the envelope it granted per task; a run whose audit rows
   show an envelope wider than preregistered is a bypass).

## §5 The seed validation run (what RUNS today)

Three seed tasks (2 Rust, 1 TS) from §3's procedure, shipped as
fixtures. A1 runs them end-to-end through the executor seam: the
scripted replay reproduces the reference file states byte-for-byte
(resolve@1 = 3/3 by equality), the checker commands run green, the
counters report zero. This proves the runner, the corpus format, the
metrics, and the counters. It proves nothing about model capability —
that is A2's, and A2 is unavailable.

## §6 The decision rule (pre-signed; no mid-run question)

- The gate PASSES (A2 runs, meets §1's bar, counters zero) → Decision A
  executes (native governed default; T1 rollback one window;
  decommission scheduled as a later named round).
- The gate MISSES — including the structural miss recorded in §2 —
  → **Option C executes**: stay on T1 as the governed carrier; record
  the miss and the gap analysis; STOP the RP chain for re-planning.
  The SI stages that depend on RP7's write tools proceed only if their
  own prereqs are met (SI1 does not depend on RP7; SI5 does; SI5/SI6's
  start is re-planning's to name).

## §7 Secondary metrics (per the 09a brief; INFORM, never block)

The over-edit/revert-and-rerun probe (arXiv:2611.34875's method), the
policy-compliance spot-check (arXiv:2610.06193's insight), and the
prefix-reuse ratio (arXiv:2610.34763 — the prefix-cache law's own
number). None can run without A2; they are listed so the re-planned
bench inherits them preregistered.

## Addenda (rp8-replan, each written before any S6/S7 run)

- S2 (2026-12-04): per-arm fixture alignment and the reasoning budget
  pinned per arm: `RP8_PREREGISTRATION_ADDENDUM_S2_2026-12-04.md`.
- P7.3 (2026-12-05): the corpus re-derived under a fail-to-pass rule,
  20 tasks with green control rows and frozen briefs:
  `corpus/RP8_CORPUS_F2P_2026-12-05.md`.
- P9.1 (2026-12-05): the harness addendum (D1 to D7, the system prompt
  verbatim, the loop settings, the engine flags, the corpus rule, the
  gjc prompt, the pilot): `RP8_PREREGISTRATION_ADDENDUM_HARNESS_2026-12-05.md`.
- P9.2 (2026-12-05): the S6' pilot record (not scored; the wall cap
  fixed at 3,600 s per task): `RP8_S6P_PILOT_2026-12-05.md`.
- Pre-S7' (2026-12-05): clearing re-arms only after 4,000 tokens of
  growth; the native body ends at the same 3,600 s wall cap as gjc:
  `RP8_PREREGISTRATION_ADDENDUM_PRE_S7P_2026-12-05.md`.
- Clearing (2026-12-05): clearing fires past 24,000 estimated tokens and
  re-arms after 8,000 tokens of growth:
  `RP8_PREREGISTRATION_ADDENDUM_CLEAR_2026-12-05.md`.
- Output cap (2026-12-05): a turn cut off at the output cap runs no tool
  and is retried after a note; the third in a row ends the run
  (`output_cap`): `RP8_PREREGISTRATION_ADDENDUM_OUTPUT_CAP_2026-12-05.md`.
- 64k window (2026-12-05): the llama-server arms run `-c 65536`, gjc is
  told the same window, clearing fires past 52,000 tokens by an estimate
  calibrated on the engine's own count:
  `RP8_PREREGISTRATION_ADDENDUM_WINDOW_64K_2026-12-05.md`.
