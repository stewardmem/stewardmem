//! The agent event stream — the vocabulary the loop emits and every surface
//! (the headless JSON mode, the shell, the seam channel) consumes. The names
//! are the contract, ported from gjc's agent-loop event vocabulary (note 06
//! §4: "the vocabulary is the contract").
//!
//! Unknown tag on deserialization is a typed error, never a string
//! pass-through; `deny_unknown_fields` is ON — this side is a kernel
//! boundary, strict (note 06 §5).

use serde::{Deserialize, Serialize};

/// Why the run ended. The four values are the closed stopReason vocabulary
/// (gjc `types.ts:575`, ported verbatim).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StopReason {
    Completed,
    Paused,
    Cancelled,
    Maintenance,
}

/// One agent event, tagged on the wire by `"type"`, snake_case:
/// turn_start / text_delta / thinking_delta / tool_execution_{start,update,
/// end} / turn_end / agent_end{stop_reason}.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum AgentEvent {
    TurnStart,
    TextDelta {
        text: String,
    },
    ThinkingDelta {
        text: String,
    },
    /// `arguments` is the call's raw argument text as the model wrote it
    /// (untrusted; a consumer caps and screens it before showing it).
    ToolExecutionStart {
        call_id: String,
        name: String,
        #[serde(default)]
        arguments: String,
    },
    ToolExecutionUpdate {
        call_id: String,
        preview: String,
    },
    ToolExecutionEnd {
        call_id: String,
        ok: bool,
    },
    TurnEnd,
    AgentEnd {
        stop_reason: StopReason,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Roundtrip for every agent event variant — the event names are the
    /// contract (note 06 §4: "the vocabulary is the contract").
    #[test]
    fn pinned_agent_event_roundtrips_every_variant() {
        let events = vec![
            AgentEvent::TurnStart,
            AgentEvent::TextDelta { text: "hi".into() },
            AgentEvent::ThinkingDelta { text: "hm".into() },
            AgentEvent::ToolExecutionStart {
                call_id: "t1".into(),
                name: "read".into(),
                arguments: r#"{"path":"a.rs"}"#.into(),
            },
            AgentEvent::ToolExecutionUpdate {
                call_id: "t1".into(),
                preview: "…".into(),
            },
            AgentEvent::ToolExecutionEnd {
                call_id: "t1".into(),
                ok: true,
            },
            AgentEvent::TurnEnd,
            AgentEvent::AgentEnd {
                stop_reason: StopReason::Completed,
            },
        ];
        for event in &events {
            let bytes = serde_json::to_string(event).expect("event serializes");
            let back: AgentEvent = serde_json::from_str(&bytes).expect("event roundtrips");
            assert_eq!(event, &back);
        }
    }

    /// Unknown tag = typed error; an unknown field is refused too (this side
    /// is a kernel boundary, strict); an unknown stop_reason is a typed
    /// error, never a string pass-through.
    #[test]
    fn pinned_unknown_event_tag_is_a_typed_error() {
        assert!(
            serde_json::from_str::<AgentEvent>(r#"{"type":"turn_middle"}"#).is_err(),
            "an unknown event tag is refused"
        );
        assert!(
            serde_json::from_str::<AgentEvent>(r#"{"type":"text_delta","text":"x","extra":1}"#)
                .is_err(),
            "an unknown field is refused at the kernel boundary"
        );
        assert!(
            serde_json::from_str::<AgentEvent>(r#"{"type":"agent_end","stop_reason":"midnight"}"#)
                .is_err(),
            "an unknown stop_reason is refused"
        );
    }

    /// The stopReason vocabulary is closed and wire-named:
    /// completed | paused | cancelled | maintenance (gjc types.ts:575,
    /// ported verbatim).
    #[test]
    fn pinned_stop_reason_vocabulary_is_closed() {
        let wire_names = [
            (StopReason::Completed, "\"completed\""),
            (StopReason::Paused, "\"paused\""),
            (StopReason::Cancelled, "\"cancelled\""),
            (StopReason::Maintenance, "\"maintenance\""),
        ];
        for (reason, wire) in wire_names {
            assert_eq!(
                serde_json::to_string(&reason).expect("stop_reason serializes"),
                wire,
                "the wire name is the ported vocabulary"
            );
            let back: StopReason = serde_json::from_str(wire).expect("stop_reason roundtrips");
            assert_eq!(reason, back);
        }
        assert!(
            serde_json::from_str::<StopReason>("\"finished\"").is_err(),
            "the vocabulary is closed — an unknown stop reason is refused"
        );
    }
}
