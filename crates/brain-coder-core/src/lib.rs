//! The coding executor body (the GJC→Rust port): one turn loop, one provider
//! port, effects strictly behind ports — pure over the SDK types. No process
//! spawns, no store, no TUI: the loop spawns nothing itself (the kernel's
//! `run_loop.rs` law, inherited), exec is the kernel's mediated path and
//! never `std::process`, and persistence rides the kernel or per-repo rolls.
//!
//! Naming, so the one-letter distance never misleads: this is the CODER —
//! `brain-code-core` is a different crate, the per-repo code-INDEX substrate
//! (C0, the indexer). Nothing here reads or writes an index.
//!
//! RP0 honesty line (the C0 pattern — the honesty ported from the indexer's
//! `brain-code-core/src/lib.rs`, per the stage plan): what exists today is
//! the vocabulary — the protocol types ([`protocol`]), the agent event
//! stream ([`events`]), and the typed error ([`error`]). What is
//! deliberately absent: the turn loop, the append-only context, the tools,
//! the edit engine, the provider adapters, the accounting — they land in
//! RP1–RP5 per the stage plan. NOTHING consumes the crate yet: the kernel
//! seam, the `CoderExecutor` impl, and the CLI rows are RP6; until then
//! there is no route, no wire change, and no caller.

#![deny(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// Tests read via serde_json roundtrips and assert on known-good fixtures;
// the production denies stay absolute.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod context;
pub mod edit;
pub mod error;
pub mod events;
pub mod loop_;
pub mod print;
pub mod prompt;
pub mod protocol;
pub mod provider;
pub mod session;
pub mod stream;
pub mod tools;
