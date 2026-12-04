# S2: fixture alignment per arm, and the reasoning-budget addendum (2026-12-04, rp8-replan)

**Status (superseded by §7, same day):** S2 was re-run on S1's rebuilt
engine (`RP8_S1_ENGINE_2026-12-04.md`). Current result: **Arms 1 and 2
pass.** Arm 3 does not load (its architecture is not in upstream
llama.cpp). Arm 4 produces valid tool calls but is **DROPPED by the
operator**: it does not fit this 16 GB host. **Arm 5 passes** on
mlx-serve (§8). **Arm 6** (an operator amendment, §7.4) **passes**.
§1 to §6 below are the first run, on the first engine, and stay
as written. **Written before any S6/S7 run.** §5, amended by §7.3, is
the preregistration addendum of record.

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

## §7 The re-run on S1's rebuilt engine (2026-12-04)

The operator decided to rebuild S1 from current upstream llama.cpp and
redo S2 on it, with one engine for every llama.cpp arm. The engine:
upstream commit `59b71652`, a static build, llama-server sha256
`f598abb72bf70fda9c93c071c54df4f8518ebd7845de9dc9d055d7b104c4f2df`
(`RP8_S1_ENGINE_2026-12-04.md`). The rule of §1 is unchanged, with one
flag spelled anew: `--mlock` is now `--load-mode mmap+mlock`.

### §7.1 Results

| Arm | Load | Fixture probe | Live probe | S2 result |
|---|---|---|---|---|
| 1 Spark-X2.6-4B | health 200 at the 4 s poll, mmap+mlock | 3/3 valid | 6 calls, all valid; ok:true on read, grep, edit | **PASS** |
| 2 qwen3.5-9b | health 200 at the 12 s poll, mmap+mlock | 3/3 valid | edit ok:true, completed | **PASS** |
| 3 SenseNova-Loop-9B | `unknown model architecture: 'sensenova_loop'` | not run | not run | not loadable: support is unmerged upstream |
| 4 Inkling-2-Mini | mmap+mlock: SIGKILL during load; mmap: health 200 at the 12 s poll | 3/3 valid | 4 calls, all valid, before the stop | **DROPPED** by the operator (§7.2) |
| 5 Looped-Bonsai | mlx-serve 26.11.4, up at the 5 s poll (§8) | 3/3 valid | edit ok:true, completed | **PASS** (§8) |
| 6 qwen3.5-9b-pi-codemode-lora | Arm 2's base plus `--lora`, adapter loaded at scale 1.0; server listening at 4.2 s, mmap+mlock | 3/3 valid | edit ok:true, completed | **PASS** (§7.4) |

Every capture and every live response was parsed with the parser of
§4a. L-1 as in §2: `BRAIN_GDL_PROVIDER_*` count 0, loopback only, each
server stopped after its arm. This engine also sends the first argument
byte (`{`) on the tool call's start frame, so §4a's fix is load-bearing
here too.

**Arm 1.** Generation about 38 tokens/s. Fixture usage 511 in / 33 out,
thinking present (21 `reasoning_content` chunks). The live run ended
`paused` at the 6-turn cap with the file wrong (`1→beta line one`): the
model copied the read tool's `1→` line-number prefix into its edit
strings. That is a capability observation, recorded, not scored at S2;
every call it made was well-formed. Side finding: the edit refusal's
closest-match text said "near line 2" for a line-1 match.

**Arm 2.** Generation about 22 tokens/s. Same request as §3, same
result: `read` 3/3, live `edit` ok:true, completed. (The file result
again shows §4b.)

**Arm 4.** With `--load-mode mmap+mlock` the server was killed with
SIGKILL during load (the shell reported `Killed: 9`; the server log just
stops). Its last log lines warn that tensor overrides to the CPU are in
use; the likely cause is memory pressure, since the model and its 32k
context do not fit Metal's working set. Swap read after the kill: 3.7 GB
used (it was 1.9 GB before the arm). With `--load-mode mmap` it loaded
and answered at about 1 token/s generation (0.93 to 1.11 in the log) and
1.3 to 19 tokens/s prompt reading. During that run `sysctl` and
`vm_stat` showed swap at 3.8 GB and about 4,200 free 16 KB pages (about
65 MB); those two readings were taken by hand and not saved to a file.
That is the thrash signature the plan's stop on host thrash names. The
run was stopped by the operator's decision (§7.2) with 7 live requests
sent and 4 answered. Its 7 answered streams (3 captures, 4 live turns)
all carried valid calls.

