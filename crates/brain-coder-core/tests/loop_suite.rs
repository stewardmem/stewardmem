// Integration tests may unwrap/expect on scripted fixtures — the crate's
// cfg_attr(test) allowance covers the lib's own cfg(test), not this
// sibling crate.
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The RP5 scripted-model suite (stages note 07 §7): a deterministic
//! scripted `StreamFn` drives the loop through the seven preregistered
//! scenarios — (a) happy multi-tool turn, (b) retryable failure → discard
//! → one committed retry, (c) context overflow → `maintenance`, (d)
//! malformed ×5 → terminal, (e) steer lands at the boundary, (f) budget →
//! `paused`, (g) cancel → `cancelled`, never `Completed` (A4 rehearsal).
//! Plus the compile-level proofs: no `async`/`tokio` anywhere in the
//! crate, and every RP0 event variant asserted at least once.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use brain_coder_core::context::AppendOnlyContext;
use brain_coder_core::events::{AgentEvent, StopReason};
use brain_coder_core::loop_::accounting::UsageTotal;
use brain_coder_core::loop_::run_loop::{LoopConfig, LoopQueues, run_loop};
use brain_coder_core::protocol::{ContentBlock, Message, Role, Usage};
use brain_coder_core::stream::{AssistantMessageEvent, StreamError, StreamFn, StreamRequest};
use brain_coder_core::tools::ToolRegistry;
use brain_engine_sdk::env::ToolDef;

/// The scripted provider: one event-sequence per invocation, in order.
/// An entry holds either the events of a successful stream or the typed
/// error the invocation fails with.
struct ScriptedProvider {
    runs: Mutex<Vec<ScriptedRun>>,
    invocations: AtomicUsize,
    /// Each request's messages, one Debug line per message.
    requests: Mutex<Vec<Vec<String>>>,
}

enum ScriptedRun {
    Events(Vec<AssistantMessageEvent>),
    Fails(StreamError),
    /// The invocation itself is refused (the stream never opens).
    Refuses(StreamError),
}

