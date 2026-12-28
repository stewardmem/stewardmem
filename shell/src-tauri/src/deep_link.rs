use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::resident;

pub const SCHEME: &str = "stewardmem";
pub const MAX_LINK_BYTES: usize = 2048;
pub const MAX_TEXT_BYTES: usize = 480;
const MAX_RECORD_DIGITS: usize = 19;
const UUID_BYTES: usize = 36;
const MAX_SECTION_CHARS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeepLink {
    Record { id: String },
    Recall { q: String },
    Job { id: String },
    Settings { section: String },
    Capture { text: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeepLinkRefusal {
    TooLong,
    SchemeRefused,
    HostRefused,
    IdInvalid,
    QueryInvalid,
    QueryTooLong,
    CaptureEmpty,
}

// Only the macOS link handler prints it.
#[cfg(any(target_os = "macos", test))]
impl DeepLinkRefusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::TooLong => "deep_link_too_long",
            Self::SchemeRefused => "deep_link_scheme_refused",
            Self::HostRefused => "deep_link_host_refused",
            Self::IdInvalid => "deep_link_id_invalid",
            Self::QueryInvalid => "deep_link_query_invalid",
            Self::QueryTooLong => "deep_link_query_too_long",
            Self::CaptureEmpty => "deep_link_capture_empty",
        }
    }
}

pub fn parse(link: &str) -> Result<DeepLink, DeepLinkRefusal> {
    if link.len() > MAX_LINK_BYTES {
        return Err(DeepLinkRefusal::TooLong);
    }
    let rest = link
        .split_once("://")
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case(SCHEME))
        .map(|(_, rest)| rest)
        .ok_or(DeepLinkRefusal::SchemeRefused)?;
    let (head, query) = rest
        .split_once('?')
        .map_or((rest, None), |(head, query)| (head, Some(query)));
    if head.contains('@') {
        return Err(DeepLinkRefusal::HostRefused);
    }
    let (host, path) = head
        .split_once('/')
        .map_or((head, None), |(host, path)| (host, Some(path)));
    match host {
        "record" => {
            let id = id_in(path, is_record_id)?;
            no_query(query)?;
            Ok(DeepLink::Record { id })
        }
        "job" => {
            let id = id_in(path, is_uuid)?;
            no_query(query)?;
            Ok(DeepLink::Job { id })
        }
        "settings" => {
            let section = id_in(path, is_section_id)?;
            no_query(query)?;
            Ok(DeepLink::Settings { section })
        }
        "recall" => {
            no_path(path)?;
            let q = text_in(query, "q")?;
            if q.trim().is_empty() {
                return Err(DeepLinkRefusal::QueryInvalid);
            }
            Ok(DeepLink::Recall { q })
        }
        "capture" => {
            no_path(path)?;
            let text = text_in(query, "text")?;
            if text.trim().is_empty() {
                return Err(DeepLinkRefusal::CaptureEmpty);
            }
            Ok(DeepLink::Capture { text })
        }
        _ => Err(DeepLinkRefusal::HostRefused),
    }
}

fn id_in(path: Option<&str>, valid: fn(&str) -> bool) -> Result<String, DeepLinkRefusal> {
    path.filter(|id| valid(id))
        .map(str::to_owned)
        .ok_or(DeepLinkRefusal::IdInvalid)
}

fn is_record_id(id: &str) -> bool {
    (1..=MAX_RECORD_DIGITS).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn is_uuid(id: &str) -> bool {
    id.len() == UUID_BYTES
        && id.bytes().enumerate().all(|(at, b)| match at {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

fn is_section_id(id: &str) -> bool {
    (1..=MAX_SECTION_CHARS).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn no_path(path: Option<&str>) -> Result<(), DeepLinkRefusal> {
    path.map_or(Ok(()), |_| Err(DeepLinkRefusal::IdInvalid))
}

fn no_query(query: Option<&str>) -> Result<(), DeepLinkRefusal> {
    query.map_or(Ok(()), |_| Err(DeepLinkRefusal::QueryInvalid))
}

fn text_in(query: Option<&str>, key: &str) -> Result<String, DeepLinkRefusal> {
    let value = query
        .and_then(|query| query.strip_prefix(key))
        .and_then(|rest| rest.strip_prefix('='))
        .filter(|value| !value.contains('&'))
        .ok_or(DeepLinkRefusal::QueryInvalid)?;
    let text = decode(value)?;
    if text.len() > MAX_TEXT_BYTES {
        return Err(DeepLinkRefusal::QueryTooLong);
    }
    if text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(DeepLinkRefusal::QueryInvalid);
    }
    Ok(text)
}

fn decode(value: &str) -> Result<String, DeepLinkRefusal> {
    let invalid = DeepLinkRefusal::QueryInvalid;
    let mut bytes = Vec::with_capacity(value.len());
    let mut rest = value.bytes();
    while let Some(byte) = rest.next() {
        match byte {
            b'%' => {
                let high = rest.next().and_then(hex).ok_or(invalid)?;
                let low = rest.next().and_then(hex).ok_or(invalid)?;
                bytes.push((high << 4) | low);
            }
            b'+' => bytes.push(b' '),
            b'#' => return Err(invalid),
            0x21..=0x7e => bytes.push(byte),
            _ => return Err(invalid),
        }
    }
    String::from_utf8(bytes).map_err(|_| invalid)
}

fn hex(digit: u8) -> Option<u8> {
    char::from(digit)
        .to_digit(16)
        .and_then(|value| u8::try_from(value).ok())
}

#[derive(Default)]
pub struct PendingLink(Mutex<Option<DeepLink>>);

pub fn hold(app: &AppHandle, link: DeepLink) {
    *app.state::<PendingLink>()
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(link);
    resident::show_main(app);
    if let Err(error) = app.emit_to(resident::MAIN, "deep-link", ()) {
        eprintln!("shell: a link could not reach the page: {error}");
    }
}

#[cfg(target_os = "macos")]
pub fn deliver(app: &AppHandle, links: &[tauri::Url]) {
    for link in links {
        if link.scheme() == "file" {
            match crate::mirror::opened(app, link) {
                Ok(id) => return hold(app, DeepLink::Record { id: id.to_string() }),
                Err(code) => eprintln!("shell: a file was not opened: {code}"),
            }
            continue;
        }
        match parse(link.as_str()) {
            Ok(parsed) => return hold(app, parsed),
            Err(refusal) => eprintln!("shell: a link was refused: {}", refusal.code()),
        }
    }
}

#[tauri::command]
pub fn take_deep_link(pending: tauri::State<'_, PendingLink>) -> Option<DeepLink> {
    pending
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
}
