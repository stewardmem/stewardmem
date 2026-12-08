//! The Tier 0 read-only tools (RP3): read, glob, find, grep — over the
//! SDK's [`ToolDef`] contract and the injected [`ExecutionEnv`]. Every
//! effect flows through the env's seam (no `std::fs` in the crate); the
//! walker-based tools traverse through the `ignore` crate (named act,
//! P-3) with the row cap pinned, and every file CONTENT flows through the
//! seam — so a denial seam refuses every tool before any output.
//!
//! The interposition seam is [`dispatch`]'s hook: the kernel policy
//! attaches there (beforeToolCall's shape, gjc types.ts:328 — the hook
//! point ported, the authority behind it the kernel's, never a
//! model-visible mode string).

pub(crate) mod conflict;
pub(crate) mod edit;
pub(crate) mod find;
pub(crate) mod generated;
pub(crate) mod glob;
pub(crate) mod grep;
pub mod intercept;
pub(crate) mod read;
pub(crate) mod walker;
pub(crate) mod write;

use brain_engine_sdk::env::{EnvError, ExecutionEnv, ToolDef};

/// The tool-output cap (16 KiB — the SDK's convention, pinned by test).
pub const TOOL_OUTPUT_CAP: usize = 16 * 1024;
/// The most bytes one call's arguments may hold (hardening 4.1), the
/// same 16 KiB as the result the model sees. `write` and `edit` are
/// exempt: their content is a file, bounded by the model's output cap.
pub const TOOL_ARGS_CAP: usize = 16 * 1024;
/// The tools whose arguments carry file content, exempt from
/// [`TOOL_ARGS_CAP`].
const CONTENT_TOOLS: [&str; 2] = ["write", "edit"];
/// The bounded walker's row cap (pinned by test).
pub const MAX_ROWS: usize = 500;
/// The most entries one walk visits (rp8-replan P1.2): a full worktree
/// holds thousands of files, so the walk cap is not the row cap.
pub const MAX_WALK: usize = 20_000;
/// The probe path a dispatch reads through the seam before any tool runs:
/// `NotFound` means the seam allows reads here (the sentinel is simply
/// absent); `Denied` refuses every tool, fail-closed.
const ACCESS_PROBE: &str = ".brain-coder-access-probe";

/// The tools' typed failure, above the SDK's [`EnvError`]: the hook's
/// refusal is its own arm (the policy denied the call before any effect).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ToolError {
    /// The lexical path guard refused (an escape attempt).
    PathEscape(String),
    /// The seam or the hook refused.
    Refused(String),
    /// The seam's infrastructure failed.
    Seam(String),
}

impl std::fmt::Display for ToolError {
    // Label-only: the DISPLAY is what an operator's log line renders, and
    // it carries no payload. The refusal's DIAGNOSTIC TEXT — what the
    // model's next turn acts on (D-7's count, first line, strategy) —
    // rides [`ToolError::refusal_text`], which the loop's preview uses.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolError::PathEscape(_) => write!(f, "tool path escape refused"),
            ToolError::Refused(_) => write!(f, "tool refused"),
            ToolError::Seam(_) => write!(f, "tool seam error"),
        }
    }
}

impl ToolError {
    /// The refusal's diagnostic text: fixed strings the model's next turn
    /// can act on. For `Refused` this is the refusing party's own message
    /// (the envelope's named refusal, D-7's diagnostics); for the other
    /// arms it is the label (a path escape names no path — the payload
    /// stays sealed). Newlines are stripped: one line per refusal.
    pub fn refusal_text(&self) -> String {
        let raw = match self {
            ToolError::PathEscape(_) => return "tool path escape refused".to_string(),
            ToolError::Refused(m) => m.clone(),
            ToolError::Seam(_) => return "tool seam error".to_string(),
        };
        raw.replace('\n', " ")
    }
}

impl From<EnvError> for ToolError {
    fn from(e: EnvError) -> Self {
        match e {
            EnvError::Denied(m) => ToolError::Refused(m),
            EnvError::NotFound(m) => ToolError::Seam(format!("not found: {m}")),
            // Internal and any future variant: the seam failed
            // (non_exhaustive catch-all, fail-closed).
            _ => ToolError::Seam("the seam failed".into()),
        }
    }
}

