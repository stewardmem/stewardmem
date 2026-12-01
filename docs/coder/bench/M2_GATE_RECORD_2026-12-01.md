# M2 — the first consumer's gate record (the Triage provider, option (b))

**Date:** 2026-12-01 · **Status:** the round's decision of record, per the
preregistration (`plans/cowork-ip/measurement-rollout-impl/
10_EXECUTION_PROMPT_M2_CONSUMER_AND_RELEASE_1.29.51_2026-12-01.md`, restating
note 03 §3 M2). Every number below is quoted from a command's output, never
hand-typed.

## §1 What ran

- **Preflight** (2026-12-01, session start): tree clean at `a7694a22`,
  `BRAIN_GDL_PROVIDER_*` unset (the L-1 witness for every measured run),
  the served kernel answering on `127.0.0.1:8765` (v1.29.50).
- **The measured corpus** is a clean worktree pinned at `a7694a22`
  (`/tmp/m2-gate/ref-tree` — the working tree carried the round's own
  edits, so the corpus had to be the committed tree; the same rule M1
  ran under). Indexed FRESH by the reference binary (see §2):
  888 files · 21,136 symbols · 722,135 occurrences · 74,581 chunks
  (`brain code-index status` verbatim), 512-d `local` profile,
  `index_version 2`, and **fresh** — HEAD equals the indexed commit, so
  every through-consumer query below runs with `stale: false` by
  construction (the CLI prints it; §3's table carries it).
- **Binaries:** the pre-round reference (`a7694a22`, built in the corpus
  worktree itself) and this round's M2 binary (HEAD + the round's build).
  The frozen 46 (`FROZEN_SHA256 250c7b83…`) loads embedded in both.
- **The one-line law this round retires** — "NOTHING consumes this index
  yet (C0)" — is swept in the same round (the §5 list): the CLI prints,
  the crate's lib header and manifest description, both workspace
  manifests' comments, and both doc pages now say what is true: the M2
  consumer (the GDL Triage provider, `BRAIN_CODE_INDEX_ROOT`) reads the
  index; the harness is the baseline. `docs_truth` 20/20 after the
  census re-derivation.

## §2 The frozen arms did not move — the hard stop, cleared

The reference binary and the M2 binary ran the SAME harness on the SAME
store; `diff` of the two full outputs is ONE line — the honesty print
this round rewords (the §5 sweep) — and every frozen table byte-equal:

```
46c46
<   NOTHING consumes this index yet (C0) — the baseline, not a claim
---
>   the recall harness is the baseline — the M2 consumer (--consumer) measures the Triage provider's path beside it
```

The reference binary's harness table on the `a7694a22` corpus (verbatim —
the arms' absolutes moved with the corpus, exactly as M1 §2 proved they
must; r@5/r@10 read identical to M1's `78f900ec` table, r@1 moved
0.239 → 0.261 because the corpus itself moved):

```
  arm            kind             entries      r@1      r@5     r@10   hit@5
  file-bm25      all                   46    0.380    0.652    0.728   0.674
  file-bm25      with_identifier       10    0.650    0.800    0.900   0.800
  file-bm25      without               36    0.306    0.611    0.681   0.639
  chunk+symbol   all                   46    0.098    0.174    0.424   0.174
  chunk+symbol   with_identifier       10    0.350    0.400    0.700   0.400
  chunk+symbol   without               36    0.028    0.111    0.347   0.111
  fused          all                   46    0.261    0.696    0.696   0.717
  fused          with_identifier       10    0.450    0.900    0.900   0.900
  fused          without               36    0.208    0.639    0.639   0.667
```

## §3 The gate table — harness vs consumer, same store (verbatim)

`brain code-index recall /tmp/m2-gate/ref-tree --index
/tmp/m2-gate/index-512.db --consumer` (the round binary):

