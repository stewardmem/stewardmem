//! RP7's red-first proves: the write path gates on the envelope (typed
//! refusal, nothing touched), D-7's diagnostics ride the edit refusals,
//! the two-phase batch keeps exclusives in their own window, and the
//! mid-run compact completes an overflow that admission allows while an
//! admission-refused overflow still ends `Maintenance`. The headless
//! print contract pins live in `src/print.rs` (they pin the module that
//! decides the exit codes).
//!
//! Integration tests may unwrap/expect on scripted fixtures (the
//! loop_suite preamble's law — this file follows the same convention).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use brain_engine_sdk::env::{Concurrency, EnvError, ExecutionEnv, FsSeam, ToolDef};

use brain_coder_core::context::AppendOnlyContext;
use brain_coder_core::events::{AgentEvent, StopReason};
use brain_coder_core::loop_::compact::CompactionArms;
use brain_coder_core::loop_::run_loop::{LoopConfig, LoopDeps, LoopQueues, run_loop};
use brain_coder_core::protocol::{ContentBlock, Message, Role, Usage};
use brain_coder_core::stream::{AssistantMessageEvent, StreamError, StreamFn, StreamRequest};
use brain_coder_core::tools::ToolRegistry;

// ── fixtures ────────────────────────────────────────────────────────────

/// A real-tempdir seam (std::fs INSIDE the test fixture only). Reads miss
/// cleanly, writes are real, `..` escapes refuse.
struct TempSeam {
    root: std::path::PathBuf,
}

impl TempSeam {
    fn new() -> Self {
        // A unique scratch dir under the system temp root: no TempDir
        // guard to leak, no new dev-dependency (the named-act law — the
        // crate's dev tree carries no tempfile).
        let root = std::env::temp_dir().join(format!(
            "brain-coder-write-pins-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("scratch dir");
        Self { root }
    }
    fn path(&self) -> std::path::PathBuf {
        self.root.clone()
    }
}

impl FsSeam for TempSeam {
    fn read(&self, path: &str) -> Result<String, EnvError> {
        let p = self.root.join(path.trim_start_matches('/'));
        std::fs::read_to_string(&p).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => EnvError::NotFound(path.to_string()),
            _ => EnvError::Internal(format!("{e}")),
        })
    }
    fn write(&self, path: &str, content: &str) -> Result<(), EnvError> {
        let p = self.root.join(path.trim_start_matches('/'));
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| EnvError::Internal(format!("{e}")))?;
        }
        std::fs::write(&p, content).map_err(|e| EnvError::Internal(format!("{e}")))
    }
    fn exec(&self, _: &str) -> Result<String, EnvError> {
        Err(EnvError::Denied("no exec in this fixture".into()))
    }
}

fn readonly_env() -> (ExecutionEnv, std::path::PathBuf) {
    let seam = TempSeam::new();
    let path = seam.path();
    (
        ExecutionEnv {
            fs: std::sync::Arc::new(seam),
            read_only: true,
            allow_process: false,
            root: "/tmp/brain-coder-write-pins".into(),
            allowed_commands: Vec::new(),
        },
        path,
    )
}

fn writable_env() -> (ExecutionEnv, std::path::PathBuf) {
    let seam = TempSeam::new();
    let path = seam.path();
    (
        ExecutionEnv {
            fs: std::sync::Arc::new(seam),
            read_only: false,
            allow_process: false,
            root: "/tmp/brain-coder-write-pins".into(),
            allowed_commands: Vec::new(),
        },
        path,
    )
}

fn access_ok_env() -> ExecutionEnv {
    // The registry's dispatch reads the ACCESS_PROBE through the seam;
    // NotFound means reads are allowed. The TempSeam's reads miss with
    // NotFound — the probe passes by construction.
    readonly_env().0
}

// ── the envelope gate (prove 1) ─────────────────────────────────────────

