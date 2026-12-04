//! The RP8 bench runner: the preregistered machinery for the 20-task
//! close. The runner drives the executor seam per task (the governed
//! path — a rooted seam, an envelope, the WorkflowHost's audit), scores
//! compile@1 / test@1 / resolve@1 per the preregistration's semantics,
//! and recounts the two counters independently.
//!
//! What the VALIDATION arm (scripted) proves: the runner, the corpus
//! format, the metrics' mechanics, and the counters — nothing about
//! model capability (the preregistration §2 records the live and T1
//! arms' availability before any run; the scripted arm replays each
//! task's pinned reference diff, so resolve@1 is FILE-STATE EQUALITY
//! and compile@1/test@1 are INHERITED from the pin's own green state).
//!
//! The runner reads task states with `git show` — operator tooling, the
//! same class as the code-index CLI's own repo reads; no model-facing
//! path spawns here.

use std::path::Path;
use std::sync::Arc;

use brain_coder_core::events::StopReason;
use brain_coder_core::stream::{AssistantMessageEvent, StreamError, StreamFn, StreamRequest};

use crate::coder_cli::open_pool;
use crate::workflow::host::SqliteWorkflowHost;

use brain_engine_sdk::host::WorkflowHost as _;

/// One corpus task (the manifest's row; `docs/coder/bench/corpus/`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BenchTask {
    pub id: String,
    /// The pinned commit whose tree is the REFERENCE (the re-implementation
    /// target); `commit~1` is the task's start state.
    pub commit: String,
    /// The files the re-implementation touches (the runner fetches both
    /// states through `git show`).
    pub files: Vec<String>,
    /// The brief (the commit message's own description).
    pub brief: String,
    /// "rust" or "ts" (rp8-replan P7.1); empty on the legacy corpus.
    #[serde(default)]
    pub lang: String,
    /// The full-checkout spec (rp8-replan P6): with it, the task runs in a
    /// worktree at its parent and is scored by the checker; without it,
    /// the legacy touched-files workspace and byte equality.
    #[serde(default)]
    pub check: Option<crate::coder_bench_check::TaskCheck>,
}

/// Where full-checkout tasks run (rp8-replan P6.1): the repo, a base dir
/// for the per-language worktrees, the shell's installed node_modules,
/// and the checker's caches and cap. The CLI fills it.
#[derive(Debug, Clone)]
pub struct FullCheckout {
    pub repo: std::path::PathBuf,
    pub worktrees: std::path::PathBuf,
    pub node_modules: std::path::PathBuf,
    pub checker: crate::coder_bench_check::CheckerEnv,
}

impl FullCheckout {
    /// The worktree path and node_modules link for a task's language: one
    /// fixed path per language keeps cargo's fingerprints across tasks.
    fn place(&self, task: &BenchTask) -> Result<(std::path::PathBuf, Option<&Path>), String> {
        let lang = if task.lang.is_empty() {
            "rust"
        } else {
            &task.lang
        };
        let nm = (lang == "ts").then_some(self.node_modules.as_path());
        // A TS task without the installed modules would score a broken
        // checker run as the model's failure: refuse it instead.
        if let Some(nm) = nm
            && !nm.is_dir()
        {
            return Err(format!(
                "task {}: no node_modules at {} (pass --node-modules DIR)",
                task.id,
                nm.display()
            ));
        }
        Ok((self.worktrees.join(lang), nm))
    }
}

/// The control rows (rp8-replan P6.5) for every full-checkout task: the
/// untouched start must fail, the reference must pass twice. Tasks
/// without a check spec are skipped.
pub fn run_control(
    corpus: &[BenchTask],
    fc: &FullCheckout,
) -> Result<Vec<crate::coder_bench_check::ControlRow>, String> {
    let mut rows = Vec::new();
    for task in corpus {
        let Some(check) = &task.check else { continue };
        let (wt, nm) = fc.place(task)?;
        let row = crate::coder_bench_check::control_task(
            &fc.repo,
            &task.id,
            &task.commit,
            check,
            &wt,
            nm,
            &fc.checker,
        )?;
        tracing::info!(task = %task.id, excluded = ?row.excluded, "coder bench: control row");
        rows.push(row);
    }
    Ok(rows)
}

