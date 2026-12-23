use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use brain_shell_native::{Capabilities, NativeError};

use crate::activity::{
    ASK_TIMEOUT, Action, Activity, Allowed, Content, Jobs, LOOK_EVERY, Live, LiveSurface, Nudge,
    OFF, RENEW_AFTER, Reason, STALE_AFTER, activity_policy, ask_kernel, quit,
};
use crate::capabilities::platform_capabilities;
use crate::deep_link::{self, DeepLink};
use crate::jobs::{Gate, Job, Streams, Ticket};
use crate::jobs_pins::kernel;
use crate::proof_pins::external;
use crate::sidecar::Kernel;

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
        heard: now,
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

static STAYING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Default)]
struct Board {
    held: Rc<RefCell<Vec<String>>>,
    lingering: Rc<RefCell<Vec<String>>>,
    acts: Rc<RefCell<Vec<String>>>,
    refusal: Rc<RefCell<Option<&'static str>>>,
}

impl Board {
    fn holding(ids: &[&str]) -> Self {
        let board = Self::default();
        board
            .held
            .borrow_mut()
            .extend(ids.iter().map(|id| id.to_string()));
        board
    }

    fn live(&self) -> Live<Board> {
        Live::new(self.clone(), allowed("27.3", true), &STAYING)
    }

    fn act(&self, name: &str, id: &str) {
        let which = if id == FIRST { "first" } else { "second" };
        self.acts.borrow_mut().push(format!("{name} {which}"));
    }

    fn acts(&self) -> Vec<String> {
        self.acts.borrow_mut().drain(..).collect()
    }
}

impl LiveSurface for Board {
    fn list(&self) -> Result<Vec<String>, NativeError> {
        Ok(self.held.borrow().clone())
    }

    fn start(&self, job: &Job) -> Result<(), NativeError> {
        self.act("start", &job.id);
        if let Some(code) = *self.refusal.borrow() {
            return Err(code.into());
        }
        self.held.borrow_mut().push(job.id.clone());
        Ok(())
    }

    fn update(&self, job: &Job, alert: bool) -> Result<(), NativeError> {
        let how = if alert { "alert" } else { "update" };
        self.act(&format!("{how} {}/{}", job.done, job.total), &job.id);
        Ok(())
    }

    fn end(&self, id: &str, last: &Content, linger: Duration) -> Result<(), NativeError> {
        let seconds = linger.as_secs();
        if seconds == 0 {
            self.act("end", id);
        } else {
            self.act(&format!("{} for {seconds}", last.phase), id);
            self.lingering.borrow_mut().push(id.to_string());
        }
        self.held.borrow_mut().retain(|held| held != id);
        Ok(())
    }

    fn end_all(&self) -> Result<(), NativeError> {
        let held = self.held.borrow_mut().drain(..).count();
        if held + self.lingering.borrow_mut().drain(..).count() > 0 {
            self.acts.borrow_mut().push("end all".to_string());
        }
        Ok(())
    }
}

fn opened(known: &[Job]) -> Nudge {
    let known = known.to_vec();
    Nudge::Open(Box::new(move |id| {
        Ok(known.iter().find(|job| job.id == id).cloned())
    }))
}

fn silent() -> Nudge {
    Nudge::Open(Box::new(|_| Err("job_stream_unreachable")))
}

fn after(live: &mut Live<Board>, now: Instant, nudges: impl IntoIterator<Item = Nudge>) {
    for nudge in nudges {
        live.hear(nudge, now);
        live.step(now, || true);
    }
}

#[test]
fn a_launch_takes_up_the_running_job_and_ends_every_other() {
    let running = job(FIRST, "running");
    for (known, acts) in [
        (
            vec![job(SECOND, "completed"), running.clone()],
            vec!["update 12/40 first", "end second"],
        ),
        (
            vec![running.clone()],
            vec!["update 12/40 first", "end second"],
        ),
        (
            vec![running, job(SECOND, "running")],
            vec!["update 12/40 first", "end second"],
        ),
        (vec![], vec!["end first", "end second"]),
    ] {
        let board = Board::holding(&[FIRST, SECOND]);
        let mut live = board.live();
        after(&mut live, Instant::now(), [opened(&known)]);
        assert_eq!(board.acts(), acts, "{known:?}");
    }
}

#[test]
fn nothing_starts_until_the_kernel_has_said_what_is_left_over() {
    let board = Board::holding(&[SECOND]);
    let mut live = board.live();
    let now = Instant::now();
    after(
        &mut live,
        now,
        [silent(), Nudge::Job(job(FIRST, "running"))],
    );
    assert_eq!(board.acts(), [""; 0]);
    after(
        &mut live,
        now,
        [opened(&[]), Nudge::Job(job(FIRST, "running"))],
    );
    assert_eq!(board.acts(), ["end second", "start first"]);
}

