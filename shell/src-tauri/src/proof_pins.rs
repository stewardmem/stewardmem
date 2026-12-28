use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

#[cfg(not(feature = "mas"))]
use crate::heal::{self, HealReport};
use crate::jobs::{self, Gate, JobStreamError, Streams, Ticket};
use crate::jobs_report::{self, Job, JobReportError, Progress};
use crate::proof::{self, Bearer, KEY_FILE, KeyFile, ProofKey, Trust, UNPROVEN};
use crate::sidecar::{self, APP_ORIGIN, Kernel, WireOutcome};
use crate::spotlight::{Source, Wire};

// Known answers: the key counts up from 00, the nonce goes down from f0.
static KEY: LazyLock<&str> = LazyLock::new(|| counted(0));
static OTHER_KEY: LazyLock<&str> = LazyLock::new(|| counted(32));
static NONCE: LazyLock<&str> = LazyLock::new(|| {
    let bytes = (0..32_u8).map(|i| format!("{:02x}", 0xf0 - 0x0f * (i % 16)));
    bytes.collect::<String>().leak()
});
const PROOF_8765: &str = "6a3312650789e0e4ed3e1ed3c62213115466aba32f245793930f0cc6afc94fa6";
const PROOF_8766: &str = "d335f17f85f708b4154f35087d6b092ef49e1733564b57b6d7df044d2fd47f75";
const TOKEN: &str = "the-shells-own-bearer";
const ID: &str = "3f2c8a91-5b7e-4d0a-9c16-2e8f4b7a0d53";
const WAIT: Duration = Duration::from_millis(500);

fn counted(first: u8) -> &'static str {
    let bytes = (0..32).map(|i| format!("{:02x}", first + i));
    bytes.collect::<String>().leak()
}

pub(crate) fn external(token: &str) -> Bearer {
    Bearer::new(token, Trust::External)
}

fn key(text: &str) -> ProofKey {
    ProofKey::parse(text).expect("a key")
}

fn ours() -> Bearer {
    Bearer::new(TOKEN, Trust::Keys(vec![key(*KEY)]))
}

fn proof(key: &str, port: u16, nonce: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("any length");
    mac.update(format!("brain-kernel-proof-v1\n{port}\n{nonce}").as_bytes());
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn json(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nx-api-version: 1.0.0\r\naccess-control-allow-origin: {APP_ORIGIN}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn told(proof: &str) -> String {
    json("200 OK", &format!("{{\"proof\":\"{proof}\"}}"))
}

type Answer = dyn Fn(u16, &str) -> String + Send + Sync;

struct Listener {
    port: u16,
    seen: Arc<Mutex<Vec<(usize, String)>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Listener {
    fn on(port: u16, answer: Arc<Answer>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", port)).expect("bind loopback");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let seen: Arc<Mutex<Vec<(usize, String)>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (log, stopped) = (seen.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            let mut count = 0;
            while !stopped.load(Ordering::SeqCst) {
                let Ok((stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                };
                count += 1;
                stream.set_nonblocking(false).expect("blocking");
                let (log, answer) = (log.clone(), answer.clone());
                std::thread::spawn(move || serve(stream, count, port, &log, &*answer));
            }
        });
        Listener {
            port,
            seen,
            stop,
            thread: Some(thread),
        }
    }

    fn kernel(port: u16, held: &'static str) -> Self {
        Listener::on(
            port,
            Arc::new(move |port, line| {
                nonce_in(line).map_or_else(|| kernel_answer(line), |n| told(&proof(held, port, n)))
            }),
        )
    }

    fn heard(&self) -> Vec<(usize, String)> {
        std::thread::sleep(Duration::from_millis(30));
        self.seen.lock().expect("log").clone()
    }

    fn told_the_bearer(&self) -> bool {
        self.heard().iter().any(|(_, head)| {
            head.to_ascii_lowercase().contains("authorization") || head.contains(TOKEN)
        })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            thread.join().expect("the listener ends");
        }
    }
}

fn nonce_in(line: &str) -> Option<&str> {
    line.strip_prefix("GET /proof?nonce=")?.split(' ').next()
}

fn kernel_answer(line: &str) -> String {
    if line.starts_with("GET /health") {
        json("200 OK", "{\"status\":\"ok\",\"version\":\"1.0.0\"}")
    } else if line.starts_with("GET /jobs/events") || line.starts_with("GET /ump/subscribe") {
        "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n0\r\n\r\n".to_string()
    } else if line.starts_with(&format!("GET /jobs/{ID}")) {
        json(
            "200 OK",
            &serde_json::json!({
                "id": ID, "kind": "import", "state": "running", "phase": "knowledge",
                "done": 1, "total": 2, "message": "", "source": "", "error": "",
                "created_at": 1, "updated_at": 1, "finished_at": null
            })
            .to_string(),
        )
    } else {
        json("200 OK", &format!("{{\"id\":\"{ID}\"}}"))
    }
}

fn serve(
    mut stream: TcpStream,
    count: usize,
    port: u16,
    log: &Mutex<Vec<(usize, String)>>,
    answer: &Answer,
) {
    let mut raw = Vec::new();
    let mut buf = [0_u8; 4096];
    loop {
        while let Some(end) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&raw[..end]).into_owned();
            raw.drain(..end + 4);
            log.lock().expect("log").push((count, head.clone()));
            let line = head.lines().next().unwrap_or_default();
            if stream.write_all(answer(port, line).as_bytes()).is_err() || nonce_in(line).is_none()
            {
                return;
            }
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(read) => raw.extend_from_slice(&buf[..read]),
        }
    }
}

