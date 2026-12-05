# The 64k-window addendum (2026-12-05, rp8-replan)

**Written and committed before any scored run.** It amends the engine
flags (harness addendum §4) and the clearing row (as amended by the
clearing addendum), on the operator's decision. Everything else stands.
Where this file differs from the earlier ones, this file wins for every
run after it.

## §1 The window is 64k for the llama-server arms

**Was:** `-c 32768` for every llama-server arm.

**Now:** `-c 65536` for Arms 1, 2 and 6 (the pins' third run-flags
amendment). gjc is told `contextWindow: 65536` for each model it serves;
its compaction then fires at 55,706 by its own rule (the window less 15%
of it). Arm 5 keeps its pinned mlx-serve launch at 32,768.

**Why:** measured by launch on the 16 GB host (GPU wired limit 13.8 GB),
f16 KV for the full-attention layers costs Arm 1 about 36 KB a token and
Arm 6 about 32 KB. At 131k, Arm 6 took about 10 GB and pushed swap up by
1 GB at launch, too close. At 64k both arms fit with room (about 2.4 GB
and 2 GB of KV).

## §2 The clearing estimate counts what the engine reads

**Was:** bytes/4 of the stored context.

**Now:** the larger of bytes/4 of the context with stored reasoning left
out, and the engine's own prompt count at the last request (input plus
cache read and write) plus bytes/4 of what came after.

**Why:** the stored context keeps every turn's reasoning, which the
completions wire never sends back. In the output-cap rerun a batch fired
when the engine's prompt was about 11,000 tokens against a 24,000
threshold. With the engine's count, the threshold means what it says.

## §3 The amended clearing row

| Setting | Value |
|---|---|
| Tool-result clearing | past 52,000 tokens by the estimate in §2 (the 64k window less one full reply and one capped tool result), old tool results are cleared in one batch, the last 4 kept; the next batch waits until the estimate is 8,000 tokens past the size the last one left; a clearing never orphans a tool result |

## §4 The checks before S7'

`rust-e22e1d16` is rerun on the native body, not scored, on Arm 1 and
on Arm 6, and recorded in the pilot record. They change no value above.
