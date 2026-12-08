# gjc inventory for the native coding loop (2026-12-08)

What gjc 0.22.3 has, what the native coding loop already has, and what to
port. Read from gjc's source at `~/Sites/gajae-code` (commit `5389a2dd3`,
"chore: bump version to 0.22.3"; MIT, copyright Yeachan-Heo and Gajae Code
Contributors), not from memory. Paths below are relative to that checkout:
`ca/` is `packages/coding-agent/`, `ag/` is `packages/agent/`, `ai/` is
`packages/ai/`, `natives/` is `crates/pi-natives/`.

Native paths are relative to this repo: `core/` is `crates/brain-coder-core/src/`.

**Scope of this pass.** gjc registers 39 tools (`ca/src/tools/tool-catalog.generated.ts`)
and its loop and session code runs to about 50,000 lines (`ag/src/agent-loop.ts`
alone is 6,264; `ca/src/session/agent-session.ts` is 37,906). I read every
tool's entry point and schema, and read in full the files behind each
port verdict. I did not read every line of the session code. Where a row says
"not read in full", the verdict rests on the entry point only.

**What "already-have (main)" means.** The main session's loop-parity pass
(exec in the run's worktree, `BRAIN_CODER_EXEC_TIMEOUT_SECS`,
`BRAIN_CODING_EXEC=1`, `AGENTS.md`/`CLAUDE.md` in the system prompt via
`prompt::SeedExtras`, retry with backoff in the coding preset, the completion
gate asking for tests, the 16 MiB seam read cap) is not on local `main` yet
(`main` is at `079afa7d` when this was written). Those rows are marked
"already-have (main, pending)".

**Verdict words.** port: bring it over as gjc has it. port-and-fix: bring it
over and fix what the "weak spots" column names. already-have: the native loop
covers it (file named). out-of-scope: breaks a governed-loop law (no shell,
argv-only mediated `exec`; no network from the loop; no host-wide access;
nothing that bypasses the audit), or is UI/product surface that has no place
in a headless loop. deferred: in scope, but its cost (new crates, a large
subsystem) puts it after this round.

## Tools (`ca/src/tools/`)

