use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::tests::{collect, standin, turn};
use super::{
    MAX_RUN_BYTES, MAX_STATUS_BYTES, RUN, TALK_IDLE, TALK_IDLE_MS, TalkEvent, available, start,
};
use crate::lines::MAX_LINE_BYTES;

const FINAL: &str = r#"echo '{"event":"final","text":"late"}'"#;
const INSTALLED: &str = r#"echo '{"event":"status","status":"installed"}'"#;
const BRIEF: Duration = Duration::from_secs(3);

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("talk-bounds-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn heard(script: &str, idle: Duration) -> Vec<TalkEvent> {
    let (tx, rx) = mpsc::channel();
    start(Path::new("/bin/sh"), &["-c", script], idle, move |event| {
        tx.send(event).ok();
    })
    .expect("start");
    collect(&rx)
}

fn failed() -> TalkEvent {
    TalkEvent::Error {
        code: "failed".to_string(),
    }
}

fn dies(dir: &Path) -> bool {
    let pid = std::fs::read_to_string(dir.join("pid")).expect("the helper wrote its pid");
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        let alive = Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .stderr(Stdio::null())
            .status()
            .expect("kill -0")
            .success();
        if !alive {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn letters(count: u64) -> String {
    format!("head -c {count} /dev/zero | tr '\\0' a")
}

fn cap(bytes: usize) -> u64 {
    u64::try_from(bytes).expect("a cap fits")
}

#[test]
fn talk_bounds_end_an_endless_line() {
    let _turn = turn();
    let dir = scratch("endless");
    let over = letters(cap(MAX_LINE_BYTES) + 1);

    let script = format!("{over}; echo; {FINAL}");
    assert_eq!(
        heard(&script, TALK_IDLE),
        vec![failed()],
        "a line over the cap ends the run, and nothing after it is read"
    );

    let script = format!(
        "echo $$ > '{}/pid'; {}; exec sleep 20",
        dir.display(),
        letters(3 * MAX_RUN_BYTES)
    );
    assert_eq!(
        heard(&script, TALK_IDLE),
        vec![failed()],
        "a line that never ends stops at the run cap"
    );
    assert!(dies(&dir), "the helper is killed");

    let words = "a".repeat(3_000);
    let script = format!(
        "yes '{{\"event\":\"partial\",\"text\":\"{words}\"}}' | head -c {}; exec sleep 20",
        3 * MAX_RUN_BYTES
    );
    let events = heard(&script, TALK_IDLE);
    assert_eq!(events.last(), Some(&failed()), "a run has a cap of its own");
    let read = (events.len() - 1) * words.len();
    assert!(cap(read) <= MAX_RUN_BYTES, "{read} bytes of text");
    assert!(cap(read) > MAX_RUN_BYTES / 2, "{read} bytes of text");

    assert_eq!(
        heard(r#"printf '{"event":"final","text":"whole"}'"#, TALK_IDLE),
        vec![TalkEvent::Final {
            text: "whole".to_string()
        }],
        "a last line the helper did not end is still read"
    );

    assert_eq!(MAX_RUN_BYTES, 8 * 1024 * 1024);
    assert!(RUN.lock().expect("lock").is_none());
    std::fs::remove_dir_all(&dir).expect("clean up");
}

#[test]
fn talk_bounds_clear_the_run_before_its_last_event() {
    let _turn = turn();
    for (script, idle) in [
        (FINAL, TALK_IDLE),
        ("exit 0", TALK_IDLE),
        ("exec sleep 20", BRIEF / 3),
    ] {
        let (tx, rx) = mpsc::channel();
        start(Path::new("/bin/sh"), &["-c", script], idle, move |event| {
            tx.send((event, RUN.lock().expect("lock").is_none())).ok();
        })
        .expect("start");
        let (_, cleared) = rx.recv_timeout(Duration::from_secs(10)).expect(script);
        assert!(cleared, "{script}");
    }
}

#[test]
fn talk_bounds_kill_a_silent_helper() {
    let _turn = turn();
    let dir = scratch("silent");
    let pid = format!("echo $$ > '{}/pid'", dir.display());

    let script = format!(r#"{pid}; echo '{{"event":"listening"}}'; exec sleep 20"#);
    assert_eq!(heard(&script, BRIEF), vec![TalkEvent::Listening, failed()]);
    assert!(dies(&dir), "the helper is killed");
    assert!(RUN.lock().expect("lock").is_none());

    let step = r#"sleep 1; echo '{"event":"listening"}'"#;
    let script = format!("{}; {FINAL}", [step; 4].join("; "));
    let events = heard(&script, BRIEF);
    assert_eq!(
        (events.len(), events.last()),
        (
            5,
            Some(&TalkEvent::Final {
                text: "late".to_string()
            })
        ),
        "a helper that keeps answering is not cut"
    );

    assert_eq!(TALK_IDLE_MS, 120_000);
    std::fs::remove_dir_all(&dir).expect("clean up");
}

#[test]
fn talk_bounds_return_from_a_status_that_never_answers() {
    let dir = scratch("status");

    let helper = standin(
        &dir,
        &format!("echo $$ > '{}/pid'; exec sleep 20", dir.display()),
    );
    let asked = Instant::now();
    assert!(!available(&helper, "en", BRIEF));
    assert!(
        asked.elapsed() < Duration::from_secs(10),
        "{:?}",
        asked.elapsed()
    );
    assert!(dies(&dir), "the helper is killed");

    let noise = letters(MAX_STATUS_BYTES);
    let helper = standin(&dir, &format!("{noise}; echo; {INSTALLED}"));
    assert!(
        !available(&helper, "en", TALK_IDLE),
        "an answer past the cap is not read"
    );
    assert_eq!(MAX_STATUS_BYTES, 64 * 1024);

    let helper = standin(&dir, INSTALLED);
    assert!(available(&helper, "en", TALK_IDLE));
    let helper = standin(&dir, r#"echo '{"event":"status","status":"unsupported"}'"#);
    assert!(!available(&helper, "en", TALK_IDLE));
    std::fs::remove_dir_all(&dir).expect("clean up");
}

#[test]
fn talk_bounds_give_the_helper_no_environment() {
    let _turn = turn();
    assert!(
        std::env::var_os("HOME").is_some(),
        "the test process has a HOME"
    );
    let dir = scratch("env");

    let script =
        r#"echo "{\"event\":\"final\",\"text\":\"$(/usr/bin/env | cut -d= -f1 | tr '\n' ' ')\"}""#;
    let events = heard(script, TALK_IDLE);
    let [TalkEvent::Final { text }] = events.as_slice() else {
        panic!("one final: {events:?}")
    };
    let given: Vec<&str> = text.split_whitespace().collect();
    assert!(given.contains(&"PWD"), "the shell names its own: {given:?}");
    let own = ["PWD", "OLDPWD", "SHLVL", "_"];
    let inherited: Vec<String> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|name| !own.contains(&name.as_str()) && given.contains(&name.as_str()))
        .collect();
    assert_eq!(inherited, Vec::<String>::new());

    let helper = standin(&dir, &format!("[ -z \"${{HOME+x}}\" ] && {INSTALLED}"));
    assert!(
        available(&helper, "en", TALK_IDLE),
        "the status run gets none either"
    );
    std::fs::remove_dir_all(&dir).expect("clean up");
}
