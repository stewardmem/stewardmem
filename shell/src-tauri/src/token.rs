//! III-2 — the bearer's persistent home.
//!
//! READ ORDER, in one place: login keychain (service `com.stewardmem.shell/token`,
//! account `default`) → the shell's OWN `BRAIN_SHELL_TOKEN` → absent. The
//! kernel's `AUTH_TOKEN`/`BRAIN_TOKEN`/`BRAIN_TOKEN_FILE` are NEVER read here:
//! those name the operator's kernel credential, and copying one into the
//! webview would cross the boundary this shell keeps.
//!
//! The store is injected as `&CredentialStore`; every pin drives the mock.
//! No test constructs the Apple store or touches the login keychain.

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
#[cfg(not(feature = "mas"))]
use std::time::SystemTime;

use keyring_core::{CredentialStore, Error as KeyringError};
use sha2::{Digest, Sha256};

// The store edition keeps its OWN entry. Sharing the direct edition's entry
// let a sandboxed store app read the token the direct edition's self-heal
// adopted from an operator kernel, and attach to that kernel's data
// (measured 2026-12-14). A separate entry means a kernel the store app did
// not start never accepts its bearer.
#[cfg(not(feature = "mas"))]
pub(crate) const SERVICE: &str = "com.stewardmem.shell/token";
#[cfg(feature = "mas")]
pub(crate) const SERVICE: &str = "com.stewardmem.shell.mas/token";
// A copy of another kernel's token, stored by one 2026-12-16 build that could
// connect to it. The store edition uses only its own kernel, so the copy is
// deleted at start and never read.
#[cfg(feature = "mas")]
const RETIRED_LINK_SERVICE: &str = "com.stewardmem.shell.mas/linked-kernel-token";
pub(crate) const ACCOUNT: &str = "default";
pub(crate) const MAX_TOKEN_CHARS: usize = 4096;
pub(crate) const SET_FILE: &str = "token-v1.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenError {
    Empty,
    TooLong,
    Unavailable,
    ReadFailed,
    WriteFailed,
    ClearFailed,
    FromPage,
    NoteFailed,
}

impl TokenError {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Empty => "token_empty",
            Self::TooLong => "token_too_long",
            Self::Unavailable => "keychain_unavailable",
            Self::ReadFailed => "keychain_read_failed",
            Self::WriteFailed => "keychain_write_failed",
            Self::ClearFailed => "keychain_clear_failed",
            Self::FromPage => "token_from_page_refused",
            Self::NoteFailed => "token_note_failed",
        }
    }
}

#[cfg(target_os = "macos")]
fn platform_store() -> Result<std::sync::Arc<CredentialStore>, KeyringError> {
    let store = apple_native_keyring_store::keychain::Store::new()?;
    Ok(store)
}

#[cfg(not(target_os = "macos"))]
fn platform_store() -> Result<std::sync::Arc<CredentialStore>, KeyringError> {
    Err(KeyringError::NotSupportedByStore(
        "the login keychain is macOS-only".to_string(),
    ))
}

pub(crate) fn read_from(store: &CredentialStore) -> Result<Option<String>, TokenError> {
    let entry = store
        .build(SERVICE, ACCOUNT, None)
        .map_err(|_| TokenError::ReadFailed)?;
    match entry.get_password() {
        Ok(token) => Ok(Some(token)),
        Err(KeyringError::NoEntry) => Ok(None),
        Err(_) => Err(TokenError::ReadFailed),
    }
}

pub(crate) fn write_to(store: &CredentialStore, token: &str) -> Result<(), TokenError> {
    let entry = store
        .build(SERVICE, ACCOUNT, None)
        .map_err(|_| TokenError::WriteFailed)?;
    entry
        .set_password(token)
        .map_err(|_| TokenError::WriteFailed)
}

pub(crate) fn clear_from(store: &CredentialStore) -> Result<(), TokenError> {
    clear_entry(store, SERVICE)
}

fn clear_entry(store: &CredentialStore, service: &str) -> Result<(), TokenError> {
    let entry = store
        .build(service, ACCOUNT, None)
        .map_err(|_| TokenError::ClearFailed)?;
    // Clearing an ABSENT item is success (nothing to clear); every other
    // failure is the caller's to see.
    match entry.delete_credential() {
        Ok(()) => Ok(()),
        Err(KeyringError::NoEntry) => Ok(()),
        Err(_) => Err(TokenError::ClearFailed),
    }
}

pub(crate) fn from_page(channel: &str, token: String) -> Result<String, TokenError> {
    if channel == "mas" {
        return Err(TokenError::FromPage);
    }
    normalize(token)
}

fn mark_of(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .take(4)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn note_set(config: &Path, token: &str) -> Result<(), TokenError> {
    let told = serde_json::json!({ "set": mark_of(token) }).to_string();
    crate::mirror::place(config, SET_FILE, told.as_bytes(), 0o600)
        .map(drop)
        .map_err(|_| TokenError::NoteFailed)
}

pub(crate) fn set_by_person(config: &Path, token: Option<&str>) -> bool {
    let noted = std::fs::read_to_string(config.join(SET_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
    noted
        .zip(token)
        .is_some_and(|(noted, token)| noted["set"] == mark_of(token))
}

#[cfg(not(feature = "mas"))]
pub(crate) fn saved_at(config: &Path, token: Option<&str>) -> Option<SystemTime> {
    set_by_person(config, token)
        .then(|| std::fs::metadata(config.join(SET_FILE)).and_then(|note| note.modified()))
        .and_then(Result::ok)
}

static TURN: Mutex<()> = Mutex::new(());

pub(crate) fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn normalize(token: String) -> Result<String, TokenError> {
    let token = token.trim();
    if token.is_empty() {
        return Err(TokenError::Empty);
    }
    if token.chars().count() > MAX_TOKEN_CHARS {
        return Err(TokenError::TooLong);
    }
    Ok(token.to_string())
}

/// keychain → env → absent. Both sources pass the SAME trim/bound; `Err` is a
/// fall-through, never a hard stop.
pub(crate) fn resolve(
    stored: Result<Option<String>, TokenError>,
    env: Option<String>,
) -> Option<String> {
    stored
        .ok()
        .flatten()
        .and_then(|t| normalize(t).ok())
        .or_else(|| env.and_then(|t| normalize(t).ok()))
}

pub(crate) fn read_platform() -> Result<Option<String>, TokenError> {
    let store = platform_store().map_err(|_| TokenError::Unavailable)?;
    read_from(store.as_ref())
}

pub(crate) fn write_platform(token: &str) -> Result<(), TokenError> {
    let store = platform_store().map_err(|_| TokenError::Unavailable)?;
    write_to(store.as_ref(), token)
}

pub(crate) fn clear_platform() -> Result<(), TokenError> {
    let store = platform_store().map_err(|_| TokenError::Unavailable)?;
    clear_from(store.as_ref())
}

#[cfg(feature = "mas")]
pub(crate) fn clear_retired_link() -> Result<(), TokenError> {
    let store = platform_store().map_err(|_| TokenError::Unavailable)?;
    clear_entry(store.as_ref(), RETIRED_LINK_SERVICE)
}

pub(crate) fn resolve_platform(env: Option<String>) -> Option<String> {
    resolve(read_platform(), env)
}