impl ScriptedProvider {
    fn new(runs: Vec<ScriptedRun>) -> Self {
        Self {
            runs: Mutex::new(runs),
            invocations: AtomicUsize::new(0),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn invocations(&self) -> usize {
        self.invocations.load(Ordering::SeqCst)
    }
}

impl StreamFn for ScriptedProvider {
    fn stream(
        &self,
        request: &StreamRequest<'_>,
    ) -> Result<
        Box<dyn Iterator<Item = Result<AssistantMessageEvent, StreamError>> + '_>,
        StreamError,
    > {
        self.invocations.fetch_add(1, Ordering::SeqCst);
        self.requests
            .lock()
            .expect("requests")
            .push(request.messages.iter().map(|m| format!("{m:?}")).collect());
        let mut runs = self.runs.lock().expect("script");
        let Some(run) = runs.first_mut() else {
            return Err(StreamError::Protocol(
                "the scripted provider ran out of runs".into(),
            ));
        };
        match run {
            ScriptedRun::Events(events) => {
                let items: Vec<Result<AssistantMessageEvent, StreamError>> =
                    events.drain(..).map(Ok).collect();
                if events.is_empty() && runs.len() > 1 {
                    runs.remove(0);
                }
                Ok(Box::new(items.into_iter()))
            }
            ScriptedRun::Fails(e) => {
                let e = e.clone();
                runs.remove(0);
                Ok(Box::new(std::iter::once(Err(e))))
            }
            ScriptedRun::Refuses(e) => {
                let e = e.clone();
                runs.remove(0);
                Err(e)
            }
        }
    }
}

fn text_delta(t: &str) -> AssistantMessageEvent {
    AssistantMessageEvent::TextDelta {
        text: t.to_string(),
    }
}

fn thinking_delta(t: &str) -> AssistantMessageEvent {
    AssistantMessageEvent::ThinkingDelta {
        text: t.to_string(),
    }
}

fn usage_event(input: u64, output: u64) -> AssistantMessageEvent {
    AssistantMessageEvent::Usage {
        usage: Usage {
            input,
            output,
            cache_read: 0,
            cache_write: 0,
            reasoning_output: 0,
        },
    }
}

fn done_completed() -> AssistantMessageEvent {
    AssistantMessageEvent::Done {
        stop_reason: StopReason::Completed,
    }
}

fn call_events(id: &str, name: &str, args: &str) -> Vec<AssistantMessageEvent> {
    vec![
        AssistantMessageEvent::ToolCallStart {
            index: 0,
            id: id.to_string(),
            name: name.to_string(),
        },
        AssistantMessageEvent::ToolCallArgsDelta {
            index: 0,
            args_fragment: args.to_string(),
        },
        AssistantMessageEvent::ToolCallEnd { index: 0 },
    ]
}

/// The scripted tool: pushes a steer into the queues and sets the cancel
/// flag — the mid-turn injection device the steer/cancel scenarios need.
struct LoopFixture {
    queues: Arc<LoopQueues>,
    cancel: Arc<AtomicBool>,
}

fn tool_registry(fixture: &Arc<LoopFixture>) -> ToolRegistry<'_> {
    // The closure owns its handles: the queues to steer through, and the
    // cancel flag to set — cloned out of the fixture so nothing borrowed
    // escapes into the ToolDef's 'static runner.
    let queues = Arc::clone(&fixture.queues);
    let cancel = Arc::clone(&fixture.cancel);
    let steer_tool = ToolDef::new(
        "steer_and_set",
        "scripted loop fixture: pushes a steer, optionally sets cancel",
        r#"{"type":"object","properties":{"cancel":{"type":"boolean"}}}"#,
        move |_env, args| {
            queues.steer(Message {
                role: Role::User,
                content: vec![ContentBlock::Text {
                    text: "steered: also check the timeout".into(),
                }],
            });
            if args.contains("cancel") {
                cancel.store(true, Ordering::SeqCst);
            }
            Ok(r#"{"did":"steer_and_set"}"#.to_string())
        },
    );
    ToolRegistry::from_defs(vec![steer_tool])
}

fn run(
    provider: &ScriptedProvider,
    registry: &ToolRegistry,
    fixture: &Arc<LoopFixture>,
    config: &LoopConfig,
) -> (
    brain_coder_core::loop_::run_loop::RunOutput,
    Vec<AgentEvent>,
    AppendOnlyContext,
) {
    let events: Mutex<Vec<AgentEvent>> = Mutex::new(Vec::new());
    let cancel_flag = Arc::clone(&fixture.cancel);
    let cancel = move || cancel_flag.load(Ordering::SeqCst);
    let mut context = AppendOnlyContext::new();
    context.append(Message {
        role: Role::User,
        content: vec![ContentBlock::Text {
            text: "do the thing".into(),
        }],
    });
    let out = run_loop(
        brain_coder_core::loop_::run_loop::LoopDeps {
            stream_fn: provider,
            registry,
            env: &loop_env(),
            queues: &fixture.queues,
            cancel: &cancel,
            config,
            emit: &mut |e| events.lock().expect("events").push(e.clone()),
        },
        &mut context,
    );
    (out, events.into_inner().expect("events"), context)
}

fn fixture() -> Arc<LoopFixture> {
    Arc::new(LoopFixture {
        queues: Arc::new(LoopQueues::new()),
        cancel: Arc::new(AtomicBool::new(false)),
    })
}

/// A permissive probe seam: reads miss (the access probe passes), writes
/// land in memory. DenyAll would refuse every dispatch at the probe —
/// the loop's own fail-closed default the suite must deliberately open.
struct ProbeSeam;

impl brain_engine_sdk::env::FsSeam for ProbeSeam {
    fn read(&self, _: &str) -> Result<String, brain_engine_sdk::env::EnvError> {
        Err(brain_engine_sdk::env::EnvError::NotFound(
            "nothing on this seam".into(),
        ))
    }
    fn write(&self, _: &str, _: &str) -> Result<(), brain_engine_sdk::env::EnvError> {
        Ok(())
    }
    fn exec(&self, _: &str) -> Result<String, brain_engine_sdk::env::EnvError> {
        Err(brain_engine_sdk::env::EnvError::Denied(
            "no exec in tests".into(),
        ))
    }
}

fn loop_env() -> brain_engine_sdk::env::ExecutionEnv {
    brain_engine_sdk::env::ExecutionEnv {
        fs: Arc::new(ProbeSeam),
        read_only: true,
        allow_process: false,
        root: "/tmp/brain-coder-loop-fixture".into(),
        allowed_commands: Vec::new(),
    }
}

/// (a) THE HAPPY PATH: a multi-tool turn with events in order — deltas
/// stream, the tool dispatches, the second turn completes, the usage
/// folds, and every RP0 event variant shows up.
#[test]
fn scenario_a_happy_path_multi_tool_turn_in_order() {
    let provider = ScriptedProvider::new(vec![
        ScriptedRun::Events(
            call_events("call_1", "steer_and_set", "{}")
                .into_iter()
                .chain(vec![
                    text_delta("reading the file"),
                    usage_event(100, 10),
                    done_completed(),
                ])
                .collect(),
        ),
        ScriptedRun::Events(vec![
            thinking_delta("the result looks right"),
            text_delta("done"),
            usage_event(50, 5),
            done_completed(),
        ]),
    ]);
    let fx = fixture();
    let reg = tool_registry(&fx);
    let (out, events, _ctx) = run(&provider, &reg, &fx, &LoopConfig::default());

    assert_eq!(out.stop_reason, StopReason::Completed);
    assert_eq!(out.turns, 2);
    assert_eq!(provider.invocations(), 2);
    // The usage folds across both invocations.
    let mut expected = UsageTotal::default();
    expected.add(&Usage {
        input: 100,
        output: 10,
        ..Default::default()
    });
    expected.add(&Usage {
        input: 50,
        output: 5,
        ..Default::default()
    });
    assert_eq!(out.usage.input, expected.input);
    assert_eq!(out.usage.output, expected.output);
    // The events are in the pinned order.
    let names: Vec<&str> = events
        .iter()
        .map(|e| match e {
            AgentEvent::TurnStart => "turn_start",
            AgentEvent::TurnEnd => "turn_end",
            AgentEvent::TextDelta { .. } => "text_delta",
            AgentEvent::ThinkingDelta { .. } => "thinking_delta",
            AgentEvent::ToolExecutionStart { .. } => "tool_start",
            AgentEvent::ToolExecutionUpdate { .. } => "tool_update",
            AgentEvent::ToolExecutionEnd { .. } => "tool_end",
            AgentEvent::AgentEnd { .. } => "agent_end",
            _ => "other",
        })
        .collect();
    assert_eq!(
        names,
        vec![
            "turn_start",
            "text_delta",
            "turn_end",
            "tool_start",
            "tool_update",
            "tool_end",
            "turn_start",
            "thinking_delta",
            "text_delta",
            "turn_end",
            "agent_end",
        ],
        "the pinned order: {names:?}"
    );
    // Every RP0 AgentEvent variant appeared at least once.
    assert!(events.iter().any(|e| matches!(e, AgentEvent::TurnStart)));
    assert!(events.iter().any(|e| matches!(e, AgentEvent::TurnEnd)));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::TextDelta { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::ThinkingDelta { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolExecutionStart { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolExecutionUpdate { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolExecutionEnd { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::AgentEnd { .. }))
    );
}

/// (b) THE RETRY: a retryable provider failure discards the staged
/// attempt; the retry produces EXACTLY ONE committed invocation — the
/// caller never sees the failed attempt's partial events.
#[test]
fn scenario_b_retryable_failure_discards_then_commits_once() {
    let provider = ScriptedProvider::new(vec![
        ScriptedRun::Fails(StreamError::Upstream("rate_limit".into())),
        ScriptedRun::Events(vec![text_delta("recovered"), done_completed()]),
    ]);
    let fx = fixture();
    let reg = tool_registry(&fx);
    let (out, events, _ctx) = run(&provider, &reg, &fx, &LoopConfig::default());

    assert_eq!(out.stop_reason, StopReason::Completed);
    assert_eq!(provider.invocations(), 2, "failed attempt + the retry");
    // Exactly ONE committed invocation: only the retry's events emitted.
    let deltas: Vec<&String> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::TextDelta { text } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(
        deltas,
        vec!["recovered"],
        "the failed attempt left no trace"
    );
}

/// (c) CONTEXT OVERFLOW: the provider faults with the overflow marker →
/// the run ends `maintenance` (the owner resumes).
#[test]
fn scenario_c_context_overflow_ends_in_maintenance() {
    let provider = ScriptedProvider::new(vec![ScriptedRun::Fails(StreamError::Upstream(
        "request too large: context_overflow".into(),
    ))]);
    let fx = fixture();
    let reg = tool_registry(&fx);
    let (out, events, _ctx) = run(&provider, &reg, &fx, &LoopConfig::default());
    assert_eq!(out.stop_reason, StopReason::Maintenance);
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::AgentEnd {
            stop_reason: StopReason::Maintenance
        }
    )));
}

/// (d) MALFORMED ×5: five consecutive all-malformed turns — synthetic
/// recovery once, then the deterministic terminal stop at the fifth.
#[test]
fn scenario_d_malformed_tool_calls_terminal_at_five() {
    let runs: Vec<ScriptedRun> = (0..5)
        .map(|_| {
            ScriptedRun::Events(
                call_events("v", "void_unknown_tool", "{}")
                    .into_iter()
                    .chain(std::iter::once(done_completed()))
                    .collect(),
            )
        })
        .collect();
    let provider = ScriptedProvider::new(runs);
    let fx = fixture();
    let reg = tool_registry(&fx);
    let (out, _events, _ctx) = run(&provider, &reg, &fx, &LoopConfig::default());
    assert_eq!(out.stop_reason, StopReason::Paused, "the terminal stop");
    assert_eq!(out.turns, 5);
    assert_eq!(provider.invocations(), 5);
}

/// (e) STEER AT THE BOUNDARY: the tool's runner pushes a steer
/// mid-turn; it lands AFTER the tool batch as the next user message —
/// never mid-stream — and the loop continues with it in the context.
#[test]
fn scenario_e_steer_lands_at_the_next_boundary() {
    let provider = ScriptedProvider::new(vec![
        ScriptedRun::Events(
            call_events("t1", "steer_and_set", "{}")
                .into_iter()
                .chain(vec![
                    text_delta("running the scripted tool"),
                    done_completed(),
                ])
                .collect(),
        ),
        ScriptedRun::Events(vec![text_delta("steered work done"), done_completed()]),
    ]);
    let fx = fixture();
    let reg = tool_registry(&fx);
    let (out, _events, ctx) = run(&provider, &reg, &fx, &LoopConfig::default());

    assert_eq!(out.stop_reason, StopReason::Completed);
    // The steer message is IN the context, after the tool result.
    let steer_pos = ctx
        .messages()
        .iter()
        .position(|m| {
            m.content
                .iter()
                .any(|b| matches!(b, ContentBlock::Text { text } if text.contains("steered")))
        })
        .expect("the steer landed in the context");
    assert!(
        steer_pos >= 2,
        "the steer sits after the assistant + tool result (position {steer_pos})"
    );
}

/// (f) THE BUDGET: max_turns = 2 with an always-tool-calling model stops
/// the loop cleanly at `paused` after exactly two turns.
#[test]
fn scenario_f_budget_exhaustion_stops_cleanly() {
    let runs: Vec<ScriptedRun> = (0..3)
        .map(|_| {
            ScriptedRun::Events(
                call_events("t", "steer_and_set", "{}")
                    .into_iter()
                    .chain(std::iter::once(done_completed()))
                    .collect(),
            )
        })
        .collect();
    let provider = ScriptedProvider::new(runs);
    let fx = fixture();
    let reg = tool_registry(&fx);
    let config = LoopConfig {
        max_turns: 2,
        ..Default::default()
    };
    let (out, _events, _ctx) = run(&provider, &reg, &fx, &config);
    assert_eq!(out.stop_reason, StopReason::Paused);
    assert_eq!(out.turns, 2);
    assert_eq!(provider.invocations(), 2, "the third turn never invoked");
}

/// (h) SIGNED REASONING (rp8-replan W4): every block end closes the
/// thinking streamed before it, so blocks stay separate and an unsigned
/// block never takes the next block's signature; a redacted block is kept
/// verbatim; all in wire order; the open tail commits as before. None of
/// them reaches the event stream beyond the thinking text itself.
#[test]
fn scenario_h_signed_and_redacted_reasoning_commit_for_replay() {
    let provider = ScriptedProvider::new(vec![ScriptedRun::Events(vec![
        thinking_delta("first"),
        AssistantMessageEvent::ThinkingBlockEnd {
            signature: Some("sig-1".into()),
        },
        thinking_delta("unsigned"),
        AssistantMessageEvent::ThinkingBlockEnd { signature: None },
        thinking_delta("second"),
        AssistantMessageEvent::ThinkingBlockEnd {
            signature: Some("sig-2".into()),
        },
        AssistantMessageEvent::RedactedThinking {
            data: "opaque".into(),
        },
        thinking_delta("tail"),
        text_delta("done"),
        done_completed(),
    ])]);
    let fx = fixture();
    let reg = tool_registry(&fx);
    let (out, events, ctx) = run(&provider, &reg, &fx, &LoopConfig::default());
    assert_eq!(out.stop_reason, StopReason::Completed);
    let last = ctx.messages().last().expect("the reply");
    assert_eq!(last.role, Role::Assistant);
    assert_eq!(
        last.content,
        vec![
            ContentBlock::Text {
                text: "done".into()
            },
            ContentBlock::Thinking {
                text: "first".into(),
                signature: Some("sig-1".into()),
            },
            ContentBlock::Thinking {
                text: "unsigned".into(),
                signature: None,
            },
            ContentBlock::Thinking {
                text: "second".into(),
                signature: Some("sig-2".into()),
            },
            ContentBlock::RedactedThinking {
                data: "opaque".into()
            },
            ContentBlock::Thinking {
                text: "tail".into(),
                signature: None,
            },
        ]
    );
    let shown: String = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ThinkingDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        shown, "firstunsignedsecondtail",
        "signatures and redacted data are never shown"
    );
}