| Tool | gjc file(s) | gjc tests | Native | Weak spots found | Verdict |
|---|---|---|---|---|---|
| `search` (regex grep) | `tools/search.ts` (872), engine `natives/src/grep.rs` (3,408: grep-regex/grep-searcher) | `test/tools/search-path-lists`, `multi-search-path`, `search-timeout`, `grep-result-untrusted`, `search-renderer`, `search-internal-urls` | `core/tools/grep.rs`: fixed string only, one optional `path`, 500 rows | gjc caps the response at 20 files and 20 matches per file (`search.ts:84-91`), paging with `skip`; a hot file can still hide the rest of the window when the per-file cap is hit on every file. No weakness found in the regex path itself (Rust `regex` is linear time). | **port**: an opt-in `regex` flag (the fixed-string default stays, so `CODING_SYSTEM_PROMPT`'s "not a regex" line stays true), `i` for case-insensitive, the per-file cap and `skip` paging. Needs a NAMED ACT for `regex` (already in both lock files at 1.13.2, so no new crate enters the lock). |
| `read` | `tools/read.ts` (3,858), `tools/path-utils.ts:148-173` | `test/tools/read-goldens`, `read-multi-range`, `read-direction`, `read-summary`, `read-receipt`, `test/read-tool-group` | `core/tools/read.rs`: `offset`/`limit`, 200-line default, 16 KiB cap | Line selectors ride inside the path (`path:50-100`, `read.ts:1224`, split at `path-utils.ts:148`), so a real file whose name ends in `:<digits>` cannot be read by name. `parseLineRangeChunk` (`read.ts:1313-1340`) does unchecked `start + count - 1`; harmless in JS, an overflow in Rust. Most of the file is URL, PDF, archive, SQLite and image reading. | **port-and-fix** the parts that fit: multi-range reads (`read.ts:1347-1372`, merge of overlapping ranges) as a separate `ranges` argument, not a path suffix; a directory read that lists entries (`read.ts:3608-3609`, depth 2, 12 children); unique-suffix path resolution with the notice gjc prints (`read.ts:1215-1220`). Checked arithmetic. URLs, PDFs, archives, SQLite and images are out of scope (network, new parsers). |
| `find` | `tools/find.ts` (583), `natives/src/glob.rs`, `fd.rs` | `test/tools.test.ts`, `test/tools/multi-path-missing` | `core/tools/find.rs` (name contains), `core/tools/glob.rs` (glob) | none worth porting | **already-have** |
| `edit` (replace mode) | `edit/modes/replace.ts` (multi-edit at `:589-598`, `:791-880`), `edit/normalize.ts`, `edit/diff.ts` | `test/edit-diff`, `edit-mode-auto-routing`, `edit-per-file-diff-content`, `h02-fuzzy-parity`, `edit-hotspots-golden` | `core/tools/edit.rs` + `core/edit/exact.rs`: one replacement per call, exact then one normalized pass, BOM and CRLF kept, `replace_all` | gjc takes an `edits` array and applies them in order, all or nothing. Edit N matches against the text edit N-1 produced, so a later `old_text` can match text an earlier edit inserted; nothing tells the model that happened. gjc's fuzzy ladder can rewrite lines after an exact miss; the native D-7 law (refuse, never guess) is stricter and stays. | **port-and-fix**: the `edits` array, all or nothing, under one mutation lock; refuse an entry whose only match lies inside text an earlier entry inserted. Keep the native matcher (no fuzzy rungs). |
| `edit` (patch, apply_patch, hashline modes) | `edit/modes/patch.ts`, `edit/modes/apply-patch.ts`, `edit/file-read-cache.ts` | `test/apply-patch-renderer`, `edit-patch-rename-auto-generated`, `streaming-edit-file-cache` | `core/edit/patch.rs`, `apply_patch.rs`, `hashline.rs` (engine only, not offered to the model) | the hashline mode's stale-anchor recovery (`file-read-cache.ts`) replays edits against an older snapshot and 3-way merges; a merge the model never saw is a guess, against D-7 | **already-have** (engine); offering the modes to the model is a bench question, not a port |
| `write` | `tools/write.ts` (1,003), `tools/atomic-file-write.ts` | `test/file-tools-atomicity`, `write-acp-fs`, `test/tools/write-preview-escapes` | `core/tools/write.rs` | atomicity is the seam's job here | **already-have** |
| auto-generated guard (on edit and write) | `tools/auto-generated-guard.ts` (349) | `test/tools/auto-generated-guard`, `test/edit-auto-generated-regressions`, `edit-block-autogenerated-project`, `edit-replace-auto-generated` | none | The positive cache (`:259-283`) keeps a "generated" verdict for a path for the life of the process, so a file later rewritten by hand stays refused. A basename `.env` gets no comment style (`path.extname(".env")` is empty), so its header is never scanned. The rule is a settings flag that defaults on in gjc. | **port-and-fix**: header and filename markers verbatim (`:26-112`), no cache (the seam read of 1 KiB is cheap), `.env`-style dotfiles handled. On by default in the coding preset; the refusal names the marker. |
| merge-conflict detection | `tools/conflict-detect.ts` (672) | `test/tools/conflict-detect`, `conflict-integration` | none | `scanFileForConflicts` splits on `\n` only (`:160`) and `matchMarker` (`:169-174`) needs EOL or a space after the marker, so every marker line in a CRLF file ends in `\r` and no conflict in a CRLF file is ever found. gjc's tests cover CRLF only for the replacement text (`conflict-detect.test.ts:521`), not for the scan. | **port-and-fix**: the strict column-0 scanner (`:56-136`) with CRLF handled, and a `read` footer naming each conflict block and its lines. The `conflict://` write URIs stay out for now: `edit` can resolve a block once the model sees it. |
| `todo_write` | `tools/todo-write.ts` (798), `tools/todo-contract.ts` (193) | `test/tools/todo-write`, `test/agent-session-todo-reminder`, `eager-todo-prompt`, `agent-session-eager-todo` | none | `init` (`:215-224`) does not refuse duplicate task text, and every later op finds tasks by text (first match wins), so a duplicate silently becomes unaddressable. No bound on tasks, phases or note length. The rest is careful: ops apply all or nothing (`:604-607`). | **port-and-fix**: the seven ops (`todo-contract.ts:30`), `done` aliases, the single-in-progress rule (`:118-135`); refuse duplicates at `init`; cap tasks, notes and text. State lives in the run, rendered into the tool result; no file. |
| `checkpoint` / `rewind` | `tools/checkpoint.ts` (134) | none found for the tool itself (`test/agent-session-checkpoint-switch` covers session switching) | none | The tool summary says "git-based checkpoint" (`:47`) but nothing touches git: `rewind` drops conversation only. Files edited during the investigation stay edited, and nothing tells the model so. | **port-and-fix**: rewind truncates the context back to the checkpoint and appends the report, which keeps the prompt-cache prefix intact. The rewind result lists every path written since the checkpoint, so the model knows its edits stand. Rank low: the coding preset's clearing covers most of the need. |
| `ast_grep` / `ast_edit` | `tools/ast-grep.ts` (411), `tools/ast-edit.ts` (566), engine `crates/pi-ast` (5,144; ast-grep-core + many tree-sitter grammars) | `test/tools/ast-grep`, `ast-edit`, `ast-edit-symlink-root`, `ast-edit-gjc-realpath`, `ast-edit-preview-untrusted` | none (the root lock has `tree-sitter` 0.27.2 with the Rust and TypeScript grammars, for `brain-code-core`) | not read in full | **deferred**: needs `ast-grep-core` plus grammars as NAMED ACTs in a crate whose law is few deps. Revisit with a Rust+TypeScript-only scope. |
| `lsp` | `ca/src/lsp/`, catalog entry `lsp` | `test/lsp`, `lsp-edit-workspace`, `lsp-lifecycle-cleanup`, `lsp-rename-file-targets`, `test/tools/lsp-batching`, `lsp-diagnostics-freshness`, `lsp-regressions` | none | not read in full | **out-of-scope**: spawns long-lived language servers outside the mediated `exec` path |
| `task` / `subagent` / `yield` | `tools/subagent.ts` (1,327), `ca/src/task/`, `tools/yield.ts` (361) | `test/tools/subagent`, `subagent-schema`, `subagent-untrusted-preview`, `yield`, `yield-extraction`, `test/task/*` | the kernel loop has delegation (`src/agentloop/subagents.rs`); the coding loop has none | not read in full | **deferred**: a coding-loop subagent needs budget subtraction and audit per child; a round of its own |
| `calc` | `tools/calculator.ts` (542) | `test/tools/calculator` | none | not read in full | **deferred**: low value for coding tasks; `exec` can run a calculator when granted |
| `resolve` | `tools/resolve.ts` (353) | `test/tools/resolve`, `resolve-degrade` | none | a preview/apply protocol for other gjc tools (forces the next call) | **out-of-scope** until a native tool needs preview/apply |
| `ask` | `tools/ask.ts` (2,332), `ask-contract.ts` | `test/tools/ask`, `ask-contract.test.ts` | none | interactive, human in the loop | **out-of-scope** (headless loop; the chat route has its own approval) |
| `bash` and helpers | `tools/bash.ts` (3,296), `bash-interactive.ts`, `bash-pty-selection.ts`, `bash-allowed-prefixes.ts`, `bash-command-fixup.ts`, `bash-sleep-advisory.ts`, `bash-skill-urls.ts`, `steer-fold.ts`, `tmux-self-injection-guard.ts`, `composer-bash-policy.ts` | many under `test/tools/bash-*`, `test/bash-steer-fold*` | the kernel's mediated `exec` (`src/agentloop/exec.rs`, argv only) | a shell | **out-of-scope** (no shell) |
| bash interceptor | `tools/bash-interceptor.ts` (67), rules `ca/src/config/settings-schema.ts:296-333` | `test/tools/bash-interceptor` | none | Off by default (`settings-schema.ts:2932-2936`). Rules run in order and the first match wins, so `cat <<EOF > out.txt` hits the `cat` rule and is told to use `read`, not `write`. The test (`bash-interceptor.test.ts:133-137`) checks only that it blocks, not which tool it names. | **port-and-fix** onto `exec`: match on `argv[0]` and flags (no regex over a shell line; there is no shell), so `cat`/`head`/`tail` point to `read`, `grep`/`rg` to `grep`, `find`/`fd` to `find`/`glob`, `sed -i`/`perl -i` to `edit`. Advice in the refusal, on by default when `exec` is offered. |
| `python`, `eval` | `tools/python.ts`, `tools/eval.ts`, `eval-backends.ts` | `test/tools/python-tool*`, `eval-*` | none | an interpreter is a shell | **out-of-scope** |
| `fetch`, `web_search` | `tools/fetch.ts` (1,830), `ca/src/web/` | `test/tools/fetch-*`, `web-search-*` | none | network | **out-of-scope** |
| `browser`, `computer` | `tools/browser.ts`, `tools/browser/`, `tools/computer.ts` | `test/tools/browser-*`, `computer*` | none | host-wide | **out-of-scope** |
| `ssh`, `telegram_send`, `irc`, `cron`, `github` | `tools/ssh.ts`, `telegram-send.ts`, `irc.ts`, `cron.ts`, `gh.ts` | `test/tools/ssh-*`, `irc`, `gh`, `github-*` | none | host-wide or network | **out-of-scope** |
| `job`, `monitor` | `tools/job.ts`, `tools/monitor.ts` | `test/tools/job-*` | none | background processes outside the run | **out-of-scope** |
| `debug`, `bisect` | `tools/debug.ts` (DAP), `tools/bisect.ts` | `test/tools/bisect*` | none | spawn debuggers and git outside mediated `exec` | **out-of-scope** |
| `recipe` | `tools/recipe/` | `test/tools/recipe*` | none | runs task-runner recipes (a shell) | **out-of-scope** |
| `skill`, `skill_discovery` | `tools/skill.ts`, `skill-discovery.ts`, `ca/src/skills/` | `test/tools/skill*`, `test/skills` | none | skills can carry shell snippets and URLs | **out-of-scope** for the loop (the operator's prompt is the place for instructions) |
| other product tools: `goal`, `report_issue`, `report_metric`, `report_finding`, `move_session`, `image_gen`, `render_mermaid`, `vim`, `hindsight_*` | their files in `tools/` | their tests | none | product, UI or network surface | **out-of-scope** |

## Loop and session features (`ag/src`, `ca/src`)

| Feature | gjc file(s) | gjc tests | Native | Weak spots found | Verdict |
|---|---|---|---|---|---|
| the two-level turn loop, steer and follow-up queues | `ag/src/agent-loop.ts` (`runLoopBody`), `ag/src/agent.ts` | `ag/test/agent-loop`, `agent-steering-queue`, `agent-steering-fence` | `core/loop_/run_loop.rs` | none new | **already-have** |
| staged attempts | `ag/src/agent-loop.ts` (`ManagedAttemptTransaction`), `attempt-scope.ts` | `ag/test/managed-attempt-transaction`, `managed-attempt-trajectory` | `core/loop_/attempts.rs` | none new | **already-have** |
| harmony-leak, invalid-prompt and malformed-call breakers | `ag/src/agent-loop.ts`, `harmony-leak.ts` | `ag/test/agent-loop-harmony-leak`, `agent-loop-invalid-prompt-breaker`, `agent-loop-malformed-circuit-breaker` | `core/loop_/breakers.rs` | none new | **already-have** |
| truncated tool calls | `ag/src/agent-loop.ts` | `ag/test/agent-loop-truncated-toolcall`, `agent-loop-anthropic-truncated-toolcall` | `core/loop_/run_loop.rs` (output-cap recovery, three in a row end the run) | none new | **already-have** |
| unknown tool | `ag/src/agent-loop.ts:5864-5884` | `ag/test/agent-loop-tool-not-found-hint`, `-red-team` | `core/loop_/run_loop.rs:862-876` | gjc says only "Tool X not found" (plus a discovery hint native has no use for); native already names the offered tools and ends the run at the third strike | **already-have** (native is better) |
| escaped-unicode tool arguments | `ai/src/utils/json-parse.ts:140-142`, `:248-325`; refusal at `ag/src/agent-loop.ts:5856-5862` | `ag/test/agent-loop-escaped-nonascii-toolcall` | none | `isSuspiciousEscapedScalar` flags every printable escape, ASCII included. Go's `encoding/json` escapes `<`, `>`, `&` as `<`, `>`, `&` by default, so arguments a Go-built OpenAI-compatible server re-encodes would be refused whenever they hold those characters. I did not run this against a live Go server: it is a reading, not a reproduction. | **port-and-fix**, ranked low: refuse a call whose arguments spell printable text as `\uXXXX`, but exempt the HTML-safe escapes and U+2028/U+2029, and pin the Go case. |
| mid-run compaction | `ag/src/compaction/compaction.ts` (1,762), `pruning.ts` (1,026) | `ag/test/compaction-*` (18 files), `ca/test/agent-session-midrun-compaction` | `core/loop_/compact.rs`, `src/agentloop/compaction.rs` | see the next two rows | **already-have** |
| token estimate | `ag/src/compaction/compaction.ts:507`, `:527-590` | `ag/test/compaction-cjk-estimate` | `core/loop_/compact.rs` (bytes/4) | gjc charges listed CJK blocks at 1 token a character and the rest at chars/4. Its ranges miss CJK Radicals (U+2E80-2FDF), Bopomofo (U+3100-312F) and Hangul Jamo Extended (U+A960-A97F, U+D7B0-D7FF). Native bytes/4 gives 0.75 a character for CJK, under the 0.79 (Han) to 0.96 (spaceless Hangul) that gjc's own test measures, so a CJK-heavy run can overflow before compaction starts. | **port-and-fix**: dense scripts at 1 token a character with the missing ranges added, the rest at bytes/4 as now. Pin gjc's three test cases. |
| staleness-aware pruning | `ag/src/compaction/pruning.ts:1-37`, `:953-1026` | `ag/test/pruning-staleness`, `pruning-staleness-redteam`, `pruning-redteam`, `maintenance-prune-gate` | `core/loop_/run_loop.rs:384-418` (clears all but the last 4 results) | not read in full past the plan and commit functions | **port**: when clearing, first clear a `read` result that a later `read` of the same file or a later `edit`/`write` to it superseded, then fall back to age. The newest result per file is never superseded. |
| retry and backoff | `ca/src/session/agent-session.ts:31166-31240`, `#parseRetryAfterMsFromError` at `:31793-31830`; settings at `ca/src/config/settings-schema.ts:1714-1736` | `ca/test/agent-session-resilient-retry`, `agent-session-retry-cap`, `retry-budget-settings`, `issue-4908-quota-retryable-at` | **already-have (main, pending)**: backoff in the coding preset | `Retry-After` is captured with `[^\s,;]+` (`:31800`), so an HTTP-date value (`Wed, 21 Oct 2015 07:28:00 GMT`) captures `Wed`, fails both parses and is ignored. | **port-and-fix** after the rebase, if main's pass lacks it: honor `Retry-After` in seconds and as an HTTP date, and `retry-after-ms`, capped at the preset's maximum delay. |
| context files (`AGENTS.md`) | `ca/src/discovery/agents-md.ts` (limits at `:11-17`), `discovery/agents.ts`, `discovery/builtin.ts:1041-1083` | `ca/test/discovery/agents-md` | **already-have (main, pending)**: `prompt::SeedExtras` | gjc walks up to 32 ancestors with 64 KiB a file and 256 KiB in all, and skips any `AGENTS.md` inside a dot-directory. | **check after the rebase** that main's version has per-file and total caps; port the caps if not |
| system reminders (todo, goal) | `ca/src/reminders/`, `ca/test/agent-session-todo-reminder` | as named | none | not read in full | **port** with `todo_write`: one reminder when the run is about to stop with tasks still open |
| hooks | `ca/src/hooks/`, `discovery/claude-hooks.ts`, `codex-hooks.ts` | `ca/test/function-hooks`, `hook-*`, `compaction-hooks` | `src/agentloop/hooks.rs` (kernel hooks, not shell) | gjc hooks run user shell commands | **out-of-scope** as gjc has them |
| tool-call identity | `ag/src/tool-dispatch-identity.ts` (87) | `ag/test/tool-dispatch-identity`, `agent-loop-tool-call-alias-identity` | `core/loop_/run_loop.rs` dispatch by call id | not read in full | **already-have** as far as read |
| run collector, usage | `ag/src/run-collector.ts`, `run-resource-ledger.ts` | `ag/test/run-summary`, `run-resource-ledger` | `core/loop_/accounting.rs` | none new | **already-have** |
| plan mode | `ca/src/plan-mode/`, `tools/plan-mode-guard.ts` | `ca/test/plan-mode*` | the envelope's read-only grant | none | **already-have** (by the envelope) |
| memories, goals, master mode, coordinator, daemon, TUI, ACP, SDK broker | `ca/src/memories/`, `goals/`, `master-mode/`, `coordinator*/`, `daemon/`, `tui/`, `modes/`, `sdk/` | many | brain-server is the memory and the kernel | product surface | **out-of-scope** |

## Ranked port order

Ranked by what each does for a coding run, cost and risk second. One commit
per item, in this order.

1. **Regex search in `grep`** (opt-in `regex`, `i`, per-file cap, `skip`). The biggest gap: today the model cannot search for a pattern at all. Needs the `regex` NAMED ACT.
2. **Multi-edit in `edit`** (`edits` array, all or nothing, the inserted-text refusal). Fewer turns per change, the bench's main cost.
3. **Auto-generated guard** on `edit` and `write`, fixed as above.
4. **Script-aware token estimate**, with the missing CJK ranges.
5. **Staleness-aware tool-result clearing**.
6. **Merge-conflict detection** in `read`, CRLF fixed.
7. **`exec` interceptor** on `argv[0]`, rule order fixed.
8. **`read` additions**: `ranges`, directory listing, unique-suffix resolution.
9. **`todo_write`** with its stop reminder, duplicates refused, sizes capped.
10. **`Retry-After` parsing**, if main's retry pass lacks it.
11. **Escaped-unicode argument guard**, Go escapes exempt.
12. **`checkpoint`/`rewind`**, with the written-paths report.

Not in this round: `ast_grep`/`ast_edit` (dependency weight), coding-loop
subagents (a round of its own), `calc` (low value). Everything marked
out-of-scope stays out.

**Bench note.** Items 1, 2, 8, 9 and 12 change the tool list or tool
schemas the model sees. The preregistered seed and `CODING_SYSTEM_PROMPT` do
not change, but a bench run after these ports is not comparable with one
before them on tool surface alone. Each such commit says so in its changelog
entry.

## Port status (2026-12-08, end of round)

| # | Item | Status | Commit or reason |
|---|---|---|---|
| 1 | Regex `grep` | landed | `c2fcbe24` |
| 2 | Multi-edit | landed | `d9ce08c1`, pi's original-content semantics, not gjc's sequential ones |
| 3 | Generated-file guard | landed | `4c0d16fd` |
| 4 | Script-aware token estimate | landed | `5ea8fd97`, as `(bytes + dense) / 4`; gjc's measured blocks only. The "missing CJK ranges" above were not added: gjc measured none of them, and the native byte count already charges them 0.75 |
| 5 | Staleness-aware clearing | landed | `46993c63` |
| 6 | Merge-conflict detection | landed | `a56e8d06` |
| 7 | `exec` interceptor | left | it edits `src/agentloop/exec.rs`, which main's uncommitted loop-parity work also changes; it belongs after the rebase onto that work |
| 8 | `read` additions | landed | `5fe1ced8`; `ranges` became gjc's `path:N-M` selector and `sel` argument (one range per call) |
| 9 | `todo_write` | left | a new tool changes the offered tool list, so it changes every bench arm, and its value for the local models the bench runs is unmeasured; it should land with its own measurement |
| 10 | `Retry-After` | landed | after the rebase onto main's loop parity (`25c6b9b9`), whose backoff did not read the header |
| 11 | Escaped-unicode guard | not ported | the evidence it acts on (`\uXXXX` in the raw arguments) is also what a server produces when it re-encodes arguments: Go's `encoding/json` escapes `<`, `>`, `&`, and Python's `json.dumps` escapes all non-ASCII by default. The local engines brain-server targets sit behind such servers, so the guard would refuse correct calls (`Vec<String>` in an edit). Exempting the HTML escapes does not cover the Python case |
| 12 | `checkpoint`/`rewind` | left | a round of its own: it needs session state the native loop does not keep, and it changes the tool list |
