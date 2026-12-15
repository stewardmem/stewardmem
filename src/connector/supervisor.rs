//! Connector process spawn helper.
//!
//! Scope is narrow: spawn a connector binary once, return the handle.
//! The full restart-with-backoff loop lands when the server starts
//! auto-launching registered connectors on boot. For now only the testable
//! primitives (`spawn_once`, `next_backoff`) are needed, so the restart
//! loop has its building blocks.
//!
//! The primitives are intentionally not called from the server runtime —
//! `#![allow(dead_code)]` in `mod.rs` covers the warning until `supervise`
//! is wired into the boot path.
//!
//! `ponytail:` ceilings:
//! - **No jitter** on the backoff schedule. Single local supervisor, no
//!   thundering-herd risk. Revisit if we ever run >3 concurrent connectors.
//! - **`kill_on_drop(true)`** instead of an explicit shutdown channel. When
//!   the supervisor task is dropped on server shutdown, the child is SIGKILLed
//!   by the OS. Drain lands when `brain disconnect` is wired.
//! - **`spawn_once` returns a `Child`**, not a wrapped handle. Callers compose
//!   their own loops; the current scope stays free of concurrency-control
//!   plumbing.

use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::process::{Child, Command};

use super::ConnectorManifest;

/// Maximum backoff between restart attempts. 60s matches the planned ceiling.
pub const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// Compute the backoff before the next restart attempt. Pure exponential
/// (`2^attempt` seconds) capped at `MAX_BACKOFF`. `attempt` is 0-indexed: the
/// first restart waits 1s, then 2s, 4s, 8s, 16s, 32s, then 60s forever.
///
/// `ponytail:` no jitter — single local supervisor, no herd risk. Add when we
/// run >3 concurrent connectors.
pub fn next_backoff(attempt: u32) -> Duration {
    // saturating on overflow: once 2^attempt exceeds 60s we cap anyway, so a
    // saturating_or u64 overflow at attempt >= 64 is irrelevant (we cap first).
    let secs = 1_u64
        .checked_shl(attempt)
        .unwrap_or(u64::MAX)
        .min(MAX_BACKOFF.as_secs());
    Duration::from_secs(secs)
}

/// Spawn one instance of the connector binary. Does NOT supervise — callers
/// composing their own restart loop use this; otherwise prefer the future
/// `supervise` wrapper.
///
/// The child inherits the parent's environment (so `BRAIN_TOKEN_FILE` etc.
/// propagate automatically) and gets its stdout/stderr piped for log capture.
/// `config_path` and `checkpoint_path` are forwarded as `--config` /
/// `--checkpoint` argv (the connector-binary contract; see `mod.rs`).
pub async fn spawn_once(
    manifest: &ConnectorManifest,
    config_path: &str,
    checkpoint_path: &str,
) -> Result<Child> {
    command(manifest, config_path, checkpoint_path)
        .spawn()
        .with_context(|| format!("failed to spawn connector binary {}", manifest.binary))
}

fn command(manifest: &ConnectorManifest, config_path: &str, checkpoint_path: &str) -> Command {
    let mut cmd = Command::new(&manifest.binary);
    cmd.arg("--config").arg(config_path);
    cmd.arg("--checkpoint").arg(checkpoint_path);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    // kill_on_drop ensures the child is reaped if the supervisor task is
    // dropped (e.g. on server shutdown) before wait() returns. Crude but
    // correct for now; drain lands later.
    cmd.kill_on_drop(true);
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_next_backoff_is_exponential_and_capped() {
        // 1, 2, 4, 8, 16, 32, 60, 60, 60, ...
        assert_eq!(next_backoff(0), Duration::from_secs(1));
        assert_eq!(next_backoff(1), Duration::from_secs(2));
        assert_eq!(next_backoff(2), Duration::from_secs(4));
        assert_eq!(next_backoff(3), Duration::from_secs(8));
        assert_eq!(next_backoff(4), Duration::from_secs(16));
        assert_eq!(next_backoff(5), Duration::from_secs(32));
        assert_eq!(next_backoff(6), MAX_BACKOFF); // 64 capped to 60
        assert_eq!(next_backoff(100), MAX_BACKOFF);
    }

    const STUB_TOKEN: &str = "stub-connector-test-token";

    fn read_request(stream: &mut std::net::TcpStream) -> String {
        use std::io::Read;
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let mut raw = Vec::new();
        let mut buf = [0_u8; 4096];
        loop {
            let n = stream.read(&mut buf).expect("read request");
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&raw);
            if let Some(end) = text.find("\r\n\r\n") {
                let length = text[..end]
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
                if raw.len() >= end + 4 + length {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&raw).into_owned()
    }

    #[tokio::test]
    async fn the_stub_connector_ingests_once_against_a_test_listener_and_exits_zero() {
        let Some(bin) = std::env::current_dir()
            .ok()
            .map(|d| d.join("target/debug/brain-connector-stub"))
            .filter(|p| p.exists())
        else {
            eprintln!("skipping spawn test (stub binary not built)");
            return;
        };
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let responder = std::thread::spawn(move || {
            use std::io::Write;
            let (mut stream, _) = listener.accept().expect("accept");
            let request = read_request(&mut stream);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .expect("respond");
            request
        });

        let tmp = tempfile::tempdir().expect("tempdir");
        let config_path = tmp.path().join("config.json");
        std::fs::write(&config_path, "{}").expect("config");
        let checkpoint_path = tmp.path().join("checkpoint.db");
        let mut manifest = ConnectorManifest::stub();
        manifest.binary = bin.to_string_lossy().into_owned();

        let mut cmd = command(
            &manifest,
            config_path.to_str().expect("utf8 config path"),
            checkpoint_path.to_str().expect("utf8 checkpoint path"),
        );
        cmd.env_clear()
            .env("BRAIN_URL", &base)
            .env("BRAIN_TOKEN", STUB_TOKEN)
            .env("HOME", tmp.path());
        let status = cmd.spawn().expect("spawn stub").wait().await.expect("wait");
        assert!(
            status.success(),
            "stub connector should exit 0, got {status:?}"
        );

        let request = responder.join().expect("responder");
        assert!(
            request.starts_with("POST /ingest/markdown "),
            "the stub posts its one document to the test listener, got {request:?}"
        );
        assert!(
            request.contains(&format!("Bearer {STUB_TOKEN}")),
            "the stub sends the test token, never an operator token"
        );
    }
}
