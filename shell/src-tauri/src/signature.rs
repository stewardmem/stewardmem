use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use brain_shell_native::{NativeError, Signature, signature_check};
use serde::Serialize;

use crate::sidecar::SIDECAR_NAME;
use crate::talk::HELPER;

pub type Vouch = fn(&Path) -> Result<(), Refusal>;
type Check<'a> = &'a dyn Fn(&str, &str) -> Result<Signature, NativeError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Missing,
    Mismatch { artifact: &'static str },
    Unreadable { artifact: &'static str },
}

impl Refusal {
    pub fn code(self, missing: &'static str) -> &'static str {
        match self {
            Self::Missing => missing,
            Self::Mismatch { .. } => "sidecar_signature_mismatch",
            Self::Unreadable { .. } => "sidecar_signature_unreadable",
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => write!(f, "a bundled program is missing; install the app again"),
            Self::Mismatch { artifact } => write!(
                f,
                "the bundled program {artifact} does not carry this app's signature; install the app again"
            ),
            Self::Unreadable { artifact } => write!(
                f,
                "macOS could not check the signature of the bundled program {artifact}; install the app again"
            ),
        }
    }
}

pub(crate) struct Program {
    pub name: &'static str,
    pub place: &'static str,
    pub signed: &'static str,
}

const fn beside(name: &'static str) -> Program {
    Program {
        name,
        place: name,
        signed: name,
    }
}

pub(crate) const PROGRAMS: &[Program] = &[
    beside(SIDECAR_NAME),
    beside(HELPER),
    beside("shell-vision"),
    #[cfg(not(feature = "mas"))]
    beside("brain-afm"),
    #[cfg(not(feature = "mas"))]
    beside("gjc"),
    #[cfg(feature = "mas")]
    Program {
        name: "brain-afm",
        place: "../Helpers/brain-afm.app/Contents/MacOS/brain-afm",
        signed: "com.stewardmem.shell.mas.afm",
    },
];

fn asked(path: &Path, signed: &str, check: Check<'_>) -> Result<Signature, NativeError> {
    path.to_str()
        .map_or(Ok(Signature::Unreadable), |path| check(path, signed))
}

pub(crate) fn judged(
    artifact: &'static str,
    answer: Result<Signature, NativeError>,
) -> Result<(), Refusal> {
    match answer {
        Ok(Signature::Valid | Signature::NoTeam) => Ok(()),
        Ok(Signature::Wrong) => Err(Refusal::Mismatch { artifact }),
        Err(error) if error.code == "unsupported_platform" => Ok(()),
        Ok(Signature::Unreadable) | Err(_) => Err(Refusal::Unreadable { artifact }),
    }
}

pub(crate) fn once(
    used: &Mutex<Vec<&'static str>>,
    name: &'static str,
    check: impl FnOnce() -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let mut used = used.lock().unwrap_or_else(PoisonError::into_inner);
    if !used.contains(&name) {
        check()?;
        used.push(name);
    }
    Ok(())
}

pub fn kernel(path: &Path) -> Result<(), Refusal> {
    judged(SIDECAR_NAME, asked(path, SIDECAR_NAME, &signature_check))
}

fn folder() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()?
        .parent()
        .map(Path::to_path_buf)
}

pub fn program(name: &str) -> Result<PathBuf, Refusal> {
    static USED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let (program, path) = PROGRAMS
        .iter()
        .find(|program| program.name == name)
        .zip(folder())
        .map(|(program, folder)| (program, folder.join(program.place)))
        .filter(|(_, path)| path.is_file())
        .ok_or(Refusal::Missing)?;
    once(&USED, program.name, || {
        judged(program.name, asked(&path, program.signed, &signature_check))
    })?;
    Ok(path)
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Refused {
    pub program: &'static str,
    pub code: &'static str,
}

pub(crate) fn refused_in(folder: &Path, check: Check<'_>) -> Vec<Refused> {
    PROGRAMS
        .iter()
        .map(|program| (program, folder.join(program.place)))
        .filter(|(_, path)| path.is_file())
        .filter_map(|(program, path)| {
            let refusal = judged(program.name, asked(&path, program.signed, check)).err()?;
            Some(Refused {
                program: program.name,
                code: refusal.code("missingSidecar"),
            })
        })
        .collect()
}

#[tauri::command]
pub async fn programs_refused() -> Result<Vec<Refused>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        folder().map_or_else(Vec::new, |folder| refused_in(&folder, &signature_check))
    })
    .await
    .map_err(|error| format!("programs_refused task failed: {error}"))
}
