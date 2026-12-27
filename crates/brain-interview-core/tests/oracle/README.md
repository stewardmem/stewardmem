# The interview oracles

Read-only copies from the source engine this crate ports. Nothing here is
compiled or run: `tests/oracle_port.rs` restates the cases in Rust, and
`tests/oracle_corpus.rs` pins every file by SHA-256, so a change to one is a
deliberate re-freeze and never an accident.

- Source: <https://github.com/Yeachan-Heo/gajae-code>
- Commit: `0a18757555932a646b30ea99337fe42ffb016686` (v0.11.11)
- License: MIT, see `LICENSE`
- `fixtures/` is `packages/coding-agent/test/fixtures/gjc-state/`
- `suites/` is `packages/coding-agent/test/` and its `gjc-runtime/` folder

The two fixtures and the line counts of the five largest suites match the
values recorded at the port. The maintainer signed off this commit as the
frozen one on 2026-12-27. That covers which source was frozen, not whether the
port is faithful to it.