/// The beforeToolCall hook: receives (tool name, args JSON), refuses with
/// a reason, or allows. Owned by the registry and `Send + Sync`, so a
/// registry built with its policy can move to the run's thread
/// (hardening B3: the kernel's tool policy attaches here).
pub type BeforeToolCall<'a> = dyn Fn(&str, &str) -> Result<(), String> + Send + Sync + 'a;

/// The crate's tool registry: the SDK [`ToolDef`]s this crate defines,
/// plus the interposition hook. `dispatch` is the ONE entry the loop
/// (RP5) and the seam's executor use.
pub struct ToolRegistry<'a> {
    defs: Vec<ToolDef>,
    before: Option<Box<BeforeToolCall<'a>>>,
}

impl<'a> ToolRegistry<'a> {
    /// Assemble the Tier 0 set over the given env. Read-only: every def
    /// declares [`brain_engine_sdk::env::Concurrency::Shared`].
    pub fn tier0() -> Self {
        Self {
            defs: vec![
                read::tool_def().shared(),
                glob::tool_def().shared(),
                find::tool_def().shared(),
                grep::tool_def().shared(),
            ],
            before: None,
        }
    }

    /// The Tier 1 set (RP7): Tier 0 plus the write path — `write` and
    /// `edit` through the RP4 engine. The write tools stay
    /// [`brain_engine_sdk::env::Concurrency::Exclusive`] (the default):
    /// a mutation runs alone. The ENVELOPE still gates them — a
    /// read-only env refuses at `env.write_file`, typed, nothing touched.
    pub fn tier1() -> Self {
        Self {
            defs: vec![
                read::tool_def().shared(),
                glob::tool_def().shared(),
                find::tool_def().shared(),
                grep::tool_def().shared(),
                write::tool_def(),
                edit::tool_def(),
            ],
            before: None,
        }
    }

    /// Assemble a registry from explicit defs (the scripted suite's and
    /// RP5's loop-tool shapes; Tier 0 remains the default assembly).
    pub fn from_defs(defs: Vec<ToolDef>) -> Self {
        Self { defs, before: None }
    }

    /// Attach the interposition hook (the kernel policy's attach point).
    /// It runs after the access probe and before the tool, on every call;
    /// nothing in the call's arguments can skip it.
    pub fn with_before(
        mut self,
        before: impl Fn(&str, &str) -> Result<(), String> + Send + Sync + 'a,
    ) -> Self {
        self.before = Some(Box::new(before));
        self
    }

    /// Register one more def (RP7: the kernel's mediated exec def joins
    /// the registry — the tool is VISIBLE always, and its refusal is the
    /// environment's typed value, never a hidden tool).
    pub fn push_def(&mut self, def: ToolDef) {
        self.defs.push(def);
    }

    /// The defs (prompt assembly reads the schemas).
    pub fn defs(&self) -> &[ToolDef] {
        &self.defs
    }

