use std::time::{Duration, Instant};

use brain_shell_native::Capabilities;

use crate::activity::{Action, Activity, Allowed, Content, Jobs, OFF, Reason, activity_policy};
use crate::capabilities::platform_capabilities;
use crate::deep_link::{self, DeepLink};
use crate::jobs::Job;

const FIRST: &str = "3f2c8a91-5b7e-4d0a-9c16-2e8f4b7a0d53";
const SECOND: &str = "7a1e0c44-0b2d-4c8e-8f35-9d6a5e3b1c20";

fn job(id: &str, state: &str) -> Job {
    Job {
        id: id.to_string(),
        kind: "import".to_string(),
        state: state.to_string(),
        phase: "knowledge".to_string(),
        done: 12,
        total: 40,
        message: "Plant the beans in May.".to_string(),
        source: "shell".to_string(),
        error: String::new(),
        created_at: 100,
        updated_at: 100,
        finished_at: None,
    }
}

fn allowed(version: &str, switched_on: bool) -> Allowed {
    let kit = Capabilities {
        live_activities: switched_on,
        needs_macos_27_3: false,
    };
    Allowed::by(&platform_capabilities(version, "direct", Ok(kit), None))
}

fn seen(list: &[Job], now: Instant) -> Jobs<'_> {
    Jobs {
        list,
        allowed: allowed("27.3", true),
        now,
    }
}

#[test]
fn a_running_job_with_no_activity_starts_one() {
    for state in ["queued", "running"] {
        let jobs = [job(FIRST, state)];
        assert_eq!(
            activity_policy(&seen(&jobs, Instant::now()), None, true),
            Action::Start(&jobs[0]),
            "{state}"
        );
    }
    for state in [
        "waiting_approval",
        "completed",
        "failed",
        "cancelled",
        "paused",
    ] {
        let jobs = [job(FIRST, state)];
        assert_eq!(
            activity_policy(&seen(&jobs, Instant::now()), None, true),
            Action::Nothing,
            "{state}"
        );
    }
}

#[test]
fn one_at_a_time_and_the_newest_job_goes_first() {
    let now = Instant::now();
    let older = job(FIRST, "running");
    let mut newer = job(SECOND, "running");
    newer.created_at = 200;
    let both = [older.clone(), newer.clone()];
    assert_eq!(
        activity_policy(&seen(&both, now), None, true),
        Action::Start(&newer)
    );
    let shown = Activity::of(&older, now);
    assert_eq!(
        activity_policy(&seen(&both, now), Some(&shown), true),
        Action::Nothing
    );
    newer.state = "completed".to_string();
    let left = [newer, older.clone()];
    assert_eq!(
        activity_policy(&seen(&left, now), None, true),
        Action::Start(&older)
    );
}

#[test]
fn only_what_the_person_began_is_shown() {
    for (kind, id, starts) in [
        ("import", FIRST, true),
        ("reindex", FIRST, true),
        ("coding", FIRST, true),
        ("index", FIRST, false),
        ("mirror", FIRST, false),
        ("Plant the beans", FIRST, false),
        ("import", "42", false),
        ("import", "../settings/general", false),
        ("import", "", false),
    ] {
        let mut one = job(id, "running");
        one.kind = kind.to_string();
        let jobs = [one];
        let told = activity_policy(&seen(&jobs, Instant::now()), None, true);
        assert_eq!(told != Action::Nothing, starts, "{kind} {id:?}");
    }
    let link = format!("{}://job/{FIRST}", deep_link::SCHEME);
    assert_eq!(
        deep_link::parse(&link),
        Ok(DeepLink::Job {
            id: FIRST.to_string()
        })
    );
}

#[test]
fn nothing_starts_below_27_3_or_while_live_activities_are_off() {
    let jobs = [job(FIRST, "running")];
    for (version, switched_on, starts) in [
        ("27.3", true, true),
        ("28.0", true, true),
        ("27.2.1", true, false),
        ("26.0", true, false),
        ("twenty", true, false),
        ("27.3", false, false),
    ] {
        let snapshot = Jobs {
            allowed: allowed(version, switched_on),
            ..seen(&jobs, Instant::now())
        };
        let told = activity_policy(&snapshot, None, true);
        assert_eq!(told != Action::Nothing, starts, "{version} {switched_on}");
    }
}

#[test]
fn a_person_who_switched_them_off_sees_no_error_and_is_not_asked_again() {
    let jobs = [job(FIRST, "running")];
    let mut snapshot = seen(&jobs, Instant::now());
    let other = "live_activities_unavailable";
    assert_eq!(snapshot.allowed.after_refusal(other), Some(other));
    assert_eq!(
        activity_policy(&snapshot, None, true),
        Action::Start(&jobs[0])
    );
    assert_eq!(OFF, "live_activities_off");
    assert_eq!(snapshot.allowed.after_refusal(OFF), None);
    assert_eq!(activity_policy(&snapshot, None, true), Action::Nothing);
}

