//! Non-secret on-disk config for the piekstra CLI family.
//!
//! Stores only preferences (default username, default account, …) at
//! `${XDG_CONFIG_HOME:-~/.config}/<app>/config.json`. Secrets never land
//! here — they live in the OS keychain (see `pk-cli-secrets`).
//!
//! What is not secret can still be private (a profile's grants name a
//! person's account at a provider), so [`ConfigStore::save`] writes the file
//! owner-only and replaces it atomically.
//!
//! A command that changes the config calls [`ConfigStore::update`], which
//! loads, changes and saves it under an exclusive lock, so two writers
//! running at once both land. Never `load`, then a network or keychain call,
//! then `save`: a writer that ran in between is silently undone (DESIGN.md
//! §2.5, conformance.md). Do the slow work first, then `update`, re-checking
//! inside the closure what the work depended on.

pub mod profile;

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use pk_cli_core::private_file::{self, Replace};

use pk_cli_core::CliError;
use serde::{de::DeserializeOwned, Serialize};

/// How long [`ConfigStore::update`] waits for another writer's lock before
/// it gives up. A holder only loads, changes and writes a small file, so a
/// lock held this long belongs to a stuck process.
pub const LOCK_WAIT: Duration = Duration::from_secs(10);

/// How often a waiting [`ConfigStore::update`] tries the lock again.
const LOCK_POLL: Duration = Duration::from_millis(25);

/// A config store bound to an app directory name (usually the binary name).
pub struct ConfigStore {
    app: String,
    /// Explicit path override (the global `--config <PATH>` flag).
    override_path: Option<PathBuf>,
    /// How long [`ConfigStore::update`] waits for the lock.
    lock_wait: Duration,
}

impl ConfigStore {
    pub fn new(app: impl Into<String>) -> Self {
        ConfigStore {
            app: app.into(),
            override_path: None,
            lock_wait: LOCK_WAIT,
        }
    }

    pub fn with_override(mut self, path: Option<impl Into<PathBuf>>) -> Self {
        self.override_path = path.map(Into::into);
        self
    }

    /// Wait at most `wait` for the lock in [`ConfigStore::update`] instead
    /// of [`LOCK_WAIT`]. For a test, or a caller that would rather fail fast.
    pub fn with_lock_wait(mut self, wait: Duration) -> Self {
        self.lock_wait = wait;
        self
    }

    /// `${XDG_CONFIG_HOME:-~/.config}/<app>/config.json`, unless overridden. `~` is `HOME`,
    /// then `USERPROFILE`: Windows normally sets only the second, and a client that starts
    /// outside a shell, as Claude Desktop does, sees no other.
    pub fn path(&self) -> Result<PathBuf, CliError> {
        if let Some(p) = &self.override_path {
            return Ok(p.clone());
        }
        let base = config_base(|name| std::env::var_os(name)).ok_or_else(|| {
            CliError::Other(
                "cannot locate the home directory (HOME and USERPROFILE are unset)".into(),
            )
        })?;
        Ok(base.join(&self.app).join("config.json"))
    }

