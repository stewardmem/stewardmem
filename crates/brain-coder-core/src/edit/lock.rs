//! The path-mutation lock (RP4) — the port of gjc's
//! `path-mutation-lock.ts` (112 LOC) in intent: mutations of ONE path
//! serialize; two closures on the same path never interleave. The lock is
//! process-local by design (the crate is single-process; cross-process
//! serialization is the seam's/file's business).

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

fn locks() -> &'static Mutex<HashSet<String>> {
    static LOCKS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Run `f` while holding the path's mutation lock. A path already locked
/// is a typed refusal (the caller retries or serializes deliberately) —
/// never a silent wait, never a deadlock.
pub fn with_path_lock<T>(
    path: &str,
    f: impl FnOnce() -> Result<T, super::ToolPatchError>,
) -> Result<T, super::ToolPatchError> {
    {
        // A poisoned registry (a closure panicked while holding a path)
        // is a typed internal failure, never an unwrap.
        let mut set = match locks().lock() {
            Ok(set) => set,
            Err(poisoned) => {
                return Err(super::ToolPatchError::PathLocked(format!(
                    "the lock registry is poisoned: {poisoned}"
                )));
            }
        };
        if !set.insert(path.to_string()) {
            return Err(super::ToolPatchError::PathLocked(path.to_string()));
        }
    }
    let result = f();
    if let Ok(mut set) = locks().lock() {
        set.remove(path);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::super::ToolPatchError;
    use super::*;

    /// The lock law: one holder per path; a second is refused; release
    /// frees it for the next.
    #[test]
    fn pinned_lock_serializes_and_refuses_the_second() {
        let path = "/repo/src/x.rs";
        let first = with_path_lock(path, || {
            // A second acquisition WHILE held is refused.
            let second = with_path_lock(path, || Ok::<_, ToolPatchError>(()));
            assert!(matches!(second, Err(ToolPatchError::PathLocked(_))));
            Ok(1)
        })
        .expect("the first holds");
        assert_eq!(first, 1);
        // Released: the next acquisition succeeds.
        let again = with_path_lock(path, || Ok::<_, ToolPatchError>(0));
        assert!(again.is_ok());
    }
}
