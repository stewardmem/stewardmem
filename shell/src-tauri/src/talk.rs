//! Talk's listener. The core runs `shell-talk` (beside the app's own
//! executable) for one spoken question at a time and hands each line it
//! prints to the page as a `talk://event`. Recognition happens on the Mac,
//! in Apple's Speech framework; this module never sees audio.
//!
//! One run at a time: a new `talk_listen` or a `talk_stop` ends the one
//! before. A run the page stopped says nothing more; a helper that dies
//! without a last word is reported as `failed`.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::Emitter;

use crate::lines::{Line, Lines, Pipe, pump};
use crate::signature;

/// The event the page listens for.
pub const EVENT: &str = "talk://event";
pub const HELPER: &str = "shell-talk";
/// The most text one event carries; a question longer than this is cut.
const MAX_TEXT: usize = 4_000;
const MAX_RUN_BYTES: u64 = 8 * 1024 * 1024;
const MAX_STATUS_BYTES: u64 = 64 * 1024;
const TALK_IDLE_MS: u64 = 120_000;
const TALK_IDLE: Duration = Duration::from_millis(TALK_IDLE_MS);

/// One line from the helper, as the page receives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum TalkEvent {
    Status { status: String },
    Installing { percent: u8 },
    Listening,
    Partial { text: String },
    Final { text: String },
    Error { code: String },
}

impl TalkEvent {
    fn ends_the_run(&self) -> bool {
        matches!(self, Self::Final { .. } | Self::Error { .. })
    }
}

/// A helper line as an event the page may trust: known fields only, text
/// cut to [`MAX_TEXT`], an error code of lower-case letters and `_`.
pub fn parse_line(line: &str) -> Option<TalkEvent> {
    let event: TalkEvent = serde_json::from_str(line.trim()).ok()?;
    let cut = |text: String| text.chars().take(MAX_TEXT).collect::<String>();
    let word = |text: &str| {
        !text.is_empty()
            && text.len() <= 40
            && text.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
    };
    match event {
        TalkEvent::Partial { text } => Some(TalkEvent::Partial { text: cut(text) }),
        TalkEvent::Final { text } => Some(TalkEvent::Final { text: cut(text) }),
        TalkEvent::Installing { percent } => Some(TalkEvent::Installing {
            percent: percent.min(100),
        }),
        TalkEvent::Error { code } if word(&code) => Some(TalkEvent::Error { code }),
        TalkEvent::Error { .. } => Some(TalkEvent::Error {
            code: "failed".into(),
        }),
        TalkEvent::Status { status } if word(&status) => Some(TalkEvent::Status { status }),
        TalkEvent::Status { .. } => None,
        TalkEvent::Listening => Some(TalkEvent::Listening),
    }
}

/// A language tag such as `en`, `nl-NL` or `pt_BR`, and nothing else: it
/// starts with a letter, so it can never read as one of the helper's flags.
pub fn valid_locale(locale: &str) -> bool {
    (2..=16).contains(&locale.len())
        && locale.starts_with(|c: char| c.is_ascii_alphabetic())
        && locale
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn helper_path() -> Result<PathBuf, String> {
    signature::program(HELPER).map_err(|refusal| refusal.code("talk_unavailable").to_string())
}

struct Run {
    id: u64,
    child: Child,
}

static RUN: Mutex<Option<Run>> = Mutex::new(None);
static NEXT: Mutex<u64> = Mutex::new(0);

fn end(mut child: Child) {
    // Closing stdin is the helper's own signal to stop; kill in case it
    // is busy, then reap it.
    drop(child.stdin.take());
    if let Err(error) = child.kill() {
        eprintln!("talk: kill after stop: {error}");
    }
    if let Err(error) = child.wait() {
        eprintln!("talk: wait after stop: {error}");
    }
}

fn spawn(helper: &Path, args: &[&str], stdin: Stdio) -> Result<(Child, ChildStdout), String> {
    let mut child = Command::new(helper)
        .args(args)
        .env_clear()
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("talk_unavailable: {error}"))?;
    let stdout = child.stdout.take().ok_or("talk_unavailable: no stdout")?;
    Ok((child, stdout))
}

