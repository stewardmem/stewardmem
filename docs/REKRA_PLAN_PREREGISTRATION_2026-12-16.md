# REKRA PLAN PREREGISTRATION — 2026-12-16 · the KV ratchet's tier-scoped matrix (the TAG-ERA engine state)

**Status:** committed BEFORE any matrix run — git order IS KR-1. **The tag gate is MET:** the GitHub tags API returns **`3.33.0` (`ca661dc6`) as the NEWEST tag** (live-probed 2026-12-16; #648 "Next Release (3.33.0)" **CLOSED at 27/27** — the full checklist; the maintainer cut it the week he committed to on [#797](https://github.com/ml-explore/mlx-swift-lm/issues/797) comment `6866810751`: "I am aiming for next week to cut 3.33.0"). This doc **supersedes** `docs/REKRA_PLAN_PREREGISTRATION_2026-11-14.md` (the main-adoption engine state) and `docs/REKRA_PLAN_PREREGISTRATION_2026-11-09.md`. The standing posture is RESTORED: the pin is back on tags (`from: "3.33.0"`); the main-snapshot era (2026-11-14 → 2026-12-16) is recorded in the adoption docs and the round tables it produced.
**What this gates:** the tag-era KV-scheme matrix — the measurement of record, running per [`plans/improvements/EXECUTION_PROMPT_18_KV_BUMP_MATRIX_RERUN.md`](plans repo) §0 → S4 (whose entry condition is now MET). The GPU acts run on the operator's go (scheduling, not lawfulness).
**The laws of the round:** preregistration-first · measurement-first with the preregistered cost escape (rows priced out refuse BY NAME) · the honest-outcome law ("nil stands everywhere" is a VALID verdict, re-earned) · the engine-pin law (every table names the engine) · the weights-pin law (every table names the weights revision) · no kernel `src/` behavior change in the measurement round · zero new dependencies · one commit per step.

## ENGINE PIN

**ENGINE PIN: mlx-swift-lm 3.33.0 = ca661dc6** — live-probed 2026-12-16: the tags API returns `3.33.0` (`ca661dc6885f8603e911746838b60d312439a368`) as the NEWEST tag; `shell-macos-mlx/Package.swift:81` resolves `from: "3.33.0"`; **the snapshot→tag delta is 17 commits, fast-forward only** (`compare/63529075…3.33.0`: ahead_by 17, behind_by 0 — the adoption snapshot is an ancestor of the tag; nothing we measured on was revised away). Every table this round produces names this engine.

**The disclosed dependency diff (the tag-era resolve, actual — 2026-12-16):**

| Package | Was (main-63529075 tree) | Now (3.33.0 tree) |
|---|---|---|
| `mlx-swift-lm` | revision-only / `63529075…` | **`3.33.0` / `ca661dc6…`** (the re-point) |
| `mlx-swift` (the sibling) | `0.33.0` / `7ede4fd6` | **`0.33.0` / `7ede4fd6` — unchanged** |
| `swift-huggingface` | `0.13.0` | `0.13.0` — unchanged |
| `swift-jinja` | `3.0.0` | **`3.3.0`** — moved up; the ≥3.0.0 floor holds comfortably (`EngineFloorPins` green) |
| `swift-transformers` | `1.4.0` | `1.4.0` — unchanged |

Main-then-tag carried the C-6 hook materials (#663 merged 2026-10-07, #644 2026-10-12, #737 2026-10-28 — all IN this engine); **#717 (the compressed-cache turn-2 wound) remained OPEN through the cut** — the turn-2 tolerance measures against an unfixed wound, the honest outcome preregistered.

## WEIGHTS PIN (the complete reproduction recipe — engine pin + weights pin)

Fetched live **2026-12-16** — the **third** independent fetch agreeing byte-for-byte with the 2026-11-13 and 2026-11-14 fetches: **no repo has moved in a month** (a re-quantized "same tier" would show a new sha — none did). Three-way Way-1 agreement is the strongest reproducibility statement this register holds:

| Wire tier (PROBE_TIER) | HF repo (PROBE_MODEL_ID) | **revision (pin this)** | lastModified | gated |
|---|---|---|---|---|
| `qwen3-8b-4bit` | `mlx-community/Qwen3-8B-4bit` | `545dc4251c05440727734bcd94334791f6ab0192` | 2025-04-28 | no |
| `qwen3.5-2b-4bit` | `mlx-community/Qwen3.5-2B-4bit` | `674aaa7240b91e8012fcad5d791b7dfe5ba90207` | 2026-03-02 | no |
| `qwen3.5-4b-uncensored-4bit` | `avan-ag/Qwen3.5-4B-Uncensored-MLX-4bit` | `fb98fbc59c71a567f3e23435386c9e93951261db` | 2026-03-15 | no |
| `qwen3.5-9b-heretic-5bit` | `pipenetwork/Qwen3.5-9B-The-Defiant-Fable-Uncensored-Heretic-MLX-5bit` | `96e8ef90f060f47caf93111f95fea61b98301d42` | 2026-07-23 | no |

## THE DECEMBER AMENDMENTS (the preregistered conscious moves, landing in THIS doc — the lawful vehicle the November records named)

1. **The routing posture (recorded, not flipped today):** the kernel default is **AFM-first** (`config.rs:2988` — `BRAIN_CHAT_MODEL` defaults to `afm3-core`); the operator's recorded uncensored-roster preference (POSITIONING §9, private plans repo) re-points the MLX fallback default from `qwen3.5-4b-4bit` (standard) to the uncensored 4B (`avan-ag/Qwen3.5-4B-Uncensored-MLX-4bit`) — **that flip is a kernel named act gated on the B0 battery** (a behavior change lands with its witness, never beside a preregistration). This doc records the posture; the flip lands in B0's step list.
2. **The kill-arm re-point (the decision rule's clause 3, amended here):** the required re-earn battery names **the tier whose scheme default moves**; the battery tier of record is **`qwen3.5-9b-heretic-5bit`** (the posture's ceiling tier — `tests/chat_mlx_tier.rs` 3-arm under `BRAIN_CHAT_MODEL=qwen3.5-9b-heretic-5bit` × the ratcheted scheme). The 8B cell retires with the 8B's departure from the default rotation; **the 8B stays in the seven-tier registry (`MLXChatTier`) and in this round's MEASURED set** (it is one of the four geometries — measurement and rotation are different ledgers).
3. **The measurement law supersedes the snapshot's:** the 2026-11-14 doc gated the matrix on a separate operator naming (measure-twice economics). The tag arrived; **the tag-era matrix IS the measurement of record** — the measure-once condition is met, the bump prompt's §0→S4 governs, the GPU acts schedule on the operator's go.

## The measured tier set (one per geometry — UNCHANGED, cost-scoped)

| Geometry | Measured tier (wire id) | Weights | Attention | Declared ceiling |
|---|---|---|---|---|
| std 36L × 8kv × 128hd | `qwen3-8b-4bit` | 4-bit | standard (no GDN interval) | **40,960** (config re-probed 2026-12-16) |
| GDN 24L, interval 4 → 6 FA × 2kv × 256hd | `qwen3.5-2b-4bit` | 4-bit | hybrid GDN | 262,144 |
| GDN 32L, interval 4 → 8 FA × 4kv × 256hd | `qwen3.5-4b-uncensored-4bit` | 4-bit | hybrid GDN | 262,144 |
| GDN 32L, interval 4 → 8 FA × 4kv × 256hd | `qwen3.5-9b-heretic-5bit` | 5-bit | hybrid GDN | 262,144 |

**The transfer refusal (named, applies at S3):** the other three tiers — `qwen3.5-9b-4bit`, `qwen3.5-9b-heretic-4bit`, `qwen3.5-4b-huihui-4bit` — stay `nil` this round (KR-2's letter: a geometry equivalence is not a table).

## Tier-scoped length ladders (unchanged — the arithmetic re-derived below confirms the scoping)

| Tier | Ladder | Named refusals / at-risk rows |
|---|---|---|
| `qwen3-8b-4bit` | 1k · 4k · 16k · 32k | the ~38–40k ceiling row AT-RISK · **64k/256k CEILING-REFUSED** (declared 40,960 — live config confirms) |
| `qwen3.5-2b-4bit` | 1k · 4k · 16k · 64k · **256k** | none — the only fully feasible ladder |
| `qwen3.5-4b-uncensored-4bit` | 1k · 4k · 16k · 64k | the **256k rows AT-RISK** |
| `qwen3.5-9b-heretic-5bit` | 1k · 4k · 16k · 64k · **256k × {turbo8v4, varn4v2} only** | **256k-nil MEMORY-REFUSED by arithmetic** (recorded, never run) |

**Needles (the RULER shape — arXiv:2404.06654):** unchanged from the 2026-11-14 doc — 5 needles at depths 10/25/50/75/90%, distinct keys and codes; BEYOND-EFFECTIVE depths recorded; scheme rows gate only on depths nil resolves. **Measures per row:** unchanged, plus the ENGINE-STATE MEASURE DELTA carried from the adoption (the reasoning split: `reasoning_chunks`/`reasoning_chars` on every row; the goldens answer-only BY CONSTRUCTION; the think filter engine-aware since `75f1185d`). **Run protocol:** strictly sequential, GPU-exclusive, nil golden first, one JSONL line per row.

## Memory arithmetic (DERIVED-FROM-CONFIGS — re-derived 2026-12-16 from the live configs; **the third derivation agreeing**: Nov 9 → Nov 14 → Dec 16, every number and ceiling confirmed)

KV bytes/token at f16 = FA_layers × kv_heads × head_dim × 2 (K+V) × 2 bytes:

| Tier (geometry) | FA × kv × hd | bytes/token | 32k-nil | 64k-nil | 256k-nil | Verdict on this 16 GB machine |
|---|---|---|---|---|---|---|
| 8B | 36 × 8 × 128 | ~144 KiB | ≈4.5 GiB KV (+≈4.6 weights) | CEILING-REFUSED | CEILING-REFUSED | 32k feasible; 64k/256k **CEILING-REFUSED** |
| 2B | 6 × 2 × 256 | ~12 KiB | ≈0.4 GiB | ≈0.8 GiB | ≈3.2 GiB KV (+≈1.8 weights) | **FEASIBLE — the full ladder runs** |
| 4B | 8 × 4 × 256 | ~32 KiB | ≈1 GiB | ≈2 GiB | ≈8 GiB (+≈2.7 weights) | ≤64k feasible; 256k **AT-RISK** |
| 9B | 8 × 4 × 256 | ~32 KiB | ≈1 GiB | ≈2 GiB | ≈8 GiB (+≈5.9 weights) | 256k-nil **MEMORY-REFUSED**; 256k compressed feasible |

## The scheme set (+ the symmetric refusal, named) — UNCHANGED

`nil` (baseline + goldens) · `turbo0v4` · `turbo8v3` · `turbo8v4` every ladder row · `varn4v2` long rows only (≥16k). **REFUSED by name:** symmetric key compression (`turbo4`/`turbo4v2`/`turbo3`/`turbo2`) — upstream's family-sensitivity table (PR #232): qk-norm families are key-compression-sensitive.

## The preregistered decision rule (clause 3 re-pointed per THE DECEMBER AMENDMENTS §2; the rest VERBATIM from 2026-11-14)

Applied per measured tier, at S3, against the tier's FULL table (KR-2):

- **Ratchet a tier to `turbo8v3` iff ALL of:**
  1. **zero needle misses** on every depth nil resolves (BEYOND-EFFECTIVE excluded, recorded);
  2. **citation-correctness identical to nil**;
  3. **the answer-quality arms green** — the `tests/chat_mlx_tier.rs` 3-arm battery under `BRAIN_CHAT_MODEL=⟨the tier⟩` × the ratcheted scheme, the kill arm green 3/3; **the battery tier of record is `qwen3.5-9b-heretic-5bit`** (the December re-point); a re-red (deterministic silence) is recorded and the tier refused — **the cell must re-earn or re-red, never silently pass**;
  4. **turn-2 prefill ≤ 1.5×** the nil run's per-token time at the tier's dominant length (the #717 class fails this by design; that failure is the honest outcome);
  5. **memory reduction ≥ 15%** at the dominant length (`memoryBytes` vs the config-derived nil KV bytes; phys_footprint alongside).
- **`turbo8v4` additionally** iff the `turbo8v3` ratchet holds AND no V-side fidelity delta on the long rows.
- **`varn4v2`** under the SAME gate, long rows only, beating the turbo ladder on memory without a fidelity delta.
- **Any single miss → the tier stays `nil`, the miss recorded by name.** Nil everywhere is a valid, preregistered outcome.

**Dominant length:** the longest ladder length whose NIL row ran. Expected: 8B → 32k; 2B → 256k; 4B → 64k; 9B → 64k.

**The landing (if a verdict moves):** `MLXChatTier.kvScheme` per moved tier, resolved once per session (`MLXBridge.resolvedKVScheme(for:)`), never per turn (C-3). **Rollback (KR-3):** `BRAIN_MLX_KV_SCHEME_MAP` + `BRAIN_MLX_KV_SCHEME`, read-once per process — a config flip + restart, zero kernel/wire/schema surface. `PROBE_KV_SCHEME` stays the probe's instrument.

## The refusal ledger — classes and committed rows UNCHANGED

`CEILING-REFUSED` (8B × {64k, 256k} × all schemes) · `MEMORY-REFUSED` (9B × 256k × nil) · `OOM-REFUSED` (none yet; the at-risk rows' honest end) · `PRICED-OUT` (none yet; S1's calibration refuses rows, never adds).

## The runtime-pricing law (S1's calibration) — UNCHANGED

Per-tier prefill throughput at 16k (nil, this machine, the matrix driver) BEFORE the long rows; the per-row budget **60 minutes of prefill**; a row priced beyond refuses `PRICED-OUT` with its number in the ledger.

---

*The engine-pin line above is structural (KR-4, `tests/kv_ratchet_pins.rs` — whose expected pin is updated consciously in the SAME commit as this doc, the EngineFloorPins pattern, third time: 3.32.3 → main-63529075 → 3.33.0). This doc supersedes both predecessors. B0's battery (the CG-11 battery, the C-6 re-probe, the MTP ≥40% gate, the streaming witness, the dependency diff) runs per the unchanged bump prompt before the matrix; the GPU acts schedule on the operator's go. The AFM-first default already serves; the uncensored MLX fallback flip waits for its battery (THE DECEMBER AMENDMENTS §1).*
