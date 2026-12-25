use std::path::PathBuf;

use tauri::AppHandle;

use crate::deep_link::{self, DeepLink};
use crate::resident;

pub fn argv_to_deep_link(args: &[String]) -> Option<DeepLink> {
    args.iter().find_map(|arg| deep_link::parse(arg).ok())
}

pub fn socket_is_ours(owner: Option<u32>, me: u32) -> bool {
    owner.is_none_or(|owner| owner == me)
}

pub fn socket_path(identifier: &str) -> PathBuf {
    PathBuf::from(format!(
        "/tmp/{}_si.sock",
        identifier.replace(['.', '-'], "_")
    ))
}

pub fn may_register(identifier: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    let me = rustix::process::getuid().as_raw();
    std::fs::symlink_metadata(socket_path(identifier)).map_or_else(
        |error| error.kind() == std::io::ErrorKind::NotFound,
        |meta| socket_is_ours(Some(meta.uid()), me),
    )
}

pub fn hand_over(app: &AppHandle, args: Vec<String>, _cwd: String) {
    argv_to_deep_link(&args).map_or_else(
        || resident::show_main(app),
        |link| deep_link::hold(app, link),
    );
}