```
  -- the M2 consumer gate: arm 'consumer-fused' · through the provider entry (the Triage path) · depth 10 --
  consumer-fused all                   46    0.261    0.696    0.696   0.717
  consumer-fused with_identifier       10    0.450    0.900    0.900   0.900
  consumer-fused without               36    0.208    0.639    0.639   0.667
  Δ vs harness fused (recall@5): all +0.000 · with_identifier +0.000 · without +0.000 (gate: |Δ| ≤ 1/46 ≈ 0.022)
  bundle tokens: p50 1236 · p95 8274 (the packed estimate, chars/4 — no token-reduction claim)
  per-query wall: p50 77.1 ms · p95 101.8 ms · mean 77.5 ms · max 116.0 ms (n=46)
  span refusals: 0 · stale: false
```

**The verdict: the gate PASSES.** The consumer path does not lose the
harness's retrieval — Δ = +0.000 on all three strata, inside the
preregistered one-entry-mean step (|Δ| ≤ 1/46 ≈ 0.022), by construction
and now by measurement: the provider's retrieval entry IS the frozen
`fused` arm (the same `compile_query` → `arm_fused` call, the same
`score_against`), wrapped by the span-citation gate, the freshness read,
the best-chunk picker, and the wiring reads. The first end-to-end number
of this line:

| arm (through the consumer entry) | kind | r@1 | r@5 | r@10 |
|---|---|---|---|---|
| consumer-fused | all | 0.261 | **0.696** | 0.696 |
| consumer-fused | with_identifier | 0.450 | 0.900 | 0.900 |
| consumer-fused | without | 0.208 | 0.639 | 0.639 |

- **Bundle tokens** p50 1236 / p95 8274 (the packed estimate, chars/4)
  — RECORDED, with NO token-reduction claim (F-7: scoped claims only,
  and only against the M5 baseline).
- **Per-query wall** p50 77.1 ms / p95 101.8 ms — recorded beside the
  harness reference (M1 §4: p95 141.7 ms on the local profile) and well
  under the 200 ms kill-criterion ceiling (note 03 §7): the consumer's
  added span verification, freshness read, and wiring reads do not
  price the path out.
- **Span refusals 0** on the honest store — the citation gate never had
  to refuse here, and the pin proves it refuses when the hash cannot
  verify (§4).
- **The misses list through the consumer** (below full recall@5):
  q004, q014, q024, q025, q026, q028, q029, q030, q031, q032, q033,
  q034, q035, q040 (id), q045 — 15 entries, the same set the frozen
  `fused` arm misses at @5 (M1's analysis carries unchanged: the
  shell-TypeScript conceptual cluster plus the two fusion-dilution
  entries; the consumer changes none of it, because it does not
  re-rank).

## §4 The pins (born red, then green)

The contract pins were written against stub bodies first and watched
failing (7 red: `Refusal("stub")` on every consumer entry point), then
implemented and green. The full battery, `cargo test -p brain-code-core`
77/77 + the GDL battery green:

1. **The citation gate holds** (`a_span_hash_that_cannot_be_verified_
   is_refused_uncited`): every chunk of a file corrupted → the hit is
   refused the bundle, `refused_uncited` names `uncited` + the path,
   and the refused path never ships. The GDL-side twin
   (`a_held_code_cite_is_admitted_and_an_invented_one_refuses`): a held
   `code:{hash}` cite passes the triage gate's L9 membership; an
   invented hash refuses.
