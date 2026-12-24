//! The release-notes gate, run LOCALLY.
//!
//! The checks that decide whether a release can publish — section present, a
//! `### Release notes` block, a prose intro, only categorized bullets, at
//! least one bullet, no audit/finding IDs — lived exclusively inside
//! `.github/workflows/release.yml`. A gate that exists only in the publisher
//! can only fail in the publisher, which for this repo means a full public
//! matrix plus four cross-builds before anyone learns what a `grep` could
//! have said in a second. v1.29.13 was refused at that step twice, for two
//! different reasons:
//!
//!   1. the category headings were `### Security fixes` / `### Improvements`
//!      (h3), and the extractor ends the notes block at the first `### ` —
//!      so the published body would have carried the intro and ZERO bullets;
//!   2. the fork-lane IDs `K4-05` / `K4-12` appeared in the intro prose and
//!      in a bullet.
//!
//! So the checks now live in `scripts/release-notes-check.sh`, which BOTH
//! `release.yml` and this test run. One implementation, two callers: a check
//! that exists in only one of them fails only when it is most expensive.
//!
//! Three arms, because a gate that cannot fail is worse than no gate:
//!   - the gate passes for the version being cut (the real assertion);
//!   - it FAILS for both historical defects, driven against temp copies of
//!     the CHANGELOG so the committed file is never touched;
//!   - `release.yml` still invokes the script, read from the workflow
//!     itself, so deleting the call cannot quietly return this to a
//!     CI-only check.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Demote EVERY bold category heading to an h3, so the first one already
/// terminates the notes block no matter which category the section leads with.
///
/// This used to rewrite `**Security fixes**` alone, which silently depended on
/// that being the section's FIRST category: when the notes began with another
/// category, the remaining bold heading kept the block alive, the gate
/// correctly accepted it, and the test failed while testing nothing. A guard
/// that disarms itself when the changelog's heading order changes is worse
/// than no guard, because it still looks like one.
const CATEGORY_NAMES: [&str; 5] = [
    "Improvements",
    "New",
    "Changed",
    "Bug fixes",
    "Security fixes",
];

