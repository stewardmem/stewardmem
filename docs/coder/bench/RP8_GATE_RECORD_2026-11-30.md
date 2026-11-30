# RP8 — the gate record, and the switchover decision (Option C)

**Date:** 2026-11-30 · **Status:** the close's decision of record, per
the preregistration's §6 rule and the master prompt 09 §S #7's
pre-signed arms. Nothing here was decided after an outcome the
preregistration did not already name.

## §1 What ran

- The preregistration (`RP8_PREREGISTRATION_2026-11-30.md`) was written
  BEFORE any run; its §2 measured both unavailable arms before the
  corpus existed.
- The seed validation run (`RP8_SEED_RUN_2026-11-30.log`): the
  scripted arm over the 3-task seed corpus through the executor seam —
  resolve@1 = 3/3 (byte equality against the pinned references),
  compile@1/test@1 inherited-from-pin and recorded as such,
  **uncited_claims = 0, gate_bypasses = 0**, both unavailable arms
  recorded in the record itself. The machinery — the runner, the
  corpus format, the metrics' mechanics, the counters — is proven.
- The runner caught two real defects on its way in (the pins could
  not): the coder rows' flags were never declared in the CLI parser's
  closed vocabulary (`--objective/--workdir/--max-turns/--mode/
  --write/--exec/--live/--corpus/--arm` — `brain coder run` and
  `brain coder print` would have refused their own arguments), and the
  CLI pools never registered the vec0 auto-extension (the migration
  refused on `no such module: vec0`). Both fixed in this stage's
  commit.

## §2 The verdict: the gate MISSES — structurally, preregistered

The primary gate (`compile@1/test@1/resolve@1` at or above the bar on
the 20 tasks) measures the LIVE arm. The preregistration's §2 recorded,
before any run, that the live arm is structurally unavailable in this
environment:

1. no local engine runs (the ollama daemon is off; mlx/lmstudio absent),
2. `provider_http`'s SSRF screen refuses loopback/private addresses by
   production law — reaching a loopback engine needs a screen
   relaxation that is a security decision OUTSIDE this stage's
   signature,
3. `BRAIN_GDL_PROVIDER_*` stays unset for the whole close run (the
   L-1 witness — the master prompt's own law), and
4. the T1 baseline arm needs `gjc`, which is absent (RP7's parity
   record).

A gate that cannot run its measuring arm MISSES — it does not pass by
default (the preregistration's §1 said so first).

## §3 Decision C executes (pre-signed; no mid-run question was asked)

Per §S #7's miss arm and the preregistration's §6:

1. **T1 stays the governed carrier.** The dispatch default is
   UNCHANGED; native remains available behind the seam (`brain coder
   run/print`) as the governed second body, demoted from
   switchover-candidate to *candidate under re-planning*.
2. **The gap analysis** (what re-planning must close before the bench
   can ever measure):
   - a loopback-capable local-engine transport (either a preregistered
     screen allowance for explicitly local provider profiles, or the
     engine on an address the screen admits — a named act, with its own
     security review);
   - an engine actually running with a pulled model (qwen2.5 7b/3b are
     already on disk; the daemon is not);
   - `gjc` present for the T1 paired arm — or a preregistered decision
     to measure the native loop absolutely (the bar is already
     absolute) and drop the paired test to a secondary metric;
   - the 20-task corpus derived by §3's deterministic procedure (the
     seed corpus and the procedure ship in this commit).
3. **The RP chain STOPS for re-planning.** RP0–RP7 stand as landed
   (the seam, the loop, the write path, the headless contract — all
   pinned and in the tree); what stops is the CARRIER SWITCHOVER, not
   the code. SI1–SI4 proceed (they do not depend on RP7's write
   tools); SI5 and SI6 (which bench against the coding tasks) are
   re-planning-pending per Option C's own text.
4. **The falsification condition was met, honestly**: 09a §6 said the
   recommendation "does not survive a gate miss". It missed. Option C
   is the operator's own pre-signed answer to exactly this world.