/// (i) THE OLLAMA TRUNCATED CALL (rp8-replan W4): the wire's own bytes
/// through the loop. A call whose string arguments were cut pauses the
/// run before any tool round: the call is committed to the context (the
/// record keeps it), the tool never runs, and the next request pairs it
/// with the "no result" note and sends its arguments as `{}`.
#[test]
fn scenario_i_ollama_truncated_call_pauses_and_is_kept() {
    let provider = brain_coder_core::stream::FixtureStreamFn::ollama_chat(
        include_bytes!("fixtures/ollama-chat/truncated_tool_call.ndjson").to_vec(),
    );
    let fx = fixture();
    let reg = tool_registry(&fx);
    let mut context = AppendOnlyContext::new();
    context.append(Message {
        role: Role::User,
        content: vec![ContentBlock::Text {
            text: "write the file".into(),
        }],
    });
    let out = run_loop(
        brain_coder_core::loop_::run_loop::LoopDeps {
            stream_fn: &provider,
            registry: &reg,
            env: &loop_env(),
            queues: &fx.queues,
            cancel: &|| false,
            config: &LoopConfig::default(),
            emit: &mut |_| {},
        },
        &mut context,
    );
    assert_eq!(out.stop_reason, StopReason::Paused);
    let last = context.messages().last().expect("the reply");
    assert_eq!(last.role, Role::Assistant);
    let call_name = last.content.iter().find_map(|b| match b {
        ContentBlock::ToolUse { name, .. } => Some(name.as_str()),
        _ => None,
    });
    assert_eq!(call_name, Some("write"), "the cut call is kept: {last:?}");
    assert!(
        !context.messages().iter().any(|m| m
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::ToolResult { .. }))),
        "the tool never ran"
    );
    let body = brain_coder_core::provider::encode_ollama_chat_request(
        &StreamRequest {
            model: "m",
            messages: context.messages(),
            max_output_tokens: 8,
            tools: &[],
        },
        &brain_coder_core::provider::OllamaCompat::default(),
    )
    .expect("the paused context still encodes");
    let messages = body["messages"].as_array().expect("messages");
    assert_eq!(
        messages[1]["tool_calls"][0]["function"]["arguments"],
        serde_json::json!({})
    );
    assert_eq!(messages[2]["role"], "tool");
    assert_eq!(messages[2]["tool_name"], "write");
}

/// (j) THE PI-NATIVE CALL AFTER THINKING (rp8-replan W4, the W4d review's
/// finding): a reply whose call sits after a thinking block at content
/// index 1 commits exactly ONE call — no empty ghost call at slot 0 — and
/// the next request still encodes.
#[test]
fn scenario_j_pi_native_call_after_thinking_commits_one_call() {
    let provider = brain_coder_core::stream::FixtureStreamFn::pi_native(
        include_bytes!("fixtures/pi-native/signed_thinking_tool_call.sse").to_vec(),
    );
    let fx = fixture();
    let reg = tool_registry(&fx);
    let mut context = AppendOnlyContext::new();
    context.append(Message {
        role: Role::User,
        content: vec![ContentBlock::Text {
            text: "read a.rs".into(),
        }],
    });
    let config = LoopConfig {
        max_turns: 1,
        ..Default::default()
    };
    run_loop(
        brain_coder_core::loop_::run_loop::LoopDeps {
            stream_fn: &provider,
            registry: &reg,
            env: &loop_env(),
            queues: &fx.queues,
            cancel: &|| false,
            config: &config,
            emit: &mut |_| {},
        },
        &mut context,
    );
    let reply = context
        .messages()
        .iter()
        .find(|m| m.role == Role::Assistant)
        .expect("the reply");
    let calls: Vec<(&str, &str)> = reply
        .content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::ToolUse { id, name, .. } => Some((id.as_str(), name.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(calls, vec![("toolu_1", "read"), ("toolu_2", "list")]);
    brain_coder_core::provider::encode_pi_native_request(&StreamRequest {
        model: "m",
        messages: context.messages(),
        max_output_tokens: 8,
        tools: &[],
    })
    .expect("the next request encodes");
}

/// (g) CANCEL (A4 rehearsal): the tool sets the cancel flag; the run
/// ends `cancelled` — never `completed` — and takes no further turns.
/// The real seam enforces the same law at RP6 by dropping the receiver.
#[test]
fn scenario_g_cancel_ends_cancelled_never_completed() {
    let provider = ScriptedProvider::new(vec![
        ScriptedRun::Events(
            call_events("t1", "steer_and_set", r#"{"cancel":true}"#)
                .into_iter()
                .chain(std::iter::once(done_completed()))
                .collect(),
        ),
        ScriptedRun::Events(vec![text_delta("should never stream"), done_completed()]),
    ]);
    let fx = fixture();
    let reg = tool_registry(&fx);
    let (out, events, _ctx) = run(&provider, &reg, &fx, &LoopConfig::default());
    assert_eq!(out.stop_reason, StopReason::Cancelled);
    assert_eq!(out.turns, 1, "the cancelled run never took a second turn");
    assert_eq!(provider.invocations(), 1);
    assert!(
        !events.iter().any(|e| matches!(
            e,
            AgentEvent::AgentEnd {
                stop_reason: StopReason::Completed
            }
        )),
        "a cancelled run never reports completed"
    );
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::AgentEnd {
            stop_reason: StopReason::Cancelled
        }
    )));
}

/// The compile-level law: the crate carries NO tokio dependency and NO
/// `async` anywhere in its loop-line source — the loop is a pull state
/// machine (note 06 §5; the seam owns the runtime at RP6).
#[test]
fn the_loop_has_no_async_and_no_tokio() {
    let manifest = include_str!("../Cargo.toml");
    assert!(
        !manifest.contains("tokio"),
        "the crate's Cargo.toml must not name tokio"
    );
    for (file, src) in [
        ("loop_/mod.rs", include_str!("../src/loop_/mod.rs") as &str),
        (
            "loop_/run_loop.rs",
            include_str!("../src/loop_/run_loop.rs"),
        ),
        (
            "loop_/attempts.rs",
            include_str!("../src/loop_/attempts.rs"),
        ),
        (
            "loop_/breakers.rs",
            include_str!("../src/loop_/breakers.rs"),
        ),
        (
            "loop_/accounting.rs",
            include_str!("../src/loop_/accounting.rs"),
        ),
        ("stream.rs", include_str!("../src/stream.rs")),
    ] {
        assert!(
            !src.contains("async fn") && !src.contains("async move"),
            "{file} carries an async fn — the loop is a pull state machine"
        );
        assert!(
            !src.contains("tokio::"),
            "{file} references tokio — the seam owns the runtime"
        );
    }
    let _ = PathBuf::new(); // silence the unused-import lint when cfg strips
}

/// (k) AN ANTHROPIC CALL AFTER REASONING COMMITS ONE CALL: the wire puts
/// thinking, redacted thinking and text ahead of `tool_use` (content index
/// 3); the adapter's dense slots mean the loop commits exactly the real
/// call — no empty-id ghost padded in below it — and the next Messages
/// request encodes. The pi-native twin of this law is scenario (j).
#[test]
fn scenario_k_anthropic_call_after_thinking_commits_one_call() {
    let provider = brain_coder_core::stream::FixtureStreamFn::anthropic(
        include_bytes!("fixtures/anthropic/signed_thinking_redacted.sse").to_vec(),
    );
    let fx = fixture();
    let reg = tool_registry(&fx);
    let mut context = AppendOnlyContext::new();
    context.append(Message {
        role: Role::User,
        content: vec![ContentBlock::Text {
            text: "read a.rs".into(),
        }],
    });
    let config = LoopConfig {
        max_turns: 1,
        ..Default::default()
    };
    run_loop(
        brain_coder_core::loop_::run_loop::LoopDeps {
            stream_fn: &provider,
            registry: &reg,
            env: &loop_env(),
            queues: &fx.queues,
            cancel: &|| false,
            config: &config,
            emit: &mut |_| {},
        },
        &mut context,
    );
    let reply = context
        .messages()
        .iter()
        .find(|m| m.role == Role::Assistant)
        .expect("the reply");
    let calls: Vec<(&str, &str)> = reply
        .content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::ToolUse { id, name, .. } => Some((id.as_str(), name.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(calls, vec![("toolu_01", "read")]);
    brain_coder_core::provider::encode_anthropic_messages_request(
        &StreamRequest {
            model: "m",
            messages: context.messages(),
            max_output_tokens: 8,
            tools: &[],
        },
        &brain_coder_core::provider::AnthropicCompat::default(),
    )
    .expect("the next request encodes");
}

/// Every `arguments` / `input` value on an object that names `tool`, at
/// any depth of an encoded body (the five wires nest the call differently).
fn replayed_arguments(body: &serde_json::Value, tool: &str, out: &mut Vec<serde_json::Value>) {
    match body {
        serde_json::Value::Object(map) => {
            if map.get("name").and_then(|n| n.as_str()) == Some(tool) {
                for key in ["arguments", "input"] {
                    if let Some(v) = map.get(key) {
                        out.push(v.clone());
                    }
                }
            }
            for v in map.values() {
                replayed_arguments(v, tool, out);
            }
        }
        serde_json::Value::Array(items) => {
            for v in items {
                replayed_arguments(v, tool, out);
            }
        }
        _ => {}
    }
}

/// Encode `messages` on all five wires; each call to `tool` must replay as
/// an empty JSON object: a string "{}" on the two string wires
/// (completions, responses), an object {} on the other three.
fn assert_every_wire_replays_an_empty_object(messages: &[Message], tool: &str) {
    use brain_coder_core::provider::{
        AnthropicCompat, OllamaCompat, OpenAiCompat, encode_anthropic_messages_request,
        encode_ollama_chat_request, encode_openai_completions_request,
        encode_openai_responses_request, encode_pi_native_request,
    };
    let request = StreamRequest {
        model: "m",
        messages,
        max_output_tokens: 64,
        tools: &[],
    };
    let bodies = [
        (
            "completions",
            encode_openai_completions_request(&request, &OpenAiCompat::default()),
        ),
        ("responses", encode_openai_responses_request(&request)),
        (
            "messages",
            encode_anthropic_messages_request(&request, &AnthropicCompat::default()),
        ),
        (
            "ollama-chat",
            encode_ollama_chat_request(&request, &OllamaCompat::default()),
        ),
        ("pi-native", encode_pi_native_request(&request)),
    ];
    for (wire, body) in bodies {
        assert!(body.is_ok(), "{wire} must encode the replay: {body:?}");
        let body = body.expect("encodes");
        let mut found = Vec::new();
        replayed_arguments(&body, tool, &mut found);
        assert_eq!(found.len(), 1, "{wire}: one replayed call in {body}");
        let ok = match wire {
            "completions" | "responses" => found[0] == serde_json::json!("{}"),
            _ => found[0] == serde_json::json!({}),
        };
        assert!(ok, "{wire} replays {} for the call", found[0]);
    }
}

/// rp8-replan S6 prep (S2 §4c): a call whose arguments fail to assemble
/// is replayed as an empty object, never as "" (llama-server answered
/// every later turn with HTTP 500). The tool is not run on the broken
/// arguments; its result says why, so the model can resend.
#[test]
fn a_call_whose_arguments_fail_to_assemble_replays_as_an_empty_object() {
    let provider = ScriptedProvider::new(vec![
        ScriptedRun::Events(
            call_events("bad", "steer_and_set", "{\"cancel\"")
                .into_iter()
                .chain(std::iter::once(done_completed()))
                .collect(),
        ),
        ScriptedRun::Events(vec![text_delta("resent"), done_completed()]),
    ]);
    let fx = fixture();
    let reg = tool_registry(&fx);
    let (out, _events, ctx) = run(&provider, &reg, &fx, &LoopConfig::default());
    assert_eq!(out.stop_reason, StopReason::Completed);
    let replayed: Vec<&str> = ctx
        .messages()
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            ContentBlock::ToolUse { arguments_json, .. } => Some(arguments_json.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(replayed, vec!["{}"], "the context keeps an empty object");
    let result = ctx
        .messages()
        .iter()
        .flat_map(|m| m.content.iter())
        .find_map(|b| match b {
            ContentBlock::ToolResult { ok, preview, .. } => Some((*ok, preview.clone())),
            _ => None,
        })
        .expect("the call has a result");
    assert!(!result.0, "the call is refused, not run");
    assert!(
        result.1.contains("not valid JSON"),
        "the refusal says why: {}",
        result.1
    );
    assert!(
        !ctx.messages().iter().any(|m| m
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::Text { text } if text.contains("steered")))),
        "the tool did not run on the broken arguments"
    );
    assert_every_wire_replays_an_empty_object(ctx.messages(), "steer_and_set");
}

/// The encoder half, pinned per wire: a context that already holds a
/// call with empty arguments (a restored history, a call that never
/// closed) still encodes on every wire as an empty object.
#[test]
fn an_empty_arguments_call_replays_as_an_empty_object_on_every_wire() {
    let messages = vec![
        Message {
            role: Role::User,
            content: vec![ContentBlock::Text { text: "go".into() }],
        },
        Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "call_1".into(),
                name: "read".into(),
                arguments_json: String::new(),
            }],
        },
        Message {
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                call_id: "call_1".into(),
                ok: false,
                preview: "refused".into(),
                truncated: false,
            }],
        },
    ];
    assert_every_wire_replays_an_empty_object(&messages, "read");
}