### §7.2 Arm 4 dropped (the operator's decision)

Decided 2026-12-04, in-session, before any bench run: "Inkling is not
suitable for the M1 macbook pro." Arm 4 is DROPPED for this host. This
is an ENVIRONMENT limit, like the naked-Bonsai cut, not a verdict on
the model: its tool calls align. The drop is a row in the gate record.

### §7.3 The reasoning-budget pin, restated for this engine

Unchanged from §5, with the new flag spelling: `--reasoning on
--reasoning-format deepseek --reasoning-budget 4096`, effort the
template's own (`--reasoning-effort` left at `default`), the encoder's
`max_tokens` 8192. This build does not log budget activation at its
default verbosity; on Arms 1 and 2 thinking ran and ended in a tool call
every time.

### §7.4 A sixth candidate (operator amendment, before any run)

Added by the operator 2026-12-04, before any S6/S7 run, the way Arm 5
entered: **Arm 6**, the operator's LoRA adaptation of Qwen3.5-9B for the pi
code mode. Its cost is close to Arm 2's, but it is numbered 6 because it
was appended after the five preregistered slots; the run order puts it
right after Arm 2. The pin file keeps the number 6 (slot order), and
records the run order on the arm's row.

What is known (2026-12-04): the source is
`xdannys9/Qwen3.5-9B-pi-codemode-adapted@b2c4c928e3bdf040068d85f7edcd94613ad635ed` (92 files, large
files checked against the hub's sha256). The adapters are PEFT LoRA
over `Qwen/Qwen3.5-9B`; the base is not included. Preregistered: the
repo-root default adapter (v3 repo-strict, checkpoint 12) only; the v1
and v2 checkpoints do not run. llama-server needs a GGUF LoRA, so the
adapter is converted to GGUF and applied with `--lora` to Arm 2's
pinned base GGUF; both digests (and the converted file's) are pinned at
S3. Two recorded caveats: the adapter goes onto a Q4_K_M base, not the
full-precision base it was trained on; and it was trained under pi's
"strict codemode" gate (the repo's `extensions/`), while `--arm live`
drives this kernel's native loop and its six tools, so the arm is
measured outside its training setup. It runs only after its own S2 on this engine and its S3 pins
(the adapter's digest, and the base model's if it is applied to a base
at load). Until then it has no row in the pin file and does not run.

**The conversion (2026-12-04, on the bench host).** The adapter files
were copied from the operator's checkout and checked against the
repo's own manifest. `adapter_model.safetensors` sha256
`a310b664330093a279ab0679319823036decfdf487a6e078f29ff1182127bbac`.
The converter needs the base model's config and tokenizer, not its
weights: `config.json`, `tokenizer.json` and `tokenizer_config.json`
were fetched from `Qwen/Qwen3.5-9B@c202236235762e1c871ad0ccb60c8ee5ba337b9a`.
The converter is `convert_lora_to_gguf.py` from the same upstream
checkout as S1's engine (`59b71652`), run in a virtual environment
with Python 3.13.18, torch 2.11.0, numpy 2.2.6, transformers 4.57.6
and that checkout's `gguf-py` (the conversion's console output was not
saved; these versions were read back from the environment after the
run). Result: `qwen35-9b-pi-codemode-v3-ckpt12-lora-f16.gguf`,
256 tensors, all F16 (read from the file's header: `general.type`
adapter, `adapter.type` lora, `adapter.lora.alpha` 64, architecture
`qwen35`), 116,410,176 bytes, sha256
`e76d318fcd110a5979aa0d3f2f560676c9489c3fde3fb572a5f79c649394c4a4`.
The server's `/lora-adapters` endpoint lists it loaded at scale 1.0.

**The S2 run.** Arm 2's pinned base GGUF plus `--lora <the file
above>`, otherwise the flags of §7.3 with `--load-mode mmap+mlock`.

- Fixture probe: 3/3 captures valid, each a `read` call with JSON
  object arguments, ending Completed. Usage 729 in / 56 out, thinking
  present (28 `reasoning_content` chunks in the first capture).
  Generation about 20.3 tokens/s, prompt reading about 205 tokens/s.
- Live probe: one `edit` call with
  `{"path":"notes.txt","old_string":"alpha","new_string":"beta"}`,
  ok:true, then a text answer, `stop_reason: completed`. The file ended
  correct (`beta`, `second line`). The model edited without reading
  first.
- Swap after the run: 1.86 GB used (one reading; Arm 4's thrash run
  read 3.8 GB). L-1 as in §2.

**Arm 6 PASSES S2** and is pinned at S3 as runnable. The two caveats
above stand and are recorded with its row: a Q4_K_M base, and a run
outside its training setup. The adapter adds about 116 MB to Arm 2's
footprint. Generation was about 20.3 tokens/s against Arm 2's about
22.0 on this engine, about 8% slower; one run each, not a measurement.

## §8 Arm 5 on mlx-serve, and the S6 fixes (2026-12-04)

**The engine and its setup (the operator's, before the run).**
mlx-serve 26.11.4 (MLX 0.32.5), installed with Homebrew from the
project's own tap (`ddalcu/mlx-serve` at `5c489840`). The formula
installs the upstream release tarball `mlx-serve-bin-macos-arm64.tar.gz`
(sha256 `2079e864...0832`, the formula's pin), not a source build: it
repoints the install names to `libexec/` and re-signs ad hoc, so the
installed digests differ from the tarball's. Binary sha256
`ecb1f64716aa6be66a2cc6471945161fafba7e28a755eb934c1235ec112c1a2d`. The
binary links `libllama`, `libmlx`, `libmlxc` and `libwebp` from
`libexec/` by absolute path (`libjaccl` and `libsharpyuv` through them)
and loads `mlx.metallib` from there. S3 pins every `libexec/` file and
the install prefix, and the checker refuses an unpinned file there or a
binary outside that prefix. It also requires the mlx-serve home it
checks to be the one mlx-serve reads, closes it (an extra plugin or a
`model-settings.json` refuses the run). The launch line is pinned too:
`/usr/bin/env -i HOME=... LOOPED_QWEN38_NUM_PASSES=3 <binary> ...`. The
binary is ad hoc signed without hardened runtime, so an injected
`DYLD_INSERT_LIBRARIES` would be honored; `/usr/bin/env` is protected by
System Integrity Protection, which strips `DYLD_*`, and `-i` drops every
other variable. (The checker itself cannot see `DYLD_*`: the same
protection strips it from the checker's interpreter, so the launch line
is the control.) The plugin `looped_qwen38` 0.3.5 is installed from the pinned
`liblooped_qwen38.dylib` (receipt sha256 `065dbec0...f5f4d`, the pin);
the installed copy, its manifest and the plugin switch file are pinned
too, and the plugin directory is closed (an extra plugin refuses the
run).
`mlx-serve plugin check` passed with `com.apple.provenance` still set,
so no strip was done. `sysctl iogpu.wired_limit_mb=13800` was set (it
resets at reboot, so it is recorded per run).

**The pack.** `export_mlx_serve_pack.py` (the pinned one), run with
`--base-model` set to the Bonsai base, `--checkpoint
v3.1/ckpt_200.safetensors`, `--no-mtp` and `--num-passes 3`, writing to
its own directory. The export did not refuse the base: it maps 682
adapter tensors and writes `config.json` (`looped_qwen`: T=3,
`loop_cd_omega` 0.15, `mtp_pre_norm` false), `generation_config.json`
and the weight index. Every other entry is a symlink to the pinned base
and adapter files; S3 pins each link's target, so pointing
`loop_adapter.safetensors` at another checkpoint refuses the run. mlx-serve's plugin claims the pack: `looped_qwen38
(96 layers, 5120-dim, 2-bit affine)`, and the server log shows the
`v3.1 recurrent adapter: T=3, core=24..40, mtp=false, cd_omega=0.150,
hadamard_block=1024`.

**The load.** mlx-serve's memory preflight (it needs about 11.1 GB
free) refused the first loads: 10.51 GB available, then 10.85 GB after
the operator closed apps, and still short with `--no-vision` alone. With
`--no-vision --os-reserve-gib 1` (the OS reserve lowered from its
default 2 GiB, one eighth of RAM) the smoke load saw 11.98 GB and the
S2 run's load 11.34 GB: a thin margin. Neither flag changes the weights,
the context, T or MTP. The lower reserve does change what mlx-serve
sizes from free memory: the prefill chunk was sized down to 512 tokens
(from 8192) and the hot-cache budget to 0 MB. PLD (prompt-lookup
speculative decoding) is on by default (draft length 5,
`spec_exact: false`) and was on for this run. A short smoke prompt
("What is 2+3?") answered coherently, with separate reasoning.

**Amendment before any S6/S7 run (the operator, 2026-12-04): `--no-pld`
and `--prefill-chunk 512`.** The preregistration turned the MTP drafter
off; PLD is a different speculative path that mlx-serve enables on its
own, and S6/S7 run Arm 5 without it. The prefill chunk is pinned to 512
so it no longer moves with free memory. S2 below ran with PLD ON and the
chunk auto-sized (to 512): its ~6 tok/s decode was measured with PLD on
and is not an S6/S7 number. The pinned launch is now an exact argv
(`launch_argv` in the pins file); `scripts/rp8-arm-pin-check.sh` takes
the launch after `--` and refuses a launch that drops either flag or
changes the chunk (tested: no launch, no `--no-pld`, no
`--prefill-chunk`, chunk 1024 all refuse; the pinned argv passes).

Smoke check of the amended launch (2026-12-04): the pin check passed and
the server's startup args showed `pld=off`, but the memory preflight
refused the load (8.11 GB available, ~11.1 GB needed;
`iogpu.wired_limit_mb` was 0, so the operator's 13800 had reset). No
call was made and no tok/s exists under the amended flags yet. The load
and a valid call are owed once the host is prepared again, before S6.

**The S2 run.** Arm 2's pinned base GGUF plus `--lora <the file
above>`, otherwise the flags of §7.3 with `--load-mode mmap+mlock`.

- Fixture probe: 3/3 captures valid, each a `read` call with JSON
  object arguments, ending Completed. Usage 729 in / 56 out, thinking
  present (28 `reasoning_content` chunks in the first capture).
  Generation about 20.3 tokens/s, prompt reading about 205 tokens/s.
- Live probe: one `edit` call with
  `{"path":"notes.txt","old_string":"alpha","new_string":"beta"}`,
  ok:true, then a text answer, `stop_reason: completed`. The file ended
  correct (`beta`, `second line`). The model edited without reading
  first.
- Swap after the run: 1.86 GB used (one reading; Arm 4's thrash run
  read 3.8 GB). L-1 as in §2.

**Arm 6 PASSES S2** and is pinned at S3 as runnable. The two caveats
above stand and are recorded with its row: a Q4_K_M base, and a run
outside its training setup. The adapter adds about 116 MB to Arm 2's
footprint. Generation was about 20.3 tokens/s against Arm 2's about
22.0 on this engine, about 8% slower; one run each, not a measurement.

## §8 Arm 5 on mlx-serve, and the S6 fixes (2026-12-04)

**The engine and its setup (the operator's, before the run).**
mlx-serve 26.11.4 (MLX 0.32.5), installed with Homebrew from the
project's own tap (`ddalcu/mlx-serve` at `5c489840`). The formula
installs the upstream release tarball `mlx-serve-bin-macos-arm64.tar.gz`
(sha256 `2079e864...0832`, the formula's pin), not a source build: it
repoints the install names to `libexec/` and re-signs ad hoc, so the
installed digests differ from the tarball's. Binary sha256
`ecb1f64716aa6be66a2cc6471945161fafba7e28a755eb934c1235ec112c1a2d`. The
binary links `libllama`, `libmlx`, `libmlxc` and `libwebp` from
`libexec/` by absolute path (`libjaccl` and `libsharpyuv` through them)
and loads `mlx.metallib` from there. S3 pins every `libexec/` file and
the install prefix, and the checker refuses an unpinned file there or a
binary outside that prefix. It also requires the mlx-serve home it
checks to be the one mlx-serve reads, closes it (an extra plugin or a
`model-settings.json` refuses the run). The launch line is pinned too:
`/usr/bin/env -i HOME=... LOOPED_QWEN38_NUM_PASSES=3 <binary> ...`. The
binary is ad hoc signed without hardened runtime, so an injected
`DYLD_INSERT_LIBRARIES` would be honored; `/usr/bin/env` is protected by
System Integrity Protection, which strips `DYLD_*`, and `-i` drops every
other variable. (The checker itself cannot see `DYLD_*`: the same
protection strips it from the checker's interpreter, so the launch line
is the control.) The plugin `looped_qwen38` 0.3.5 is installed from the pinned
`liblooped_qwen38.dylib` (receipt sha256 `065dbec0...f5f4d`, the pin);
the installed copy, its manifest and the plugin switch file are pinned
too, and the plugin directory is closed (an extra plugin refuses the
run).
`mlx-serve plugin check` passed with `com.apple.provenance` still set,
so no strip was done. `sysctl iogpu.wired_limit_mb=13800` was set (it
resets at reboot, so it is recorded per run).

**The pack.** `export_mlx_serve_pack.py` (the pinned one), run with
`--base-model` set to the Bonsai base, `--checkpoint
v3.1/ckpt_200.safetensors`, `--no-mtp` and `--num-passes 3`, writing to
its own directory. The export did not refuse the base: it maps 682
adapter tensors and writes `config.json` (`looped_qwen`: T=3,
`loop_cd_omega` 0.15, `mtp_pre_norm` false), `generation_config.json`
and the weight index. Every other entry is a symlink to the pinned base
and adapter files; S3 pins each link's target, so pointing
`loop_adapter.safetensors` at another checkpoint refuses the run. mlx-serve's plugin claims the pack: `looped_qwen38
(96 layers, 5120-dim, 2-bit affine)`, and the server log shows the
`v3.1 recurrent adapter: T=3, core=24..40, mtp=false, cd_omega=0.150,
hadamard_block=1024`.

**The load.** mlx-serve's memory preflight (it needs about 11.1 GB
free) refused the first loads: 10.51 GB available, then 10.85 GB after
the operator closed apps, and still short with `--no-vision` alone. With
`--no-vision --os-reserve-gib 1` (the OS reserve lowered from its
default 2 GiB, one eighth of RAM) the smoke load saw 11.98 GB and the
S2 run's load 11.34 GB: a thin margin. Neither flag changes the weights,
the context, T or MTP. The lower reserve does change what mlx-serve
sizes from free memory: the prefill chunk was sized down to 512 tokens
(from 8192) and the hot-cache budget to 0 MB. PLD (prompt-lookup
speculative decoding) is on by default (draft length 5,
`spec_exact: false`) and was on for this run. A short smoke prompt
("What is 2+3?") answered coherently, with separate reasoning.

**Decided before S6 (the operator, 2026-12-04): `--no-pld`.** The
preregistration turned the MTP drafter off; PLD is a different
speculative path that mlx-serve enables on its own, and S6/S7 run Arm 5
without it. S2 above ran with PLD on; PLD changes how tokens are
proposed, not the weights. A smoke check of the pinned launch line with
`--no-pld` showed `pld=off` in the server's startup args but did not
load: the host had changed since S2 (`iogpu.wired_limit_mb` back at 0
after a reset, 8.24 GB available). The load check is owed with the
host prepared again. The prefill chunk (sized to 512 from free memory)
is not pinned; no decision was taken on it.

**The S2 run.** Flags: `LOOPED_QWEN38_NUM_PASSES=3 --host 127.0.0.1
--port 8080 --ctx-size 32768 --no-vision --os-reserve-gib 1
--reasoning-budget 4096` (the §7.3 budget), with the same request and
rule as §1.

- Fixture probe: 3/3 captures valid, each a `read` call with JSON object
  arguments, ending Completed. Parsed with the crate's parser.
- Live probe: `read`, then `edit` with
  `{"path":"notes.txt","old_string":"alpha","new_string":"beta"}`
  (ok:true), then a `read` to check, then a text answer,
  `stop_reason: completed`. The file ended correct (`beta line one`,
  `second line`). This is §4b's case, and it lands correctly on this
  branch because of the S6 fix below.
- Decode about 6 tokens/s, prefill about 40 tokens/s, 21
  `reasoning_content` chunks per capture. Swap after the run: 1.94 GB
  (one reading).

**Arm 5 PASSES S2** and is pinned at S3 as runnable.

**The S6 fixes for §4.** Each landed with a red test first: §4b, the
edit ladder's exact-substring rung (`55352fe4`); §4c, a call whose
arguments fail to assemble is kept as `{}`, refused without running,
and replayed as an empty object on all five wires (`3fa3aadf`); and the
§7.1 side finding, the closest-match refusal naming its own line
(`8f85a1d3`).