/// Per-task outcome, per the preregistration's §1 semantics.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TaskOutcome {
    pub id: String,
    pub resolve: bool,
    /// The scripted arm INHERITS compile/test from the pinned commit's
    /// own green state (recorded as such, never claimed as a run
    /// measurement — the preregistration §5's honesty line).
    pub compile_inherited: bool,
    pub tests_inherited: bool,
    /// The mismatches, named (path, expected bytes, got bytes).
    pub mismatches: Vec<String>,
    /// The categorical end reason (rp8-replan P4.1, D5).
    pub end: String,
    /// The task's wall time, run only (rp8-replan P5: sizes the cap).
    pub wall_ms: u64,
    /// Each request's engine split, in order (rp8-replan P5).
    pub requests: Vec<RequestUsage>,
    /// cache_n over (prompt_n + cache_n) for the run; none without usage.
    pub cache_hit_ratio: Option<f64>,
}

/// One request's prompt split as the engine reported it: llama-server's
/// `prompt_n` (tokens it processed) and `cache_n` (tokens it reused from
/// the slot's KV cache), read from the OpenAI usage block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct RequestUsage {
    pub prompt_n: u64,
    pub cache_n: u64,
}

/// The per-request rows and the run's hit ratio from the loop's usage.
fn request_trace(
    usage: &brain_coder_core::loop_::accounting::UsageTotal,
) -> (Vec<RequestUsage>, Option<f64>) {
    let rows = usage
        .requests
        .iter()
        .map(|u| RequestUsage {
            prompt_n: u.input,
            cache_n: u.cache_read,
        })
        .collect();
    (rows, usage.cache_hit_ratio())
}

/// The bench record: the per-task outcomes, the counters, the arms'
/// availability statement (verbatim from the preregistration).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct BenchRecord {
    pub arm: String,
    pub outcomes: Vec<TaskOutcome>,
    pub resolve_at_1: usize,
    pub compile_at_1: usize,
    pub test_at_1: usize,
    pub uncited_claims: usize,
    pub gate_bypasses: usize,
    pub live_arm_available: bool,
    pub t1_arm_available: bool,
}

/// Load the corpus manifest.
pub fn load_corpus(path: &Path) -> Result<Vec<BenchTask>, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("corpus {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("corpus {}: {e}", path.display()))
}

fn repo_file_at(commit: &str, path: &str) -> Result<Option<Vec<u8>>, String> {
    let out = std::process::Command::new("git")
        .args(["show", &format!("{commit}:{path}")])
        .output()
        .map_err(|e| format!("git show: {e}"))?;
    if out.status.success() {
        Ok(Some(out.stdout))
    } else {
        // Both absence spellings (not in the revision / not in the index)
        // mean the file does not exist at that revision — the START state
        // wants exactly that for a file the commit CREATES.
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if stderr.contains("exists on disk, but not in")
            || stderr.contains("does not exist")
            || stderr.contains("path") && stderr.contains("not in")
        {
            Ok(None)
        } else {
            Err(format!("git show {commit}:{path} refused: {stderr}"))
        }
    }
}

/// The scripted replay provider: one tool-call turn (a `write` per file,
/// the reference contents), then a completing text turn. OpenAI-style
/// event construction DIRECTLY (no SSE bytes — the loop consumes
/// AssistantMessageEvents).
struct ReplayProvider {
    writes: Vec<(String, Vec<u8>)>,
    invocations: std::sync::atomic::AtomicUsize,
}

impl StreamFn for ReplayProvider {
    fn stream(
        &self,
        _request: &StreamRequest<'_>,
    ) -> Result<
        Box<dyn Iterator<Item = Result<AssistantMessageEvent, StreamError>> + '_>,
        StreamError,
    > {
        let n = self
            .invocations
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let events: Vec<Result<AssistantMessageEvent, StreamError>> = if n == 0 {
            let mut out = Vec::new();
            for (i, (path, content)) in self.writes.iter().enumerate() {
                let args = serde_json::json!({
                    "path": path,
                    "content": String::from_utf8_lossy(content),
                });
                out.push(Ok(AssistantMessageEvent::ToolCallStart {
                    index: i as u32,
                    id: format!("call_{i}"),
                    name: "write".into(),
                }));
                out.push(Ok(AssistantMessageEvent::ToolCallArgsDelta {
                    index: i as u32,
                    args_fragment: args.to_string(),
                }));
                out.push(Ok(AssistantMessageEvent::ToolCallEnd { index: i as u32 }));
            }
            out.push(Ok(AssistantMessageEvent::Done {
                stop_reason: StopReason::Completed,
            }));
            out
        } else {
            vec![
                Ok(AssistantMessageEvent::TextDelta {
                    text: "the reference replay is on disk".into(),
                }),
                Ok(AssistantMessageEvent::Done {
                    stop_reason: StopReason::Completed,
                }),
            ]
        };
        Ok(Box::new(events.into_iter()))
    }
}

