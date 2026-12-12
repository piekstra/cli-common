//! An exclusive advisory lock on a file, shared by the family's locks:
//! `pk_cli_config::ConfigStore::update` and `pk_cli_auth::refresh_lock`.
//! Feature `lock`; it needs Rust 1.89 (`std::fs::File::lock`), above this
//! crate's floor, so only a crate that turns the feature on needs it.
//!
//! - **It cannot go stale.** The lock is the operating system's (`flock` on
//!   macOS and Linux, `LockFileEx` on Windows), released when its holder
//!   exits however it exits. Nothing ever clears a lock file, and none is
//!   ever deleted: deleting one another process has open, or is about to
//!   lock, would let two holders lock two different files.
//! - **The wait is bounded.** [`acquire`] tries the lock every `poll` until
//!   `wait` has passed, then answers [`Refused::Held`]. The caller picks the
//!   wait and the error: a lock held past the wait is transient, so the
//!   family's callers answer it with `CliError::Upstream` (exit 5, retry).
//! - **The file is owner-only.** Created `0600`; one left wider (a umask, a
//!   copy) is tightened. It holds nothing.
//! - **It is not reentrant.** Each [`acquire`] opens the file afresh, so a
//!   nested one waits on its own holder until it gives up.
//!
//! The caller creates the lock's directory, with the mode it wants.

#![allow(clippy::incompatible_msrv)] // `File::lock`: the feature documents 1.89.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// Why [`acquire`] did not take the lock.
#[derive(Debug)]
pub enum Refused {
    /// Another holder kept it past the wait. A retry can get past this.
    Held,
    /// The file could not be opened (`opening`) or locked (`locking`). A
    /// retry will not fix this.
    Broken {
        step: &'static str,
        error: io::Error,
    },
}

/// The open lock file, locked until dropped.
#[derive(Debug)]
pub struct Held(File);

impl Held {
    /// The open file, for a lock whose holder also writes in it.
    pub fn file(&self) -> &File {
        &self.0
    }
}

impl Drop for Held {
    /// Unlocks rather than relying on the close: a process another thread is
    /// spawning holds a copy of the descriptor until it execs, and the lock
    /// would last as long as that copy.
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Open (creating it, owner-only) the lock file at `path` and lock it,
/// trying every `poll` for at most `wait`. `Duration::ZERO` tries once.
/// `contended` runs once, the first time another holder has it, for a caller
/// that tells a person it is waiting.
pub fn acquire(
    path: &Path,
    wait: Duration,
    poll: Duration,
    contended: impl FnOnce(),
) -> Result<Held, Refused> {
    let file = open(path).map_err(|error| Refused::Broken {
        step: "opening",
        error,
    })?;
    let started = Instant::now();
    let mut contended = Some(contended);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Held(file)),
            Err(TryLockError::Error(error)) => {
                return Err(Refused::Broken {
                    step: "locking",
                    error,
                })
            }
            Err(TryLockError::WouldBlock) => {
                if let Some(contended) = contended.take() {
                    contended();
                }
                let waited = started.elapsed();
                if waited >= wait {
                    return Err(Refused::Held);
                }
                std::thread::sleep(poll.min(wait - waited));
            }
        }
    }
}

/// Open the lock file, creating it `0600`, and tighten one left wider. Its
/// directory must exist. Exposed for a test that holds a lock as another
/// process would, with its own open file.
pub fn open(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    // It holds nothing, so a failure to tighten is not worth refusing over.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = file.metadata() {
            if meta.permissions().mode() & 0o077 != 0 {
                let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
            }
        }
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn fresh(tag: &str) -> std::path::PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "pk-cli-core-lock-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_held_lock_is_refused_after_the_wait_and_free_once_dropped() {
        let dir = fresh("held");
        let path = dir.join("x.lock");
        let first = acquire(&path, Duration::ZERO, Duration::from_millis(5), || {}).unwrap();
        let mut told = 0;
        let started = Instant::now();
        let refused = acquire(
            &path,
            Duration::from_millis(60),
            Duration::from_millis(5),
            || told += 1,
        );
        assert!(matches!(refused, Err(Refused::Held)));
        assert!(started.elapsed() >= Duration::from_millis(60));
        assert_eq!(told, 1);
        drop(first);
        // Not ZERO: a process another test is spawning can hold a copy of
        // the descriptor for a moment.
        acquire(
            &path,
            Duration::from_secs(2),
            Duration::from_millis(5),
            || {},
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_directory_is_broken_not_held() {
        let dir = fresh("broken");
        let path = dir.join("absent").join("x.lock");
        let refused = acquire(&path, Duration::ZERO, Duration::from_millis(5), || {});
        assert!(matches!(
            refused,
            Err(Refused::Broken {
                step: "opening",
                ..
            })
        ));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_owner_only_and_a_wider_one_tightened() {
        use std::os::unix::fs::PermissionsExt;
        let dir = fresh("mode");
        let path = dir.join("x.lock");
        drop(acquire(&path, Duration::ZERO, Duration::from_millis(5), || {}).unwrap());
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        drop(open(&path).unwrap());
        assert_eq!(mode(&path), 0o600);
        let _ = std::fs::remove_dir_all(dir);
    }
}
