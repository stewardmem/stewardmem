# S2: fixture alignment per arm, and the reasoning-budget addendum (2026-12-04, rp8-replan)

**Status:** Arm 2 passes S2. Arms 1, 3 and 4 do not load on S1's engine.
They are NOT dropped, and this is not a verdict on the models: their
state is "not loadable on S1's engine", pending the operator's choice
(rebuild S1 from a tree that knows their architectures, or drop them).
Arm 5 is blocked on the operator's mlx-serve install. **Written before
any S6/S7 run.** §5 is the preregistration addendum of record.

## §1 The S2 rule (written before the first arm-2 run)

Per arm, on S1's llama-server (§2), with `--host 127.0.0.1 --port 8080
-c 32768 --jinja --mlock`:

1. **Load:** `/health` answers 200 within 300 s. The mlock outcome is
   recorded from the log.
2. **Fixture probe:** the EXACT request body the bench encoder sends
   (recorded once from `brain coder print --live` against a loopback
   recorder; tier1 tools; objective "read README.md and report its
   first line") is replayed 3 times with `curl -N`. Each raw SSE body
   is parsed by brain-coder-core's openai-completions stream parser. A
   capture is VALID when it yields at least 1 tool call whose name is
   in the offered set, whose arguments `finish()` as a JSON object, and
   the message ends Completed. The arm passes the probe at 2/3 valid or
   better, with 0 captures carrying a malformed call (unknown name or
   invalid JSON arguments).
3. **Live probe:** `brain coder print --live --wire openai-completions`
   (`BRAIN_PROVIDER_LOCAL_PROFILE=1`, `BRAIN_GDL_PROVIDER_*` unset),
   `--write`, objective "in notes.txt change alpha to beta", max-turns
   6. Passes when at least 1 `tool_execution_end` reports `ok:true`.
   The file result is recorded, not scored.

An arm passes S2 when 1, 2 and 3 all pass.

Order of events: the load attempts for Arms 1, 3 and 4 ran BEFORE this
rule was written, so the rule was applied to them afterwards; only its
load step applies, and they fail it. The rule was written before the
first Arm 2 run. The parser it names is the one in this commit (§4a):
the parser at the round's base dropped every call's opening `{` on this
server, so no arm could have passed step 2 or 3 through it.

## §2 The engine and the request

- Binary: llama-server, sha256
  `f64792043b717613df57e046e07cb32d3561d7557c864497451d50df98f11856`,
  version 314, `build_info` `b314-57f6b93`. The tree is the
  `llama-cpp-turboquant` fork at `57f6b93` (2026-04-20).
- Flags: `--host 127.0.0.1 --port 8080 -c 32768 --jinja --mlock`, plus
  the reasoning flags of §5 on the arm that loaded.
- The request, as recorded from the encoder: `POST
  /v1/chat/completions`, `max_tokens` 8192, `temperature` 0.0,
  `stream`, `include_usage`, 6 tools (read, glob, find, grep, write,
  edit), one user message, no system message.
- L-1 witness: the `BRAIN_GDL_PROVIDER_*` count was 0 in every run. All
  traffic stayed on 127.0.0.1 (8080 the server, 18080 the request
  recorder, 18081 a logging tee). Each server was killed after its arm
  (`pgrep` empty).

## §3 Per-arm results

| Arm | File | Load | Fixture probe | Live probe | S2 result |
|---|---|---|---|---|---|
| 1 Spark-X2.6-4B | `XHToken/Spark-X2.6-4B-GGUF@8e2c9cdc73d2`, `Spark-X2.6-4B-Q4_K_M.gguf` | FAILS | not run | not run | not loadable on S1's engine |
| 2 qwen3.5-9b | `unsloth/Qwen3.5-9B-GGUF@3885219b6810`, `Qwen3.5-9B-Q4_K_M.gguf` | 200 in 3-9 s | 9/9 valid | ok:true (run 3) | **PASS** |
| 3 SenseNova-Loop-9B | `sensenova/SenseNova-Loop-9B-GGUF@921744aac9f0`, Q4_K_M | FAILS | not run | not run | not loadable on S1's engine |
| 4 Inkling-2-Mini | `unsloth/Inkling-2-Mini-GGUF@8078d149286e`, UD-IQ2_XXS | FAILS | not run | not run | not loadable on S1's engine |
| 5 Looped-Bonsai | adapter over `prism-ml/Ternary-Bonsai-2.5-27B-mlx-2bit` on mlx-serve | not run | not run | not run | blocked on the mlx-serve install |

**Arm 1.** Exit 1 at load: `unknown model architecture: 'spark2_5'`.
It fails at the architecture, not at the template.

**Arm 3.** Exit 1 at load: `unknown model architecture:
'sensenova_loop'`.

**Arm 4.** Exit 1, earlier than Arms 1 and 3, at the GGUF reader:
`tensor 'blk.0.ffn_gate_inp.weight' has offset 613041664, expected
607733248` / `failed to read tensor data`. `inkling2_loop` is absent
from `src/llama-arch.cpp`. Plainly: this llama.cpp tree does not load
Inkling's MoE. The file is a recorded deviation: 2-bit, not the plan's
~3-bit, because the 3-bit dynamic file is 13.6 GB and does not fit this
16 GB host at 32k context.

**Arm 2.** Loads with `-c 32768 --jinja --mlock --reasoning on
--reasoning-format deepseek --reasoning-budget 4096`. No mlock failure
in the log. Memory at load: model 5406.91 MiB (Metal mapped), KV 1024
MiB, recurrent state 201 MiB, compute 573 MiB; 12123 MiB Metal free. 4
slots, `n_ctx` 32768. Swap after the arm-2 runs: 1253.56M used of 2048M
(0 before).

- Fixture probe: 3 captures x 3 runs, 9/9 valid `read`
  `{"path":"README.md"}`, Completed, usage 729 in / 58 out.
  `reasoning_content` present (31 chunks). All 9 were parsed with the
  fixed parser (§4a); runs 1 and 2 were captured before the fix, and
  their raw server bytes were kept. One of them is the recorded `read`
  fixture, whose test fails on the unfixed parser.
- Live probe runs 1 and 2 (before the §4a fix): exit 1, paused. The
  model sent a valid edit call; our parser dropped it (§4a).
- Live probe run 3 (after the fix): exit 0, completed, edit `ok:true`,
  2 requests (142 + 42 completion tokens), 14.3 s. The file result is
  recorded in §4b.

**Arm 5.** Not run: mlx-serve (>= v26.11.4, with
`liblooped_qwen38.dylib`) is not installed. Recorded for the install:
the dylib's hub LFS oid and the README table read `065dbec0...f5f4d`,
and the local file matches; the repo's own `SHA256SUMS` lists a stale
`34395e04...` for the dylib. The README table has a typo for
`v3.1/ckpt_200.json`; the local file matches `SHA256SUMS`
(`01e3d097...68d61fb`).

## §4 What S2 found in the harness

**(a) The start-frame argument bug. Fixed in this commit.**
`crates/brain-coder-core/src/provider/openai_compat.rs`,
`translate_delta`: the parser no longer stops reading a frame after
the tool-call start event, so argument bytes that ride the start frame
are kept. llama-server b314 sends the opening `{` on the same frame as
the call's id and name; before the fix every call reached the loop
without it. Two tests pin the law:
`pinned_recorded_llama_server_calls_keep_the_start_frame_arguments`
(recorded streams) and `pinned_start_frame_arguments_are_not_dropped`
(a hand-made frame). Both fail without the fix ("assembled invalid
JSON"). The recorded fixtures are
`crates/brain-coder-core/tests/fixtures/openai/recorded/rp8_s2_qwen35_9b_read.sse`
and `rp8_s2_qwen35_9b_edit.sse`. Live probe runs 1 and 2 paused for
this reason, not for the model.

Hardened in the same commit, from the pre-commit review: a call's start
event is now emitted once per slot per message. A server that repeats
the id and name on every chunk used to open the call again on every
chunk (and, before the fix above, lose every argument); it now opens it
once and its fragments append. No recorded server does this; the test
`pinned_a_repeated_identity_opens_the_call_once` pins it on a hand-made
stream. Like gjc's completions provider, the parser appends any argument
bytes that ride the start chunk.

**(b) NOT fixed here. Recorded for the operator before S6.** The edit
tool's replace ladder (`crates/brain-coder-core/src/edit/replace.rs`)
has no exact-substring rung. In run 3, `old_string` "alpha" on the line
"alpha line one" was matched by the "prefix" partial pass, and the
WHOLE line became "beta". gjc's edit matcher (`pi-edit`, `find_match`)
tries an exact substring match first. Consequence: a correct edit call can still produce the
wrong file, so resolve@1 of every live arm is affected until this is
settled. Follow-up before S6.

**(c) NOT fixed here.** When a call's arguments fail to assemble, the
replay sends that call with arguments `""`, and llama-server answers
HTTP 500 ("Failed to parse tool call arguments as JSON ... empty
input") on every later turn; the loop pauses after 3 tries. Follow-up
candidate.

## §5 The reasoning-budget addendum (pinned before any S6/S7 run)

The rule, for every arm:

- Thinking ON: `--reasoning on`.
- Thoughts returned in `reasoning_content`: `--reasoning-format
  deepseek` (the completions parser reads that field as thinking).
- Cap: 4096 reasoning tokens per turn: `--reasoning-budget 4096`.
- Effort: the template's own default. No `--chat-template-kwargs`.
- The encoder's `max_tokens` 8192 per turn, unchanged.

Why 4096: it is half the per-turn `max_tokens`, so a turn that thinks
to the cap still has 4096 tokens for its tool call. Unrestricted
thinking (`--reasoning-budget -1`) could spend a whole turn and pause
on length.

Sampling: the request's temperature 0.0 is what the encoder sends.

All four GGUF chat templates support thinking. Per arm:

| Arm | Engine flags | Template default effort | Measured at S2 |
|---|---|---|---|
| 1 Spark-X2.6-4B | the rule | `enable_thinking` true, `reasoning_effort` 'high' (accepts high or low) | no (does not load) |
| 2 qwen3.5-9b | the rule | thinks only when `enable_thinking` is true, else an empty think block; `--reasoning on` is what turns it on | yes: on all 5 requests of run 3 (3 fixture captures, 2 live turns) the budget engaged and thinking ended naturally, never at the cap |
| 3 SenseNova-Loop-9B | the rule | Qwen-style, as Arm 2 | no (does not load) |
| 4 Inkling-2-Mini | the rule | numeric `reasoning_effort` in [0.0, 0.99], default 0.9 | no (does not load) |
| 5 Looped-Bonsai | the rule where mlx-serve offers a reasoning cap | not a GGUF template | no (not installed) |

Arms 1, 3 and 4 are pinned by the same rule but not measured. Any
change to their flags after an engine rebuild is a new addendum,
written before their bench run.

Arm 5: the same rule where mlx-serve offers a reasoning cap. The flag
spelling is confirmed at install and recorded in the run row. If
mlx-serve offers no cap, the cap is the encoder's `max_tokens` 8192,
and that is recorded. Unchanged for Arm 5: T=3, the v3.1 stop-guard
checkpoint, the MTP drafter OFF, context 32768.

## §6 What this does not change

- The bar (RP8 preregistration §1).
- The corpus: 17 tasks (10 Rust, 7 TS), as derived and decided in
  `corpus/RP8_CORPUS_DERIVATION_2026-12-03.md`.
- A-RP3.
- The cost order.