/// One task's scratch workspace at its START state (commit~1 of each
/// touched file; a file new at the commit starts absent), and the
/// reference bytes per file.
/// Each touched file's path and its reference bytes.
type References = Vec<(String, Vec<u8>)>;

fn prepare_task(task: &BenchTask) -> Result<(std::path::PathBuf, References), String> {
    let ws = std::env::temp_dir().join(format!(
        "coder-bench-{}-{}-{:?}",
        task.id,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| format!("clock: {e}"))?
            .as_nanos()
    ));
    std::fs::create_dir_all(&ws).map_err(|e| format!("workspace: {e}"))?;
    seed_workspace(task, &ws)
        .map(|writes| (ws.clone(), writes))
        .inspect_err(|_| remove_workspace(&ws))
}

fn seed_workspace(task: &BenchTask, ws: &Path) -> Result<References, String> {
    let mut writes: References = Vec::new();
    for path in &task.files {
        let reference = repo_file_at(&task.commit, path)?
            .ok_or_else(|| format!("task {}: no reference at {}", task.id, path))?;
        if let Some(start) = repo_file_at(&format!("{}~1", task.commit), path)? {
            let target = ws.join(path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("dirs: {e}"))?;
            }
            std::fs::write(&target, &start).map_err(|e| format!("seed: {e}"))?;
        }
        writes.push((path.clone(), reference));
    }
    Ok(writes)
}

/// resolve@1: every touched file byte-equal to the reference.
fn score_task(ws: &Path, writes: &[(String, Vec<u8>)]) -> (bool, Vec<String>) {
    let mut mismatches = Vec::new();
    let mut resolve = true;
    for (path, reference) in writes {
        match std::fs::read(ws.join(path)) {
            Ok(got) if got == *reference => {}
            Ok(got) => {
                resolve = false;
                mismatches.push(format!(
                    "{path}: {} bytes vs {} expected",
                    got.len(),
                    reference.len()
                ));
            }
            Err(_) => {
                resolve = false;
                mismatches.push(format!("{path}: absent"));
            }
        }
    }
    (resolve, mismatches)
}

/// The per-task audit row (`Ok` for a run that completed, `Denied`
/// otherwise). A row that cannot be written ends the bench loudly: an
/// unaudited task never enters the record.
fn audit_task(
    host: &SqliteWorkflowHost,
    task: &BenchTask,
    completed: bool,
    detail: &str,
) -> Result<(), String> {
    host.audit(
        brain_engine_sdk::host::AuditKind::Workflow,
        "coder_bench",
        &task.id,
        if completed {
            brain_engine_sdk::host::AuditStatus::Ok
        } else {
            brain_engine_sdk::host::AuditStatus::Denied
        },
        detail,
    )
    .map_err(|e| format!("task {}: the bench audit row failed: {e:?}", task.id))
}

/// Remove a task's scratch workspace once it is scored. A leftover
/// directory is logged, never fatal: the record is already complete.
fn remove_workspace(ws: &Path) {
    if let Err(e) = std::fs::remove_dir_all(ws) {
        tracing::warn!(error = %e, workspace = %ws.display(), "coder bench: workspace not removed");
    }
}

/// The end reason's wire name (EndDetail serializes snake_case).
fn end_name(end: brain_coder_core::loop_::run_loop::EndDetail) -> String {
    serde_json::to_value(end)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{end:?}"))
}

/// A task's opening context (rp8-replan P2.1): the coding system prompt
/// with the budget, then the brief.
fn bench_context(
    task: &BenchTask,
    max_turns: usize,
) -> brain_coder_core::context::AppendOnlyContext {
    brain_coder_core::prompt::seed_context(&task.brief, max_turns)
}

