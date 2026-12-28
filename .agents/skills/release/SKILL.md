---
name: release
description: Cut a brain-server release — the six-part wrap, version lockstep, CI dry-run, tag flow, and the failure modes that have bitten. Use when bumping a version or tagging.
disable-model-invocation: true
---

# Release

**Six artifacts:**

1. `Cargo.toml` version + `Cargo.lock` lockstep (exactly one line).
2. `openapi.yaml` `version` + `x-api-version`; regenerate the typed client.
3. `CHANGELOG.md` `## [x.y.z]` + Engineering record naming every range commit.
4. `docs/roadmap.md` current-status names the release.
5. README badges via `scripts/badges.sh` (never hand-typed).
6. `AGENTS.md` release line; the round record goes to `docs/AGENTS_HISTORY.md`.
   SBOM: `sbom/brain-server-<version>.cdx.json`.

**Before the tag:** read Apple's macOS 27 notes again, the way
`docs/MACOS_27_RELEASE_EVIDENCE.md` says. `scripts/release-notes-check.sh`
refuses the release (`release_notes_unread`) when the last read is more than
seven days old. When a changed page touches something we already finished,
check that part again.

**Gate suite before push:**

```sh
scripts/repo-brief.sh
cargo test --features bench
cargo clippy --all-targets --features bench -- -D warnings
cargo fmt --check
scripts/lipstyk-gate.sh
export RUSTFLAGS="-D warnings"
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo test --manifest-path crates/Cargo.toml --all-targets
cargo clippy --manifest-path crates/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path tools/steward-harness/Cargo.toml
cargo clippy --all-targets --features otel -- -D warnings
cargo test --all-targets --features otel
# CI audits every tracked lockfile, not only the root one.
for l in $(git ls-files '*Cargo.lock'); do cargo audit --file "$l"; done
cargo deny check advisories licenses bans sources
for l in $(git ls-files '*/Cargo.lock'); do (cd "$(dirname "$l")" && cargo deny check licenses bans sources); done
(cd shell && pnpm audit --prod --audit-level high)
scripts/badges.sh --verify-count
scripts/badges.sh --selfcheck
# After the push to main: the cargo/pnpm/npm audits, and CodeQL's verdict on
# this commit (asked of GitHub, waits for a running scan). release.sh runs it
# too and refuses to tag without it.
scripts/release-security-check.sh stewardmem/stewardmem
# Required ONLY when this release's Cargo.lock moved ort / fastembed /
# model2vec-rs / rusqlite (the ranker's edge set): the measured recall gate
# against a copy of the served store, on the test port.
scripts/ranker-canary.sh
```

**Tag flow:** `scripts/release.sh vX.Y.Z` pushes the tag; the public matrix runs
CI; `release.yml` publishes only on green for the tagged SHA. The lane also
re-derives `schema.d.ts` and refuses a mismatch (the 1f drill).

**Known bites:** a dirty tree refuses the manifest; a stale tag-era client;
`cargo test` stops at the first failing binary; the docling goldens flake under
RAM contention (rerun solo); the ranker canary COPIES the served store and
boots on port 8799 — never run it against the served port, and never run two
copies at once.
