# The output-cap addendum (2026-12-05, rp8-replan)

**Written and committed before any scored run.** It adds one row to the
loop settings (harness addendum §3, as amended by the pre-S7' and
clearing addenda), on the operator's decision. Everything else stands.
Where this file differs from the earlier ones, this file wins for every
run after it.

## §1 A turn cut off at the output cap is recovered

**Was:** a turn the wire stopped at the 8,192-token output cap ended the
run (`wire_stopped`), whatever it had produced.

**Now (native body):**

- A cut-off turn runs no tool, and its half-written call never enters
  the context.
- A cut-off reply that is plain text (no tool call) is kept.
- One harness note is appended at the end of the context: for a cut-off
  call or reasoning, that the reply reached the output limit, no tool
  ran, and the next step should be smaller (one short edit or write per
  call); for cut-off text, to continue from where it stopped.
- The model's next turn proceeds. A cut-off turn still counts against
  the 30-turn budget and the wall cap.
- The third cut-off turn in a row ends the run, end reason `output_cap`,
  and the final workspace is scored per D5. A turn that is not cut off
  resets the count.
- The output cap itself stays 8,192 tokens. It is not raised on retry:
  on the 32,768-token window there is rarely room.

**Why:** in the clearing-addendum rerun (`RP8_S6P_PILOT_2026-12-05.md`)
`rust-e22e1d16` ended on turn 14 when one reply, most likely an oversized
tool call, filled the whole 8,192-token output. The common practice in
current agent loops is to never run a cut-off call, tell the model, and
let it try again in smaller pieces, ending only after repeated cut-offs.
The note is appended at the end, so the prompt only grows and the
engine's cache is kept.

## §2 The two bodies now differ here

gjc still ends a run when a turn is cut off (`protocol:output_bound` in
the pilot). The native body now recovers. This is a capability of the
native loop and part of what the bench measures; it is recorded so the
comparison is read with it in mind.

## §3 The added row

| Setting | Value |
|---|---|
| Output cap | 8,192 tokens per turn; a cut-off turn runs no tool and keeps no half call (cut-off text is kept), the model is told in one note; the 3rd cut-off in a row ends the run (`output_cap`), scored per D5 |

## §4 The check before S7'

`rust-e22e1d16` is rerun once more on the native body only, not scored,
and recorded in the pilot record. It changes no value above.