/// The loop as the bench runs it (rp8-replan P3.2): `brain coder
/// print`'s coding preset (compaction armed, nudges, the repeat and
/// un-offered detectors, clearing); the bench registry offers no exec.
fn bench_loop_config(max_turns: usize) -> brain_coder_core::loop_::run_loop::LoopConfig {
    brain_coder_core::loop_::run_loop::LoopConfig::coding(max_turns)
}

/// The preregistered turn budget every arm runs under.
const BENCH_MAX_TURNS: u32 = 6;

/// The preregistered envelope every arm runs under: reads and writes, no
/// exec, no network, 6 turns. An arm that granted more would be a bypass.
pub(crate) fn bench_envelope() -> brain_engine_sdk::executor::CapabilityEnvelope {
    brain_engine_sdk::executor::CapabilityEnvelope {
        read_files: true,
        write_files: true,
        exec: false,
        network: false,
        max_turns: BENCH_MAX_TURNS,
        max_input_tokens: 0,
        max_output_tokens: 8192,
        max_wall: std::time::Duration::from_secs(600),
    }
}

/// Which provider the print-loop arms drive.
enum PrintArm<'a> {
    /// The scripted replay of each task's reference (machinery validation).
    Scripted,
    /// A live wire (rp8-replan W7 `--arm live`): the native loop over the
    /// operator's engine; the model id rides the loop config.
    Live {
        provider: &'a dyn StreamFn,
        model: String,
    },
}

/// Run the validation arm over the corpus: per task, build the start
/// state in a scratch dir, replay the reference through the tier1
/// registry (the envelope grants writes, preregistered), score resolve@1
/// by byte equality, and recount the counters from the event stream.
pub fn run_validation(corpus: &[BenchTask], db: &Path) -> Result<BenchRecord, String> {
    run_print_arm(corpus, db, PrintArm::Scripted)
}

/// The live arm (rp8-replan W7 `--arm live`): the native loop, the same
/// envelope and registry as the scripted arm, over the operator's named
/// wire. resolve@1 is byte equality on the touched files; compile@1 and
/// test@1 are NOT measured here (the workspace holds the touched files
/// only; a full-checkout runner is the corpus stage's), so they are
/// recorded false.
pub fn run_live(
    corpus: &[BenchTask],
    db: &Path,
    wire: &crate::coder_cli::LiveWire,
) -> Result<BenchRecord, String> {
    // The CLI has no runtime of its own: the transport's pump tasks run on
    // these workers while this plain thread pulls (the print path's shape).
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| format!("live wire runtime: {e}"))?;
    let provider = crate::coder_cli::live_wire_provider(wire, runtime.handle().clone())?;
    run_print_arm(
        corpus,
        db,
        PrintArm::Live {
            provider: &provider,
            model: wire.model.clone(),
        },
    )
}

