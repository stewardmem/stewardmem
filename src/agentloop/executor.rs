//! The executor seam (RP6) — the port of the executor-trait sketch §A.4
//! (2026-11-24): one body, one contract. The chat loop's dispatch gains a
//! sibling resolution for the coding body; the seam owns tokio (the
//! crate's loop is a sync pull state machine — the bridge is here, at the
//! boundary, and nowhere else).
//!
//! The four boundaries this seam keeps apart (sketch §A.1): the executor
//! calls no model it was not given (the provider port rides in), does not
//! widen its own capabilities (the envelope rides in), does not certify
//! its own completion (the verdict is brain-executor-core's), and does
//! not see raw recall (the context bundle arrives packed and fenced).

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use brain_engine_sdk::executor::{ExecutorDescriptor, ExecutorEvent, ExecutorTask};

/// One executor body. Same cancel law as [`crate::agentloop::provider::LlmProvider::stream`]:
/// the sender side ends when the receiver drops, so no detached producer
/// can outlive a cancelled run — and the body that observes the drop
/// reports `Cancelled`, never `Completed` (A4).
pub trait Executor: Send + Sync {
    /// The body's id: `"native"` (the crate loop) or `"gjc"` (the
    /// subprocess body, reached only by `coder bench --arm gjc`).
    fn id(&self) -> &str;

    /// What this body is: ownership attribution (A5 — a delegated
    /// executor reports `Executor`, so token accounting bills its prompt
    /// to delegation), capabilities before any per-task envelope, the
    /// cost class for routing.
    fn descriptor(&self) -> &ExecutorDescriptor;

    /// Begin one governed run. Events arrive on the returned receiver in
    /// order; the channel CLOSES when the body ends — a consumer that
    /// drops early cancels the body (the sender observes the dead
    /// receiver and trips the loop's cancel flag).
    ///
    /// Errors HERE mean the run never started (the envelope refuses, the
    /// workspace is not configured); errors ON the channel are mid-run
    /// failures.
    fn run(
        &self,
        task: ExecutorTask,
        cancel: CancellationToken,
    ) -> Result<mpsc::Receiver<Result<ExecutorEvent, ExecutorError>>, ExecutorError>;
}

/// The seam's typed failure. Never carries a secret or an absolute host
/// path in `Display` (A7 — pinned by test).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutorError {
    /// The body is not configured for this task shape (e.g. the scripted
    /// provider holds no script for this run).
    NotConfigured(String),
    /// The body exists but cannot run now (the workspace seam is
    /// unavailable, the pool is down).
    Unavailable(String),
    /// The envelope or the policy refused before the body started.
    Refused(String),
    /// The body's own protocol failed mid-run.
    Protocol(String),
}

impl std::fmt::Display for ExecutorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Fixed labels only — the detail strings are for logs (Debug).
        match self {
            ExecutorError::NotConfigured(_) => write!(f, "executor not configured"),
            ExecutorError::Unavailable(_) => write!(f, "executor unavailable"),
            ExecutorError::Refused(_) => write!(f, "executor refused"),
            ExecutorError::Protocol(_) => write!(f, "executor protocol error"),
        }
    }
}