fn events(stdout: ChildStdout, cap: u64, idle: Duration) -> impl Iterator<Item = TalkEvent> {
    let (to, from) = mpsc::channel();
    pump(stdout.take(cap), Pipe::Out, to);
    let mut lines = Lines::default();
    std::iter::from_fn(move || match from.recv_timeout(idle) {
        Ok(Pipe::Out(bytes) | Pipe::Err(bytes)) => Some(lines.push(&bytes)),
        Err(mpsc::RecvTimeoutError::Disconnected) => lines.finish().map(|line| vec![line]),
        Err(mpsc::RecvTimeoutError::Timeout) => None,
    })
    .flatten()
    .map_while(|line| match line {
        Line::Text(text) => Some(text),
        Line::OverCap => None,
    })
    .filter_map(|text| parse_line(&text))
}

fn take_if(id: u64) -> Option<Run> {
    let mut slot = RUN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if slot.as_ref().is_some_and(|run| run.id == id) {
        slot.take()
    } else {
        None
    }
}

fn finish(id: u64, last: TalkEvent, emit: impl Fn(TalkEvent)) {
    if let Some(run) = take_if(id) {
        emit(last);
        end(run.child);
    }
}

/// Start one run of `helper listen` and send its events to `emit`. Returns
/// once the helper has started; the events follow on a thread.
pub fn start(
    helper: &Path,
    args: &[&str],
    idle: Duration,
    emit: impl Fn(TalkEvent) + Send + 'static,
) -> Result<(), String> {
    stop();
    let (child, stdout) = spawn(helper, args, Stdio::piped())?;
    let id = {
        let mut next = NEXT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *next += 1;
        *next
    };
    *RUN.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Run { id, child });
    std::thread::spawn(move || {
        for event in events(stdout, MAX_RUN_BYTES, idle) {
            if event.ends_the_run() {
                finish(id, event, &emit);
                return;
            }
            // A run that was stopped or replaced says nothing more.
            if RUN
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_ref()
                .map(|run| run.id)
                != Some(id)
            {
                return;
            }
            emit(event);
        }
        let failed = TalkEvent::Error {
            code: "failed".into(),
        };
        finish(id, failed, &emit);
    });
    Ok(())
}

/// End the current run, if any, without a last event.
pub fn stop() {
    let run = RUN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(run) = run {
        end(run.child);
    }
}

/// Listen for one question in `locale`. Events arrive as `talk://event`.
/// `true` once the helper runs: the page reads a missing core as `null`.
#[tauri::command]
pub fn talk_listen(app: tauri::AppHandle, locale: String) -> Result<bool, String> {
    if !valid_locale(&locale) {
        return Err("talk_locale_invalid".to_string());
    }
    let helper = helper_path()?;
    start(
        &helper,
        &["listen", "--locale", &locale],
        TALK_IDLE,
        move |event| {
            if let Err(error) = app.emit(EVENT, &event) {
                eprintln!("talk: emit failed: {error}");
            }
        },
    )?;
    Ok(true)
}

#[tauri::command]
pub fn talk_stop() {
    stop();
}

/// Whether Talk can work here in `locale`: the helper is present, the OS is
/// new enough, and the language is installed or can be downloaded. Asks
/// only; downloads nothing.
#[tauri::command]
pub async fn talk_available(locale: String) -> bool {
    if !valid_locale(&locale) {
        return false;
    }
    let Ok(helper) = helper_path() else {
        return false;
    };
    tauri::async_runtime::spawn_blocking(move || available(&helper, &locale, TALK_IDLE))
        .await
        .unwrap_or(false)
}

fn available(helper: &Path, locale: &str, idle: Duration) -> bool {
    let Ok((child, stdout)) = spawn(helper, &["status", "--locale", locale], Stdio::null()) else {
        return false;
    };
    let ready = events(stdout, MAX_STATUS_BYTES, idle).any(|event| {
        matches!(event, TalkEvent::Status { status } if status == "installed" || status == "supported" || status == "downloading")
    });
    end(child);
    ready
}

