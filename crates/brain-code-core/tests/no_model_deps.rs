//! Pin 18 — `the_crate_loads_no_model_and_makes_no_network_call`. The
//! crate's dependency list carries no model runner and no HTTP client; the
//! only encoder is the port, and the kernel fills it. The other half of the
//! pin (an ingest under a fake encoder completes with networking refused)
//! is proven by every fake-encoder ingest test: they run with no network
//! surface at all, because the crate has none to call.

#[test]
fn the_crate_carries_no_model_or_network_dependency() {
    let manifest = include_str!("../Cargo.toml");
    // Whole-token names: a model runner or an HTTP client under any alias
    // would still declare one of these crates.
    let banned_substrings = [
        "fastembed",
        "reqwest",
        "hf-hub",
        "model2vec",
        "tokenizers",
        "ort-sys",
    ];
    for banned in banned_substrings {
        assert!(
            !manifest.contains(banned),
            "brain-code-core's Cargo.toml declares `{banned}` — the crate loads no model and \
             makes no network call (pin 18); the encoder arrives through the port"
        );
    }
    // The line-form `ort = ...` / `ort-{...}` dependency — checked line-wise
    // so words like `sort` cannot false-positive.
    for line in manifest.lines() {
        let trimmed = line.trim();
        let banned_line = ["ort ", "ort=", "ort=\"", "ort {"]
            .iter()
            .any(|form| trimmed.starts_with(*form) || trimmed.starts_with(&format!("\"{form}")));
        assert!(
            !banned_line || trimmed.starts_with('#'),
            "brain-code-core's Cargo.toml declares an ONNX runtime line: {trimmed} (pin 18)"
        );
    }
}

#[test]
fn the_port_is_the_only_encoder_surface() {
    // The crate's src reaches no model runner or HTTP client by name: the
    // only encoder is the trait and its fake (cfg(test)). A direct encoder
    // dependency (the drill's mutation) would have to arrive with a real
    // encoder type somewhere in src/ — this scan names it.
    let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut offenders = Vec::new();
    let mut stack = vec![src_dir.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                for (idx, line) in text.lines().enumerate() {
                    let lower = line.to_lowercase();
                    for marker in [
                        "fastembed::",
                        "model2vec",
                        "ort::",
                        "reqwest::",
                        "hf_hub",
                        "tokenizers::",
                    ] {
                        if lower.contains(marker) {
                            offenders.push(format!(
                                "{}:{idx}: {marker}",
                                path.strip_prefix(&src_dir).unwrap().display()
                            ));
                        }
                    }
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "the crate's source reaches a model or network surface directly: {}",
        offenders.join("; ")
    );
}

/// The workspace-wide leg of the scan (c0-close S5): every member's
/// `cargo-machete` ignore entries must point at a dependency the member's
/// src actually uses. The ignore list is machete's only blind spot — an
/// entry there hides a dead manifest row from CI forever. Zero hits for an
/// ignored dep means the entry (and the dep) are dead: remove both.
#[test]
fn every_machete_ignored_dependency_is_used_by_its_member() {
    let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let mut offenders = Vec::new();
    for entry in std::fs::read_dir(workspace).unwrap() {
        let member = entry.unwrap().path();
        let manifest_path = member.join("Cargo.toml");
        if !manifest_path.is_file() {
            continue;
        }
        let manifest = std::fs::read_to_string(&manifest_path).unwrap();
        // The ignore list, in the only shape cargo-machete reads:
        // [package.metadata.cargo-machete] ignored = ["a", "b"].
        let ignored: Vec<String> = manifest
            .split("[package.metadata.cargo-machete]")
            .nth(1)
            .map(|tail| {
                tail.split("ignored")
                    .nth(1)
                    .map(|list| {
                        list.chars()
                            .skip_while(|c| *c != '[')
                            .take_while(|c| *c != ']')
                            .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
                            .collect::<String>()
                            .split([',', '"'])
                            .filter(|s| !s.trim().is_empty())
                            .map(String::from)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        for dep in ignored {
            let src_dir = member.join("src");
            let mut used = false;
            let mut stack = vec![src_dir.clone()];
            while let Some(dir) = stack.pop() {
                let Ok(read) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for hit in read.flatten() {
                    let path = hit.path();
                    if path.is_dir() {
                        stack.push(path);
                    } else if path.extension().is_some_and(|ext| ext == "rs") {
                        let text = std::fs::read_to_string(&path).unwrap();
                        // The crate-name form and its underscore alias both
                        // count as a use.
                        let alias = dep.replace('-', "_");
                        if text.contains(&dep) || text.contains(&alias) {
                            used = true;
                            break;
                        }
                    }
                }
                if used {
                    break;
                }
            }
            if !used {
                offenders.push(format!(
                    "{}: machete ignores `{dep}` but no src/ file names it — \
                     a dead manifest row hiding behind the ignore list",
                    member.display()
                ));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "the machete ignore lists name unused dependencies: {}",
        offenders.join("; ")
    );
}
