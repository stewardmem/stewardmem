use crate::admit_external;

const PANE: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy";

#[test]
fn the_privacy_pane_is_the_one_settings_link_admitted() {
    assert_eq!(admit_external(PANE), Ok(()));
    for refused in [
        "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles",
        "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
        "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders",
        "x-apple.systempreferences:com.apple.preference.security",
        "x-apple.systempreferences:com.apple.preference.security?",
        "x-apple.systempreferences:com.apple.preference.security?Privacy&x=1",
        "x-apple.systempreferences:com.apple.preference.security?Privacy#x",
        "x-apple.systempreferences:com.apple.preference.security?privacy",
        "x-apple.systempreferences:com.apple.preference.security?Privacy ",
        " x-apple.systempreferences:com.apple.preference.security?Privacy",
        "X-APPLE.SYSTEMPREFERENCES:com.apple.preference.security?Privacy",
        "x-apple.systempreferences:com.apple.Network-Settings.extension",
        "x-apple.systempreferences:",
    ] {
        let told = admit_external(refused).expect_err(refused);
        assert!(
            told.starts_with("chat_link_scheme_refused"),
            "{refused}: {told}"
        );
    }
}

#[test]
fn the_web_and_mail_schemes_pass_and_every_other_scheme_fails() {
    for url in [
        "https://example.com/",
        "http://127.0.0.1:1/",
        "mailto:someone@example.com",
    ] {
        assert_eq!(admit_external(url), Ok(()), "{url}");
    }
    for url in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "tauri://localhost/",
        "smb://host/share",
        "x-apple.systempreferences-x:com.apple.preference.security?Privacy",
    ] {
        let told = admit_external(url).expect_err(url);
        assert!(
            told.starts_with("chat_link_scheme_refused"),
            "{url}: {told}"
        );
    }
    assert!(admit_external("not a url").is_err_and(|told| told.starts_with("chat_link_invalid")));
}