    /// Load the typed config; a missing file yields `T::default()`.
    pub fn load<T: DeserializeOwned + Default>(&self) -> Result<T, CliError> {
        let path = self.path()?;
        match fs::read_to_string(&path) {
            Ok(s) => serde_json::from_str(&s)
                .map_err(|e| CliError::Other(format!("parsing {}: {e}", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
            Err(e) => Err(CliError::Other(format!("reading {}: {e}", path.display()))),
        }
    }

    /// Write the config owner-only and atomically, through
    /// [`pk_cli_core::private_file`]: a `0600` temporary file beside it,
    /// synced, renamed over it, the directory synced. A crash leaves the old
    /// file or the new one, never part of either, and no other local account
    /// can read it. A file an earlier release left at a wider mode is
    /// replaced by a `0600` one on the first write. A directory this creates
    /// is `0700`; one that exists keeps its mode, since `--config` may name a
    /// file in a shared directory. A `config.json` that is a symlink (a
    /// dotfiles checkout's) is written through to its final target, created
    /// with its directory if missing, so the link survives.
    ///
    /// `save` takes no lock. A command that read the config to change it
    /// calls [`ConfigStore::update`] instead.
    pub fn save<T: Serialize>(&self, config: &T) -> Result<(), CliError> {
        self.write(&encode(config)?)
    }

    /// Load the config, apply `f` to it and save the result, all under an
    /// exclusive lock, so a concurrent `update` (in this process or another)
    /// waits and then sees this one's change. `f` sees the config as it is
    /// on disk now, read after the lock is taken.
    ///
    /// The result is saved, as [`ConfigStore::save`] does, only when `f`
    /// returns `Ok` and the config it leaves differs from the one it was
    /// given; an `Err` from `f` is returned with nothing written. Either way
    /// the lock is released before this returns.
    ///
    /// The lock is an OS advisory lock (`File::lock`) on `config.json.lock`
    /// beside the file the config resolves to ([`ConfigStore::lock_path`]),
    /// created owner-only. The operating system releases it when its holder
    /// exits however it exits, so a crashed writer never leaves it stuck. A
    /// contender tries it every 25 ms for [`LOCK_WAIT`]
    /// ([`ConfigStore::with_lock_wait`]), then fails naming the lock file,
    /// having changed nothing. It only excludes writers that take it: a bare
    /// `save` does not.
    ///
    /// Keep `f` short: no network call, keychain read or prompt inside it.
    /// Do that work before, then re-check inside `f` that what it relied on
    /// still holds. Not reentrant: an `update` inside `f` waits on its own
    /// caller until it times out.
    pub fn update<T, R>(&self, f: impl FnOnce(&mut T) -> Result<R, CliError>) -> Result<R, CliError>
    where
        T: Serialize + DeserializeOwned + Default,
    {
        let _held = self.lock()?;
        let mut config: T = self.load()?;
        let before = encode(&config)?;
        let result = f(&mut config)?;
        let after = encode(&config)?;
        if after != before {
            self.write(&after)?;
        }
        Ok(result)
    }

    /// The lock file [`ConfigStore::update`] takes: `<file>.lock` beside the
    /// file the config path resolves to through any symlinks, so a config
    /// linked from a dotfiles checkout is locked where it really lives, and
    /// every path to it shares one lock.
    pub fn lock_path(&self) -> Result<PathBuf, CliError> {
        let target = self.target()?;
        let mut name = target
            .file_name()
            .map(OsString::from)
            .ok_or_else(|| CliError::Other(format!("`{}` names no file", target.display())))?;
        name.push(".lock");
        Ok(target.with_file_name(name))
    }

    fn lock(&self) -> Result<Held, CliError> {
        let path = self.lock_path()?;
        let file = open_lock(&path).map_err(|e| {
            CliError::Other(format!("opening the config lock {}: {e}", path.display()))
        })?;
        let started = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Held(file)),
                Err(TryLockError::Error(e)) => {
                    return Err(CliError::Other(format!(
                        "locking the config lock {}: {e}",
                        path.display()
                    )))
                }
                Err(TryLockError::WouldBlock) => {
                    let waited = started.elapsed();
                    if waited >= self.lock_wait {
                        return Err(CliError::Other(format!(
                            "another process has held the config lock {} for over {:?}; \
                             nothing was changed",
                            path.display(),
                            self.lock_wait
                        ))
                        .with_remedy(
                            "try again; if it persists, find the stuck process that has the \
                             file open (`lsof <file>`)",
                        ));
                    }
                    std::thread::sleep(LOCK_POLL.min(self.lock_wait - waited));
                }
            }
        }
    }

    /// The file a write reaches: [`ConfigStore::path`] through its symlinks.
    fn target(&self) -> Result<PathBuf, CliError> {
        let path = self.path()?;
        private_file::resolve_links(&path)
            .map_err(|e| CliError::Other(format!("resolving {}: {e}", path.display())))
    }

    fn write(&self, body: &str) -> Result<(), CliError> {
        let target = self.target()?;
        if let Some(dir) = target.parent().filter(|d| !d.as_os_str().is_empty()) {
            private_file::create_dir_all(dir)
                .map_err(|e| CliError::Other(format!("creating {}: {e}", dir.display())))?;
        }
        private_file::write(&target, body.as_bytes(), Replace::Always)
            .map_err(|e| CliError::Other(format!("writing {}: {e}", target.display())))
    }

