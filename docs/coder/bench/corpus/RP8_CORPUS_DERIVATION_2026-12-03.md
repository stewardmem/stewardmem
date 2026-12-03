# S5: the RP8 corpus, derived (2026-12-03, rp8-replan)

**Status:** 17 of 20. The rule yields 10 Rust tasks and **7** TS tasks.
The gap needed an operator decision; nothing was substituted. Decided 2026-12-04: run with 17 (see the end of this record).

## The rule (RP8 preregistration section 3, unchanged)

At the pinned HEAD `567f8f6c`, walking `main` first-parent, newest first:

- Rust: commits touching only `src/**/*.rs` or `crates/**/*.rs`.
- TS: commits touching only `shell/src/**` `.ts`/`.svelte` files.
- Each candidate must revert cleanly at `567f8f6c` (`git revert
  --no-commit`), and the reverted tree must compile (Rust: `cargo check
  --all-targets` in the root workspace, and in `crates/` when the commit
  touches it) or type-check (TS: the shell's own `pnpm check`, with the
  dependencies installed `--frozen-lockfile --offline` from the lockfile
  at `567f8f6c`, paraglide compiled and `svelte-kit sync` run first).
- The first 10 per kind that pass are kept.

## The gate, per candidate (in order)

```
ts 5507455c KEPT 1
ts ddd8e255 KEPT 2
ts 9b82b98b KEPT 3
ts 92b25503 KEPT 4
ts db117df3 KEPT 5
ts 81370824 KEPT 6
ts 650d215e REVERT_CONFLICT 
ts 79eea993 REVERT_CONFLICT 
ts 36195da9 KEPT 7
ts cd52936f REVERT_CONFLICT 
rust 5276a64a REVERT_CONFLICT 
rust ee644298 REVERT_CONFLICT 
rust a60a5821 REVERT_CONFLICT 
rust 241e918a REVERT_CONFLICT 
rust 4563b1f9 CHECK_FAILED 
rust 62ede837 KEPT 1
rust 026b27d7 REVERT_CONFLICT 
rust 19c8b10d REVERT_CONFLICT 
rust 6bee61d4 KEPT 2
rust 73840a42 REVERT_CONFLICT 
rust 8f75ddfb CHECK_FAILED 
rust f4c33c6b KEPT 3
rust 8105ec9d KEPT 4
rust 4475fe0a REVERT_CONFLICT 
rust d8a4876a REVERT_CONFLICT 
rust e581c41a REVERT_CONFLICT 
rust b637a0f1 REVERT_CONFLICT 
rust acdd8876 REVERT_CONFLICT 
rust 87cfe343 KEPT 5
rust aef9f3e8 KEPT 6
rust da0c5e12 REVERT_CONFLICT 
rust 7fc6bb51 KEPT 7
rust de6c25aa CHECK_FAILED 
rust d7ee4c99 REVERT_CONFLICT 
rust 667592d8 REVERT_CONFLICT 
rust 597fe74f KEPT 8
rust 9de29c41 KEPT 9
rust e22e1d16 CHECK_FAILED 
rust ec2f0b9a KEPT 10
```

Rust: 29 candidates walked, 15 revert conflicts, 4 failed `cargo check`
(a later commit uses what the revert removes), 10 kept.

TS: only **10** TS-only commits exist before `567f8f6c`. 3 conflict on
revert (`650d215e`, `79eea993`, `cd52936f`), so 7 are kept. The rule
cannot produce 10.

Two harness facts, recorded so the gate can be re-run: a checkout of
`567f8f6c` with today's `node_modules` fails `pnpm check` at the base
itself (2 errors in `ui/command/index.ts`), and without a paraglide
compile every file importing `$paraglide/messages.js` fails. With the
locked dependencies and the compile, the base type-checks clean.

## The corpus

`rp8_corpus_2026-12-03.json`, 17 tasks (`rp8-rs-01`..`10`,
`rp8-ts-01`..`07`). Each row: the full commit hash (the pin and the
reference), the touched files, the brief (the commit subject), the
checker, and the test functions the commit itself adds. Only
`rp8-rs-01` adds a test, so for the other 16 the checker is the
compile or type-check alone. The runner's start state is each touched
file at `commit~1`; the reference is the file at `commit`.

Machinery witness: `brain coder bench --corpus
docs/coder/bench/corpus/rp8_corpus_2026-12-03.json --db <store>`
(scripted arm) gives resolve@1 17/17, uncited claims 0, gate bypasses
0.

## The decision (the operator's)

The preregistration says 20 tasks, 10 per language, no substitution.
Options as presented:

1. Run with 17 (10 Rust, 7 TS) and record the shortfall in the gate
   record.
2. Widen the TS rule (for example, allow a commit that also touches
   `shell/tests/**`) and re-derive, as a preregistration addendum
   written before any model run.
3. Move the pinned HEAD forward and re-derive, also as an addendum
   before any run. Only 2 TS-only commits exist between `567f8f6c` and
   this record's base, so this alone gives at most 12 TS candidates and
   may still fall short.

**Decided 2026-12-04, in-session, before any model run:** option 1, run
with 17 tasks (10 Rust, 7 TS). The corpus file is used as derived; no
task is added or substituted. The gate record states the shortfall:
the TS half is 7, not 10, and per-language results are reported over
the tasks that exist.
