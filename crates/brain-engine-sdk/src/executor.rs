//! The executor-seam vocabulary (RP0) — pure data, no tokio, no I/O.
//!
//! Taken verbatim from the executor-seam sketch §A.3 (2026-11-24); the seam
//! it names (`src/agentloop/executor.rs`) is RP6 — this is the vocabulary
//! half, landed first so the port's stages share one ABI. [`PromptOwnership`]
//! decides whether the control plane keeps its token advantage;
//! [`CapabilityEnvelope`]'s `Default` is total denial, not permissiveness;
//! [`ExecutorOutcome::Completed`] is a claim, never an acceptance — the
//! verdict lives in `brain-executor-core` ("a model proposes, only the gate
//! disposes").
//!
//! The one deviation from the sketch is recorded in the round record: the
//! sketch derives no serde, and RP0's wire pin demands a serde roundtrip for
//! every [`ExecutorEvent`] variant — serde (derive) is the SDK's one base
//! dependency for exactly that, and [`ExecutorEvent`] is strict at this
//! boundary (unknown tag and unknown fields are errors).

use serde::{Deserialize, Serialize};

/// Who assembled the prompt the executor saw. This is the field that decides
/// whether the control plane keeps its token advantage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PromptOwnership {
    /// The governor packed the bundle; every token was chosen here.
    ControlPlane,
    /// The executor assembles its own context (delegated harness).
    Executor,
}

/// The capability envelope. `Default` is total denial, not permissiveness —
/// the one authority the seam honors (invariant A2, pinned below). A task
/// with a default envelope cannot write or exec; widening is the caller's
/// deliberate act, never the executor's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityEnvelope {
    pub read_files: bool,
    pub write_files: bool,
    pub exec: bool,
    pub network: bool,
    pub max_turns: u32,
    pub max_input_tokens: u64,
    pub max_output_tokens: u64,
    pub max_wall: std::time::Duration,
}

impl Default for CapabilityEnvelope {
    fn default() -> Self {
        Self {
            read_files: false,
            write_files: false,
            exec: false,
            network: false,
            max_turns: 0,
            max_input_tokens: 0,
            max_output_tokens: 0,
            max_wall: std::time::Duration::ZERO,
        }
    }
}

/// One delegated run: what to do, what it may touch, and where the receipts
/// must land. `context_bundle` is already packed and already fenced — the
/// executor does not get raw recall.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutorTask {
    pub run_id: i64,
    pub session_id: String,
    pub objective: String,
    /// Already packed and already fenced. The executor does not get raw recall.
    pub context_bundle: String,
    pub envelope: CapabilityEnvelope,
    /// Directory a receipt must resolve inside. Absolute, canonical at call time.
    pub evidence_root: String,
    pub workdir: String,
}

/// Streamed, in order. Every variant is presentation-safe: bounded text,
/// no secrets, no absolute host paths. Serde-tagged by the pin below — the
/// vocabulary is versioned ABI, and an unknown tag is refused, never passed
/// through as a string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub enum ExecutorEvent {
    TextDelta {
        text: String,
    },
    ToolCall {
        call_id: String,
        name: String,
        arguments_json: String,
    },
    ToolResult {
        call_id: String,
        ok: bool,
        preview: String,
        truncated: bool,
    },
    DiffProduced {
        paths: Vec<String>,
        diff_digest: [u8; 32],
    },
    Usage {
        input_tokens: u64,
        output_tokens: u64,
    },
    Phase {
        name: String,
    },
}

/// A citation an executor wants credit for. It is a *request* for credit and
/// is resolvable only by `brain-evidence-core::resolve` (invariant A1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceRef {
    pub path: String,
    pub start: u64,
    pub end: u64,
    /// blake3 of the cited bytes, per repo law. The `[u8; 32]` type enforces
    /// the digest length — there is no runtime length to check.
    pub digest: [u8; 32],
}

/// A completion claim. The text is what the executor says it did; the
/// citation is the evidence it offers. Neither is acceptance — the verdict
/// is `brain-executor-core`'s to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub text: String,
    pub citation: Option<EvidenceRef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ExecutorFailure {
    Upstream(String),
    Protocol(String),
    Refused(String),
    Timeout,
}

/// What kind of answer a human owes the executor (invariant A6: it maps to
/// `AskHuman` / UHP `input_required` with no second vocabulary).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum QuestionKind {
    Choice,
    Confirmation,
    FreeText,
    Secret,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub prompt: String,
    pub kind: QuestionKind,
}

