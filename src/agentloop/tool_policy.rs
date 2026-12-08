//! The kernel's tool policy for coding runs: rules the coder crate's
//! `before` hook applies to every tool call, ahead of any effect
//! (hardening B3). A rule is a constant here, never a setting the model's
//! arguments can reach.
//!
//! One rule to start: no `write` or `edit` on CI configuration. A change
//! under `.github/workflows/`, `.circleci/` or to a `.gitlab-ci.yml` runs
//! code on the next push, and a reviewer scanning a large diff will not
//! catch it. Reading those files stays allowed.

/// The tools that change files.
const CHANGING_TOOLS: [&str; 2] = ["write", "edit"];

/// The argument keys a tool accepts a path under (the native, pi and gjc
/// spellings). Every one present is checked, so a second key cannot hide
/// the first.
const PATH_KEYS: [&str; 3] = ["path", "file_path", "filePath"];

/// Whether a path names CI configuration. Compared on its components,
/// lower-cased (APFS and NTFS are case-insensitive by default), with both
/// separators, after a lexical normalization (`.` dropped, `..` pops the
/// component before it), so `./`, `.github/x/../workflows`, an absolute
/// workspace path or a Windows spelling cannot slip past. A false refusal
/// costs one turn; a missed one runs code on push. Ceiling: a symlink in
/// the workspace (committed, or made by an allowlisted command) is not
/// resolved here, so a write through one is not caught by this rule.
fn is_ci_config(path: &str) -> bool {
    let lowered = path.to_lowercase();
    let mut parts: Vec<&str> = Vec::new();
    for part in lowered.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.windows(2).any(|w| w == [".github", "workflows"])
        || parts.contains(&".circleci")
        || parts.last() == Some(&".gitlab-ci.yml")
}

/// The coding run's tool policy: `Ok` to proceed, or the refusal the
/// model sees. Unparseable arguments pass here; the tool refuses them.
pub(crate) fn coding_tool_policy(name: &str, args: &str) -> Result<(), String> {
    if !CHANGING_TOOLS.contains(&name) {
        return Ok(());
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(args) else {
        return Ok(());
    };
    for key in PATH_KEYS {
        if let Some(path) = value.get(key).and_then(|v| v.as_str())
            && is_ci_config(path)
        {
            return Err(format!(
                "{name} refused: {path} is CI configuration, which runs code on the next \
                 push; a coding run may read it but not change it. Describe the change in \
                 your summary instead"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(name: &str, args: serde_json::Value) -> String {
        coding_tool_policy(name, &args.to_string()).expect_err("refused")
    }

    /// Hardening B3: the rule refuses `write` and `edit` on CI
    /// configuration, in every path spelling the tools accept.
    #[test]
    fn the_ci_rule_refuses_writes_and_edits_to_ci_config() {
        for path in [
            ".github/workflows/ci.yml",
            "./.github/workflows/release.yaml",
            "src/../.github/workflows/x.yml",
            ".GitHub/Workflows/x.yml",
            "/work/tree/.github/workflows/x.yml",
            ".gitlab-ci.yml",
            "sub/.gitlab-ci.yml",
            ".circleci/config.yml",
            ".github\\workflows\\win.yml",
            ".github/x/../workflows/ci.yml",
            "src/../.github/./x/../workflows/a.yml",
            ".circleci/../.circleci/config.yml",
            "a/b/../../.gitlab-ci.yml",
        ] {
            let m = refused("write", serde_json::json!({ "path": path, "content": "x" }));
            assert!(m.contains("CI configuration"), "{path}: {m}");
            refused(
                "edit",
                serde_json::json!({ "file_path": path, "old_string": "a", "new_string": "b" }),
            );
            refused("edit", serde_json::json!({ "filePath": path, "edits": [] }));
        }
    }

    /// Reading CI configuration, and writing next to it, stay allowed.
    #[test]
    fn the_ci_rule_allows_reads_and_other_paths() {
        assert_eq!(
            coding_tool_policy("read", r#"{"path":".github/workflows/ci.yml"}"#),
            Ok(())
        );
        for path in [
            ".github/CODEOWNERS",
            "src/workflows/a.rs",
            "docs/gitlab-ci.yml.md",
        ] {
            assert_eq!(
                coding_tool_policy(
                    "write",
                    &serde_json::json!({ "path": path, "content": "x" }).to_string()
                ),
                Ok(()),
                "{path}"
            );
        }
    }

    /// No argument the model writes turns the rule off.
    #[test]
    fn the_ci_rule_cannot_be_turned_off_by_an_argument() {
        for extra in [
            serde_json::json!({ "path": ".github/workflows/a.yml", "content": "x", "policy": "off" }),
            serde_json::json!({ "path": ".github/workflows/a.yml", "content": "x", "allow_ci": true }),
            serde_json::json!({ "path": "ok.txt", "file_path": ".github/workflows/a.yml", "content": "x" }),
        ] {
            refused("write", extra);
        }
    }
}