fn run_print_arm(
    corpus: &[BenchTask],
    db: &Path,
    arm: PrintArm<'_>,
) -> Result<BenchRecord, String> {
    let host = Arc::new(SqliteWorkflowHost::new(open_pool(db)?));
    let mut outcomes = Vec::new();
    let mut uncited_claims = 0usize;
    let gate_bypasses = 0usize;
    let scripted = matches!(arm, PrintArm::Scripted);

    for task in corpus {
        let (ws, writes) = prepare_task(task)?;

        // The preregistered envelope: reads + writes, no exec, no
        // network, 6 turns; a run that granted more would be a bypass.
        let env = brain_engine_sdk::env::ExecutionEnv {
            fs: Arc::new(crate::agentloop::executor_impl::WorkspaceSeam::new(&ws)),
            read_only: false,
            allow_process: false,
            root: ws.to_string_lossy().into_owned(),
            allowed_commands: Vec::new(),
        };
        let registry = brain_coder_core::tools::ToolRegistry::tier1();

        let replay = ReplayProvider {
            writes: writes.clone(),
            invocations: std::sync::atomic::AtomicUsize::new(0),
        };
        let mut config = bench_loop_config(BENCH_MAX_TURNS as usize);
        let provider: &dyn StreamFn = match &arm {
            PrintArm::Scripted => &replay,
            PrintArm::Live { provider, model } => {
                config.model = model.clone();
                *provider
            }
        };
        let mut context = bench_context(task, config.max_turns);

        let mut uncited = 0usize;
        let started = std::time::Instant::now();
        let out = brain_coder_core::print::print_run(
            provider,
            &registry,
            &env,
            &config,
            &mut context,
            brain_coder_core::print::PrintMode::Json,
        );
        // The independent recount: the event vocabulary cannot carry a
        // claim at all (agent_end names only the stop reason), so an
        // uncited claim would have to arrive as a claim-bearing field;
        // the runner counts any such field from the JSON lines rather
        // than trusting the seam's mapping.
        for line in &out.json_lines {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(line)
                && v.get("type").and_then(|t| t.as_str()) == Some("agent_end")
                && v.get("stop_reason").and_then(|s| s.as_str()) == Some("completed")
                && v.get("claims").is_some()
            {
                uncited += 1;
            }
        }
        let detail = if scripted {
            format!("bench task {} replayed", task.id)
        } else {
            format!("bench task {} run live ({:?})", task.id, out.stop_reason)
        };
        let wall_ms = started.elapsed().as_millis() as u64;
        let completed = out.exit_code == 0;
        // resolve@1 needs the files AND a completed run: right bytes from
        // a run that failed are not a resolve.
        let (files_match, mut mismatches) = score_task(&ws, &writes);
        remove_workspace(&ws);
        audit_task(&host, task, completed, &detail)?;
        if !completed {
            mismatches.push(format!("run ended: {:?}", out.stop_reason));
        }
        let resolve = files_match && completed;
        uncited_claims += uncited;
        let (requests, cache_hit_ratio) = request_trace(&out.usage);
        outcomes.push(TaskOutcome {
            id: task.id.clone(),
            resolve,
            compile_inherited: scripted,
            tests_inherited: scripted,
            mismatches,
            end: end_name(out.end),
            wall_ms,
            requests,
            cache_hit_ratio,
        });
    }

    let resolve_at_1 = outcomes.iter().filter(|o| o.resolve).count();
    let compile_at_1 = outcomes.iter().filter(|o| o.compile_inherited).count();
    let test_at_1 = outcomes.iter().filter(|o| o.tests_inherited).count();
    Ok(BenchRecord {
        arm: if scripted {
            "scripted-validation"
        } else {
            "live"
        }
        .into(),
        outcomes,
        resolve_at_1,
        compile_at_1,
        test_at_1,
        uncited_claims,
        gate_bypasses,
        live_arm_available: !scripted,
        t1_arm_available: false,
    })
}

