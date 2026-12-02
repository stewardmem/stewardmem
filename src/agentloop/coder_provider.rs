//! SUPERSEDED on the live path by `provider_wire` (rp8-replan W2): this
//! buffering adapter no longer routes any CLI run; it is compiled for
//! tests only, where it remains the RP7 soak's subject. Original record:
//!
//! The live provider fill (RP7): the kernel-side adapter struct that
//! fills the crate's [`StreamFn`] port over `provider_http`'s mediated
//! path — the ONE HTTP stack, kernel-owned; the crate never grows a
//! transport. This is the wiring the RP6 record reserved as "RP7's
//! live-run work", and the soak (B0.3) runs through exactly this.
//!
//! The bridge is honest about its losses: the kernel's stream carries no
//! thinking deltas (dropped at this seam — the live runs are recorded
//! without them), and a tool call's first delta is synthesized into the
//! crate's Start (the kernel stream has no boundary events; MessageEnd
//! closes every open slot before Done).

use std::sync::Arc;

use crate::agentloop::provider::{
    ChatMessage, ContextToolCall, LlmProvider, ProviderRequest, StreamEvent, ToolResultStatus,
    ToolSpec,
};
use brain_coder_core::events::StopReason as CoderStopReason;
use brain_coder_core::protocol::Role;
use brain_coder_core::stream::{AssistantMessageEvent, StreamError, StreamFn, StreamRequest};

pub(crate) struct CoderHttpStream {
    provider: Arc<dyn LlmProvider>,
    tools: Vec<ToolSpec>,
    /// The runtime the provider's SSE reader task spawns on — captured at
    /// construction (the constructor runs on the runtime); `stream()` may
    /// then be called from ANY thread (the loop's plain body thread)
    /// and blocks on the handle for the materialized event vec.
    handle: tokio::runtime::Handle,
}

impl CoderHttpStream {
    pub(crate) fn new(provider: Arc<dyn LlmProvider>, tools: Vec<ToolSpec>) -> Self {
        Self {
            provider,
            tools,
            handle: tokio::runtime::Handle::current(),
        }
    }
}

impl StreamFn for CoderHttpStream {
    fn stream(
        &self,
        req: &StreamRequest<'_>,
    ) -> Result<
        Box<dyn Iterator<Item = Result<AssistantMessageEvent, StreamError>> + '_>,
        StreamError,
    > {
        let pr = ProviderRequest {
            system_prompt: String::new(),
            messages: convert_messages(req.messages),
            tools: self.tools.clone(),
            artifact_schema_json: None,
        };
        // The sync side of the ONE bridge: the provider's SSE reader
        // spawns on the captured runtime; this thread (the loop's plain
        // body thread) blocks on the handle until the exchange ends and
        // the events are materialized. The sender ends when the exchange
        // ends or the receiver drops (the cancel law, kernel-side).
        let provider = Arc::clone(&self.provider);
        let collected = self
            .handle
            .block_on(async move {
                let mut rx = provider.stream(pr)?;
                let mut out = Vec::new();
                while let Some(event) = rx.recv().await {
                    out.push(event);
                }
                Ok::<_, crate::agentloop::provider::ProviderError>(out)
            })
            .map_err(|e| StreamError::Upstream(e.to_string()))?;
        let events: Vec<Result<AssistantMessageEvent, StreamError>> = materialize(collected);
        Ok(Box::new(events.into_iter()))
    }
}

/// Map the COLLECTED kernel stream into the crate's vocabulary.
/// Tool-call deltas synthesize their Start on first sight of an id;
/// MessageEnd closes every open slot, carries the usage, then the Done
/// rides.
fn materialize(
    collected: Vec<Result<StreamEvent, crate::agentloop::provider::ProviderError>>,
) -> Vec<Result<AssistantMessageEvent, StreamError>> {
    let mut out = Vec::new();
    let mut open_calls = 0usize;
    let mut seen = std::collections::BTreeSet::new();
    let mut done = false;
    for event in collected.into_iter() {
        let event = match event {
            Ok(e) => e,
            Err(e) => {
                out.push(Err(StreamError::Upstream(e.to_string())));
                return out;
            }
        };
        match event {
            StreamEvent::MessageStart => {}
            StreamEvent::TextDelta(t) => out.push(Ok(AssistantMessageEvent::TextDelta { text: t })),
            StreamEvent::ToolCallDelta {
                id,
                name,
                arguments_delta,
            } => {
                if seen.insert(id.clone()) {
                    out.push(Ok(AssistantMessageEvent::ToolCallStart {
                        index: open_calls as u32,
                        id,
                        name: name.clone(),
                    }));
                    open_calls += 1;
                }
                if !arguments_delta.is_empty() {
                    out.push(Ok(AssistantMessageEvent::ToolCallArgsDelta {
                        index: (open_calls - 1) as u32,
                        args_fragment: arguments_delta,
                    }));
                }
            }
            StreamEvent::MessageEnd { stop_reason, usage } => {
                for i in 0..open_calls {
                    out.push(Ok(AssistantMessageEvent::ToolCallEnd { index: i as u32 }));
                }
                open_calls = 0;
                out.push(Ok(AssistantMessageEvent::Usage {
                    usage: brain_coder_core::protocol::Usage {
                        input: usage.input_tokens,
                        output: usage.output_tokens,
                        ..Default::default()
                    },
                }));
                let coder_stop = match stop_reason {
                    crate::agentloop::provider::StopReason::EndTurn
                    | crate::agentloop::provider::StopReason::ToolUse => CoderStopReason::Completed,
                    crate::agentloop::provider::StopReason::MaxTokens => CoderStopReason::Paused,
                    crate::agentloop::provider::StopReason::Refused => CoderStopReason::Maintenance,
                };
                out.push(Ok(AssistantMessageEvent::Done {
                    stop_reason: coder_stop,
                }));
                done = true;
            }
        }
    }
    if !done {
        // The stream ended without MessageEnd: a protocol fault — the
        // run pauses rather than inventing completion (the loop's law).
        out.push(Err(StreamError::Protocol(
            "the provider stream ended without a message end".into(),
        )));
    }
    out
}