2. **The freshness law fires** (`a_tree_ahead_of_the_index_marks_every_
   hit_stale`): HEAD moved past the indexed commit → `stale: true` on
   the bundle and EVERY hit; fresh tree → none. Decided by the commit
   alone (the status lane's own rule), never mtime.
3. **Byte-identical with no index** (`zero_code_hits_render_zero_bytes`
   + `the_provider_fails_open_without_the_root_env`): the provider's
   rendering appends ZERO bytes when it returns zero hits, the static
   pre-M2 text never moved, and without `BRAIN_CODE_INDEX_ROOT` the
   retrieval contributes nothing — the full Triage output (body and
   shape) is the pre-M2 bytes. §2's two-binary diff is the store-level
   twin of the same law.
4. **The dense arm is never consulted**
   (`the_consumer_path_never_consults_the_parked_dense_arm`): the
   module's source contains no call-shaped reference to the parked
   surface and the embedder port never appears as a type — the
   signature is the compile-time half of the proof. The CLI refuses
   `--consumer` + `--vec` together, by name (drilled live:
   "the consumer path is lexical + graph only (the M2 disposition)").
5. **Fence + sanitize** (`a_hostile_chunk_renders_inert_inside_the_
   fence`): a code comment carrying a forged fence close + a
   trusted-voice instruction + an exfil ref + a zero-width char renders
   as fenced data — exactly one BEGIN and one close (ours), the
   smuggled text inside the close, the ref dead, the invisible char
   stripped, the cite unharmed. Order: `sanitize_read` → `wrap_fenced`.
6. **Recall per stratum through the consumer**: §3's table — the frozen
   46 riding the provider's exact entry, scored by the harness's own
   `score_against`, split all / with_identifier / without, the misses
   list first-class.

Beside them: `the_bundle_rides_the_fused_arm_exactly` (unit-scale: the
hit paths ARE the fused arm's top-k paths, in order),
`the_stamp_keeps_only_held_cites_from_both_vocabularies` (the durable
`confirmed_matches` stamp filters both vocabularies through held
membership), `code_cites_join_the_locator_universe_only_when_present`
(the rule_out_basis universe grows by the provider's own strings, and
only when it returned hits), and the accept-with-only-code-hits L9 rule
(the joined set is the server retrieval; both-empty still refuses).

## §5 The build, in one paragraph

`brain-code-core` gains the `consumer` module: `consumer_query` (the
pure retrieval entry — freshness read, `compile_query`, the frozen
`arm_fused`, best-chunk-per-file from one ranked chunk-fts walk, the
span verification re-hashing the stored text, span lines from the
symbol row or located in the file text, `callers_of`/`callees_of` at
the wiring bound) and `run_consumer_gate` (the frozen 46 through the
same entry, `score_against` scoring, per-query wall, bundle-token
percentiles, the misses list). The recall module's `percentile_us`
becomes `pub(crate)` — a visibility move, zero behavior change (§2's
byte-identity proof covers the frozen arms end to end). The kernel
gains `src/workflow/gdl_code_provider.rs` (the env-keyed, fail-open
retrieval + the rendering: cite lines, sanitized + fenced previews,
truncation named, STALE labels) and four gdl.rs seams: the carrier
field `triage_code_hits` (serde-defaulted — a pre-M2 case parses with
it empty), the driver's second `spawn_blocking`, the gate/stamp
membership extending to `code:{hash}` cites the server returned, and
the candidates section appending the code block only when hits exist.
No route, no openapi change, no `x-api-version` movement — option (b)
honored; the [wire law] stays armed for option (a) as a later named
round. New configuration: `BRAIN_CODE_INDEX_ROOT` (unset by default —
the additive-optional posture is also the L-1 posture: nothing depends
on it being set).

## §6 The L-1 witness

Every measured run above executed with `BRAIN_GDL_PROVIDER_*` unset.
The consumer path makes no network call: the provider reads the local
SQLite index and the repo's `.git` files, and loads no model (lexical +
graph only — §4's pin). The Triage provider itself was exercised
through its pins (env unset → empty contribution; index absent → empty
contribution), never against the served store.

## §7 What M2 does NOT claim

- No token-reduction claim (F-7) — the bundle tokens are recorded
  measurements against a future M5 baseline, nothing else.
- No recall-improvement claim — the consumer does not re-rank; Δ = 0
  is the design working, not a gain.
- The dense arms remain parked exactly as M1 left them (STANDALONE,
  opt-in, no consumer).
- `code_citation` persistence stays M4's round (M2 produces citable
  entries through the existing gate's contract only).
