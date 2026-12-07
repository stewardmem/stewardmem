# Model governance — the digest-pinned registry and the replay-gated release

**Status:** shipped (1.29.0–1.29.2, with the replay-gated promotion landing in
the unreleased delivery rounds). This page is the doc home the model-identity
line never had: what the model registry pins, what a decision run records, and
what gates a release's promotion — each stated with its refusal codes so an
operator can verify them on the wire.

Sources of truth: `src/workflow/registry.rs` (registry core + execution
resolution), `src/handlers/model_registry.rs` (protocol adapters),
`src/handlers/decision_runs.rs` + `src/handlers/decision_evals.rs`,
`src/workflow/releases.rs` (`promote_release`), and
`src/workflow/create/replay_gate.rs` (the gate itself).

## Why this exists

A decision that a machine executes on its own must be reproducible: the same
run, re-derived from its recorded inputs, must reach the same verdict. That
fails if the model behind the run silently changes, or the configuration
around it drifts, or the trace that justifies the verdict no longer re-derives.
The 1.29.x line closes each hole with a digest pin, and the delivery line
closes the last one with a gate.

## The model registry (`/workflow/model-registry*`)

Three routes (route_guards table: Admin/Write-gated, agent-refused):

| Route | What it does |
|---|---|
| `POST /workflow/model-registry/register` | Register a model identity: `{id, version, kind, …}`. Kinds are a closed vocabulary — `deterministic-rules`, `learned`, `reranker`. |
| `GET /workflow/model-registry` | Bounded listing (1..=50, default 20). |
| `GET /workflow/model-registry/{model_ref}` | One row. `model_ref_invalid` (400) for a malformed ref. |

Pinning rules, each enforced with a named refusal:

- **A learned model MUST carry its artifact digest** (`400 artifact_digest_required`)
  — 64 lowercase hex (`400 artifact_digest_invalid`). An un-pinned learned model
  is not registrable: "the same model" is a digest, not a name.
- **`config_digest`, when present, is also a sha256 pin** (`400 config_digest_invalid`).
- **A `deterministic-rules` document must NOT declare identity** (`400
  registry_identity_declared`) — its identity is derived, not asserted — and a
  declared model MUST carry it (`400 registry_identity_required`).
- **`output_vocabulary` is a non-empty subset of `choice`, `score`, `noul`**
  (`400 registry_vocabulary_invalid`) — the closed consumer set, never free-form.
- **The identity (id, version) is unique** (`409 model_already_registered`).

A registered row is what decision runs cite, by `model_ref`.

## Decision runs and evaluation records (`/workflow/decision-runs*`)

- `POST /workflow/decision-runs` executes a decision against the resolved
  registry row; `GET /workflow/decision-runs/{id}` reads it;
  `POST /workflow/decision-runs/{id}/replay-diff` re-derives the run from its
  recorded inputs and diffs; `GET /workflow/decision-runs` lists (keyset-paginated).
- **Execution resolution is host-side and single:** the run records the
  `model_ref`, `config_digest`, and the citation from what
  `resolve_for_execution` returned — never re-derived from the request, never
  the requested key. A run cannot claim a model it did not run.
- **Digest checks at execute time** (`400 model_digest_mismatch` when the
  stored artifact digest no longer matches the artifact; `400
  config_hash_mismatch` when the config pin moved). A run whose pins do not
  match does not run — it cannot quietly execute on a different artifact and
  record the old name.
- **Exploratory runs are promotion-incapable**: a proposal born from an
  exploratory decision run refuses `400 exploratory_mode_not_promotable` at the
  approval gate — an experiment's output cannot leak into durable state (the
  sanctioned path is re-running the pipeline in deterministic mode).
- **Evaluation records** are DPO/Admin-gated and demand a judgment set
  (`400 judgment_set_unavailable` when none is registered) — evaluation numbers
  always name the judgment set they were scored against.

## The release act, gated: `promote_release`

The delivery loop's release family
(`POST /workflow/delivery/releases/{id}/approve` → `.../promote`,
`POST /workflow/delivery/due` for the crank) promotes for real. This
is the live promotion path, distinct from the claim-promote route that ships
inert (see [create-loop.md](./create-loop.md)).

At `promote_release` (`src/workflow/releases.rs`), **after** the
chain-defect precondition and **before** any state change, the
replay-determinism gate runs:

1. `delivery::replay_verify` re-derives the run's stage digests from recorded
   inputs and compares them to the recorded trace.