fn free_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    listener.local_addr().expect("addr").port()
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("brain-proof-{name}-{}", std::process::id()));
    fs::remove_dir_all(&dir).ok();
    fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn impostors() -> Vec<(&'static str, Arc<Answer>)> {
    let relayed = free_port();
    vec![
        (
            "a kernel without the route",
            Arc::new(|_, line| {
                if nonce_in(line).is_some() {
                    json("404 Not Found", "{}")
                } else {
                    kernel_answer(line)
                }
            }),
        ),
        (
            "a kernel that asks for the bearer first",
            Arc::new(|_, line| {
                if nonce_in(line).is_some() {
                    json("401 Unauthorized", "{}")
                } else {
                    kernel_answer(line)
                }
            }),
        ),
        (
            "another key",
            Arc::new(|port, line| {
                nonce_in(line).map_or_else(
                    || kernel_answer(line),
                    |n| told(&proof(*OTHER_KEY, port, n)),
                )
            }),
        ),
        (
            "an old proof",
            Arc::new(|port, line| {
                nonce_in(line)
                    .map_or_else(|| kernel_answer(line), |_| told(&proof(*KEY, port, *NONCE)))
            }),
        ),
        (
            "a proof from our kernel on another port",
            Arc::new(move |_, line| {
                nonce_in(line)
                    .map_or_else(|| kernel_answer(line), |n| told(&proof(*KEY, relayed, n)))
            }),
        ),
        (
            "the nonce sent back",
            Arc::new(|_, line| nonce_in(line).map_or_else(|| kernel_answer(line), told)),
        ),
        (
            "no answer to the challenge",
            Arc::new(|_, line| {
                nonce_in(line).map_or_else(|| kernel_answer(line), |_| String::new())
            }),
        ),
        (
            "a proof with a refusing status",
            Arc::new(|port, line| {
                nonce_in(line).map_or_else(
                    || kernel_answer(line),
                    |n| told(&proof(*KEY, port, n)).replace("200 OK", "403 Forbidden"),
                )
            }),
        ),
    ]
}

