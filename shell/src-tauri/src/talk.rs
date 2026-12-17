//! Talk's listener. The core runs `shell-talk` (beside the app's own
//! executable) for one spoken question at a time and hands each line it
//! prints to the page as a `talk://event`. Recognition happens on the Mac,
//! in Apple's Speech framework; this module never sees audio.
//!
//! One run at a time: a new `talk_listen` or a `talk_stop` ends the one
//! before. A run the page stopped says nothing more; a helper that dies
//! without a last word is reported as `failed`.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::Emitter;

/// The event the page listens for.
pub const EVENT: &str = "talk://event";
const HELPER: &str = "shell-talk";
/// The most text one event carries; a question longer than this is cut.
const MAX_TEXT: usize = 4_000;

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
fn valid_locale(locale: &str) -> bool {
    (2..=16).contains(&locale.len())
        && locale.starts_with(|c: char| c.is_ascii_alphabetic())
        && locale
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn helper_path() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|error| format!("current_exe: {error}"))?;
    let path = exe.parent().unwrap_or_else(|| Path::new("")).join(HELPER);
    if path.is_file() {
        Ok(path)
    } else {
        Err("talk_unavailable".to_string())
    }
}

struct Run {
    id: u64,
    child: Child,
}

static RUN: Mutex<Option<Run>> = Mutex::new(None);
static NEXT: Mutex<u64> = Mutex::new(0);

fn end(run: Option<Run>) {
    if let Some(mut run) = run {
        // Closing stdin is the helper's own signal to stop; kill in case it
        // is busy, then reap it.
        drop(run.child.stdin.take());
        if let Err(error) = run.child.kill() {
            eprintln!("talk: kill after stop: {error}");
        }
        if let Err(error) = run.child.wait() {
            eprintln!("talk: wait after stop: {error}");
        }
    }
}

fn take_if(id: u64) -> Option<Run> {
    let mut slot = RUN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if slot.as_ref().is_some_and(|run| run.id == id) {
        slot.take()
    } else {
        None
    }
}

/// Start one run of `helper listen` and send its events to `emit`. Returns
/// once the helper has started; the events follow on a thread.
pub fn start(
    helper: &Path,
    args: &[&str],
    emit: impl Fn(TalkEvent) + Send + 'static,
) -> Result<(), String> {
    stop();
    let mut child = Command::new(helper)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("talk_unavailable: {error}"))?;
    let stdout = child.stdout.take().ok_or("talk_unavailable: no stdout")?;
    let id = {
        let mut next = NEXT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *next += 1;
        *next
    };
    *RUN.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Run { id, child });
    std::thread::spawn(move || {
        let mut ended = false;
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            let Some(event) = parse_line(&line) else {
                continue;
            };
            ended = event.ends_the_run();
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
            if ended {
                break;
            }
        }
        if let Some(run) = take_if(id) {
            if !ended {
                emit(TalkEvent::Error {
                    code: "failed".into(),
                });
            }
            end(Some(run));
        }
    });
    Ok(())
}

/// End the current run, if any, without a last event.
pub fn stop() {
    let run = RUN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    end(run);
}

/// Listen for one question in `locale`. Events arrive as `talk://event`.
/// `true` once the helper runs: the page reads a missing core as `null`.
#[tauri::command]
pub fn talk_listen(app: tauri::AppHandle, locale: String) -> Result<bool, String> {
    if !valid_locale(&locale) {
        return Err("talk_locale_invalid".to_string());
    }
    let helper = helper_path()?;
    start(&helper, &["listen", "--locale", &locale], move |event| {
        if let Err(error) = app.emit(EVENT, &event) {
            eprintln!("talk: emit failed: {error}");
        }
    })?;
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
    let asked = tauri::async_runtime::spawn_blocking(move || {
        Command::new(helper)
            .args(["status", "--locale", &locale])
            .stdin(Stdio::null())
            .output()
    })
    .await;
    let Ok(Ok(output)) = asked else { return false };
    String::from_utf8_lossy(&output.stdout).lines().filter_map(parse_line).any(|event| {
        matches!(event, TalkEvent::Status { status } if status == "installed" || status == "supported" || status == "downloading")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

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
    fn standin(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("talk-standin.sh");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        path
    }

    fn collect(rx: &mpsc::Receiver<TalkEvent>) -> Vec<TalkEvent> {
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
        let dir = std::env::temp_dir().join(format!("talk-pins-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");

        let helper = standin(
            &dir,
            r#"echo '{"event":"listening"}'; echo 'noise'; echo '{"event":"partial","text":"Hi"}'; echo '{"event":"final","text":"Hi there"}'"#,
        );
        let (tx, rx) = mpsc::channel();
        start(&helper, &[], move |event| tx.send(event).expect("send")).expect("start");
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
        start(&helper, &[], move |event| tx.send(event).expect("send")).expect("start");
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
        start(&helper, &[], move |event| tx.send(event).expect("send")).expect("start");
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