2. `classify_replay` returns one of three verdicts: `clean`, `divergent`
   (re-derived and recorded digests differ), or `insufficient_evidence`
   (an empty window — never read as clean).
3. A refusing verdict writes a hash-chained `Denied` audit row naming
   `replay_divergent` or `replay_insufficient_evidence`, commits ONLY that
   audit evidence, and returns a denied verdict. **The gate refuses; it never
   repairs, rewrites, or re-derives a "better" trace.**

What the gate buys — and the honest scope: a promotion cannot rest on a trace
that no longer re-derives. It does NOT claim model quality, out-of-sample
accuracy, or false-promotion rates; those remain unmeasured (the same
non-claim posture as the create loop).

An identical trace reaches `allowed` unchanged — the gate detects, it is not
the promotion itself. And the anti-vacuity property is pinned: the red-proof
that removing the gate promotes a divergent trace, and the proof that an
always-refuse gate would be caught, both live in `releases.rs`'s test battery.

## Refusal vocabulary (this page's subject, machine-named)

| Code | Where | Meaning |
|---|---|---|
| `artifact_digest_required` / `artifact_digest_invalid` | register | learned models must pin a sha256 artifact digest |
| `config_digest_invalid` | register / execute | config pin must be sha256 hex |
| `registry_identity_declared` / `registry_identity_required` | register | deterministic-rules must not assert identity; declared models must |
| `registry_vocabulary_invalid` | register | output_vocabulary outside choice/score/noul |
| `registry_kind_invalid` | register | kind outside deterministic-rules/learned/reranker |
| `model_already_registered` (409) | register | (id, version) taken |
| `model_ref_invalid` | lookup | malformed model_ref |
| `model_digest_mismatch` | execute | stored digest ≠ artifact digest |
| `config_hash_mismatch` | execute | config pin moved since registration |
| `judgment_set_unavailable` | eval records | no judgment set registered |
| `exploratory_mode_not_promotable` (400) | approve gate | exploratory-run proposals never promote |
| `replay_divergent` | release promote | the trace no longer re-derives (a server-namespaced string, because `DenyReason` is a frozen crate enum). `replay_insufficient_evidence` also exists in the vocabulary but cannot be reached at release promote: a run with no trace rows is refused earlier as `no_artifact` (`src/workflow/releases.rs`) |

## Local bench arms: digest pins (rp8-replan S3)

The rp8-replan bench runs local models on loopback engines. Their pins live
in `docs/coder/bench/rp8_arm_pins_2026-12-04.json` (machine-readable, every
file of every arm) and are summarized here. They are NOT rows of the
`/workflow/model-registry` above: that registry pins scoring models (kinds
`deterministic-rules` / `learned` / `reranker`, outputs `choice` / `score` /
`noul`), and a generative coding arm fits none of them. Registering the arms
there would need a new kind and a wire change, which this stage does not make.

**The law:** an arm runs only when its row says `runnable`: every file digest
pinned, its engine's digest pinned, and S2 passed. Before each S6/S7 run,
`scripts/rp8-arm-pin-check.sh <arm> <engine-binary> <model-dir>` (Arms 5
and 6: one `<source>=<dir>` per source) re-hashes
the engine, its pinned libraries and every pinned file, and refuses the run on any mismatch, missing
file, unpinned engine, or non-runnable arm. A rebuilt engine changes its
digest, so it needs a new pin (and a new S2) before any arm runs on it.

Engines:

| Engine | sha256 | Version | State |
|---|---|---|---|
| llama-server | `f598abb72bf70fda9c93c071c54df4f8518ebd7845de9dc9d055d7b104c4f2df` | 1.1.0-dev (commit 59b7165) | pinned (static build; run flags in the JSON) |
| llama-server (superseded) | `f64792043b717613df57e046e07cb32d3561d7557c864497451d50df98f11856` | b314-57f6b93 | not runnable: the llama-cpp-turboquant fork at 57f6b93 could not load Arms 1, 3 and 4; it was also dynamically linked, so its digest did not cover its libraries |
| mlx-serve | `ecb1f64716aa6be66a2cc6471945161fafba7e28a755eb934c1235ec112c1a2d` | 26.11.4 (MLX 0.32.5) | pinned (binary plus its libexec libraries below; run flags in the JSON) |
| mlx-serve library `libexec/libjaccl.dylib` | `022d597f1e6bf6ba41dd6f2c5bd15e714be0d2ebbaa06a1fafdeb0543530fdb6` | 26.11.4 (MLX 0.32.5) | pinned with the binary (it loads this file) |
| mlx-serve library `libexec/libllama.dylib` | `146092319b361f6f1bd25e4ed33e0d14fdec41633050a7b433e7ead5643ac3f0` | 26.11.4 (MLX 0.32.5) | pinned with the binary (it loads this file) |
| mlx-serve library `libexec/libmlx.dylib` | `9f4f84f96f6271d62d91d750da0bcd6bd7c72aae8dca1de8927a4431c8c42377` | 26.11.4 (MLX 0.32.5) | pinned with the binary (it loads this file) |
| mlx-serve library `libexec/libmlxc.dylib` | `4b68f7e99d688b5f8dd7141b838783a274adccd509c8c1325b966dbd32d4c74f` | 26.11.4 (MLX 0.32.5) | pinned with the binary (it loads this file) |
| mlx-serve library `libexec/libsharpyuv.dylib` | `b8977948b40c82ae1f254482f141c36cbbfb09497755ac502f504d1ad4438da8` | 26.11.4 (MLX 0.32.5) | pinned with the binary (it loads this file) |
| mlx-serve library `libexec/libwebp.dylib` | `6d1ddc611fbd390a1d3f95ac8fb6476562f19015dbc5c6c4261101c9966deb05` | 26.11.4 (MLX 0.32.5) | pinned with the binary (it loads this file) |
| mlx-serve library `libexec/mlx.metallib` | `f41fd95dd0628962d8f022930dd73408ffdf50e1369dc84f319d15976455562e` | 26.11.4 (MLX 0.32.5) | pinned with the binary (it loads this file) |

Arms (slot order; Arm 6 was appended and runs right after Arm 2):