type Client = (&'static str, fn(u16, &Bearer) -> bool);

fn job(port: u16, bearer: &Bearer) -> Job {
    Job {
        port,
        bearer: bearer.clone(),
        id: ID.to_string(),
    }
}

fn clients() -> Vec<Client> {
    static STREAMS: Streams = Streams::new();
    let shared: Vec<Client> = vec![
        (
            "folder grants, the mirror's pages and Spotlight",
            |port, bearer| {
                let kernel = Kernel {
                    port,
                    bearer: bearer.clone(),
                };
                kernel
                    .exchange(WAIT, "GET /workflow/grants", None, 4096)
                    .is_some_and(|answer| answer.status == 200)
            },
        ),
        ("a posted body", |port, bearer| {
            sidecar::exchange(port, WAIT, "POST /jobs", bearer, Some("{\"k\":1}"), 4096).is_some()
        }),
        ("a job's progress", |port, bearer| {
            jobs_report::report(&job(port, bearer), &Progress::default()).is_ok()
        }),
        ("a job's end", |port, bearer| {
            jobs_report::finish(&job(port, bearer), &Progress::default(), None).is_ok()
        }),
        ("the job stream", |port, bearer| {
            jobs::follow_once(port, bearer, Ticket::now(&STREAMS), &mut |_| {}, &mut || {}).end
                == JobStreamError::Closed
        }),
        ("the mirror's change stream", |port, bearer| {
            let kernel = Kernel {
                port,
                bearer: bearer.clone(),
            };
            crate::mirror::follow_changes(&kernel, Ticket::now(&STREAMS), |_| true)
                == JobStreamError::Closed
        }),
        ("the menu bar's question about its job", |port, bearer| {
            let kernel = Kernel {
                port,
                bearer: bearer.clone(),
            };
            let gate = Gate::new(Ticket::now(&STREAMS), |_| true);
            crate::activity::ask_kernel(&kernel, &gate, ID).is_ok()
        }),
        ("the wire diagnosis", |port, bearer| {
            sidecar::probe_wire(port, WAIT, APP_ORIGIN, Some(bearer)) == WireOutcome::Reachable
        }),
        ("the store edition's ownership check", |port, bearer| {
            sidecar::kernel_accepts_bearer(port, WAIT, Some(bearer))
        }),
        ("the store edition's port survey", |port, bearer| {
            sidecar::survey_own_ports(&[port], Some(bearer)).leftover == Some(port)
        }),
    ];
    #[cfg(not(feature = "mas"))]
    let direct: Vec<Client> = vec![("the import's job row", |port, bearer| {
        crate::import::open_job(port, Some(bearer.clone())).is_some()
    })];
    #[cfg(feature = "mas")]
    let direct: Vec<Client> = Vec::new();
    shared.into_iter().chain(direct).collect()
}

#[test]
fn a_listener_that_cannot_prove_itself_never_receives_the_bearer_from_any_client() {
    for (kind, answer) in impostors() {
        for (client, send) in clients() {
            let listener = Listener::on(0, answer.clone());
            let served = send(listener.port, &ours());
            assert!(!listener.told_the_bearer(), "{client} told {kind}");
            assert!(!served, "{client} went on with {kind}");
            assert!(
                listener
                    .heard()
                    .iter()
                    .any(|(_, head)| nonce_in(head).is_some()),
                "{client} did reach {kind}"
            );
        }
    }
}

#[test]
fn a_kernel_that_proves_itself_is_served_on_the_connection_that_proved_it() {
    for (client, send) in clients() {
        let kernel = Listener::kernel(0, *KEY);
        assert!(send(kernel.port, &ours()), "{client}");
        let heard = kernel.heard();
        let bearer = format!("Authorization: Bearer {TOKEN}");
        let (count, _) = heard
            .iter()
            .find(|(_, head)| head.contains(&bearer))
            .unwrap_or_else(|| panic!("{client} sent no bearer: {heard:?}"));
        let on_it: Vec<bool> = heard
            .iter()
            .filter(|(at, _)| at == count)
            .map(|(_, head)| head.starts_with("GET /proof?nonce="))
            .collect();
        assert_eq!(on_it, [true, false], "{client}: {heard:?}");
        assert!(
            heard
                .iter()
                .filter(|(_, head)| head.starts_with("GET /proof"))
                .all(|(_, head)| !head.contains(TOKEN)),
            "{client}: the challenge carries no bearer"
        );
    }
}

#[test]
fn a_port_taken_over_between_two_requests_gets_nothing_though_no_request_failed() {
    let kernel = Listener::kernel(0, *KEY);
    let port = kernel.port;
    let client = Kernel {
        port,
        bearer: ours(),
    };
    let ask = || client.exchange(WAIT, "GET /stats", None, 4096);
    assert!(ask().is_some());
    drop(kernel);
    let taker = Listener::kernel(port, *OTHER_KEY);
    assert!(ask().is_none());
    assert_eq!(taker.heard().len(), 1);
    assert!(!taker.told_the_bearer());
}

#[test]
fn a_restarted_kernel_is_asked_again_and_served_when_it_proves_itself() {
    let kernel = Listener::kernel(0, *KEY);
    let port = kernel.port;
    let client = Kernel {
        port,
        bearer: ours(),
    };
    let ask = || client.exchange(WAIT, "GET /stats", None, 4096);
    assert!(ask().is_some());
    drop(kernel);
    assert!(ask().is_none(), "nothing listens while the kernel is down");
    let again = Listener::kernel(port, *KEY);
    assert!(ask().is_some());
    let heard = again.heard();
    assert_eq!(heard.len(), 2, "{heard:?}");
    assert!(heard[0].1.starts_with("GET /proof?nonce="));
    assert!(heard[1].1.contains(TOKEN));
}

#[test]
fn the_external_posture_sends_the_bearer_as_it_always_did() {
    for (client, send) in clients() {
        let kernel = Listener::on(0, Arc::new(|_, line| kernel_answer(line)));
        assert!(send(kernel.port, &external(TOKEN)), "{client}");
        let heard = kernel.heard();
        assert!(
            heard
                .iter()
                .all(|(_, head)| !head.starts_with("GET /proof")),
            "{client} asked the user's own kernel for a proof: {heard:?}"
        );
        assert!(kernel.told_the_bearer(), "{client}");
    }
    let kernel = Listener::on(0, Arc::new(|_, line| kernel_answer(line)));
    let port = kernel.port;
    sidecar::exchange(port, WAIT, "POST /jobs", &external(TOKEN), Some("{}"), 4096).expect("told");
    assert_eq!(
        kernel.heard(),
        [(
            1,
            format!(
                "POST /jobs HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {APP_ORIGIN}\r\nAuthorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close"
            )
        )]
    );
    assert_eq!(
        proof::handed(Some(TOKEN.into()), &Trust::External, free_port(), WAIT),
        Ok(Some(TOKEN.to_string())),
        "the page is handed the token with no kernel there at all"
    );
    assert!(proof::proves_base(
        &Trust::External,
        "https://kernel.example.org",
        WAIT
    ));
}

#[cfg(not(feature = "mas"))]
#[test]
fn a_heal_offers_no_candidate_to_a_listener_that_cannot_prove_itself() {
    let dir = scratch("heal");
    let candidate = dir.join("auth-token");
    fs::write(&candidate, "another-kernels-bearer\n").expect("written");
    fs::set_permissions(&candidate, fs::Permissions::from_mode(0o600)).expect("mode");
    for (kind, answer) in impostors() {
        for current in [None, Some(TOKEN)] {
            let listener = Listener::on(0, answer.clone());
            let probe = |bearer: &str| {
                let bearer = (!bearer.is_empty()).then(|| ours().beside(bearer));
                sidecar::probe_wire(listener.port, WAIT, APP_ORIGIN, bearer.as_ref())
            };
            let mut kept = Vec::new();
            let report = heal::heal(
                current,
                None,
                std::slice::from_ref(&candidate),
                &probe,
                &mut |token| {
                    kept.push(token.to_string());
                    Ok(())
                },
            );
            assert!(!listener.told_the_bearer(), "{kind}");
            assert!(
                listener
                    .heard()
                    .iter()
                    .all(|(_, head)| !head.contains("another-kernels-bearer")),
                "{kind}"
            );
            assert!(kept.is_empty(), "{kind}");
            assert!(
                matches!(
                    &report,
                    HealReport::KernelDown | HealReport::NotCredentialFault { .. }
                ),
                "{kind}: {report:?}"
            );
        }
    }
    fs::remove_dir_all(dir).ok();
}

#[test]
fn the_page_is_handed_the_token_only_while_the_kernel_proves_itself() {
    let trust = Trust::Keys(vec![key(*KEY)]);
    let hand = |port| proof::handed(Some(TOKEN.to_string()), &trust, port, WAIT);
    let kernel = Listener::kernel(0, *KEY);
    let port = kernel.port;
    let base = format!("http://127.0.0.1:{port}");
    assert_eq!(hand(port), Ok(Some(TOKEN.to_string())));
    assert!(proof::proves_base(&trust, &base, WAIT));
    drop(kernel);
    assert_eq!(hand(port), Err(UNPROVEN.to_string()));
    let taker = Listener::kernel(port, *OTHER_KEY);
    assert_eq!(hand(port), Err(UNPROVEN.to_string()));
    assert!(!proof::proves_base(&trust, &base, WAIT));
    assert!(!taker.told_the_bearer());
    assert_eq!(proof::handed(None, &trust, port, WAIT), Ok(None));
}

#[test]
fn a_base_that_is_not_plain_loopback_is_never_proven() {
    let kernel = Listener::kernel(0, *KEY);
    let port = kernel.port;
    let trust = Trust::Keys(vec![key(*KEY)]);
    assert_eq!(proof::port_of("http://127.0.0.1:8765"), Some(8765));
    for base in [
        format!("http://localhost:{port}"),
        format!("http://[::1]:{port}"),
        format!("https://127.0.0.1:{port}"),
        format!("http://127.0.0.1:{port}/"),
        format!("http://127.0.0.1:{port}@evil.example"),
        format!("http://evil.example:{port}"),
        "http://127.0.0.1:0".to_string(),
        "http://127.0.0.1:".to_string(),
        "http://127.0.0.1".to_string(),
        "http://127.0.0.1:99999".to_string(),
        String::new(),
    ] {
        assert!(!proof::proves_base(&trust, &base, WAIT), "{base}");
    }
    assert!(kernel.heard().is_empty());
}

#[test]
fn before_the_apps_folders_are_known_the_apps_bearer_goes_nowhere() {
    let kernel = Listener::kernel(0, *KEY);
    for (client, send) in clients() {
        assert!(!send(kernel.port, &Bearer::of_the_app(TOKEN)), "{client}");
        assert!(
            !send(kernel.port, &Bearer::new(TOKEN, Trust::Keys(Vec::new()))),
            "{client}"
        );
    }
    assert!(!kernel.told_the_bearer());
}

#[test]
fn an_answer_past_its_bounds_or_its_deadline_is_no_proof() {
    let long = "x".repeat(8 * 1024);
    let answers: Vec<(&str, Arc<Answer>)> = vec![
        ("a long head", {
            let long = long.clone();
            Arc::new(move |port, line| {
                let n = nonce_in(line).unwrap_or_default();
                told(&proof(*KEY, port, n))
                    .replace("x-api-version: 1.0.0", &format!("x-pad: {long}"))
            })
        }),
        (
            "a long body",
            Arc::new(move |port, line| {
                let n = nonce_in(line).unwrap_or_default();
                let proof = proof(*KEY, port, n);
                json(
                    "200 OK",
                    &format!("{{\"proof\":\"{proof}\",\"pad\":\"{long}\"}}"),
                )
            }),
        ),
        (
            "no length",
            Arc::new(|port, line| {
                let n = nonce_in(line).unwrap_or_default();
                told(&proof(*KEY, port, n)).replace("content-length", "x-length")
            }),
        ),
        (
            "two lengths",
            Arc::new(|port, line| {
                let n = nonce_in(line).unwrap_or_default();
                told(&proof(*KEY, port, n)).replace("x-api-version: 1.0.0", "content-length: 76")
            }),
        ),
        (
            "bytes after the body",
            Arc::new(|port, line| {
                let n = nonce_in(line).unwrap_or_default();
                told(&proof(*KEY, port, n)) + "HTTP/1.1 200 OK\r\n\r\n"
            }),
        ),
        (
            "half a body",
            Arc::new(|port, line| {
                let n = nonce_in(line).unwrap_or_default();
                let mut whole = told(&proof(*KEY, port, n));
                whole.truncate(whole.len() - 5);
                whole
            }),
        ),
        (
            "an upper case proof",
            Arc::new(|port, line| {
                let n = nonce_in(line).unwrap_or_default();
                told(&proof(*KEY, port, n).to_uppercase())
            }),
        ),
    ];
    for (kind, answer) in answers {
        let listener = Listener::on(0, answer);
        let began = Instant::now();
        assert!(
            sidecar::exchange(listener.port, WAIT, "GET /stats", &ours(), None, 4096).is_none(),
            "{kind}"
        );
        assert!(began.elapsed() < WAIT * 3, "{kind}");
        assert!(!listener.told_the_bearer(), "{kind}");
    }
}

#[test]
fn the_proof_is_the_same_one_the_kernel_answers() {
    let key = key(*KEY);
    assert_eq!(proof(*KEY, 8765, *NONCE), PROOF_8765);
    assert!(key.accepts(8765, *NONCE, PROOF_8765));
    assert!(key.accepts(8766, *NONCE, PROOF_8766));
    assert!(!key.accepts(8766, *NONCE, PROOF_8765), "bound to the port");
    assert!(!key.accepts(8765, *KEY, PROOF_8765), "bound to the nonce");
    assert!(!key.accepts(8765, *NONCE, &PROOF_8765[..62]));
    assert!(!key.accepts(8765, *NONCE, ""));
}

#[test]
fn the_key_is_made_once_kept_private_and_replaced_when_it_is_not() {
    let root = scratch("key").join("kernel");
    let path = root.join(KEY_FILE);
    assert_eq!(ProofKey::read(&root), None);
    assert_eq!(proof::prepare_key(&root), Ok(KeyFile::Fresh));
    let first = fs::read_to_string(&path).expect("the key");
    assert_eq!(first.trim_end().len(), 64);
    let mode = |path: &PathBuf| fs::metadata(path).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(proof::prepare_key(&root), Ok(KeyFile::Kept));
    assert_eq!(fs::read_to_string(&path).expect("the key"), first);

    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("widen");
    assert_eq!(ProofKey::read(&root), None, "others could have read it");
    assert_eq!(proof::prepare_key(&root), Ok(KeyFile::Fresh));
    let second = fs::read_to_string(&path).expect("the key");
    assert_ne!(second, first);
    assert_eq!(mode(&path), 0o600);

    let elsewhere = root.join("elsewhere");
    fs::rename(&path, &elsewhere).expect("moved");
    std::os::unix::fs::symlink(&elsewhere, &path).expect("link");
    assert_eq!(ProofKey::read(&root), None, "a link is not a key file");
    fs::remove_file(&path).expect("unlinked");
    for broken in ["", "short\n", &KEY.to_uppercase(), &KEY.repeat(2)] {
        fs::write(&path, broken).expect("written");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("mode");
        assert_eq!(ProofKey::read(&root), None, "{broken}");
    }
    assert_eq!(fs::read_dir(&root).expect("dir").count(), 2);
    fs::remove_dir_all(root.parent().expect("scratch")).ok();
}

#[test]
fn the_kit_is_handed_the_keys_unless_the_user_runs_the_kernel() {
    let [app, service] = two_stores("kit-key");
    let held = Trust::of_roots(&[&app, &service]);
    assert_eq!(held.kit_key(&app), Some(key(*KEY)));
    assert_eq!(held.kit_key(&service), Some(key(*OTHER_KEY)));
    assert_eq!(held.kit_key(&scratch("no-key")), None);
    assert_eq!(Trust::External.kit_key(&app), None);
    let surface = include_str!("surface.rs");
    assert_eq!(surface.matches("surface_configure(").count(), 1);
    assert!(surface.contains("Some(&[key.told_to_the_kit()]),"));
}

fn two_stores(name: &str) -> [PathBuf; 2] {
    let data = scratch(name);
    [("kernel", *KEY), ("service", *OTHER_KEY)].map(|(root, key)| {
        let root = data.join(root);
        fs::create_dir_all(&root).expect("root");
        for (file, held) in [("proof-key", key), ("stewardmem-surface.token", TOKEN)] {
            fs::write(root.join(file), held).expect("written");
            let private = fs::Permissions::from_mode(0o600);
            fs::set_permissions(root.join(file), private).expect("mode");
        }
        root
    })
}

#[test]
fn one_stores_credential_is_never_sent_to_the_other_stores_kernel() {
    for (held, own) in [(*KEY, 0), (*OTHER_KEY, 1)] {
        let roots = two_stores("sent");
        let kernel = Listener::kernel(0, held);
        let running = sidecar::Kernel {
            port: kernel.port,
            bearer: Bearer::new("the-apps-own", Trust::of_roots(&[&roots[0], &roots[1]])),
        };
        let ask = |root: &Path| Wire::of(&running, root).record(1, false);
        assert_eq!(ask(&roots[1 - own]), Err("surface_kernel_down".to_string()));
        assert!(!kernel.told_the_bearer(), "store {own}");
        let answered = ask(&roots[own]);
        assert!(kernel.told_the_bearer(), "store {own}: {answered:?}");
    }
}

#[test]
fn a_missing_token_is_blamed_only_on_a_kernel_that_proves_itself() {
    let told = |proven| WireOutcome::NoCredential.told_by(|| proven);
    assert_eq!(told(true), WireOutcome::NoCredential);
    assert_eq!(told(false), WireOutcome::Unproven);
    for outcome in [WireOutcome::Unreachable, WireOutcome::Reachable] {
        let kept = outcome
            .clone()
            .told_by(|| panic!("it asked the port again"));
        assert_eq!(kept, outcome);
    }
    let diagnosis = include_str!("sidecar.rs")
        .split("pub fn wire_status(port: u16) -> WireDto {")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("the diagnosis");
    assert!(diagnosis.contains(".told_by("), "{diagnosis}");
}

#[test]
fn neither_the_bearer_nor_the_key_is_ever_printed() {
    let bearer = ours();
    let kernel = Kernel {
        port: 1,
        bearer: bearer.clone(),
    };
    for text in [
        format!("{bearer:?}"),
        format!("{kernel:?}"),
        format!("{:?}", key(*KEY)),
        format!("{:?}", job(1, &bearer)),
    ] {
        assert!(!text.contains(TOKEN) && !text.contains(*KEY), "{text}");
        assert!(text.contains("[redacted]"), "{text}");
    }
}

#[cfg(not(feature = "mas"))]
#[test]
fn only_the_external_choice_leaves_the_proof_out() {
    let dir = scratch("posture");
    let (config, app, service) = (dir.join("config"), dir.join("kernel"), dir.join("service"));
    let trust = || Trust::in_posture(&config, &app, &service);
    assert_eq!(trust(), Trust::Keys(Vec::new()), "nothing chosen, no key");
    proof::prepare_key(&app).expect("the app's key");
    let own = ProofKey::read(&app).expect("read");
    assert_eq!(trust(), Trust::Keys(vec![own.clone()]));
    proof::prepare_key(&service).expect("the service's key");
    let agent = ProofKey::read(&service).expect("read");
    assert_ne!(own, agent);
    let choose = |posture| {
        crate::service::save_posture(
            &config,
            &crate::service::Posture::parse(posture, Some("http://127.0.0.1:8765"))
                .expect("a posture"),
        )
        .expect("saved")
    };
    choose("service");
    assert_eq!(trust(), Trust::Keys(vec![own, agent]));
    choose("external");
    assert_eq!(trust(), Trust::External);
    fs::remove_dir_all(dir).ok();
}

#[test]
fn the_bearer_is_written_to_a_connection_in_two_places_and_both_ask_for_the_proof() {
    let sources = [
        ("sidecar.rs", include_str!("sidecar.rs")),
        ("jobs.rs", include_str!("jobs.rs")),
    ];
    for (name, source) in sources {
        assert_eq!(source.matches("Authorization: Bearer").count(), 1, "{name}");
        let at = source.find("Authorization: Bearer {shown}").expect(name);
        let asked = source[..at].rfind(".shown_on(").expect(name);
        assert!(at - asked < 400, "{name}");
    }
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    for entry in fs::read_dir(src).expect("src").flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with("_pins.rs") || sources.iter().any(|(told, _)| *told == name) {
            continue;
        }
        let text = fs::read_to_string(entry.path()).unwrap_or_default();
        let code: String = text
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect();
        assert!(!code.contains("Authorization"), "{name}");
    }
    let unproven = jobs_report::start(free_port(), &ours(), "import");
    assert_eq!(unproven, Err(JobReportError::Unreachable));
}