/// The executor's outcome. `Completed` is a CLAIM, not an acceptance — the
/// vocabulary distinction the whole seam exists to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ExecutorOutcome {
    /// A claim. Not an acceptance.
    Completed {
        summary: String,
        claims: Vec<Claim>,
    },
    Failed {
        failure: ExecutorFailure,
    },
    /// Maps to UHP `input_required` and to `Decision::AskHuman`.
    Incomplete {
        question: Question,
    },
    Canceled,
}

/// Cost class for routing: deterministic, local, metered, frontier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CostClass {
    Deterministic,
    Local,
    Metered,
    Frontier,
}

/// What a body says it is, before any per-task envelope narrows it. A
/// delegated executor reports [`PromptOwnership::Executor`] so the token
/// accounting attributes its prompt cost to delegation (invariant A5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutorDescriptor {
    pub ownership: PromptOwnership,
    /// What this body can do at all, before the per-task envelope narrows it.
    pub capabilities: CapabilityEnvelope,
    pub cost_class: CostClass,
    pub supports_resume: bool,
    pub supports_streaming: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// The default envelope denies everything: a task built with
    /// `CapabilityEnvelope::default()` cannot write, exec, or network, and
    /// every cap is 0/ZERO (sketch §A.2 / invariant A2).
    #[test]
    fn pinned_default_envelope_denies_everything() {
        let envelope = CapabilityEnvelope::default();
        assert!(!envelope.read_files);
        assert!(!envelope.write_files);
        assert!(!envelope.exec);
        assert!(!envelope.network);
        assert_eq!(envelope.max_turns, 0);
        assert_eq!(envelope.max_input_tokens, 0);
        assert_eq!(envelope.max_output_tokens, 0);
        assert_eq!(envelope.max_wall, Duration::ZERO);

        let task = ExecutorTask {
            run_id: 1,
            session_id: "sess".into(),
            objective: "objective".into(),
            context_bundle: "bundled and fenced".into(),
            envelope: CapabilityEnvelope::default(),
            evidence_root: "/repo".into(),
            workdir: "/repo".into(),
        };
        assert!(
            !task.envelope.write_files,
            "a default-envelope task cannot write"
        );
        assert!(!task.envelope.exec, "a default-envelope task cannot exec");
        assert!(
            !task.envelope.network,
            "a default-envelope task cannot network"
        );
    }

    /// The event vocabulary is closed and wire-typed: serde roundtrip for
    /// every variant, and an unknown tag is an error — this is an SDK
    /// boundary, strict.
    #[test]
    fn pinned_executor_event_vocabulary_closed() {
        let events = vec![
            ExecutorEvent::TextDelta { text: "hi".into() },
            ExecutorEvent::ToolCall {
                call_id: "c1".into(),
                name: "read".into(),
                arguments_json: "{}".into(),
            },
            ExecutorEvent::ToolResult {
                call_id: "c1".into(),
                ok: true,
                preview: "let x = 1;".into(),
                truncated: false,
            },
            ExecutorEvent::DiffProduced {
                paths: vec!["src/x.rs".into()],
                diff_digest: [7u8; 32],
            },
            ExecutorEvent::Usage {
                input_tokens: 10,
                output_tokens: 20,
            },
            ExecutorEvent::Phase {
                name: "plan".into(),
            },
        ];
        for event in &events {
            let bytes = serde_json::to_string(event).expect("event serializes");
            let back: ExecutorEvent = serde_json::from_str(&bytes).expect("event roundtrips");
            assert_eq!(event, &back, "every variant roundtrips byte-identically");
        }
        // Unknown tag: an error, never a string pass-through.
        let unknown = r#"{"NotARealVariant":{"text":"x"}}"#;
        assert!(
            serde_json::from_str::<ExecutorEvent>(unknown).is_err(),
            "an unknown event tag must be refused at the SDK boundary"
        );
    }

    /// A `Claim`'s citation is optional but typed: a claim without one is a
    /// bare claim (the gate refuses it — no evidence); a claim with one
    /// carries a blake3 digest whose length is type-enforced `[u8; 32]` —
    /// this pin documents that enforcement.
    #[test]
    fn pinned_claim_citation_is_optional_but_typed() {
        let bare = Claim {
            text: "the gate passes".into(),
            citation: None,
        };
        assert!(bare.citation.is_none(), "a citation is optional");

        let cited = Claim {
            text: "the gate passes".into(),
            citation: Some(EvidenceRef {
                path: "src/x.rs".into(),
                start: 0,
                end: 10,
                digest: [3u8; 32],
            }),
        };
        let evidence = cited
            .citation
            .as_ref()
            .expect("the cited claim carries its citation");
        let digest: [u8; 32] = evidence.digest;
        assert_eq!(
            digest.len(),
            32,
            "the blake3 digest length is type-enforced, not checked at runtime"
        );
    }
}
