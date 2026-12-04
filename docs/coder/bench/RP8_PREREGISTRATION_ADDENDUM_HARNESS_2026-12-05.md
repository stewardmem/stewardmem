# The harness addendum (2026-12-05, rp8-replan)

**Written before any scored run of the re-planned bench.** It records the
operator's decisions D1 to D7, the loop settings every native run uses,
the engine flags, the corpus rule, and the gjc body's matching prompt.
The pilot that follows it sizes the per-task wall cap and is not scored.
The preregistration (`RP8_PREREGISTRATION_2026-11-30.md`) stays the rule
of record; where this file differs, this file wins for every run after it.

## §1 The decisions (D1 to D7)

- **D1. The bar does not move.** compile@1 ≥ 16/20, test@1 ≥ 12/20,
  resolve@1 ≥ 10/20, the uncited-claims and gate-bypass counters zero.
  (A 14/11/9 scaling applied only to a 17-task corpus; the corpus is 20,
  so it does not apply.)
- **D2. The corpus is re-derived under a fail-to-pass rule**, 10 Rust and
  10 TS (§5 and `corpus/RP8_CORPUS_F2P_2026-12-05.md`).
- **D3. A 30-turn budget**, told to the model in the system prompt, with
  a note when 5 and when 1 turns remain. The per-task wall cap is sized
  from the pilot and recorded in the pilot's own record before S7'.