#[cfg(test)]
#[path = "talk_pins.rs"]
mod talk_pins;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{MutexGuard, PoisonError, mpsc};

    static TURN: Mutex<()> = Mutex::new(());

    pub(super) fn turn() -> MutexGuard<'static, ()> {
        TURN.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[test]
    fn a_line_becomes_an_event_the_page_can_trust() {
        assert_eq!(
            parse_line(r#"{"event":"listening"}"#),
            Some(TalkEvent::Listening)
        );
        assert_eq!(
            parse_line(r#"{"event":"final","text":"What about coffee?"}"#),
            Some(TalkEvent::Final {
                text: "What about coffee?".into()
            })
        );
        assert_eq!(
            parse_line(r#"{"event":"installing","percent":250}"#),
            Some(TalkEvent::Installing { percent: 100 })
        );
        assert_eq!(
            parse_line(r#"{"event":"installing","percent":300}"#),
            None,
            "not a percent"
        );
        assert_eq!(
            parse_line(r#"{"code":"microphone_denied","detail":"x","event":"error"}"#),
            Some(TalkEvent::Error {
                code: "microphone_denied".into()
            })
        );
        assert_eq!(
            parse_line(r#"{"code":"<script>","event":"error"}"#),
            Some(TalkEvent::Error {
                code: "failed".into()
            }),
            "an odd code is a plain failure"
        );
        assert_eq!(parse_line("not json"), None);
        assert_eq!(parse_line(r#"{"event":"shell","cmd":"rm"}"#), None);
        let long = format!(
            r#"{{"event":"partial","text":"{}"}}"#,
            "a".repeat(MAX_TEXT + 10)
        );
        let Some(TalkEvent::Partial { text }) = parse_line(&long) else {
            panic!("partial")
        };
        assert_eq!(text.chars().count(), MAX_TEXT);
    }

    #[test]
    fn only_a_plain_language_tag_reaches_the_helper() {
        for good in ["en", "nl-NL", "pt_BR", "zh-Hans-CN"] {
            assert!(valid_locale(good), "{good}");
        }
        for bad in [
            "",
            "e",
            "en;rm",
            "--file",
            "-en",
            "en US",
            "a-very-long-locale-tag",
        ] {
            assert!(!valid_locale(bad), "{bad}");
        }
    }

    /// A stand-in helper: a shell script that prints what `shell-talk` does.
    pub(super) fn standin(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("talk-standin.sh");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        path
    }

    pub(super) fn collect(rx: &mpsc::Receiver<TalkEvent>) -> Vec<TalkEvent> {
        let mut events = Vec::new();
        while let Ok(event) = rx.recv_timeout(Duration::from_secs(5)) {
            let last = event.ends_the_run();
            events.push(event);
            if last {
                break;
            }
        }
        events
    }

    // The runs share one slot, so these cases run in one test, in order.
    #[test]
    fn a_run_forwards_its_lines_and_reports_a_silent_death() {
        let _turn = turn();
        let dir = std::env::temp_dir().join(format!("talk-pins-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");

        let helper = standin(
            &dir,
            r#"echo '{"event":"listening"}'; echo 'noise'; echo '{"event":"partial","text":"Hi"}'; echo '{"event":"final","text":"Hi there"}'"#,
        );
        let (tx, rx) = mpsc::channel();
        start(&helper, &[], TALK_IDLE, move |event| {
            tx.send(event).expect("send")
        })
        .expect("start");
        assert_eq!(
            collect(&rx),
            vec![
                TalkEvent::Listening,
                TalkEvent::Partial { text: "Hi".into() },
                TalkEvent::Final {
                    text: "Hi there".into()
                },
            ]
        );

        let helper = standin(&dir, r#"echo '{"event":"listening"}'; exit 3"#);
        let (tx, rx) = mpsc::channel();
        start(&helper, &[], TALK_IDLE, move |event| {
            tx.send(event).expect("send")
        })
        .expect("start");
        assert_eq!(
            collect(&rx),
            vec![
                TalkEvent::Listening,
                TalkEvent::Error {
                    code: "failed".into()
                }
            ]
        );

        // A stopped run says nothing more, even what it was about to say.
        let helper = standin(
            &dir,
            r#"echo '{"event":"listening"}'; sleep 1; echo '{"event":"final","text":"late"}'"#,
        );
        let (tx, rx) = mpsc::channel();
        start(&helper, &[], TALK_IDLE, move |event| {
            tx.send(event).expect("send")
        })
        .expect("start");
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(TalkEvent::Listening)
        );
        stop();
        assert!(
            rx.recv_timeout(Duration::from_secs(2)).is_err(),
            "nothing after a stop"
        );
        assert!(RUN.lock().expect("lock").is_none());
        std::fs::remove_dir_all(&dir).expect("clean up");
    }
}