#[test]
#[ignore = "the kernel the start pins below run as their child"]
fn stand_in_kernel() {
    let told = |name: &str| std::env::var(name).ok();
    let Some((port, key_file)) = told("BIND_PORT").zip(told("BRAIN_PROOF_KEY_FILE")) else {
        return;
    };
    let app = told("BRAIN_PARENT_PID");
    let left = || {
        let parent = rustix::process::getppid().map(|pid| pid.as_raw_nonzero().to_string());
        app.is_some() && parent != app
    };
    let key = fs::read_to_string(key_file).expect("the key").leak();
    let _kernel = Listener::kernel(port.parse().expect("a port"), key.trim_end());
    let began = Instant::now();
    while !left() && began.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let stopping = told("STAND_IN_STOPS_FOR_MS").and_then(|ms| ms.parse().ok());
    std::thread::sleep(Duration::from_millis(stopping.unwrap_or(0)));
}

static ONE_START: Mutex<()> = Mutex::new(());

fn paths_in(dir: &Path) -> sidecar::AppPaths {
    sidecar::AppPaths {
        resource_dir: dir.join("resources"),
        data_root: dir.join("kernel"),
        config_dir: dir.join("config"),
        sidecar: dir.join("brain-server"),
        vouch: crate::signature::kernel,
    }
}

