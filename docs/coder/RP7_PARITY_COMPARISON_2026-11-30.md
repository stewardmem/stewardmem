# RP7 — the headless parity comparison record (B1's gate)

**Date:** 2026-11-30 · **Status:** the RECORDED COMPARISON the RP7 plan
names — parity evidence for the operator's switchover decision, NOT a
pass/fail gate.

## The comparison's shape

`gjc --print "<brief>"` vs `brain coder print "<brief>"` on the SAME
brief (read one file from the workspace, answer from it), same
workspace, `--mode json` on both sides, the event streams and exit
codes compared.

## What ran

- `brain coder print`: RAN. The scripted two-run brief (read
  hello.txt, answer from it) completes with `exit 0`; the event stream
  carries turn_start / text deltas / tool_execution_{start,update,end}
  / turn_end / agent_end{completed}; the write-path pins and the
  seam-level RP7 pins (`tests/coder_executor_pins.rs` rp7_*) hold. The
  live arm met a real provider over the wire (the loopback SSE soak,
  `the_live_loop_soak_runs_real_sse_through_the_one_http_stack`): two
  REAL runs, usage folded from the wire, the tool effect landed.

- `gjc --print`: DID NOT RUN. The `gjc` binary is ABSENT on this
  machine (`which gjc` → not found; no gjc checkout under ~/Sites).
  The T1 bridge's side of the comparison awaits a gjc-available
  environment. Recorded as the honest gap it is; RP8's bench close
  (the preregistered 20-task gate, paired sign test vs the T1
  baseline) needs the same gjc presence — the bench arms are
  scripted-vs-live THROUGH THE NATIVE LOOP, so RP8 can proceed without
  gjc; the T1-side parity columns of the switchover record cannot.

## The contract the comparison will check when gjc is available

1. Both sides complete the same brief with the file read through
   their own containment (gjc: ambient + approval prompts; native:
   the rooted seam + the envelope).
2. Exit codes: native 0/78/1 per `print.rs`; gjc's own headless
   codes — mapped, not assumed.
3. Event streams: comparable content (a read, an answer), different
   vocabularies (the ported names vs gjc's own); the comparison is a
   RECORD, not a byte-diff.
