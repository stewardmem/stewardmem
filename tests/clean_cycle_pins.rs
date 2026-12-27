//! R48 — the clean-cycle install: the STRUCTURAL, SCOPE and LAW half of the
//! battery, red-first.
//!
//! **Why this file is half a battery, and where the other half is.** A pin that
//! *calls* the new `deploy/` code cannot exist at the RED commit: the unit and
//! scripts do not exist yet, so the file would not COMPILE, and a battery that
//! does not compile is not a red battery. R46 and R47 hit the same wall and split
//! the same way. So:
//!
//!   * **structural / scope / law pins** (this file) read the tree as TEXT, run
//!     against the pre-R48 tree, and are RED here;
//!   * **behavioural pins** — the journal-mode refusal, the boot verification, the
//!     ship verb — land in `#[cfg(test)]` modules inside `src/` with the
//!     implementation, where they call the real code.
//!
//! **RED-first, and loudly.** A pin that reads a file R48 creates panics naming
//! the path — never a silent pass. The pins that assert an ABSENCE are green from
//! this commit and must stay green; that is their job.
//!
//! **Every pin here must be DEMONSTRATED TO BITE before the round is called
//! done.** That is not a platitude: R47 produced a real vacuous pin that passed
//! with its own bug reverted, and R48's own reference install shipped a stop
//! script that reported `clean stop` while the process was still running. A
//! finding recorded as "the pin would catch this" is worth nothing.

use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_repo(rel: &str) -> String {
    let path = repo_root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

/// Read a file R48 CREATES. A missing path is a loud, named failure — the pin
/// cannot pass vacuously on a tree where the round has not landed.
fn read_r48(rel: &str) -> String {
    let path = repo_root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "R48 must ship {} — it is absent at this tree ({e}). This pin reads the \
             round's own artifacts as text so the RED battery compiles against a tree \
             that does not have them yet; a silent pass here would be a guard that \
             covers nothing.",
            path.display()
        )
    })
}

fn exists(rel: &str) -> bool {
    repo_root().join(rel).exists()
}

/// The production region: everything before the first test module.
///
/// **Scoped to LINE-LEADING attributes on purpose.** An earlier draft split on
/// the bare substring, and a COMMENT in this very file that quoted a test
/// attribute silently truncated the region to nothing — which turned two pins
/// green-to-red for the wrong reason. The same trap is waiting for any source
/// file whose prose mentions a test attribute, so the boundary is matched where
/// it actually lives: at the start of a line.
fn production_region(src: &str) -> &str {
    let mut cut = src.len();
    for (i, line) in src.split_inclusive('\n').enumerate() {
        let _ = i;
        if line.trim_start().starts_with("#[cfg(test)]") {
            cut = line.as_ptr() as usize - src.as_ptr() as usize;
            break;
        }
    }
    &src[..cut]
}