fn sealed() -> sidecar::Provenance {
    sidecar::Provenance {
        kernel_version: "1.0.0".to_string(),
        x_api_version: "1.0.0".to_string(),
    }
}

type AppStart = fn(&sidecar::AppPaths, &sidecar::KernelState, &[u16]) -> sidecar::StatusDto;

fn as_the_store_app(
    paths: &sidecar::AppPaths,
    state: &sidecar::KernelState,
    ports: &[u16],
) -> sidecar::StatusDto {
    sidecar::start_own_with(paths, state, &sealed(), true, 20_000, ports, &mut || {
        Ok(TOKEN.to_string())
    })
}

#[cfg(not(feature = "mas"))]
fn as_the_direct_app(
    paths: &sidecar::AppPaths,
    state: &sidecar::KernelState,
    ports: &[u16],
) -> sidecar::StatusDto {
    sidecar::start_on(paths, state, &sealed(), true, 20_000, ports[0], &mut || {
        Ok(TOKEN.to_string())
    })
}

const EDITIONS: &[(&str, AppStart)] = &[
    ("store", as_the_store_app),
    #[cfg(not(feature = "mas"))]
    ("direct", as_the_direct_app),
];

struct StoreStart {
    paths: sidecar::AppPaths,
    _alone: std::sync::MutexGuard<'static, ()>,
}

