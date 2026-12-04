# rp8-replan P8: gjc's fair configuration (2026-12-05)

Before any scored S7 prime run, the gjc body is set up so that it and the
native loop differ in their loops, not in what the model is told or in
the size of what it reads. One change per row; each was checked against
gjc 0.22.3 (`gjc config get` with a scratch copy of the agent directory,
then the wire capture below).

| Setting | Was | Now | Why |
|---|---|---|---|
| `edit.mode` | auto (routes by model family) | `replace` | old-text/new-text replacement, the native edit tool's shape |
| `read.truncation` | last | `head` | a bare read keeps the first lines, as the native read does |
| `read.defaultLimit` | 300 | 200 | the native read's 200-line window |
| `read.receiptBudgetLines` | 50 | 200 | a bare read shows 200 lines, as the native read does |
| `read.receiptBudgetBytes` | 10 KiB | 16 KiB | the native loop's 16 KiB result cap |
| `read.summarize.enabled` | true | false | a read returns the file's text, not a structural outline |
| `compaction.keepRecentTokens` | 20000 | 8192 | a compaction at 24,576 tokens has older material to summarize |
| `temperature` | -1 (server default) | 0 | the native loop sends 0.0 |
| system prompt | gjc's own | the native coding prompt via `--system-prompt` | the same framing, budget and rules for both bodies |
| turn cap | 6 | 30 | the bench envelope's budget, both bodies |

The settings live in `docs/coder/bench/gjc-agent/config.yml`. A run copies
that directory to a scratch path and points `GJC_CODING_AGENT_DIR` there:
gjc writes its databases into the agent directory and rewrites
`config.yml` (comments dropped, `configSchemaVersion` added), so it must
never run against the tracked copy.

## The system prompt

The executor passes `--system-prompt` with inline text (gjc reads a value
without a newline as a file path, so the value always carries one). gjc
replaces only the lead part of its prompt with it.

The gjc arm's prompt is the native prompt word for word except its tool
list and its "Locate" step, which name gjc's tools: gjc offers `search`
(a regex search over `paths`) and `find` (glob patterns), not `grep` and
`glob`; its read takes `path:START-END`; its edit takes `path` and a list
of `old_text`/`new_text` edits. Naming a tool the body does not offer
would send the model to refused calls. A unit test holds the head, the
budget and the rules equal to the native text and the tool list equal to
the offered tools.

## Checked on the wire

gjc ran through the bench's gjc arm against a stand-in server on
127.0.0.1:8080 that records each request and answers "done" (no model).
The first request carried:

- `temperature` 0, `max_tokens` 8192, `stream` true;
- tools `edit, find, read, search, write` (the envelope's grant);
- the system message opening with the coding prompt above, with "You
  have 30 turns.".

A second capture ran the gjc arm on a full-worktree TS task (the repo's
`AGENTS.md` present in the worktree): the system message carried no
`<context>` or `<dir-context>` block, so the repo's agent instructions
do not reach gjc's model. That no-op run scored compile, test and resolve
false (no touched file changed), as D5 intends.

## Known differences that remain

- gjc appends its own `[PROJECT]` block after the prompt: the host's OS
  and CPU, and a `<critical>` list that includes "verify the effect ...
  run the specific test, command, or scenario". The block is fixed in
  gjc's template with no setting; with no exec granted, the model cannot
  follow that line. Recorded, not changed.
- gjc adds a user-side `<system-reminder>` with the workspace tree, the
  date and the working directory before the task.
- gjc's events carry no per-request cache split; the pilot reads gjc's
  cache use from the engine's log.