    /// Dispatch one call: the access probe, the hook, then the tool.
    pub fn dispatch(
        &self,
        env: &ExecutionEnv,
        name: &str,
        args: &str,
    ) -> Result<String, ToolError> {
        // The argument cap before anything reads them (hardening 4.1).
        if args.len() > TOOL_ARGS_CAP && !CONTENT_TOOLS.contains(&name) {
            return Err(ToolError::Refused(format!(
                "{name} refused: the arguments are {} bytes, over the {TOOL_ARGS_CAP} bytes \
                 one call may carry",
                args.len()
            )));
        }
        // The probe first: a denial seam refuses EVERY tool before any
        // output exists (no partial results, no panic).
        let probe_path = format!("{}/{ACCESS_PROBE}", env.root.trim_end_matches('/'));
        match env.fs.read(&probe_path) {
            Err(EnvError::Denied(m)) => return Err(ToolError::Refused(m)),
            Err(EnvError::NotFound(_)) | Ok(_) => {}
            // Internal and any future variant: the seam's infrastructure
            // failed (non_exhaustive catch-all, fail-closed).
            _ => return Err(ToolError::Seam("the access probe failed".into())),
        }
        // The hook second: a refusal lands before any effect.
        if let Some(hook) = &self.before
            && let Err(reason) = hook(name, args)
        {
            return Err(ToolError::Refused(reason));
        }
        let def = self
            .defs
            .iter()
            .find(|d| d.name == name)
            .ok_or_else(|| ToolError::Refused(format!("unknown tool {name}")))?;
        def.execute(env, args).map_err(ToolError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use brain_engine_sdk::env::FsSeam;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::Mutex;

    /// A real-filesystem seam for the walker tests: std::fs INSIDE the
    /// test fixture only — the crate itself stays seam-only. Root
    /// enforcement is the seam's law, so this seam enforces it (a read
    /// outside `root` is Denied).
    pub struct TempSeam {
        root: PathBuf,
        writes: Mutex<BTreeMap<String, String>>,
    }

    impl TempSeam {
        pub fn new(root: PathBuf) -> Self {
            Self {
                root,
                writes: Mutex::new(BTreeMap::new()),
            }
        }

        pub fn write_count(&self) -> usize {
            self.writes.lock().expect("lock").len()
        }

        fn resolve(&self, path: &str) -> Result<PathBuf, EnvError> {
            let joined = if path.starts_with('/') {
                PathBuf::from(path)
            } else {
                self.root.join(path)
            };
            if !joined.starts_with(&self.root) {
                return Err(EnvError::Denied(format!("outside root: {path}")));
            }
            Ok(joined)
        }
    }

    impl FsSeam for TempSeam {
        fn read(&self, path: &str) -> Result<String, EnvError> {
            let p = self.resolve(path)?;
            std::fs::read_to_string(&p).map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => EnvError::NotFound(path.to_string()),
                _ => EnvError::Internal(format!("{e}")),
            })
        }
        fn write(&self, path: &str, content: &str) -> Result<(), EnvError> {
            let p = self.resolve(path)?;
            std::fs::write(&p, content).map_err(|e| EnvError::Internal(format!("{e}")))?;
            self.writes
                .lock()
                .expect("lock")
                .insert(p.to_string_lossy().into_owned(), content.to_string());
            Ok(())
        }
        fn exec(&self, _: &str) -> Result<String, EnvError> {
            Err(EnvError::Denied("no exec in tests".into()))
        }
    }

    /// A unique temp tree, hand-rolled (the crates node carries no
    /// tempfile; a deterministic unique suffix is the test's own device).
    pub struct TempTree {
        pub root: PathBuf,
    }

    impl TempTree {
        pub fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos();
            let root = std::env::temp_dir()
                .join(format!("bct-{tag}-{}", std::process::id()) + &nanos.to_string());
            std::fs::create_dir_all(&root).expect("create temp tree");
            // macOS runs temp dirs behind symlinks (/var -> /private/var);
            // the walker's entries carry the CANONICAL prefix, so the
            // fixture's root must be canonical too or every row silently
            // strip-prefixes away. Tests may touch std::fs; the crate
            // stays seam-only.
            let canonical = std::fs::canonicalize(&root).expect("canonicalize temp tree");
            Self { root: canonical }
        }

