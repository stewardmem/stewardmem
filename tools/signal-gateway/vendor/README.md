# vendor/ — pinned-crate overrides: RUSTSEC-2026-0459 + 0502 (presage-store-sqlite) and the heapless 0.7 exit (phonenumber)

`libsqlite3-sys` 0.36.x bundles a C SQLite carrying CVE-2026-119375
(RUSTSEC-2026-0459, medium 6.8; patched in ≥0.39.0), and its
`bundled-sqlcipher` engine rides `sqlcipher-src`, whose 419.x carries the
same CVE (RUSTSEC-2026-0502; patched in 420.0.0 = SQLCipher 4.20.0 /
SQLite 3.54.1). One crate in this tool's graph still caps the version
below the patch line, and it cannot move upstream:

| crate | version | cap | why it cannot move upstream |
|---|---|---|---|
| `presage-store-sqlite` | 0.8.0-dev (whisperfish/presage rev `6f630791`, the rev this tool pins) | `"0.36.0"` (^0.36 → <0.37) | **upstream `main` still pins `"0.36.0"` explicitly** (verified 2026-11-14, re-verified 2026-12-07) — moving the rev does not lift the cap |

So this directory vendors that crate as **byte-identical upstream source
with only the manifest deltas listed below** (no source file is touched),
wired in via `[patch]` in the tool's `Cargo.toml`. The copy is a compile
artifact of the same source the lockfile resolved — zero code deltas.

## The deltas (the ONLY edits)

- `vendor/presage-store-sqlite/Cargo.toml`: `libsqlite3-sys "0.36.0"` →
  `"0.40.0"`, and the sibling path dep `presage = { path = "../presage" }`
  → the same git rev this tool's manifest pins (a vendored copy has no
  `../presage`). Source: the checkout of
  `whisperfish/presage@6f630791b2c7bf3d5b00c75f5a6c94131bf79c8c`
  (`presage-store-sqlite/`). License AGPL-3.0-only — same as this tool
  (see the tool's own license note); the upstream `LICENSE.md` lives at
  the pinned checkout root and governs this copy.
- `vendor/presage-store-sqlite/Cargo.toml`: a
  `[package.metadata.cargo-machete]` block ignoring `libsqlite3-sys` — the
  version pin IS the dependency's purpose here (forcing the patched
  resolution; no source import exists), and cargo-machete read that as an
  unused dependency on 2026-11-14 (the gate first surfaced once the clippy
  red above it was repaired). This is machete's own documented escape
  hatch, applied to the exact crate whose manifest pins on purpose.

## The resolved chain (why 0.40.0 and not 0.39.x)

`libsqlite3-sys 0.39.x` pins its SQLCipher build dependency EXACTLY
(`sqlcipher-src = "=419.0.6"` — the unpatched engine), so stopping at
0.39 would leave RUSTSEC-2026-0502 standing one level deeper.
`libsqlite3-sys 0.40.0` pins `sqlcipher-src = "=420.0.0"` (SQLCipher
4.20.0 / SQLite 3.54.1 — both advisories patched), so the vendored
manifest targets 0.40.0 and the graph resolves entirely from crates.io
with zero vulnerabilities.

## Re-diffing (the drift guard)

To re-sync after an upstream move: copy the new source over the vendor
dir, re-apply the one-line delta(s) above, and `git diff` must show
NOTHING else. If the delta no longer applies cleanly (upstream changed
the line), the pin has moved and this override must be re-evaluated —
upstream may have lifted the cap themselves, at which point the vendor
dir and the `[patch]` entries are DELETED.

## When to delete this directory

The moment presage upstream pins `libsqlite3-sys >= 0.39`, the vendored
copy and the `[patch]` entry go away and the graph resolves upstream
like every other dependency in this tree. Until then the copy stands:
the advisory is real, the tool compiles the bundled engine, and
"recorded by name" is not a fix.

## Deleted at the 2026-12-07 dep round: `vendor/sqlx-sqlite`

This directory also carried a vendored `sqlx-sqlite` 0.9.0 (its
`libsqlite3-sys >=0.30.1, <0.38.0` cap forced the same override). The
delete-when condition above fired: sqlx-sqlite 0.9.1 widened the req to
`>=0.30.1, <0.41.0`, which admits the patched 0.40.0, so the vendored
copy, its `[patch.crates-io]` entry, and this section's former delta
were deleted together and the graph resolves sqlx-sqlite 0.9.1 from
crates.io. The presage-store-sqlite copy above is unaffected and stands.

## Added at the 2026-12-07 dep round: `vendor/phonenumber` (heapless exit)

`phonenumber` 0.3.10+9.0.33 (via libsignal-service) depends on postcard
with DEFAULT features, which enable heapless 0.7 — nine unsound
advisories (RUSTSEC-2026-0574..0582; patched only in heapless ≥ 0.9.4,
which postcard 1.2 offers via feature but phonenumber does not select)
plus unmaintained `atomic-polyfill` (and `critical-section`/`hash32`)
riding heapless 0.7. phonenumber's own code uses postcard only for
std-type serialization (`to_io` in `build.rs`, `from_bytes` in
`src/metadata/database.rs`) — no heapless types anywhere (verified by
grep over the vendored source).

Source: crates.io `phonenumber-0.3.10+9.0.33` (normalized registry
manifest + `src/` + `build.rs` + `LICENSE` +
`assets/PhoneNumberMetadata.xml`, the one asset `build.rs` reads).
License Apache-2.0.

Deltas (the ONLY edits):

- `vendor/phonenumber/Cargo.toml`: `[dependencies.postcard]`
  `version "1.1"` → `version "1.2"`, `default-features = false`,
  `features = ["alloc"]`; `[build-dependencies.postcard]` likewise
  with `features = ["use-std", "alloc"]`.

Wired via `[patch.crates-io] phonenumber = { path = "vendor/phonenumber" }`.
Heapless 0.7, atomic-polyfill, critical-section, and hash32 left the
lock; the tool's 60 tests pass (the build-time postcard database
round-trips through the same code path).

Delete when: phonenumber (or libsignal-service) releases with postcard
default-features off / heapless 0.9 selected — then delete this copy
and its `[patch]` entry. Re-diff guard: copy the new upstream source
over (including the assets `build.rs` reads), re-apply the two
manifest lines, `git diff` must show NOTHING else.