impl StoreStart {
    fn new(name: &str, first: &str) -> Self {
        let alone = ONE_START.lock().unwrap_or_else(|held| held.into_inner());
        let paths = paths_in(&scratch(name));
        let tests = std::env::current_exe().expect("this test program");
        fs::write(
            &paths.sidecar,
            format!(
                "#!/bin/sh\n{first}\nexec '{}' --ignored --exact proof_pins::stand_in_kernel\n",
                tests.display()
            ),
        )
        .expect("the stand-in");
        fs::set_permissions(&paths.sidecar, fs::Permissions::from_mode(0o755)).expect("mode");
        StoreStart {
            paths,
            _alone: alone,
        }
    }

    fn on(&self, ports: &[u16]) -> (sidecar::StatusDto, u16) {
        let state = sidecar::KernelState::default();
        let dto = as_the_store_app(&self.paths, &state, ports);
        let port = sidecar::active_port();
        sidecar::shutdown(&state);
        (dto, port)
    }
}

impl Drop for StoreStart {
    fn drop(&mut self) {
        if let Some(dir) = self.paths.sidecar.parent() {
            fs::remove_dir_all(dir).ok();
        }
    }
}

fn passed_over(start: &StoreStart, kind: &str, answer: &Arc<Answer>) {
    let (listener, free) = (Listener::on(0, answer.clone()), free_port());
    let (dto, port) = start.on(&[listener.port, free]);
    assert_eq!(
        (dto.state.as_str(), port),
        ("started", free),
        "{kind}: {dto:?}"
    );
    assert!(!listener.told_the_bearer(), "{kind} was told the bearer");
    assert!(!listener.heard().is_empty(), "{kind} was never asked");
}

