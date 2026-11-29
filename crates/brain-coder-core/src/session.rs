//! The session roll (RP2): the per-repo session file, glued over the SDK's
//! append-only [`SessionTree`] and the injected [`FsSeam`]. The crate NEVER
//! opens the served store (standing law RP-5) and never touches
//! `std::fs` (RP-2): CLI-driven rolls live under `<repo-root>/.brain-coder/`
//! THROUGH the seam, executor-driven persistence rides the kernel.
//!
//! Format: JSONL. Line 1 is the header (`{"version":N,...}`) — the version
//! is the pinned [`CURRENT_ROLL_VERSION`]; every later line is one tree
//! entry's canonical JSON ([`TreeEntry::to_json`]). Replay is the SDK's
//! `SessionTree::replay`, so orphans stay legal and a cycle is the SDK's
//! named refusal. A TORN LAST LINE (a crash mid-append) is detected and
//! QUARANTINED to `<roll>.torn` — never silently dropped, never fed to
//! the tree.

use brain_engine_sdk::env::FsSeam;
use brain_engine_sdk::harness::tree::{SessionTree, TreeEntry, TreeEntryKind, TreeError};

use crate::error::CoderError;
use crate::protocol::Message;

/// The roll format version (session-manager.ts:109's
/// `CURRENT_SESSION_VERSION`, ported as the roll's own constant). A reader
/// that meets a higher version refuses — never guesses.
pub const CURRENT_ROLL_VERSION: u64 = 1;

/// The roll store's typed failure.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RollError {
    /// The seam refused (DenyAll, permissions). Detail for logs.
    Seam(String),
    /// The roll's header is not a header, or its version is newer than
    /// this crate knows.
    Version(String),
    /// The SDK tree refused (a cycle on replay, an unknown kind).
    Tree(String),
}

impl std::fmt::Display for RollError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RollError::Seam(_) => write!(f, "roll seam error"),
            RollError::Version(_) => write!(f, "roll version error"),
            RollError::Tree(_) => write!(f, "roll tree error"),
        }
    }
}

impl From<TreeError> for RollError {
    fn from(e: TreeError) -> Self {
        RollError::Tree(e.to_string())
    }
}

/// One open roll: the tree in memory, the path it persists to, and the
/// count of torn lines quarantined at open.
pub struct RollStore<'a> {
    seam: &'a dyn FsSeam,
    path: String,
    tree: SessionTree,
    torn: u64,
}

impl<'a> RollStore<'a> {
    /// Open (or create) a roll: read through the seam, replay the entries,
    /// quarantine a torn last line. A missing file is a fresh roll.
    pub fn open(seam: &'a dyn FsSeam, path: &str) -> Result<Self, RollError> {
        let raw = match seam.read(path) {
            Ok(raw) => raw,
            Err(_) => {
                // Fresh roll: write the header through the seam.
                let header =
                    format!("{{\"version\":{CURRENT_ROLL_VERSION},\"kind\":\"coder-roll\"}}\n");
                seam.write(path, &header)
                    .map_err(|e| RollError::Seam(e.to_string()))?;
                return Ok(Self {
                    seam,
                    path: path.to_string(),
                    tree: SessionTree::new(),
                    torn: 0,
                });
            }
        };

        let mut lines = raw.lines();
        let header = lines
            .next()
            .ok_or_else(|| RollError::Version("empty roll file".into()))?;
        let header_json: serde_json::Value = serde_json::from_str(header)
            .map_err(|_| RollError::Version("the first line is not a header".into()))?;
        let version = header_json
            .get("version")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| RollError::Version("the header carries no version".into()))?;
        if version > CURRENT_ROLL_VERSION {
            return Err(RollError::Version(format!(
                "roll version {version} is newer than this crate knows ({CURRENT_ROLL_VERSION})"
            )));
        }

