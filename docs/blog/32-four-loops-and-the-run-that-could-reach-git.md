# Four loops, and the run that could reach git

*2026-12-08. v1.29.52 lets you ask the chat to change code in one of your
projects, watch the model work, and approve the change before a byte touches
your checkout. Getting there meant auditing every agent loop in the server.
The worst finding was a coding run that could make the kernel run a command
of its choosing through git. This is what the loops are, how a coding run
works now, and what we changed to trust it.*

## What an agent loop is

An agent loop lets a model take more than one step. It asks the model, runs
the tools the model asked for, feeds the results back, and asks again, until
the model stops or a limit stops it. The loop is where a model stops being a
text box and starts touching things, so it is where the guarantees have to
live.

This server has four of them.

| Loop | What it does | Who can start it |
|---|---|---|
| The kernel loop | Runs a troubleshooting case step by step. On that route it has no tools and no file or process access: the model can only answer. | `POST /workflow/cases/{id}/gdl` |
| GDL cases | The case runner on top of the kernel loop: one ticket, one run, findings filed for a person to review. | the same route |
| The native coding loop | Reads and edits files in one directory: `read`, `glob`, `find`, `grep`, `write`, `edit`. | the chat, and the `brain coder` CLI |
| gjc | A second coding agent, run as a child process so the bench can compare it with ours. | the bench only |

Two rules hold across all four. Every loop writes to the same hash-chained
audit log. And none of them can publish to memory or write to a project on
its own: the kernel loop proposes, and a coding run's change waits for a
person.

## How a coding run works

You type "fix the parser in garden-log so it ignores comments" into the chat.

**1. The kernel decides what kind of message it is, without a model.** A small
pure function reads the message. It looks for one of fourteen fixed verbs
(fix, add, change, rename and so on) and no question marker, and for the name
of a project the operator registered. "How do I fix a leaking tap?" is a
question. "Fix the parser in garden-log" is a coding request for garden-log.
If it guesses wrong, the worst case is a memory answer to a coding request,
never a file edit in answer to a question. That asymmetry is the point.

**2. The run happens in a copy.** The kernel cuts a detached git worktree of
the project and runs the native loop there. The envelope is read and write in
that copy, no shell, no network, 30 turns and one hour. One run per project
and two in all; a third gets a named `429`.

**3. You watch it.** The chat streams the model's text, each tool call with
its arguments (cut to 2,000 characters and sanitized), each tool's result,
and the diff. A tool's output only ever shows up as a tool result. Before
this release it reached the chat as `delta` text, as if the model had said it.

**4. Nothing lands until you say yes.** The run's changes become a pending
change set with a digest. Approving sends that digest back. The kernel then
checks four things again before writing. The project is still registered. The
copy still digests to what you were shown. The file list is exactly the run's.
And no file in your checkout changed since the run started. Any miss refuses
by name and writes nothing. The writes and one audit row per file share a
transaction, and a failure puts back every file already written.

I ran this end to end against a real local model on llama.cpp's server, with
a test kernel and a small Rust project. The run took 78 seconds and 8 tool
calls. The diff in the checkout after approval hashed to exactly the digest
I had approved. The project's tests passed, including one the model wrote,
and the audit chain verified. That run also found three bugs, which this
release fixes. One: the end-of-run event said 0 tokens. Two: the tool calls
carried no arguments. Three: tool output was dressed as the model's speech.

## The run that could reach git

Then we audited every loop, layer by layer. The worst finding was in the
copy itself.

A git worktree has a `.git` *file*, not a directory: one line pointing at
the real repository. The coding loop can write any file in its workspace.
So a run could rewrite that one line to point at a repository it had built
itself, with a `core.fsmonitor` setting in its config. When the run ended,
the kernel ran `git add -A` in the worktree to file the change set, and git
dutifully read the run's config and executed its fsmonitor command. The same
happened again at approval. A model-written file turned into a command run by
the server.

We reproduced it against real git before touching the code. Two fixes, either
of which would have been enough. The workspace now refuses any path with a
`.git` component, so the loop cannot write it. And the kernel's own git calls
name `--git-dir` and `--work-tree` from the project's real root, so git never
trusts the worktree's pointer. Turning off `core.fsmonitor` on the command
line did *not* stop it; we checked, and that is why the second fix pins the
directories instead.

## What else changed

**The loops.**

