//! The page-shape gate — the release's PUBLISHED assets are the ~9-asset set
//! EXACTLY (the register row 127's owed guard, made real).
//!
//! The endpoint is the LATEST release's manifest, the updater's artefact and
//! its signature must be fetchable, and the Tools round trimmed the page to
//! the set the signing lane actually finishes: the app DMG, the updater chain
//! (tarball + sig + latest.json), the stapled Tools DMG, the one Linux
//! tarball, the sums, the platforms list, and the SBOM. A page that carries
//! MORE is the bloat growing back; a page that carries LESS is a broken
//! promise the updater discovers at the user's machine. **An EXTRA asset = red.**
//!
//! `scripts/release-page-check.sh` is ONE implementation with TWO callers —
//! `scripts/release.sh` (which must not call a release green while the page
//! is the wrong shape) and THIS file (which drives it against fixtures). A
//! check that exists in only one of them fails only in the more expensive
//! one — and the expensive one is the moment a release is being cut.
//!
//! The fixtures are a LOCAL file of asset names, not the internet: the check
//! takes `--fixture <file>`, so the pin can make the page carry whatever it
//! must refuse — without `gh`, without a network, and without a real release.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// The tag under test; the version-dependent SBOM name follows it.
const TAG: &str = "v1.29.39";

/// The tests run in PARALLEL and share a process: the fixture dir is
/// serialized by a counter, never by a timestamp (an `Instant` created
/// inside one test reads ~zero for all of them, and two tests writing one
/// fixture file is a torn fixture, not a test).
static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Write a fixture file of asset names and run the check against it.
fn check(names: &[&str]) -> (Option<i32>, String, String) {
    check_with_tag(TAG, names)
}

fn check_with_tag(tag: &str, names: &[&str]) -> (Option<i32>, String, String) {
    let fixture_dir = std::env::temp_dir().join(format!(
        "brain-page-gate-{}-{}",
        std::process::id(),
        FIXTURE_SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&fixture_dir).expect("the fixture dir is creatable");
    let fixture = fixture_dir.join("assets.txt");
    std::fs::write(&fixture, names.join("\n") + "\n").expect("the fixture is writable");

    let script = script_path();
    let output = Command::new("bash")
        .arg(&script)
        .arg(tag)
        .arg("--fixture")
        .arg(&fixture)
        .output()
        .expect("the page check script is runnable");
    let result = (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).trim().to_string(),
        String::from_utf8_lossy(&output.stderr).trim().to_string(),
    );
    std::fs::remove_dir_all(&fixture_dir).ok();
    result
}

fn script_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/release-page-check.sh")
}

/// The trimmed page: the ~9-asset set, exactly as the signing lane finishes it.
fn the_trimmed_page() -> Vec<&'static str> {
    vec![
        "brain-server-1.29.39.cdx.json",
        "latest.json",
        "PLATFORMS.txt",
        "SHA256SUMS",
        "StewardMem-CLI-linux.tar.gz",
        "StewardMem-Tools.dmg",
        "StewardMem.app.tar.gz",
        "StewardMem.app.tar.gz.sig",
        "StewardMem.dmg",
    ]
}

/// The trimmed page is GREEN.
#[test]
fn the_trimmed_page_is_green() {
    let (status, stdout, stderr) = check(&the_trimmed_page());
    assert_eq!(
        status,
        Some(0),
        "the trimmed page must be green, got stdout {stdout:?} stderr {stderr:?}"
    );
    assert!(
        stdout.contains("9"),
        "the check names the count, got {stdout:?}"
    );
}

