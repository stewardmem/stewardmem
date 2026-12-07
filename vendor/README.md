# vendor/ — pinned-crate overrides for the root workspace

Three crates are vendored here as **byte-identical upstream source with
only the manifest/source deltas listed below**, wired in via
`[patch.crates-io]` in the root `Cargo.toml`. This is the
`tools/signal-gateway/vendor/` precedent applied at the root: each patch
exists because an upstream pin blocks a security/maintenance fix this
tree needs, and each carries its delete-when-upstream-moves trigger.
`vendor/` is outside lipstyk's scan paths (`SCAN_PATHS` in
`scripts/lipstyk-gate.sh` — third-party source, like the signal-gateway
copies), and outside the crates workspace.

## pdf-extract 0.12.1 → lopdf 0.48 (clears RUSTSEC-2026-0192)

Source: crates.io `pdf-extract-0.12.1` (normalized registry manifest +
`src/`). License MIT (declared in its manifest).

Deltas (the ONLY edits):

- `vendor/pdf-extract/Cargo.toml`: `[dependencies.lopdf] version "0.42"`
  → `"0.48"` (features/default-features unchanged).
- `vendor/pdf-extract/src/lib.rs` (1 line): `doc.get_page_content(id).unwrap()`
  → `doc.get_page_content(id)` — lopdf 0.48 made `get_page_content`
  infallible (`Vec<u8>`, not `Result`).
- `vendor/pdf-extract/src/lib.rs` (crate root): `#![allow(warnings)]` —
  upstream 0.12.1 carries ~30 warnings the root gate's
  `RUSTFLAGS="-D warnings"` clippy run would deny; vendored third-party
  code is warning-silenced at the crate root (our one functional delta
  above stays fully lint-visible in the root's own code).

Why: lopdf 0.42 hard-depends on `ttf-parser` (unmaintained,
RUSTSEC-2026-0192); lopdf 0.43+ moved the font stack to skrifa (optional,
off here). pdf-extract 0.12.1 is the newest release and still requires
lopdf ^0.42, so the direct `lopdf` dep could not move alone without
forking the graph. The root now resolves ONE lopdf (0.48.0,
default-features=false — also drops lopdf's chrono-carrying
`chrono-clock` default).

Delete when: pdf-extract releases requiring lopdf ≥ 0.43 — then delete
this copy and its `[patch]` entry and resolve pdf-extract from
crates.io. Re-diff guard: copy the new upstream source over, re-apply
the two deltas, `git diff` must show NOTHING else.

## tokenizers 0.23.2 → pastey (clears RUSTSEC-2024-0436)

Source: crates.io `tokenizers-0.23.2` (normalized registry manifest +
`src/` + `LICENSE`). License Apache-2.0.

Deltas (the ONLY edits):

- `vendor/tokenizers/Cargo.toml`: `[dependencies.paste] version "1.0.14"`
  → `[dependencies.pastey] version "0.2.3"`.
- `vendor/tokenizers/src/utils/mod.rs` (2 sites): `paste::paste!` →
  `pastey::paste!`.

Why: `paste` is unmaintained (RUSTSEC-2024-0436, no fixed release; the
advisory itself names `pastey` as the drop-in successor — actively
maintained, 0.2.3 published 2026-05-20). tokenizers 0.23.2 (newest
stable) still depends on paste non-optionally; upstream main dropped it
only in the unreleased 1.0 restructure. pastey is a fork of paste with
the same macro syntax, so the swap is mechanical. This one vendored
copy serves every consumer (model2vec-rs below, fastembed 7.8.0, and
the direct injection-classifier dep) — the lock carries ONE tokenizers.

Delete when: tokenizers releases a stable without the paste dep (the
1.0 line) AND model2vec-rs/fastembed admit it — then delete this copy
and its `[patch]` entry. Re-diff guard as above.

## model2vec-rs 0.6.0 → tokenizers 0.23.2 + hf-hub 0.5 (clears RUSTSEC-2025-0119)

Source: crates.io `model2vec-rs-0.6.0` (normalized registry manifest +
`src/` + `LICENSE`). License MIT (`license-file`).

Deltas (the ONLY edits):

- `vendor/model2vec-rs/Cargo.toml`: `tokenizers "0.21"` → `"0.23.2"`;
  `hf-hub "0.4"` → `"0.5"` (features `["ureq"]` unchanged); `ureq "2"`
  → `"3"`.
- `vendor/model2vec-rs/src/model.rs` (1 line): `is_not_found` matches
  ureq 3's `Error::StatusCode(404)` instead of ureq 2's
  `Error::Status(404, _)`.

Why: upstream model2vec-rs 0.6.0 (newest) pins tokenizers ^0.21 (paste,
above) and hf-hub ^0.4 + ureq ^2 — hf-hub 0.4's indicatif 0.17 carries
`number_prefix` (unmaintained, RUSTSEC-2025-0119). hf-hub 0.5.0 (newest
0.x) moves to indicatif 0.18 (unit-prefix, maintained) + ureq 3, which
clears both advisories with no API port beyond the error-shape line.
Behavior guard: the kernel's `static_embedder_matches_model2vec_golden`
pin (byte-identical embeddings through `from_pretrained`) passes.

hf-hub 1.0.0 was evaluated and REJECTED (measured 2026-12-07): the 1.0
rewrite's non-optional hf-xet stack (xet-client/xet-data/xet-runtime)
drags `chrono` (RUSTSEC-2026-0543) and `humantime` (RUSTSEC-2026-0542)
back into the root graph — `cargo tree -i chrono` shows the whole chain
through hf-hub 1.0 → model2vec-rs. A port to 1.0 was built and compiled
clean, then reverted: latest-possible under the zero-unmaintained
constraint is the 0.5 line. Re-check trigger: hf-xet drops
chrono/humantime, or model2vec-rs upstream ports to hf-hub 1.0.

Delete when: model2vec-rs releases admitting tokenizers ≥ 0.23 and
hf-hub ≥ 0.5 upstream — then delete this copy and its `[patch]` entry.
Re-diff guard as above.

## The resolved picture (2026-12-07)

Root lock: zero advisories, zero warnings (`cargo audit` clean without
config). `paste`, `number_prefix`, `ttf-parser`, `chrono`, `indicatif`
0.17, `ureq` 2, and the `webpki-roots` 0.26 shim are all absent from
the root graph. The remaining unmaintained warnings live in the shell
lock (chrono via tauri-utils → serde_with's optional dep — present in
the lock graph, compiled on no target) and the signal-gateway lock
(chrono/bincode/atomic-polyfill/proc-macro-error2 via the
presage/libsignal stack) — upstream-blocked, triaged in
`.cargo/audit.toml`.