/// Run one call of a tool that returns `body`; give back the result the
/// model sees (ok, content, truncated) and the display preview the
/// update event carried.
fn one_result(body: String) -> (bool, String, bool, String) {
    let tool = ToolDef::new(
        "long_result",
        "returns a fixed body",
        r#"{"type":"object","properties":{}}"#,
        move |_env, _args| Ok(body.clone()),
    );
    let reg = ToolRegistry::from_defs(vec![tool]);
    let provider = ScriptedProvider::new(vec![
        ScriptedRun::Events(
            call_events("c1", "long_result", "{}")
                .into_iter()
                .chain(std::iter::once(done_completed()))
                .collect(),
        ),
        ScriptedRun::Events(vec![text_delta("done"), done_completed()]),
    ]);
    let fx = fixture();
    let (out, events, ctx) = run(&provider, &reg, &fx, &LoopConfig::default());
    assert_eq!(out.stop_reason, StopReason::Completed);
    let (ok, content, truncated) = ctx
        .messages()
        .iter()
        .flat_map(|m| m.content.iter())
        .find_map(|b| match b {
            ContentBlock::ToolResult {
                ok,
                preview,
                truncated,
                ..
            } => Some((*ok, preview.clone(), *truncated)),
            _ => None,
        })
        .expect("the call has a result");
    let display = events
        .iter()
        .find_map(|e| match e {
            AgentEvent::ToolExecutionUpdate { preview, .. } => Some(preview.clone()),
            _ => None,
        })
        .expect("the call has an update event");
    (ok, content, truncated, display)
}

/// rp8-replan S6 (found by the seed run on Arm 1): the 200-byte display
/// cut fell inside the read tool's `→` marker and panicked the loop. The
/// display preview is cut on the char boundary at or below 200 bytes.
#[test]
fn a_long_tool_result_is_cut_on_a_char_boundary() {
    // 199 ASCII bytes, then `→` at bytes 199..202.
    let body = format!("{}{}tail", "a".repeat(199), '\u{2192}');
    let (ok, content, truncated, display) = one_result(body.clone());
    assert!(ok);
    assert_eq!(display, "a".repeat(199), "display cut at the boundary");
    assert_eq!(content, body, "the model sees the whole result");
    assert!(!truncated);
}

/// rp8-replan pre-S7 (operator: "Raise to 16 KiB"): a result over the
/// 200-byte display preview reaches the model whole, up to 16 KiB.
#[test]
fn a_result_over_200_bytes_reaches_the_model_whole_up_to_16_kib() {
    let body = "b".repeat(16 * 1024);
    let (ok, content, truncated, display) = one_result(body.clone());
    assert!(ok);
    assert_eq!(content, body, "16 KiB reaches the model whole");
    assert!(!truncated);
    assert_eq!(display.len(), 200, "the display preview stays 200 bytes");
}

/// Over 16 KiB, the model's copy is cut on a char boundary and ends in a
/// marker the model can see.
#[test]
fn a_result_over_16_kib_is_cut_on_a_char_boundary_with_a_marker() {
    let body = format!("{}{}tail", "c".repeat(16 * 1024 - 1), '\u{2192}');
    let (ok, content, truncated, _display) = one_result(body.clone());
    assert!(ok);
    assert!(truncated, "the result says truncated");
    let kept = "c".repeat(16 * 1024 - 1);
    assert!(content.starts_with(&kept), "the head is kept");
    let marker = &content[kept.len()..];
    assert!(
        !marker.contains('\u{2192}'),
        "cut before the char: {marker}"
    );
    assert_eq!(
        marker,
        format!(
            "\n[truncated by the harness: {} of {} bytes shown]",
            kept.len(),
            body.len()
        ),
        "the marker names what was cut"
    );
}

/// rp8-replan P0.1: an `invalid_prompt` refusal gets exactly ONE
/// repaired resend. The classifier used to spend the single allowance and
/// the caller asked again, so the resend never fired.
#[test]
fn an_invalid_prompt_refusal_gets_exactly_one_resend() {
    for refused in [
        ScriptedRun::Refuses(StreamError::Upstream("invalid_prompt".into())),
        ScriptedRun::Fails(StreamError::Upstream("invalid_prompt".into())),
    ] {
        let provider = ScriptedProvider::new(vec![
            refused,
            ScriptedRun::Events(vec![text_delta("resent"), done_completed()]),
        ]);
        let fx = fixture();
        let reg = tool_registry(&fx);
        let (out, _events, _ctx) = run(&provider, &reg, &fx, &LoopConfig::default());
        assert_eq!(out.stop_reason, StopReason::Completed, "the resend fired");
        assert_eq!(provider.invocations(), 2);
    }

    // A second invalid_prompt is not resent: the run pauses, and the
    // retry budget is not spent on it.
    let provider = ScriptedProvider::new(vec![
        ScriptedRun::Refuses(StreamError::Upstream("invalid_prompt".into())),
        ScriptedRun::Refuses(StreamError::Upstream("invalid_prompt".into())),
        ScriptedRun::Events(vec![text_delta("never"), done_completed()]),
    ]);
    let fx = fixture();
    let reg = tool_registry(&fx);
    let (out, _events, _ctx) = run(&provider, &reg, &fx, &LoopConfig::default());
    assert_eq!(out.stop_reason, StopReason::Paused);
    assert_eq!(provider.invocations(), 2, "one resend, then the stop");
}

/// The notes the loop added to the context, in order.
fn harness_notes(ctx: &AppendOnlyContext) -> Vec<String> {
    ctx.messages()
        .iter()
        .filter(|m| m.role == Role::User)
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            ContentBlock::Text { text } if text.starts_with("[harness]") => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// rp8-replan P2.2: the model is told its remaining turns when 5 remain
/// and when 1 remains, once each, riding the tool results (after the
/// stable prefix).
#[test]
fn the_loop_tells_the_model_when_five_and_one_turns_remain() {
    let runs: Vec<ScriptedRun> = (0..7)
        .map(|_| {
            ScriptedRun::Events(
                call_events("t", "steer_and_set_quiet", "{}")
                    .into_iter()
                    .chain(std::iter::once(done_completed()))
                    .collect(),
            )
        })
        .collect();
    let provider = ScriptedProvider::new(runs);
    let fx = fixture();
    let quiet = ToolDef::new(
        "steer_and_set_quiet",
        "a no-op tool",
        r#"{"type":"object","properties":{}}"#,
        |_env, _args| Ok("ok".to_string()),
    );
    let reg = ToolRegistry::from_defs(vec![quiet]);
    let config = LoopConfig {
        max_turns: 7,
        budget_nudges: true,
        ..Default::default()
    };
    let (out, _events, ctx) = run(&provider, &reg, &fx, &config);
    assert_eq!(out.stop_reason, StopReason::Paused);
    let notes = harness_notes(&ctx);
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes[0].contains("5 turns left"), "{}", notes[0]);
    assert!(notes[1].contains("1 turn left"), "{}", notes[1]);
    // The 5-left note follows turn 2's results (7 - 2 = 5).
    let user_msgs: Vec<&Message> = ctx
        .messages()
        .iter()
        .filter(|m| m.role == Role::User)
        .collect();
    assert!(
        user_msgs[2]
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::Text { text } if text.contains("5 turns left")))
    );
}