/// A MISSING asset is refused, and the refusal NAMES it.
#[test]
fn a_missing_asset_is_refused_and_named() {
    // The Tools DMG is the one the signing lane adds last — the exact shape
    // of a release whose lane died mid-pass.
    let without_tools: Vec<&str> = the_trimmed_page()
        .into_iter()
        .filter(|name| *name != "StewardMem-Tools.dmg")
        .collect();
    let (status, _, stderr) = check(&without_tools);
    assert_eq!(
        status,
        Some(1),
        "a page short an asset must be refused, got {stderr:?}"
    );
    assert!(
        stderr.contains("StewardMem-Tools.dmg"),
        "the refusal must name the missing asset, got {stderr:?}"
    );
    assert!(
        stderr.contains("missing"),
        "the refusal must say the asset is missing, got {stderr:?}"
    );
}

/// An EXTRA asset is refused, and the refusal NAMES it — the bloat cannot
/// quietly return. The name used here is the exact one the trim removed.
#[test]
fn an_extra_asset_is_refused_and_named() {
    let mut bloated = the_trimmed_page();
    bloated.push("brain-server-darwin-arm64");
    let (status, _, stderr) = check(&bloated);
    assert_eq!(
        status,
        Some(1),
        "a page carrying an extra asset must be refused, got {stderr:?}"
    );
    assert!(
        stderr.contains("brain-server-darwin-arm64"),
        "the refusal must name the extra asset, got {stderr:?}"
    );
    assert!(
        stderr.contains("extra"),
        "the refusal must say the asset is extra, got {stderr:?}"
    );
}

/// BOTH wrong at once is still one red: a missing asset does not distract
/// from an extra one, and neither passes alone.
#[test]
fn a_page_wrong_in_both_directions_is_refused() {
    let mut wrong: Vec<&str> = the_trimmed_page()
        .into_iter()
        .filter(|name| *name != "latest.json")
        .collect();
    wrong.push("mcp-darwin-x86_64");
    let (status, _, stderr) = check(&wrong);
    assert_eq!(status, Some(1), "a wrong page is refused, got {stderr:?}");
    assert!(
        stderr.contains("latest.json") && stderr.contains("missing"),
        "the missing half is named, got {stderr:?}"
    );
    assert!(
        stderr.contains("mcp-darwin-x86_64") && stderr.contains("extra"),
        "the extra half is named, got {stderr:?}"
    );
}

/// The version-dependent SBOM name must be the TAG's version — a page whose
/// SBOM belongs to another release is a page lying about itself.
#[test]
fn the_sbom_name_must_be_the_tag_s_version() {
    let page_with_sbom = |version: &str| -> Vec<String> {
        the_trimmed_page()
            .into_iter()
            .map(|name| {
                if name == "brain-server-1.29.39.cdx.json" {
                    format!("brain-server-{version}.cdx.json")
                } else {
                    name.to_string()
                }
            })
            .collect()
    };
    let stale_owned = page_with_sbom("1.29.99");
    let stale: Vec<&str> = stale_owned.iter().map(String::as_str).collect();
    let (status, _, stderr) = check_with_tag(TAG, &stale);
    assert_eq!(
        status,
        Some(1),
        "a stale SBOM name must be refused, got {stderr:?}"
    );
    let own_owned = page_with_sbom("1.29.39");
    let own: Vec<&str> = own_owned.iter().map(String::as_str).collect();
    let (status, _, stderr) = check_with_tag(TAG, &own);
    assert_eq!(
        status,
        Some(0),
        "the tag's own SBOM name is green, got {stderr:?}"
    );
}

/// An EMPTY page is refused — the check says what is missing, all of it.
#[test]
fn an_empty_page_is_refused() {
    let (status, _, stderr) = check(&[]);
    assert_eq!(status, Some(1), "an empty page is refused, got {stderr:?}");
    assert!(
        stderr.contains("missing"),
        "the refusal says the page is missing its assets, got {stderr:?}"
    );
}

