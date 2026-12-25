use super::deep_link::{DeepLink, DeepLinkRefusal, MAX_LINK_BYTES, MAX_TEXT_BYTES, SCHEME, parse};

const JOB: &str = "3f2c8a91-5b7e-4d0a-9c16-2e8f4b7a0d53";

fn refused(link: &str) -> DeepLinkRefusal {
    parse(link).expect_err(link)
}

#[test]
fn the_five_shapes_parse_to_their_variants() {
    let cases = [
        (
            "stewardmem://record/42",
            DeepLink::Record { id: "42".into() },
        ),
        (
            "stewardmem://record/1234567890123456789",
            DeepLink::Record {
                id: "1234567890123456789".into(),
            },
        ),
        (
            "stewardmem://recall?q=lease%20renewal",
            DeepLink::Recall {
                q: "lease renewal".into(),
            },
        ),
        (
            "stewardmem://recall?q=a+b",
            DeepLink::Recall { q: "a b".into() },
        ),
        (
            &format!("stewardmem://job/{JOB}"),
            DeepLink::Job { id: JOB.into() },
        ),
        (
            "stewardmem://settings/import",
            DeepLink::Settings {
                section: "import".into(),
            },
        ),
        (
            "stewardmem://settings/menu-bar",
            DeepLink::Settings {
                section: "menu-bar".into(),
            },
        ),
        (
            "stewardmem://capture?text=Call%20Dana%20%E2%9C%93",
            DeepLink::Capture {
                text: "Call Dana \u{2713}".into(),
            },
        ),
        (
            "stewardmem://capture?text=first%0Asecond%09tab",
            DeepLink::Capture {
                text: "first\nsecond\ttab".into(),
            },
        ),
    ];
    for (link, expected) in cases {
        assert_eq!(parse(link), Ok(expected), "{link}");
    }
}

#[test]
fn the_scheme_is_the_one_the_bundle_declares() {
    assert_eq!(SCHEME, "stewardmem");
    let info =
        plist::Value::from_reader_xml(&include_bytes!("../Info.plist")[..]).expect("Info.plist");
    let types = info
        .as_dictionary()
        .and_then(|info| info.get("CFBundleURLTypes"))
        .and_then(plist::Value::as_array)
        .expect("CFBundleURLTypes");
    assert_eq!(types.len(), 1);
    let schemes = types[0]
        .as_dictionary()
        .and_then(|kind| kind.get("CFBundleURLSchemes"))
        .and_then(plist::Value::as_array)
        .expect("CFBundleURLSchemes");
    let schemes: Vec<&str> = schemes.iter().filter_map(plist::Value::as_string).collect();
    assert_eq!(schemes, [SCHEME]);
}

#[test]
fn another_scheme_is_refused() {
    for link in [
        "https://stewardmem.example/record/1",
        "stewardmem:record/1",
        "stewardmem:/record/1",
        "stewardmemx://record/1",
        "xstewardmem://record/1",
        "file:///etc/passwd",
        "",
    ] {
        assert_eq!(refused(link), DeepLinkRefusal::SchemeRefused, "{link:?}");
    }
}

#[test]
fn a_host_outside_the_five_is_refused() {
    for link in [
        "stewardmem://delete/1",
        "stewardmem://record/1@evil.example",
        "stewardmem://x@record/1",
        "stewardmem://record:80/1",
        "stewardmem://RECORD/1",
        "stewardmem://",
        "stewardmem:///record/1",
        "stewardmem://records/1",
    ] {
        assert_eq!(refused(link), DeepLinkRefusal::HostRefused, "{link:?}");
    }
}

#[test]
fn an_id_outside_its_shape_is_refused() {
    let twenty = format!("stewardmem://record/{}", "1".repeat(20));
    let long_section = format!("stewardmem://settings/{}", "a".repeat(65));
    let short_job = format!("stewardmem://job/{}", &JOB[..35]);
    let long_job = format!("stewardmem://job/{JOB}0");
    let upper_job = format!("stewardmem://job/{}", JOB.to_uppercase());
    let moved_hyphen = format!("stewardmem://job/{}-{}", &JOB[..7], &JOB[9..]);
    let no_hyphens = format!("stewardmem://job/{}0000", JOB.replace('-', ""));
    let not_hex = format!("stewardmem://job/g{}", &JOB[1..]);
    for link in [
        "stewardmem://record/../x",
        "stewardmem://record/%2e%2e",
        twenty.as_str(),
        "stewardmem://record/",
        "stewardmem://record",
        "stewardmem://record/1/",
        "stewardmem://record/-1",
        "stewardmem://record/1a",
        "stewardmem://record/+1",
        "stewardmem://record/1#x",
        short_job.as_str(),
        long_job.as_str(),
        upper_job.as_str(),
        moved_hyphen.as_str(),
        no_hyphens.as_str(),
        not_hex.as_str(),
        "stewardmem://job/01JF8Z5Q2K7M9N3P4R6S8T0VXW",
        "stewardmem://settings/Import",
        "stewardmem://settings/",
        "stewardmem://settings/a_b",
        "stewardmem://settings/import/x",
        long_section.as_str(),
        "stewardmem://recall/x?q=a",
        "stewardmem://capture/x?text=a",
    ] {
        assert_eq!(refused(link), DeepLinkRefusal::IdInvalid, "{link:?}");
    }
    let longest = format!("stewardmem://settings/{}", "a".repeat(64));
    assert!(parse(&longest).is_ok());
}