- A new file written through a symlinked folder could land outside the
  workspace. The workspace now resolves the nearest real parent first.
- gjc now runs inside a macOS sandbox profile. It can write only to its
  workdir, its temp dir and its own state. It can use the network only for
  loopback and outbound port 443. A relative path to the gjc binary is refused.
- A session label or a model's tool-call id of the form `run:<n>` could
  file audit rows under another run's tenant. The kernel builds those targets
  itself now.
- Five audit writes on the coding path and in `coder print` used `let _ =`,
  which throws the error away. That pattern is forbidden here and is gone:
  a failed audit row now fails the operation. GDL transitions, the session
  log and the host audit, which were best-effort, fail closed too.
- The case runner got its own budget, a 900-second wall cap and real
  cancellation. Before, it sat under the router's shared 30-second timeout.
- A case now shows the model its ticket, fenced as untrusted input. Before,
  the model never saw what it was asked about.
- The secret tripwire matched "disk-" and "risk-" as if they were keys. It
  matches on token boundaries now, and a match ends the run by name instead
  of leaving it stuck.
- A dropped connection cancels the run and waits for it before the copy is
  removed. An expired change set removes its copy too.
- Four panics are gone: two on multibyte text, one on an out-of-range
  tool-call slot and one on an out-of-range clock. About 4,500 lines of dead
  code went with the module-wide `allow(dead_code)` that hid them.

**The chat's labels.** This release also carries the work from
[A label nobody earned](./31-a-label-nobody-earned.md): "Grounded" now means
the kernel checked something.

**The dependencies.** Everything moved to its newest release, from the SQLite
stack and the embedding runtime to the shell and the macOS app. chrono, which
is unmaintained, is replaced by jiff in the server. Four crates are vendored
where an upstream pin blocked a security or maintenance fix. Each has its
license and a note on when to delete the copy. serde_json moved to 1.0.157 for
two advisories, and the shell's minimatch to 11.0.10. `cargo audit` now
waives exactly one advisory, where upstream still pulls chrono in.

## The release that failed first

The first push of the v1.29.52 tag went red on the public CI, and that is a
good thing to be able to say.

The dead-code pass had put two items behind `#[cfg(test)]` because, on the
Mac where every gate ran, only tests used them. On Linux the Landlock sandbox
uses them in production. The Mac could not see it. The public matrix could,
and the release workflow publishes only when that matrix is green for the
tagged commit, so nothing shipped. We fixed it, checked the Linux build from
the Mac with a cross-compiling clippy run (default, bench and otel features,
plus the crates), ran the whole gate suite again, and cut the tag again.

## Is it a big release?

By the version number it is a patch. By content it is the largest in a
while: four rounds of work, a new way to use the product, a wire change, and
a security fix I would rate critical. The test count went *down*, from 4,498
to 4,415. That is honest: 127 tests went out with the dead modules they
tested, and the round added its own.

## What it still does not do

- **Projects register by environment variable only.** There is no folder
  picker in Settings yet.
- **The product does not start the coding model for you.** You run the
  engine; the kernel connects to it.
- **gjc's reads are not confined,** and its HTTPS can reach any host. The
  macOS sandbox cannot filter by host name, and on other systems gjc has only
  the cleared environment and its tool list.
- **The route classifier is unmeasured.** It is built so a wrong guess fails
  safe, but nobody has scored it on real messages yet.
- **Expiry is lazy.** An expired change set nobody touches keeps its copy until
  someone next acts on it.

## What I would take from it

**Audit the copy, not just the code.** The git escape did not live in any
function that looked dangerous. It lived in the gap between "the model can
write any file in its workspace" and "the kernel runs git there afterwards".

**Fix it twice when the first fix is a filter.** Refusing `.git` paths stops
the write. Pinning git's directories makes the write harmless if a filter ever
misses. Either alone would have closed this case; together they close the
class.

**Let the other platform fail you.** Every local gate was green on the Mac.
The one that mattered ran somewhere else, and it was wired to refuse.

---

*The engineering record, with every commit, is in `CHANGELOG.md` §[1.29.52].
How each loop is started, limited, audited and stopped is in
[The agent loops](../agentloop.md). The surface-by-surface map the audit
worked from is the [audit layer map](../AUDIT_LAYERS.md). The chat side of
this release is
[A label nobody earned](./31-a-label-nobody-earned.md). To try StewardMem, start at
[stewardmem.com](https://stewardmem.com/).*