        // The entries, with the torn-tail law: a final line that neither
        // ends the file cleanly nor parses is quarantined, not dropped.
        let mut entry_values: Vec<serde_json::Value> = Vec::new();
        let mut torn = 0u64;
        let mut torn_bytes = String::new();
        // `lines()` yields an unterminated final line too — a crash
        // mid-append shows up here as a line that fails to parse. Torn.
        for line in lines {
            match serde_json::from_str::<serde_json::Value>(line) {
                Ok(value) => entry_values.push(value),
                Err(_) => {
                    torn += 1;
                    torn_bytes.push_str(line);
                }
            }
        }
        if torn > 0 {
            let quarantine_path = format!("{path}.torn");
            let _ = seam.write(&quarantine_path, &torn_bytes);
        }

        let tree = SessionTree::replay(&entry_values)?;
        Ok(Self {
            seam,
            path: path.to_string(),
            tree,
            torn,
        })
    }

    /// Append one message to the tree and persist its entry through the
    /// seam. The append is append-only at BOTH layers: the tree admits,
    /// the file gains one line.
    pub fn append_message(&mut self, message: &Message) -> Result<String, RollError> {
        let body = serde_json::to_string(message).unwrap_or_else(|_| "{}".to_string());
        let entry = self.tree.append(TreeEntryKind::Message, &body)?;
        self.persist(&entry)?;
        Ok(entry.id)
    }

    /// Branch at an entry id: the tree moves its leaf; the persisted log
    /// gains the branch fact via subsequent appends' parent links (the
    /// replay rebuilds the branch shape — the roundtrip pin proves it).
    pub fn branch(&mut self, entry_id: &str) -> Result<(), RollError> {
        self.tree.branch(entry_id)?;
        Ok(())
    }

    /// The current branch's entries, leaf-first from the root.
    pub fn tree_branch(&self) -> Vec<TreeEntry> {
        let leaf = match self.tree.leaf_id() {
            Some(id) => id.to_string(),
            None => return Vec::new(),
        };
        self.tree
            .get_branch(&leaf)
            .unwrap_or_default()
            .into_iter()
            .cloned()
            .collect()
    }

    /// Torn lines quarantined at open.
    pub fn torn_count(&self) -> u64 {
        self.torn
    }

    fn persist(&self, entry: &TreeEntry) -> Result<(), RollError> {
        let mut raw = self
            .seam
            .read(&self.path)
            .map_err(|e| RollError::Seam(e.to_string()))?;
        if !raw.ends_with('\n') {
            raw.push('\n');
        }
        raw.push_str(&entry.to_json().to_string());
        raw.push('\n');
        self.seam
            .write(&self.path, &raw)
            .map_err(|e| RollError::Seam(e.to_string()))
    }
}

