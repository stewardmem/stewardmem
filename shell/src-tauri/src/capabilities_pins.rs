use brain_shell_native::{Capabilities, NativeError};
use serde_json::json;

use super::capabilities::{CapabilitiesRefusal, at_least_27_3, platform_capabilities};
use super::resident::resident_default;

fn kit(live_activities: bool, needs_macos_27_3: bool) -> Result<Capabilities, NativeError> {
    Ok(Capabilities {
        live_activities,
        needs_macos_27_3,
    })
}

#[test]
fn the_kit_has_the_last_word_over_the_version() {
    let flags = |answer| {
        let told = platform_capabilities("27.3", "direct", answer, None);
        (told.live_activities, told.siri)
    };
    assert_eq!(flags(kit(true, false)), (true, true));
    assert_eq!(flags(kit(false, false)), (false, true));
    assert_eq!(flags(kit(false, true)), (false, false));
    assert_eq!(flags(kit(true, true)), (false, false));
    assert_eq!(flags(Err("native_unavailable".into())), (false, false));
}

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
        let told = platform_capabilities(version, "direct", kit(true, false), None);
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
        let told = platform_capabilities(version, "direct", kit(true, false), None);
        assert!(!told.live_activities && !told.siri, "{version:?}");
        assert_eq!(told.os_version, "os_version_unreadable", "{version:?}");
    }
}

#[test]
fn the_answer_has_six_fields_and_nothing_else() {
    let told = serde_json::to_value(platform_capabilities("27.3", "mas", kit(true, false), None))
        .expect("json");
    assert_eq!(
        told,
        json!({
            "os_version": "27.3",
            "build_channel": "mas",
            "live_activities": true,
            "siri": true,
            "resident_default": true,
            "spotlight": null,
        })
    );
    let full = platform_capabilities("27.3", "mas", kit(true, false), Some("spotlight_quota"));
    assert_eq!(full.spotlight, Some("spotlight_quota"));
}

#[test]
fn the_resident_default_is_the_resident_modules_for_each_channel() {
    for channel in ["mas", "direct"] {
        let told = platform_capabilities("27.3", channel, kit(true, false), None);
        assert_eq!(
            told.resident_default,
            resident_default(channel),
            "{channel}"
        );
        assert!(told.resident_default, "{channel}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn the_command_reads_this_mac() {
    let told = super::capabilities::read_platform_capabilities("direct", None);
    assert_ne!(told.os_version, "os_version_unreadable");
    assert!(
        at_least_27_3(&told.os_version).is_ok(),
        "{}",
        told.os_version
    );
}

#[test]
fn the_permission_receipt_is_served_as_it_stands() {
    let file: serde_json::Value =
        serde_json::from_str(include_str!("../privacy/permission-receipt.json")).expect("receipt");
    let served = super::capabilities::permission_receipt();
    assert_eq!(served, file);
    assert_eq!(served["schema"], 1);
    assert!(
        served["rows"]
            .as_array()
            .is_some_and(|rows| rows.len() >= 7)
    );
}