/// The SECOND CALLER is real: `scripts/release.sh` must invoke the page
/// check — AFTER the chain check, so a green release means the endpoint
/// answered AND the page is the right shape.
#[test]
fn the_release_script_carries_the_page_check_after_the_chain_check() {
    let release = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/release.sh"),
    )
    .expect("read scripts/release.sh");
    let chain_at = release
        .find("release-chain-check.sh")
        .expect("release.sh must call the chain check");
    let page_at = release.find("release-page-check.sh").expect(
        "release.sh must call the page check — the trim's behavioural gate is the release's own",
    );
    assert!(
        page_at > chain_at,
        "the page check must run AFTER the chain check — the chain's three assets are page assets too"
    );
}

/// The check refuses to run at all without `gh` in its NETWORK mode — and
/// says which tool is missing, so a missing tool is never read as a red page.
#[test]
fn the_network_mode_names_the_missing_tool() {
    let empty = std::env::temp_dir().join("brain-page-gate-no-gh");
    std::fs::create_dir_all(&empty).expect("the scratch dir is creatable");
    let bash = std::env::var("SHELL")
        .ok()
        .filter(|shell| Path::new(shell).exists())
        .unwrap_or_else(|| "/bin/bash".to_string());
    let output = Command::new(&bash)
        .arg(script_path())
        .arg(TAG)
        .env("PATH", &empty)
        .output()
        .expect("the page check script is runnable");
    assert_eq!(
        output.status.code(),
        Some(2),
        "a missing gh must be reported as 'could not run', not as a red page"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("gh"),
        "the refusal must name the missing tool, got {:?}",
        String::from_utf8_lossy(&output.stderr)
    );
}

// ── the page's SHA256SUMS, written by the signing lane's last step ─────────

/// What a run of the signing lane's last step left behind.
struct SumsRun {
    ok: bool,
    said: String,
    /// `SHA256SUMS` on the page after the run.
    sums: String,
    dir: PathBuf,
}

impl SumsRun {
    fn hex(&self, place: &str, name: &str) -> String {
        use sha2::Digest;
        let bytes = std::fs::read(self.dir.join(place).join(name)).expect("the file is there");
        hex::encode(sha2::Sha256::digest(bytes))
    }
}

/// The files the lane adds to what the workflow published, in the list's order.
const LANE_FILES: [&str; 5] = [
    "latest.json",
    "StewardMem.app.tar.gz",
    "StewardMem.app.tar.gz.sig",
    "StewardMem.dmg",
    "StewardMem-Tools.dmg",
];

