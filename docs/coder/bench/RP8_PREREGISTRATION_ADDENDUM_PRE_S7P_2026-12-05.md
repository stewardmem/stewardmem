# The pre-S7' addendum (2026-12-05, rp8-replan)

**Written and committed before any scored run.** It amends two values in
the harness addendum (`RP8_PREREGISTRATION_ADDENDUM_HARNESS_2026-12-05.md`
§3), on the operator's decision after the S6' pilot
(`RP8_S6P_PILOT_2026-12-05.md`). Everything else in that addendum stands.
Where this file differs from it, this file wins for every run after it.

## §1 Tool-result clearing re-arms only after growth

**Was:** past 20,000 context tokens, old tool results are cleared in one
batch, the last 4 kept.

**Now:** the same batch (past 20,000 estimated tokens, the last 4 tool
results kept, a clearing never orphans a tool result), plus a re-arm
rule. After a batch, the next one fires only when the estimate exceeds
the size that batch left plus 4,000 tokens, and is still over 20,000.
Until then the prompt stays stable, even when the kept results alone hold
the estimate above 20,000. If the context shrinks below the size the last
batch left (compaction), that smaller size becomes the new floor.

**Why:** in the pilot the clearing fired on every turn once the 4 kept
results alone stayed above 20,000, and each firing stubbed a result a
few thousand tokens into the prompt. The engine then kept only that much
of its cache: in `rust-e22e1d16` the last 8 requests each reused 2,772
cached tokens, and in `rust-73840a42` requests 23 to 29 each reused
2,637. The rule makes clearing fire in rare batches, as intended.

## §2 The native body has a wall cap

**Was:** the native body is bounded by its 30 turns only; the 3,600 s cap
(pilot record) was enforced for gjc alone.

**Now:** both bodies carry the same per-task cap, 3,600 s. The native
loop checks it at each turn start, so a run can overrun it by at most
one turn; it then ends with the end reason `wall_cap`. The final
workspace is scored per D5 like any other end. gjc keeps enforcing the
cap through its envelope, unchanged.

## §3 The amended rows of the loop settings

| Setting | Value |
|---|---|
| Tool-result clearing | past 20,000 context tokens, old tool results are cleared in one batch, the last 4 kept; the next batch waits until the estimate is 4,000 tokens past the size the last one left; a clearing never orphans a tool result |
| Wall cap | 3,600 s per task, both bodies; native checks at turn start and ends `wall_cap`; scored per D5 |

## §4 The check before S7'

One pilot task (`rust-e22e1d16`) is rerun on the native body only, not
scored, to confirm that cache reuse holds late in the run. Its result is
recorded in the pilot record. It does not change any value above.