/// Production minus `//`, `///` and `//!` lines.
fn code_region(src: &str) -> String {
    production_region(src)
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            !(t.starts_with("//") || t.starts_with("#[doc"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn walk_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            walk_rs_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}

/// Walk ALL files, not just `.rs`.
///
/// Separate from `walk_rs_files` because the round's artifacts are a `.service`
/// file and three `.sh` scripts — and the first draft of the non-vacuity pin
/// used the Rust walker over `deploy/`, found **zero files**, and the pin
/// reported it correctly. That is the self-pin working: the census it drives
/// was reading nothing.
fn walk_all_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            walk_all_files(&p, out);
        } else {
            out.push(p);
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// the gap (E2) — the round's primary deliverable
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn r48_the_linux_install_artifacts_exist() {
    for f in [
        "deploy/systemd/brain-server.service",
        "deploy/install.sh",
        "deploy/uninstall.sh",
        "deploy/clean-cycle-check.sh",
    ] {
        assert!(
            exists(f),
            "R48 must ship {f} — it is the round's primary deliverable"
        );
    }
}

/// E2: the unit hardens the pod. Each directive is a separate assertion so a
/// failure names the one that is missing.
#[test]
fn r48_the_systemd_unit_hardens_the_service() {
    let unit = read_r48("deploy/systemd/brain-server.service");
    for directive in [
        "NoNewPrivileges=true",
        "PrivateTmp=true",
        "ProtectHome=true",
        "ProtectSystem=strict",
        "ReadWritePaths=",
        "Restart=on-failure",
    ] {
        assert!(
            unit.contains(directive),
            "the unit must set `{directive}` — E2's least-privilege set, mirrored from the \
             measured docker-compose posture"
        );
    }
    assert!(
        !unit.contains("User=root") && !unit.contains("User= root"),
        "the unit must not run as root; it runs as a dedicated unprivileged user"
    );
}

/// E2: `TimeoutStopSec` must be EXPLICIT. The systemd default is 90s, and the
/// whole point of E2 is that the number is chosen from a measurement and stated
/// in the runbook, not inherited.
#[test]
fn r48_the_unit_has_an_explicit_timeout_stop_sec() {
    let unit = read_r48("deploy/systemd/brain-server.service");
    assert!(
        unit.contains("TimeoutStopSec="),
        "the unit must set TimeoutStopSec EXPLICITLY. E2 is that the stop budget is a \
         measured number in the file, not the systemd default nobody chose."
    );
    // and the measured value must be traceable to the runbook
    let runbook = read_r48("docs/clean-cycle.md");
    assert!(
        runbook.contains("TimeoutStopSec"),
        "the runbook must state the measured stop budget — a number in a unit file with no \
         stated derivation is the guess E2 and KILL 4 exist to prevent"
    );
}

/// E5: the stop is SURGICAL. It matches an absolute BINARY path — never a
/// database path, never a port. This is the bug the reference install shipped.
#[test]
fn r48_the_stop_targets_the_absolute_binary_path() {
    let stop = read_r48("deploy/clean-cycle-check.sh");
    let install = read_r48("deploy/install.sh");
    // the stop must not key on a DB path (it lives in the ENVIRONMENT, not argv)
    for f in [stop.as_str(), install.as_str()] {
        assert!(
            !f.contains("pkill -f 'brain-demo/active") && !f.contains("pkill -TERM -f 'brain"),
            "the stop must not match on a database path. BRAIN_DB_PATH lives in the \
             ENVIRONMENT, not in argv, so `pkill -f` on it matches NOTHING and the script \
             reports a clean stop while the process is still running. That is the exact \
             defect the R48 reference install shipped (E5)."
        );
    }
    assert!(
        stop.contains("/home/") || stop.contains("/usr/local/bin") || stop.contains("BIN="),
        "the stop must target the service by an absolute binary path, so it cannot match a \
         sibling install of the same binary name"
    );
}

/// AUDIT_LAYER_1 S1 (F5, N5), BSD-measured; GNU `sed`/`install` parity is
/// owed. `--data` and `--prefix` are operator input that reaches `sed` and
/// `install -d` unchecked: a `#` in either aborted install.sh halfway, with
/// the binaries and unit copied; an `&` rewrote the unit's path silently; and
/// an existing directory was re-owned (`install -d -o brain -m 0750` applies
/// to a directory that already exists). The stamp script wrote the hardcoded
/// path too, so a store at another `--data` was never stamped.
#[test]
fn s1_install_refuses_a_path_it_would_corrupt_or_reown() {
    let install = read_r48("deploy/install.sh");
    for (phrase, why) in [
        (
            "--data and --prefix must be absolute paths",
            "install.sh must refuse a path outside [A-Za-z0-9/._-]: a `#` aborts the sed, an \
             `&` rewrites the unit",
        ),
        (
            "would re-own it",
            "install.sh must refuse an existing directory that holds no brain.db: install -d \
             re-owns it",
        ),
    ] {
        assert!(install.contains(phrase), "{why}: `{phrase}` is absent");
    }
    // the refusal sits BEFORE anything is written
    let refuse_at = install
        .find("--data and --prefix must be absolute paths")
        .expect("the refusal phrase is present");
    for later in ["groupadd", "install -m 0755", "daemon-reload"] {
        let at = install.find(later).unwrap_or(usize::MAX);
        assert!(refuse_at < at, "the path refusal must precede `{later}`");
    }
    // the stamp follows --data: an unquoted heredoc interpolates the validated path
    assert!(
        install.contains("date -Is > \"$DATA/.shutdown-clean\""),
        "the stamp script must write under $DATA, the directory the operator named"
    );
    assert!(
        !install.contains("<<'EOS'") && install.contains("<<EOS"),
        "the stamp heredoc must interpolate: a quoted delimiter writes the literal `$DATA`"
    );
}

/// AUDIT_LAYER_1 S1 (N7), static — systemd runs on Linux only; the `pgrep`
/// matching itself was replayed on macOS with stand-in processes (register
/// row S1A-09). The stop loop matched one path,
/// `$(dirname "$0")/../target/release/<bin>`: the SOURCE tree's. The unit runs
/// `$PREFIX/bin/<bin>`, which that pattern never names, so a re-run with the
/// service live found nothing to stop, replaced the binary under the running
/// kernel, and printed `systemctl start` — a no-op on an active unit. The R48
/// pin above stayed green throughout: it reads clean-cycle-check.sh as "the
/// stop", a script with no stop in it, and its second assertion is met by
/// that script's own `BIN=` default.
#[test]
fn s1_the_install_stop_matches_the_installed_binary() {
    let install = read_r48("deploy/install.sh");
    assert!(
        install.contains(r##"for running in "$PREFIX/bin/$b" "$src"; do"##),
        "the stop loop must try the INSTALLED path ($PREFIX/bin/$b) before the source-tree one"
    );
    assert!(
        install.contains(r##"pgrep -f "^$running( |$)""##),
        "the stop pattern must be anchored: unanchored, `/usr/local/bin/brain` also names \
         `/usr/local/bin/brain-server`"
    );
    assert!(
        install.contains(r##"pkill -TERM -f "^$running( |$)""##),
        "the signal must go to the same anchored pattern the lookup used"
    );
}

/// AUDIT_LAYER_1 S1 (F6, and two things the same step left unsaid). The
/// script was run on macOS against a scratch store, before and after (register
/// row S1A-11). The anchor output went to `/tmp/.brain-anchor.$$`: a name
/// anyone can predict in a directory anyone can write, created by a shell
/// redirect that follows a planted symlink. The pass line said "anchor
/// recorded" while the line to record went to that file and was deleted with
/// it. And the `sqlite3` reads leave a `-wal`/`-shm` pair owned by whoever
/// runs the check — root on a default install, where the service runs as its
/// own user and cannot write them.
#[test]
fn s1_the_morning_check_shows_the_anchor_and_leaves_the_store_writable() {
    let check = read_r48("deploy/clean-cycle-check.sh");
    assert!(
        !check.contains(".brain-anchor.$$"),
        "the anchor output must not go to a predictable name in /tmp"
    );
    assert!(
        check.contains("mktemp "),
        "the anchor output must go to a file mktemp created"
    );
    // the line the pass message tells the operator to record is printed
    let shown = check
        .lines()
        .skip_while(|l| !l.contains("record it OFF-HOST"))
        .skip(1)
        .take(2)
        .any(|l| l.contains("\"$OUT\""));
    assert!(
        shown,
        "the anchor output must be printed on success, not only deleted"
    );
    assert!(
        check.contains("chown \"$owner\" \"$DB-wal\" \"$DB-shm\""),
        "a -wal/-shm pair the check brought into being must be handed to the store's owner"
    );
    for deleted in ["rm -f \"$DB-wal\"", "rm -f \"$DB-shm\""] {
        assert!(
            !check.contains(deleted),
            "the check must never delete `{deleted}`: the pair can belong to a server that \
             started while the check ran"
        );
    }
}

/// E1: uninstall must NEVER destroy state. A rollback that deletes the database
/// is a data-loss incident wearing a maintenance script.
#[test]
fn r48_uninstall_never_deletes_the_data_directory() {
    let text = read_r48("deploy/uninstall.sh");
    for forbidden in [
        "rm -rf $DATA",
        "rm -rf ${DATA",
        "rm -rf \"$DATA",
        "rm -fr $DATA",
    ] {
        assert!(
            !text.contains(forbidden),
            "uninstall.sh contains `{forbidden}`. The data directory is the customer's; \
             uninstall removes the unit, not the state. A maintenance script that deletes \
             the database is a data-loss incident with a friendly name."
        );
    }
    assert!(
        text.contains("systemctl") || text.contains("disable"),
        "uninstall must at least stop and disable the unit"
    );
}

/// E1: install must REFUSE to clobber an existing store rather than overwrite it.
#[test]
fn r48_install_refuses_to_clobber_existing_data() {
    let text = read_r48("deploy/install.sh");
    assert!(
        text.contains("-e")
            || text.contains("refus")
            || text.contains("already exists")
            || text.contains("EXIT"),
        "install.sh must refuse to overwrite an existing data directory. A silent \
         overwrite of a customer's database during an upgrade is unrecoverable."
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// the KILL gate (E4) — journal_mode is fail-closed
// ─────────────────────────────────────────────────────────────────────────────

/// E4: after migration, READ BACK the journal mode and refuse unless it is
/// `wal`. This is the round's KILL condition 3.
#[test]
fn r48_the_journal_mode_readback_refuses_when_not_wal() {
    let migration = read_repo("src/migration.rs");
    let code = code_region(&migration);
    assert!(
        code.contains("journal_mode"),
        "src/migration.rs must read back the journal mode — the pragma is set at :57 inside \
         an execute_batch that SUCCEEDS even when the mode silently stays 'delete'"
    );
    assert!(
        code.contains("query_row") || code.contains("query_one") || code.contains("pragma_update"),
        "the readback must actually QUERY the mode; setting it is not checking it"
    );
    // THE CONJUNCT THAT MATTERS. The first draft of this pin checked each
    // condition INDEPENDENTLY and passed vacuously on the pre-R48 tree:
    // `journal_mode` is satisfied by the SETTING at :57, `query_row` and `Err`
    // are satisfied by unrelated code elsewhere in the file. The distinguishing
    // feature of a real readback is the COMPARISON LITERAL — `"wal"`, lowercase and
    // quoted, which the `PRAGMA journal_mode=WAL` string does not contain. Measured
    // absent from migration.rs's production region today.
    assert!(
        code.contains("\"wal\"") || code.contains("'wal'"),
        "the readback must COMPARE the queried mode against the literal \"wal\". \
         `PRAGMA journal_mode=WAL` sets it; it does not check it. Without a \
         comparison there is no readback, only a hope."
    );
    assert!(
        code.contains("Err") || code.contains("bail") || code.contains("anyhow"),
        "a mode that is not `wal` must be an Err — the boot refuses, loudly, naming the cause"
    );
}

/// E4's premise, checked the right way round. The round's FIRST draft of this
/// pin asserted the readback was ABSENT — which is a pin that goes GREEN the
/// moment the round lands, i.e. a pin R48's own implementation falsifies.
/// Corrected: the property is that the readback lives in the **production**
/// region, which is the thing that is currently false.
#[test]
fn r48_the_journal_mode_readback_lives_in_the_production_region() {
    let migration = read_repo("src/migration.rs");
    let prod = production_region(&migration);
    let checks_mode = prod.lines().any(|l| {
        l.contains("journal_mode") && (l.contains("query_row") || l.contains("query_one"))
    });
    assert!(
        checks_mode,
        "the journal-mode readback must be in src/migration.rs's PRODUCTION region. \
         Today the ONLY assertion on the mode is src/workflow/host.rs:765, which sits \
         inside that file's #[cfg(test)] block — a test proves the code works, it does \
         not make the server refuse anything (E4)."
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// the runbook's hard-won facts (E7, E8, and §23(b))
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn r48_the_runbook_never_says_copy_only_the_db_file() {
    let text = read_r48("docs/clean-cycle.md");
    assert!(
        !text.contains("cp brain.db /") && !text.contains("rsync brain.db "),
        "the runbook must never instruct copying brain.db ALONE. Separating the database \
         from its -wal file 'might [lose committed transactions], or the database file \
         might become corrupted' (sqlite.org/wal.html §4). Any generic 'just copy the .db' \
         advice is a data-loss bug wearing a backup's clothing (E7)."
    );
    assert!(
        text.contains("-wal") && text.contains("-shm"),
        "the runbook must name BOTH sidecar files travelling with the database (E7)"
    );
    assert!(
        text.to_lowercase().contains("quiesce") || text.to_lowercase().contains("stop the service"),
        "the runbook must state the QUIESCE-BEFORE-COPY rule: a copy taken while the \
         service is running is not consistent (E7)"
    );
}

#[test]
fn r48_the_runbook_states_the_network_filesystem_prohibition() {
    let text = read_r48("docs/clean-cycle.md");
    let low = text.to_lowercase();
    assert!(
        low.contains("network filesystem") || low.contains("nfs"),
        "the runbook must state the network-filesystem prohibition (E8)"
    );
    assert!(
        low.contains("locking") || low.contains("ext4") || low.contains("xfs"),
        "the runbook should give the reason (advisory locking / a local block filesystem), \
         not just the rule — an operator who does not know WHY will mount the NAS anyway"
    );
}

/// §23(b) of RA 10173 governs the off-site vault: transporting sensitive PI off
/// government property needs the agency head's approval.
#[test]
fn r48_the_runbook_names_the_offsite_approval_requirement() {
    let text = read_r48("docs/clean-cycle.md");
    assert!(
        text.contains("23(b)") || text.contains("agency head") || text.contains("approv"),
        "the runbook must name the §23(b) off-site approval requirement. An off-site \
         vault of citizen records is a documented, signed exception — not a free choice."
    );
    assert!(
        !text.to_lowercase().contains("is compliant") && !text.contains("RA 10173 compliance"),
        "the runbook must not state a COMPLIANCE conclusion. The instruments say what they \
         say; a Philippine counsel confirms scope."
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// the scope + the laws (E7, E11, E12, KILL 1, KILL 5)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn r48_adds_no_table_no_stamp_no_dependency() {
    let layout = read_repo("src/storage_layout.rs");
    assert!(
        layout.contains("LATEST_KNOWN_SCHEMA: &str = SCHEMA_VERSION_V1_32_44;"),
        "the schema stamp is re-pinned by each schema round: R48 adds no table and no stamp \
         (the ceiling itself is re-pinned by each schema round — R57b moved it, for the \
         trace citation, R60 moved it for the disproof condition's six columns on `claims`, \
         the scope round moved it for the seventh, the per-domain axis round moved it for \
         `knowledge_domain_versions`, the model-citation-key round moved it for \
         `delivery_traces`' registry-key pair, the proposal-edge round moved it for \
         `proposals.promoted_chunk_id`, the approve-action round moved it for the roster's \
         manages column, the uninstall round moved it for the register's removed_at column, \
         the LL-04 round moved it for the chat turn's support_decision verdict column, \
         IMPROVE05 moved it for the documents row's OCR provenance, IMPROVE07 moved it \
         for the knowledge row's scholarly provenance column, IMPROVE08 moved it \
         for the research watch's three tables, IMPROVE11 moved it \
         for the HITL decision-event ledger, IMPROVE13 moved it \
         for the MemForm provenance stamps, IMPROVE15 moved it \
         for the CustomerProvenance schema act — the appeal's provenance \
         value joining the derived_from CHECK, GOVPACK-1 moved it for \
         the policy-anchor registry's two tables, and SI0 moved it for \
         the scaffold registry's three tables)"
    );
    let manifest = read_repo("Cargo.toml");
    let deps = manifest
        .split("[dependencies]")
        .nth(1)
        .and_then(|rest| rest.split("\n[").next())
        .expect("a [dependencies] section");
    let names: Vec<&str> = deps
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && l.contains('='))
        .filter_map(|l| l.split('=').next())
        .map(str::trim)
        .collect();
    assert_eq!(
        names.len(),
        62,
        "the dependency count is 62 — the chat interview (2026-12-27) moved it 61 → 62 with the \
         brain-interview-core workspace path edge (workspace-internal, no registry source, \
         no checksum; serde, serde_json, sha2 and hex are already locked at this root, so \
         the lock gains one [[package]] entry and no crate from a registry); RP0 \
         (2026-11-29) moved it 60 → 61 with the \
         brain-coder-core workspace path edge (the coding executor body's skeleton — \
         the GJC→Rust port's protocol vocabulary, agent events, and typed error; \
         workspace-internal, no registry source, no checksum — brain-engine-sdk, \
         serde, and serde_json are already locked at this root, so the lock gains \
         one [[package]] entry and zero registry crates); SI0 (2026-11-28) moved it \
         59 → 60 with the \
         brain-scaffold-core workspace path edge (the scaffold registry's decision \
         core; workspace-internal, no registry source, no checksum — rusqlite is \
         already locked at this root, so the lock gains one [[package]] entry and \
         zero registry crates); C0 (2026-11-27) moved it 58 → 59 with the \
         brain-code-core workspace path edge (the code-index substrate crate; \
         the same class as the R5 brain-evolve-core edge — workspace-internal, \
         no registry source, no checksum; the crate's OWN tree-sitter set is \
         the crate's Cargo.toml, not the kernel's); each later round that legitimately \
         adds one re-pins the ceiling (the knowledge-version axis extraction moved it \
         52 → 53 with the brain-evolve-core workspace path edge; C2 moved it 53 → 55 with \
         blake2 + flate2 — both ALREADY in the lock as transitives, declared directly for \
         the pack key's verifier and the pack archive's gzip framing, zero new crates; \
         IMPROVE04 moved it 55 → 57 with pdf-extract + lopdf — lopdf was ALREADY in the \
         lock as pdf-extract's transitive, declared directly for the page-count \
         cross-check, so the graph gains ONE new crate — the deny gate's named act; \
         IMPROVE15 moved it 57 → 58 with askama — the thin customer portal's \
         build-time templates, the stack the round preregistered; the lock gains FIVE \
         crates (askama, askama_derive, askama_parser, basic-toml, winnow), \
         the deny gate's bans/licenses/sources green on all five) (found {}: {names:?})",
        names.len()
    );
    // the round's completeness half: the guard must not pass on an empty round
    assert!(
        exists("deploy/systemd/brain-server.service"),
        "the round's primary deliverable is part of the change set"
    );
}

/// KILL 1's receipt as a SOURCE property: R48 adds no route, so both guard
/// tables must still carry exactly the rows they carried at the round's open.
/// (The byte-untouched proof proper is the `git diff` in §6; this is the cheap
/// in-suite version, and it is deliberately a COUNT rather than a grep for a
/// marker R48 was never going to add.)
#[test]
fn r48_the_route_tables_are_unchanged() {
    // This pin froze the tables at R48's close and was an exact `assert_eq!`.
    // It has been RETIRED TWICE by a round that adds routes, deliberately and
    // with the numbers recorded rather than deleted: the create loop added six
    // surfaces across five distinct paths (coverage +5, authz +6), and the
    // agreement-labelling path added three distinct paths (coverage +3, authz
    // +3), taking the tables to 217 and 203.
    //
    // A pin that says "still exactly N" cannot survive a round that is allowed
    // to add routes, and a round that quietly edited the constant instead would
    // have turned R48's scope proof into a rubber stamp. The successor is the
    // create-loop suite's `route_tables_count_six_more_rows_than_the_prior_freeze`,
    // which states the same property positively and cannot be satisfied by
    // deleting rows.
    // +3 rows (229/217): IMPROVE15's customer journey — the chain-projected
    // transparency read (GET /clients/{name}/journey), the appeal's filing
    // door (POST /clients/{name}/appeals), and the customer's DSAR/erase
    // request door (POST /clients/{name}/requests); openapi.yaml +
    // docs/api.md + gen:api landed in the same commits — a named act, not
    // drift.
    // +4 rows (233): the scaffold registry's four surfaces (SI0, A-4,
    // 2026-11-29) - the two reads, the propose act, the sign. A named act,
    // not drift.
    // +1 row (234): rp8-replan W5's POST /v1/pi/stream (2026-12-03) - the
    // pi-native model proxy (no tool execution); openapi.yaml + docs/api.md
    // + gen:api in the same commit. A named act, not drift.
    // +2 rows (237): the day sheet (plan 01, 2026-12-13) — /work/entries and
    // /work/entries/{id}. The PLAN's day-2 exit wrote 239 assuming four rows
    // (one per method); the table's convention is PATHS, not methods — the
    // chat store's four methods were three rows. Derived, not hand-typed;
    // the deviation from the plan's arithmetic is named here. openapi.yaml +
    // the guard tables + gen:api in the same commit. A named act, not drift.
    // +3 rows (240): the targets (plan 02, 2026-12-13) — /work/targets,
    // /work/targets/{id}, /work/targets/{id}/check-in. Same convention, same
    // commit shape. A named act, not drift.
    // +2 rows (242): the day sheet (plan 03, 2026-12-13) — /work/day-sheet
    // (the folded read) and /work/day-sheet/share (the explicit act). Same
    // commit shape. A named act, not drift.
    // +1 row (243): POST /chat/sessions/{session}/branch (2026-12-17) — copy a
    // chat up to one answer into a new session. Additive; a named act, not
    // drift.
    // +4 rows (247): the job ledger (2026-12-20) — /jobs, /jobs/events,
    // /jobs/{id} and /jobs/{id}/cancel. Additive; a named act, not drift.
    // +4 rows (251): the folder grants (2026-12-20) — /grants, /grants/{id},
    // /grants/{id}/report and /coding/projects. Additive; a named act, not
    // drift.
    // +2 rows (253): the records as files (2026-12-20) — /ump/manifest and
    // /ump/file/{id}. Additive; a named act, not drift.
    // +1 row (254): GET /proof (2026-12-23) — a kernel proves which app started
    // it, before any bearer is sent. Additive; a named act, not drift.
    const OPEN_ROUTES: usize = 254;
    // +4 rows (208): the chat session store — the listing GET, the turn-page
    // GET, and the {session} path carrying PATCH rename (Write) and DELETE
    // erase (Read, the erasure posture) — a named act, not drift.
    // +1 row (221/209): the hand-down act — Admin-only, behind the
    // conformance precondition — a named act, not drift.
    // +1 row (222/210): IMPROVE04's POST /ingest/document (Write) — the
    // document-ingestion core; openapi.yaml + docs/api.md updated in the
    // same commit — a named act, not drift.
    // +1 row (223/211): IMPROVE07 S2's POST /scholar/fetch (Write) — the
    // scholarly fetch through the markdown door.
    // +1 row (224/212): IMPROVE07 S3's POST /scholar/override (Admin) —
    // the audited HITL retraction lift. Both named acts, not drift; the
    // contract rows landed in the same commits.
    // +1 row (225/213): IMPROVE08 S3's POST /watch/tick (Admin) — the
    // research watch's per-lane tick; openapi.yaml + docs/api.md + the
    // spire floors moved in the same commit — a named act, not drift.
    // +1 row (226/214): IMPROVE08 S4's POST /research/synthesize (Admin) —
    // the explicit per-task synthesis act (RW-2's only invocation site);
    // the contract rows landed in the same commit — a named act, not drift.
    // +4 rows (221): the scaffold registry's four gates (SI0, 2026-11-29)
    // — two Reads on global, two Writes; the sign's capability work lives
    // in the handler's role gate per A-9. A named act, not drift.
    // +1 row (222): SI1's bench-runs recording route (2026-11-30) — the
    // POST's Write gate beside the existing Read (A-3's shape: the CLI
    // computes, the route records). A named act, not drift.
    // +1 row (223): rp8-replan W5's POST /v1/pi/stream (2026-12-03) - Read
    // on global, the /chat/turns posture (a model call, no store read or
    // write). A named act, not drift.
    // +3 rows (227): the day sheet (plan 01, 2026-12-13) — the listing's
    // Read row first on the shared path, then Write; the {id} pair carries
    // PATCH (Write, the per-method truth) and DELETE (registered last, its
    // method's row this one). The plan's 228 assumed one gate row per
    // method on four routes; the DELETE reuses the {id} Write row's path —
    // the (path, action) convention. Derived, not hand-typed. A named act,
    // not drift.
    // +4 rows (231): the targets (plan 02, 2026-12-13) — the listing's Read
    // + the create's Write on /work/targets; the {id} Write (check-in and
    // abandon share the path, no Read method exists there); the check-in
    // sub-path's own Write. A named act, not drift.
    // +2 rows (233): the day sheet (plan 03, 2026-12-13) — the read is
    // Read; the share is Write (it produces a document that leaves the
    // person's screen, and it audits). A named act, not drift.
    // +1 row (234): the chat branch's Write gate (2026-12-17). A named act, not
    // drift.
    // +6 rows (240): the job ledger (2026-12-20) — a Read and a Write on /jobs
    // and on /jobs/{id}, the stream's Read, the cancel's Write. Starting a
    // reindex asks for Admin in the handler. A named act, not drift.
    // +5 rows (245): the folder grants (2026-12-20) — a Read and a Write on
    // /grants, the Write on /grants/{id} and on its report, the Read on
    // /coding/projects. A `coding` grant asks for Admin in the handler. A named
    // act, not drift.
    // +2 rows (247): the records as files (2026-12-20) — a Read on each of
    // /ump/manifest and /ump/file/{id}. A named act, not drift.
    // +1 row (248): GET /proof (2026-12-23) — public by design: it is asked
    // before any bearer is sent. A named act, not drift.
    const OPEN_GATES: usize = 248;

    let guards = read_repo("src/server/router/route_guards.rs");
    let between = |start: &str| -> String {
        let tail = guards
            .split(start)
            .nth(1)
            .unwrap_or_else(|| panic!("{start} must still be declared"));
        tail.split("];").next().unwrap_or("").to_string()
    };
    let routes = between("pub const OPENAPI_ROUTES")
        .lines()
        .filter(|l| l.trim_start().starts_with('"'))
        .count();
    let gates = between("pub const AUTHZ_GATES")
        .lines()
        .filter(|l| l.trim_start().starts_with('('))
        .count();
    assert_eq!(
        routes, OPEN_ROUTES,
        "OPENAPI_ROUTES holds {routes} rows; the count moves only with a round that names its routes (rp8-replan W5, 2026-12-03, moved it 233 -> 234 with POST /v1/pi/stream; chat-truth-contract C2, 2026-12-05, moved it 234 -> 235 with POST /chat/coding/runs)"
    );
    assert_eq!(
        gates, OPEN_GATES,
        "AUTHZ_GATES holds {gates} rows; the count moves only with a round that names its gates (rp8-replan W5, 2026-12-03, moved it 222 -> 223 with POST /v1/pi/stream's Read gate; chat-truth-contract C2, 2026-12-05, moved it 223 -> 224 with POST /chat/coding/runs's Write gate)"
    );

    let role = read_repo("src/role.rs");
    let presets = role
        .split("pub const PRESETS_RAW")
        .nth(1)
        .and_then(|r| r.split("];").next())
        .expect("PRESETS_RAW must still be declared");
    assert_eq!(
        presets.matches("\"name\":").count(),
        19,
        "the role vocabulary moved to 16 presets as a NAMED ACT (C3, plan 28 \
         §3.2/§3.3: the 15th and 16th are the vertical staff — `educator` on \
         the clinician pattern, `advisor` on the recruiter pattern with its \
         write path pinned to the proposal queue; both recorded on \
         SHARED_POOL_ROLES' absence rows) and to 17 as a NAMED ACT (SI0, \
         A-9, 2026-11-29: `scaffold-signer` — read + scaffold_sign, the \
         registry's one promotion act's own grant) and to 18 as a NAMED ACT \
         (M27-6: `surface`, the Mac's system surfaces, on SHARED_POOL_ROLES \
         with its reason) and to 19 as a NAMED ACT (M27-6: `surface-text`, \
         the one role that reads its named owners' text); the freeze's arity \
         tracks the named count, never a silent bump"
    );
}

/// E12: the up-only floor cannot catch a same-round deletion. This pin can.
#[test]
fn r48_the_rounds_own_test_count_did_not_drop() {
    const ROUND_OPEN_FLOOR: usize = 2_376;
    let spire = read_repo("src/spire_inventory.rs");
    let floor_line = spire
        .lines()
        .find(|l| l.contains("const CRATE_TEST_FLOOR: usize"))
        .expect("CRATE_TEST_FLOOR must still be declared");
    let floor: usize = floor_line
        .split('=')
        .nth(1)
        .and_then(|s| s.trim().trim_end_matches(';').replace('_', "").parse().ok())
        .expect("CRATE_TEST_FLOOR must be a usize literal");
    assert!(
        floor >= ROUND_OPEN_FLOOR,
        "CRATE_TEST_FLOOR fell to {floor}; it is UP ONLY"
    );
    let mut files = Vec::new();
    walk_rs_files(&repo_root().join("src"), &mut files);
    walk_rs_files(&repo_root().join("tests"), &mut files);
    let measured: usize = files
        .iter()
        .map(|p| {
            std::fs::read_to_string(p)
                .unwrap_or_default()
                .matches("#[test]")
                .count()
        })
        .sum();
    assert!(
        measured >= floor,
        "the walk measures {measured} but the floor is {floor}"
    );
    // and the REDUCTION the up-only floor cannot see: the round must not have
    // lost pins relative to its own base.
    assert!(
        measured >= 2_380,
        "the walk measures {measured}; at R48's open it was 2,380 (2,376 floor + the four \
         pins R47's wire fix added). A same-round deletion still clears the up-only floor — \
         that is E12, and this is the assertion the floor cannot make."
    );
}

/// KILL 5: the singularity law.
#[test]
fn r48_single_authorize_decision_still_holds() {
    let mut files = Vec::new();
    walk_rs_files(&repo_root().join("src"), &mut files);
    let mut sites: Vec<String> = Vec::new();
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap_or_default();
        if code_region(&text)
            .lines()
            .any(|l| l.trim_start().starts_with("pub fn authorize("))
        {
            sites.push(f.display().to_string());
        }
    }
    assert_eq!(
        sites.len(),
        1,
        "exactly ONE `pub fn authorize` may exist in src/ (found {sites:?})"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// the non-vacuity self-pin
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn r48_the_battery_scan_is_not_vacuous() {
    let mut files = Vec::new();
    walk_all_files(&repo_root().join("deploy"), &mut files);
    assert!(
        !files.is_empty(),
        "the deploy/ walk found no files; a guard that scans nothing must not smile. \
         NOTE the walker must be the ALL-FILES one: a .rs-only walker finds nothing \
         in a tree made of a .service file and shell scripts."
    );
    let total: usize = files
        .iter()
        .map(|f| std::fs::read_to_string(f).map(|t| t.len()).unwrap_or(0))
        .sum();
    assert!(
        total > 500,
        "the deploy tree totals {total} bytes; too small to be the round"
    );

    // IN-BAND red-proof: the same walker over a non-existent dir must be empty.
    let mut empty: Vec<PathBuf> = Vec::new();
    walk_all_files(&repo_root().join("deploy/definitely-not-here"), &mut empty);
    assert!(
        empty.is_empty(),
        "the red-proof walk must find nothing; if it finds files the walker's join is wrong"
    );

    // and the census the pins drive is the REAL one
    let unit = read_r48("deploy/systemd/brain-server.service");
    assert!(
        unit.contains("NoNewPrivileges"),
        "the census the pins drive is reading something other than the round's unit"
    );
}