#[test]
fn quitting_and_opening_again_shows_a_job_that_kept_running_once() {
    static GOING: AtomicBool = AtomicBool::new(false);
    let running = job(FIRST, "running");
    let mut moved = running.clone();
    moved.done = 20;
    let now = Instant::now();
    let begins = || {
        let open = opened(std::slice::from_ref(&running));
        let twice = [running.clone(), running.clone()].map(Nudge::Job);
        std::iter::once(open).chain(twice)
    };
    for (kept, again) in [(false, "start first"), (true, "update 12/40 first")] {
        GOING.store(false, Ordering::SeqCst);
        let board = Board::default();
        let mut before = Live::new(board.clone(), allowed("27.3", true), &GOING);
        after(&mut before, now, begins());
        quit(&board, &GOING);
        let later = now + Duration::from_secs(5);
        after(&mut before, later, [Nudge::Job(moved.clone())]);
        assert_eq!(board.acts(), ["start first", "end all"]);
        if kept {
            board.held.borrow_mut().push(FIRST.to_string());
        }
        after(&mut board.live(), now, begins());
        assert_eq!(board.acts(), [again]);
    }
}

#[test]
fn a_reconnect_starts_nothing_twice() {
    let board = Board::default();
    let mut live = board.live();
    let running = job(FIRST, "running");
    let now = Instant::now();
    after(&mut live, now, [opened(&[]), Nudge::Job(running.clone())]);
    assert_eq!(board.acts(), ["start first"]);
    for open in [opened(std::slice::from_ref(&running)), silent()] {
        after(&mut live, now, [open, Nudge::Job(running.clone())]);
        assert_eq!(board.acts(), [""; 0]);
    }
    let mut moved = running;
    moved.done = 20;
    after(&mut live, now + Duration::from_secs(2), [Nudge::Job(moved)]);
    assert_eq!(board.acts(), ["update 20/40 first"]);
}

#[test]
fn a_job_that_ended_while_the_stream_was_closed_ends_its_activity() {
    let running = job(FIRST, "running");
    let mut done = job(FIRST, "completed");
    done.finished_at = Some(200);
    for (known, end) in [
        (vec![], "end first"),
        (vec![done], "completed for 900 first"),
    ] {
        let board = Board::default();
        let mut live = board.live();
        let now = Instant::now();
        after(&mut live, now, [opened(&[]), Nudge::Job(running.clone())]);
        after(&mut live, now, [opened(&known)]);
        assert_eq!(board.acts(), ["start first", end]);
        if !known.is_empty() {
            after(&mut live, now, [Nudge::Job(running.clone())]);
            assert_eq!(board.acts(), [""; 0], "an older event never brings it back");
        }
    }
}

#[test]
fn the_place_passes_on_at_once_and_only_to_a_job_that_still_runs() {
    let first = job(FIRST, "running");
    let second = job(SECOND, "running");
    let now = Instant::now();
    for (reconnects, acts) in [
        (
            false,
            vec!["completed for 900 first", "end all", "start second"],
        ),
        (true, vec!["completed for 900 first"]),
    ] {
        let board = Board::default();
        let mut live = board.live();
        after(
            &mut live,
            now,
            [
                opened(&[]),
                Nudge::Job(first.clone()),
                Nudge::Job(second.clone()),
            ],
        );
        if reconnects {
            after(&mut live, now, [opened(std::slice::from_ref(&first))]);
        }
        assert_eq!(board.acts(), ["start first"]);
        after(&mut live, now, [Nudge::Job(job(FIRST, "completed"))]);
        assert_eq!(board.acts(), acts);
    }
}

#[test]
fn a_refused_start_is_tried_once_for_a_job() {
    let now = Instant::now();
    for (code, next) in [
        (
            "live_activities_unavailable",
            vec!["completed for 900 first", "end all", "start second"],
        ),
        (OFF, vec![]),
    ] {
        let board = Board::default();
        *board.refusal.borrow_mut() = Some(code);
        let mut live = board.live();
        let running = job(FIRST, "running");
        after(
            &mut live,
            now,
            [
                opened(&[]),
                Nudge::Job(running.clone()),
                Nudge::Job(running),
            ],
        );
        assert_eq!(board.acts(), ["start first"], "{code}");
        after(
            &mut live,
            now,
            [
                Nudge::Job(job(FIRST, "completed")),
                Nudge::Job(job(SECOND, "running")),
            ],
        );
        assert_eq!(board.acts(), next, "{code}");
    }
}

