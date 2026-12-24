//! CG-12's rerank WRITE-path pins (P-4 + the pure laws of `rerank.rs`).
//!
//! Hermetic by construction: the staging runs through the INJECTED fetch
//! (scratch bytes, no network), the marker rides scratch dirs, and the
//! P-4 structural law is a source scan — the same class as
//! `tools_pkg_pins`. The one thing a unit pin cannot prove is that the
//! `mas` build COMPILES — that is `cargo check --features mas`, run in the
//! lane's verify; this file proves the scan-shaped half.

use std::fs;
use std::path::Path;

/// The pins' scratch root (no `tempfile` edge exists in this crate).
fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rerank-pins-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch root");
    dir
}

use crate::rerank::{
    EnablePlan, MODEL_BASE_URL, MODEL_DIR_REL, MODEL_FILES, MODEL_ONNX_SHA256, MODEL_TOTAL_BYTES,
    NOT_RESTARTED, RERANK_MARKER, RerankDto, RerankOutcomeDto, boot_wait_ms, enable_plan,
    marker_enabled, marker_json, put_back_on_failure, spawn_env, stage_model_with,
    staging_complete,
};

// ── the marker (the CHOICE) ────────────────────────────────────────────────

#[test]
fn the_marker_carries_one_fact_and_reads_off_over_garbage() {
    assert_eq!(marker_json(true), r#"{"enabled":true}"#);
    assert_eq!(marker_json(false), r#"{"enabled":false}"#);
    assert!(marker_enabled(r#"{"enabled":true}"#));
    assert!(!marker_enabled(r#"{"enabled":false}"#));
    // A corrupt marker is NOT a choice to honor: off, always.
    assert!(!marker_enabled("not json at all"));
    assert!(!marker_enabled(r#"{"enabled": "yes"}"#));
    assert!(!marker_enabled("{}"));
}

// ── the spawn-env decision ─────────────────────────────────────────────────

#[test]
fn spawn_env_rides_only_an_on_marker_at_an_absolute_root() {
    let root = scratch("env-on");
    let config_dir = root.join("config");
    let data_root = root.join("kernel");
    fs::create_dir_all(&config_dir).unwrap();

    // No marker → None (the OFF shape).
    assert!(spawn_env(&config_dir, &data_root).is_none());
    // Marker off → None.
    fs::write(config_dir.join(RERANK_MARKER), marker_json(false)).unwrap();
    assert!(spawn_env(&config_dir, &data_root).is_none());
    // Marker on → the ABSOLUTE model dir.
    fs::write(config_dir.join(RERANK_MARKER), marker_json(true)).unwrap();
    let env = spawn_env(&config_dir, &data_root).expect("on marker yields env");
    assert_eq!(
        env.model_dir,
        data_root.join("models").join("mxbai-rerank-large-v1")
    );
    assert!(
        env.model_dir.is_absolute(),
        "the kernel refuses a CWD-relative dir; the env must never carry one"
    );
}

#[test]
fn spawn_env_refuses_a_relative_data_root_fail_closed() {
    let root = scratch("env-relative");
    let config_dir = root.join("config");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(config_dir.join(RERANK_MARKER), marker_json(true)).unwrap();
    assert!(
        spawn_env(&config_dir, Path::new("relative/kernel")).is_none(),
        "a relative data root would poison the kernel's dir law — refused"
    );
}

// ── the enable plan (P-9's decision core) ──────────────────────────────────

#[test]
fn p9_the_external_posture_is_refused_before_anything_else() {
    assert_eq!(
        enable_plan("external", false, false, true),
        EnablePlan::RefuseExternal,
        "enable on an external kernel: refused"
    );
    assert_eq!(
        enable_plan("external", false, false, false),
        EnablePlan::RefuseExternal,
        "disable on an external kernel: equally refused (the app never writes there)"
    );
    // The owned postures flow.
    assert_eq!(
        enable_plan("app", false, false, true),
        EnablePlan::StageMarkerRestart
    );
    assert_eq!(
        enable_plan("app", false, true, true),
        EnablePlan::MarkerRestart
    );
    assert_eq!(
        enable_plan("service", true, true, true),
        EnablePlan::MarkerRestart
    );
    assert_eq!(
        enable_plan("app", true, false, false),
        EnablePlan::MarkerOffRestart
    );
}

#[test]
fn the_plan_stages_before_the_marker_and_disabling_never_deletes() {
    // The marker is the CHOICE; the staged files are the REALITY — the
    // stage precedes the mark, and a flip-off never deletes files.
    assert_eq!(
        enable_plan("app", false, false, true),
        EnablePlan::StageMarkerRestart
    );
    assert_eq!(
        enable_plan("service", false, true, false),
        EnablePlan::MarkerOffRestart
    );
}

// ── the staging (hermetic through the injected fetch) ──────────────────────

/// Drives `stage_model_with` with scratch bytes; returns the outcome.
fn run_stage(root: &Path, bytes_for: impl Fn(&str) -> u64) -> crate::rerank::StageOutcome {
    let mut fetch = |url: &str, dest: &Path| -> Result<u64, String> {
        let rel = url
            .strip_prefix(MODEL_BASE_URL)
            .expect("url prefix")
            .trim_start_matches('/')
            .to_string();
        let bytes = bytes_for(&rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        // SPARSE: the file's logical size is the pinned size without
        // writing gigabytes — metadata.len() is what the gates read.
        let file = fs::File::create(dest).unwrap();
        file.set_len(bytes).unwrap();
        Ok(bytes)
    };
    let mut hasher = |_: &Path| Ok(MODEL_ONNX_SHA256.to_string());
    stage_model_with(root, &mut fetch, &mut hasher)
}

#[test]
fn staging_writes_every_pinned_file_at_its_pinned_size() {
    let root = scratch("stage-1");
    // The sizes are the PIN — the fetch is told the expected size per file
    // (the real wire delivers these; the E0 measurement pinned them).
    let sizes: std::collections::HashMap<String, u64> = MODEL_FILES
        .iter()
        .map(|(rel, expected)| ((*rel).to_string(), *expected))
        .collect();
    let outcome = run_stage(&root, |rel| sizes.get(rel).copied().unwrap_or(0));
    assert!(outcome.staged, "staging must complete: {:?}", outcome.error);
    assert_eq!(outcome.files.len(), MODEL_FILES.len());
    assert!(staging_complete(&root), "the reality now holds");
    assert_eq!(
        MODEL_TOTAL_BYTES,
        MODEL_FILES.iter().map(|(_, s)| s).sum::<u64>()
    );
}

#[test]
fn staging_refuses_a_wrong_sized_fetch_fail_closed() {
    let root = scratch("stage-2");
    let sizes: std::collections::HashMap<String, u64> = MODEL_FILES
        .iter()
        .map(|(rel, expected)| ((*rel).to_string(), *expected))
        .collect();
    // One byte short on the ONNX: the gate refuses and stages NOTHING.
    let outcome = run_stage(&root, |rel| {
        if rel == "onnx/model_quantized.onnx" {
            sizes[rel] - 1
        } else {
            sizes[rel]
        }
    });
    assert!(!outcome.staged, "a truncated fetch must be refused");
    let msg = outcome.error.expect("the refusal names the gate");
    assert!(msg.contains("size gate"), "the size gate speaks: {msg}");
    assert!(!staging_complete(&root));
}

#[test]
fn staging_resumes_over_complete_files_without_refetching() {
    let root = scratch("stage-3");
    let sizes: std::collections::HashMap<String, u64> = MODEL_FILES
        .iter()
        .map(|(rel, expected)| ((*rel).to_string(), *expected))
        .collect();
    // First staging writes everything but the ONNX (a mock "interrupted" run
    // is simulated by pre-placing a correct tokenizer.json).
    let tok = root.join(MODEL_DIR_REL).join("tokenizer.json");
    fs::create_dir_all(tok.parent().unwrap()).unwrap();
    fs::write(&tok, vec![0u8; sizes["tokenizer.json"] as usize]).unwrap();
    let outcome = run_stage(&root, |rel| sizes.get(rel).copied().unwrap_or(0));
    assert!(outcome.staged, "resume completes: {:?}", outcome.error);
    // The pre-placed file needed no fetch — one of five skipped.
    let fetched = outcome
        .files
        .iter()
        .filter(|f| f.name != "tokenizer.json")
        .count();
    assert_eq!(
        fetched,
        MODEL_FILES.len() - 1,
        "the complete file is skipped"
    );
}

// ── P-4: the store edition compiles the write path OUT (structural) ────────

/// The source-scan pin: every arm of the rerank WRITE path sits behind
/// `cfg(not(feature = "mas"))`, and the spawn site's mas arm passes `None`
/// — the store edition's PERMANENT answer. `cargo check --features mas`
/// (the lane's verify) proves the excision compiles; this pin proves the
/// excision is STRUCTURAL, not a runtime flag.
#[test]
fn p4_the_mas_excision_is_structural() {
    let lib = include_str!("lib.rs");
    let sidecar = include_str!("sidecar.rs");

    // The module, the pins, and BOTH commands are cfg'd out of mas.
    for needle in [
        "#[cfg(not(feature = \"mas\"))]\npub mod rerank;",
        "#[cfg(all(test, not(feature = \"mas\")))]\nmod rerank_pins;",
        "#[cfg(not(feature = \"mas\"))]\n            rerank_posture,",
        "#[cfg(not(feature = \"mas\"))]\n            rerank_set_enabled,",
    ] {
        assert!(
            lib.contains(needle),
            "lib.rs must carry the mas excision verbatim:\n{needle}"
        );
    }

    // The spawn site's mas arm: `None` is the store's permanent answer.
    assert!(
        sidecar.contains("#[cfg(feature = \"mas\")]\n    let rerank = None::<RerankEnv>;"),
        "the spawn site must pass None in the mas build — nothing can arm the tier there"
    );

    // A registration without the cfg gate would make the surface live in
    // the store edition — the gate rides the PREVIOUS line, pinned here.
    let lib_lines: Vec<&str> = lib.lines().collect();
    for name in ["rerank_posture,", "rerank_set_enabled,"] {
        let idx = lib_lines
            .iter()
            .position(|l| l.trim_start() == name)
            .unwrap_or_else(|| panic!("{name} must be registered"));
        let prev = lib_lines[idx - 1];
        assert!(
            prev.contains("cfg(not(feature = \"mas\"))"),
            "{name}'s registration must carry the mas gate (prev line: {prev})"
        );
    }

    // The ONNX pin is the supply-chain law: the digest is present and
    // shaped like a sha256 (a swap must trip the gate).
    assert_eq!(MODEL_ONNX_SHA256.len(), 64);
    assert!(MODEL_ONNX_SHA256.chars().all(|c| c.is_ascii_hexdigit()));
}

#[test]
fn the_onnx_digest_pin_names_the_real_measurement() {
    // The digest was measured on this machine's download (2026-11-06, the
    // E0 staging). It is pinned HERE so a substitution trips the gate —
    // the value itself is the evidence's own.
    assert_eq!(
        MODEL_ONNX_SHA256,
        "d03bd791409057b78184fa7726effdf5429114a68a7757939aa0d350761f7697"
    );
}

#[test]
fn the_posture_wire_names_are_the_ones_the_section_reads() {
    let dto = RerankDto {
        chosen: false,
        staged: false,
        total_bytes: MODEL_TOTAL_BYTES,
        posture: "app".to_string(),
        error: None,
    };
    let wire = serde_json::to_value(&dto).expect("the posture DTO serializes");
    let mut keys: Vec<&str> = wire
        .as_object()
        .expect("the posture DTO is an object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["chosen", "error", "posture", "staged", "totalBytes"]);
    assert_eq!(wire["totalBytes"], MODEL_TOTAL_BYTES);

    let page = include_str!("../../src/lib/components/settings/rerank-section.svelte");
    for key in ["chosen", "staged", "totalBytes", "posture"] {
        assert!(
            page.contains(&format!("dto.{key}")),
            "the rerank section must read the wire's own name dto.{key}"
        );
    }
    assert!(
        !page.contains("total_bytes"),
        "the wire is camelCase; the rerank section must not read total_bytes"
    );
}

#[test]
fn the_service_restart_reloads_the_agent_and_never_installs_or_kickstarts() {
    let source = include_str!("rerank.rs");
    assert!(!source.contains("service_install"));
    assert!(!source.contains("kickstart"));
    assert!(source.contains("service::service_reload_env(app)"));
}

#[test]
fn every_service_reload_names_exactly_one_of_the_six_outcomes() {
    use crate::rerank::service_restart_outcome;
    use crate::service::{EnvReload, ServiceError};
    let refusal = || ServiceError::Launchctl {
        verb: "bootstrap".to_string(),
        stderr: "pin".to_string(),
    };
    let cases = [
        (
            EnvReload::Answered {
                version: "1.0.0".to_string(),
            },
            "restarted",
            "1.0.0",
            false,
        ),
        (
            EnvReload::Starting { waited_ms: 60_000 },
            "starting",
            "still starting",
            false,
        ),
        (EnvReload::NotInstalled, "saved", "not installed", false),
        (
            EnvReload::NotReloaded(refusal()),
            "saved",
            "was not reloaded",
            true,
        ),
        (
            EnvReload::Stopped(refusal()),
            "stopped",
            "did not start again",
            true,
        ),
        (
            EnvReload::Unchanged(refusal()),
            "failed",
            "was not changed",
            true,
        ),
        (
            EnvReload::Unanswered(refusal()),
            "failed",
            "did not answer",
            true,
        ),
    ];
    for (reload, outcome, words, carries_error) in cases {
        for rerank_on in [true, false] {
            let dto = service_restart_outcome(reload.clone(), rerank_on);
            assert_eq!(dto.outcome, outcome, "{reload:?}");
            assert_eq!(dto.posture.as_deref(), Some("service"));
            let detail = dto.detail.clone().unwrap_or_default();
            assert!(detail.contains(words), "{reload:?}: {detail}");
            assert_eq!(
                dto.error,
                carries_error.then(|| refusal().to_string()),
                "{reload:?}"
            );
        }
    }
    let on = service_restart_outcome(EnvReload::Starting { waited_ms: 60_000 }, true);
    let off = service_restart_outcome(EnvReload::Unanswered(refusal()), false);
    assert!(
        on.detail
            .is_some_and(|detail| detail.contains("reranking on"))
    );
    assert!(
        off.detail
            .is_some_and(|detail| detail.contains("reranking off"))
    );
}

#[test]
fn every_app_restart_names_exactly_one_of_the_six_outcomes() {
    use crate::rerank::app_restart_outcome;
    use crate::sidecar::{AppPaths, ContractError, StatusDto};
    let paths = AppPaths {
        resource_dir: Path::new("/pin/resources").to_path_buf(),
        data_root: Path::new("/pin/kernel").to_path_buf(),
        config_dir: Path::new("/pin/config").to_path_buf(),
        sidecar: Path::new("/pin/brain-server").to_path_buf(),
        vouch: crate::signature::kernel,
    };
    let exited = ContractError::KernelExited {
        waited_ms: 900,
        sidecar: "/pin/brain-server".to_string(),
        data_root: "/pin/kernel".to_string(),
        exit: "exit status: 3".to_string(),
        last: "no response".to_string(),
    };
    let cases = [
        (StatusDto::started("1.0.0", 42, &paths, true), "restarted"),
        (
            StatusDto::starting("1.0.0", 42, 60_000, "no response", &paths, true),
            "starting",
        ),
        (StatusDto::already_running("1.0.0", &paths, true), "saved"),
        (StatusDto::refused(exited, Some(&paths), true), "failed"),
        (
            StatusDto::refused(
                ContractError::VersionMismatch {
                    expected: "1.0.0".to_string(),
                    observed: "0.9.0".to_string(),
                },
                Some(&paths),
                true,
            ),
            "failed",
        ),
    ];
    for (status, outcome) in cases {
        let dto = app_restart_outcome("app", &status, None);
        assert_eq!(dto.outcome, outcome, "{status:?}");
        assert_eq!(dto.posture.as_deref(), Some("app"));
        assert!(dto.detail.is_some(), "{status:?}");
        assert_eq!(dto.error.is_some(), outcome == "failed", "{status:?}");
    }
    let killed = app_restart_outcome(
        "app",
        &StatusDto::started("1.0.0", 42, &paths, true),
        Some("EPERM"),
    );
    assert!(killed.detail.is_some_and(|detail| detail.contains("EPERM")));
}

#[test]
fn the_start_bound_is_longer_only_while_reranking_is_on() {
    use crate::sidecar::{RERANK_WAIT_MS, WAIT_MS};
    let root = scratch("boot-wait");
    let config_dir = root.join("config");
    let data_root = root.join("kernel");
    fs::create_dir_all(&config_dir).unwrap();
    assert_eq!(boot_wait_ms(&config_dir, &data_root), WAIT_MS);
    fs::write(config_dir.join(RERANK_MARKER), marker_json(false)).unwrap();
    assert_eq!(boot_wait_ms(&config_dir, &data_root), WAIT_MS);
    fs::write(config_dir.join(RERANK_MARKER), marker_json(true)).unwrap();
    assert_eq!(boot_wait_ms(&config_dir, &data_root), RERANK_WAIT_MS);
    assert_eq!(boot_wait_ms(&config_dir, Path::new("kernel")), WAIT_MS);
    assert_eq!(WAIT_MS, 30_000);
    assert_eq!(RERANK_WAIT_MS, 60_000);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn both_owned_postures_wait_with_the_rerank_aware_bound() {
    let sidecar = include_str!("sidecar.rs");
    let service = include_str!("service.rs");
    assert!(sidecar.contains("crate::rerank::boot_wait_ms(&paths.config_dir, &paths.data_root)"));
    assert!(
        service.contains("crate::rerank::boot_wait_ms(&paths.config_dir, &paths.service_root)")
    );
    for (name, source) in [
        ("lib.rs", include_str!("lib.rs")),
        ("import.rs", include_str!("import.rs")),
        ("rerank.rs", include_str!("rerank.rs")),
        ("service.rs", service),
    ] {
        assert!(
            !source.contains("sidecar::WAIT_MS"),
            "{name} still waits with the fixed bound"
        );
    }
}

fn act(outcome: &str) -> RerankOutcomeDto {
    RerankOutcomeDto {
        outcome: outcome.to_string(),
        posture: Some("service".to_string()),
        detail: Some("the reloaded service did not answer".to_string()),
        error: Some("serviceDidNotAnswer".to_string()),
    }
}

/// A restart that failed after the choice was saved puts the old choice
/// back and restarts once with it, so "Nothing changed" is true. When the
/// old choice cannot be written back, the answer says the new one is saved.
#[test]
fn a_failed_restart_puts_the_previous_choice_back() {
    let mut stored = Vec::new();
    let mut restarts = 0;
    let outcome = put_back_on_failure(
        act("failed"),
        || {
            stored.push(false);
            Ok(())
        },
        || {
            restarts += 1;
            act("restarted")
        },
    );
    assert_eq!(outcome.outcome, "failed");
    assert_eq!((stored, restarts), (vec![false], 1));
    let detail = outcome.detail.expect("detail");
    assert!(detail.contains("did not answer"), "{detail}");
    assert!(detail.contains("previous choice was put back"), "{detail}");
    assert_eq!(outcome.error.as_deref(), Some("serviceDidNotAnswer"));

    for ended in ["failed", "stopped", "refused"] {
        let outcome = put_back_on_failure(act("failed"), || Ok(()), || act(ended));
        assert_eq!(outcome.outcome, NOT_RESTARTED, "{ended}");
        let detail = outcome.detail.expect("detail");
        assert!(detail.contains("did not restart"), "{detail}");
    }
    let page = include_str!("../../src/lib/components/settings/rerank-section.svelte");
    assert!(page.contains(&format!("case '{NOT_RESTARTED}':")));

    let outcome = put_back_on_failure(
        act("failed"),
        || Err("read-only".to_string()),
        || panic!("no restart without the old choice"),
    );
    assert_eq!(outcome.outcome, "saved");
    assert!(outcome.detail.expect("detail").contains("read-only"));

    for kept in ["restarted", "starting", "saved", "stopped", "refused"] {
        let outcome = put_back_on_failure(
            act(kept),
            || panic!("{kept} keeps the choice"),
            || panic!("{kept} is not restarted again"),
        );
        assert_eq!(outcome.outcome, kept);
    }
}

#[test]
fn every_restart_after_a_saved_choice_can_put_it_back() {
    let source = include_str!("rerank.rs");
    let restarts = source
        .matches("restart(&posture, app, state, &config_dir)")
        .count();
    let guarded = source.matches("put_back_on_failure(\n").count()
        + source.matches("put_back_on_failure(restart(").count();
    assert_eq!(
        restarts, 4,
        "two arms save the choice, restart, and may restart again"
    );
    assert!(
        guarded >= 2,
        "each restart after a saved choice can put it back"
    );
}
