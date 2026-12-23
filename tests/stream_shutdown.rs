use std::net::SocketAddr;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[allow(dead_code)]
#[path = "common/signed_app.rs"]
mod signed_app;
use signed_app::{build_server, person_token};

async fn opened(addr: SocketAddr, token: &str, path: &str) -> tokio::net::TcpStream {
    let mut client = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nAccept: text/event-stream\r\n\r\n"
    );
    client.write_all(request.as_bytes()).await.expect("request");
    let mut seen = Vec::new();
    let mut chunk = [0_u8; 4096];
    while !String::from_utf8_lossy(&seen).contains("event: pending") {
        let read = tokio::time::timeout(Duration::from_secs(20), client.read(&mut chunk))
            .await
            .expect("the stream answers in time")
            .expect("read");
        assert!(read > 0, "{path} closed before its first event");
        seen.extend_from_slice(&chunk[..read]);
    }
    assert!(
        String::from_utf8_lossy(&seen).starts_with("HTTP/1.1 200"),
        "{path}"
    );
    client
}

/// A stream held open by the app (the job stream, the records mirror's
/// subscription, the alert feed) used to keep the kernel's graceful shutdown
/// waiting until launchd sent SIGKILL, so the WAL checkpoint after the drain
/// never ran. Once shutdown is announced every stream ends and the server
/// finishes at once. One test holds all three: the announcement is
/// process-wide.
#[tokio::test]
async fn open_streams_end_when_shutdown_is_announced() {
    let srv = build_server();
    let token = person_token(&srv, "ada");
    let app = brain_server::server::router::app(srv.state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (signal, signalled) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(brain_server::server::shutdown::announced(async {
            signalled.await.ok();
        }))
        .await
    });

    let mut clients = Vec::new();
    for path in ["/jobs/events", "/ump/subscribe", "/events"] {
        clients.push((path, opened(addr, &token, path).await));
    }

    let announced_at = Instant::now();
    signal.send(()).expect("signal");
    let finished = tokio::time::timeout(Duration::from_secs(3), server).await;
    assert!(
        finished.is_ok(),
        "the server was still draining an open stream after 3 s"
    );
    assert!(announced_at.elapsed() < Duration::from_secs(3));
    for (path, mut client) in clients {
        let mut rest = Vec::new();
        let closed =
            tokio::time::timeout(Duration::from_secs(3), client.read_to_end(&mut rest)).await;
        assert!(closed.is_ok(), "{path} did not end");
    }
}
