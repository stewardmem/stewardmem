//! The permission profile for administrators, `scripts/pppc-profile.sh`: what
//! it may contain, what it refuses, and that a built app names itself.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

const ID: &str = "com.stewardmem.shell";
const REQUIREMENT: &str = r#"identifier "com.stewardmem.shell" and anchor apple generic and certificate leaf[subject.OU] = JHB4UNPL3G"#;
const KERNEL: &str = "/Applications/StewardMem.app/Contents/MacOS/brain-server";
const FOLDERS: [&str; 5] = [
    "SystemPolicyDesktopFolder",
    "SystemPolicyDocumentsFolder",
    "SystemPolicyDownloadsFolder",
    "SystemPolicyNetworkVolumes",
    "SystemPolicyRemovableVolumes",
];
const FULL_DISK: &str = "This profile grants Full Disk Access. StewardMem never asks for it and does not need it: the folder services are enough.";
const PATH_BREAKS: &str = "A profile that names a path breaks when the app moves or updates.";

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/pppc-profile.sh")
}

fn run(args: &[&str]) -> Output {
    Command::new("bash")
        .arg(script())
        .args(args)
        .output()
        .expect("bash runs the script")
}

fn emit(out: &Path, extra: &[&str]) -> Output {
    let out = out.to_str().expect("a utf-8 path");
    let mut args = vec!["emit", "--identifier", ID, "--requirement", REQUIREMENT];
    args.extend(["--out", out]);
    args.extend(extra);
    run(&args)
}

fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn written(out: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(out)
        .expect("the folder lists")
        .map(|entry| entry.expect("an entry").path())
        .collect();
    files.sort();
    files
}

fn parsed(file: &Path) -> Value {
    let read = "import json,plistlib,sys; print(json.dumps(plistlib.load(open(sys.argv[1],'rb'))))";
    let output = Command::new("python3")
        .args(["-I", "-c", read])
        .arg(file)
        .output()
        .expect("python3 reads the profile");
    assert!(output.status.success(), "{}", said(&output));
    serde_json::from_slice(&output.stdout).expect("json")
}

fn profile(extra: &[&str]) -> (Value, Output) {
    let dir = tempfile::tempdir().expect("temp dir");
    let output = emit(dir.path(), extra);
    assert!(output.status.success(), "{}", said(&output));
    let file = dir
        .path()
        .join(format!("stewardmem-pppc-{ID}.mobileconfig"));
    assert_eq!(written(dir.path()), std::slice::from_ref(&file));
    (parsed(&file), output)
}

fn services(profile: &Value) -> Vec<String> {
    let services = profile["PayloadContent"][0]["Services"]
        .as_object()
        .expect("services");
    let mut names: Vec<String> = services.keys().cloned().collect();
    names.sort();
    names
}

#[test]
fn the_profile_parses_and_names_the_identity() {
    let (profile, _) = profile(&["--type", "bundleID"]);
    assert_eq!(profile["PayloadScope"], "System");
    assert_eq!(profile["PayloadType"], "Configuration");
    let payloads = profile["PayloadContent"].as_array().expect("payloads");
    assert_eq!(payloads.len(), 1);
    assert_eq!(
        payloads[0]["PayloadType"],
        "com.apple.TCC.configuration-profile-policy"
    );
    let uuids = [&profile["PayloadUUID"], &payloads[0]["PayloadUUID"]];
    for (at, uuid) in uuids.into_iter().enumerate() {
        let uuid = uuid.as_str().expect("a uuid");
        let parts: Vec<usize> = uuid.split('-').map(str::len).collect();
        assert_eq!(parts, [8, 4, 4, 4, 12], "uuid {at}");
        assert!(
            uuid.chars()
                .all(|c| c == '-' || c.is_ascii_digit() || ('A'..='F').contains(&c)),
            "uuid {at}"
        );
    }
    assert_ne!(profile["PayloadUUID"], payloads[0]["PayloadUUID"]);
    for (service, entries) in payloads[0]["Services"].as_object().expect("services") {
        let entries = entries.as_array().expect("entries");
        assert_eq!(entries.len(), 1, "{service}");
        let mut entry = entries[0].clone();
        let comment = entry["Comment"].take();
        assert!(
            comment.as_str().is_some_and(|text| text.len() > 20),
            "{service}"
        );
        assert_eq!(
            entry,
            json!({
                "Allowed": true,
                "CodeRequirement": REQUIREMENT,
                "Comment": null,
                "Identifier": ID,
                "IdentifierType": "bundleID",
            }),
            "{service}"
        );
    }
}

