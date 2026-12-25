use std::ffi::{c_char, c_int};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use crate::ffi::{self, Kit};

static FREED: AtomicUsize = AtomicUsize::new(0);
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

extern "C" fn count_free(_: *mut c_char) {
    FREED.fetch_add(1, Ordering::SeqCst);
}

extern "C" fn hands_out_nothing(_: *const c_char, _: *const c_char, _: &mut *mut c_char) -> c_int {
    1
}

extern "C" fn hands_out_an_error(
    _: *const c_char,
    _: *const c_char,
    out: &mut *mut c_char,
) -> c_int {
    *out = c"{\"ok\":false,\"code\":\"native_unavailable\",\"message\":\"no\"}"
        .as_ptr()
        .cast_mut();
    0
}

extern "C" fn hands_out_bad_text(
    _: *const c_char,
    _: *const c_char,
    out: &mut *mut c_char,
) -> c_int {
    *out = c"{\"ok\":true,\"value\":\"\xff\"}".as_ptr().cast_mut();
    0
}

extern "C" fn hands_out_no_json(
    _: *const c_char,
    _: *const c_char,
    out: &mut *mut c_char,
) -> c_int {
    *out = c"null".as_ptr().cast_mut();
    0
}

fn refused(call: ffi::Call) -> (String, usize) {
    let before = FREED.load(Ordering::SeqCst);
    let kit = Kit {
        call,
        free: count_free,
    };
    let code = crate::call_through(kit, "capabilities", &json!({}))
        .unwrap_err()
        .code;
    (code, FREED.load(Ordering::SeqCst) - before)
}

#[test]
fn a_missing_answer_is_named_and_nothing_is_freed() {
    let _held = ONE_AT_A_TIME.lock().unwrap();
    assert_eq!(
        refused(hands_out_nothing),
        ("native_null_out_pointer".into(), 0)
    );
}

#[test]
fn every_kind_of_answer_is_freed_exactly_once() {
    let _held = ONE_AT_A_TIME.lock().unwrap();
    assert_eq!(
        refused(hands_out_an_error),
        ("native_unavailable".into(), 1)
    );
    assert_eq!(
        refused(hands_out_bad_text),
        ("native_out_invalid_utf8".into(), 1)
    );
    assert_eq!(refused(hands_out_no_json), ("native_out_invalid".into(), 1));
}

#[test]
fn arguments_past_the_cap_never_reach_the_kit() {
    let long = json!({ "a": "x".repeat(64 * 1024) });
    let code = crate::call("capabilities", &long).unwrap_err().code;
    assert_eq!(code, "native_args_too_large");
    assert_eq!(
        crate::call("a\0b", &json!({})).unwrap_err().code,
        "native_operation_unknown"
    );
}

#[test]
fn the_kit_refuses_by_name_and_answers_what_it_knows() {
    let _held = ONE_AT_A_TIME.lock().unwrap();
    assert_eq!(
        crate::call("nothing", &json!({})).unwrap_err().code,
        "native_operation_unknown"
    );
    assert_eq!(
        crate::call("capabilities", &json!([])).unwrap_err().code,
        "native_args_invalid"
    );
    let told = crate::capabilities().unwrap();
    assert!(!(told.needs_macos_27_3 && told.live_activities));
}

#[test]
fn ten_thousand_calls_leave_nothing_behind() {
    let _held = ONE_AT_A_TIME.lock().unwrap();
    for round in 0..10_000 {
        let op = if round % 2 == 0 {
            "capabilities"
        } else {
            "nothing"
        };
        let _ = crate::call(op, &json!({ "round": round }));
    }
    assert_eq!(crate::buffers_alive().unwrap(), 0);
}