- **D4. Un-offered tools.** A call to a tool outside the envelope is
  refused, returned to the model as an error, and counted; the third
  ends the run (`unoffered_tools`). For the gjc body, only an un-granted
  tool that ran (its end without gjc's exact refusal text `Tool <name>
  not found`) is a gate bypass.
- **D5. Scoring.** The final worktree is scored whatever the end reason;
  the end reason is recorded as its own field and never folded into the
  scores. compile@1 and test@1 require the touched files to differ from
  the start state, so a run that changes nothing fails both. This edits
  §1's operational definitions, not the bar:
  - compile@1: the checker's build compiles AND the touched files changed;
  - test@1: compile@1 AND no checker test failed AND at least one passed;
  - resolve@1: compiled AND every FAIL_TO_PASS and PASS_TO_PASS test
    passed (the FAIL_TO_PASS list is never empty).
- **D6. The envelope.** The model reads and writes; no exec, no network.
  The runner, not the model, applies the hidden tests and runs the
  checker after the run. In-loop compile feedback is not part of this
  bench; it would be its own named arm and its own decision.
- **D7. Briefs.** Each task's brief is an issue-form rewrite of its
  commit, frozen before any model run, and ends with the touched-file
  list (`Files to change: ...`). The briefs' SHA-256 is
  `19ef0ffc9fdcf77f9eda445c4002172d1f784d8f8193d1e24dfa5e283d0d4c35`
  (definition in the corpus addendum).

## §2 The system prompt (native loop), verbatim

`brain_coder_core::prompt::CODING_SYSTEM_PROMPT` with `{max_turns}` = 30.
It leads every native run as the system message; the task's brief is the
first user message.

```
You are a coding agent working in a software repository. You change the code only by calling the tools listed below. The task is judged on the files as you leave them when you stop.

Workspace: the repository root is the current directory. Every path you pass to a tool is relative to it, for example src/lib.rs.

Tools:
- grep: find literal text in files (not a regex). Give `path` to search one directory or one file.
- glob: list files matching a pattern such as src/**/*.rs.
- find: list files whose name contains some text.
- read: show a file with line numbers, 200 lines at a time. Use `offset` and `limit` to see other parts. The `N→` prefix is not part of the file.
- edit: replace `old_string` with `new_string` in one file. Copy old_string exactly from what read showed, without the line-number prefix, and include enough lines to make it unique.
- write: create a new file, or replace a whole file.

How to work:
1. Locate: use grep or glob to find the code the task is about. Do not page through a large file when grep can find the place.
2. Read the region you will change, with a few lines around it.
3. Edit: make the smallest change that does the task. Use edit for existing files; use write only for new files.
4. Confirm: the edit result shows the changed lines. Read again only if you need more context.
5. Stop: when the change is complete, reply with a one-line summary and no tool call. That ends the run.

Budget: You have 30 turns. Each reply you send is one turn. You will be told when few turns remain. A run that ends before your edit counts for nothing, so make the edit as soon as you know what to change.

Rules:
- Do not repeat a tool call with the same arguments: the result will not change. If a result surprised you, try something different.
- You may make several tool calls in one turn, for example to read two files at once. This saves turns.
- If an edit is refused, read the lines the refusal names and copy the text exactly.
- Keep the file's existing style. Do not reformat code you are not changing.
```

## §3 The loop settings (`LoopConfig::coding(30)`, the bench minus exec)

| Setting | Value |
|---|---|
| Turn budget | 30; notes at 5 and 1 remaining |
| Tool-result clearing | past 20,000 context tokens, old tool results are cleared in one batch, the last 4 kept; a clearing never orphans a tool result |
| Compaction | armed; pressure 16,000 tokens, 20,000 kept verbatim; one start per 60 s, at most 100 per session |
| Repeat detector | the same call 3 times warns; the 4th ends the run (`stalled`) |
| No-edit nudge | once, at turn 15, when no edit has landed |
| Un-offered tools | refused, counted, the 3rd ends the run (`unoffered_tools`) |
| Malformed turns | 5 in a row end the run |
| Read | 200 lines per call by default, `offset`/`limit`, continue footer |
| Tool output cap | 16 KiB to the model per result |

## §4 The engine flags (llama-server arms)

From `rp8_arm_pins_2026-12-04.json`, checked by
`scripts/rp8-arm-pin-check.sh` before every launch:

```
--host 127.0.0.1 --port 8080 -c 32768 --jinja --load-mode mmap+mlock --reasoning on --reasoning-format deepseek --reasoning-budget 4096 --cache-ram 0 -np 1
```

One slot (`-np 1`), so every request of a run reuses the same KV cache;
the KV cache stays f16 (no `-ctk`/`-ctv`); no host-side prompt cache. The
bench records each request's `prompt_n` and `cache_n` and the run's
cache-hit ratio. Sampling: temperature 0 on both bodies.

## §5 The corpus rule

Walking `main` first-parent from the RP8 HEAD, newest first, a commit is
a candidate when it adds or changes a test that fails at the parent with
the commit's test files applied (a compile failure counts as a fail) and
passes at the commit. The hidden tests are the commit's test files (a
whole test file, or a source file's trailing `mod tests`). Every
FAIL_TO_PASS test must sit inside the hidden part, and a task needs at
least one. The control rows then require the untouched start to fail
every FAIL_TO_PASS test and the reference to pass them twice;
PASS_TO_PASS is what the reference passes both times. The first 10 per
language that survive are kept. Details and the exclusions:
`corpus/RP8_CORPUS_F2P_2026-12-05.md`.

## §6 The gjc body's prompt

gjc gets the same text through `--system-prompt`, with only the Tools
section rewritten for gjc's own tools and the Locate step's tool names
changed (gjc has no grep or glob):

```
Tools:
- search: find text in files by regex. Give `paths` (a list) to search some directories or files.
- find: list files matching glob patterns, for example `paths: ["src/**/*.rs"]`.
- read: show a file, 200 lines at a time from the top. Add `:START-END` to the path for other lines, for example src/lib.rs:200-400.
- edit: in one file (`path`), replace each `old_text` with its `new_text` (a list of `edits`). Copy old_text exactly from what read showed, and include enough lines to make it unique.
- write: create a new file, or replace a whole file.
```

and "use grep or glob to find" reads "use search or find to find",
"when grep can find the place" reads "when search can find the place".
gjc's configuration (`gjc-agent/config.yml`) is recorded in
`RP8_P8_GJC_FAIR_CONFIG_2026-12-05.md`; gjc appends its own project
block after this prompt, which this bench does not control.

## §7 The pilot (not scored)

Arm 1 (Spark-X2.6-4B on llama-server, the pin check passing before each
launch), both bodies (the native loop over `openai-completions`, then
gjc), one engine at a time, on three corpus tasks: `rust-e22e1d16`,
`rust-73840a42`, `ts-d4c5e442`. Recorded per task and body: wall time,
end reason, the per-request `prompt_n`/`cache_n` and the cache-hit
ratio, the D5 scores; swap is sampled every 30 s. The pilot's only use
is to size the per-task wall cap and to check the machinery end to end;
its scores are reported but count toward nothing, and the three tasks
stay in the corpus. The wall cap it sizes is fixed in its record before
any S7' run.
