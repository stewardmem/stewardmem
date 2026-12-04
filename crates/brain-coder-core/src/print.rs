//! The headless contract (RP7 — `coder --print`): one-shot runs with the
//! gjc headless shapes. `--print` puts the FINAL message on stdout;
//! `--mode json` streams every event as one JSON object per line; the
//! exit code is the contract — `0` completed, `78` context overflow (the
//! admission-refused compact — the T1 bridge relies on this number), `1`
//! anything else. The loop's laws are unchanged here; this module only
//! COLLECTS what the loop emits and maps the stop to the exit.

use crate::context::AppendOnlyContext;
use crate::events::{AgentEvent, StopReason};
use crate::loop_::run_loop::{LoopConfig, LoopDeps, LoopQueues, run_loop};
use crate::stream::StreamFn;
use crate::tools::ToolRegistry;

/// How the caller wants the run rendered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintMode {
    /// The final assistant text only (the classic `--print`).
    Text,
    /// One JSON object per line, in emission order — the event stream.
    Json,
}

/// The run's collected record: the final text, the stop reason, the
/// folded provider usage (the headless run's own accounting — the event
/// vocabulary does not carry it), and (for `PrintMode::Json`) the events
/// as JSON lines.
pub struct PrintOutput {
    pub exit_code: i32,
    pub final_text: String,
    pub stop_reason: StopReason,
    pub usage: crate::loop_::accounting::UsageTotal,
    pub json_lines: Vec<String>,
    /// The categorical end reason (rp8-replan P4.1).
    pub end: crate::loop_::run_loop::EndDetail,
}

