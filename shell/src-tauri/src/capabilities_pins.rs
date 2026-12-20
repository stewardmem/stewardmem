use serde_json::json;

use super::capabilities::{CapabilitiesRefusal, at_least_27_3, platform_capabilities};

#[test]
fn both_capabilities_arrive_with_27_3() {
    for (version, held) in [
        ("27.3", true),
        ("27.3.1", true),
        ("27.4", true),
        ("27.10", true),
        ("28.0", true),
        ("27.2.1", false),
        ("27.0", false),
        ("26.0", false),
        ("26.9", false),
        ("10.15", false),
    ] {
        assert_eq!(at_least_27_3(version), Ok(held), "{version}");
        let told = platform_capabilities(version, "direct");
        assert_eq!((told.live_activities, told.siri), (held, held), "{version}");
        assert_eq!(told.os_version, version);
    }
}

#[test]
fn a_version_it_cannot_read_is_no_capability() {
    let long = format!("27.3.{}", "1".repeat(40));
    for version in [
        "",
        "twenty",
        "27",
        "27.",
        ".3",
        "27.x",
        "27.3.1.4",
        "+27.3",
        "27.3 ",
        "-1.3",
        "99999999999.3",
        &long,
    ] {
        assert_eq!(
            at_least_27_3(version),
            Err(CapabilitiesRefusal::OsVersionUnreadable),
            "{version:?}"
        );
        let told = platform_capabilities(version, "direct");
        assert!(!told.live_activities && !told.siri, "{version:?}");
        assert_eq!(told.os_version, "os_version_unreadable", "{version:?}");
    }
}

#[test]
fn the_answer_has_four_fields_and_nothing_else() {
    let told = serde_json::to_value(platform_capabilities("27.3", "mas")).expect("json");
    assert_eq!(
        told,
        json!({
            "os_version": "27.3",
            "build_channel": "mas",
            "live_activities": true,
            "siri": true,
        })
    );
}

#[cfg(target_os = "macos")]
#[test]
fn the_command_reads_this_mac() {
    let told = super::capabilities::read_platform_capabilities("direct");
    assert_ne!(told.os_version, "os_version_unreadable");
    assert!(
        at_least_27_3(&told.os_version).is_ok(),
        "{}",
        told.os_version
    );
}