#[test]
fn a_listener_that_answers_as_brain_sees_no_bearer() {
    let start = StoreStart::new("start-impostor", "");
    for (kind, answer) in impostors() {
        passed_over(&start, kind, &answer);
    }
    let (kind, answer) = impostors().swap_remove(0);
    let listener = Listener::on(0, answer);
    let (dto, _) = start.on(&[listener.port]);
    assert_eq!(
        (dto.state.as_str(), dto.kind.as_deref()),
        ("refused", Some("noFreePort")),
        "{kind}: {dto:?}"
    );
    assert!(!listener.told_the_bearer(), "{kind} was told the bearer");
}

fn versioned(header: &'static str, body: &'static str) -> impl Fn(&str) -> String + Send + Sync {
    move |line| {
        kernel_answer(line)
            .replace("x-api-version: 1.0.0", &format!("x-api-version: {header}"))
            .replace("\"version\":\"1.0.0\"", &format!("\"version\":\"{body}\""))
    }
}

#[test]
fn a_listener_of_another_version_is_passed_over() {
    let start = StoreStart::new("start-version", "");
    for (header, body) in [("9.9.9", "9.9.9"), ("0.9.0", "0.9.0"), ("1.0.0", "0.9.0")] {
        let answer = versioned(header, body);
        passed_over(
            &start,
            &format!("a kernel of {header} and {body}"),
            &(Arc::new(move |_: u16, line: &str| answer(line)) as Arc<Answer>),
        );
    }
}

