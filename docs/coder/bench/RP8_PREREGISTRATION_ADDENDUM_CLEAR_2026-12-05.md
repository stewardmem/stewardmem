# The clearing addendum (2026-12-05, rp8-replan)

**Written and committed before any scored run.** It amends one row of the
loop settings, as already amended by the pre-S7' addendum
(`RP8_PREREGISTRATION_ADDENDUM_PRE_S7P_2026-12-05.md` §3), on the
operator's decision. Everything else stands. Where this file differs
from the earlier ones, this file wins for every run after it.

## §1 Clearing fires later and re-arms after more growth

**Was:** past 20,000 estimated tokens, the last 4 tool results kept; the
next batch waits until the estimate is 4,000 tokens past the size the
last batch left.

**Now:** past 24,000 estimated tokens, the last 4 tool results kept; the
next batch waits until the estimate is 8,000 tokens past the size the
last batch left. A clearing still never orphans a tool result, and a
context that shrinks still lowers the floor.

**Why:** the pilot record (`RP8_S6P_PILOT_2026-12-05.md`, the pre-S7'
rerun and the prefix probe) shows that every batch makes the engine
re-read the prompt from an earlier prompt end. The models these arms
serve (sliding-window or linear-attention layers) cannot reuse a cache
past an edit, on llama.cpp and on mlx-serve alike. In the rerun, four
batches cost 61 s of re-reading in a 1,179 s run. Fewer batches cost
less. 24,000 leaves room on the 32,768-token window for one turn's
reasoning (4,096) and one capped tool result (16 KiB); if a request still
overflows, the armed overflow compaction handles it as before.

## §2 The amended row

| Setting | Value |
|---|---|
| Tool-result clearing | past 24,000 estimated context tokens (bytes/4), old tool results are cleared in one batch, the last 4 kept; the next batch waits until the estimate is 8,000 tokens past the size the last one left; a clearing never orphans a tool result |

## §3 The check before S7'

`rust-e22e1d16` is rerun once more on the native body only, not scored,
and its cache reuse and re-read time are recorded in the pilot record
next to the 0.762 of the pre-S7' rerun. It changes no value above.
