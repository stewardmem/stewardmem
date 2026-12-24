use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use brain_server::agentloop::bridge_afm::{AfmBridge, BridgeBounds, BridgeEvent, BridgeTurn};
use tokio::sync::mpsc::Receiver;

const PATIENCE: Duration = Duration::from_secs(15);
const READ_ID: &str = r#"read -r line
id=$(printf '%s' "$line" | sed 's/.*"id":"\([^"]*\)".*/\1/')"#;

fn helper(dir: &tempfile::TempDir, body: &str) -> PathBuf {
    let path = dir.path().join("helper");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("the helper is written");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("+x");
    path
}

fn turn(prompt: String) -> BridgeTurn {
    BridgeTurn {
        session: "bounds".into(),
        prompt,
        instructions: None,
        max_response_tokens: None,
        history: None,
        model: None,
        schema: None,
    }
}

async fn asked(bridge: &Arc<AfmBridge>, prompt: &str) -> Receiver<BridgeEvent> {
    let (_id, events) = bridge
        .turn(turn(prompt.into()))
        .await
        .expect("the turn begins");
    events
}

async fn next(events: &mut Receiver<BridgeEvent>) -> BridgeEvent {
    tokio::time::timeout(PATIENCE, events.recv())
        .await
        .expect("the turn ends in time")
        .expect("the turn ends by name")
}

fn named(event: &BridgeEvent, name: &str) -> bool {
    matches!(event, BridgeEvent::Failed { code, .. } if code == name)
}

#[tokio::test]
async fn an_endless_frame_ends_the_turn() {
    let dir = tempfile::tempdir().expect("dir");
    let body = "read -r first; read -r second\n\
                head -c 8388608 /dev/zero | tr '\\0' x\n\
                exec sleep 20";
    let bridge = AfmBridge::spawn(&helper(&dir, body)).expect("spawn");
    let mut first = asked(&bridge, "one").await;
    let mut second = asked(&bridge, "two").await;
    for events in [&mut first, &mut second] {
        let ended = next(events).await;
        assert!(named(&ended, "bridge_frame_too_large"), "{ended:?}");
    }
    assert!(!bridge.alive(), "a helper over its cap is not asked again");
    let refused = bridge.turn(turn("three".into())).await;
    let refused = refused.expect_err("no turn begins on it").to_string();
    assert!(refused.contains("bridge_frame_too_large"), "{refused}");
}

#[tokio::test(flavor = "current_thread")]
async fn a_full_pipe_does_not_hold_a_worker() {
    let dir = tempfile::tempdir().expect("dir");
    let bounds = BridgeBounds {
        write_deadline: Duration::from_millis(400),
        ..BridgeBounds::default()
    };
    let bridge = AfmBridge::spawn_within(&helper(&dir, "exec sleep 3"), bounds).expect("spawn");
    let began = Instant::now();
    let other_work = async {
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        began.elapsed()
    };
    let (stalled, worked) = tokio::join!(bridge.turn(turn("x".repeat(512 * 1024))), other_work);
    let waited = began.elapsed();
    let stalled = stalled.expect_err("nobody reads the pipe").to_string();
    assert!(
        worked < Duration::from_secs(1),
        "the one worker was held for {worked:?}"
    );
    assert!(stalled.contains("bridge_write_stalled"), "{stalled}");
    assert!(
        waited < Duration::from_secs(2),
        "the turn waited {waited:?}"
    );
    assert!(!bridge.alive(), "a stalled helper is not asked again");
    let refused = bridge.turn(turn("next".into())).await;
    let refused = refused.expect_err("no turn begins on it").to_string();
    assert!(refused.contains("bridge_write_stalled"), "{refused}");
}

