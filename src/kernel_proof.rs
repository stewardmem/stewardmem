use std::path::Path;
use std::sync::OnceLock;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::secret_file::read_owner_only_token;

const LABEL: &str = "brain-kernel-proof-v1";
const MIN_KEY_CHARS: usize = 32;
const NONCE_CHARS: usize = 64;

pub struct ProofKey(Hmac<Sha256>);

impl std::fmt::Debug for ProofKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProofKey([redacted])")
    }
}

impl ProofKey {
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() < MIN_KEY_CHARS {
            return None;
        }
        Hmac::new_from_slice(text.as_bytes()).ok().map(ProofKey)
    }

    pub fn answer(&self, port: u16, nonce: &str) -> Option<String> {
        let whole = nonce.len() == NONCE_CHARS
            && nonce
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        whole.then(|| {
            let mut mac = self.0.clone();
            mac.update(format!("{LABEL}\n{port}\n{nonce}").as_bytes());
            hex::encode(mac.finalize().into_bytes())
        })
    }
}

impl ProofKey {
    pub fn proven(&self, port: u16, ask: impl FnOnce(&str) -> Option<String>) -> bool {
        let nonce = hex::encode(rand::random::<[u8; 32]>());
        let Some((expected, told)) = self.answer(port, &nonce).zip(ask(&nonce)) else {
            return false;
        };
        crate::server::bootstrap::ct_eq(expected.as_bytes(), told.as_bytes())
    }
}

pub fn read_key(path: &Path) -> Result<ProofKey, String> {
    let text = read_owner_only_token(path)?;
    ProofKey::parse(&text).ok_or_else(|| {
        format!(
            "the proof key in {} is shorter than {MIN_KEY_CHARS} characters",
            path.display()
        )
    })
}

pub fn configured() -> Result<Option<ProofKey>, String> {
    crate::config::proof_key_file()
        .map(|path| read_key(&path))
        .transpose()
        .map_err(|error| format!("BRAIN_PROOF_KEY_FILE: {error}"))
}

struct Held {
    key: ProofKey,
    port: u16,
}

static HELD: OnceLock<Held> = OnceLock::new();

pub fn hold(key: ProofKey, port: u16) {
    HELD.get_or_init(|| Held { key, port });
}

pub enum Unproven {
    NoKey,
    BadNonce,
}

pub fn answer(nonce: &str) -> Result<String, Unproven> {
    let held = HELD.get().ok_or(Unproven::NoKey)?;
    held.key.answer(held.port, nonce).ok_or(Unproven::BadNonce)
}
