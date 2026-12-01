# M1 — the vector-arm gate record (the fourth arm, fused+vec)

**Date:** 2026-11-30 · **Status:** the round's decision of record, per the
preregistration (`plans/cowork-ip/measurement-rollout-impl/
09_EXECUTION_PROMPT_M1_GATE_2026-11-30.md`, restating note 03 §3 M1).
Every number below is quoted from a command's output, never hand-typed.

## §1 What ran

- **Preflight** (2026-11-30, session start): tree clean at `78f900ec`
  (≥ `9764f477` as the prompt requires), `BRAIN_GDL_PROVIDER_*` unset
  (the L-1 witness for every measured run), both embedder models on
  disk (`minishlab/potion-retrieval-32M` in the HF cache,
  `gpahal/bge-m3-onnx-int8` in `.fastembed_cache/`).
- **The measured corpus** is a clean worktree pinned at `78f900ec`
  (`/tmp/m1-gate/head-tree` — the working tree carried the round's own
  edits, so the corpus had to be the committed tree): 886 files ·
  21,096 symbols · 720,368 occurrences · 74,401 chunks, indexed fresh
  by both binaries below. The C0 tree (`1919ca34`: 827 files · 20,209 ·
  693,878 · 71,604) was indexed separately for §2's literal check.
- **Binaries:** the RP6-era reference (`72726a4a` — the same reference
  binary graph S5 used for its byte-identity verification, built in a
  throwaway worktree) and this round's M1 binary (HEAD + the round's
  build). The frozen 46 (`FROZEN_SHA256 250c7b83…`) is hash-pinned in
  the crate and loads embedded in both.

## §2 The first gate: the frozen arms did not move — verified in both senses

**(a) The letter.** The C0 triple reproduces BYTE-IDENTICAL on its own
corpus. The RP6-era binary ingesting the C0 tree at `1919ca34` prints
C0-close's own numbers — counts `827 / 20,209 / 693,878 / 71,604` and
the table (excerpt):

```
  file-bm25      all                   46    0.380    0.652    0.728   0.674
  chunk+symbol   all                   46    0.098    0.196    0.424   0.196
  fused          all                   46    0.326    0.652    0.696   0.674
```

— matching the C0-close audit record digit for digit (fused all
0.326/0.652/0.696; chunk+symbol all 0.098/0.196/0.424). The arms' code
is bit-stable across the entire C0 → RP6 → M1 span.

**(b) The substance.** On the pinned `78f900ec` corpus, the RP6-era
reference binary and the M1 binary produce **byte-identical frozen
lexical tables** (`diff` empty — the dense arm landed in graph S5
`a5d600af`, and si1 `8c309520`, si2 `041dd73d`, and this round's build
did not disturb it):

```
  arm            kind             entries      r@1      r@5     r@10   hit@5
  file-bm25      all                   46    0.380    0.652    0.728   0.674
  file-bm25      with_identifier       10    0.650    0.800    0.900   0.800
  file-bm25      without               36    0.306    0.611    0.681   0.639
  chunk+symbol   all                   46    0.098    0.174    0.380   0.174
  chunk+symbol   with_identifier       10    0.350    0.400    0.600   0.400
  chunk+symbol   without               36    0.028    0.111    0.319   0.111
  fused          all                   46    0.239    0.696    0.696   0.717
  fused          with_identifier       10    0.450    0.900    0.900   0.900
  fused          without               36    0.181    0.639    0.639   0.667
```

**The tree moved, the arms did not** — S5's own finding, re-proven one
span further: the C0-recorded absolutes (0.326/0.652/0.696) are the
numbers for the C0 corpus; on the current, larger corpus the fused arm
reads 0.239/0.696/0.696, and §(b) proves that movement is the corpus,
never the code. The hard stop ("any frozen-arm byte drift") is cleared.

## §3 The build