#[test]
fn a_path_identity_names_the_program_and_says_that_it_breaks() {
    let (profile, output) = profile(&["--type", "path", "--path", KERNEL]);
    assert!(said(&output).contains(PATH_BREAKS), "{}", said(&output));
    assert_eq!(services(&profile), FOLDERS);
    for (service, entries) in profile["PayloadContent"][0]["Services"]
        .as_object()
        .expect("services")
    {
        assert_eq!(entries[0]["Identifier"], KERNEL, "{service}");
        assert_eq!(entries[0]["IdentifierType"], "path", "{service}");
    }
}

#[test]
fn the_five_folder_services_and_no_other() {
    let (profile, output) = profile(&["--type", "bundleID"]);
    assert_eq!(services(&profile), FOLDERS);
    assert!(!said(&output).contains("Full Disk Access"));
    assert!(!said(&output).contains(PATH_BREAKS));
}

#[test]
fn all_files_only_with_the_flag_and_with_the_sentence() {
    let (profile, output) = profile(&["--type", "bundleID", "--all-files"]);
    let mut expected = vec!["SystemPolicyAllFiles"];
    expected.extend(FOLDERS);
    assert_eq!(services(&profile), expected);
    assert!(said(&output).contains(FULL_DISK), "{}", said(&output));
}

#[test]
fn no_accessibility_key_anywhere() {
    for extra in [
        &["--type", "bundleID"][..],
        &["--type", "bundleID", "--all-files"],
        &["--type", "path", "--path", KERNEL, "--all-files"],
    ] {
        let (profile, output) = profile(extra);
        let everything = format!("{profile}{}", said(&output)).to_lowercase();
        for name in ["accessibility", "appleevents", "postevent", "screencapture"] {
            assert!(!everything.contains(name), "{name} in {extra:?}");
        }
    }
    let source = std::fs::read_to_string(script()).expect("the script reads");
    for name in ["accessibility", "appleevents", "postevent", "screencapture"] {
        assert!(!source.to_lowercase().contains(name), "{name}");
    }
}

#[test]
fn a_bad_identifier_or_type_is_refused() {
    let refused = |args: &[&str], code: &str| {
        let dir = tempfile::tempdir().expect("temp dir");
        let out = dir.path().to_str().expect("a utf-8 path");
        let output = run(&[args, &["--out", out]].concat());
        assert_eq!(output.status.code(), Some(1), "{args:?}: {}", said(&output));
        assert!(
            String::from_utf8_lossy(&output.stderr).starts_with(&format!("{code}: ")),
            "{args:?}: {}",
            said(&output)
        );
        assert_eq!(written(dir.path()), Vec::<PathBuf>::new(), "{args:?}");
    };
    let named = |id: &str, code: &str| {
        refused(
            &[
                "emit",
                "--identifier",
                id,
                "--requirement",
                REQUIREMENT,
                "--type",
                "bundleID",
            ],
            code,
        );
    };
    for id in [
        "",
        "com.stewardmem.shell x",
        "../com.stewardmem.shell",
        "$(touch pwned)",
        "com.stewardmem.shell\nx",
        "com.stewardmém.shell",
        "a</string>",
    ] {
        named(id, "pppc_invalid_identifier");
    }
    let with = |rest: &[&str], code: &str| {
        refused(
            &[
                &["emit", "--identifier", ID, "--requirement", REQUIREMENT],
                rest,
            ]
            .concat(),
            code,
        );
    };
    for kind in ["", "bundleid", "codeRequirement"] {
        with(&["--type", kind], "pppc_identifier_type_invalid");
    }
    with(&[], "pppc_identifier_type_invalid");
    with(&["--type", "path"], "pppc_path_required");
    with(&["--type", "path", "--path", ""], "pppc_path_required");
    with(
        &["--type", "path", "--path", "Contents/MacOS/brain-server"],
        "pppc_path_required",
    );
    with(
        &["--type", "bundleID", "--path", KERNEL],
        "pppc_argument_invalid",
    );
    for requirement in ["", "identifier \"x\"\nidentifier \"y\""] {
        refused(
            &[
                "emit",
                "--identifier",
                ID,
                "--requirement",
                requirement,
                "--type",
                "bundleID",
            ],
            "pppc_argument_invalid",
        );
    }
    let nowhere = run(&[
        "emit",
        "--identifier",
        ID,
        "--requirement",
        REQUIREMENT,
        "--type",
        "bundleID",
        "--out",
        "/nonexistent/folder",
    ]);
    assert_eq!(nowhere.status.code(), Some(1));
    assert!(said(&nowhere).starts_with("pppc_argument_invalid: "));
}