#[test]
fn an_update_held_back_goes_out_when_its_second_has_passed() {
    let board = Board::default();
    let mut live = board.live();
    let mut running = job(FIRST, "running");
    let start = Instant::now();
    assert_eq!(live.wait(), None);
    after(&mut live, start, [opened(&[]), Nudge::Job(running.clone())]);
    assert_eq!(live.wait(), Some(LOOK_EVERY));
    running.done = 20;
    after(
        &mut live,
        start + Duration::from_millis(100),
        [Nudge::Job(running)],
    );
    assert_eq!(board.acts(), ["start first"]);
    let wait = live.wait().expect("the last count is still owed");
    assert!(wait <= Duration::from_secs(1), "{wait:?}");
    live.step(start + wait, || true);
    assert_eq!(board.acts(), ["update 20/40 first"]);
    assert_eq!(live.wait(), Some(LOOK_EVERY));
}

#[test]
fn quitting_ends_every_activity_before_the_kernel_stops_and_nothing_starts_after() {
    static GOING: AtomicBool = AtomicBool::new(false);
    let board = Board::holding(&[FIRST]);
    let mut live = Live::new(board.clone(), allowed("27.3", true), &GOING);
    quit(&board, &GOING);
    assert!(GOING.load(Ordering::SeqCst));
    after(
        &mut live,
        Instant::now(),
        [opened(&[]), Nudge::Job(job(SECOND, "running"))],
    );
    assert_eq!(board.acts(), ["end all"]);
    let exit = include_str!("lib.rs")
        .split("tauri::RunEvent::Exit => {")
        .nth(1)
        .expect("the exit arm");
    let ended = exit.find("activity::leave();").expect("the activities end");
    assert!(
        ended
            < exit
                .find("sidecar::shutdown_app(")
                .expect("the kernel stops")
    );
}

#[test]
fn the_kernel_is_asked_for_one_job_and_only_when_it_is_ours() {
    static OWN: Streams = Streams::new();
    let gate = |ours: bool| Gate::new(Ticket::now(&OWN), move |_| ours);
    let body = serde_json::to_vec(&job(FIRST, "running")).expect("json");
    let ask = |head: &'static str, body: &[u8], ours: bool, id: &str| {
        let (port, seen) = kernel(head, body.to_vec());
        let bearer = external("shell-bearer");
        let told = ask_kernel(&Kernel { port, bearer }, &gate(ours), id);
        let heard = seen.lock().expect("log").clone();
        (told, heard)
    };
    let (told, heard) = ask(
        "HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n",
        &body,
        true,
        FIRST,
    );
    assert_eq!(told, Ok(Some(job(FIRST, "running"))));
    assert_eq!(heard.len(), 1);
    assert!(
        heard[0].starts_with(&format!("GET /jobs/{FIRST} HTTP/1.1\r\n")),
        "{}",
        heard[0]
    );
    assert_eq!(
        ask("HTTP/1.1 404 Not Found\r\n\r\n", b"{}", true, FIRST).0,
        Ok(None)
    );
    for head in [
        "HTTP/1.1 401 Unauthorized\r\n\r\n",
        "HTTP/1.1 500 Internal Server Error\r\n\r\n",
        "HTTP/1.1 200 OK\r\n\r\n",
    ] {
        assert!(ask(head, b"{}", true, FIRST).0.is_err(), "{head}");
    }
    let (told, heard) = ask("HTTP/1.1 200 OK\r\n\r\n", &body, false, FIRST);
    assert!(told.is_err() && heard.is_empty(), "{told:?} {heard:?}");
    let (told, heard) = ask("HTTP/1.1 200 OK\r\n\r\n", &body, true, "../health");
    assert!(told.is_err() && heard.is_empty(), "{told:?} {heard:?}");
}

