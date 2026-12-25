//! The agent-loop driver: the kernel-side async runtime driving the SDK
//! harness — provider/stream seam, session store wiring, run loop,
//! compaction, subagents — without editing the dependency-free SDK.
//! Kernel law inherited, never re-invented: audit-per-write inside the
//! caller's tx; fail-closed (`let _ =` on writes forbidden); the provider
//! is a PLUGGABLE SEAM (no provider code in-tree; the loopback fixture
//! carries the tests); no routes — a loop-serving route ships its wire
//! tables in its own release. The dead-code lint is live here: a dead
//! item is deleted, and a test-only helper sits under `#[cfg(test)]`.

pub mod bridge_afm;
pub(crate) mod cascade;
// The buffering adapter (RP7): since rp8-replan W2 it is no longer the
// live route (`provider_wire` streams); it stays as the soak's subject.
#[cfg(test)]
pub(crate) mod coder_provider;
pub(crate) mod compaction;
mod compaction_probes;
pub(crate) mod context;
pub(crate) mod exec;
pub mod executor;
pub(crate) mod executor_gjc;
pub mod executor_impl;
pub(crate) mod hooks;
pub(crate) mod pi_proxy;
pub(crate) mod provider;
pub(crate) mod provider_afm;
pub(crate) mod provider_http;
pub(crate) mod provider_wire;
mod reap;
pub(crate) mod run_loop;
pub(crate) mod subagents;
pub(crate) mod tagger;
pub(crate) mod tool_policy;