/// Runs the last step of `scripts/release-app-sign.sh` as it is written there,
/// against a folder that stands in for the release page. The stand-in `gh`
/// answers the calls the step makes. `built` says whether this run built the
/// app files itself (a full run) or not (`--tools-only`).
fn last_step(built: bool, digests: bool) -> SumsRun {
    let dir = std::env::temp_dir().join(format!(
        "brain-page-sums-{}-{}",
        std::process::id(),
        FIXTURE_SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    for sub in ["page", "work", "local", "bin"] {
        std::fs::create_dir_all(dir.join(sub)).expect("the fixture dir is creatable");
    }
    let put = |place: &str, name: &str, text: &str| {
        std::fs::write(dir.join(place).join(name), text).expect("the fixture is writable");
    };
    put("page", "SHA256SUMS", "aa11 *StewardMem-CLI-linux.tar.gz\n");
    for name in &LANE_FILES[..4] {
        put("page", name, &format!("published {name}"));
        put("local", name, &format!("built here {name}"));
    }
    put("work", "StewardMem-Tools.dmg", "the new Tools DMG");
    put(
        "bin",
        "gh",
        r#"#!/usr/bin/env bash
set -eu
act="$2"; shift 3
case "$act" in
  upload) cp "$1" "$PAGE/" ;;
  download) while [ "$1" != --pattern ]; do shift; done; cp "$PAGE/$2" "$4/" ;;
  view) for f in "$PAGE"/*; do
          sum="sha256:$(shasum -a 256 "$f" | cut -c1-64)"
          [ "$DIGESTS" = 1 ] || sum=null
          echo "$sum  $(basename "$f")"
        done ;;
esac
"#,
    );

    let script = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/release-app-sign.sh"),
    )
    .expect("the signing script is there");
    let step = script
        .split_once("# ── 6 · THE UPLOAD")
        .and_then(|(_, rest)| rest.split_once('\n'))
        .and_then(|(_, body)| body.split_once("\n}\n"))
        .expect("the script still has its last step")
        .0;
    let set_by_a_full_run = if built {
        "MANIFEST=$LOCAL/latest.json ARTIFACT=$LOCAL/StewardMem.app.tar.gz DMG=$LOCAL/StewardMem.dmg"
    } else {
        "ARTIFACT="
    };
    put(
        "bin",
        "step.sh",
        &format!(
            "set -euo pipefail\nTAG={TAG} REPO_SLUG=owner/repo TOOLS_ONLY={}\n{set_by_a_full_run}\n\
             die() {{ echo \"error: $*\" >&2; exit 1; }}\n\
             last_step() {{\nlocal dir=\"$WORK\"\n{step}\n}}\nlast_step\n",
            u8::from(!built),
        ),
    );
    let output = Command::new("bash")
        .arg("-c")
        .arg("chmod +x \"$BIN/gh\" && PATH=\"$BIN:$PATH\" exec bash \"$BIN/step.sh\"")
        .env("BIN", dir.join("bin"))
        .env("PAGE", dir.join("page"))
        .env("WORK", dir.join("work"))
        .env("LOCAL", dir.join("local"))
        .env("DIGESTS", if digests { "1" } else { "0" })
        .output()
        .expect("the step is runnable");
    SumsRun {
        ok: output.status.success(),
        said: String::from_utf8_lossy(&output.stderr).into_owned(),
        sums: std::fs::read_to_string(dir.join("page/SHA256SUMS")).expect("the list is there"),
        dir,
    }
}

/// `--tools-only` builds the Tools DMG and nothing else, so the list has to
/// take the other four files as they stand on the page. On 2026-12-29 it
/// uploaded the DMG and stopped there: the list named two files of seven.
#[test]
fn a_tools_only_run_lists_the_files_already_on_the_page() {
    let run = last_step(false, true);
    assert!(run.ok, "the step stopped: {}", run.said);
    let mut want = vec!["aa11 *StewardMem-CLI-linux.tar.gz".to_owned()];
    for name in LANE_FILES {
        want.push(format!("{}  {name}", run.hex("page", name)));
    }
    assert_eq!(run.sums.lines().collect::<Vec<_>>(), want);
    std::fs::remove_dir_all(&run.dir).ok();
}

/// A full run lists the bytes it built, never what the page says about them.
#[test]
fn a_full_run_lists_the_bytes_it_built() {
    let run = last_step(true, false);
    assert!(run.ok, "the step stopped: {}", run.said);
    let mut want = vec!["aa11 *StewardMem-CLI-linux.tar.gz".to_owned()];
    for name in &LANE_FILES[..4] {
        want.push(format!("{}  {name}", run.hex("local", name)));
    }
    want.push(format!(
        "{}  StewardMem-Tools.dmg",
        run.hex("work", "StewardMem-Tools.dmg")
    ));
    assert_eq!(run.sums.lines().collect::<Vec<_>>(), want);
    std::fs::remove_dir_all(&run.dir).ok();
}

/// No checksum from the page, no new list: a line is never made up.
#[test]
fn a_tools_only_run_refuses_a_file_without_a_checksum() {
    let run = last_step(false, false);
    assert!(!run.ok, "the step wrote a list without checksums");
    assert!(
        run.said.contains("no checksum for latest.json"),
        "{}",
        run.said
    );
    assert_eq!(run.sums, "aa11 *StewardMem-CLI-linux.tar.gz\n");
    std::fs::remove_dir_all(&run.dir).ok();
}