#[test]
fn a_folder_bookmark_round_trips_and_access_stops_by_id() {
    let _held = ONE_AT_A_TIME.lock().unwrap();
    let folder = std::env::temp_dir().join(format!("smn-ffi-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let real = std::fs::canonicalize(&folder).unwrap();
    let bookmark = crate::bookmark_store(real.to_str().unwrap(), false).unwrap();
    let reading = crate::bookmark_store(real.to_str().unwrap(), true).unwrap();
    assert_ne!(reading, bookmark);
    let resolved = crate::bookmark_resolve(&bookmark).unwrap();
    assert_eq!(std::fs::canonicalize(&resolved.path).unwrap(), real);
    assert!(!resolved.stale);
    let started = crate::access_start("a-grant", &bookmark).unwrap();
    assert_eq!(std::fs::canonicalize(&started.path).unwrap(), real);
    assert_eq!(crate::access_give_back(real.to_str().unwrap()), Ok(()));
    assert_eq!(crate::access_stop("a-grant"), Ok(()));
    assert_eq!(crate::access_stop("a-grant"), Ok(()));
    assert_eq!(
        crate::bookmark_store("relative", true).unwrap_err().code,
        "native_args_invalid"
    );
    assert!(crate::bookmark_resolve("AAAAAAAA").is_err());
    std::fs::remove_dir_all(&folder).ok();
    assert_eq!(crate::buffers_alive().unwrap(), 0);
}

#[test]
fn the_kit_takes_a_kernel_and_refuses_a_bearer_that_is_not_one_word() {
    let _held = ONE_AT_A_TIME.lock().unwrap();
    assert_eq!(crate::surface_off(), Ok(()));
    assert_eq!(
        crate::surface_configure(8765, "a-bearer", None, None),
        Ok(())
    );
    assert_eq!(
        crate::surface_configure(8765, "a-bearer", Some("another"), None),
        Ok(())
    );
    let key = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
    assert_eq!(
        crate::surface_configure(8765, "a-bearer", None, Some(&[key])),
        Ok(())
    );
    assert_eq!(crate::surface_forget(), Ok(()));
    assert_eq!(crate::surface_forget(), Ok(()));
    for keys in [&[][..], &["short"][..], &[key, ""][..], &[key; 5][..]] {
        let refused = crate::surface_configure(8765, "a-bearer", None, Some(keys)).unwrap_err();
        assert_eq!(refused.code, "native_args_invalid", "{keys:?}");
    }
    for (port, bearer, text) in [
        (0, "a-bearer", None),
        (8765, "", None),
        (8765, "two words", None),
        (8765, "a-bearer", Some("")),
        (8765, "a-bearer", Some("two words")),
    ] {
        let refused = crate::surface_configure(port, bearer, text, None).unwrap_err();
        assert_eq!(
            refused.code, "native_args_invalid",
            "{port} {bearer} {text:?}"
        );
    }
}

#[test]
fn the_index_refuses_rows_that_are_not_records() {
    let _held = ONE_AT_A_TIME.lock().unwrap();
    assert!(crate::index_state().is_ok());
    let refused = [
        crate::index_record(Vec::new()),
        crate::index_record(vec![json!({ "id": 7 })]),
        crate::index_remove(&[]),
        crate::index_remove(&[0]),
    ];
    for answer in refused {
        assert_eq!(answer.unwrap_err().code, "native_args_invalid");
    }
}

#[test]
fn an_activity_call_names_an_operation_the_kit_has() {
    let _held = ONE_AT_A_TIME.lock().unwrap();
    let minute = std::time::Duration::from_secs(60);
    let content = json!({"phase": "embedding", "done": 1, "total": 2, "waiting": false});
    let old = crate::capabilities().unwrap().needs_macos_27_3;
    let expected = if old {
        "needs_macos_27_3"
    } else {
        "native_args_invalid"
    };
    for told in [
        crate::activity_start("42", "import", content.clone(), minute),
        crate::activity_update("42", content.clone(), minute, false),
        crate::activity_end("42", content, minute),
    ] {
        assert_eq!(told.unwrap_err().code, expected);
    }
}

#[test]
fn the_dock_badge_takes_a_count() {
    let _held = ONE_AT_A_TIME.lock().unwrap();
    assert_eq!(crate::dock_badge(3), Ok(()));
    assert_eq!(crate::dock_badge(0), Ok(()));
}