| Arm | Engine | Source @ revision | File | sha256 | S2 | Runnable |
|---|---|---|---|---|---|---|
| 1 Spark-X2.6-4B | llama-server | `XHToken/Spark-X2.6-4B-GGUF@8e2c9cdc73d2` | `Spark-X2.6-4B-Q4_K_M.gguf` | `91cb2811aebb47ac916aa619d27d4cdd7f4143106b7917accb8ead4cd7f5cbd9` | pass | yes |
| 2 qwen3.5-9b | llama-server | `unsloth/Qwen3.5-9B-GGUF@3885219b6810` | `Qwen3.5-9B-Q4_K_M.gguf` | `03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8` | pass | yes |
| 3 SenseNova-Loop-9B | llama-server | `sensenova/SenseNova-Loop-9B-GGUF@921744aac9f0` | `SenseNova-Loop-9B-Q4_K_M.gguf` | `e3b64397ee6f0280004e7c7842df6a49135bdd1497c8bf13b1cf8aaa35fd7e80` | not loadable on S1's engine (sensenova_loop is not in upstream llama.cpp; support is unmerged) | no |
| 4 Inkling-2-Mini | llama-server | `unsloth/Inkling-2-Mini-GGUF@8078d149286e` | `Inkling-2-Mini-UD-IQ2_XXS.gguf` | `2f953a44281cf861b19ccfdb2ce65f7648e1e92bda4af3729893604fd907c544` | dropped by the operator 2026-12-04: valid tool calls, but the model does not fit this 16 GB host at 32k (thrash, ~1 token/s) | no |
| 5 Looped-Bonsai | mlx-serve | `sliderforthewin/Looped-Qwen3.8-27B@689aa0f7a9ed` | `ckpt_final.safetensors` (adapter (v3, preregistered pin)) | `0983e9d8c0c44d8d8daa5f0f8213724a33ca6498c5bcc9dd5ee962511b918596` | pass | yes |
| 5 Looped-Bonsai | mlx-serve | `sliderforthewin/Looped-Qwen3.8-27B@689aa0f7a9ed` | `liblooped_qwen38.dylib` (mlx-serve plugin) | `065dbec05cc527528db85afef2f18eda631ae7a3accb59114a5d13273f0f5f4d` | pass | yes |
| 5 Looped-Bonsai | mlx-serve | `sliderforthewin/Looped-Qwen3.8-27B@689aa0f7a9ed` | `v3.1/ckpt_200.safetensors` (adapter (v3.1 stop-guard, LOADED at T=3)) | `f2f8e31f596384ce7ce04aba43aac76d0215a3db48dd9e9393b0cf42fd1ec1f6` | pass | yes |
| 5 Looped-Bonsai | mlx-serve | `sliderforthewin/Looped-Qwen3.8-27B@689aa0f7a9ed` | `model-mtp.safetensors` (MTP drafter: recorded, NOT fetched, NOT LOADED (drafter OFF)) | `e058c2481ca8b8fcad2b08b96022d6b6b50254acfcfd47efdb9ea2001fa5b77a` | pass | yes |
| 5 Looped-Bonsai | mlx-serve | `prism-ml/Ternary-Bonsai-2.5-27B-mlx-2bit@aa432fd0e176` | `model.safetensors` (base model) | `b7b1cbfa351fca7039d0c9d5ac20e5ba3d69ec03c8a0d236a16e0c7f45b7cdd1` | pass | yes |
| 5 Looped-Bonsai | mlx-serve | `local export (the arm5 pack directory)` | `config.json` (pack config (derived; carries looped_qwen T=3, cd_omega 0.15, mtp_pre_norm false)) | `5add2cc4acba74c036c4feb939cf311f169ac145103491059921dbb34c25986e` | pass | yes |
| 5 Looped-Bonsai | mlx-serve | `local install (the mlx-serve home directory)` | `plugins/looped_qwen38.dylib` (mlx-serve plugin (the installed copy mlx-serve loads)) | `065dbec05cc527528db85afef2f18eda631ae7a3accb59114a5d13273f0f5f4d` | pass | yes |
| 6 qwen3.5-9b-pi-codemode-lora | llama-server | `unsloth/Qwen3.5-9B-GGUF@3885219b6810` | `Qwen3.5-9B-Q4_K_M.gguf` (base model (Arm 2's pinned file)) | `03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8` | pass | yes |
| 6 qwen3.5-9b-pi-codemode-lora | llama-server | converted locally from `xdannys9/Qwen3.5-9B-pi-codemode-adapted@b2c4c928e3bd` | `qwen35-9b-pi-codemode-v3-ckpt12-lora-f16.gguf` (adapter (GGUF, loaded with --lora)) | `e76d318fcd110a5979aa0d3f2f560676c9489c3fde3fb572a5f79c649394c4a4` | pass | yes |
| 6 qwen3.5-9b-pi-codemode-lora | llama-server | `xdannys9/Qwen3.5-9B-pi-codemode-adapted@b2c4c928e3bd` | `adapter_model.safetensors` (adapter (PEFT source of the conversion)) | `a310b664330093a279ab0679319823036decfdf487a6e078f29ff1182127bbac` | pass | yes |

Arm 5's other pack files (configs, tokenizer, the pack exporter, the plugin
README, the export's written index and sampler config, the plugin manifest)
are pinned in the JSON, every file, with each pack symlink's target and the
closed plugin directory. Its run settings: T=3 on the v3.1 stop-guard
checkpoint, context 32768, the MTP drafter OFF (recorded, not fetched, not
loaded), and mlx-serve's `--no-vision --os-reserve-gib 1`, because its memory
preflight refused the load at the default 2 GiB OS reserve on this 16 GB host.
mlx-serve links its own `libexec/` libraries, so they and the install prefix
are pinned with the binary. Arm 4 is a recorded deviation: UD-IQ2_XXS (2-bit),
not the preregistered ~3-bit, because the 3-bit dynamic file does not fit this
16 GB host at 32k; it was then dropped for this host by the operator. Arm 6
(an operator amendment) is a LoRA adaptation of Qwen3.5-9B: the v3
checkpoint-12 adapter, converted to GGUF locally by the pinned engine's own
upstream checkout, applied with `--lora` to Arm 2's pinned base. Its
conversion inputs (the base model's config and tokenizer, the adapter config)
and the pi gate it was trained under are pinned in the JSON as support; they
are not loaded at run time, but the checker still requires them, so the run
fails closed if the conversion's inputs change. Per-arm S2 evidence:
`docs/coder/bench/RP8_PREREGISTRATION_ADDENDUM_S2_2026-12-04.md`; the engine:
`docs/coder/bench/RP8_S1_ENGINE_2026-12-04.md`.

## What this page does NOT claim

- No out-of-sample false-promotion rate, no detection-quality figure, no owner
  named for such a measurement — the replay gate's own scope statement governs
  (`docs/create-loop.md`'s non-claims carry the reasoning).
- The gate's red-proofs are test-battery proofs, not long-run operational
  statistics.
- Claim promotion (`/workflow/claims/{id}/promote`) remains disabled and
  returns `promotion_disabled` — nothing here changes that.

## See also

- [create-loop.md](./create-loop.md) — the inert claim-promote route and its pins
- [api.md](./api.md) — the route rows for every surface named here
- [metrics.md](./metrics.md) — `brain_model_calls_total{class}` and the model-family telemetry