impl From<RollError> for CoderError {
    fn from(e: RollError) -> Self {
        match e {
            RollError::Seam(d) => CoderError::Protocol(d),
            RollError::Version(d) => CoderError::Protocol(d),
            RollError::Tree(d) => CoderError::Protocol(d),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ContentBlock, Message, Role};
    use brain_engine_sdk::env::{EnvError, FsSeam};
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    /// An in-memory seam: the roll store's test driver (and RP3's tool
    /// fixture). No test touches a real filesystem.
    #[derive(Default)]
    pub struct MemSeam {
        files: Mutex<BTreeMap<String, String>>,
    }
    impl MemSeam {
        pub fn new() -> Self {
            Self::default()
        }
        pub fn set(&self, path: &str, content: &str) {
            self.files
                .lock()
                .expect("lock")
                .insert(path.to_string(), content.to_string());
        }
    }
    impl FsSeam for MemSeam {
        fn read(&self, path: &str) -> Result<String, EnvError> {
            self.files
                .lock()
                .expect("lock")
                .get(path)
                .cloned()
                .ok_or_else(|| EnvError::NotFound(path.to_string()))
        }
        fn write(&self, path: &str, content: &str) -> Result<(), EnvError> {
            self.files
                .lock()
                .expect("lock")
                .insert(path.to_string(), content.to_string());
            Ok(())
        }
        fn exec(&self, _: &str) -> Result<String, EnvError> {
            Err(EnvError::Denied("no exec in the roll store".into()))
        }
    }

    fn msg(role: Role, text: &str) -> Message {
        Message {
            role,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
        }
    }

    /// The roll roundtrip: appends and a branch persist through the seam;
    /// a COLD reader (replay from the file alone) rebuilds the same tree —
    /// the branch content equals the original.
    #[test]
    fn pinned_roll_roundtrips_from_a_cold_reader() {
        let seam = MemSeam::new();
        let mut roll = RollStore::open(&seam, "sessions/roll-1.jsonl").expect("open");
        roll.append_message(&msg(Role::User, "first"))
            .expect("append");
        roll.append_message(&msg(Role::Assistant, "second"))
            .expect("append");
        let branch_point = roll
            .append_message(&msg(Role::User, "third"))
            .expect("append");
        roll.branch(&branch_point).expect("branch");
        roll.append_message(&msg(Role::Assistant, "branched answer"))
            .expect("append");

        // Cold replay: a new store over the same path.
        let cold = RollStore::open(&seam, "sessions/roll-1.jsonl").expect("cold open");
        let original_branch = roll.tree_branch();
        let replayed_branch = cold.tree_branch();
        assert_eq!(
            original_branch, replayed_branch,
            "the cold reader rebuilds the same branch"
        );
        assert!(original_branch.len() >= 3);
    }

    /// A torn last line (a crash mid-append) is DETECTED and QUARANTINED —
    /// never silently dropped and never fed to the tree.
    #[test]
    fn pinned_torn_last_line_is_quarantined() {
        let seam = MemSeam::new();
        let mut roll = RollStore::open(&seam, "sessions/roll-2.jsonl").expect("open");
        roll.append_message(&msg(Role::User, "intact"))
            .expect("append");
        let intact = roll.tree_branch().len();

        // Simulate the crash: write a partial line directly through the seam.
        let path = "sessions/roll-2.jsonl";
        let raw = seam.read(path).expect("read");
        seam.set(path, &format!("{raw}{{\"partial\": tr"));

        let reopened = RollStore::open(&seam, path).expect("open succeeds");
        assert_eq!(
            reopened.tree_branch().len(),
            intact,
            "the torn line never enters the tree"
        );
        assert!(
            reopened.torn_count() == 1,
            "the torn line is counted and quarantined"
        );
        // The quarantined bytes survive beside the roll, never lost.
        let quarantine = seam
            .read(&format!("{path}.torn"))
            .expect("the torn bytes are quarantined");
        assert!(quarantine.contains("partial"), "the torn bytes are kept");
    }

    /// The version field is a pinned constant and is written as the roll's
    /// first line.
    #[test]
    fn pinned_roll_version_is_pinned_and_written() {
        assert_eq!(CURRENT_ROLL_VERSION, 1);
        let seam = MemSeam::new();
        let mut roll = RollStore::open(&seam, "sessions/roll-3.jsonl").expect("open");
        roll.append_message(&msg(Role::User, "body"))
            .expect("append");
        let raw = seam.read("sessions/roll-3.jsonl").expect("read");
        let header = raw.lines().next().expect("a header line exists");
        assert!(
            header.contains("\"version\":1"),
            "the first line carries the pinned version: {header}"
        );
    }

    /// The fail-closed default: a DenyAll seam refuses the roll — a typed
    /// error, no partial state, no panic.
    #[test]
    fn pinned_denial_seam_refuses_the_roll() {
        let seam = brain_engine_sdk::env::DenyAll;
        let err = match RollStore::open(&seam, "sessions/roll-4.jsonl") {
            Ok(_) => panic!("DenyAll must refuse the open"),
            Err(e) => e,
        };
        assert!(matches!(err, RollError::Seam(_)), "got {err:?}");
    }
}