#[test]
fn the_job_stream_drives_it_on_each_job_and_each_reconnect() {
    let ensure = include_str!("jobs.rs")
        .split("pub fn ensure(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("ensure");
    assert!(ensure.contains("activity::moved(&app, job"), "{ensure}");
    assert!(ensure.contains("activity::opened(&app, "), "{ensure}");
}

type Told = Arc<Mutex<Result<Option<Job>, &'static str>>>;

fn telling(told: &Told) -> Nudge {
    let told = told.clone();
    Nudge::Open(Box::new(move |_| told.lock().expect("told").clone()))
}

fn watched(
    live: &mut Live<Board>,
    board: &Board,
    start: Instant,
    until: u64,
) -> Vec<(u64, String)> {
    let mut now = start;
    let mut seen = Vec::new();
    while let Some(wait) = live.wait() {
        now += wait;
        let at = now.duration_since(start).as_secs();
        if at > until {
            break;
        }
        live.step(now, || true);
        seen.extend(board.acts().into_iter().map(|act| (at, act)));
    }
    seen
}

#[test]
fn a_finished_job_lingers_a_quarter_of_an_hour_and_a_failed_one_half() {
    let minutes = |minutes: u64| Duration::from_secs(minutes * 60);
    assert_eq!(Reason::Completed.linger(), minutes(15));
    assert_eq!(Reason::Failed.linger(), minutes(30));
    assert_eq!(Reason::Cancelled.linger(), Duration::ZERO);
    assert_eq!(Reason::JobGone.linger(), Duration::ZERO);
    for (state, end) in [
        ("completed", "completed for 900 first"),
        ("failed", "failed for 1800 first"),
        ("cancelled", "end first"),
        ("paused", "end first"),
    ] {
        let board = Board::default();
        let mut live = board.live();
        let ends = [
            opened(&[]),
            Nudge::Job(job(FIRST, "running")),
            Nudge::Job(job(FIRST, state)),
        ];
        after(&mut live, Instant::now(), ends);
        assert_eq!(board.acts(), ["start first", end]);
    }
}

#[test]
fn only_a_job_that_waits_for_the_person_alerts_and_only_once() {
    let board = Board::default();
    let mut live = board.live();
    let start = Instant::now();
    let mut told = vec![opened(&[])];
    for (state, done) in [
        ("queued", 0),
        ("running", 1),
        ("waiting_approval", 1),
        ("waiting_approval", 2),
        ("failed", 2),
    ] {
        let mut one = job(FIRST, state);
        one.done = done;
        told.push(Nudge::Job(one));
    }
    for (at, nudge) in told.into_iter().enumerate() {
        let now = start + Duration::from_secs(2 * at as u64);
        after(&mut live, now, [nudge]);
    }
    assert_eq!(
        board.acts(),
        [
            "start first",
            "update 1/40 first",
            "alert 1/40 first",
            "update 2/40 first",
            "failed for 1800 first"
        ]
    );
}

#[test]
fn a_quiet_job_stays_fresh_for_as_long_as_the_kernel_answers_for_it() {
    assert_eq!(STALE_AFTER, Duration::from_secs(90));
    assert!(RENEW_AFTER + LOOK_EVERY + ASK_TIMEOUT < STALE_AFTER);
    for state in ["running", "waiting_approval"] {
        let board = Board::default();
        let mut live = board.live();
        let start = Instant::now();
        let quiet = job(FIRST, state);
        let running = job(FIRST, "running");
        let open = opened(std::slice::from_ref(&quiet));
        after(
            &mut live,
            start,
            [open, Nudge::Job(running), Nudge::Job(quiet)],
        );
        board.acts();
        let seen = watched(&mut live, &board, start, 600);
        assert!(seen.len() >= 6, "{state} {seen:?}");
        let mut last = 0;
        for (at, act) in seen {
            assert_eq!(act, "update 12/40 first", "{state}");
            assert!(at - last < STALE_AFTER.as_secs(), "{state} {last} {at}");
            last = at;
        }
    }
}

#[test]
fn a_kernel_silent_for_two_minutes_ends_it_and_a_missed_end_is_found() {
    let start = Instant::now();
    let mut done = job(FIRST, "completed");
    done.finished_at = Some(200);
    for (answer, by, end) in [
        (Err("job_state_unknown"), 120..=130, "end first"),
        (Ok(Some(done)), 70..=90, "completed for 900 first"),
        (Ok(None), 70..=90, "end first"),
    ] {
        let told: Told = Arc::new(Mutex::new(Ok(None)));
        let board = Board::default();
        let mut live = board.live();
        let begins = [telling(&told), Nudge::Job(job(FIRST, "running"))];
        after(&mut live, start, begins);
        assert_eq!(board.acts(), ["start first"]);
        *told.lock().expect("told") = answer;
        let seen = watched(&mut live, &board, start, 600);
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert!(by.contains(&seen[0].0), "{seen:?}");
        assert_eq!(seen[0].1, end);
        assert_eq!(live.wait(), None);
    }
}

#[test]
fn what_ended_is_said_in_the_place_of_the_phase() {
    for (state, phase) in [
        ("completed", "completed"),
        ("failed", "failed"),
        ("cancelled", "knowledge"),
        ("running", "knowledge"),
    ] {
        assert_eq!(Content::of(&job(FIRST, state)).phase, phase);
    }
    let mut false_word = job(FIRST, "running");
    for word in ["completed", "failed"] {
        false_word.phase = word.to_string();
        assert_eq!(Content::of(&false_word).phase, "", "{word}");
    }
}

#[test]
fn the_tray_carries_the_job_whether_or_not_it_is_in_the_menu_bar() {
    let now = Instant::now();
    for (on, visible) in [(true, true), (true, false), (false, true)] {
        let board = Board::default();
        let mut live = Live::new(board.clone(), allowed("27.3", on), &STAYING);
        let mut tell = |nudge: Nudge| {
            live.hear(nudge, now);
            live.step(now, || visible);
            live.carried().map(|job| (job.id, job.done))
        };
        assert_eq!(tell(opened(&[])), None);
        let mut one = job(FIRST, "running");
        assert_eq!(tell(Nudge::Job(one.clone())), Some((FIRST.to_string(), 12)));
        one.done = 20;
        assert_eq!(tell(Nudge::Job(one.clone())), Some((FIRST.to_string(), 20)));
        let mut own = job(SECOND, "running");
        own.kind = "mirror".to_string();
        own.created_at = 300;
        assert_eq!(tell(Nudge::Job(own)), Some((FIRST.to_string(), 20)));
        one.state = "waiting_approval".to_string();
        assert_eq!(tell(Nudge::Job(one.clone())), Some((FIRST.to_string(), 20)));
        one.state = "completed".to_string();
        assert_eq!(tell(Nudge::Job(one)), None);
        assert_eq!(board.acts().is_empty(), !(on && visible));
    }
}

#[test]
fn the_badge_counts_the_jobs_only_where_no_activity_can_show_them() {
    let now = Instant::now();
    let mut own = job("5c0d7f21-9a34-4e6b-8d12-0f1e2d3c4b5a", "running");
    own.kind = "mirror".to_string();
    let mut waits = job(SECOND, "waiting_approval");
    waits.kind = "coding".to_string();
    for (version, on, refusal, counts) in [
        ("27.3", true, None, [0, 0, 0]),
        ("27.3", true, Some("live_activities_unavailable"), [0, 0, 0]),
        ("27.3", true, Some(OFF), [1, 2, 1]),
        ("27.3", false, None, [1, 2, 1]),
        ("26.0", true, None, [1, 2, 1]),
    ] {
        let board = Board::default();
        *board.refusal.borrow_mut() = refusal;
        let mut live = Live::new(board, allowed(version, on), &STAYING);
        after(&mut live, now, [opened(&[]), Nudge::Job(own.clone())]);
        assert_eq!(
            live.badge(),
            0,
            "a sync the app runs by itself is not counted"
        );
        let steps = [
            job(FIRST, "running"),
            waits.clone(),
            job(FIRST, "completed"),
        ];
        let seen = steps.map(|job| {
            after(&mut live, now, [Nudge::Job(job)]);
            live.badge()
        });
        assert_eq!(seen, counts, "{version} {on} {refusal:?}");
    }
}

#[test]
fn what_the_tray_and_the_badge_say_ends_with_the_kernel_too() {
    let start = Instant::now();
    for (answer, by) in [(Err("job_state_unknown"), 120..=130), (Ok(None), 70..=90)] {
        let told: Told = Arc::new(Mutex::new(Ok(None)));
        let mut live = Live::new(Board::default(), allowed("26.0", true), &STAYING);
        let begins = [telling(&told), Nudge::Job(job(FIRST, "running"))];
        after(&mut live, start, begins);
        *told.lock().expect("told") = answer;
        let mut now = start;
        while let Some(wait) = live.wait() {
            assert_eq!(live.badge(), 1);
            now += wait;
            assert!(now < start + Duration::from_secs(600), "it never ends");
            live.step(now, || true);
        }
        assert!(by.contains(&now.duration_since(start).as_secs()));
        assert_eq!((live.carried(), live.badge()), (None, 0));
    }
}

#[test]
fn each_step_tells_the_tray_and_the_dock() {
    let follow = include_str!("activity.rs")
        .split("\nfn follow(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("the worker");
    let step = follow.find("live.step(").expect("the step");
    for call in [
        "resident::refresh_job(app, &line)",
        "brain_shell_native::dock_badge(badge)",
    ] {
        assert!(follow.find(call).is_some_and(|at| at > step), "{call}");
    }
}