        pub fn write(&self, rel: &str, content: &str) -> PathBuf {
            let p = self.root.join(rel);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).expect("mkdir");
            }
            std::fs::write(&p, content).expect("write");
            p
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn env_for(tree: &TempTree, seam: &std::sync::Arc<TempSeam>) -> ExecutionEnv {
        ExecutionEnv {
            fs: seam.clone(),
            read_only: true,
            allow_process: false,
            root: tree.root.to_string_lossy().into_owned(),
            allowed_commands: Vec::new(),
        }
    }

    /// Read (rp8-replan P0.3): PLAIN line-numbered text, never a JSON
    /// envelope (the envelope's escaping pushed a 16 KiB text past the
    /// loop's 16 KiB model cap, so the model saw broken JSON). A cut is
    /// on a line boundary and named in a plain footer; the whole output,
    /// footer included, fits the cap, so the loop never cuts it again.
    #[test]
    fn pinned_read_is_plain_line_numbered_text_with_a_footer() {
        let tree = TempTree::new("read-cap");
        let small = tree.write("small.txt", "alpha\nbeta \"q\"\n");
        let seam = std::sync::Arc::new(TempSeam::new(tree.root.clone()));
        let env = env_for(&tree, &seam);
        let out = read::read_file(&env, &small.to_string_lossy()).expect("read");
        assert_eq!(out, "1\u{2192}alpha\n2\u{2192}beta \"q\"\n");

        // Over the cap: multibyte content with quotes, cut on a line.
        let body: String = (0..2000)
            .map(|i| format!("let s{i} = \"héllo wörld\";\n"))
            .collect();
        tree.write("big.txt", &body);
        let out =
            read::read_file(&env, &tree.root.join("big.txt").to_string_lossy()).expect("read");
        assert!(
            out.len() <= TOOL_OUTPUT_CAP,
            "the output with its footer fits the cap: {}",
            out.len()
        );
        assert!(!out.starts_with('{'), "plain text, not JSON");
        assert!(!out.contains("\\\""), "nothing is escaped");
        let (text, footer) = out.rsplit_once("\n[").expect("a footer");
        assert!(footer.starts_with("lines 1-"), "footer: {footer}");
        assert!(footer.contains("of 2000"), "footer: {footer}");
        let last = text.lines().last().expect("a line");
        assert!(last.ends_with("\";"), "cut on a line boundary: {last}");
    }

    /// rp8-replan P1.1: read pages. `offset` (1-based line) and `limit`
    /// (lines, default 200) pick the window; a window that stops before
    /// the end says how to continue; a past-the-end offset says how long
    /// the file is.
    #[test]
    fn pinned_read_pages_with_offset_and_limit() {
        let tree = TempTree::new("read-page");
        let body: String = (1..=450).map(|i| format!("row {i}\n")).collect();
        tree.write("long.txt", &body);
        let seam = std::sync::Arc::new(TempSeam::new(tree.root.clone()));
        let env = env_for(&tree, &seam);
        let reg = ToolRegistry::tier0();

        let first = reg
            .dispatch(&env, "read", r#"{"path":"long.txt"}"#)
            .expect("read");
        assert!(first.starts_with("1\u{2192}row 1\n"));
        assert!(first.contains("200\u{2192}row 200\n"));
        assert!(
            !first.contains("201\u{2192}"),
            "default window is 200 lines"
        );
        assert!(
            first.ends_with("[lines 1-200 of 450; continue with offset=201]\n"),
            "{}",
            &first[first.len() - 80..]
        );

        let mid = reg
            .dispatch(
                &env,
                "read",
                r#"{"path":"long.txt","offset":201,"limit":50}"#,
            )
            .expect("read");
        assert!(mid.starts_with("201\u{2192}row 201\n"));
        assert!(mid.ends_with("[lines 201-250 of 450; continue with offset=251]\n"));

        let tail = reg
            .dispatch(&env, "read", r#"{"path":"long.txt","offset":401}"#)
            .expect("read");
        assert!(tail.starts_with("401\u{2192}row 401\n"));
        assert!(
            tail.ends_with("450\u{2192}row 450\n"),
            "the end needs no footer"
        );

        let past = reg
            .dispatch(&env, "read", r#"{"path":"long.txt","offset":900}"#)
            .expect("read");
        assert_eq!(
            past,
            "[offset 900 is past the end: the file has 450 lines]\n"
        );

        // The byte cap still binds inside a window.
        let wide: String = (1..=300)
            .map(|i| format!("{i} {}\n", "w".repeat(200)))
            .collect();
        tree.write("wide.txt", &wide);
        let out = reg
            .dispatch(&env, "read", r#"{"path":"wide.txt","limit":300}"#)
            .expect("read");
        assert!(out.len() <= TOOL_OUTPUT_CAP);
        let footer = out.lines().last().expect("footer");
        assert!(footer.starts_with("[lines 1-"), "{footer}");
        assert!(footer.contains("of 300; continue with offset="), "{footer}");
    }

    /// The path-escape guard: `..` segments and absolute paths outside the
    /// root are refused, before the seam is asked.
    #[test]
    fn pinned_read_refuses_path_escape() {
        let tree = TempTree::new("read-escape");
        tree.write("inside.txt", "x");
        let seam = std::sync::Arc::new(TempSeam::new(tree.root.clone()));
        let env = env_for(&tree, &seam);

        let err = read::read_file(&env, "../sibling.txt").expect_err("dotdot refused");
        assert!(matches!(err, ToolError::PathEscape(_)), "got {err:?}");
        let err = read::read_file(&env, "/etc/hosts").expect_err("absolute outside refused");
        assert!(matches!(err, ToolError::PathEscape(_)));
        // Inside-root absolute form passes the guard (the seam enforces).
        let inside = format!("{}/inside.txt", tree.root.to_string_lossy());
        assert!(
            read::read_file(&env, &inside).is_ok(),
            "absolute inside is legal"
        );
    }

    /// DenyAll refuses EVERY tool — typed, no panic, no partial output.
    #[test]
    fn pinned_denial_seam_refuses_every_tool() {
        let env = ExecutionEnv::default(); // DenyAll
        let reg = ToolRegistry::tier0();
        for (name, args) in [
            ("read", r#"{"path":"x.txt"}"#),
            ("glob", r#"{"pattern":"*.rs"}"#),
            ("find", r#"{"name":"x"}"#),
            ("grep", r#"{"pattern":"x"}"#),
        ] {
            let err = reg
                .dispatch(&env, name, args)
                .expect_err("DenyAll refuses every tool");
            assert!(
                matches!(err, ToolError::Refused(_)),
                "{name} must refuse: {err:?}"
            );
        }
    }

    /// Globs respect ignore files: the walker's .gitignore is honored
    /// without a git repo (require_git(false) — the coding-agent shape).
    #[test]
    fn pinned_globs_respect_ignore_files() {
        let tree = TempTree::new("glob-ignore");
        tree.write(".gitignore", "skipme.txt\n");
        tree.write("skipme.txt", "ignored");
        tree.write("kept.txt", "a kept text file\n");
        tree.write("kept.rs", "fn main() {}\n");
        tree.write("nested/deep.rs", "pub fn deep() {}\n");
        let seam = std::sync::Arc::new(TempSeam::new(tree.root.clone()));
        let env = env_for(&tree, &seam);
        let reg = ToolRegistry::tier0();
        let out = reg
            .dispatch(&env, "glob", r#"{"pattern":"**/*.txt"}"#)
            .expect("glob");
        assert!(
            out.contains("kept") || out.contains("no matches"),
            "glob ran: {out}"
        );
        assert!(
            !out.contains("skipme"),
            "the ignored file never appears: {out}"
        );

        let out = reg
            .dispatch(&env, "glob", r#"{"pattern":"**/*.rs"}"#)
            .expect("glob rs");
        assert!(out.contains("kept.rs"));
        assert!(out.contains("deep.rs"), "the walker descends: {out}");
    }

    /// The walker's row cap: more files than MAX_ROWS truncates with the
    /// flag, never overflows.
    #[test]
    fn pinned_walker_rows_are_capped() {
        let tree = TempTree::new("glob-cap");
        for i in 0..(MAX_ROWS + 40) {
            tree.write(&format!("many/f{i}.txt"), "x");
        }
        let seam = std::sync::Arc::new(TempSeam::new(tree.root.clone()));
        let env = env_for(&tree, &seam);
        let reg = ToolRegistry::tier0();
        let out = reg
            .dispatch(&env, "glob", r#"{"pattern":"many/*.txt"}"#)
            .expect("glob");
        let envelope: serde_json::Value = serde_json::from_str(&out).expect("envelope");
        let rows = envelope["rows"].as_array().expect("rows");
        assert!(rows.len() <= MAX_ROWS, "capped at the constant");
        assert_eq!(envelope["truncated"], true);
    }

    /// Grep reads CONTENTS through the seam (rp8-replan P1.2): plain
    /// text grouped per file, `line: text` rows under each path, a miss
    /// says so.
    #[test]
    fn pinned_grep_searches_through_the_seam() {
        let tree = TempTree::new("grep");
        tree.write("a.rs", "fn alpha() {}\nfn beta() {}\n");
        tree.write("b.rs", "let alpha = 1;\n");
        let seam = std::sync::Arc::new(TempSeam::new(tree.root.clone()));
        let env = env_for(&tree, &seam);
        let reg = ToolRegistry::tier0();
        let out = reg
            .dispatch(&env, "grep", r#"{"pattern":"alpha"}"#)
            .expect("grep");
        assert!(out.contains("a.rs\n1: fn alpha() {}\n"), "grouped: {out}");
        assert!(out.contains("b.rs\n1: let alpha = 1;\n"), "grouped: {out}");
        assert!(out.ends_with("[2 matches in 2 files]\n"), "{out}");
        let out = reg
            .dispatch(&env, "grep", r#"{"pattern":"nomatch-anywhere"}"#)
            .expect("grep miss");
        assert!(out.contains("no matches"), "a miss says so: {out}");
    }

    /// rp8-replan P1.2: `path` scopes the search to a directory or one
    /// file; a scope outside the root is refused.
    #[test]
    fn pinned_grep_takes_a_path_scope() {
        let tree = TempTree::new("grep-scope");
        tree.write("src/a.rs", "needle one\n");
        tree.write("src/deep/b.rs", "needle two\n");
        tree.write("docs/c.md", "needle three\n");
        let seam = std::sync::Arc::new(TempSeam::new(tree.root.clone()));
        let env = env_for(&tree, &seam);
        let reg = ToolRegistry::tier0();
        let out = reg
            .dispatch(&env, "grep", r#"{"pattern":"needle","path":"src"}"#)
            .expect("grep");
        assert!(out.contains("src/a.rs\n"), "{out}");
        assert!(out.contains("src/deep/b.rs\n"), "{out}");
        assert!(!out.contains("docs/c.md"), "{out}");
        let out = reg
            .dispatch(&env, "grep", r#"{"pattern":"needle","path":"docs/c.md"}"#)
            .expect("grep one file");
        assert!(out.starts_with("docs/c.md\n1: needle three\n"), "{out}");
        let err = reg
            .dispatch(&env, "grep", r#"{"pattern":"needle","path":"../x"}"#)
            .expect_err("escape refused");
        assert!(matches!(err, ToolError::Refused(_)), "{err:?}");
    }

    /// rp8-replan P0.4: when the walk cap cut the file list, a grep
    /// searched only part of the tree, and it says so.
    #[test]
    fn pinned_grep_reports_the_walker_truncation() {
        let tree = TempTree::new("grep-walk-cap");
        for i in 0..40 {
            tree.write(&format!("many/f{i:04}.txt"), "needle\n");
        }
        let seam = std::sync::Arc::new(TempSeam::new(tree.root.clone()));
        let env = env_for(&tree, &seam);
        let out = grep::grep_capped(&env, "absent-from-every-file", None, 10).expect("grep");
        assert!(
            out.contains("the search covered only the first 10 files"),
            "a partial search says so: {out}"
        );
    }

    /// The walk cap is not the output cap: a tree larger than MAX_ROWS is
    /// still searched whole (a full worktree has thousands of files).
    #[test]
    fn pinned_grep_searches_past_max_rows_files() {
        let tree = TempTree::new("grep-big-tree");
        for i in 0..(MAX_ROWS + 40) {
            tree.write(&format!("many/f{i:04}.txt"), "hay\n");
        }
        tree.write("many/z_last.txt", "needle\n");
        let seam = std::sync::Arc::new(TempSeam::new(tree.root.clone()));
        let env = env_for(&tree, &seam);
        let out = ToolRegistry::tier0()
            .dispatch(&env, "grep", r#"{"pattern":"needle"}"#)
            .expect("grep");
        assert!(out.contains("many/z_last.txt\n1: needle\n"), "{out}");
        assert!(!out.contains("covered only"), "{out}");
    }

    /// Find matches NAMES.
    #[test]
    fn pinned_find_matches_names() {
        let tree = TempTree::new("find");
        tree.write("src/x_tool.rs", "x");
        tree.write("docs/other.md", "y");
        let seam = std::sync::Arc::new(TempSeam::new(tree.root.clone()));
        let env = env_for(&tree, &seam);
        let reg = ToolRegistry::tier0();
        let out = reg
            .dispatch(&env, "find", r#"{"name":"x_tool"}"#)
            .expect("find");
        assert!(out.contains("x_tool.rs"));
        assert!(!out.contains("other.md"));
    }

    /// The interposition seam: a refusing hook denies the call BEFORE any
    /// effect — the probe ran, the tool did not, zero writes.
    #[test]
    fn pinned_before_tool_call_refuses_before_any_effect() {
        let tree = TempTree::new("hook");
        tree.write("x.txt", "content");
        let seam = std::sync::Arc::new(TempSeam::new(tree.root.clone()));
        let env = env_for(&tree, &seam);
        let refused = |name: &str, _args: &str| -> Result<(), String> {
            if name == "read" {
                Err("policy says no".into())
            } else {
                Ok(())
            }
        };
        let reg = ToolRegistry::tier0().with_before(refused);
        let err = reg
            .dispatch(&env, "read", r#"{"path":"x.txt"}"#)
            .expect_err("the hook refuses");
        assert!(
            matches!(err, ToolError::Refused(ref m) if m == "policy says no"),
            "the hook's reason rides the error: {err:?}"
        );
        assert_eq!(
            seam.write_count(),
            0,
            "zero writes — read-only, and the hook ran first"
        );
    }

    /// Hardening 4.1: a call's arguments are capped at
    /// [`TOOL_ARGS_CAP`] before the probe, the hook or the tool runs,
    /// except `write` and `edit`, whose content the model's output cap
    /// already bounds (a file past 16 KiB is an ordinary write).
    #[test]
    fn a_call_past_the_argument_cap_is_refused_before_any_tool() {
        let tree = TempTree::new("argcap");
        tree.write("x.txt", "content");
        let seam = std::sync::Arc::new(TempSeam::new(tree.root.clone()));
        let env = env_for(&tree, &seam);
        let reg = ToolRegistry::tier1();
        let long = "a".repeat(TOOL_ARGS_CAP);
        let err = reg
            .dispatch(&env, "read", &format!(r#"{{"path":"{long}"}}"#))
            .expect_err("over the cap");
        assert!(
            matches!(err, ToolError::Refused(ref m) if m.contains("16384 bytes")),
            "the cap is named: {err:?}"
        );
        let big = "b".repeat(2 * TOOL_ARGS_CAP);
        // The test env is read-only: the write passes the cap and reaches
        // the envelope, which is the refusal it gets.
        let past = reg.dispatch(
            &env,
            "write",
            &serde_json::json!({ "path": "big.txt", "content": big }).to_string(),
        );
        assert!(
            !matches!(past, Err(ToolError::Refused(ref m)) if m.contains("bytes")),
            "a write past 16 KiB is not refused by the cap: {past:?}"
        );
        assert_eq!(TOOL_ARGS_CAP, 16 * 1024);
    }

    /// Hardening B3: the hook is owned, so a registry built with the
    /// kernel's policy moves to the run's thread and still refuses there.
    #[test]
    fn an_owned_hook_travels_with_its_registry() {
        fn assert_send<T: Send>(_: &T) {}
        let reg = ToolRegistry::tier1().with_before(|name: &str, _args: &str| {
            if name == "write" {
                Err("no writes".into())
            } else {
                Ok(())
            }
        });
        assert_send(&reg);
        let refused = std::thread::spawn(move || {
            let tree = TempTree::new("hook-thread");
            let seam = TempSeam::new(tree.root.clone());
            let env = ExecutionEnv {
                fs: std::sync::Arc::new(seam),
                read_only: false,
                allow_process: false,
                root: tree.root.to_string_lossy().into_owned(),
                allowed_commands: Vec::new(),
            };
            reg.dispatch(&env, "write", r#"{"path":"a.txt","content":"x"}"#)
                .expect_err("refused on the run thread")
                .refusal_text()
        })
        .join()
        .expect("thread");
        assert_eq!(refused, "no writes");
    }

    /// THE EXIT GATE (stages note 07 §5): the scripted read-only task —
    /// glob for sources, read one, quote the signature — completes with
    /// ZERO writes and no audit surface (no store; the roll is RP2's).
    #[test]
    fn pinned_scripted_read_only_task_completes() {
        let tree = TempTree::new("task");
        tree.write(
            "src/gate.rs",
            "pub fn decide_verdict(x: u64) -> bool { x > 3 }\n",
        );
        tree.write("README.md", "docs\n");
        let seam = std::sync::Arc::new(TempSeam::new(tree.root.clone()));
        let env = env_for(&tree, &seam);
        let reg = ToolRegistry::tier0();

        // Step 1: glob for the sources.
        let out = reg
            .dispatch(&env, "glob", r#"{"pattern":"src/*.rs"}"#)
            .expect("glob");
        assert!(
            out.contains("gate.rs"),
            "the walker finds the source: {out}"
        );
        // Step 2: read it.
        let out = reg
            .dispatch(&env, "read", r#"{"path":"src/gate.rs"}"#)
            .expect("read");
        assert!(
            out.contains("pub fn decide_verdict"),
            "the signature is quotable: {out}"
        );
        // The task wrote NOTHING.
        assert_eq!(seam.write_count(), 0, "a read-only task makes zero writes");
    }

    /// The caps are NAMED constants, not magic numbers.
    #[test]
    fn pinned_caps_are_named() {
        assert_eq!(TOOL_OUTPUT_CAP, 16 * 1024);
        assert_eq!(MAX_ROWS, 500);
    }

    /// The refusal reaches the model with its reason (fix, 2026-12-08):
    /// `read`, `grep`, `glob` and `find` used to pass the label-only
    /// Display through, so the model saw "tool refused" or "tool seam
    /// error" and nothing it could act on. The text names the model's own
    /// path, root-relative, and never the root.
    #[test]
    fn pinned_tool_refusals_carry_their_reason() {
        let tree = TempTree::new("refusal-text");
        tree.write("a.txt", "x\n");
        std::fs::write(tree.root.join("bin.dat"), [0xff_u8, 0xfe, 0x00]).expect("bin");
        let seam = std::sync::Arc::new(TempSeam::new(tree.root.clone()));
        let env = env_for(&tree, &seam);
        let reg = ToolRegistry::tier0();
        let root = tree.root.to_string_lossy().into_owned();

        let missing = reg
            .dispatch(&env, "read", r#"{"path":"src/nope.rs"}"#)
            .expect_err("missing");
        let text = missing.refusal_text();
        assert_eq!(
            text,
            "src/nope.rs: no such file; use glob or find to locate it"
        );

        let abs = format!(r#"{{"path":"{root}/gone.rs"}}"#);
        let text = reg
            .dispatch(&env, "read", &abs)
            .expect_err("missing")
            .refusal_text();
        assert_eq!(text, "gone.rs: no such file; use glob or find to locate it");
        assert!(!text.contains(&root), "the root never leaks: {text}");

        let text = reg
            .dispatch(&env, "read", r#"{"path":"bin.dat"}"#)
            .expect_err("binary")
            .refusal_text();
        assert!(
            text.starts_with("bin.dat: cannot be read as text"),
            "{text}"
        );

        let text = reg
            .dispatch(&env, "glob", r#"{"pattern":"src/[*.rs"}"#)
            .expect_err("bad glob")
            .refusal_text();
        assert!(text.starts_with("bad glob:"), "{text}");

        let text = reg
            .dispatch(&env, "find", r#"{"name":""}"#)
            .expect_err("empty")
            .refusal_text();
        assert_eq!(text, "find needs a name");
        let text = reg
            .dispatch(&env, "grep", r#"{"pattern":""}"#)
            .expect_err("empty")
            .refusal_text();
        assert_eq!(text, "grep needs a pattern");
    }

    /// The lexical guard compares on a component boundary: a sibling
    /// directory whose name starts with the root's name is outside it.
    #[test]
    fn pinned_guard_compares_the_root_on_a_component_boundary() {
        let tree = TempTree::new("guard-boundary");
        let seam = std::sync::Arc::new(TempSeam::new(tree.root.clone()));
        let env = env_for(&tree, &seam);
        let root = tree.root.to_string_lossy().into_owned();
        let sibling = format!("{root}-other/secret.txt");
        let err = walker::guard(&env, &sibling).expect_err("sibling refused");
        assert!(matches!(err, ToolError::PathEscape(_)), "{err:?}");
        assert!(walker::guard(&env, &format!("{root}/in.txt")).is_ok());
        assert!(walker::guard(&env, &root).is_ok());
    }
}
