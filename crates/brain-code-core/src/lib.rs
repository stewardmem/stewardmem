//! The code-index substrate core (C0): the per-repo SQLite index — schema,
//! tree-sitter ingest, symbol chunks, the lexical tables, the vector table —
//! behind an encoder port the kernel fills. The crate loads no model and
//! makes no network call. M2 landed the index's first consumer: the
//! `consumer` module is the GDL Triage provider's retrieval entry and the
//! through-consumer measurement surface; the frozen baseline (recall)
//! stays the harness, and there is still no route and no wire change.

#![deny(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// Tests read as sibling cores' tests do (assert + unwrap on known-good
// fixtures); the production-code denies stay absolute.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod chunk;
pub mod consumer;
pub mod encoder;
pub mod error;
pub(crate) mod hashing;
pub mod host;
pub mod ingest;
pub mod inventory;
pub mod parse;
pub mod recall;
pub mod recall_set;
pub mod resolve;
pub mod schema;
pub mod sign;
pub mod snapshot;
pub mod status;