/// Write WITHOUT `write_files`: a typed refusal, and nothing on disk —
/// the refusal is the env's, not a best-effort check in the tool.
#[test]
fn write_without_write_files_refuses_typed_and_touches_nothing() {
    let registry = ToolRegistry::tier1();
    let (env, dir) = readonly_env();
    let err = registry
        .dispatch(&env, "write", r#"{"path":"new.txt","content":"hello"}"#)
        .expect_err("a read-only env refuses the write");
    // The DIAGNOSTIC text (what the model's next turn sees in the tool
    // result), not the label-only Display.
    let message = err.refusal_text();
    assert!(
        message.contains("read-only"),
        "the refusal names the gate: {message}"
    );
    assert!(
        !dir.join("new.txt").exists(),
        "nothing was touched — the file does not exist"
    );
}

/// Write WITH `write_files`: the file lands through the seam, whole.
#[test]
fn write_with_write_files_lands_the_file_whole() {
    let registry = ToolRegistry::tier1();
    let (mut env, dir) = writable_env();
    env.read_only = false;
    let out = registry
        .dispatch(
            &env,
            "write",
            r#"{"path":"nested/dir/file.txt","content":"the contents"}"#,
        )
        .expect("a writable env lands the write");
    assert!(out.contains("nested/dir/file.txt"));
    let landed = std::fs::read_to_string(dir.join("nested/dir/file.txt")).expect("the file exists");
    assert_eq!(landed, "the contents", "the file landed whole");
}

// ── D-7 (prove 2) ───────────────────────────────────────────────────────

fn seed(path: &std::path::Path, name: &str, body: &str) {
    std::fs::write(path.join(name), body).expect("seed file");
}

/// An ambiguous match is REFUSED with its diagnostics — count, first
/// line, strategy — and the file is untouched.
#[test]
fn edit_refuses_an_ambiguous_match_with_its_diagnostics() {
    let registry = ToolRegistry::tier1();
    let (mut env, dir) = writable_env();
    env.read_only = false;
    seed(&dir, "dup.txt", "alpha\nbeta\nalpha\n");
    let err = registry
        .dispatch(
            &env,
            "edit",
            r#"{"path":"dup.txt","old_string":"alpha","new_string":"gamma"}"#,
        )
        .expect_err("a two-match edit without replace_all refuses");
    let message = err.refusal_text();
    assert!(message.contains("2 times"), "the count rides: {message}");
    assert!(
        message.contains("line 1"),
        "the first line rides: {message}"
    );
    assert!(
        !std::fs::read_to_string(dir.join("dup.txt"))
            .expect("file still there")
            .contains("gamma"),
        "the ambiguous edit touched nothing"
    );
}

/// `old == new` is a NoOp REFUSAL, never a silent success; not-found
/// names the closest match.
#[test]
fn edit_refuses_noop_and_names_the_closest_match() {
    let registry = ToolRegistry::tier1();
    let (mut env, dir) = writable_env();
    env.read_only = false;
    seed(&dir, "t.txt", "the quick brown fox\n");

    let noop = registry
        .dispatch(
            &env,
            "edit",
            r#"{"path":"t.txt","old_string":"quick","new_string":"quick"}"#,
        )
        .expect_err("old == new refuses");
    assert!(noop.refusal_text().contains("never a silent success"));

    let missing = registry
        .dispatch(
            &env,
            "edit",
            r#"{"path":"t.txt","old_string":"qqqq","new_string":"x"}"#,
        )
        .expect_err("not-found refuses");
    assert!(
        missing.refusal_text().contains("closest"),
        "the not-found refusal names the closest match: {missing}"
    );
}

/// A clean edit lands through the ladder; the read-modify-write is
/// atomic at the seam (the path lock held across it).
#[test]
fn edit_lands_through_the_ladder() {
    let registry = ToolRegistry::tier1();
    let (mut env, dir) = writable_env();
    env.read_only = false;
    seed(
        &dir,
        "code.rs",
        "fn walk<'a>(node: &'a Node) -> &'a Node {\n",
    );
    let out = registry
        .dispatch(
            &env,
            "edit",
            r#"{"path":"code.rs","old_string":"fn walk<'a>(node: &'a Node) -> &'a Node {","new_string":"fn walk<'a>(node: &'a Node, extra: &'a Meta) -> &'a Node {"}"#,
        )
        .expect("a unique edit lands");
    assert!(out.contains("code.rs"));
    let landed = std::fs::read_to_string(dir.join("code.rs")).expect("file");
    assert!(
        landed.contains("extra: &'a Meta"),
        "the edit landed: {landed}"
    );
    // The trailing-newline law: the seeded file ended with \n; so does
    // the edited one (the join restores the truth).
    assert!(landed.ends_with('\n'));
}

// ── the two-phase batch (prove 3) ───────────────────────────────────────

/// The execution log the concurrency pin reads: (tool name) in START
/// order.
fn exec_log() -> &'static Mutex<Vec<&'static str>> {
    static LOG: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    &LOG
}

/// A mixed batch with the exclusive call FIRST in the model's order: the
/// SHARED tool still runs in the shared phase (first), the exclusive in
/// its own window after — and the results map back by call_id in the
/// model's original order.
#[test]
fn mixed_batch_runs_shared_first_and_exclusives_alone_in_order() {
    exec_log().lock().expect("log").clear();
    let shared_def = ToolDef::new(
        "probe_shared",
        "shared probe",
        r#"{"type":"object"}"#,
        |_env, _args| {
            exec_log().lock().expect("log").push("shared");
            Ok(r#"{"ok":true}"#.into())
        },
    )
    .shared();
    let exclusive_def = ToolDef::new(
        "probe_exclusive",
        "exclusive probe",
        r#"{"type":"object"}"#,
        |_env, _args| {
            exec_log().lock().expect("log").push("exclusive");
            Ok(r#"{"ok":true}"#.into())
        },
    );
    assert_eq!(exclusive_def.concurrency, Concurrency::Exclusive);
    assert_eq!(shared_def.concurrency, Concurrency::Shared);
    let registry = ToolRegistry::from_defs(vec![exclusive_def, shared_def]);

    // The model emits the EXCLUSIVE call first, the shared second.
    let mut turn = call_events("call_x", "probe_exclusive", "{}");
    turn.extend(vec![
        call_event("call_s", "probe_shared", "{}", 1),
        call_args("call_s", "probe_shared", "{}", 1),
        call_end(1),
    ]);
    turn.push(usage_event(10, 2));
    turn.push(done_completed());
    // The final turn, after the tool round: the closing text.
    let turn2 = vec![text_delta("done"), usage_event(4, 2), done_completed()];
    let provider = Scripted::new(vec![turn, turn2]);
    let env = access_ok_env();
    let mut ctx = AppendOnlyContext::new();
    ctx.append(user_msg("run the probes"));
    let events: Mutex<Vec<AgentEvent>> = Mutex::new(Vec::new());
    let queues = LoopQueues::new();
    let out = run_loop(
        LoopDeps {
            stream_fn: &provider,
            registry: &registry,
            env: &env,
            queues: &queues,
            cancel: &|| false,
            config: &LoopConfig::default(),
            emit: &mut |e| events.lock().expect("events").push(e.clone()),
        },
        &mut ctx,
    );
    assert_eq!(out.stop_reason, StopReason::Completed);

    // THE TWO-PHASE FACT: the shared tool ran FIRST despite the model
    // emitting the exclusive first.
    let log = exec_log().lock().expect("log").clone();
    assert_eq!(
        log,
        vec!["shared", "exclusive"],
        "the shared phase runs before the exclusive window: {log:?}"
    );

    // The exclusive's window holds no other effect: in the emitted
    // events, the exclusive's Start..End contains no other Start.
    let mut seq: Vec<String> = Vec::new();
    for e in events.lock().expect("events").iter() {
        match e {
            AgentEvent::ToolExecutionStart { name, .. } => seq.push(name.clone()),
            AgentEvent::ToolExecutionEnd { .. } => seq.push("END".to_string()),
            _ => {}
        }
    }
    // Expect: shared START, END, then exclusive START, END — no
    // interleaving of the exclusive's window, and the shared phase
    // strictly before the exclusive's.
    assert_eq!(
        seq,
        vec!["probe_shared", "END", "probe_exclusive", "END"],
        "the emitted windows, in order: {seq:?}"
    );

    // The RESULT blocks keep the MODEL's order (call_x first), mapped by
    // call_id — read back from the context's tool-results message (the
    // user message after the assistant's tool-use turn).
    let last = ctx
        .messages()
        .iter()
        .rev()
        .find(|m| m.role == Role::User)
        .expect("tool results appended");
    let mut ids: Vec<&str> = Vec::new();
    for block in &last.content {
        if let ContentBlock::ToolResult { call_id, ok, .. } = block {
            assert!(ok, "both probes succeeded");
            ids.push(call_id);
        }
    }
    assert_eq!(
        ids,
        vec!["call_x", "call_s"],
        "results keep the model's order"
    );
}

// ── the mid-run compact (proves 4 and 5) ────────────────────────────────

struct Scripted {
    runs: Mutex<Vec<ScriptedRun>>,
    invocations: AtomicUsize,
}
enum ScriptedRun {
    Events(Vec<AssistantMessageEvent>),
    Fails(StreamError),
}
impl Scripted {
    fn new(runs: Vec<Vec<AssistantMessageEvent>>) -> Self {
        Self {
            runs: Mutex::new(runs.into_iter().map(ScriptedRun::Events).collect()),
            invocations: AtomicUsize::new(0),
        }
    }
    fn with_fails(runs: Vec<ScriptedRun>) -> Self {
        Self {
            runs: Mutex::new(runs),
            invocations: AtomicUsize::new(0),
        }
    }
}
impl StreamFn for Scripted {
    fn stream(
        &self,
        _request: &StreamRequest<'_>,
    ) -> Result<
        Box<dyn Iterator<Item = Result<AssistantMessageEvent, StreamError>> + '_>,
        StreamError,
    > {
        self.invocations.fetch_add(1, Ordering::SeqCst);
        let mut runs = self.runs.lock().expect("script");
        if runs.is_empty() {
            return Err(StreamError::Protocol("ran out of runs".into()));
        }
        match runs.remove(0) {
            ScriptedRun::Events(events) => Ok(Box::new(events.into_iter().map(Ok))),
            ScriptedRun::Fails(e) => Ok(Box::new(std::iter::once(Err(e)))),
        }
    }
}

fn call_event(id: &str, name: &str, _args: &str, index: u32) -> AssistantMessageEvent {
    AssistantMessageEvent::ToolCallStart {
        index,
        id: id.to_string(),
        name: name.to_string(),
    }
}

fn call_args(_id: &str, _name: &str, args: &str, index: u32) -> AssistantMessageEvent {
    AssistantMessageEvent::ToolCallArgsDelta {
        index,
        args_fragment: args.to_string(),
    }
}

fn call_end(index: u32) -> AssistantMessageEvent {
    AssistantMessageEvent::ToolCallEnd { index }
}

fn call_events(id: &str, name: &str, args: &str) -> Vec<AssistantMessageEvent> {
    vec![
        call_event(id, name, args, 0),
        call_args(id, name, args, 0),
        call_end(0),
    ]
}

fn text_delta(t: &str) -> AssistantMessageEvent {
    AssistantMessageEvent::TextDelta {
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

fn user_msg(t: &str) -> Message {
    Message {
        role: Role::User,
        content: vec![ContentBlock::Text {
            text: t.to_string(),
        }],
    }
}

fn compact_arms(pressure_tokens: usize, keep_tokens: usize, max_attempts: u32) -> CompactionArms {
    CompactionArms {
        settings: brain_engine_sdk::harness::compaction::ResolvedCompactionSettings {
            pressure_tokens,
            keep_verbatim_tokens: keep_tokens,
        },
        quota: brain_engine_sdk::harness::compaction::CompactionQuota {
            cooldown_ms: 0,
            max_attempts_per_session: max_attempts,
        },
    }
}

/// An overflow MID-RUN, with admission armed and the quota available:
/// the loop compacts (the summary rides the scripted provider), RETRIES,
/// and the run COMPLETES. The compacted context carries the fence and
/// the verbatim tail.
#[test]
fn overflow_mid_run_compacts_and_completes() {
    // The flood is the MODEL'S OWN output: the loop stores assistant
    // text whole (tool results ride as capped previews), so a long
    // first turn is what pushes the assembled bytes over the floor.
    let flood = "x".repeat(80_000);
    let mut turn1 = vec![text_delta(&flood)];
    turn1.extend(call_events("call_1", "read", r#"{"path":"probe.txt"}"#));
    turn1.push(usage_event(10, 2));
    turn1.push(done_completed());
    let provider = Scripted::with_fails(vec![
        ScriptedRun::Events(turn1),
        // The NEXT invocation overflows — the compact arm fires: the
        // compact itself is the next invocation after the overflow...
        ScriptedRun::Fails(StreamError::Upstream(
            "context_overflow: window exceeded".into(),
        )),
        // ...the COMPACT summary invocation...
        ScriptedRun::Events(vec![
            text_delta("summary: the task and its one big answer"),
            usage_event(10, 4),
            done_completed(),
        ]),
        // ...and the RETRIED turn completes.
        ScriptedRun::Events(vec![
            text_delta("recovered and done"),
            usage_event(12, 3),
            done_completed(),
        ]),
    ]);
    let registry = ToolRegistry::tier0();
    let env = access_ok_env();
    let mut ctx = AppendOnlyContext::new();
    ctx.append(user_msg("flood and recover"));
    let config = LoopConfig {
        max_turns: 8,
        compaction: Some(compact_arms(1_000, 100, 4)),
        ..Default::default()
    };
    let queues = LoopQueues::new();
    let out = run_loop(
        LoopDeps {
            stream_fn: &provider,
            registry: &registry,
            env: &env,
            queues: &queues,
            cancel: &|| false,
            config: &config,
            emit: &mut |_| {},
        },
        &mut ctx,
    );
    assert_eq!(
        out.stop_reason,
        StopReason::Completed,
        "the compacted run completes"
    );
    // Four provider invocations: the flood turn, the overflow turn, the
    // compact, the retry.
    assert_eq!(provider.invocations.load(Ordering::SeqCst), 4);
    // The context now carries the compact fence (model-authored data,
    // marked) — and NOT the 80k blob.
    let assembled = String::from_utf8(ctx.assemble_bytes()).expect("utf8");
    assert!(
        assembled.contains("[context compacted"),
        "the summary rides fenced: {} bytes",
        assembled.len()
    );
    assert!(
        !assembled.contains("xxxx"),
        "the dropped prefix (the 80k flood) is gone: {} bytes",
        assembled.len()
    );
    // The verbatim tail kept the model's own last turn (the summary
    // turn's reply is the new tail after the compact; the retry's reply
    // follows it).
    assert!(
        assembled.contains("recovered and done"),
        "the retry's turn is in the context"
    );
}

/// An overflow with the quota EXHAUSTED: admission refuses, the run ends
/// `Maintenance` — the owner resumes (the refused arm, pinned).
#[test]
fn admission_refused_overflow_still_ends_maintenance() {
    let flood = "x".repeat(80_000);
    let mut turn1 = vec![text_delta(&flood)];
    turn1.extend(call_events("call_1", "read", r#"{"path":"probe.txt"}"#));
    turn1.push(usage_event(10, 2));
    turn1.push(done_completed());
    let provider = Scripted::with_fails(vec![
        ScriptedRun::Events(turn1),
        // The NEXT invocation fails with the context overflow — this is
        // the arm the admission consult answers. Admission refuses
        // (quota 0), so the run stops here; "never reached" never runs.
        ScriptedRun::Fails(StreamError::Upstream(
            "context_overflow: window exceeded".into(),
        )),
        ScriptedRun::Events(vec![text_delta("never reached"), done_completed()]),
    ]);
    let registry = ToolRegistry::tier0();
    let env = access_ok_env();
    let mut ctx = AppendOnlyContext::new();
    ctx.append(user_msg("flood and refuse"));
    let config = LoopConfig {
        max_turns: 8,
        compaction: Some(compact_arms(1_000, 100, 0)), // 0 attempts allowed
        ..Default::default()
    };
    let queues = LoopQueues::new();
    let out = run_loop(
        LoopDeps {
            stream_fn: &provider,
            registry: &registry,
            env: &env,
            queues: &queues,
            cancel: &|| false,
            config: &config,
            emit: &mut |_| {},
        },
        &mut ctx,
    );
    assert_eq!(out.stop_reason, StopReason::Maintenance);
    // The compact never ran: two invocations only (tool turn + the
    // failed overflow turn).
    assert_eq!(provider.invocations.load(Ordering::SeqCst), 2);
}

/// The UNARMED posture (compaction: None) is the RP5 shape, unchanged:
/// an overflow ends `Maintenance` immediately.
#[test]
fn unarmed_overflow_still_ends_maintenance_immediately() {
    let provider = Scripted::new(vec![vec![text_delta("x"), done_completed()]]);
    // A stream fault with the marker, no tools at all.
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
    let env = access_ok_env();
    let mut ctx = AppendOnlyContext::new();
    ctx.append(user_msg("overflow"));
    let config = LoopConfig::default(); // compaction: None
    let queues = LoopQueues::new();
    let out = run_loop(
        LoopDeps {
            stream_fn: &Overflow,
            registry: &registry,
            env: &env,
            queues: &queues,
            cancel: &|| false,
            config: &config,
            emit: &mut |_| {},
        },
        &mut ctx,
    );
    assert_eq!(out.stop_reason, StopReason::Maintenance);
    let _ = &provider; // the unused fixture keeps the type imported
}

// ── rp8-replan P1.3: exact, then normalized; no guessing ────────────────

/// A miss on exact text that matches after normalizing curly quotes,
/// dash variants, NBSP and trailing whitespace lands, and touches only
/// the matched span.
#[test]
fn edit_lands_after_normalizing_quotes_dashes_and_trailing_space() {
    let registry = ToolRegistry::tier1();
    let (mut env, dir) = writable_env();
    env.read_only = false;
    seed(
        &dir,
        "n.rs",
        "// keep “this” – as is\nlet s = \"a\u{a0}b\";   \nlet t = 1;\n",
    );
    registry
        .dispatch(
            &env,
            "edit",
            r#"{"path":"n.rs","old_string":"let s = \"a b\";\nlet t = 1;","new_string":"let s = \"ab\";\nlet t = 2;"}"#,
        )
        .expect("a normalized match lands");
    let landed = std::fs::read_to_string(dir.join("n.rs")).expect("file");
    assert_eq!(
        landed, "// keep “this” – as is\nlet s = \"ab\";\nlet t = 2;\n",
        "only the matched span changed"
    );
}

/// No partial-line guessing: an old_string that is only similar is
/// refused, the file is untouched, and the refusal names the closest
/// line by number.
#[test]
fn edit_refuses_a_near_miss_and_names_the_closest_line() {
    let registry = ToolRegistry::tier1();
    let (mut env, dir) = writable_env();
    env.read_only = false;
    let body = "fn one() {}\nfn alpha_beta(x: u32) -> u32 { x }\nfn three() {}\n";
    seed(&dir, "f.rs", body);
    let err = registry
        .dispatch(
            &env,
            "edit",
            r#"{"path":"f.rs","old_string":"fn alpha_bet(x: u32) -> u32 { x }","new_string":"fn gamma() {}"}"#,
        )
        .expect_err("a near miss refuses");
    let message = err.refusal_text();
    assert!(message.contains("line 2"), "names the line: {message}");
    assert!(message.contains("alpha_beta"), "quotes it: {message}");
    assert_eq!(
        std::fs::read_to_string(dir.join("f.rs")).expect("file"),
        body,
        "untouched"
    );
}

/// The read tool's `N→` gutter pasted into old_string is stripped.
#[test]
fn edit_strips_a_pasted_line_number_gutter() {
    let registry = ToolRegistry::tier1();
    let (mut env, dir) = writable_env();
    env.read_only = false;
    seed(&dir, "g.rs", "fn a() {}\nfn b() {}\nfn c() {}\n");
    registry
        .dispatch(
            &env,
            "edit",
            r#"{"path":"g.rs","old_string":"2→fn b() {}\n3→fn c() {}","new_string":"fn b2() {}\nfn c() {}"}"#,
        )
        .expect("the gutter is stripped");
    assert_eq!(
        std::fs::read_to_string(dir.join("g.rs")).expect("file"),
        "fn a() {}\nfn b2() {}\nfn c() {}\n"
    );
}

/// Success says what changed: a snippet around the change with line
/// numbers, and the file's new line count.
#[test]
fn edit_success_returns_a_snippet_and_the_line_count() {
    let registry = ToolRegistry::tier1();
    let (mut env, dir) = writable_env();
    env.read_only = false;
    let body: String = (1..=20).map(|i| format!("line {i}\n")).collect();
    seed(&dir, "s.txt", &body);
    let out = registry
        .dispatch(
            &env,
            "edit",
            r#"{"path":"s.txt","old_string":"line 10\n","new_string":"line 10\nline 10b\n"}"#,
        )
        .expect("edit");
    assert!(out.contains("21 lines"), "the new count: {out}");
    assert!(out.contains("7\u{2192}line 7\n"), "3 lines before: {out}");
    assert!(out.contains("11\u{2192}line 10b\n"), "the change: {out}");
    assert!(out.contains("14\u{2192}line 13\n"), "3 lines after: {out}");
    assert!(!out.contains("6\u{2192}line 6\n"), "no more: {out}");
}

// ── rp8-replan P2.1: the coding system prompt ───────────────────────────

/// The prompt is one fixed text with the turn budget filled in; it names
/// every tier1 tool, the protocol and the stop rule, and stays within
/// 250-400 words.
#[test]
fn the_coding_system_prompt_is_fixed_and_carries_the_budget() {
    use brain_coder_core::prompt::{CODING_SYSTEM_PROMPT, coding_system_prompt};
    let p = coding_system_prompt(30);
    assert!(p.contains("You have 30 turns"), "{p}");
    assert!(!p.contains("{max_turns}"));
    assert_eq!(p, CODING_SYSTEM_PROMPT.replace("{max_turns}", "30"));
    for tool in ["read", "grep", "glob", "find", "edit", "write"] {
        assert!(p.contains(&format!("- {tool}:")), "names {tool}");
    }
    assert!(p.contains("no tool call"), "the stop rule");
    assert!(p.contains("same arguments"), "the no-repeat rule");
    let words = p.split_whitespace().count();
    assert!((250..=400).contains(&words), "{words} words");
    // The message form the callers seed.
    let m = brain_coder_core::prompt::coding_system_message(30);
    assert_eq!(m.role, Role::System);
}

/// A compaction keeps the leading system message verbatim: it is the
/// stable prefix, never summarized away.
#[test]
fn compaction_keeps_the_system_prompt() {
    let flood = "x".repeat(80_000);
    let mut turn1 = vec![text_delta(&flood)];
    turn1.extend(call_events("call_1", "read", r#"{"path":"probe.txt"}"#));
    turn1.push(done_completed());
    let provider = Scripted::with_fails(vec![
        ScriptedRun::Events(turn1),
        ScriptedRun::Fails(StreamError::Upstream(
            "context_overflow: window exceeded".into(),
        )),
        ScriptedRun::Events(vec![text_delta("summary"), done_completed()]),
        ScriptedRun::Events(vec![text_delta("done"), done_completed()]),
    ]);
    let registry = ToolRegistry::tier0();
    let env = access_ok_env();
    let mut ctx = AppendOnlyContext::new();
    ctx.append(brain_coder_core::prompt::coding_system_message(8));
    ctx.append(user_msg("flood and recover"));
    let config = LoopConfig {
        max_turns: 8,
        compaction: Some(compact_arms(1_000, 100, 4)),
        ..Default::default()
    };
    let queues = LoopQueues::new();
    let out = run_loop(
        LoopDeps {
            stream_fn: &provider,
            registry: &registry,
            env: &env,
            queues: &queues,
            cancel: &|| false,
            config: &config,
            emit: &mut |_| {},
        },
        &mut ctx,
    );
    assert_eq!(out.stop_reason, StopReason::Completed);
    let first = &ctx.messages()[0];
    assert_eq!(first.role, Role::System, "the prompt leads");
    assert_eq!(first, &brain_coder_core::prompt::coding_system_message(8));
    assert!(
        ctx.messages()[1..].iter().all(|m| m.role != Role::System),
        "exactly one system message"
    );
}

/// rp8-replan P3: a compaction never keeps a tool result whose call it
/// summarized away (an orphan result is refused by some templates).
#[test]
fn compaction_never_orphans_a_tool_result() {
    let flood = "x".repeat(80_000);
    let mut turn1 = vec![text_delta(&flood)];
    turn1.extend(call_events("call_1", "read", r#"{"path":"probe.txt"}"#));
    turn1.push(done_completed());
    let provider = Scripted::with_fails(vec![
        ScriptedRun::Events(turn1),
        ScriptedRun::Fails(StreamError::Upstream(
            "context_overflow: window exceeded".into(),
        )),
        ScriptedRun::Events(vec![text_delta("summary"), done_completed()]),
        ScriptedRun::Events(vec![text_delta("done"), done_completed()]),
    ]);
    let registry = ToolRegistry::tier0();
    let env = access_ok_env();
    let mut ctx = AppendOnlyContext::new();
    ctx.append(user_msg("go"));
    let config = LoopConfig {
        max_turns: 8,
        compaction: Some(compact_arms(1_000, 100, 4)),
        ..Default::default()
    };
    let queues = LoopQueues::new();
    let out = run_loop(
        LoopDeps {
            stream_fn: &provider,
            registry: &registry,
            env: &env,
            queues: &queues,
            cancel: &|| false,
            config: &config,
            emit: &mut |_| {},
        },
        &mut ctx,
    );
    assert_eq!(out.stop_reason, StopReason::Completed);
    let mut calls = std::collections::HashSet::new();
    for m in ctx.messages() {
        for b in &m.content {
            match b {
                ContentBlock::ToolUse { id, .. } => {
                    calls.insert(id.clone());
                }
                ContentBlock::ToolResult { call_id, .. } => {
                    assert!(calls.contains(call_id), "orphan result {call_id}");
                }
                _ => {}
            }
        }
    }
}

/// loops-harden item 11: the crate is pure. It reads no environment and
/// writes nothing to stdout or stderr, so no model or file text can reach a
/// server's stderr through it (the `BRAIN_CODER_DEBUG` print is gone).
#[test]
fn the_crate_reads_no_env_and_prints_nothing() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![root];
    let mut hits = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("read src") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("read");
            for needle in ["eprintln!", "println!", "env::var", "dbg!("] {
                if text.contains(needle) {
                    hits.push(format!("{}: {needle}", path.display()));
                }
            }
        }
    }
    assert!(hits.is_empty(), "{hits:?}");
}
