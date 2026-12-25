use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use sha2::Sha256;
use tauri::{AppHandle, Manager};

use crate::sidecar::{self, ContractError};

pub const KEY_FILE: &str = "proof-key";
pub const UNPROVEN: &str = "kernel_unproven";
const LABEL: &str = "brain-kernel-proof-v1";
const KEY_CHARS: usize = 64;
const MAX_HEAD_BYTES: usize = 4 * 1024;
const MAX_BODY_BYTES: usize = 256;
const LOOPBACK: &str = "http://127.0.0.1:";
pub const PAGE_WAIT: Duration = Duration::from_secs(3);

fn is_hex(text: &str) -> bool {
    text.len() == KEY_CHARS
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn bytes_of(hex: &str) -> Option<Vec<u8>> {
    is_hex(hex).then(|| {
        hex.as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .filter_map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
            .collect()
    })
}

#[derive(Clone, PartialEq, Eq)]
pub struct ProofKey(String);

impl fmt::Debug for ProofKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProofKey([redacted])")
    }
}

impl ProofKey {
    pub(crate) fn told_to_the_kit(&self) -> &str {
        &self.0
    }

    pub fn parse(text: &str) -> Option<Self> {
        is_hex(text).then(|| ProofKey(text.to_string()))
    }

    pub fn read(root: &Path) -> Option<Self> {
        let path = root.join(KEY_FILE);
        let private = fs::symlink_metadata(&path)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o077 == 0);
        let mut text = String::new();
        private.then_some(())?;
        fs::File::open(&path)
            .ok()?
            .take(KEY_CHARS as u64 + 2)
            .read_to_string(&mut text)
            .ok()?;
        ProofKey::parse(text.trim_end())
    }

    pub fn accepts(&self, port: u16, nonce: &str, proof: &str) -> bool {
        let Some(told) = bytes_of(proof) else {
            return false;
        };
        Hmac::<Sha256>::new_from_slice(self.0.as_bytes()).is_ok_and(|mut mac| {
            mac.update(format!("{LABEL}\n{port}\n{nonce}").as_bytes());
            mac.verify_slice(&told).is_ok()
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyFile {
    Kept,
    Fresh,
}

pub fn prepare_key(root: &Path) -> Result<KeyFile, ContractError> {
    if ProofKey::read(root).is_some() {
        return Ok(KeyFile::Kept);
    }
    let path = root.join(KEY_FILE);
    let refused = |error: std::io::Error| ContractError::Filesystem {
        path: path.display().to_string(),
        reason: error.to_string(),
    };
    fs::create_dir_all(root).map_err(refused)?;
    let fresh = root.join(format!("{KEY_FILE}.{}", std::process::id()));
    match fs::remove_file(&fresh) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(refused(error)),
        _ => {}
    }
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&fresh)
        .and_then(|mut file| {
            let key = sidecar::generate_token()
                .map_err(|_| std::io::Error::other("no random bytes for a key"))?;
            file.write_all(format!("{key}\n").as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&fresh, &path))
        .map_err(refused)?;
    Ok(KeyFile::Fresh)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trust {
    Posture,
    External,
    Keys(Vec<ProofKey>),
}

struct Roots {
    #[cfg(not(feature = "mas"))]
    config: PathBuf,
    #[cfg(not(feature = "mas"))]
    service: PathBuf,
    app: PathBuf,
}

static ROOTS: OnceLock<Roots> = OnceLock::new();

pub fn settle(app: &AppHandle) {
    let Ok(data) = app.path().app_data_dir() else {
        return;
    };
    #[cfg(not(feature = "mas"))]
    let Ok(config) = app.path().app_config_dir() else {
        return;
    };
    ROOTS.get_or_init(|| Roots {
        #[cfg(not(feature = "mas"))]
        config,
        #[cfg(not(feature = "mas"))]
        service: data.join("service"),
        app: data.join("kernel"),
    });
}

impl Trust {
    pub fn of_roots(roots: &[&Path]) -> Self {
        Trust::Keys(
            roots
                .iter()
                .filter_map(|root| ProofKey::read(root))
                .collect(),
        )
    }

    #[cfg(not(feature = "mas"))]
    pub fn in_posture(config: &Path, app: &Path, service: &Path) -> Self {
        if crate::service::load_posture(config).posture == "external" {
            Trust::External
        } else {
            Trust::of_roots(&[app, service])
        }
    }

    pub fn now() -> Self {
        let Some(roots) = ROOTS.get() else {
            return Trust::Keys(Vec::new());
        };
        #[cfg(not(feature = "mas"))]
        return Trust::in_posture(&roots.config, &roots.app, &roots.service);
        #[cfg(feature = "mas")]
        return Trust::of_roots(&[&roots.app]);
    }

    pub fn within(&self, root: &Path) -> Self {
        match self.settled() {
            Trust::External => Trust::External,
            _ => Trust::of_roots(&[root]),
        }
    }

    pub(crate) fn kit_key(&self, root: &Path) -> Option<ProofKey> {
        match self.within(root) {
            Trust::Keys(keys) => keys.into_iter().next(),
            _ => None,
        }
    }

    fn settled(&self) -> Self {
        match self {
            Trust::Posture => Trust::now(),
            settled => settled.clone(),
        }
    }

    fn proven_on(&self, stream: &mut TcpStream, port: u16, wait: Duration) -> bool {
        match self.settled() {
            Trust::External => true,
            Trust::Keys(keys) if !keys.is_empty() => asked(&keys, stream, port, wait).is_some(),
            _ => false,
        }
    }

    pub fn proves(&self, port: u16, wait: Duration) -> bool {
        let settled = self.settled();
        settled == Trust::External
            || TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), wait)
                .is_ok_and(|mut stream| settled.proven_on(&mut stream, port, wait))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Bearer {
    token: String,
    trust: Trust,
}

impl fmt::Debug for Bearer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Bearer([redacted], {:?})", self.trust)
    }
}

impl Bearer {
    pub fn new(token: impl Into<String>, trust: Trust) -> Self {
        Bearer {
            token: token.into(),
            trust,
        }
    }

    pub fn of_the_app(token: impl Into<String>) -> Self {
        Bearer::new(token, Trust::Posture)
    }

    pub fn beside(&self, token: impl Into<String>) -> Self {
        Bearer::new(token, self.trust.clone())
    }

    pub fn within(&self, root: &Path) -> Self {
        Bearer::new(self.token.clone(), self.trust.within(root))
    }

    pub fn shown_on(&self, stream: &mut TcpStream, port: u16, wait: Duration) -> Option<&str> {
        self.trust
            .proven_on(stream, port, wait)
            .then_some(self.token.as_str())
    }
}

#[derive(Deserialize)]
struct Told {
    proof: String,
}

fn asked(keys: &[ProofKey], stream: &mut TcpStream, port: u16, wait: Duration) -> Option<()> {
    let before = (stream.read_timeout().ok()?, stream.write_timeout().ok()?);
    let nonce = sidecar::generate_token().ok()?;
    let request = format!("GET /proof?nonce={nonce} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    stream.set_write_timeout(Some(wait)).ok()?;
    stream.write_all(request.as_bytes()).ok()?;
    let body = answer(stream, Instant::now() + wait)?;
    let told: Told = serde_json::from_slice(&body).ok()?;
    stream.set_read_timeout(before.0).ok()?;
    stream.set_write_timeout(before.1).ok()?;
    keys.iter()
        .any(|key| key.accepts(port, &nonce, &told.proof))
        .then_some(())
}

fn answer(stream: &mut TcpStream, deadline: Instant) -> Option<Vec<u8>> {
    let mut raw = Vec::new();
    let mut more = |raw: &mut Vec<u8>| -> Option<()> {
        let left = deadline.checked_duration_since(Instant::now())?;
        stream
            .set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .ok()?;
        let mut buf = [0_u8; 1024];
        let read = stream.read(&mut buf).ok().filter(|read| *read > 0)?;
        raw.extend_from_slice(&buf[..read]);
        Some(())
    };
    let end = loop {
        if let Some(at) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            break at;
        }
        if raw.len() > MAX_HEAD_BYTES {
            return None;
        }
        more(&mut raw)?;
    };
    let mut body = raw.split_off(end + 4);
    let length = length_of(std::str::from_utf8(&raw).ok()?)?;
    while body.len() < length {
        more(&mut body)?;
    }
    (body.len() == length).then_some(body)
}

fn length_of(head: &str) -> Option<usize> {
    if !head.starts_with("HTTP/1.1 ") || sidecar::response_status(head) != Some(200) {
        return None;
    }
    let mut lengths = head.split("\r\n").filter_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse::<usize>().ok())
    });
    let length = lengths.next()??;
    (lengths.next().is_none() && length <= MAX_BODY_BYTES).then_some(length)
}

pub fn port_of(base: &str) -> Option<u16> {
    base.strip_prefix(LOOPBACK)?
        .parse()
        .ok()
        .filter(|port| *port != 0)
}

pub fn proves_base(trust: &Trust, base: &str, wait: Duration) -> bool {
    trust.settled() == Trust::External || port_of(base).is_some_and(|port| trust.proves(port, wait))
}

pub fn handed(
    token: Option<String>,
    trust: &Trust,
    port: u16,
    wait: Duration,
) -> Result<Option<String>, String> {
    match token {
        Some(_) if !trust.proves(port, wait) => Err(UNPROVEN.to_string()),
        token => Ok(token),
    }
}

pub fn own_token() -> Result<Option<String>, String> {
    let token = crate::token::resolve_platform(std::env::var("BRAIN_SHELL_TOKEN").ok());
    handed(token, &Trust::Posture, sidecar::active_port(), PAGE_WAIT)
}

#[tauri::command]
pub async fn kernel_proven(base: String) -> bool {
    tauri::async_runtime::spawn_blocking(move || proves_base(&Trust::Posture, &base, PAGE_WAIT))
        .await
        .unwrap_or(false)
}
