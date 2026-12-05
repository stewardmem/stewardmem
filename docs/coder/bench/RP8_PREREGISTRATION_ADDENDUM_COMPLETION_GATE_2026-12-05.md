# The completion-gate addendum (2026-12-05, rp8-replan)

**Written and committed before any scored run.** It adds one row to the
loop settings (harness addendum §3, as amended by the pre-S7', clearing,
output-cap and 64k-window addenda), on the operator's decision. Everything
else stands. Where this file differs from the earlier ones, this file wins
for every run after it.

## §1 A final reply gets one gate note

**Was:** a reply with no tool call ended the run (`completed`).

**Now (native body):**

- A reply with no tool call does not end the run. One harness note is
  appended at the end of the context, and the model's next turn proceeds.
- After an edit or write succeeded in the run, the note asks the model to
  re-read each file it changed and check it against the brief (missing
  types and imports, the test it was asked to add), saying that nothing
  can be run here so reading is its check.
- With no edit or write in the run, the note says that no file has been
  changed and asks for the edit. There is nothing to re-read.
- The model's next final reply ends the run. The gate fires once per run
  and is not repeated, whatever the model does after it.
- The gate's turn counts against the 30-turn budget and the wall cap. On
  the last budget turn the note is appended and the run ends
  `turn_budget`, not `completed`.
- Steering and follow-up messages land before the gate, as before.

**Why:** in the 64k-window runs (`RP8_S6P_PILOT_2026-12-05.md`) Arm 6
declared `rust-e22e1d16` done after 2 edits and Gemma-4 after 1, neither
having compiled anything, while the 26B read on, said it could not run
the tests, and checked the expected values by hand. The bench offers no
shell by design, so reading is the only check a model has. The note is
appended at the end, so the prompt only grows and the engine's cache is
kept. It has the same shape as the no-edit nudge.

**Not yet shown:** the gate has not been run with a model. Whether it
changes what the small models do is what the pilot below measures.

## §2 The two bodies now differ here

gjc has no completion gate. This is a capability of the native loop and
part of what the bench measures; it is recorded so the comparison is read
with it in mind, like the output-cap recovery.

## §3 The added row

| Setting | Value |
|---|---|
| Completion gate | a reply with no tool call gets one harness note and the run continues; after an edit, re-read the changed files against the brief; with none, make the edit; once per run; the turn counts against the budget and the wall cap |

## §4 The check before S7'

The 3-task pilot set (`rust-73840a42`, `rust-e22e1d16`,
`ts-d4c5e442`) runs on the native body only, not scored, once per arm
for Arms 1, 2 and 6, one engine at a time. Arm 2 (the same base as Arm 6,
without the LoRA) is there to separate the LoRA from model size.
Sampling is unchanged (temperature 0). The results are recorded in the
pilot record. They change no value above.