- The fourth arm `fused+vec` (`brain-code-core/src/recall.rs`):
  dense KNN over `code_chunk_vec` (graph S5's `arm_dense`, untouched)
  RRF-fused with the two lexical arms through the new `fuse_file_lists`
  — `arm_fused`'s exact construction lifted beside it, pinned
  byte-equal to the original (paths order AND bit-exact scores at
  depths 1/3/10). The frozen arms' functions are untouched;
  `run_baseline` never calls anything new.
- The query embedder arrives through the existing `Encoder` port —
  the crate never loads a model. `run_vec_gate` refuses a profile or
  dim mismatch with the index, named (`embed_profile_mismatch` /
  `embed_dim_mismatch`, P-5), and refuses an empty or wrong-width
  query vector as the port contract's unmediated failure.
- Arm exposure order per A-7 (`EXPOSURE_ORDER`): candidate-list depth
  first (`--depth`, absent = the baseline's own `FILE_DEPTH`), arm
  weight NOT exposed this round (weight 1 — si2's record already named
  it the second ask), `RRF_K` last (the kernel's constant, untouched).
- Pins born red (the sign module's E0432), green: 5 sign-math pins
  (exact binomial cells hand-derived and cross-checked against the
  scaffold rule's own arithmetic), 6 vec-gate pins (empty-vec → the
  fourth arm equals the frozen fused arm; no hallucinated fusion — the
  dense leg IS the KNN fold and the fusion contains no file no arm
  brought; frozen arms byte-identical with and without vec rows; the
  lifted fusion equals `arm_fused`; the P-5 refusals; the report
  shape), and the CLI pin `the_retrieval_gate_flags_parse_through_
  the_real_path`.
- **THE FINDING the pin caught:** si2's `--depth` (documented on
  `brain scaffold-bench`, the CLI half of si2's landed seam) was never
  in `VALUE_FLAGS` — the flag died at the parser with "unknown flag"
  before any handler could see it (si2's core seam was pinned; its CLI
  flag was never end-to-end parseable). The vocabulary row this round
  adds for its own `--depth` repairs si2's too — the same class si2
  itself pinned closed for `--safety-violations` at `041dd73d`.

## §4 The gate table (512-d potion, the local profile — measured)

`brain code-index recall /tmp/m1-gate/head-tree --index …512.db --vec
--misses` (verbatim):

```
  -- the M1 vec gate: arm 'fused+vec' · depth 10 · encoder 'local' · primary file_level_recall_at_5_fused_vec --
  fused+vec      all                   46    0.359    0.696    0.739   0.717
  fused+vec      with_identifier       10    0.750    0.900    0.900   0.900
  fused+vec      without               36    0.250    0.639    0.694   0.667
  per-query wall: p50 127.1 ms · p95 141.7 ms · mean 135.3 ms · max 557.1 ms (n=46, embed p50 0.0 / p95 0.0 ms)
  sign (A-6, paired in entries, fused → fused+vec): primary +2/-2/=42 ties · verdict Inconclusive
  guards: recall_at_1_with_identifier +3/-0 · recall_at_1_without +5/-2 · recall_at_5_with_identifier +0/-0 · recall_at_5_without +2/-2
```

Recall@1/5/10 × 3 strata, both arms side by side (the frozen rows from
the same run; §2b):

| arm | kind | r@1 | r@5 | r@10 |
|---|---|---|---|---|
| fused (frozen) | all | 0.239 | 0.696 | 0.696 |
| **fused+vec** | all | 0.359 | **0.696** | 0.739 |
| fused (frozen) | with_id | 0.450 | 0.900 | 0.900 |
| **fused+vec** | with_id | 0.750 | 0.900 | 0.900 |
| fused (frozen) | without | 0.181 | 0.639 | 0.639 |
| **fused+vec** | without | 0.250 | 0.639 | 0.694 |

The misses list (`--misses`, the fourth arm below full recall@5):
q004, q012, q014, q015, q024, q026, q028, q029, q030, q031, q032,
q033, q035, q040 (id), q045 — verbatim from the run:

```
    q004  fused 0.50 · fused+vec 0.50 (fused+vec@10 0.50)
    q012  fused 1.00 · fused+vec 0.00 (fused+vec@10 1.00)
    q014  fused 0.50 · fused+vec 0.50 (fused+vec@10 0.50)
    q015  fused 1.00 · fused+vec 0.00 (fused+vec@10 1.00)
    q024  fused 0.00 · fused+vec 0.00 (fused+vec@10 0.00)
    q026  fused 0.00 · fused+vec 0.00 (fused+vec@10 0.00)
    q028  fused 0.00 · fused+vec 0.00 (fused+vec@10 0.00)
    q029  fused 0.00 · fused+vec 0.00 (fused+vec@10 0.00)
    q030  fused 0.00 · fused+vec 0.00 (fused+vec@10 0.00)
    q031  fused 0.00 · fused+vec 0.00 (fused+vec@10 0.00)
    q032  fused 0.00 · fused+vec 0.00 (fused+vec@10 0.00)
    q033  fused 0.00 · fused+vec 0.00 (fused+vec@10 0.00)
    q035  fused 0.00 · fused+vec 0.00 (fused+vec@10 0.00)
    q040 (id)  fused 0.00 · fused+vec 0.00 (fused+vec@10 0.00)
    q045  fused 0.00 · fused+vec 0.00 (fused+vec@10 0.00)
```

## §5 The 1024-d arm: blocked on the operator's ruling — NOT on the model

The model is fetched and functional: `gpahal/bge-m3-onnx-int8` served
from the local `.fastembed_cache` (no download progress, no network —
the tiny probe ingested at `embed_dim=1024, embed_profile='enterprise'`
in 2.2 s wall). The blocker is INGEST COST on the pinned corpus, and
the operator ruled it infeasible mid-round (the prompt's own escape:
"the verdict WAITS for both profiles unless the operator says
otherwise"). Measured before the kill:

- the ingest of the same 74,401 chunks ran **2 h 00 m 20 s wall /
  31,902 s CPU (531.7 CPU-minutes, 441% CPU)** and had completed ZERO
  vec-row writes (the WAL held only the lexical phase, 135 MB);
- ≥ 429 ms CPU per chunk and incomplete — the full pass projects well
  past 3 hours on an idle M-series machine, for a profile the gate
  would still have to re-run per future rebuild;
- the process was killed by the ruling; the partial store
  (`/tmp/m1-gate/index-m1-1024.db`) is never measured from.

**ERRATA (2026-12-01, caught while answering the operator's
"is potion still good enough" question):** the first bullet's last
clause — "re-run per future rebuild" — OVERSTATES the recurring cost.
Ingest is incremental by content hash (a same-commit re-ingest writes
zero data rows), so the 1024-d embedding pass is a ONE-TIME cost per
tree state (projected 3+ hours idle), after which only moved files
re-embed. The ruling's basis stands — a 2-hour INCOMPLETE pass
mid-round, on a machine the round's own gates needed — and the
round's verdict is untouched; what the correction changes is the
REVIVAL calculus: the untested hypothesis (does a stronger embedder
close the conceptual cluster where potion scores zero?) is answerable
by one overnight ingest, then a plain re-run of this same
preregistered gate on the 1024-d store.

`blocked_on_operator_ruling` — the kill criterion as written ("< 0.70
on BOTH profiles") therefore cannot fire, and the conclusion is
recorded on ONE profile by the operator's own act.

**ADDENDUM (2026-12-01 21:52, the operator's own second attempt):**
the operator re-ran the same ingest themselves from their terminal —
same pinned corpus (`78f900ec` worktree, 74,401 chunks), same fresh
store, the round's neural binary. Killed by the operator's decision
after **9 h 47 m wall / 1,673.0 CPU-minutes** (the last live sample;
~4.4 cores sustained, state `R+` throughout, memory stable ~5–8 GB
RSS against a 16 GB machine whose swap climbed to 18.3/19.0 GB — the
run spent the day thrashing). STILL ZERO vec-row writes: the WAL held
only the lexical phase's 135 MB from the first minute to the kill.
The arm is now measured infeasible on this host TWICE, on independent
runs with no completion and no observable chunk-level progress
surface (the process is silent by design; the WAL does not move until
the embedding pass ends). The per-chunk cost is heavy-tailed — a
linear projection from the 512-d static model's profile does not
bound it; the honest statement is: unbounded on this machine, twice
measured. The partial store and corpus worktree were deleted with the
kill; nothing was measured from them. The 512-d gate (§4/§6) stands
untouched, and the revival path in the errata above now reads: a
feasible 1024-d ingest on bigger hardware or with a smaller
enterprise model — never this host again.

## §6 The verdict: the gate MISSES on the measured profile

The preregistered bar — file recall@5 ≥ 0.70 on the frozen 46 — reads
**0.696 on the 512-d profile: short by 0.004**. The without-identifier
stratum: 0.639 (target ≥ 0.70), unmoved by the dense leg at @5. The
paired sign test: +2 improved / −2 worsened / 42 ties → **changed
entries 4, below A-6's ten-entry floor → Inconclusive** (the dense leg
did not significantly move recall@5 in either direction). Guards: no
regression on any of the four (recall@1/@5, both strata). Latency exit:
per-query p95 141.7 ms ≤ 200 ms on the local profile — **the only gate
the round passes**.

The dense arm's disposition, per the preregistration's own framing
("the dense arm is optional infrastructure, not a dependency"):

1. It STAYS as landed — STANDALONE behind its opt-in surface exactly
   as graph S5 shipped it; the frozen arms and every C0/S5 law are
   untouched (§2's both-binary proof, re-run with the round's final
   binary).
2. NO consumer wires to it: the line continues lexical+graph only —
   M3 inherits its landed edges per 09b §8 (which already amended M3
   to a standing start), and no M2 surface exposes the dense leg.
3. The 1024-d question stays OPEN as a named item, not a kill: the
   only measured evidence says the dense leg moves r@1 (+0.120) and
   r@10 (+0.043) but not the gated r@5, and potion's weak retrieval
   axis (note 02 §5) was the hypothesis the enterprise profile was to
   test — the test waits for a feasible 1024-d ingest (batched/
   overnight, or a smaller enterprise model), not for a new decision.

## §7 The miss analysis (committed per the prompt, though the kill did not fire)

- **The fusion harms two entries outright** (q012 `src/migration.rs`,
  q015 `shell/src/lib/shell/local-day.ts`): the lexical fused arm
  recalls both at 1.00@5; the dense leg's contribution pushes the gold
  file OUT of the top-5 (both still found at @10). This is rank
  dilution, not a coverage gap — an arm-weight experiment (A-7's
  second ask) is the named counterfactual, un-run this round by the
  preregistration's own exposure order.
- **The conceptual core is a shell-TypeScript cluster**: nine of the
  fifteen misses (q024, q026, q028–q033) name `shell/src/lib/**` files
  through purely conceptual questions ("What does the composer badge
  communicate about posture rather than identity?") — zero lexical
  signal AND zero dense signal from the 32M static model. This is
  exactly potion's weak retrieval axis, and exactly the hypothesis the
  blocked 1024-d profile was to test.
- **What the dense leg DID buy**: r@1 on the with-identifier stratum
  0.450 → 0.750 (+3/-0), r@1 all 0.239 → 0.359, r@10 all 0.696 →
  0.739 — real, at p95 141.7 ms, at zero lexical cost (additive-only,
  pinned). It buys re-ranking depth, not top-5 recall — on this
  corpus, this embedder, this depth (A-7's one exposed knob, run at
  the baseline's own depth per the preregistration).

## §8 The L-1 witness

Every measured run above executed with `BRAIN_GDL_PROVIDER_*` unset,
loopback-free (the CLI recall path makes no network call; the embedder
port loads from local disk caches only). No external call was observed
or required.