/// Run the loop once over the given context (the caller seeds it — the
/// objective rides in as the user message) and collect the headless
/// shapes. `stderr` events never exist here: the loop emits, we record.
pub fn print_run(
    stream_fn: &dyn StreamFn,
    registry: &ToolRegistry<'_>,
    env: &brain_engine_sdk::env::ExecutionEnv,
    config: &LoopConfig,
    context: &mut AppendOnlyContext,
    mode: PrintMode,
) -> PrintOutput {
    let mut final_text = String::new();
    let mut json_lines: Vec<String> = Vec::new();

    // The queues and cancel are the headless posture: no steering, no
    // cancel — the run goes to its stop.
    let queues = LoopQueues::new();
    let never_cancel = || false;
    let mut sink = |event: &AgentEvent| {
        if let AgentEvent::TextDelta { text } = event {
            final_text.push_str(text);
        }
    };
    let output = run_loop(
        LoopDeps {
            stream_fn,
            registry,
            env,
            queues: &queues,
            cancel: &never_cancel,
            config,
            emit: &mut |event| {
                sink(event);
                if mode == PrintMode::Json
                    && let Ok(line) = serde_json::to_string(event)
                {
                    json_lines.push(line);
                }
            },
        },
        context,
    );
    let stop_reason = output.stop_reason;

    let exit_code = match stop_reason {
        StopReason::Completed => 0,
        // The admission-refused compact is THE overflow exit (the T1
        // bridge's contract). Every other stop is the generic failure.
        StopReason::Maintenance => 78,
        _ => 1,
    };
    // The final text the contract names is the last assistant TEXT —
    // which in this loop is exactly what the deltas accumulated.
    PrintOutput {
        exit_code,
        final_text,
        stop_reason,
        usage: output.usage,
        json_lines,
        end: output.end,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ContentBlock, Message, Role};
    use crate::stream::{AssistantMessageEvent, StreamError, StreamRequest};

    /// A scripted provider that answers one turn of text, then completes.
    struct OneText;
    impl StreamFn for OneText {
        fn stream(
            &self,
            _: &StreamRequest<'_>,
        ) -> Result<
            Box<dyn Iterator<Item = Result<AssistantMessageEvent, StreamError>> + '_>,
            StreamError,
        > {
            let frames: Vec<Result<AssistantMessageEvent, StreamError>> = vec![
                Ok(AssistantMessageEvent::TextDelta {
                    text: "the answer".into(),
                }),
                Ok(AssistantMessageEvent::Done {
                    stop_reason: StopReason::Completed,
                }),
            ];
            Ok(Box::new(frames.into_iter()))
        }
    }

    fn deny_env() -> brain_engine_sdk::env::ExecutionEnv {
        brain_engine_sdk::env::ExecutionEnv::default()
    }

    fn seeded_context() -> AppendOnlyContext {
        let mut ctx = AppendOnlyContext::new();
        ctx.append(Message {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: "answer me".into(),
            }],
        });
        ctx
    }

    /// The TEXT mode contract: the final message is the accumulated
    /// deltas; the run completed; exit 0.
    #[test]
    fn print_text_mode_returns_the_final_text_and_exit_zero() {
        let registry = ToolRegistry::tier0();
        let out = print_run(
            &OneText,
            &registry,
            &deny_env(),
            &LoopConfig::default(),
            &mut seeded_context(),
            PrintMode::Text,
        );
        assert_eq!(out.exit_code, 0);
        assert_eq!(out.final_text, "the answer");
        assert!(out.json_lines.is_empty(), "text mode emits no json lines");
    }

    /// The JSON mode contract: every event rides as a JSON line, in
    /// emission order, and the final text is still collected.
    #[test]
    fn print_json_mode_emits_one_json_line_per_event_in_order() {
        let registry = ToolRegistry::tier0();
        let out = print_run(
            &OneText,
            &registry,
            &deny_env(),
            &LoopConfig::default(),
            &mut seeded_context(),
            PrintMode::Json,
        );
        assert_eq!(out.exit_code, 0);
        assert!(!out.json_lines.is_empty());
        // Parse-back: every line is a JSON object (the envelope kind).
        for line in &out.json_lines {
            let v: serde_json::Value =
                serde_json::from_str(line).expect("each line parses as JSON");
            assert!(v.is_object());
        }
        // Order: the first line is the turn_start, the last the agent_end.
        let first: serde_json::Value =
            serde_json::from_str(&out.json_lines[0]).expect("first line parses");
        assert_eq!(first["type"], "turn_start");
        let last: serde_json::Value =
            serde_json::from_str(&out.json_lines[out.json_lines.len() - 1])
                .expect("last line parses");
        assert_eq!(last["type"], "agent_end");
        assert_eq!(out.final_text, "the answer");
    }

    /// THE OVERFLOW EXIT: an admission-refused context overflow (the
    /// compact quota exhausted) maps to exit 78 — the T1 bridge's
    /// contract, pinned here in the crate where it is decided.
    #[test]
    fn print_maps_an_admission_refused_overflow_to_exit_78() {
        // The scripted provider faults with the overflow marker.
        struct Overflow;
        impl StreamFn for Overflow {
            fn stream(
                &self,
                _: &StreamRequest<'_>,
            ) -> Result<
                Box<dyn Iterator<Item = Result<AssistantMessageEvent, StreamError>> + '_>,
                StreamError,
            > {
                Err(StreamError::Upstream(
                    "context_overflow: window exceeded".into(),
                ))
            }
        }
        let registry = ToolRegistry::tier0();
        // Armed compaction, quota already exhausted: admission refuses.
        let config = LoopConfig {
            compaction: Some(crate::loop_::compact::CompactionArms {
                quota: brain_engine_sdk::harness::compaction::CompactionQuota {
                    max_attempts_per_session: 0,
                    ..Default::default()
                },
                ..Default::default()
            }),
            ..Default::default()
        };
        let out = print_run(
            &Overflow,
            &registry,
            &deny_env(),
            &config,
            &mut seeded_context(),
            PrintMode::Text,
        );
        assert_eq!(out.exit_code, 78, "the overflow exit is 78");
        assert_eq!(out.stop_reason, StopReason::Maintenance);
    }
}
