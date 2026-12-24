use std::io::Write;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};

use crate::lines::{Line, Lines, MAX_LINE_BYTES, Pipe, pump};
use crate::{sidecar, signature, talk};

pub const EVENT: &str = "term";
const MAX_FIELDS: usize = 32;
const SIGKILL: i32 = 9;
const REAP_POLL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TermError {
    CommandUnknown,
    ParamInvalid,
    ProgramMissing,
    LineOverCap,
    ChildDead,
    Refused(signature::Refusal),
}

impl TermError {
    pub fn code(self) -> &'static str {
        match self {
            Self::CommandUnknown => "term_command_unknown",
            Self::ParamInvalid => "term_param_invalid",
            Self::ProgramMissing => "term_program_missing",
            Self::LineOverCap => "term_line_over_cap",
            Self::ChildDead => "term_child_dead",
            Self::Refused(refusal) => refusal.code("term_program_missing"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Takes {
    Nothing,
    Locale,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub name: &'static str,
    #[serde(skip)]
    pub program: &'static str,
    #[serde(skip)]
    args: &'static [&'static str],
    pub takes: Takes,
}

pub const REGISTRY: [Entry; 2] = [
    Entry {
        name: "kernel_version",
        program: sidecar::SIDECAR_NAME,
        args: &["--version"],
        takes: Takes::Nothing,
    },
    Entry {
        name: "speech_status",
        program: talk::HELPER,
        args: &["status", "--locale"],
        takes: Takes::Locale,
    },
];

pub fn entry(name: &str) -> Result<&'static Entry, TermError> {
    REGISTRY
        .iter()
        .find(|entry| entry.name == name)
        .ok_or(TermError::CommandUnknown)
}

impl Entry {
    pub fn argv(&self, param: &str) -> Result<Vec<String>, TermError> {
        let mut argv: Vec<String> = self.args.iter().map(|arg| arg.to_string()).collect();
        match self.takes {
            Takes::Nothing if param.is_empty() => {}
            Takes::Locale if talk::valid_locale(param) => argv.push(param.to_string()),
            _ => return Err(TermError::ParamInvalid),
        }
        Ok(argv)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Field {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Next {
    RunAgain,
    Reinstall,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TermEvent {
    Started {
        run: u64,
        command: String,
    },
    Text {
        run: u64,
        text: String,
    },
    Fields {
        run: u64,
        fields: Vec<Field>,
    },
    Cut {
        run: u64,
        code: &'static str,
    },
    Exited {
        run: u64,
        status: i32,
    },
    Dead {
        run: u64,
        code: &'static str,
        fault: String,
        next: Next,
    },
    Stopped {
        run: u64,
    },
    Refused {
        code: &'static str,
    },
}

fn fields(text: &str) -> Option<Vec<Field>> {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(text.trim()) else {
        return None;
    };
    Some(
        map.into_iter()
            .take(MAX_FIELDS)
            .map(|(name, value)| Field {
                name,
                value: match value {
                    Value::String(text) => text,
                    other => other.to_string(),
                },
            })
            .collect(),
    )
}

pub fn shown(run: u64, line: Line) -> TermEvent {
    match line {
        Line::OverCap => TermEvent::Cut {
            run,
            code: TermError::LineOverCap.code(),
        },
        Line::Text(text) => fields(&text).map_or_else(
            || TermEvent::Text { run, text },
            |fields| TermEvent::Fields { run, fields },
        ),
    }
}

fn ending(run: u64, status: ExitStatus) -> TermEvent {
    if let Some(status) = status.code() {
        return TermEvent::Exited { run, status };
    }
    let signal = status.signal();
    TermEvent::Dead {
        run,
        code: TermError::ChildDead.code(),
        fault: signal.map_or_else(|| "lost".to_string(), |signal| format!("signal_{signal}")),
        next: if signal == Some(SIGKILL) {
            Next::Reinstall
        } else {
            Next::RunAgain
        },
    }
}

struct Live {
    run: u64,
    child: Child,
    stdin: Option<ChildStdin>,
}

type Slot = Arc<Mutex<Option<Live>>>;

fn lock(slot: &Slot) -> MutexGuard<'_, Option<Live>> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

fn holds(slot: &Slot, run: u64) -> bool {
    lock(slot).as_ref().is_some_and(|live| live.run == run)
}

fn end(mut live: Live) {
    drop(live.stdin.take());
    if let Err(error) = live.child.kill() {
        eprintln!("term_kill_failed: {error}");
    }
    if let Err(error) = live.child.wait() {
        eprintln!("term_wait_failed: {error}");
    }
}

enum Reaped {
    Status(ExitStatus),
    Lost,
}

fn reaped(slot: &Slot, run: u64) -> Option<Reaped> {
    loop {
        {
            let mut guard = lock(slot);
            let live = guard.as_mut().filter(|live| live.run == run)?;
            let reaped = match live.child.try_wait() {
                Ok(None) => None,
                Ok(Some(status)) => Some(Reaped::Status(status)),
                Err(_) => Some(Reaped::Lost),
            };
            if reaped.is_some() {
                guard.take();
                return reaped;
            }
        }
        std::thread::sleep(REAP_POLL);
    }
}

fn follow(run: u64, slot: &Slot, from: mpsc::Receiver<Pipe>, emit: &dyn Fn(TermEvent)) {
    let mut out = Lines::default();
    let mut err = Lines::default();
    let said = |line: Line| {
        let live = holds(slot, run);
        if live {
            emit(shown(run, line));
        }
        live
    };
    for pipe in from {
        let lines = match pipe {
            Pipe::Out(bytes) => out.push(&bytes),
            Pipe::Err(bytes) => err.push(&bytes),
        };
        if !lines.into_iter().all(said) {
            return;
        }
    }
    if ![out.finish(), err.finish()].into_iter().flatten().all(said) {
        return;
    }
    match reaped(slot, run) {
        Some(Reaped::Status(status)) => emit(ending(run, status)),
        Some(Reaped::Lost) => emit(TermEvent::Dead {
            run,
            code: TermError::ChildDead.code(),
            fault: "lost".to_string(),
            next: Next::RunAgain,
        }),
        None => {}
    }
}

#[derive(Default)]
pub struct Terminal {
    slot: Slot,
    next: AtomicU64,
}

impl Terminal {
    pub fn start(
        &self,
        command: &str,
        program: &Path,
        args: &[String],
        emit: impl Fn(TermEvent) + Send + 'static,
    ) -> Result<u64, TermError> {
        if let Some(run) = self.stop() {
            emit(TermEvent::Stopped { run });
        }
        let mut child = Command::new(program)
            .args(args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| TermError::ProgramMissing)?;
        let run = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let (to, from) = mpsc::channel();
        if let Some(stdout) = child.stdout.take() {
            pump(stdout, Pipe::Out, to.clone());
        }
        if let Some(stderr) = child.stderr.take() {
            pump(stderr, Pipe::Err, to);
        }
        let stdin = child.stdin.take();
        *lock(&self.slot) = Some(Live { run, child, stdin });
        emit(TermEvent::Started {
            run,
            command: command.to_string(),
        });
        let slot = self.slot.clone();
        std::thread::spawn(move || follow(run, &slot, from, &emit));
        Ok(run)
    }

    pub fn send(&self, line: &str) -> Result<(), TermError> {
        if line.len() > MAX_LINE_BYTES {
            return Err(TermError::LineOverCap);
        }
        if line.contains(['\n', '\r']) {
            return Err(TermError::ParamInvalid);
        }
        let (run, mut stdin) = {
            let mut guard = lock(&self.slot);
            let live = guard.as_mut().ok_or(TermError::ChildDead)?;
            if !matches!(live.child.try_wait(), Ok(None)) {
                return Err(TermError::ChildDead);
            }
            (live.run, live.stdin.take().ok_or(TermError::ChildDead)?)
        };
        let written = stdin
            .write_all(format!("{line}\n").as_bytes())
            .and_then(|()| stdin.flush());
        if let Some(live) = lock(&self.slot).as_mut().filter(|live| live.run == run) {
            live.stdin = Some(stdin);
        }
        written.map_err(|_| TermError::ChildDead)
    }

    pub fn stop(&self) -> Option<u64> {
        let live = lock(&self.slot).take()?;
        let run = live.run;
        end(live);
        Some(run)
    }
}

fn emitter(app: &AppHandle) -> impl Fn(TermEvent) + Send + 'static {
    let app = app.clone();
    move |event| {
        if let Err(error) = app.emit(EVENT, &event) {
            eprintln!("term_emit_failed: {error}");
        }
    }
}

fn run_named(app: &AppHandle, command: &str, param: &str) -> Result<u64, TermError> {
    let entry = entry(command)?;
    let argv = entry.argv(param.trim())?;
    let program = signature::program(entry.program).map_err(TermError::Refused)?;
    app.state::<Terminal>()
        .start(entry.name, &program, &argv, emitter(app))
}

#[tauri::command]
pub fn term_commands() -> &'static [Entry] {
    &REGISTRY
}

#[tauri::command]
pub fn term_run(app: AppHandle, command: String, param: String) {
    if let Err(error) = run_named(&app, &command, &param) {
        emitter(&app)(TermEvent::Refused { code: error.code() });
    }
}

#[tauri::command(async)]
pub fn term_send(app: AppHandle, line: String) {
    if let Err(error) = app.state::<Terminal>().send(&line) {
        emitter(&app)(TermEvent::Refused { code: error.code() });
    }
}

#[tauri::command]
pub fn term_stop(app: AppHandle) {
    if let Some(run) = app.state::<Terminal>().stop() {
        emitter(&app)(TermEvent::Stopped { run });
    }
}
