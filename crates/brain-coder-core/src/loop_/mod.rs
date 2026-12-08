//! The turn loop (RP5): run_loop (the two-level loop), attempts (the
//! staged provider invocation), breakers (the three recovery circuits,
//! constants pinned), and the per-run usage accounting. The loop is SYNC
//! — a pull state machine; no tokio, no `async` (compile-level proof:
//! the crate carries no tokio dependency).

pub mod accounting;
pub mod attempts;
pub mod breakers;
pub mod compact;
pub mod run_loop;
pub mod stale;