#[test]
fn a_requirement_is_text_and_never_markup_or_a_command() {
    let hostile = r#"identifier "a" and info[x] = "</string><true/>&amp;$(touch pwned)`id`""#;
    let dir = tempfile::tempdir().expect("temp dir");
    let out = dir.path().to_str().expect("a utf-8 path");
    let output = Command::new("bash")
        .arg(script())
        .args(["emit", "--identifier", ID, "--requirement", hostile])
        .args(["--type", "bundleID", "--out", out])
        .current_dir(dir.path())
        .output()
        .expect("bash runs the script");
    assert!(output.status.success(), "{}", said(&output));
    let files = written(dir.path());
    assert_eq!(files.len(), 1, "{files:?}");
    let profile = parsed(&files[0]);
    assert_eq!(services(&profile), FOLDERS);
    for entries in profile["PayloadContent"][0]["Services"]
        .as_object()
        .expect("services")
        .values()
    {
        assert_eq!(entries[0]["CodeRequirement"], hostile);
    }
}

#[test]
fn one_identity_gives_one_profile_byte_for_byte() {
    let bytes = |id: &str| {
        let dir = tempfile::tempdir().expect("temp dir");
        let out = dir.path().to_str().expect("a utf-8 path");
        let args = ["emit", "--identifier", id, "--requirement", REQUIREMENT];
        let output = run(&[&args[..], &["--type", "bundleID", "--out", out]].concat());
        assert!(output.status.success(), "{}", said(&output));
        std::fs::read(&written(dir.path())[0]).expect("the profile reads")
    };
    assert_eq!(bytes(ID), bytes(ID));
    let other = "com.stewardmem.shell.mas";
    let uuid = |id: &str| {
        let text = String::from_utf8(bytes(id)).expect("utf-8");
        text.lines()
            .skip_while(|line| !line.contains("PayloadUUID"))
            .nth(1)
            .expect("a uuid line")
            .to_owned()
    };
    assert_ne!(uuid(ID), uuid(other));
}

#[cfg(target_os = "macos")]
#[test]
fn identity_reads_the_built_app() {
    const PROBE: &str = "com.stewardmem.pppc-probe";
    let dir = tempfile::tempdir().expect("temp dir");
    let app = dir.path().join("Probe App.app");
    let programs = app.join("Contents/MacOS");
    std::fs::create_dir_all(&programs).expect("folders");
    for name in ["probe", "brain-server"] {
        std::fs::copy("/usr/bin/true", programs.join(name)).expect("a program");
    }
    std::fs::write(
        app.join("Contents/Info.plist"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>probe</string><key>CFBundleIdentifier</key><string>{PROBE}</string></dict></plist>\n"
        ),
    )
    .expect("an Info.plist");
    let sign = |path: &Path, id: &str| {
        let output = Command::new("codesign")
            .args(["--force", "--sign", "-", "--identifier", id])
            .arg(format!("-r=designated => identifier \"{id}\""))
            .arg(path)
            .output()
            .expect("codesign runs");
        assert!(output.status.success(), "{}", said(&output));
    };
    let path = app.to_str().expect("a utf-8 path");
    let unsigned = run(&["identity", "--app", path]);
    assert_eq!(unsigned.status.code(), Some(1), "{}", said(&unsigned));
    assert!(said(&unsigned).starts_with("pppc_app_unreadable: "));

    sign(&programs.join("brain-server"), "brain-server");
    sign(&app, PROBE);
    let output = run(&["identity", "--app", path]);
    assert!(output.status.success(), "{}", said(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!("identifier {PROBE}\nrequirement identifier \"{PROBE}\"\ntype bundleID\n")
    );
    assert!(output.stderr.is_empty(), "{}", said(&output));

    let by_path = run(&["identity", "--app", path, "--type", "path"]);
    assert!(by_path.status.success(), "{}", said(&by_path));
    assert_eq!(
        String::from_utf8_lossy(&by_path.stdout),
        format!(
            "identifier {PROBE}\nrequirement identifier \"brain-server\"\ntype path\npath {path}/Contents/MacOS/brain-server\n"
        )
    );
    assert!(said(&by_path).contains(PATH_BREAKS));

    let missing = run(&["identity", "--app", "/nonexistent/StewardMem.app"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(said(&missing).starts_with("pppc_app_unreadable: "));
    std::fs::write(programs.join("probe"), b"changed").expect("a changed program");
    let changed = run(&["identity", "--app", path]);
    assert_eq!(changed.status.code(), Some(1), "{}", said(&changed));
    assert!(said(&changed).starts_with("pppc_app_unreadable: "));
}