fn demote_every_category_heading(section: &str) -> String {
    let mut out = section.to_string();
    for name in CATEGORY_NAMES {
        out = out.replace(&format!("**{name}**"), &format!("### {name}"));
    }
    out
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn gate_script() -> PathBuf {
    repo_root().join("scripts/release-notes-check.sh")
}

fn run_gate(root: &Path, version: &str) -> std::process::Output {
    Command::new("bash")
        .arg(root.join("scripts/release-notes-check.sh"))
        .arg(version)
        .current_dir(root)
        .output()
        .expect("spawn the release-notes gate")
}

/// A scratch tree holding a copy of the script + a CHANGELOG variant, so a
/// red-proof can mutate the notes without touching the repository's.
fn scratch(tag: &str, changelog: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("brain-relnotes-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("scripts")).expect("mkdir scripts");
    std::fs::copy(gate_script(), dir.join("scripts/release-notes-check.sh"))
        .expect("copy the gate script");
    std::fs::write(dir.join("CHANGELOG.md"), changelog).expect("write CHANGELOG");
    // Cargo.toml is only consulted when no version argument is passed; this
    // gate always passes one, but the script reads it for its default, so
    // give it a stub rather than letting the read fail confusingly.
    std::fs::write(dir.join("Cargo.toml"), "version = \"9.9.9\"\n").expect("write Cargo.toml");
    dir
}

/// The real assertion: the version being cut publishes.
#[test]
fn the_release_being_cut_has_publishable_notes() {
    let root = repo_root();
    let version = cargo_version(&root);
    let out = run_gate(&root, &version);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "the release notes for {version} would be REFUSED by the publisher \
         (v{version} could not publish):\n{stdout}{stderr}\n\
         Fix CHANGELOG.md — the gate is scripts/release-notes-check.sh and \
         runs in under a second; this test exists so the finding costs \
         seconds instead of a 45-minute release cycle."
    );
    assert!(
        stdout.contains("categorized bullet(s)"),
        "the gate must report what it checked, or a silent early-exit reads \
         as a pass: {stdout}"
    );
    assert!(
        stdout.contains("completeness:") && !stdout.contains("completeness: skipped"),
        "the completeness arm must RUN in the real repository — the version \
         being cut is exactly the cut the check exists to guard, and a skip \
         here would leave the gate shape-only again: {stdout}"
    );
}

/// The two historical defects, each proven to fire.
///
/// Driven against scratch copies, never the committed CHANGELOG: the point
/// is to show the gate REFUSES these shapes, and doing that to the real file
/// would be the defect all over again.
#[test]
fn the_gate_refuses_an_empty_notes_block_and_audit_ids() {
    let root = repo_root();
    let version = cargo_version(&root);
    let real = std::fs::read_to_string(root.join("CHANGELOG.md")).expect("read CHANGELOG.md");
    let section = section_body(&real, &version).expect("the version's section exists");
    // Both plants below rebuild a scratch section around the NOTES BLOCK
    // alone — the text from `### Release notes` to the end of the section.
    // The real section may carry engineering-record h3 headings BEFORE the
    // notes block (this release does), and the gate's extractor ends a notes
    // block at the first h3 it meets. A plant that re-embedded the whole
    // section after a fresh `### Release notes` line handed the gate that
    // earlier h3 first, and the gate refused for "no bullets" — the right
    // verdict for the wrong reason, and an arm testing the section's shape
    // instead of the rule it exists for.
    let block = notes_block(&section).expect("the section carries a `### Release notes` block");

    // Defect 1 — the category headings are h3, so the extractor stops at the
    // first one and the block publishes nothing.
    //
    // EVERY category heading is demoted, not just one. This used to rewrite
    // `**Security fixes**` alone, which silently depended on that being the
    // section's FIRST category: when the notes began with another category,
    // the remaining bold heading kept the block alive, the gate correctly
    // accepted it, and the test failed while testing nothing. A guard that
    // disarms itself when the changelog's heading order changes is worse than
    // no guard, because it still looks like one.
    let as_h3 = demote_every_category_heading(block);
    assert_ne!(
        as_h3, block,
        "the section no longer uses a bold category heading"
    );
    // The assertion is about CATEGORY headings, not about "**" anywhere — the
    // notes legitimately carry inline bold emphasis inside bullets, and a
    // blanket check would fail on correct notes.
    let surviving = CATEGORY_NAMES
        .iter()
        .find(|n| as_h3.contains(&format!("**{n}**")));
    assert!(
        surviving.is_none(),
        "the h3 plant left {} as a bold category heading, so the block would \
         still publish — the plant no longer builds the shape it claims to",
        surviving.unwrap_or(&"")
    );
    let dir = scratch(
        "h3",
        &format!(
            "# Changelog\n\n## [{version}] — test\n\nIntro prose line.\n\n{as_h3}\n\n- a bullet\n"
        ),
    );
    let out = run_gate(&dir, &version);
    assert!(
        !out.status.success(),
        "a notes block whose category heading is `### X` must be refused — \
         that is the shape that would have published an EMPTY body"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("produced no bullets") || stderr.contains("uncategorized"),
        "the refusal must name the empty-block cause, not fail obscurely: {stderr}"
    );

    // Defect 2 — an audit/finding ID in the published surface.
    //
    // The anchor is whichever bold category heading this release actually
    // carries, not a hardcoded `**Security fixes**`. It was hardcoded, and a
    // docs-and-gates release with no security fixes therefore had nothing for
    // `replace` to match: the plant became a no-op and the arm refused with
    // "could not plant the ID probe" — a gate that can only be satisfied by
    // releases of a particular shape. Same class as the defect this test
    // already documents twice above: an arm that depends on the content it is
    // inspecting rather than on the rule it is testing.
    let anchor = CATEGORY_NAMES
        .iter()
        .map(|n| format!("**{n}**"))
        .find(|h| block.contains(h))
        .expect(
            "the section carries no bold category heading at all — the h3 plant \
             above already asserts this, so the two disagree",
        );
    let with_id = block.replace(
        &anchor,
        &format!("{anchor}\n- the fork lane (K4-05) refuses upstream sources"),
    );
    assert_ne!(with_id, block, "could not plant the ID probe");
    let dir = scratch(
        "ids",
        &format!("# Changelog\n\n## [{version}] — test\n\nIntro prose line.\n\n{with_id}\n"),
    );
    let out = run_gate(&dir, &version);
    assert!(
        !out.status.success(),
        "an audit ID in the published notes must be refused"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("audit/finding IDs"),
        "the refusal must name the ID rule: {stderr}"
    );

    // Defect 3 — a category heading that ends with no bullet. Two live
    // shapes: the truly empty heading, and a None disclosure written as
    // prose ("None."), which the extractor cannot publish because only
    // bullets travel — both leave a dangling heading on the page. The
    // plant below carries BOTH in one section, and the gate must refuse
    // naming the blank-block rule rather than publishing either.
    let empty_categories = format!(
        "### Release notes\n\n{anchor}\n\n- a real bullet so the block is alive.\n\n**Bug fixes**\n\nNone.\n\n**Security fixes**\n\n"
    );
    assert_ne!(
        empty_categories, block,
        "could not plant the empty categories"
    );
    let dir = scratch(
        "emptycat",
        &format!(
            "# Changelog\n\n## [{version}] — test\n\nIntro prose line.\n\n{empty_categories}\n"
        ),
    );
    let out = run_gate(&dir, &version);
    assert!(
        !out.status.success(),
        "a category heading with no bullets must be refused — prose 'None.' \
         and a bare heading both publish a blank block"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("publishes a blank block"),
        "the refusal must name the blank-block rule: {stderr}"
    );
    assert!(
        stderr.contains("**Bug fixes**") && stderr.contains("**Security fixes**"),
        "the refusal must name BOTH empty categories: {stderr}"
    );
}

/// The gate is only a real gate if BOTH callers still call it. The workflow
/// side is read from the workflow file, so removing the call fails here
/// rather than silently returning this to a CI-only check.
#[test]
fn the_publisher_still_runs_the_same_gate() {
    let workflow = std::fs::read_to_string(repo_root().join(".github/workflows/release.yml"))
        .expect("read release.yml");
    assert!(
        workflow.contains("scripts/release-notes-check.sh"),
        "release.yml must invoke scripts/release-notes-check.sh — otherwise \
         the local gate and the publisher are two implementations, and the \
         only one that can fail on a bad notes block is the expensive one"
    );

    // And the script must be executable-by-name, not merely present.
    let out = run_gate(&repo_root(), &cargo_version(&repo_root()));
    assert!(
        out.status.success(),
        "the gate must run from a test as well as from the workflow"
    );
}

/// A scratch tree that is also a GIT REPOSITORY with two tagged commits, so
/// the completeness arm — the one check that needs history — is driven red
/// and green by construction. The previous tag's commit is a change the
/// release being cut does NOT carry (a bad citation would reach for it);
/// the tagged HEAD carries a user-facing change a correct section must name.
fn git_repo_scratch(tag: &str) -> (PathBuf, String, String) {
    let dir = std::env::temp_dir().join(format!("brain-relnotes-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("scripts")).expect("mkdir scripts");
    std::fs::copy(gate_script(), dir.join("scripts/release-notes-check.sh"))
        .expect("copy the gate script");
    std::fs::write(dir.join("Cargo.toml"), "version = \"9.9.9\"\n").expect("write Cargo.toml");
    git(&dir, &["init", "--quiet"]);
    git(&dir, &["config", "user.email", "drill@example.invalid"]);
    git(&dir, &["config", "user.name", "drill"]);
    std::fs::write(dir.join("seed.txt"), "seed\n").expect("write seed");
    git(&dir, &["add", "seed.txt"]);
    git(
        &dir,
        &["commit", "--quiet", "-m", "the previous release's change"],
    );
    git(&dir, &["tag", "v9.9.8"]);
    let prev_sha = git(&dir, &["rev-parse", "HEAD"]);
    std::fs::write(dir.join("seed.txt"), "grown\n").expect("write seed");
    git(&dir, &["add", "seed.txt"]);
    git(
        &dir,
        &[
            "commit",
            "--quiet",
            "-m",
            "feat: the widget refuses hostile input",
        ],
    );
    let feat_sha = git(&dir, &["rev-parse", "HEAD"]);
    // An engineering-only commit rides the same range: the exclusion list
    // must keep it out of the candidates, or the green case below would
    // demand a bullet for a lockfile bump. If this commit is ever flagged,
    // the exclusion anchors broke — the first live run found exactly that,
    // because they anchored on the line's start (the sha) instead of the
    // subject.
    std::fs::write(dir.join("lock.txt"), "bumped\n").expect("write lock");
    git(&dir, &["add", "lock.txt"]);
    git(
        &dir,
        &["commit", "--quiet", "-m", "chore: bump the lockfile"],
    );
    git(&dir, &["tag", "v9.9.9"]);
    (dir, prev_sha, feat_sha)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap_or_else(|e| panic!("git {args:?}: {e}"));
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// The completeness arm: everything that shipped between the previous tag
/// and this one must be named in the released section — by a cited proof
/// commit in a bullet, or by an engineering-record line. Two red proofs,
/// one green, and the skip must be VISIBLE: the same section in a
/// repository-less scratch still passes, with the skip printed rather than
/// silent, because a skip nobody can see is an arm nobody can trust.
#[test]
fn the_completeness_arm_refuses_unnamed_commits_and_out_of_range_citations() {
    let (dir, prev_sha, head_sha) = git_repo_scratch("completeness");
    let prev8 = &prev_sha[..8.min(prev_sha.len())];
    let head8 = &head_sha[..8.min(head_sha.len())];

    let changelog = |bullet: &str| {
        format!(
            "# Changelog\n\n## [9.9.8] — prev\n\nPrev prose.\n\n### Release notes\n\n\
             **Improvements**\n\n- prev bullet.\n\n\
             ## [9.9.9] — cut\n\nCut prose about the widget.\n\n### Release notes\n\n\
             **New**\n\n{bullet}\n"
        )
    };

    // (a) COVERAGE — the user-facing commit is named nowhere: the exact
    // class that once published a release carrying two rounds while its
    // section described only one.
    std::fs::write(
        dir.join("CHANGELOG.md"),
        changelog("- The widget refuses hostile input."),
    )
    .expect("write CHANGELOG");
    let out = run_gate(&dir, "9.9.9");
    assert!(
        !out.status.success(),
        "a shipped user-facing commit named nowhere in the section must be refused"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("COMPLETENESS"),
        "the refusal must name the completeness rule: {stderr}"
    );
    assert!(
        stderr.contains("feat: the widget refuses hostile input"),
        "the refusal must name the uncovered commit itself: {stderr}"
    );

    // (b) INTEGRITY — a citation that points at a commit this release does
    // not carry: a proof that proves nothing is worse than no proof. The
    // range's own commit is named (coverage passes) beside the previous
    // release's commit (integrity fails).
    std::fs::write(
        dir.join("CHANGELOG.md"),
        changelog(&format!(
            "- The widget refuses hostile input ({head8}).\n\
             - Also rides the previous change ({prev8})."
        )),
    )
    .expect("write CHANGELOG");
    let out = run_gate(&dir, "9.9.9");
    assert!(
        !out.status.success(),
        "a citation outside the release's range must be refused"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("CITATION"),
        "the refusal must name the citation rule: {stderr}"
    );
    assert!(
        stderr.contains(prev8),
        "the refusal must name the offending citation: {stderr}"
    );

    // (c) GREEN — the shipped commit cited, nothing else.
    std::fs::write(
        dir.join("CHANGELOG.md"),
        changelog(&format!("- The widget refuses hostile input ({head8}).")),
    )
    .expect("write CHANGELOG");
    let out = run_gate(&dir, "9.9.9");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "a section that names its shipped work must pass: {}{}",
        stdout,
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains("completeness:"),
        "the OK line must report the completeness verdict, or a disarmed arm \
         reads as a pass: {stdout}"
    );
    assert!(
        stdout.contains("1 candidate commit(s) named"),
        "the OK line must name the coverage count: {stdout}"
    );

    // (d) The skip is visible: the same green section in a repository-less
    // scratch passes with the skip PRINTED — a skip nobody can see is an
    // arm nobody can trust.
    let norepo = scratch(
        "completeness-norepo",
        &changelog(&format!("- The widget refuses hostile input ({head8}).")),
    );
    let out = run_gate(&norepo, "9.9.9");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "the shape checks must still pass without a repository: {}{}",
        stdout,
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains("completeness: skipped"),
        "the skip must be printed, never silent: {stdout}"
    );
}

/// The `plans` exemption is the plans-REPO mirror form only (`plans:` or
/// `plans(` at the subject's start) — a `plans/<series>` subject is a round
/// ledger that SHIPS and must be named in the released section. The
/// v1.29.44 completeness repair's lesson, red-first: the improvement series
/// renamed its subject prefix from `improveNN` (never exempted, always
/// listed) to `plans/improvements NN`, the bare `plans` token exempted the
/// whole series, and the gate ran green over a released section that
/// carried one slice of the release — the exact "carrying rounds while
/// describing one" shape the completeness arm exists to refuse, passing its
/// own gate. This pin failed against the bare-token script.
#[test]
fn the_plans_exemption_covers_the_plans_repo_form_not_a_plans_series() {
    let (dir, _prev_sha, feat_sha) = git_repo_scratch("plans-exemption");
    let feat8 = &feat_sha[..8.min(feat_sha.len())];

    // The round-ledger shape rides the range, then the mirror form rides
    // beside it, and the cut tag moves to include both.
    std::fs::write(dir.join("round.txt"), "the improvement round lands\n").expect("write round");
    git(&dir, &["add", "round.txt"]);
    git(
        &dir,
        &[
            "commit",
            "--quiet",
            "-m",
            "plans/improvements 21 S1: the widget round lands end to end",
        ],
    );
    let round_sha = git(&dir, &["rev-parse", "HEAD"]);
    let round8 = &round_sha[..8.min(round_sha.len())];
    std::fs::write(dir.join("mirror.txt"), "the plans pointer moves\n").expect("write mirror");
    git(&dir, &["add", "mirror.txt"]);
    git(
        &dir,
        &[
            "commit",
            "--quiet",
            "-m",
            "plans: sync the plans-repo pointer",
        ],
    );
    git(&dir, &["tag", "-f", "v9.9.9"]);

    let changelog = |body: &str| {
        format!(
            "# Changelog\n\n## [9.9.8] — prev\n\nPrev prose.\n\n### Release notes\n\n\
             **Improvements**\n\n- prev bullet.\n\n\
             ## [9.9.9] — cut\n\nCut prose about the widget.\n\n### Release notes\n\n\
             **New**\n\n{body}\n\n### Engineering record\n\n- named work.\n"
        )
    };

    // (a) RED — the round ledger is named nowhere: the gate must refuse and
    // the refusal must name the uncovered round commit itself, while the
    // mirror form stays exempt (the refusal names ONLY the round commit).
    std::fs::write(
        dir.join("CHANGELOG.md"),
        changelog(&format!("- The widget refuses hostile input ({feat8}).")),
    )
    .expect("write CHANGELOG");
    let out = run_gate(&dir, "9.9.9");
    assert!(
        !out.status.success(),
        "a shipped plans/<series> round commit named nowhere in the section \
         must be refused — the bare plans token exempted exactly this shape \
         and published an incomplete release"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("COMPLETENESS"),
        "the refusal must name the completeness rule: {stderr}"
    );
    assert!(
        stderr.contains("plans/improvements 21 S1: the widget round lands end to end"),
        "the refusal must name the uncovered round commit itself: {stderr}"
    );
    assert!(
        !stderr.contains("plans: sync the plans-repo pointer"),
        "the plans-REPO mirror form stays exempt — the refusal must not \
         demand a bullet for it: {stderr}"
    );

    // (b) GREEN — the round ledger named in the engineering record beside
    // the user-facing commit; the mirror commit needs no name.
    std::fs::write(
        dir.join("CHANGELOG.md"),
        changelog(&format!(
            "- The widget refuses hostile input ({feat8}).\n\n\
             ### Engineering record\n\n\
             - Candidate commits, one line each:\n\n  \
               - {round8} plans/improvements 21 S1: the widget round lands end to end"
        )),
    )
    .expect("write CHANGELOG");
    let out = run_gate(&dir, "9.9.9");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "a section that names its shipped round must pass: {}{}",
        stdout,
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains("2 candidate commit(s) named"),
        "the OK line must count the round ledger among the candidates: {stdout}"
    );
}

fn cargo_version(root: &Path) -> String {
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).expect("read Cargo.toml");
    manifest
        .lines()
        .find_map(|l| l.strip_prefix("version = \""))
        .and_then(|l| l.split('"').next())
        .expect("a version in Cargo.toml")
        .to_string()
}

