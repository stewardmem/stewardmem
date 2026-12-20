use std::process::Command;

const MAX_VERSION_BYTES: usize = 32;
const UNREADABLE: &str = "os_version_unreadable";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapabilitiesRefusal {
    OsVersionUnreadable,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct PlatformCapabilities {
    pub os_version: String,
    pub build_channel: &'static str,
    pub live_activities: bool,
    pub siri: bool,
}

pub fn at_least_27_3(version: &str) -> Result<bool, CapabilitiesRefusal> {
    let unreadable = CapabilitiesRefusal::OsVersionUnreadable;
    let digits_and_dots = version.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    if version.len() > MAX_VERSION_BYTES || !digits_and_dots {
        return Err(unreadable);
    }
    let parts: Result<Vec<u16>, _> = version.splitn(4, '.').map(str::parse).collect();
    match parts.map_err(|_| unreadable)?.as_slice() {
        [major, minor] | [major, minor, _] => Ok((*major, *minor) >= (27, 3)),
        _ => Err(unreadable),
    }
}

pub fn platform_capabilities(version: &str, channel: &'static str) -> PlatformCapabilities {
    let read = at_least_27_3(version);
    let held = read == Ok(true);
    PlatformCapabilities {
        os_version: read.map_or(UNREADABLE, |_| version).to_owned(),
        build_channel: channel,
        live_activities: held,
        siri: held,
    }
}

pub fn read_platform_capabilities(channel: &'static str) -> PlatformCapabilities {
    let told = Command::new("/usr/bin/sw_vers")
        .arg("-productVersion")
        .output();
    let version = told.map(|out| String::from_utf8_lossy(&out.stdout).into_owned());
    platform_capabilities(version.unwrap_or_default().trim(), channel)
}