#[test]
fn a_kernel_an_older_app_left_behind_is_waited_for_and_its_port_used_again() {
    let start = StoreStart::new("start-leftover", "");
    proof::prepare_key(&start.paths.data_root).expect("the key of the last launch");
    let key = fs::read_to_string(start.paths.data_root.join(KEY_FILE)).expect("the key");
    let answer = versioned("0.9.0", "0.9.0");
    let leftover = Listener::on(
        0,
        Arc::new(move |port, line| {
            nonce_in(line).map_or_else(|| answer(line), |n| told(&proof(key.trim_end(), port, n)))
        }),
    );
    let (port, seen) = (leftover.port, leftover.seen.clone());
    let leaves = std::thread::spawn(move || {
        let began = Instant::now();
        while seen.lock().expect("log").len() < 6 && began.elapsed() < Duration::from_secs(4) {
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(leftover);
    });
    let (dto, used) = start.on(&[port, free_port()]);
    leaves.join().expect("it left");
    assert_eq!((dto.state.as_str(), used), ("started", port), "{dto:?}");
}

#[test]
fn a_kernel_that_ends_while_it_is_asked_leaves_its_port_free() {
    let start = StoreStart::new("start-ends", "");
    let ended = Arc::new(AtomicBool::new(false));
    let (answer, end) = (versioned("1.0.0", "1.0.0"), ended.clone());
    let leftover = Listener::on(
        0,
        Arc::new(move |_, line| {
            let began = Instant::now();
            while nonce_in(line).is_some()
                && !end.load(Ordering::SeqCst)
                && began.elapsed() < Duration::from_secs(5)
            {
                std::thread::sleep(Duration::from_millis(1));
            }
            answer(line)
        }),
    );
    let (port, seen) = (leftover.port, leftover.seen.clone());
    let ends = std::thread::spawn(move || {
        let asked = || {
            let seen = seen.lock().expect("log");
            seen.iter().any(|(_, head)| nonce_in(head).is_some())
        };
        let began = Instant::now();
        while !asked() && began.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(leftover);
        ended.store(true, Ordering::SeqCst);
    });
    let (dto, used) = start.on(&[port]);
    ends.join().expect("it ended");
    assert_eq!((dto.state.as_str(), used), ("started", port), "{dto:?}");
}

#[test]
fn a_port_lost_after_the_survey_costs_one_try_and_shows_no_bearer() {
    let (lost, free) = (free_port(), free_port());
    let marker = std::env::temp_dir().join(format!("brain-proof-lost-{}", std::process::id()));
    fs::remove_file(&marker).ok();
    let start = StoreStart::new(
        "start-lost",
        &format!(
            "if [ \"$BIND_PORT\" = {lost} ]; then : > '{}'; exec /bin/sleep 60; fi",
            marker.display()
        ),
    );
    let (_, answer) = impostors().swap_remove(0);
    let taking = std::thread::spawn({
        let marker = marker.clone();
        move || {
            let began = Instant::now();
            while !marker.exists() && began.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Listener::on(lost, answer)
        }
    });
    let (dto, port) = start.on(&[lost, free]);
    let taker = taking.join().expect("the port was taken");
    assert_eq!((dto.state.as_str(), port), ("started", free), "{dto:?}");
    assert!(!taker.told_the_bearer());
    assert!(
        taker
            .heard()
            .iter()
            .any(|(_, head)| nonce_in(head).is_some()),
        "its answer was taken for the child's, so it was asked for the proof"
    );
    fs::remove_file(&marker).ok();
}

#[test]
#[ignore = "the app the pin below kills"]
fn an_app_with_a_kernel() {
    let told = |name: &str| std::env::var(name).ok();
    let Some((dir, port)) = told("APP_DIR").zip(told("APP_PORT")) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let edition = told("APP_EDITION").expect("an edition");
    let (_, start) = EDITIONS
        .iter()
        .find(|(name, _)| *name == edition)
        .expect("a known edition");
    let state = sidecar::KernelState::default();
    let ports = [port.parse().expect("a port")];
    let dto = start(&paths_in(&dir), &state, &ports);
    let line = format!("{} {}", dto.state, dto.pid.unwrap_or(0));
    fs::write(dir.join("told.new"), line).expect("told");
    fs::rename(dir.join("told.new"), dir.join("told")).expect("told");
    std::thread::sleep(Duration::from_secs(60));
}

fn runs(pid: u32) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|told| told.success())
}

#[test]
fn an_app_reopened_right_after_it_was_killed_starts_its_own_kernel() {
    for (edition, start) in EDITIONS {
        let app = StoreStart::new("reopened", "export STAND_IN_STOPS_FOR_MS=1500");
        let dir = app
            .paths
            .sidecar
            .parent()
            .expect("its folder")
            .to_path_buf();
        let port = free_port();
        let mut first = std::process::Command::new(std::env::current_exe().expect("this program"))
            .args(["--ignored", "--exact", "proof_pins::an_app_with_a_kernel"])
            .env("APP_DIR", &dir)
            .env("APP_PORT", port.to_string())
            .env("APP_EDITION", edition)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the first launch");
        let began = Instant::now();
        let told = loop {
            if let Ok(told) = fs::read_to_string(dir.join("told")) {
                break told;
            }
            assert!(began.elapsed() < Duration::from_secs(30), "{edition}");
            std::thread::sleep(Duration::from_millis(10));
        };
        let left: u32 = told
            .strip_prefix("started ")
            .and_then(|pid| pid.parse().ok())
            .unwrap_or_else(|| panic!("{edition}: {told}"));
        first.kill().expect("SIGKILL");
        first.wait().expect("reaped");
        assert!(runs(left), "{edition}: the old kernel is still stopping");

        let state = sidecar::KernelState::default();
        let dto = start(&app.paths, &state, &[port]);
        let (own, gone) = (sidecar::child_pid(&state), !runs(left));
        sidecar::shutdown(&state);
        assert_eq!(dto.state, "started", "{edition}: {dto:?}");
        assert_eq!(dto.pid, own, "{edition}: the app holds the kernel it reads");
        assert!(own.is_some_and(|own| own != left) && gone, "{edition}");
    }
}

#[cfg(not(feature = "mas"))]
#[test]
fn only_a_kernel_of_this_app_is_waited_for_and_only_once() {
    let dir = scratch("outstays");
    proof::prepare_key(&dir).expect("the key of the last launch");
    let key = fs::read_to_string(dir.join(KEY_FILE))
        .expect("the key")
        .leak();
    let wait = Duration::from_millis(600);
    let state = sidecar::KernelState::default();
    let looked = |port: u16| {
        let began = Instant::now();
        let outcome = sidecar::past_leftover(&dir, &state, port, wait);
        assert!(
            matches!(outcome, sidecar::ProbeOutcome::Probe(_)),
            "{outcome:?}"
        );
        began.elapsed() >= wait
    };
    let stranger = Listener::kernel(0, *OTHER_KEY);
    assert!(!looked(stranger.port), "another program is not waited for");
    let stays = Listener::kernel(0, key.trim_end());
    assert!(looked(stays.port), "it may still be stopping");
    assert!(
        !looked(stays.port),
        "one that stays is not waited for again"
    );
    fs::remove_dir_all(dir).ok();
}