/// The text of one version's section, heading through to the next `## [`.
fn section_body(changelog: &str, version: &str) -> Option<String> {
    let start = format!("## [{version}]");
    let mut out = String::new();
    let mut inside = false;
    for line in changelog.lines() {
        if line.starts_with("## [") {
            if inside {
                break;
            }
            inside = line.starts_with(&start);
            if inside {
                out.push_str(line);
                out.push('\n');
            }
            continue;
        }
        if inside {
            out.push_str(line);
            out.push('\n');
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

/// The notes block of one section: from its `### Release notes` line to the
/// section's end. Everything before it — the intro prose and any
/// engineering-record h3 the section carries — is not the block.
fn notes_block(section: &str) -> Option<&str> {
    let at = section.find("### Release notes")?;
    Some(&section[at..])
}

const WATCHED: &str =
    "# Apple's notes\n\n| Page | Read | Text | What it says | Step |\n|---|---|---|---|---|\n";

fn read_row(page: &str, day: &str, said: &str) -> String {
    format!("| `{page}` | {day} | 0123456789ab | {said} | none |\n")
}

fn notes_reader(args: &[&str], evidence: &Path) -> (bool, String) {
    let out = Command::new("bash")
        .arg(repo_root().join("scripts/apple-notes-read.sh"))
        .args(args)
        .arg("--evidence")
        .arg(evidence)
        .output()
        .expect("run the notes reader");
    let said = [out.stdout, out.stderr].concat();
    (
        out.status.success(),
        String::from_utf8_lossy(&said).to_string(),
    )
}

fn watch_folder(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("brain-notes-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn the_watch_refuses_an_unread_note() {
    let dir = watch_folder("check");
    let evidence = dir.join("evidence.md");
    let day = "2027-01-08";
    let check = |rows: &str| {
        std::fs::write(&evidence, format!("{WATCHED}{rows}\nAfter.\n")).expect("write");
        notes_reader(&["--check", "--day", day], &evidence)
    };
    let guidelines = read_row("app-review-guidelines", day, "nothing");
    let note = |on: &str, said: &str| read_row("macos-27_4-release-notes", on, said);

    for on in [day, "2027-01-01"] {
        let (fine, said) = check(&(note(on, "the chain rule") + &guidelines));
        assert!(fine, "{said}");
    }
    let later = note("2027-01-12", "to read")
        + &read_row("macos-27_5-release-notes", "2027-01-12", "to read");
    let (fine, said) = check(&(note(day, "the chain rule") + &guidelines + &later));
    assert!(
        fine,
        "a later read does not reopen an older release: {said}"
    );

    for (rows, page) in [
        (
            note("2026-12-31", "the chain rule") + &guidelines,
            "macos-27_4-release-notes",
        ),
        (
            note(day, "to read") + &guidelines,
            "macos-27_4-release-notes",
        ),
        (
            note("2027-01-02", "the chain rule") + &note(day, "to read") + &guidelines,
            "macos-27_4-release-notes",
        ),
        (note(day, "the chain rule"), "app-review-guidelines"),
        (
            note(day, "nothing") + &read_row("app-review-guidelines", "2026-12-31", "nothing"),
            "app-review-guidelines",
        ),
        (guidelines.clone(), "macos-27-release-notes"),
        (String::new(), "has no rows"),
    ] {
        let (fine, said) = check(&rows);
        assert!(!fine, "{rows}");
        assert!(
            said.contains("release_notes_unread") && said.contains(page),
            "{said}"
        );
    }
    std::fs::remove_file(&evidence).expect("remove");
    let (fine, said) = notes_reader(&["--check", "--day", day], &evidence);
    assert!(!fine && said.contains("release_notes_unread"), "{said}");

    let (fine, said) = notes_reader(
        &["--check"],
        &repo_root().join("docs/MACOS_27_RELEASE_EVIDENCE.md"),
    );
    assert!(
        fine || said.contains("release_notes_unread: not read in the seven days"),
        "{said}"
    );
    std::fs::remove_dir_all(&dir).expect("clean up");
}

#[test]
fn a_release_is_refused_while_a_note_is_unread() {
    let (dir, _, feat) = git_repo_scratch("watch");
    let feat = &feat.trim()[..8];
    let version = "9.9.9";
    let reader = "scripts/apple-notes-read.sh";
    std::fs::copy(repo_root().join(reader), dir.join(reader)).expect("copy the reader");
    std::fs::create_dir_all(dir.join("docs")).expect("mkdir docs");
    let run = |heading: &str, read: &str| {
        std::fs::write(
            dir.join("CHANGELOG.md"),
            format!("# Changelog\n\n## [{version}] \u{2014} {heading} \u{2014} drill\n\nIntro prose line.\n\n### Release notes\n\n**Security fixes**\n\n- the widget refuses hostile input ({feat}).\n\n## [9.9.8] \u{2014} 2027-01-01 \u{2014} before\n"),
        )
        .expect("write CHANGELOG");
        let rows = read_row("macos-27_4-release-notes", read, "the chain rule")
            + &read_row("app-review-guidelines", read, "nothing");
        std::fs::write(
            dir.join("docs/MACOS_27_RELEASE_EVIDENCE.md"),
            format!("{WATCHED}{rows}"),
        )
        .expect("write");
        let out = run_gate(&dir, version);
        let said = [out.stdout, out.stderr].concat();
        (
            out.status.success(),
            String::from_utf8_lossy(&said).to_string(),
        )
    };

    let (fine, said) = run("2027-01-08", "2027-01-05");
    assert!(
        fine && said.contains("Apple's notes: 2 pages read"),
        "{said}"
    );
    let (fine, said) = run("2027-01-20", "2027-01-05");
    assert!(!fine && said.contains("release_notes_unread"), "{said}");
    let (fine, said) = run("2027-01-02", "2027-01-05");
    assert!(
        fine && said.contains("Apple's notes: nothing was watched before 2027-01-05"),
        "{said}"
    );

    git(&dir, &["tag", "-d", "v9.9.9"]);
    let (fine, said) = run("2001-01-08", "2001-01-05");
    assert!(
        !fine && said.contains("release_notes_unread"),
        "a release without its tag is judged by today, not by its heading: {said}"
    );

    let bare = scratch(
        "nowatch",
        &std::fs::read_to_string(repo_root().join("CHANGELOG.md")).expect("read"),
    );
    let out = run_gate(&bare, &cargo_version(&repo_root()));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("Apple's notes: skipped"),
        "a tree without the reader says that it skipped"
    );
}

#[test]
fn a_changed_page_waits_for_a_reader() {
    let dir = watch_folder("read");
    let evidence = dir.join("evidence.md");
    let pages = dir.join("pages");
    std::fs::create_dir_all(&pages).expect("mkdir");
    std::fs::write(&evidence, format!("{WATCHED}\nAfter.\n")).expect("write");
    let from = pages.to_str().expect("utf-8").to_string();
    let save = |name: &str, text: &str| std::fs::write(pages.join(name), text).expect("save");
    let page = |text: &str, note: &str| {
        format!(
            r#"{{"abstract":[],"primaryContentSections":[{{"kind":"content","content":[{{"type":"paragraph","inlineContent":[{{"type":"text","text":"{text}"}}]}}]}}],"references":{{}},"schemaVersion":"{note}"}}"#
        )
    };
    let (_, listed) = notes_reader(&["addresses"], &evidence);
    assert!(
        listed
            .lines()
            .all(|line| line.starts_with("https://developer.apple.com/")),
        "{listed}"
    );
    let (_, first) = notes_reader(&["addresses", "--from", &from], &evidence);
    assert_eq!(first, listed, "an empty folder needs the index first");
    let (fine, said) = notes_reader(&["read", "--from", &from], &evidence);
    assert!(!fine && said.contains("release_notes_unread"), "{said}");
    save(
        "macos-release-notes",
        r#"{"topicSections":[{"title":"macOS 27","identifiers":["doc://x/macos-27_4-release-notes","doc://x/macos-27-release-notes"]},{"title":"macOS 26","identifiers":["doc://x/macos-26_6-release-notes"]}]}"#,
    );
    let (_, listed) = notes_reader(&["addresses", "--from", &from], &evidence);
    let wanted: Vec<&str> = listed
        .lines()
        .filter_map(|line| line.split(' ').nth(1))
        .collect();
    assert_eq!(wanted.len(), 8, "{listed}");
    assert!(
        wanted.contains(&"macos-27_4-release-notes") && !listed.contains("macos-26"),
        "{listed}"
    );
    let (fine, said) = notes_reader(&["read", "--from", &from, "--day", "2027-01-01"], &evidence);
    assert!(
        !fine && said.contains("is not saved"),
        "a page nobody saved is not a page that was read: {said}"
    );
    for name in &wanted {
        save(name, &page("first", "1"));
    }
    save(
        "app-review-guidelines",
        "<p>Last Updated: <b>October 16, 2026</b></p>",
    );

    let read = |day: &str| {
        let (fine, said) = notes_reader(&["read", "--from", &from, "--day", day], &evidence);
        assert!(fine, "{said}");
        std::fs::read_to_string(&evidence).expect("read")
    };
    let text = read("2027-01-01");
    assert_eq!(text.matches("| to read | - |").count(), 8, "{text}");
    assert!(
        text.contains("| `app-review-guidelines` | 2027-01-01 | October 16, 2026 | to read | - |"),
        "{text}"
    );
    assert!(text.ends_with("\n\nAfter.\n"), "{text}");
    assert_eq!(read("2027-01-01"), text, "the same day and text add no row");
    std::fs::write(
        &evidence,
        text.replace("| to read | - |", "| a rule | none |"),
    )
    .expect("write");

    save("macos-27_4-release-notes", &page("second", "1"));
    save("macos-27-release-notes", &page("first", "2"));
    let text = read("2027-01-06");
    assert!(
        text.contains("| `macos-27-release-notes` | 2027-01-06 |")
            && text.matches("| nothing | none |").count() == 7,
        "{text}"
    );
    let changed = text
        .lines()
        .find(|line| line.starts_with("| `macos-27_4-release-notes` | 2027-01-06"))
        .expect("a row");
    assert!(changed.ends_with("| to read | - |"), "{changed}");
    let text = read("2027-01-07");
    assert!(
        text.lines().any(
            |line| line.starts_with("| `macos-27_4-release-notes` | 2027-01-07")
                && line.ends_with("| to read | - |")
        ),
        "an unread page stays unread when it is fetched again: {text}"
    );
    std::fs::remove_dir_all(&dir).expect("clean up");
}
