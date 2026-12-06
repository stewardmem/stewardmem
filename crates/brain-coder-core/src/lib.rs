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
//! What the crate holds: the protocol types ([`protocol`]), the agent event
//! stream ([`events`]), the typed error ([`error`]), the turn loop with its
//! compaction and breakers, the append-only context, the tools and the edit
//! engine, the provider adapters, and the accounting. Its callers are the
//! kernel's `CoderExecutor` (the chat route `POST /chat/coding/runs` and
//! `brain coder run`), `brain coder print` and the coding bench. The crate
//! does no I/O of its own: the provider stream and the workspace arrive as
//! ports the kernel fills.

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
