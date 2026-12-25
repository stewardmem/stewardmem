//! What a program the server starts may see of the server's environment.
//!
//! The server's own environment holds bearer tokens, signing keys and store
//! paths. A child is started with an empty environment and handed names: the
//! ones every program needs ([`BASE`]) and the ones its own protocol
//! documents. A name nobody listed does not arrive.

use std::ffi::OsString;

/// What any program needs to find its libraries, its caches and a place for
/// temporary files, and to know the language of the text it reads.
const BASE: [&str; 9] = [
    "PATH", "HOME", "TMPDIR", "USER", "LOGNAME", "LANG", "LC_ALL", "LC_CTYPE", "TZ",
];

/// The environment for a child that also reads `named`.
pub(crate) fn handed(named: &[&str]) -> Vec<(OsString, OsString)> {
    BASE.iter()
        .chain(named)
        .filter_map(|name| Some((OsString::from(name), std::env::var_os(name)?)))
        .collect()
}