/// The crate protocol → the kernel's ChatMessage wire. Text blocks join
/// their message's text; tool results carry their status honestly.
fn convert_messages(messages: &[brain_coder_core::protocol::Message]) -> Vec<ChatMessage> {
    use brain_coder_core::protocol::ContentBlock;
    let mut out: Vec<ChatMessage> = Vec::new();
    for m in messages {
        match m.role {
            Role::User | Role::System => {
                let mut text = String::new();
                let mut results: Vec<ChatMessage> = Vec::new();
                for block in &m.content {
                    match block {
                        ContentBlock::Text { text: t } => text.push_str(t),
                        ContentBlock::Thinking { .. } => {}
                        ContentBlock::ToolResult {
                            call_id,
                            ok,
                            preview,
                            ..
                        } => results.push(ChatMessage::ToolResult {
                            call_id: call_id.clone(),
                            original_id: call_id.clone(),
                            name: String::new(),
                            status: if *ok {
                                ToolResultStatus::Success
                            } else {
                                ToolResultStatus::Failure
                            },
                            output: preview.clone(),
                            truncated: false,
                        }),
                        _ => {}
                    }
                }
                if !text.is_empty() {
                    out.push(ChatMessage::User { text });
                }
                out.extend(results);
            }
            Role::Assistant => {
                let mut text = String::new();
                let mut tool_calls: Vec<ContextToolCall> = Vec::new();
                for block in &m.content {
                    match block {
                        ContentBlock::Text { text: t } => text.push_str(t),
                        ContentBlock::ToolUse {
                            id,
                            name,
                            arguments_json,
                        } => tool_calls.push(ContextToolCall {
                            original_id: id.clone(),
                            id: id.clone(),
                            name: name.clone(),
                            arguments_json: arguments_json.clone(),
                        }),
                        _ => {}
                    }
                }
                out.push(ChatMessage::Assistant { text, tool_calls });
            }
        }
    }
    out
}

#[cfg(test)]
mod rp7_soak {
    use super::*;