fn quiet_registry() -> ToolRegistry<'static> {
    let quiet = ToolDef::new(
        "probe",
        "a no-op tool",
        r#"{"type":"object","properties":{"n":{"type":"integer"}}}"#,
        |_env, _args| Ok("same answer".to_string()),
    );
    ToolRegistry::from_defs(vec![quiet])
}

fn calling(args: &[&str]) -> ScriptedProvider {
    ScriptedProvider::new(
        args.iter()
            .map(|a| {
                ScriptedRun::Events(
                    call_events("t", "probe", a)
                        .into_iter()
                        .chain(std::iter::once(done_completed()))
                        .collect(),
                )
            })
            .collect(),
    )
}

fn tool_results(ctx: &AppendOnlyContext) -> Vec<String> {
    ctx.messages()
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            ContentBlock::ToolResult { preview, .. } => Some(preview.clone()),
            _ => None,
        })
        .collect()
}

/// rp8-replan P4.1: the same call (tool and arguments) a third time is
/// warned; a fourth ends the run, end reason `stalled`, without running.
#[test]
fn a_repeated_identical_call_is_warned_then_ends_the_run_stalled() {
    use brain_coder_core::loop_::run_loop::EndDetail;
    let provider = calling(&[r#"{"n":1}"#; 6]);
    let fx = fixture();
    let reg = quiet_registry();
    let config = LoopConfig::coding(30);
    let (out, _events, ctx) = run(&provider, &reg, &fx, &config);
    assert_eq!(out.stop_reason, StopReason::Paused);
    assert_eq!(out.end, EndDetail::Stalled);
    assert_eq!(out.turns, 4);
    let results = tool_results(&ctx);
    assert_eq!(results.len(), 4);
    assert!(!results[1].contains("[harness]"));
    assert!(results[2].contains("3 times"), "{}", results[2]);
    assert!(results[3].contains("ended"), "{}", results[3]);
    assert!(!results[3].contains("same answer"), "the 4th never ran");

    // Different arguments are different calls.
    let provider = calling(&[r#"{"n":1}"#, r#"{"n":2}"#, r#"{"n":1}"#, r#"{"n":2}"#]);
    let (out, _e, _c) = run(&provider, &reg, &fixture(), &LoopConfig::coding(4));
    assert_eq!(out.end, EndDetail::TurnBudget);
}

/// rp8-replan P4.2: no successful edit by turn 15 gets one nudge, riding
/// turn 15's results; it is not repeated.
#[test]
fn no_edit_by_turn_fifteen_gets_one_nudge() {
    let args: Vec<String> = (0..18).map(|i| format!(r#"{{"n":{i}}}"#)).collect();
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let provider = calling(&refs);
    let reg = quiet_registry();
    let (_out, _e, ctx) = run(&provider, &reg, &fixture(), &LoopConfig::coding(18));
    let results = tool_results(&ctx);
    let nudged: Vec<usize> = ctx
        .messages()
        .iter()
        .filter(|m| m.role == Role::User)
        .enumerate()
        .filter(|(_, m)| {
            m.content.iter().any(
                |b| matches!(b, ContentBlock::Text { text } if text.contains("no file has been changed")),
            )
        })
        .map(|(i, _)| i)
        .collect();
    assert_eq!(nudged, vec![15], "after turn 15's results (user msg 15)");
    assert_eq!(results.len(), 18);
}

/// rp8-replan P4.3 (D4): a call to a tool that is not offered is refused
/// with the offered list and counted; the third ends the run, end reason
/// `unoffered_tools`. Nothing ran.
#[test]
fn three_unoffered_tool_calls_end_the_run() {
    use brain_coder_core::loop_::run_loop::EndDetail;
    let runs: Vec<ScriptedRun> = (0..5)
        .map(|_| {
            ScriptedRun::Events(
                call_events("b", "bash", r#"{"cmd":"ls"}"#)
                    .into_iter()
                    .chain(std::iter::once(done_completed()))
                    .collect(),
            )
        })
        .collect();
    let provider = ScriptedProvider::new(runs);
    let reg = quiet_registry();
    let (out, _e, ctx) = run(&provider, &reg, &fixture(), &LoopConfig::coding(30));
    assert_eq!(out.stop_reason, StopReason::Paused);
    assert_eq!(out.end, EndDetail::UnofferedTools);
    assert_eq!(out.turns, 3);
    let results = tool_results(&ctx);
    assert_eq!(results.len(), 3);
    for r in &results {
        assert!(r.contains("bash is not offered"), "{r}");
        assert!(r.contains("the tools are: probe"), "{r}");
    }
    assert!(results[2].contains("run ended"), "{}", results[2]);
}

/// rp8-replan P3.1: once the context passes the threshold, every tool
/// result but the last K becomes a one-line stub naming the call, in one
/// batch; the call/result pairing is kept; the prefix then stays stable
/// until the next batch.
#[test]
fn old_tool_results_are_cleared_in_one_batch_past_the_threshold() {
    use brain_coder_core::loop_::run_loop::ClearPolicy;
    let big = "y".repeat(4_000);
    let tool = ToolDef::new(
        "read",
        "returns a big body",
        r#"{"type":"object","properties":{"path":{"type":"string"}}}"#,
        move |_env, _args| Ok(big.clone()),
    );
    let reg = ToolRegistry::from_defs(vec![tool]);
    let args: Vec<String> = (0..8).map(|i| format!(r#"{{"path":"f{i}.rs"}}"#)).collect();
    let mut runs: Vec<ScriptedRun> = args
        .iter()
        .map(|a| {
            ScriptedRun::Events(
                call_events(&format!("c{a}"), "read", a)
                    .into_iter()
                    .chain(std::iter::once(done_completed()))
                    .collect(),
            )
        })
        .collect();
    runs.push(ScriptedRun::Events(vec![
        text_delta("done"),
        done_completed(),
    ]));
    // The completion gate's turn (the preset is on).
    runs.push(final_text_run());
    let provider = ScriptedProvider::new(runs);
    let config = LoopConfig {
        // ~1,000 tokens per result: past 5,000 tokens the batch fires.
        clear_tool_results: Some(ClearPolicy {
            threshold_tokens: 5_000,
            keep_last: 2,
            rearm_growth_tokens: 0,
        }),
        ..LoopConfig::coding(20)
    };
    let (out, _e, ctx) = run(&provider, &reg, &fixture(), &config);
    assert_eq!(out.stop_reason, StopReason::Completed);
    let results = tool_results(&ctx);
    assert_eq!(results.len(), 8, "every call keeps its result block");
    let cleared: Vec<&String> = results.iter().filter(|r| r.contains("cleared")).collect();
    assert!(!cleared.is_empty(), "a batch fired");
    assert!(
        results[0].starts_with("[result of read f0.rs cleared"),
        "{}",
        results[0]
    );
    // The last two are always whole.
    assert_eq!(results[7].len(), 4_000);
    assert_eq!(results[6].len(), 4_000);
    // The context stays under the threshold plus one turn's growth.
    let tokens = ctx.assemble_bytes().len() / 4;
    assert!(tokens < 5_000 + 1_500, "{tokens}");
}

/// A read tool for the clearing pins: `big*` paths return ~4,000 tokens,
/// any other path a two-byte body.
fn sized_read_registry() -> ToolRegistry<'static> {
    let tool = ToolDef::new(
        "read",
        "returns a body sized by its path",
        r#"{"type":"object","properties":{"path":{"type":"string"}}}"#,
        |_env, args| {
            Ok(if args.contains("\"big") {
                "y".repeat(16_000)
            } else {
                "ok".to_string()
            })
        },
    );
    ToolRegistry::from_defs(vec![tool])
}

fn read_runs(paths: &[&str]) -> Vec<ScriptedRun> {
    let mut runs: Vec<ScriptedRun> = paths
        .iter()
        .enumerate()
        .map(|(i, p)| {
            ScriptedRun::Events(
                call_events(&format!("c{i}"), "read", &format!(r#"{{"path":"{p}"}}"#))
                    .into_iter()
                    .chain(std::iter::once(done_completed()))
                    .collect(),
            )
        })
        .collect();
    // Two final replies: the completion gate (on in the coding preset)
    // answers the first with a note.
    runs.push(ScriptedRun::Events(vec![
        text_delta("done"),
        done_completed(),
    ]));
    runs.push(ScriptedRun::Events(vec![
        text_delta("done"),
        done_completed(),
    ]));
    runs
}

fn stubs_in(request: &[String]) -> usize {
    request
        .iter()
        .map(|m| m.matches("[result of read").count())
        .sum()
}

fn clearing_config() -> LoopConfig {
    use brain_coder_core::loop_::run_loop::ClearPolicy;
    LoopConfig {
        clear_tool_results: Some(ClearPolicy {
            threshold_tokens: 5_000,
            keep_last: 2,
            rearm_growth_tokens: 4_000,
        }),
        ..LoopConfig::coding(30)
    }
}

/// rp8-replan pre-S7': once a batch has fired, a turn that adds little
/// does not clear again, even while the kept results alone stay above
/// the threshold: every later request extends the one before it, so the
/// engine's prefix cache holds. (The S6' pilot's evidence: with
/// re-clearing every turn, the last 8 requests of one task each reused
/// only ~2.7k cached tokens.)
#[test]
fn clearing_fires_once_and_not_again_without_growth() {
    let provider =
        ScriptedProvider::new(read_runs(&["big0", "big1", "big2", "s0", "s1", "s2", "s3"]));
    let reg = sized_read_registry();
    let (out, _e, _ctx) = run(&provider, &reg, &fixture(), &clearing_config());
    assert_eq!(out.stop_reason, StopReason::Completed);
    let requests = provider.requests.lock().expect("requests").clone();
    let first = requests
        .iter()
        .position(|r| stubs_in(r) > 0)
        .expect("a batch fired");
    for (i, pair) in requests[first..].windows(2).enumerate() {
        let (a, b) = (&pair[0], &pair[1]);
        assert!(
            b.len() >= a.len() && b[..a.len()] == a[..],
            "request {} rewrote the prefix of request {}",
            first + i + 1,
            first + i
        );
    }
    assert_eq!(stubs_in(requests.last().expect("last")), 1, "one batch");
}

/// The other face: after the context has grown past the last batch's
/// size by the re-arm margin, the next batch fires.
#[test]
fn clearing_fires_again_after_real_growth() {
    let provider = ScriptedProvider::new(read_runs(&["big0", "big1", "big2", "big3", "big4"]));
    let reg = sized_read_registry();
    let (out, _e, _ctx) = run(&provider, &reg, &fixture(), &clearing_config());
    assert_eq!(out.stop_reason, StopReason::Completed);
    let requests = provider.requests.lock().expect("requests").clone();
    let counts: Vec<usize> = requests.iter().map(|r| stubs_in(r)).collect();
    let rises = counts.windows(2).filter(|w| w[1] > w[0]).count();
    assert!(rises >= 2, "a second batch fired after growth: {counts:?}");
}

/// rp8-replan pre-S7': the native loop's per-task wall cap. Checked at
/// each turn start: once the run's wall time has passed the cap, the run
/// ends `wall_cap` (paused, so the workspace stands as left) before the
/// next request is sent.
#[test]
fn the_wall_cap_ends_the_run_at_the_next_turn_start() {
    use brain_coder_core::loop_::run_loop::EndDetail;
    let tool = ToolDef::new(
        "read",
        "takes a little time",
        r#"{"type":"object","properties":{"path":{"type":"string"}}}"#,
        |_env, _args| {
            std::thread::sleep(std::time::Duration::from_millis(30));
            Ok("ok".to_string())
        },
    );
    let reg = ToolRegistry::from_defs(vec![tool]);
    let provider = ScriptedProvider::new(read_runs(&["a", "b", "c"]));
    let config = LoopConfig {
        max_wall: Some(std::time::Duration::from_millis(10)),
        ..LoopConfig::coding(30)
    };
    let (out, _e, _ctx) = run(&provider, &reg, &fixture(), &config);
    assert_eq!(out.end, EndDetail::WallCap);
    assert_eq!(out.stop_reason, StopReason::Paused);
    assert_eq!(
        out.turns, 1,
        "the first turn ran; the cap stopped the second"
    );
    assert_eq!(provider.invocations(), 1);
}

/// The coding preset's clearing values: a batch past 52k estimated
/// tokens (on a 64k window, leaving room for one full reply and one
/// capped tool result), the last 4 results kept, and the next batch
/// only after 8k of growth. Each batch costs these engines a re-read
/// from an earlier prompt end, so batches are kept rare.
#[test]
fn the_coding_preset_clears_rarely() {
    use brain_coder_core::loop_::run_loop::{ClearPolicy, DEFAULT_CLEAR_POLICY};
    assert_eq!(
        DEFAULT_CLEAR_POLICY,
        ClearPolicy {
            threshold_tokens: 52_000,
            keep_last: 4,
            rearm_growth_tokens: 8_000,
        }
    );
    assert_eq!(
        LoopConfig::coding(30).clear_tool_results,
        Some(DEFAULT_CLEAR_POLICY)
    );
}

/// Twelve 4k-token results (about 48.6k estimated) stay whole under the
/// coding preset: no request carries a stub.
#[test]
fn the_coding_preset_does_not_clear_below_52k() {
    let paths: Vec<String> = (0..12).map(|i| format!("big{i}")).collect();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let provider = ScriptedProvider::new(read_runs(&paths));
    let reg = sized_read_registry();
    let (out, _e, _ctx) = run(&provider, &reg, &fixture(), &LoopConfig::coding(30));
    assert_eq!(out.stop_reason, StopReason::Completed);
    let requests = provider.requests.lock().expect("requests").clone();
    let counts: Vec<usize> = requests.iter().map(|r| stubs_in(r)).collect();
    assert!(
        counts.iter().all(|&c| c == 0),
        "no clearing below 52k: {counts:?}"
    );
}

/// Fourteen such results pass 52k: the coding preset still clears.
#[test]
fn the_coding_preset_clears_past_52k() {
    let paths: Vec<String> = (0..14).map(|i| format!("big{i}")).collect();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let provider = ScriptedProvider::new(read_runs(&paths));
    let reg = sized_read_registry();
    let (out, _e, _ctx) = run(&provider, &reg, &fixture(), &LoopConfig::coding(30));
    assert_eq!(out.stop_reason, StopReason::Completed);
    let requests = provider.requests.lock().expect("requests").clone();
    let last = requests.last().expect("a request");
    assert!(stubs_in(last) >= 1, "a batch fired past 52k");
}

use brain_coder_core::loop_::run_loop::EndDetail as CapEnd;

fn done_paused() -> AssistantMessageEvent {
    AssistantMessageEvent::Done {
        stop_reason: StopReason::Paused,
    }
}

/// A turn whose tool call the output cap cut off (the wire stops it
/// paused, the arguments half-written).
fn capped_call_run() -> ScriptedRun {
    ScriptedRun::Events(vec![
        AssistantMessageEvent::ToolCallStart {
            index: 0,
            id: "cut".into(),
            name: "probe".into(),
        },
        AssistantMessageEvent::ToolCallArgsDelta {
            index: 0,
            args_fragment: r#"{"n": 12"#.into(),
        },
        done_paused(),
    ])
}

fn probe_run(n: u32) -> ScriptedRun {
    ScriptedRun::Events(
        call_events(&format!("p{n}"), "probe", &format!(r#"{{"n":{n}}}"#))
            .into_iter()
            .chain(std::iter::once(done_completed()))
            .collect(),
    )
}

fn final_text_run() -> ScriptedRun {
    ScriptedRun::Events(vec![text_delta("done"), done_completed()])
}

fn tool_uses(ctx: &AppendOnlyContext) -> Vec<String> {
    ctx.messages()
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            ContentBlock::ToolUse { id, .. } => Some(id.clone()),
            _ => None,
        })
        .collect()
}

/// Output-cap recovery: a tool call cut off at the output cap never
/// runs and never enters the context; the model is told, in one harness
/// note, and its next turn proceeds.
#[test]
fn a_capped_tool_call_runs_nothing_and_the_model_retries() {
    // (The last reply is the completion gate's turn: the preset is on.)
    let provider = ScriptedProvider::new(vec![
        capped_call_run(),
        probe_run(1),
        final_text_run(),
        final_text_run(),
    ]);
    let reg = quiet_registry();
    let (out, _e, ctx) = run(&provider, &reg, &fixture(), &LoopConfig::coding(30));
    assert_eq!(out.stop_reason, StopReason::Completed);
    assert_eq!(out.end, CapEnd::Completed);
    assert_eq!(
        tool_uses(&ctx),
        vec!["p1".to_string()],
        "the cut call is gone"
    );
    assert_eq!(tool_results(&ctx).len(), 1, "only the retried call ran");
    let notes = harness_notes(&ctx);
    assert!(
        notes
            .iter()
            .any(|n| n.contains("output limit") && n.contains("no tool ran")),
        "the model is told: {notes:?}"
    );
}

/// Three cut-off turns in a row end the run, end reason `output_cap`;
/// nothing ran.
#[test]
fn three_capped_turns_in_a_row_end_the_run_output_cap() {
    let provider = ScriptedProvider::new(vec![
        capped_call_run(),
        capped_call_run(),
        capped_call_run(),
        final_text_run(),
        final_text_run(), // the completion gate's turn
    ]);
    let reg = quiet_registry();
    let (out, _e, ctx) = run(&provider, &reg, &fixture(), &LoopConfig::coding(30));
    assert_eq!(out.stop_reason, StopReason::Paused);
    assert_eq!(out.end, CapEnd::OutputCap);
    assert_eq!(provider.invocations(), 3);
    assert!(tool_results(&ctx).is_empty(), "nothing ran");
    assert!(tool_uses(&ctx).is_empty(), "no cut call kept");
}

/// The count is of cut-off turns IN A ROW: a clean turn between them
/// resets it.
#[test]
fn a_clean_turn_resets_the_output_cap_count() {
    let provider = ScriptedProvider::new(vec![
        capped_call_run(),
        capped_call_run(),
        probe_run(1),
        capped_call_run(),
        capped_call_run(),
        final_text_run(),
        final_text_run(), // the completion gate's turn
    ]);
    let reg = quiet_registry();
    let (out, _e, _ctx) = run(&provider, &reg, &fixture(), &LoopConfig::coding(30));
    assert_eq!(out.end, CapEnd::Completed);
}

/// A cut-off text reply is kept whole and the model is asked to go on
/// from where it stopped.
#[test]
fn a_capped_text_reply_is_kept_and_continued() {
    let provider = ScriptedProvider::new(vec![
        ScriptedRun::Events(vec![text_delta("the first half"), done_paused()]),
        final_text_run(),
        final_text_run(), // the completion gate's turn
    ]);
    let reg = quiet_registry();
    let (out, _e, ctx) = run(&provider, &reg, &fixture(), &LoopConfig::coding(30));
    assert_eq!(out.end, CapEnd::Completed);
    let kept = ctx.messages().iter().any(|m| {
        m.role == Role::Assistant
            && m.content
                .iter()
                .any(|b| matches!(b, ContentBlock::Text { text } if text == "the first half"))
    });
    assert!(kept, "the cut text stays in the context");
    let notes = harness_notes(&ctx);
    assert!(
        notes
            .iter()
            .any(|n| n.contains("output limit") && n.contains("Continue")),
        "the model is asked to continue: {notes:?}"
    );
}

/// A turn with a long stored reasoning and one small read.
fn thinking_read_run(i: usize, thinking_bytes: usize) -> ScriptedRun {
    ScriptedRun::Events(
        std::iter::once(thinking_delta(&"t".repeat(thinking_bytes)))
            .chain(call_events(
                &format!("c{i}"),
                "read",
                &format!(r#"{{"path":"s{i}"}}"#),
            ))
            .chain(std::iter::once(done_completed()))
            .collect(),
    )
}

/// The clearing estimate counts what the engine reads. Stored reasoning
/// (the completions wire never sends it back) does not push the context
/// over the threshold: four turns of 30,000 bytes of reasoning and four
/// tiny results clear nothing.
#[test]
fn stored_reasoning_does_not_trigger_clearing() {
    let mut runs: Vec<ScriptedRun> = (0..4).map(|i| thinking_read_run(i, 30_000)).collect();
    // The gate's turn (the preset is on).
    runs.push(final_text_run());
    runs.push(final_text_run());
    let provider = ScriptedProvider::new(runs);
    let reg = sized_read_registry();
    let (out, _e, _ctx) = run(&provider, &reg, &fixture(), &clearing_config());
    assert_eq!(out.stop_reason, StopReason::Completed);
    let requests = provider.requests.lock().expect("requests").clone();
    let counts: Vec<usize> = requests.iter().map(|r| stubs_in(r)).collect();
    assert!(counts.iter().all(|&c| c == 0), "no clearing: {counts:?}");
}

/// The engine's own prompt count calibrates the estimate: tiny results
/// whose prompt the engine reports at 9,000 tokens pass a 5,000-token
/// threshold, and a batch fires.
#[test]
fn the_engines_prompt_count_drives_clearing() {
    let mut runs: Vec<ScriptedRun> = (0..4)
        .map(|i| {
            ScriptedRun::Events(
                call_events(&format!("c{i}"), "read", &format!(r#"{{"path":"s{i}"}}"#))
                    .into_iter()
                    .chain([usage_event(9_000, 10), done_completed()])
                    .collect(),
            )
        })
        .collect();
    // The gate's turn (the preset is on).
    runs.push(final_text_run());
    runs.push(final_text_run());
    let provider = ScriptedProvider::new(runs);
    let reg = sized_read_registry();
    let (out, _e, _ctx) = run(&provider, &reg, &fixture(), &clearing_config());
    assert_eq!(out.stop_reason, StopReason::Completed);
    let requests = provider.requests.lock().expect("requests").clone();
    let last = requests.last().expect("a request");
    assert!(stubs_in(last) >= 1, "the engine's count fired a batch");
}

/// A registry with a mutating tool, so the loop counts an edit.
fn editing_registry() -> ToolRegistry<'static> {
    let edit = ToolDef::new(
        "edit",
        "a no-op edit",
        r#"{"type":"object","properties":{"path":{"type":"string"}}}"#,
        |_env, _args| Ok("edited".to_string()),
    );
    ToolRegistry::from_defs(vec![edit])
}

fn edit_run(i: usize) -> ScriptedRun {
    ScriptedRun::Events(
        call_events(
            &format!("e{i}"),
            "edit",
            &format!(r#"{{"path":"s{i}.rs"}}"#),
        )
        .into_iter()
        .chain(std::iter::once(done_completed()))
        .collect(),
    )
}

/// rp8-replan pre-S7' (the completion gate): a reply with no tool call
/// does not end the run. One harness note is appended, the model's next
/// turn proceeds, and its next final reply ends the run. After an edit
/// the note asks for a re-read of the changed files against the brief.
#[test]
fn a_final_reply_gets_one_gate_note_and_the_model_continues() {
    let provider = ScriptedProvider::new(vec![edit_run(1), final_text_run(), final_text_run()]);
    let reg = editing_registry();
    let (out, _e, ctx) = run(&provider, &reg, &fixture(), &LoopConfig::coding(30));
    assert_eq!(out.stop_reason, StopReason::Completed);
    assert_eq!(out.end, CapEnd::Completed);
    assert_eq!(provider.invocations(), 3, "the gate adds one turn");
    assert_eq!(out.turns, 3, "the gate turn counts against the budget");
    let notes = harness_notes(&ctx);
    assert_eq!(notes.len(), 1, "exactly one gate note: {notes:?}");
    assert!(
        notes[0].contains("Before you finish")
            && notes[0].contains("re-read")
            && notes[0].contains("the brief"),
        "the note asks for the re-read: {notes:?}"
    );
    // The gate's turn sent a prompt that only grew (the note appended at
    // the end), so the engine's cache resumes where the previous prompt
    // ended.
    let requests = provider.requests.lock().expect("requests").clone();
    let (before, gated) = (&requests[1], &requests[2]);
    assert!(
        gated.len() == before.len() + 2 && gated[..before.len()] == before[..],
        "the gate turn extends the previous prompt by the final reply and the note, \
         nothing earlier rewritten: {} then {} messages",
        before.len(),
        gated.len()
    );
}

/// The gate fires once per run: the model may answer it with more work
/// (an edit), and its next final reply ends the run with the one note.
#[test]
fn the_gate_note_is_not_repeated() {
    let provider = ScriptedProvider::new(vec![
        edit_run(1),
        final_text_run(),
        edit_run(2),
        final_text_run(),
    ]);
    let reg = editing_registry();
    let (out, _e, ctx) = run(&provider, &reg, &fixture(), &LoopConfig::coding(30));
    assert_eq!(out.end, CapEnd::Completed);
    assert_eq!(
        provider.invocations(),
        4,
        "the second final reply ends the run"
    );
    assert_eq!(tool_results(&ctx).len(), 2, "the edit after the gate ran");
    assert_eq!(harness_notes(&ctx).len(), 1, "one gate note");
}

/// With no file changed there is nothing to re-read: the gate's note
/// says so and asks for the edit.
#[test]
fn the_gate_note_without_an_edit_asks_for_the_edit() {
    let provider = ScriptedProvider::new(vec![probe_run(1), final_text_run(), final_text_run()]);
    let reg = quiet_registry();
    let (out, _e, ctx) = run(&provider, &reg, &fixture(), &LoopConfig::coding(30));
    assert_eq!(out.end, CapEnd::Completed);
    let notes = harness_notes(&ctx);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].contains("no file has been changed"),
        "the note names the missing edit: {notes:?}"
    );
    assert!(
        !notes[0].contains("re-read"),
        "nothing to re-read: {notes:?}"
    );
}

/// Off (the default and the agent executor): a reply with no tool call
/// ends the run as before.
#[test]
fn the_gate_is_off_by_default() {
    let provider = ScriptedProvider::new(vec![final_text_run()]);
    let reg = quiet_registry();
    let (out, _e, ctx) = run(&provider, &reg, &fixture(), &LoopConfig::default());
    assert_eq!(out.stop_reason, StopReason::Completed);
    assert_eq!(out.end, CapEnd::Completed);
    assert_eq!(provider.invocations(), 1);
    assert!(harness_notes(&ctx).is_empty());
}

/// The gate turn needs a turn to spend: on the last turn of the budget
/// the note is appended and the run ends `turn_budget`, not completed.
#[test]
fn the_gate_turn_on_the_last_budget_turn_ends_turn_budget() {
    let provider = ScriptedProvider::new(vec![final_text_run()]);
    let reg = quiet_registry();
    let (out, _e, ctx) = run(&provider, &reg, &fixture(), &LoopConfig::coding(1));
    assert_eq!(out.stop_reason, StopReason::Paused);
    assert_eq!(out.end, CapEnd::TurnBudget);
    assert_eq!(
        provider.invocations(),
        1,
        "no turn is spent past the budget"
    );
    assert_eq!(harness_notes(&ctx).len(), 1, "the note is on the context");
}

/// A TOOL-CALL INDEX IS BOUNDED (loops-harden audit N2): the index comes
/// off the wire and sized the loop's call table, so a hostile or broken
/// engine could ask for billions of slots. An index past the cap is a
/// protocol fault: no call runs, and the run does not complete as if the
/// turn were sound.
#[test]
fn a_tool_call_index_past_the_cap_is_a_protocol_fault() {
    let far = 200_000u32;
    let provider = ScriptedProvider::new(vec![ScriptedRun::Events(vec![
        AssistantMessageEvent::ToolCallStart {
            index: far,
            id: "call_far".into(),
            name: "steer_and_set".into(),
        },
        AssistantMessageEvent::ToolCallArgsDelta {
            index: far,
            args_fragment: "{}".into(),
        },
        AssistantMessageEvent::ToolCallEnd { index: far },
        done_completed(),
    ])]);
    let fx = fixture();
    let reg = tool_registry(&fx);
    let (out, events, _ctx) = run(&provider, &reg, &fx, &LoopConfig::default());
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolExecutionStart { .. })),
        "no call runs from an out-of-range slot"
    );
    assert_ne!(out.stop_reason, StopReason::Completed, "{:?}", out.end);
}

/// CANCEL STOPS THE BATCH (loops-harden audit N3): a cancel raised while
/// a batch runs (the kernel raises it when a tool effect's audit row
/// fails) stops the next dispatch; the later call never runs.
#[test]
fn a_cancel_raised_mid_batch_stops_the_next_dispatch() {
    let fx = fixture();
    let cancel = Arc::clone(&fx.cancel);
    let ran = Arc::new(AtomicUsize::new(0));
    let ran_in_tool = Arc::clone(&ran);
    let reg = ToolRegistry::from_defs(vec![
        ToolDef::new(
            "cancel_now",
            "raises the cancel flag",
            r#"{"type":"object"}"#,
            move |_env, _args| {
                cancel.store(true, Ordering::SeqCst);
                Ok("{}".to_string())
            },
        ),
        ToolDef::new(
            "count",
            "counts its runs",
            r#"{"type":"object"}"#,
            move |_env, _args| {
                ran_in_tool.fetch_add(1, Ordering::SeqCst);
                Ok("{}".to_string())
            },
        ),
    ]);
    let mut batch = Vec::new();
    for (index, (id, name)) in [("c1", "cancel_now"), ("c2", "count")]
        .into_iter()
        .enumerate()
    {
        let index = index as u32;
        batch.push(AssistantMessageEvent::ToolCallStart {
            index,
            id: id.into(),
            name: name.into(),
        });
        batch.push(AssistantMessageEvent::ToolCallArgsDelta {
            index,
            args_fragment: "{}".into(),
        });
        batch.push(AssistantMessageEvent::ToolCallEnd { index });
    }
    batch.push(done_completed());
    let provider = ScriptedProvider::new(vec![ScriptedRun::Events(batch)]);
    let (out, _events, _ctx) = run(&provider, &reg, &fx, &LoopConfig::default());
    assert_eq!(
        ran.load(Ordering::SeqCst),
        0,
        "the call after the cancel ran"
    );
    assert_eq!(out.stop_reason, StopReason::Cancelled, "{:?}", out.end);
}

/// With a command tool offered, the gate's note asks for the project's
/// build and tests instead of telling the model it cannot run anything.
#[test]
fn the_gate_note_asks_for_the_checks_when_exec_is_offered() {
    let provider = ScriptedProvider::new(vec![edit_run(1), final_text_run(), final_text_run()]);
    let mut reg = editing_registry();
    reg.push_def(ToolDef::new(
        brain_coder_core::loop_::run_loop::EXEC_TOOL,
        "a stub command tool",
        r#"{"type":"object","properties":{"argv":{"type":"array","items":{"type":"string"}}}}"#,
        |_env, _args| Ok("exit 0".to_string()),
    ));
    let (out, _e, ctx) = run(&provider, &reg, &fixture(), &LoopConfig::coding(30));
    assert_eq!(out.end, CapEnd::Completed);
    let notes = harness_notes(&ctx);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].contains("exec tool") && notes[0].contains("tests"),
        "the note asks for a run: {notes:?}"
    );
    assert!(!notes[0].contains("cannot run anything"), "{notes:?}");
}

/// Without a command tool the note still says reading is the only check.
#[test]
fn the_gate_note_without_exec_says_reading_is_the_check() {
    let provider = ScriptedProvider::new(vec![edit_run(1), final_text_run(), final_text_run()]);
    let reg = editing_registry();
    let (_out, _e, ctx) = run(&provider, &reg, &fixture(), &LoopConfig::coding(30));
    let notes = harness_notes(&ctx);
    assert!(notes[0].contains("cannot run anything"), "{notes:?}");
}

/// The retry wait doubles per retry spent and stops at the cap.
#[test]
fn the_retry_delay_doubles_and_is_capped() {
    use brain_coder_core::loop_::run_loop::{RETRY_BACKOFF_CAP, retry_delay};
    use std::time::Duration;
    let base = Duration::from_secs(2);
    assert_eq!(retry_delay(base, 0), Duration::from_secs(2));
    assert_eq!(retry_delay(base, 1), Duration::from_secs(4));
    assert_eq!(retry_delay(base, 2), Duration::from_secs(8));
    assert_eq!(retry_delay(base, 10), RETRY_BACKOFF_CAP);
    assert_eq!(retry_delay(base, usize::MAX), RETRY_BACKOFF_CAP);
}

/// A retryable fault waits before its retry; the wait grows per retry.
#[test]
fn a_retryable_fault_waits_before_the_retry() {
    use std::time::{Duration, Instant};
    let provider = ScriptedProvider::new(vec![
        ScriptedRun::Fails(StreamError::Upstream("rate_limit".into())),
        ScriptedRun::Fails(StreamError::Upstream("rate_limit".into())),
        ScriptedRun::Events(vec![text_delta("recovered"), done_completed()]),
    ]);
    let fx = fixture();
    let reg = tool_registry(&fx);
    let config = LoopConfig {
        retry_backoff: Some(Duration::from_millis(40)),
        ..LoopConfig::default()
    };
    let started = Instant::now();
    let (out, _e, _ctx) = run(&provider, &reg, &fx, &config);
    assert_eq!(out.stop_reason, StopReason::Completed);
    assert_eq!(provider.invocations(), 3);
    // 40 ms, then 80 ms.
    assert!(
        started.elapsed() >= Duration::from_millis(120),
        "waited {:?}",
        started.elapsed()
    );
}

/// gjc port 10: a throttle's `Retry-After` sets the wait when it is
/// longer than the backoff, and is honored with no backoff configured;
/// both failure paths (refused, failed mid-stream) carry it.
#[test]
fn a_throttle_waits_for_the_servers_retry_after() {
    use std::time::{Duration, Instant};
    let throttled = || StreamError::Throttled {
        code: "provider_refused".into(),
        retry_after: Some(Duration::from_millis(150)),
    };
    let provider = ScriptedProvider::new(vec![
        ScriptedRun::Refuses(throttled()),
        ScriptedRun::Fails(throttled()),
        ScriptedRun::Events(vec![text_delta("recovered"), done_completed()]),
    ]);
    let fx = fixture();
    let reg = tool_registry(&fx);
    let config = LoopConfig {
        retry_backoff: None,
        ..LoopConfig::default()
    };
    let started = Instant::now();
    let (out, _e, _ctx) = run(&provider, &reg, &fx, &config);
    assert_eq!(out.stop_reason, StopReason::Completed);
    assert_eq!(provider.invocations(), 3);
    assert!(
        started.elapsed() >= Duration::from_millis(300),
        "waited {:?}",
        started.elapsed()
    );
}

/// The wait rule: the longer of backoff and hint, capped at 30 s; no
/// backoff and no hint is no wait.
#[test]
fn the_fault_wait_takes_the_longer_and_caps_it() {
    use brain_coder_core::loop_::run_loop::{RETRY_BACKOFF_CAP, fault_wait};
    use std::time::Duration;
    let s = Duration::from_secs;
    assert_eq!(fault_wait(None, 0, None), None);
    assert_eq!(fault_wait(Some(s(2)), 1, None), Some(s(4)));
    assert_eq!(fault_wait(Some(s(2)), 1, Some(s(1))), Some(s(4)));
    assert_eq!(fault_wait(Some(s(2)), 1, Some(s(9))), Some(s(9)));
    assert_eq!(
        fault_wait(None, 0, Some(Duration::ZERO)),
        Some(Duration::ZERO)
    );
    assert_eq!(fault_wait(None, 0, Some(s(3600))), Some(RETRY_BACKOFF_CAP));
}

/// A cancel during the retry wait ends the run at once, cancelled.
#[test]
fn a_cancel_during_the_retry_wait_ends_the_run() {
    use std::time::{Duration, Instant};
    let provider = ScriptedProvider::new(vec![
        ScriptedRun::Fails(StreamError::Upstream("rate_limit".into())),
        ScriptedRun::Events(vec![text_delta("never"), done_completed()]),
    ]);
    let fx = fixture();
    let reg = tool_registry(&fx);
    let config = LoopConfig {
        retry_backoff: Some(Duration::from_secs(20)),
        ..LoopConfig::default()
    };
    let flag = Arc::clone(&fx.cancel);
    let setter = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        flag.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let (out, _e, _ctx) = run(&provider, &reg, &fx, &config);
    setter.join().expect("setter");
    assert_eq!(out.stop_reason, StopReason::Cancelled);
    assert_eq!(provider.invocations(), 1, "no retry after the cancel");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

/// The coding preset retries three times, waiting from 2 s.
#[test]
fn the_coding_preset_arms_the_backoff() {
    let c = LoopConfig::coding(30);
    assert_eq!(c.max_retries, 3);
    assert_eq!(c.retry_backoff, Some(std::time::Duration::from_secs(2)));
    assert_eq!(LoopConfig::default().retry_backoff, None);
}
