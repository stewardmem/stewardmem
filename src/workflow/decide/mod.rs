//! The System-One decide modules — the Phase 0 PURE port
//! (LAYA_RUST_PORT §2): dependency-free (`std` + `serde` + `serde_json`
//! only), total functions, no I/O, no threads, no env, no clock, no
//! model. Advisory posture: closed vocabularies stay closed, escalation
//! on any doubt, and nothing here changes runtime behavior — the modules
//! compile ungated and gain callers only when the lane opens (Phase 1+).
//!
//! Not in this round: `inference.rs`/`audit_ext.rs` (feature-gated) and
//! the `laya-local` Cargo feature — Phase 1, never prebuilt.

pub(crate) mod calibration;
pub(crate) mod sequence;