    /// THE LIVE-LOOP SOAK (RP7's loop-completeness addendum, third item):
    /// the coder loop has met a live provider — N small REAL runs through
    /// the ONE HTTP stack, loopback only, events and usage recorded, zero
    /// network paths outside the adapter. The provider is the kernel's
    /// in-process SSE server (provider_http's own test fixture); the fill
    /// is this module's `CoderHttpStream` — the adapter the CLI's `--live`
    /// arm used through RP7 (rp8-replan W2 moved `--live` to
    /// `provider_wire`, whose own witness runs a coder turn over the wire).
    #[tokio::test(flavor = "multi_thread")]
    async fn the_live_loop_soak_runs_real_sse_through_the_one_http_stack() {
        use crate::agentloop::provider_http::HttpProviderConfig;
        use std::time::Duration;

        // Two REAL runs: run A reads via a tool call then answers; run B
        // answers in one turn. OpenAI wire frames — the same shape the
        // RP6 governed gate scripted, now over the WIRE.
        // The kernel provider's OWN dialect (parse_line's contract):
        // typed event frames, not OpenAI wire shapes.
        let frame = |v: serde_json::Value| format!("data: {v}\n\n");
        let write_args = r#"{"path":"soak.txt","content":"soaked"}"#;
        let run_a_turn1 = format!(
            "{}{}{}",
            frame(serde_json::json!({"type":"message_start"})),
            frame(
                serde_json::json!({"type":"tool_call_delta","id":"call_a1","name":"write","arguments_delta":write_args})
            ),
            frame(
                serde_json::json!({"type":"message_end","stop_reason":"tool_use","usage":{"input_tokens":21,"output_tokens":7}})
            ),
        );
        let run_a_turn2 = format!(
            "{}{}{}",
            frame(serde_json::json!({"type":"message_start"})),
            frame(serde_json::json!({"type":"text_delta","text":"soaked and done"})),
            frame(
                serde_json::json!({"type":"message_end","stop_reason":"end_turn","usage":{"input_tokens":33,"output_tokens":5}})
            ),
        );
        let run_b = format!(
            "{}{}{}",
            frame(serde_json::json!({"type":"message_start"})),
            frame(serde_json::json!({"type":"text_delta","text":"single-turn answer"})),
            frame(
                serde_json::json!({"type":"message_end","stop_reason":"end_turn","usage":{"input_tokens":12,"output_tokens":4}})
            ),
        );
        let turns = vec![vec![run_a_turn1], vec![run_a_turn2], vec![run_b]];
        let addr = crate::agentloop::provider_http::scripted_server::spawn_turns(turns).await;

        let cfg = HttpProviderConfig {
            base_url: format!("http://{addr}/v1/chat/completions"),
            model: "soak-model".into(),
            auth_header: "Bearer soak-secret".into(),
            connect_timeout: Duration::from_secs(5),
            first_byte_timeout: Duration::from_secs(10),
            total_timeout: Duration::from_secs(20),
            max_response_bytes: 1 << 20,
        };
        // The TEST constructor: the in-process loopback server needs no
        // egress screen; production keeps `new` (SSRF-screened, pinned).
        let http: Arc<dyn LlmProvider> =
            crate::agentloop::provider_http::HttpProvider::new_unscreened_for_coder_soak(cfg, addr);
        let stream = Arc::new(CoderHttpStream::new(http, Vec::new()));

        // The workspace: a real temp dir; the envelope grants writes.
        let ws = std::env::temp_dir().join(format!(
            "rp7-soak-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&ws).expect("workspace");

        // The two REAL runs, blocking side on a plain thread (the loop is
        // sync; blocking_recv inside a runtime worker would panic).
        let mut total_input = 0u64;
        let mut total_output = 0u64;
        let mut runs_completed = 0usize;
        // The loop is sync and the registry is not Send: the runs borrow
        // the fixtures on a scoped plain thread (never a runtime worker —
        // blocking_recv's contract), joined inline.
        for (i, objective) in ["write the soak file", "answer directly"]
            .into_iter()
            .enumerate()
        {
            let ws_path = ws.clone();
            let stream = Arc::clone(&stream);
            let usage = std::thread::scope(|scope| {
                let handle = scope.spawn(move || {
                    let registry = brain_coder_core::tools::ToolRegistry::tier1();
                    let env = brain_engine_sdk::env::ExecutionEnv {
                        fs: Arc::new(crate::agentloop::executor_impl::WorkspaceSeam::new(
                            &ws_path,
                        )),
                        read_only: false,
                        allow_process: false,
                        root: ws_path.to_string_lossy().into_owned(),
                        allowed_commands: Vec::new(),
                    };
                    let config = brain_coder_core::loop_::run_loop::LoopConfig {
                        max_turns: 4,
                        ..Default::default()
                    };
                    let mut ctx = brain_coder_core::context::AppendOnlyContext::new();
                    ctx.append(brain_coder_core::protocol::Message {
                        role: brain_coder_core::protocol::Role::User,
                        content: vec![brain_coder_core::protocol::ContentBlock::Text {
                            text: format!("{objective} (soak run {i})"),
                        }],
                    });
                    let out = brain_coder_core::print::print_run(
                        stream.as_ref(),
                        &registry,
                        &env,
                        &config,
                        &mut ctx,
                        brain_coder_core::print::PrintMode::Json,
                    );
                    assert_eq!(
                        out.exit_code, 0,
                        "soak run {i} completes (stop {:?}): {}",
                        out.stop_reason, out.final_text
                    );
                    assert!(
                        !out.json_lines.is_empty(),
                        "soak run {i} recorded its event stream"
                    );
                    out.usage
                });
                handle.join().expect("the scoped run")
            });
            assert!(
                usage.input > 0 && usage.output > 0,
                "soak run {i} folded REAL provider usage: {usage:?}"
            );
            total_input += usage.input;
            total_output += usage.output;
            runs_completed += 1;
        }
        // The soak's own record: N runs, all completed, usage folded.
        assert_eq!(runs_completed, 2, "both REAL runs completed");
        assert!(
            total_input >= 60 && total_output >= 10,
            "the soak folded the wire's usage: in={total_input} out={total_output}"
        );
        // Run A's write landed through the live loop.
        let landed = std::fs::read_to_string(ws.join("soak.txt")).expect("soaked file");
        assert_eq!(landed, "soaked");
    }
}
