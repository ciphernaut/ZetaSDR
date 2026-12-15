//! `state_dir/serve.lock`: marks a state directory as owned by a running
//! `zeta serve`, so one-shot commands do not mutate it underneath. The lock
//! holds the server's pid; a lock whose pid is not alive (no `/proc/<pid>`,
//! so Linux only) is stale and ignored.

use std::path::{Path, PathBuf};

const NAME: &str = "serve.lock";

/// The pid the lock file at `path` holds, whatever may still be running under it.
fn pid_in(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// The pid of the live `zeta serve` that owns `state_dir`, if any.
pub fn owner(state_dir: &Path) -> Option<u32> {
    let pid = pid_in(&state_dir.join(NAME))?;
    Path::new(&format!("/proc/{pid}")).exists().then_some(pid)
}

/// The held lock; dropping it removes the file, while it still holds this
/// process's pid.
pub struct ServeLock(PathBuf);

impl Drop for ServeLock {
    fn drop(&mut self) {
        // A `serve` may have replaced a stale lock while this guard was alive:
        // the lock now names another process, and is not this guard's to remove.
        if pid_in(&self.0) == Some(std::process::id()) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

/// Write this process's pid beside `path` and link it into place. The link is
/// atomic and fails with `AlreadyExists` when a lock is there, and the lock holds
/// its pid from the instant it exists, so no reader ever sees an empty one. The
/// temp file is removed either way.
fn create(path: &Path) -> std::io::Result<ServeLock> {
    let temp = path.with_file_name(format!("{NAME}.{}.tmp", std::process::id()));
    std::fs::write(&temp, std::process::id().to_string())?;
    let linked = std::fs::hard_link(&temp, path);
    let _ = std::fs::remove_file(&temp);
    linked.map(|()| ServeLock(path.to_path_buf()))
}

/// Take the lock for this process, replacing a stale one.
pub fn acquire(state_dir: &Path) -> Result<ServeLock, String> {
    std::fs::create_dir_all(state_dir).map_err(|e| format!("{}: {e}", state_dir.display()))?;
    let path = state_dir.join(NAME);
    for _ in 0..2 {
        match create(&path) {
            Ok(lock) => return Ok(lock),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if let Some(pid) = owner(state_dir) {
                    return Err(format!(
                        "zeta serve (pid {pid}) already owns {}",
                        state_dir.display()
                    ));
                }
                std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Err(format!("{}: could not take the lock", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Releasing a lock another process took must leave it: a guard that no longer
    /// owns the lock — a stale one replaced by `serve` — can never remove it.
    #[test]
    fn release_leaves_a_lock_it_does_not_own() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(NAME);
        std::fs::write(&path, "1").unwrap();
        drop(ServeLock(path.clone()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "1");
    }

    /// A taken lock holds this process's pid from the instant the file exists, and
    /// leaves no temp file beside it: no reader ever sees an empty lock.
    #[test]
    fn a_taken_lock_holds_its_pid_and_leaves_no_temp() {
        let dir = tempfile::tempdir().unwrap();
        let lock = acquire(dir.path()).expect("the lock");
        let files: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(files, vec![NAME.to_string()]);
        assert_eq!(
            std::fs::read_to_string(dir.path().join(NAME)).unwrap(),
            std::process::id().to_string()
        );
        drop(lock);
        assert!(!dir.path().join(NAME).exists());
    }

    /// A live lock is kept and named; a stale one is replaced, and the guard that
    /// no longer owns it leaves the replacement alone.
    #[test]
    fn a_live_lock_is_kept_and_a_stale_one_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(NAME);
        let stale = acquire(dir.path()).expect("the lock");
        let err = match acquire(dir.path()) {
            Err(e) => e,
            Ok(_) => panic!("a live lock was replaced"),
        };
        assert!(err.contains(&std::process::id().to_string()), "{err}");
        // A pid no live process holds: what a crashed `serve` leaves.
        std::fs::write(&path, "4194305").unwrap();
        let fresh = acquire(dir.path()).expect("a stale lock is replaced");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            std::process::id().to_string()
        );
        drop(fresh);
        assert!(!path.exists());
        // The replaced guard's drop ran after another process's lock was gone:
        // it removed nothing of its own.
        drop(stale);
        assert!(!path.exists());
    }
}