    /// Remove the config file entirely (used by `auth logout --forget`).
    /// Returns `true` if a file was removed.
    pub fn clear(&self) -> Result<bool, CliError> {
        let path = self.path()?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(CliError::Other(format!("removing {}: {e}", path.display()))),
        }
    }
}

fn encode<T: Serialize>(config: &T) -> Result<String, CliError> {
    serde_json::to_string_pretty(config)
        .map_err(|e| CliError::Other(format!("serializing config: {e}")))
}

/// Open (creating it, owner-only, with its directory) the lock file. It is
/// never removed: deleting a lock file another process has open, or is about
/// to lock, would let two holders lock two different files.
fn open_lock(path: &Path) -> std::io::Result<File> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        private_file::create_dir_all(dir)?;
    }
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    // One an earlier run left wider (a umask, a copy) is tightened; it holds
    // nothing, so a failure here is not worth refusing the update over.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = file.metadata() {
            if meta.permissions().mode() & 0o077 != 0 {
                let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
            }
        }
    }
    Ok(file)
}

/// The open lock file, locked until dropped.
struct Held(File);

impl Drop for Held {
    /// Unlocks rather than relying on the close: a process another thread is
    /// spawning holds a copy of the descriptor until it execs, and the lock
    /// would last as long as that copy.
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Where configs live, from the environment `var` reads. An empty variable counts as unset.
fn config_base(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let set = |name: &str| var(name).filter(|value| !value.is_empty());
    set("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| {
        set("HOME")
            .or_else(|| set("USERPROFILE"))
            .map(|home| PathBuf::from(home).join(".config"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    struct Demo {
        #[serde(skip_serializing_if = "Option::is_none")]
        username: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        account: Option<String>,
    }

    /// A fresh directory per test: tests run in parallel in one process.
    fn fresh_dir(tag: &str) -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "pk-cli-config-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn demo() -> Demo {
        Demo {
            username: Some("user@example.com".into()),
            account: None,
        }
    }

    fn leftovers(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect()
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn a_new_config_is_owner_only_in_an_owner_only_directory() {
        let root = fresh_dir("new");
        let path = root.join("app").join("config.json");
        let store = ConfigStore::new("test").with_override(Some(path.clone()));
        store.save(&demo()).unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&root.join("app")), 0o700);
        assert_eq!(mode(&root), 0o700);
        assert_eq!(store.load::<Demo>().unwrap(), demo());
        assert!(leftovers(&root.join("app")).is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn a_wider_file_is_tightened_and_its_directory_left_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = fresh_dir("wide");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let path = dir.join("config.json");
        fs::write(&path, "{}").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let store = ConfigStore::new("test").with_override(Some(path.clone()));
        store.save(&demo()).unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&dir), 0o755);
        assert_eq!(store.load::<Demo>().unwrap(), demo());
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_config_is_written_through_and_the_link_kept() {
        let dir = fresh_dir("link");
        fs::create_dir_all(dir.join("real")).unwrap();
        let target = dir.join("real").join("config.json");
        fs::write(&target, "{}").unwrap();
        let link = dir.join("config.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let store = ConfigStore::new("test").with_override(Some(link.clone()));
        store.save(&demo()).unwrap();
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(mode(&target), 0o600);
        assert_eq!(store.load::<Demo>().unwrap(), demo());
        let _ = fs::remove_dir_all(dir);
    }

    /// A dotfiles link made before its file exists: the first save creates
    /// the target, and its missing directory `0700`.
    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_gets_its_target_created() {
        let dir = fresh_dir("dangling");
        fs::create_dir_all(&dir).unwrap();
        let link = dir.join("config.json");
        std::os::unix::fs::symlink(Path::new("dotfiles/app/config.json"), &link).unwrap();
        let store = ConfigStore::new("test").with_override(Some(link.clone()));
        store.save(&demo()).unwrap();
        let target = dir.join("dotfiles").join("app").join("config.json");
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(mode(&target), 0o600);
        assert_eq!(mode(&dir.join("dotfiles")), 0o700);
        assert_eq!(store.load::<Demo>().unwrap(), demo());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_write_keeps_the_old_file_and_leaves_no_temporary_one() {
        let dir = fresh_dir("fail");
        fs::create_dir_all(&dir).unwrap();
        // A directory where the config should be: the rename fails after the
        // temporary file is written.
        let path = dir.join("config.json");
        fs::create_dir(&path).unwrap();
        let store = ConfigStore::new("test").with_override(Some(path.clone()));
        assert!(store.save(&demo()).is_err());
        assert!(path.is_dir());
        assert!(leftovers(&dir).is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_write_leaves_the_old_config_whole() {
        use std::os::unix::fs::PermissionsExt;
        let dir = fresh_dir("ro");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let store = ConfigStore::new("test").with_override(Some(path.clone()));
        store.save(&demo()).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
        let other = Demo {
            username: None,
            account: Some("acct".into()),
        };
        let refused = store.save(&other);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        // Root writes into a 0500 directory; the refusal is then not testable.
        if refused.is_err() {
            assert_eq!(store.load::<Demo>().unwrap(), demo());
        }
        assert!(leftovers(&dir).is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    type Counters = std::collections::BTreeMap<String, u32>;

    /// Take the lock the way another process would: its own open file.
    fn hold_lock(store: &ConfigStore) -> File {
        let file = open_lock(&store.lock_path().unwrap()).unwrap();
        file.lock().unwrap();
        file
    }

    #[test]
    fn concurrent_updates_all_land() {
        let dir = fresh_dir("concurrent");
        let path = dir.join("config.json");
        const WRITERS: usize = 8;
        let barrier = std::sync::Barrier::new(WRITERS);
        std::thread::scope(|scope| {
            for i in 0..WRITERS {
                let (path, barrier) = (&path, &barrier);
                scope.spawn(move || {
                    let store = ConfigStore::new("test").with_override(Some(path.clone()));
                    barrier.wait();
                    store
                        .update(|c: &mut Counters| {
                            // Long enough that the others arrive while this
                            // one holds what it read: without the lock, all
                            // but one change would be lost.
                            std::thread::sleep(Duration::from_millis(20));
                            c.insert(format!("writer{i}"), 1);
                            Ok(())
                        })
                        .unwrap();
                });
            }
        });
        let store = ConfigStore::new("test").with_override(Some(path));
        let got: Counters = store.load().unwrap();
        assert_eq!(got.len(), WRITERS, "{got:?}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn update_returns_the_closure_result_and_an_error_writes_nothing() {
        let dir = fresh_dir("err");
        let path = dir.join("config.json");
        let store = ConfigStore::new("test").with_override(Some(path.clone()));
        let n = store
            .update(|c: &mut Counters| {
                c.insert("a".into(), 1);
                Ok(c.len())
            })
            .unwrap();
        assert_eq!(n, 1);
        let err = store
            .update(|c: &mut Counters| -> Result<(), CliError> {
                c.insert("b".into(), 2);
                Err(CliError::Usage("refused".into()))
            })
            .unwrap_err();
        assert_eq!(err, CliError::Usage("refused".into()));
        let got: Counters = store.load().unwrap();
        assert_eq!(got.keys().collect::<Vec<_>>(), ["a"]);
        // The lock was released with the error: the next update gets it at once.
        store
            .with_lock_wait(Duration::ZERO)
            .update(|_: &mut Counters| Ok(()))
            .unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_update_that_changes_nothing_writes_nothing() {
        let dir = fresh_dir("unchanged");
        let path = dir.join("config.json");
        let store = ConfigStore::new("test").with_override(Some(path.clone()));
        store.update(|_: &mut Counters| Ok(())).unwrap();
        assert!(!path.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_held_lock_times_out_naming_the_lock_file_and_changes_nothing() {
        let dir = fresh_dir("timeout");
        let path = dir.join("config.json");
        let store = ConfigStore::new("test")
            .with_override(Some(path.clone()))
            .with_lock_wait(Duration::from_millis(100));
        store.save(&demo()).unwrap();
        let _other = hold_lock(&store);
        let started = Instant::now();
        let mut ran = false;
        let err = store
            .update(|d: &mut Demo| {
                ran = true;
                d.account = Some("acct".into());
                Ok(())
            })
            .unwrap_err();
        let waited = started.elapsed();
        assert!(!ran);
        assert!(waited >= Duration::from_millis(100), "{waited:?}");
        assert!(waited < Duration::from_secs(5), "{waited:?}");
        assert_eq!(err.exit_code(), 1);
        let lock = store.lock_path().unwrap();
        assert_eq!(lock, dir.join("config.json.lock"));
        assert!(
            err.to_string().contains(&lock.display().to_string()),
            "{err}"
        );
        assert_eq!(store.load::<Demo>().unwrap(), demo());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_default_wait_is_ten_seconds() {
        assert_eq!(LOCK_WAIT, Duration::from_secs(10));
        assert_eq!(ConfigStore::new("x").lock_wait, LOCK_WAIT);
    }

    /// A holder that goes away without unlocking (its file closed, as when
    /// its process dies) blocks nobody.
    #[test]
    fn a_dropped_holder_does_not_block() {
        let dir = fresh_dir("dropped");
        let path = dir.join("config.json");
        let store = ConfigStore::new("test")
            .with_override(Some(path.clone()))
            .with_lock_wait(Duration::ZERO);
        let held = hold_lock(&store);
        assert!(store.update(|_: &mut Counters| Ok(())).is_err());
        drop(held);
        // Not `Duration::ZERO`: another test spawning a process at this
        // moment holds a copy of every descriptor until it execs, the lock
        // with them, for a moment.
        ConfigStore::new("test")
            .with_override(Some(path))
            .with_lock_wait(Duration::from_secs(2))
            .update(|c: &mut Counters| {
                c.insert("after".into(), 1);
                Ok(())
            })
            .unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    const HOLDER_DIR: &str = "PK_CLI_CONFIG_TEST_HOLDER";

    /// Does nothing unless run by `a_killed_holder_process_does_not_block`.
    #[test]
    fn holder_process() {
        if let Some(dir) = std::env::var_os(HOLDER_DIR) {
            let dir = PathBuf::from(dir);
            let store = ConfigStore::new("test").with_override(Some(dir.join("config.json")));
            store
                .update(|_: &mut Counters| {
                    fs::write(dir.join("held"), "").unwrap();
                    std::thread::sleep(Duration::from_secs(120));
                    Ok(())
                })
                .unwrap();
        }
    }

    #[test]
    fn a_killed_holder_process_does_not_block() {
        let dir = fresh_dir("killed");
        fs::create_dir_all(&dir).unwrap();
        let mut holder = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::holder_process", "--test-threads=1"])
            .env(HOLDER_DIR, &dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while !dir.join("held").exists() {
            assert!(Instant::now() < deadline, "the holder never took the lock");
            std::thread::sleep(Duration::from_millis(5));
        }
        let store = ConfigStore::new("test").with_override(Some(dir.join("config.json")));
        assert!(store.update_waiting(Duration::from_millis(50)).is_err());
        holder.kill().unwrap();
        holder.wait().unwrap();
        store.update_waiting(Duration::from_secs(10)).unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    impl ConfigStore {
        fn update_waiting(&self, wait: Duration) -> Result<(), CliError> {
            let store = ConfigStore::new("test")
                .with_override(self.override_path.clone())
                .with_lock_wait(wait);
            store.update(|c: &mut Counters| {
                c.insert("contender".into(), 1);
                Ok(())
            })
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_lock_file_is_owner_only_and_kept() {
        use std::os::unix::fs::PermissionsExt;
        let dir = fresh_dir("lockmode");
        fs::create_dir_all(&dir).unwrap();
        let store = ConfigStore::new("test").with_override(Some(dir.join("config.json")));
        let lock = store.lock_path().unwrap();
        fs::write(&lock, "").unwrap();
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o644)).unwrap();
        store
            .update(|c: &mut Counters| {
                c.insert("a".into(), 1);
                Ok(())
            })
            .unwrap();
        assert_eq!(mode(&lock), 0o600);
        let fresh = fresh_dir("lockmode-new");
        let store = ConfigStore::new("test").with_override(Some(fresh.join("app/config.json")));
        store
            .update(|c: &mut Counters| {
                c.insert("a".into(), 1);
                Ok(())
            })
            .unwrap();
        assert_eq!(mode(&fresh.join("app/config.json.lock")), 0o600);
        assert_eq!(mode(&fresh.join("app")), 0o700);
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(fresh);
    }

    /// The lock sits beside the real file, so the link and the real path
    /// share it, and the update writes through the link.
    #[cfg(unix)]
    #[test]
    fn a_symlinked_config_is_locked_beside_its_target() {
        let dir = fresh_dir("linklock");
        fs::create_dir_all(dir.join("dotfiles")).unwrap();
        fs::create_dir_all(dir.join("app")).unwrap();
        let target = dir.join("dotfiles").join("config.json");
        let link = dir.join("app").join("config.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let via_link = ConfigStore::new("test").with_override(Some(link.clone()));
        let direct = ConfigStore::new("test").with_override(Some(target.clone()));
        assert_eq!(
            via_link.lock_path().unwrap(),
            dir.join("dotfiles").join("config.json.lock")
        );
        assert_eq!(via_link.lock_path().unwrap(), direct.lock_path().unwrap());

        let held = hold_lock(&direct);
        let impatient = ConfigStore::new("test")
            .with_override(Some(link.clone()))
            .with_lock_wait(Duration::from_millis(50));
        assert!(impatient.update(|_: &mut Counters| Ok(())).is_err());
        drop(held);

        via_link
            .update(|c: &mut Counters| {
                c.insert("a".into(), 1);
                Ok(())
            })
            .unwrap();
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(!dir.join("app").join("config.json.lock").exists());
        let got: Counters = direct.load().unwrap();
        assert_eq!(got.get("a"), Some(&1));
        let _ = fs::remove_dir_all(dir);
    }

    fn temp_store() -> (ConfigStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!("pk-cli-config-test-{}", std::process::id()));
        let path = dir.join("config.json");
        (
            ConfigStore::new("test").with_override(Some(path.clone())),
            dir,
        )
    }

    #[test]
    fn roundtrip_and_clear() {
        let (store, dir) = temp_store();
        assert_eq!(store.load::<Demo>().unwrap(), Demo::default());
        let cfg = Demo {
            username: Some("user@example.com".into()),
            account: None,
        };
        store.save(&cfg).unwrap();
        assert_eq!(store.load::<Demo>().unwrap(), cfg);
        assert!(store.clear().unwrap());
        assert!(!store.clear().unwrap());
        let _ = fs::remove_dir_all(dir);
    }

    fn base_from(vars: &[(&str, &str)]) -> Option<PathBuf> {
        config_base(|name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        })
    }

    #[test]
    fn the_config_base_is_xdg_then_home_then_userprofile() {
        let xdg = ("XDG_CONFIG_HOME", "/x");
        let home = ("HOME", "/h");
        let profile = ("USERPROFILE", "/p");
        assert_eq!(base_from(&[xdg, home, profile]), Some(PathBuf::from("/x")));
        assert_eq!(
            base_from(&[home, profile]),
            Some(PathBuf::from("/h").join(".config"))
        );
        assert_eq!(
            base_from(&[profile]),
            Some(PathBuf::from("/p").join(".config"))
        );
        assert_eq!(base_from(&[]), None);
    }

    #[test]
    fn an_empty_variable_counts_as_unset() {
        assert_eq!(
            base_from(&[("XDG_CONFIG_HOME", ""), ("HOME", ""), ("USERPROFILE", "/p")]),
            Some(PathBuf::from("/p").join(".config"))
        );
        assert_eq!(base_from(&[("HOME", "")]), None);
    }

    #[test]
    fn default_path_is_xdg() {
        let store = ConfigStore::new("demo-app");
        let p = store.path().unwrap();
        assert!(p.ends_with("demo-app/config.json"));
    }
}