#[test]
fn a_query_that_is_not_the_one_key_is_refused() {
    for link in [
        "stewardmem://recall?q=",
        "stewardmem://recall?q=%20",
        "stewardmem://recall",
        "stewardmem://recall?",
        "stewardmem://recall?x=a",
        "stewardmem://recall?q",
        "stewardmem://recall?q=a&q=b",
        "stewardmem://recall?q=a&x=b",
        "stewardmem://recall?q=%zz",
        "stewardmem://recall?q=a%",
        "stewardmem://recall?q=a%4",
        "stewardmem://recall?q=%E2%82",
        "stewardmem://recall?q=%FF",
        "stewardmem://recall?q=a%00b",
        "stewardmem://recall?q=a%0Db",
        "stewardmem://recall?q=a%7Fb",
        "stewardmem://recall?q=a%C2%85b",
        "stewardmem://recall?q=a b",
        "stewardmem://recall?q=a#b",
        "stewardmem://recall?q=caf\u{e9}",
        "stewardmem://record/1?x=1",
        "stewardmem://job/3f2c8a91-5b7e-4d0a-9c16-2e8f4b7a0d53?q=a",
        "stewardmem://settings/import?q=a",
        "stewardmem://capture?q=a",
        "stewardmem://capture",
    ] {
        assert_eq!(refused(link), DeepLinkRefusal::QueryInvalid, "{link:?}");
    }
}

#[test]
fn a_query_past_the_text_cap_is_refused() {
    assert_eq!(MAX_TEXT_BYTES, 480);
    let at_cap = format!("stewardmem://recall?q={}", "a".repeat(480));
    assert!(parse(&at_cap).is_ok());
    for link in [
        format!("stewardmem://recall?q={}", "a".repeat(481)),
        format!("stewardmem://capture?text={}", "%41".repeat(481)),
        format!("stewardmem://capture?text={}", "%E2%9C%93".repeat(161)),
    ] {
        assert_eq!(refused(&link), DeepLinkRefusal::QueryTooLong, "{link}");
    }
}

#[test]
fn an_empty_capture_is_refused() {
    for link in [
        "stewardmem://capture?text=",
        "stewardmem://capture?text=%20%20",
        "stewardmem://capture?text=+",
        "stewardmem://capture?text=%0A",
    ] {
        assert_eq!(refused(link), DeepLinkRefusal::CaptureEmpty, "{link:?}");
    }
}

#[test]
fn a_link_past_the_byte_cap_is_refused_before_it_is_read() {
    assert_eq!(MAX_LINK_BYTES, 2048);
    let over = format!("stewardmem://record/{}", "1".repeat(MAX_LINK_BYTES));
    assert_eq!(refused(&over), DeepLinkRefusal::TooLong);
    let over_with_other_scheme = "h".repeat(MAX_LINK_BYTES + 1);
    assert_eq!(refused(&over_with_other_scheme), DeepLinkRefusal::TooLong);
    let at_cap = format!("stewardmem://record/{}", "1".repeat(MAX_LINK_BYTES - 20));
    assert_eq!(at_cap.len(), MAX_LINK_BYTES);
    assert_eq!(refused(&at_cap), DeepLinkRefusal::IdInvalid);
}

#[test]
fn every_refusal_has_its_code() {
    let codes: Vec<&str> = [
        DeepLinkRefusal::TooLong,
        DeepLinkRefusal::SchemeRefused,
        DeepLinkRefusal::HostRefused,
        DeepLinkRefusal::IdInvalid,
        DeepLinkRefusal::QueryInvalid,
        DeepLinkRefusal::QueryTooLong,
        DeepLinkRefusal::CaptureEmpty,
    ]
    .into_iter()
    .map(DeepLinkRefusal::code)
    .collect();
    assert_eq!(
        codes,
        [
            "deep_link_too_long",
            "deep_link_scheme_refused",
            "deep_link_host_refused",
            "deep_link_id_invalid",
            "deep_link_query_invalid",
            "deep_link_query_too_long",
            "deep_link_capture_empty",
        ]
    );
}

#[test]
fn the_page_receives_a_tagged_value_never_a_url() {
    let told = |link: &str| serde_json::to_value(parse(link).expect(link)).expect("json");
    assert_eq!(
        told("stewardmem://record/42"),
        serde_json::json!({ "kind": "record", "id": "42" })
    );
    assert_eq!(
        told("stewardmem://recall?q=a"),
        serde_json::json!({ "kind": "recall", "q": "a" })
    );
    assert_eq!(
        told(&format!("stewardmem://job/{JOB}")),
        serde_json::json!({ "kind": "job", "id": JOB })
    );
    assert_eq!(
        told("stewardmem://settings/import"),
        serde_json::json!({ "kind": "settings", "section": "import" })
    );
    assert_eq!(
        told("stewardmem://capture?text=a"),
        serde_json::json!({ "kind": "capture", "text": "a" })
    );
}
