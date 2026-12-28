use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::sync::LazyLock;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use brain_server::kernel_proof::{self, ProofKey};

#[allow(dead_code)]
#[path = "common/signed_app.rs"]
mod signed_app;
use signed_app::build_server;

// Known answers: the key counts up from 00, the nonce goes down from f0.
static KEY: LazyLock<&str> = LazyLock::new(|| counted(0));
static NONCE: LazyLock<&str> = LazyLock::new(|| {
    let bytes = (0..32_u8).map(|i| format!("{:02x}", 0xf0 - 0x0f * (i % 16)));
    bytes.collect::<String>().leak()
});
const PROOF_8765: &str = "6a3312650789e0e4ed3e1ed3c62213115466aba32f245793930f0cc6afc94fa6";
const PROOF_8766: &str = "d335f17f85f708b4154f35087d6b092ef49e1733564b57b6d7df044d2fd47f75";

fn counted(first: u8) -> &'static str {
    let bytes = (0..32).map(|i| format!("{:02x}", first + i));
    bytes.collect::<String>().leak()
}

async fn exchange(client: &mut tokio::net::TcpStream, addr: SocketAddr, path: &str) -> String {
    let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n\r\n");
    client.write_all(request.as_bytes()).await.expect("request");
    let mut seen = Vec::new();
    loop {
        let mut byte = [0_u8; 1];
        assert_eq!(client.read(&mut byte).await.expect("read"), 1, "{path}");
        seen.push(byte[0]);
        if seen.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let head = String::from_utf8(seen).expect("head");
    let length: usize = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())?
        })
        .expect("the answer states its length");
    let mut body = vec![0_u8; length];
    client.read_exact(&mut body).await.expect("body");
    format!("{head}{}", String::from_utf8(body).expect("text"))
}

#[test]
fn a_proof_is_bound_to_the_key_the_port_and_the_nonce() {
    let key = ProofKey::parse(*KEY).expect("key");
    assert_eq!(key.answer(8765, *NONCE).as_deref(), Some(PROOF_8765));
    assert_eq!(key.answer(8766, *NONCE).as_deref(), Some(PROOF_8766));
    let other = ProofKey::parse(&KEY.replace('0', "a")).expect("key");
    assert_ne!(other.answer(8765, *NONCE).as_deref(), Some(PROOF_8765));
}

#[test]
fn only_a_whole_nonce_is_answered() {
    let key = ProofKey::parse(*KEY).expect("key");
    for nonce in [
        &NONCE[..0],
        &NONCE[1..],
        &format!("{}0", *NONCE),
        &NONCE.to_uppercase(),
        &NONCE.replace('f', "g"),
        &format!("{}\n", &NONCE[1..]),
    ] {
        assert_eq!(key.answer(8765, nonce), None, "{nonce:?}");
    }
}

#[test]
fn a_key_file_must_be_private_and_long_enough_and_is_never_printed() {
    let dir = tempfile::TempDir::new().expect("dir");
    let path = dir.path().join("proof-key");
    let write = |text: &str, mode: u32| {
        std::fs::write(&path, text).expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("mode");
    };
    assert!(kernel_proof::read_key(&path).is_err(), "missing");
    write(&format!("{}\n", *KEY), 0o644);
    let wide = kernel_proof::read_key(&path).expect_err("a wide file");
    assert!(!wide.contains(*KEY), "{wide}");
    write("short\n", 0o600);
    let short = kernel_proof::read_key(&path).expect_err("a short key");
    assert!(!short.contains("short\n"), "{short}");
    write(&format!("{}\n", *KEY), 0o600);
    let key = kernel_proof::read_key(&path).expect("a private file");
    assert_eq!(key.answer(8765, *NONCE).as_deref(), Some(PROOF_8765));
    assert!(!format!("{key:?}").contains(*KEY));
}

#[tokio::test]
async fn the_route_answers_without_a_bearer_and_leaves_the_connection_open() {
    let srv = build_server();
    let app = brain_server::server::router::app(srv.state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    let mut client = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let path = format!("/proof?nonce={}", *NONCE);

    let keyless = exchange(&mut client, addr, &path).await;
    assert!(keyless.starts_with("HTTP/1.1 404"), "{keyless}");
    assert!(keyless.contains("proof_unavailable"), "{keyless}");

    kernel_proof::hold(ProofKey::parse(*KEY).expect("key"), addr.port());
    let proven = exchange(&mut client, addr, &path).await;
    assert!(proven.starts_with("HTTP/1.1 200"), "{proven}");
    let expected = ProofKey::parse(*KEY)
        .expect("key")
        .answer(addr.port(), *NONCE)
        .expect("proof");
    assert!(
        proven.ends_with(&format!("{{\"proof\":\"{expected}\"}}")),
        "{proven}"
    );
    assert!(!proven.contains(*KEY));

    for bad in ["/proof", "/proof?nonce=", "/proof?nonce=zz"] {
        let refused = exchange(&mut client, addr, bad).await;
        assert!(refused.starts_with("HTTP/1.1 400"), "{bad}: {refused}");
        assert!(refused.contains("proof_nonce_invalid"), "{refused}");
    }

    let gated = exchange(&mut client, addr, "/stats").await;
    assert!(gated.starts_with("HTTP/1.1 401"), "{gated}");
}

#[tokio::test]
async fn proofs_are_limited_on_their_own_and_take_nothing_from_other_requests() {
    use axum::http::StatusCode;
    use axum::{Router, body::Body, http::Request, middleware, routing::get};
    use brain_server::{http_limit::RateLimiter, server::router::rate_limit_middleware};
    use tower::ServiceExt;

    let app = Router::new()
        .route("/proof", get(|| async {}))
        .route("/stats", get(|| async {}))
        .layer(middleware::from_fn_with_state(
            std::sync::Arc::new(RateLimiter::new()),
            rate_limit_middleware,
        ));
    let ask = |path: &'static str| {
        let app = app.clone();
        async move {
            let request = Request::get(path).body(Body::empty()).expect("request");
            app.oneshot(request).await.expect("answer").status()
        }
    };
    for path in ["/proof?nonce=1", "/stats"] {
        for at in 0..10_000 {
            assert_eq!(ask(path).await, StatusCode::OK, "{path} {at}");
        }
        assert_eq!(ask(path).await, StatusCode::TOO_MANY_REQUESTS, "{path}");
    }
}