#[test]
fn a_closed_window_starts_nothing_and_still_follows_what_is_shown() {
    let now = Instant::now();
    let mut jobs = [job(FIRST, "running")];
    assert_eq!(
        activity_policy(&seen(&jobs, now), None, false),
        Action::Nothing
    );
    let shown = Activity::of(&jobs[0], now);
    let later = now + Duration::from_secs(2);
    jobs[0].done = 20;
    assert_eq!(
        activity_policy(&seen(&jobs, later), Some(&shown), false),
        Action::Update(&jobs[0])
    );
    jobs[0].state = "completed".to_string();
    assert_eq!(
        activity_policy(&seen(&jobs, later), Some(&shown), false),
        Action::End(Reason::Completed)
    );
}

#[test]
fn a_burst_is_at_most_one_update_a_second() {
    let start = Instant::now();
    let mut jobs = [job(FIRST, "running")];
    let mut shown = Activity::of(&jobs[0], start);
    let mut sent = Vec::new();
    for at in (100..=3_500).step_by(100) {
        let now = start + Duration::from_millis(at);
        jobs[0].done += 1;
        match activity_policy(&seen(&jobs, now), Some(&shown), true) {
            Action::Update(job) => {
                sent.push(at);
                shown = Activity::of(job, now);
            }
            told => assert_eq!(told, Action::Nothing, "{at}"),
        }
    }
    assert_eq!(sent, [1_000, 2_000, 3_000]);
}

#[test]
fn a_job_that_did_not_move_sends_nothing() {
    let now = Instant::now();
    let mut jobs = [job(FIRST, "running")];
    let shown = Activity::of(&jobs[0], now);
    jobs[0].message = "another line".to_string();
    jobs[0].updated_at += 60;
    let later = now + Duration::from_secs(60);
    assert_eq!(
        activity_policy(&seen(&jobs, later), Some(&shown), true),
        Action::Nothing
    );
}

#[test]
fn a_job_that_waits_for_the_person_alerts_once_and_at_once() {
    let now = Instant::now();
    let mut jobs = [job(FIRST, "running")];
    let shown = Activity::of(&jobs[0], now);
    jobs[0].state = "waiting_approval".to_string();
    let soon = now + Duration::from_millis(10);
    assert_eq!(
        activity_policy(&seen(&jobs, soon), Some(&shown), true),
        Action::Alert(&jobs[0])
    );
    let waiting = Activity::of(&jobs[0], soon);
    let later = soon + Duration::from_secs(5);
    assert_eq!(
        activity_policy(&seen(&jobs, later), Some(&waiting), true),
        Action::Nothing
    );
    jobs[0].phase = "review".to_string();
    assert_eq!(
        activity_policy(&seen(&jobs, later), Some(&waiting), true),
        Action::Update(&jobs[0])
    );
}

#[test]
fn an_activity_never_outlives_its_job() {
    let now = Instant::now();
    let shown = Activity::of(&job(FIRST, "running"), now);
    for (state, reason) in [
        ("completed", Reason::Completed),
        ("failed", Reason::Failed),
        ("cancelled", Reason::Cancelled),
        ("paused", Reason::JobGone),
    ] {
        let jobs = [job(SECOND, "running"), job(FIRST, state)];
        assert_eq!(
            activity_policy(&seen(&jobs, now), Some(&shown), true),
            Action::End(reason),
            "{state}"
        );
    }
    let others = [job(SECOND, "running")];
    for list in [&others[..], &[]] {
        assert_eq!(
            activity_policy(&seen(list, now), Some(&shown), true),
            Action::End(Reason::JobGone)
        );
    }
}

#[test]
fn the_content_is_a_phase_word_two_counts_and_a_flag() {
    let mut one = job(FIRST, "running");
    one.error = "Plant the beans in May.".to_string();
    let told = serde_json::to_value(Content::of(&one)).expect("json");
    assert_eq!(
        told,
        serde_json::json!({"phase": "knowledge", "done": 12, "total": 40, "waiting": false})
    );
    for (phase, kept) in [
        ("a".repeat(64), true),
        ("a".repeat(65), false),
        ("Plant the beans".to_string(), false),
        ("beans.may".to_string(), false),
    ] {
        one.phase.clone_from(&phase);
        let content = Content::of(&one);
        assert_eq!(content.phase, if kept { phase } else { String::new() });
    }
    one.phase = "a".repeat(64);
    (one.done, one.total) = (u64::MAX, u64::MAX);
    one.state = "waiting_approval".to_string();
    let largest = serde_json::to_vec(&Content::of(&one)).expect("json");
    assert!(largest.len() < 4 * 1024, "{}", largest.len());
}