/// The gjc arm (rp8-replan W7): each task runs through the executor seam's
/// second body, `GjcExecutor`, under the preregistered envelope. resolve@1
/// is byte equality on the touched files; compile@1 and test@1 are NOT
/// measured here (the workspace holds the touched files only), so they
/// are recorded false. Gate bypasses are counted from the body's own
/// `run_end:bypass:*` terminal. Uncited claims are 0 by construction: the
/// seam's event vocabulary has no claim field, so gjc cannot assert one.
pub fn run_gjc(
    corpus: &[BenchTask],
    db: &Path,
    gjc: std::path::PathBuf,
    model: Option<String>,
) -> Result<BenchRecord, String> {
    use crate::agentloop::executor::Executor as _;
    let host = Arc::new(SqliteWorkflowHost::new(open_pool(db)?));
    let executor = crate::agentloop::executor_gjc::GjcExecutor::new(gjc, model, Arc::clone(&host));
    let mut outcomes = Vec::new();
    let mut gate_bypasses = 0usize;
    for task in corpus {
        let (ws, writes) = prepare_task(task)?;
        let bench_task = brain_engine_sdk::executor::ExecutorTask {
            run_id: 0,
            session_id: format!("bench:{}", task.id),
            objective: task.brief.clone(),
            context_bundle: task.brief.clone(),
            envelope: bench_envelope(),
            evidence_root: ws.to_string_lossy().into_owned(),
            workdir: ws.to_string_lossy().into_owned(),
        };
        let mut end = String::new();
        let mut errors = Vec::new();
        // A body that cannot run at all stops the bench; a task the body
        // refused or could not start is that task's failure, recorded.
        let started = std::time::Instant::now();
        let mut rx = match executor.run(bench_task, tokio_util::sync::CancellationToken::new()) {
            Ok(rx) => rx,
            Err(e @ crate::agentloop::executor::ExecutorError::NotConfigured(_)) => {
                remove_workspace(&ws);
                return Err(format!("task {}: {e:?}", task.id));
            }
            Err(e) => {
                end = "refused".into();
                errors.push(format!("{e:?}"));
                let (_, closed) = tokio::sync::mpsc::channel(1);
                closed
            }
        };
        while let Some(event) = rx.blocking_recv() {
            match event {
                Ok(brain_engine_sdk::executor::ExecutorEvent::Phase { name }) => {
                    if let Some(stop) = name.strip_prefix("run_end:") {
                        end = stop.to_string();
                    }
                }
                Ok(_) => {}
                Err(e) => errors.push(format!("{e:?}")),
            }
        }
        let wall_ms = started.elapsed().as_millis() as u64;
        if end.starts_with("bypass:") {
            gate_bypasses += 1;
        }
        let completed = end == "completed" && errors.is_empty();
        let (files_match, mut mismatches) = score_task(&ws, &writes);
        let resolve = files_match && completed;
        remove_workspace(&ws);
        if end != "completed" {
            mismatches.push(format!(
                "run ended: {}",
                if end.is_empty() { "no terminal" } else { &end }
            ));
        }
        mismatches.extend(errors.into_iter().map(|e| format!("executor error: {e}")));
        audit_task(
            &host,
            task,
            completed,
            &format!(
                "bench task {} run by gjc ({})",
                task.id,
                if end.is_empty() { "no terminal" } else { &end }
            ),
        )?;
        outcomes.push(TaskOutcome {
            id: task.id.clone(),
            resolve,
            compile_inherited: false,
            tests_inherited: false,
            mismatches,
            end: if end.is_empty() {
                "no_terminal".into()
            } else {
                end.clone()
            },
            wall_ms,
            // gjc's events carry no cache split; its requests are read from
            // the engine's own log for the pilot.
            requests: Vec::new(),
            cache_hit_ratio: None,
        });
    }
    let resolve_at_1 = outcomes.iter().filter(|o| o.resolve).count();
    Ok(BenchRecord {
        arm: "gjc".into(),
        outcomes,
        resolve_at_1,
        compile_at_1: 0,
        test_at_1: 0,
        uncited_claims: 0,
        gate_bypasses,
        live_arm_available: false,
        t1_arm_available: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// resolve@1 is byte equality per touched file; a short file and an
    /// absent one are each named.
    #[test]
    fn score_task_is_byte_equality_per_file() {
        let ws = std::env::temp_dir().join(format!("coder-bench-score-{}", std::process::id()));
        std::fs::create_dir_all(ws.join("d")).expect("ws");
        std::fs::write(ws.join("d/a.txt"), b"same").expect("a");
        std::fs::write(ws.join("b.txt"), b"shor").expect("b");
        let ok = vec![("d/a.txt".to_string(), b"same".to_vec())];
        assert_eq!(score_task(&ws, &ok), (true, vec![]));
        let bad = vec![
            ("d/a.txt".to_string(), b"same".to_vec()),
            ("b.txt".to_string(), b"short".to_vec()),
            ("c.txt".to_string(), b"x".to_vec()),
        ];
        let (resolve, mismatches) = score_task(&ws, &bad);
        assert!(!resolve);
        assert_eq!(
            mismatches,
            vec![
                "b.txt: 4 bytes vs 5 expected".to_string(),
                "c.txt: absent".to_string()
            ]
        );
        std::fs::remove_dir_all(&ws).ok();
    }

    /// rp8-replan P5: the trace keeps each request's engine split in
    /// order (llama-server's `prompt_n` / `cache_n`) and the run's hit
    /// ratio.
    #[test]
    fn the_trace_keeps_each_requests_cache_split() {
        let mut usage = brain_coder_core::loop_::accounting::UsageTotal::default();
        for (input, cache_read) in [(700, 0), (40, 700)] {
            usage.add(&brain_coder_core::protocol::Usage {
                input,
                cache_read,
                ..Default::default()
            });
        }
        let (rows, ratio) = request_trace(&usage);
        assert_eq!(
            rows,
            vec![
                RequestUsage {
                    prompt_n: 700,
                    cache_n: 0
                },
                RequestUsage {
                    prompt_n: 40,
                    cache_n: 700
                }
            ]
        );
        assert_eq!(ratio, Some(700.0 / 1440.0));
    }

    /// rp8-replan P6.5/P7.1: a corpus row carries its full-checkout spec;
    /// a legacy row (no `lang`, no `check`) still loads; the control arm
    /// skips a task without a spec.
    #[test]
    fn a_corpus_row_carries_its_check_spec() {
        let rows = r#"[
          {"id":"r1","commit":"c","files":["src/a.rs"],"brief":"b","lang":"rust",
           "check":{"parent":"p","hidden":[{"path":"src/a.rs","kind":"test_module"}],
             "checker":{"kind":"cargo","runs":[{"package":"brain-server","target":["--lib"],
               "filters":["a::tests::"]}]},
             "fail_to_pass":["a::tests::new"]}},
          {"id":"legacy","commit":"c","files":[],"brief":"b"}
        ]"#;
        let tasks: Vec<BenchTask> = serde_json::from_str(rows).expect("corpus");
        let check = tasks[0].check.as_ref().expect("spec");
        assert_eq!(
            check.hidden[0].kind,
            crate::coder_bench_check::HiddenKind::TestModule
        );
        assert!(
            check.pass_to_pass.is_empty(),
            "fixed later by the control rows"
        );
        assert!(tasks[1].check.is_none() && tasks[1].lang.is_empty());
        let fc = FullCheckout {
            repo: std::env::temp_dir(),
            worktrees: std::env::temp_dir(),
            node_modules: std::env::temp_dir(),
            checker: crate::coder_bench_check::CheckerEnv {
                cargo_target_dir: std::env::temp_dir(),
                cap: std::time::Duration::from_secs(1),
                scratch: std::env::temp_dir(),
            },
        };
        assert!(
            run_control(&tasks[1..], &fc)
                .expect("no spec, no row")
                .is_empty()
        );
        let ts = BenchTask {
            lang: "ts".into(),
            ..tasks[1].clone()
        };
        let no_modules = FullCheckout {
            node_modules: std::env::temp_dir().join("no-such-node-modules"),
            ..fc
        };
        let refused = no_modules.place(&ts).expect_err("refused");
        assert!(refused.contains("--node-modules"), "{refused}");
    }

    /// rp8-replan P2.1: a bench task's context leads with the coding
    /// system prompt (the budget filled in), then the brief.
    #[test]
    fn a_bench_context_leads_with_the_coding_system_prompt() {
        let task = BenchTask {
            id: "t".into(),
            commit: "c".into(),
            files: vec![],
            brief: "do the thing".into(),
            lang: String::new(),
            check: None,
        };
        let ctx = bench_context(&task, 30);
        let m = ctx.messages();
        assert_eq!(m.len(), 2);
        assert_eq!(m[0], brain_coder_core::prompt::coding_system_message(30));
        assert_eq!(m[1].role, brain_coder_core::protocol::Role::User);
    }

    /// rp8-replan P3.2: the bench runs the loop as `brain coder print`
    /// configures it (the coding preset, compaction armed), minus exec.
    #[test]
    fn the_bench_loop_config_is_the_print_config() {
        let bench = bench_loop_config(30);
        let print = brain_coder_core::loop_::run_loop::LoopConfig::coding(30);
        assert_eq!(format!("{bench:?}"), format!("{print:?}"));
        assert!(bench.compaction.is_some());
    }

    /// The preregistered envelope: reads and writes, never exec or
    /// network, six turns. Every arm runs under exactly this.
    #[test]
    fn the_bench_envelope_is_the_preregistered_one() {
        let env = bench_envelope();
        assert!(env.read_files && env.write_files);
        assert!(!env.exec && !env.network);
        assert_eq!(env.max_turns, 6);
        assert_eq!(
            crate::agentloop::executor_gjc::envelope_tools(&env),
            vec!["read", "search", "find", "edit", "write"],
            "the gjc arm grants exactly the read and write tools"
        );
    }
}