#[tokio::test]
async fn a_frame_over_the_cap_is_refused() {
    let dir = tempfile::tempdir().expect("dir");
    let cap = 4096;
    let shell = format!(r#"{{"id":"{}","event":"final","text":""}}"#, "0".repeat(36)).len();
    let answer = |pad: usize| {
        format!(
            r#"{READ_ID}
pad=$(head -c {pad} /dev/zero | tr '\0' x)
printf '{{"id":"%s","event":"final","text":"%s"}}\n' "$id" "$pad""#
        )
    };
    let body = [
        answer(cap - shell),
        answer(cap - shell + 1),
        "exec sleep 20".into(),
    ]
    .join("\n");
    let bounds = BridgeBounds {
        frame_bytes: cap,
        ..BridgeBounds::default()
    };
    let bridge = AfmBridge::spawn_within(&helper(&dir, &body), bounds).expect("spawn");

    let unsent = bridge.turn(turn("x".repeat(cap))).await;
    let unsent = unsent.expect_err("not sent").to_string();
    assert!(unsent.contains("bridge_frame_too_large"), "{unsent}");

    let fits = next(&mut asked(&bridge, "fits").await).await;
    assert!(
        matches!(&fits, BridgeEvent::Final { text, .. } if text.len() == cap - shell),
        "{fits:?}"
    );
    let over = next(&mut asked(&bridge, "over").await).await;
    assert!(named(&over, "bridge_frame_too_large"), "{over:?}");
}

const ANSWERS: &str = r#"of() { printf '%s' "$line" | sed "s/.*\"$1\":\"\([^\"]*\)\".*/\1/"; }
while read -r line; do
  printf '%s\n' "$line" >>"$0.heard"
  id=$(of id)
  case "$line" in
  *'"op":"capabilities"'*) printf '{"id":"%s","ok":true}\n' "$id" ;;
  *'"prompt":"slow"'*) (sleep 1; printf '{"id":"%s","event":"final","text":"loaded"}\n' "$id") & ;;
  esac
done"#;

fn short(patience: Duration) -> BridgeBounds {
    BridgeBounds {
        silence: Duration::from_millis(100),
        answer: Duration::from_secs(2),
        patience,
        ..BridgeBounds::default()
    }
}

async fn cancelled(helper: &std::path::Path, id: &str) {
    let began = Instant::now();
    loop {
        let heard = std::fs::read_to_string(helper.with_extension("heard")).unwrap_or_default();
        if heard
            .lines()
            .any(|line| line.contains(r#""op":"cancel""#) && line.contains(id))
        {
            return;
        }
        assert!(began.elapsed() < PATIENCE, "no cancel; it heard:\n{heard}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_turn_nobody_reads_is_cancelled_while_the_helper_is_silent() {
    let dir = tempfile::tempdir().expect("dir");
    let path = helper(&dir, ANSWERS);
    let bridge = AfmBridge::spawn(&path).expect("spawn");
    let (id, events) = bridge.turn(turn("silent".into())).await.expect("begins");
    drop(events);
    cancelled(&path, &id).await;
    assert!(bridge.alive(), "the helper itself goes on");
}

#[tokio::test]
async fn a_helper_that_stops_answering_ends_every_turn_by_name() {
    let dir = tempfile::tempdir().expect("dir");
    let bounds = BridgeBounds {
        answer: Duration::from_millis(300),
        ..short(PATIENCE)
    };
    let path = helper(&dir, "while read -r line; do :; done");
    let bridge = AfmBridge::spawn_within(&path, bounds).expect("spawn");
    let mut first = asked(&bridge, "one").await;
    let mut second = asked(&bridge, "two").await;
    for events in [&mut first, &mut second] {
        let ended = next(events).await;
        assert!(named(&ended, "bridge_silent"), "{ended:?}");
    }
    assert!(!bridge.alive(), "a silent helper is not asked again");

    let bridge = AfmBridge::spawn_within(&path, bounds).expect("spawn");
    let warmed = bridge.prewarm("s", None, None, None).await;
    let warmed = warmed.expect_err("nothing was warmed").to_string();
    assert!(warmed.contains("bridge_silent"), "{warmed}");

    let bridge = AfmBridge::spawn_within(&path, bounds).expect("spawn");
    let told = tokio::time::timeout(PATIENCE, bridge.capabilities()).await;
    let told = told.expect("in time").expect_err("no answer").to_string();
    assert!(told.contains("bridge_silent"), "{told}");
}

#[tokio::test]
async fn a_slow_load_is_waited_for_while_the_helper_answers() {
    let dir = tempfile::tempdir().expect("dir");
    let bridge = AfmBridge::spawn_within(&helper(&dir, ANSWERS), short(PATIENCE)).expect("spawn");
    let answer = next(&mut asked(&bridge, "slow").await).await;
    assert!(
        matches!(&answer, BridgeEvent::Final { text, .. } if text == "loaded"),
        "{answer:?}"
    );
}

#[tokio::test]
async fn a_turn_the_helper_forgot_ends_alone() {
    let dir = tempfile::tempdir().expect("dir");
    let path = helper(&dir, ANSWERS);
    let bounds = short(Duration::from_millis(500));
    let bridge = AfmBridge::spawn_within(&path, bounds).expect("spawn");
    let (id, mut events) = bridge.turn(turn("silent".into())).await.expect("begins");
    let ended = next(&mut events).await;
    assert!(named(&ended, "bridge_silent"), "{ended:?}");
    cancelled(&path, &id).await;
    assert!(bridge.alive(), "a helper that answers is kept");
}
