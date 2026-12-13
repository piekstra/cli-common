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

use std::cell::RefCell;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use pk_cli_core::lock_file;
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
    /// Where the lock file goes instead of the app's own config directory.
    lock_dir: Option<PathBuf>,
}

impl ConfigStore {
    pub fn new(app: impl Into<String>) -> Self {
        ConfigStore {
            app: app.into(),
            override_path: None,
            lock_wait: LOCK_WAIT,
            lock_dir: None,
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

    /// Keep the lock file in `dir` instead of `~/.config/<app>/`. For a test,
    /// or a store whose app directory is elsewhere. Every process writing the
    /// same config must name the same directory, so there is no fallback
    /// when the lock cannot be created in it.
    pub fn with_lock_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.lock_dir = Some(dir.into());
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
    /// The lock is an OS advisory lock (`pk_cli_core::lock_file`) on a file
    /// keyed to the config file; [`ConfigStore::lock_path`] says where it is
    /// and which processes share it. The operating system releases it when its holder
    /// exits however it exits, so a crashed writer never leaves it stuck. A
    /// contender tries it every 25 ms for [`LOCK_WAIT`]
    /// ([`ConfigStore::with_lock_wait`]), then fails with
    /// [`CliError::Upstream`] (exit 5: retry) naming the lock file, having
    /// changed nothing. It only excludes writers that take it: a bare `save`
    /// does not, and neither does a binary built on cli-common before 0.50.
    ///
    /// Where no lock file can be made, in the app's directory or in the
    /// config's own, `f` still runs on the loaded config: if it changes
    /// nothing this succeeds, read-only; if it changes something, nothing is
    /// written and the error (exit 1) names each lock tried.
    ///
    /// Keep `f` short: no network call, keychain read or prompt inside it.
    /// Do that work before, then re-check inside `f` that what it relied on
    /// still holds. Not reentrant: an `update` inside `f` waits on its own
    /// caller until it times out.
    pub fn update<T, R>(&self, f: impl FnOnce(&mut T) -> Result<R, CliError>) -> Result<R, CliError>
    where
        T: Serialize + DeserializeOwned + Default,
    {
        self.update_from(home_dir(), f)
    }

    /// [`ConfigStore::update`] with the home directory passed in, for a test.
    fn update_from<T, R>(
        &self,
        home: Option<PathBuf>,
        f: impl FnOnce(&mut T) -> Result<R, CliError>,
    ) -> Result<R, CliError>
    where
        T: Serialize + DeserializeOwned + Default,
    {
        let held = match self.lock(home) {
            Ok(held) => Ok(held),
            Err(Unlocked::Busy(e)) => return Err(e),
            Err(Unlocked::Unavailable(why)) => Err(why),
        };
        let mut config: T = self.load()?;
        let before = encode(&config)?;
        let result = f(&mut config)?;
        let after = encode(&config)?;
        if after != before {
            if let Err(why) = &held {
                return Err(CliError::Other(format!(
                    "{why}; the config was not changed, because writing it unlocked could undo \
                     another command's change"
                )));
            }
            self.write(&after)?;
        }
        drop(held);
        Ok(result)
    }

    /// The lock file [`ConfigStore::update`] takes, or would try first.
    ///
    /// **Where.** The app's own config directory, `~/.config/<app>/` (`~` is
    /// `HOME`, then `USERPROFILE`, as for `pk_cli_auth::refresh_lock`), so a
    /// config file linked into a dotfiles checkout leaves no lock file in
    /// the checkout. (Where `~/.config/<app>` itself is a link into one, the
    /// checkout is the app's directory and the lock is in it.) With no home
    /// directory, or where no lock file is there and one cannot be created,
    /// it is the config file's own directory instead. A lock file that
    /// exists and will not open, or may exist in a directory that cannot be
    /// searched, is never worked around: an update that changes something
    /// fails. [`ConfigStore::with_lock_dir`] names one directory and has no
    /// fallback.
    ///
    /// **Which.** `<file>.lock` when the config file is in the lock's
    /// directory (the usual `config.json.lock`), else `<file>.<hash>.lock`,
    /// the hash of the file's canonical path: symlinks followed in every
    /// component, a dangling one included, `..` resolved, and the part that
    /// does not exist yet appended as written. So every path to one file
    /// gets one lock, before and after its directory is created. The file
    /// holds nothing and is never removed.
    ///
    /// **Who it excludes.** Processes with the same home directory. For the
    /// usual config, in `~/.config/<app>/`, the fallback is that same
    /// `config.json.lock`, so a process with no home directory shares it
    /// too. For a config elsewhere (a linked one, `--config`,
    /// `XDG_CONFIG_HOME`), a process with another home directory, with none,
    /// or unable to create the lock in it takes a different lock, and the
    /// two do not exclude each other; give every writer the same `HOME`.
    pub fn lock_path(&self) -> Result<PathBuf, CliError> {
        Ok(self.lock_paths(home_dir())?.0)
    }

    /// The lock to take, and the one to take if that cannot be created.
    fn lock_paths(&self, home: Option<PathBuf>) -> Result<(PathBuf, Option<PathBuf>), CliError> {
        let target = canonical(&self.path()?)?;
        let name = target
            .file_name()
            .ok_or_else(|| CliError::Other(format!("`{}` names no file", target.display())))?
            .to_string_lossy()
            .into_owned();
        let own = target.with_file_name(format!("{name}.lock"));
        let dir = match (&self.lock_dir, home) {
            (Some(dir), _) => dir.clone(),
            (None, Some(home)) => home.join(".config").join(&self.app),
            (None, None) => return Ok((own, None)),
        };
        let dir = absolute(&dir)?;
        if Some(canonical(&dir)?.as_path()) == target.parent() {
            return Ok((dir.join(format!("{name}.lock")), None));
        }
        let key = fnv1a(target.as_os_str().as_encoded_bytes());
        let keyed = dir.join(format!("{name}.{key:016x}.lock"));
        Ok((keyed, self.lock_dir.is_none().then_some(own)))
    }

    fn lock(&self, home: Option<PathBuf>) -> Result<lock_file::Held, Unlocked> {
        let (first, fallback) = self
            .lock_paths(home)
            .map_err(|e| Unlocked::Unavailable(e.to_string()))?;
        let Some(fallback) = fallback else {
            return self.lock_at(&first);
        };
        match self.lock_at(&first) {
            // Only where the preferred lock file certainly does not exist.
            // One that is there and will not open, or whose directory will
            // not say (a root run's 0700 one), may be another process's
            // lock: taking a different one would split the two.
            Err(Unlocked::Unavailable(why)) if surely_absent(&first) => {
                self.lock_at(&fallback).map_err(|refused| match refused {
                    Unlocked::Unavailable(also) => {
                        Unlocked::Unavailable(format!("{why}; then {also}"))
                    }
                    busy => busy,
                })
            }
            taken => taken,
        }
    }

    fn lock_at(&self, path: &Path) -> Result<lock_file::Held, Unlocked> {
        if let Some(dir) = path.parent() {
            private_file::create_dir_all(dir).map_err(|e| {
                Unlocked::Unavailable(format!(
                    "creating {} for the config lock: {e}",
                    dir.display()
                ))
            })?;
        }
        lock_file::acquire(path, self.lock_wait, LOCK_POLL, || {}).map_err(
            |refused| match refused {
                lock_file::Refused::Held => Unlocked::Busy(
                    CliError::Upstream(format!(
                        "another process has held the config lock {} for over {:?}; nothing \
                     was changed",
                        path.display(),
                        self.lock_wait
                    ))
                    .with_remedy(format!(
                        "try again; if it persists, find the process holding it with `lsof {}`",
                        path.display()
                    )),
                ),
                lock_file::Refused::Broken { step, error } => Unlocked::Unavailable(format!(
                    "{step} the config lock {}: {error}",
                    path.display()
                )),
            },
        )
    }

    /// The file a write reaches: [`ConfigStore::path`] through its symlinks.
    fn target(&self) -> Result<PathBuf, CliError> {
        let path = self.path()?;
        private_file::resolve_links(&path)
            .map_err(|e| CliError::Other(format!("resolving {}: {e}", path.display())))
    }

    fn write(&self, body: &str) -> Result<(), CliError> {
        let target = self.target()?;
        self.keep_before_storage_names(&target, body)?;
        if let Some(dir) = target.parent().filter(|d| !d.as_os_str().is_empty()) {
            private_file::create_dir_all(dir)
                .map_err(|e| CliError::Other(format!("creating {}: {e}", dir.display())))?;
        }
        private_file::write(&target, body.as_bytes(), Replace::Always)
            .map_err(|e| CliError::Other(format!("writing {}: {e}", target.display())))
    }

    /// Where the config as it was before its first storage name is kept:
    /// `<file>.before-storage-names`, beside the config's own path.
    ///
    /// A release from before storage names refuses the file once a profile records
    /// one ([`profile::NEWER_KEY`]), and the profiles in it no longer say where its
    /// sign-ins are. So the write that adds the first one, [`save`](Self::save)'s or
    /// [`update`](Self::update)'s, copies the file first, `0600`. A copy that is
    /// there already is never written over, and one a CLI made itself under another
    /// name is not touched. To go back, put it in the config file's place with the
    /// older release installed. What was added since is not in it.
    ///
    /// It holds what the config held, so what is removed from the config goes from it
    /// too: [`forget_in_copy`](Self::forget_in_copy).
    pub fn storage_names_copy(&self) -> Result<PathBuf, CliError> {
        let path = self.path()?;
        let mut name = path
            .file_name()
            .ok_or_else(|| CliError::Other(format!("`{}` names no file", path.display())))?
            .to_os_string();
        name.push(".");
        name.push(BEFORE_STORAGE_NAMES);
        Ok(path.with_file_name(name))
    }

    /// Before the first write of a storage name, keep the file as it is.
    fn keep_before_storage_names(&self, target: &Path, body: &str) -> Result<(), CliError> {
        let marked = |text: &str| text.contains(profile::NEWER_KEY);
        if !marked(body) {
            return Ok(());
        }
        let before = match fs::read_to_string(target) {
            Ok(before) if !marked(&before) => before,
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => {
                return Err(CliError::Other(format!(
                    "reading {}: {e}",
                    target.display()
                )))
            }
        };
        let copy = self.storage_names_copy()?;
        match private_file::write(&copy, before.as_bytes(), Replace::Never) {
            Ok(()) => {
                COPIED.set(Some(copy));
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(CliError::Other(format!(
                "keeping the config as it is at {}: {e}; nothing was changed",
                copy.display()
            ))),
        }
    }

    /// Take `gone` out of the [copy](Self::storage_names_copy) as well. `true` when
    /// something was. For a profile that adopted the sign-in from before profiles the
    /// whole copy goes: its settings are the file's own there, not under a name.
    ///
    /// `profile::command::update_in` calls this for each profile a change removes, so
    /// `profiles remove` does too. A CLI calls it, inside its own
    /// [`update`](Self::update) so that the config's lock is held, where a command of its own takes
    /// something of a profile out of the config, as an `auth logout --forget` that
    /// clears the account kept there. One that deletes a vault entry alone does not.
    pub fn forget_in_copy(&self, gone: &profile::StoredProfile) -> Result<bool, CliError> {
        let copy = self.storage_names_copy()?;
        let text = match fs::read_to_string(&copy) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(still_there(&copy, gone, &e)),
        };
        let kept = match gone.legacy_credential() {
            Some(_) => None,
            // One that does not read may hold it.
            None => serde_json::from_str::<serde_json::Value>(&text).ok(),
        };
        let Some(mut config) = kept else {
            return fs::remove_file(&copy)
                .map(|()| true)
                .map_err(|e| still_there(&copy, gone, &e));
        };
        if !profile::forget_in(&mut config, gone.storage()) {
            return Ok(false);
        }
        let body = serde_json::to_string_pretty(&config)
            .map_err(|e| CliError::Other(format!("serializing config: {e}")))?;
        private_file::write(&copy, body.as_bytes(), Replace::Always)
            .map(|()| true)
            .map_err(|e| still_there(&copy, gone, &e))
    }

    /// Remove the config file entirely, and the copy kept of it. Returns `true` if a
    /// file was removed.
    /// Not for a CLI with profiles: where each one's sign-in is kept goes
    /// with the file, so every profile has to sign in again.
    pub fn clear(&self) -> Result<bool, CliError> {
        let remove = |path: PathBuf| match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(CliError::Other(format!("removing {}: {e}", path.display()))),
        };
        let copy = remove(self.storage_names_copy()?)?;
        Ok(remove(self.path()?)? || copy)
    }
}

/// What the copy of a config from before storage names is called, after the
/// file's own name ([`ConfigStore::storage_names_copy`]).
pub const BEFORE_STORAGE_NAMES: &str = "before-storage-names";

thread_local! {
    /// The copy a write on this thread just made, until `profiles` says so.
    static COPIED: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// The copy made since this was last asked, for the command to name once.
pub(crate) fn just_copied() -> Option<PathBuf> {
    COPIED.take()
}

pub(crate) fn copied_now() -> bool {
    COPIED.with_borrow(Option::is_some)
}

fn still_there(copy: &Path, gone: &profile::StoredProfile, e: &std::io::Error) -> CliError {
    CliError::Other(format!(
        "profile `{}` may still be in {}, the config from before storage names: {e}",
        gone.name(),
        copy.display()
    ))
    .with_remedy(format!("delete {}", copy.display()))
}

/// The config as it goes in the file. Only here does `Profiles` write the
/// key that older releases refuse ([`profile::NEWER_KEY`]).
fn encode<T: Serialize>(config: &T) -> Result<String, CliError> {
    profile::for_file(|| serde_json::to_string_pretty(config))
        .map_err(|e| CliError::Other(format!("serializing config: {e}")))
}

/// Why [`ConfigStore::update`] runs without the lock.
enum Unlocked {
    /// Another writer kept it past the wait: the update fails, retryable.
    Busy(CliError),
    /// The lock file cannot be made: the update may still read.
    Unavailable(String),
}

fn absolute(path: &Path) -> Result<PathBuf, CliError> {
    std::path::absolute(path)
        .map_err(|e| CliError::Other(format!("resolving {}: {e}", path.display())))
}

/// Most links [`canonical`] follows that lead nowhere yet, as Linux's
/// `MAXSYMLINKS`.
const MAX_LINKS: usize = 40;

/// The one path that names the file at `path`, whether or not it exists:
/// what exists is `fs::canonicalize`d and the missing rest appended. The
/// answer is the same before and after the missing part is created, which a
/// lock keyed to it depends on.
fn canonical(path: &Path) -> Result<PathBuf, CliError> {
    walk(PathBuf::new(), &absolute(path)?, &mut 0).ok_or_else(|| {
        CliError::Other(format!(
            "resolving {}: more than {MAX_LINKS} symbolic links",
            path.display()
        ))
    })
}

/// `path` taken from `real`, which is canonical, one component at a time.
/// `None` for a chain of more than [`MAX_LINKS`] links.
fn walk(mut real: PathBuf, path: &Path, links: &mut usize) -> Option<PathBuf> {
    for component in path.components() {
        match component {
            Component::CurDir => continue,
            // `real` holds no link, so its parent is what `..` means; a
            // missing directory is created as a plain one.
            Component::ParentDir => {
                real.pop();
                continue;
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {}
        }
        let next = real.join(component);
        real = if let Ok(exists) = fs::canonicalize(&next) {
            exists
        } else if let Ok(target) = fs::read_link(&next) {
            // A link to what does not exist yet.
            *links += 1;
            if *links > MAX_LINKS {
                return None;
            }
            walk(real, &target, links)?
        } else {
            next
        };
    }
    Some(real)
}

/// Whether no file can be at `path`: an error that leaves it open, such as a
/// directory this user may not search, is not an absence.
fn surely_absent(path: &Path) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    matches!(fs::symlink_metadata(path), Err(e) if matches!(e.kind(), NotFound | NotADirectory))
}

/// `HOME`, then `USERPROFILE`. An empty variable counts as unset.
fn home_dir() -> Option<PathBuf> {
    ["HOME", "USERPROFILE"]
        .iter()
        .find_map(|name| std::env::var_os(name).filter(|value| !value.is_empty()))
        .map(PathBuf::from)
}

/// FNV-1a, 64 bits: a lock file's name must be the same in every process
/// and every release, which `std`'s hashers do not promise.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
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
    use std::time::Instant;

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

    /// A store for `dir/config.json` whose lock lives in `dir`, as the app's
    /// own directory: no test touches the real `~/.config`.
    fn store_in(dir: &Path) -> ConfigStore {
        ConfigStore::new("test")
            .with_override(Some(dir.join("config.json")))
            .with_lock_dir(dir)
    }

    /// Take the lock the way another process would: its own open file.
    fn hold_lock(store: &ConfigStore) -> fs::File {
        let path = store.lock_path().unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = lock_file::open(&path).unwrap();
        file.lock().unwrap();
        file
    }

    fn insert(key: &str) -> impl FnOnce(&mut Counters) -> Result<(), CliError> + '_ {
        move |c: &mut Counters| {
            c.insert(key.into(), 1);
            Ok(())
        }
    }

    #[test]
    fn concurrent_updates_all_land() {
        let dir = fresh_dir("concurrent");
        const WRITERS: usize = 8;
        let barrier = std::sync::Barrier::new(WRITERS);
        std::thread::scope(|scope| {
            for i in 0..WRITERS {
                let (dir, barrier) = (&dir, &barrier);
                scope.spawn(move || {
                    let store = store_in(dir);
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
        let got: Counters = store_in(&dir).load().unwrap();
        assert_eq!(got.len(), WRITERS, "{got:?}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn update_returns_the_closure_result_and_an_error_writes_nothing() {
        let dir = fresh_dir("err");
        let store = store_in(&dir);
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
        // The lock was released with the error: the next update gets it.
        store
            .with_lock_wait(Duration::from_secs(2))
            .update(|_: &mut Counters| Ok(()))
            .unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_update_that_changes_nothing_writes_nothing() {
        let dir = fresh_dir("unchanged");
        store_in(&dir).update(|_: &mut Counters| Ok(())).unwrap();
        assert!(!dir.join("config.json").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_held_lock_times_out_retryably_naming_the_lock_file() {
        let dir = fresh_dir("timeout");
        let store = store_in(&dir).with_lock_wait(Duration::from_millis(100));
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
        // Exit 5, as RefreshLock's: contention is transient, retry.
        assert_eq!(err.exit_code(), 5);
        let lock = store.lock_path().unwrap();
        assert_eq!(lock, dir.join("config.json.lock"));
        let lock = lock.display().to_string();
        assert!(err.to_string().contains(&lock), "{err}");
        let remedy = err.remedy().unwrap();
        assert!(remedy.contains(&format!("`lsof {lock}`")), "{remedy}");
        assert_eq!(store.load::<Demo>().unwrap(), demo());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_default_wait_is_ten_seconds() {
        assert_eq!(LOCK_WAIT, Duration::from_secs(10));
        assert_eq!(ConfigStore::new("x").lock_wait, LOCK_WAIT);
    }

    /// With no `with_lock_dir`, the lock is in `~/.config/<app>/`.
    #[test]
    fn the_lock_lives_in_the_apps_own_config_directory() {
        let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) else {
            return;
        };
        let app = PathBuf::from(home).join(".config").join("demo-app");
        let store = ConfigStore::new("demo-app").with_override(Some(app.join("config.json")));
        assert_eq!(store.lock_path().unwrap(), app.join("config.json.lock"));
        // Another config file is keyed by its path, in the same directory.
        let other = ConfigStore::new("demo-app").with_override(Some("/elsewhere/config.json"));
        let lock = other.lock_path().unwrap();
        assert_eq!(lock.parent(), Some(app.as_path()));
        let name = lock.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("config.json.") && name.ends_with(".lock"),
            "{name}"
        );
        assert_ne!(name, "config.json.lock");
    }

    /// No lock file can be made: an update that changes nothing still
    /// succeeds (read-only), and one that changes something writes nothing.
    #[test]
    fn without_a_lock_a_no_op_succeeds_and_a_change_is_refused() {
        let dir = fresh_dir("nolock");
        fs::create_dir_all(&dir).unwrap();
        // A file where the lock's directory should be.
        fs::write(dir.join("not-a-dir"), "").unwrap();
        let store = ConfigStore::new("test")
            .with_override(Some(dir.join("config.json")))
            .with_lock_dir(dir.join("not-a-dir"));
        store.save(&demo()).unwrap();
        let read = store.update(|d: &mut Demo| Ok(d.username.clone())).unwrap();
        assert_eq!(read, demo().username);
        let err = store
            .update(|d: &mut Demo| {
                d.account = Some("acct".into());
                Ok(())
            })
            .unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("config lock"), "{err}");
        assert_eq!(store.load::<Demo>().unwrap(), demo());
        let _ = fs::remove_dir_all(dir);
    }

    fn store_at(path: impl Into<PathBuf>) -> ConfigStore {
        ConfigStore::new("app")
            .with_override(Some(path))
            .with_lock_wait(Duration::from_millis(30))
    }

    /// The lock `store` takes first with `home` as the home directory.
    fn lock_with(store: &ConfigStore, home: &Path) -> PathBuf {
        store.lock_paths(Some(home.to_path_buf())).unwrap().0
    }

    /// `..`, and a directory that does not exist until the first write:
    /// every spelling gets the same lock, before and after.
    #[test]
    fn the_lock_is_the_same_through_dot_dot_and_before_and_after_the_directory_exists() {
        let dir = fresh_dir("identity");
        let home = dir.join("home");
        fs::create_dir_all(dir.join("there")).unwrap();
        let spellings = [
            dir.join("cfg/deep/config.json"),
            dir.join("there/../cfg/deep/config.json"),
            dir.join("cfg/./missing/../deep/config.json"),
        ];
        let locks = || -> Vec<PathBuf> {
            spellings
                .iter()
                .map(|path| lock_with(&store_at(path), &home))
                .collect()
        };
        let before = locks();
        assert_eq!(before[0], before[1]);
        assert_eq!(before[0], before[2]);
        fs::create_dir_all(dir.join("cfg/deep")).unwrap();
        assert_eq!(locks(), before);
        store_at(&spellings[0]).save(&demo()).unwrap();
        assert_eq!(locks(), before);
        // The app's own directory too: plain-named before and after.
        let own = store_at(home.join(".config/app/config.json"));
        let lock = home.join(".config/app/config.json.lock");
        assert_eq!(lock_with(&own, &home), lock);
        fs::create_dir_all(home.join(".config/app")).unwrap();
        assert_eq!(lock_with(&own, &home), lock);
        let _ = fs::remove_dir_all(dir);
    }

    /// The directory is the link (a stowed `~/.config/<app>`), or one above
    /// it is: both paths to the file contend on one lock.
    #[cfg(unix)]
    #[test]
    fn a_symlinked_parent_directory_reaches_the_same_lock() {
        use std::os::unix::fs::symlink;
        let dir = fresh_dir("linkdir");
        let home = dir.join("home");
        fs::create_dir_all(dir.join("dotfiles/app")).unwrap();
        fs::create_dir_all(home.join(".config")).unwrap();
        symlink(dir.join("dotfiles/app"), home.join(".config/app")).unwrap();
        symlink(dir.join("dotfiles"), dir.join("alias")).unwrap();
        let usual = store_at(home.join(".config/app/config.json"));
        let direct = store_at(dir.join("dotfiles/app/config.json"));
        let above = store_at(dir.join("alias/app/config.json"));
        let lock = lock_with(&usual, &home);
        assert_eq!(lock_with(&direct, &home), lock);
        assert_eq!(lock_with(&above, &home), lock);

        let held = usual.lock(Some(home.clone())).ok().unwrap();
        for other in [&direct, &above] {
            let err = other
                .update_from(Some(home.clone()), insert("lost"))
                .unwrap_err();
            assert_eq!(err.exit_code(), 5);
        }
        drop(held);
        let _ = fs::remove_dir_all(dir);
    }

    /// Links whose targets do not exist yet, the file's and a directory's,
    /// are followed, and creating the targets changes nothing.
    #[cfg(unix)]
    #[test]
    fn a_dangling_link_keys_the_lock_to_where_it_leads() {
        use std::os::unix::fs::symlink;
        let dir = fresh_dir("dangle");
        let home = dir.join("home");
        fs::create_dir_all(&dir).unwrap();
        symlink(Path::new("dotfiles/app/config.json"), dir.join("file")).unwrap();
        symlink(Path::new("./dotfiles/app"), dir.join("folder")).unwrap();
        let paths = [
            dir.join("dotfiles/app/config.json"),
            dir.join("file"),
            dir.join("folder/config.json"),
        ];
        let locks = || paths.clone().map(|path| lock_with(&store_at(path), &home));
        let before = locks();
        assert_eq!(before[0], before[1]);
        assert_eq!(before[0], before[2]);
        fs::create_dir_all(dir.join("dotfiles/app")).unwrap();
        assert_eq!(locks(), before);
        fs::write(&paths[0], "{}").unwrap();
        assert_eq!(locks(), before);

        symlink(Path::new("loop"), dir.join("loop")).unwrap();
        let err = canonical(&dir.join("loop")).unwrap_err();
        assert!(err.to_string().contains("symbolic links"), "{err}");
        let _ = fs::remove_dir_all(dir);
    }

    /// No home directory: the write works, locked in the config's own
    /// directory. For the usual config that is the very lock a process with
    /// a home directory takes, so the two still exclude each other.
    #[test]
    fn with_no_home_a_write_works_and_the_usual_config_keeps_its_one_lock() {
        let dir = fresh_dir("nohome");
        let home = dir.join("home");
        let app = home.join(".config/app");
        let store = store_at(app.join("config.json"));
        store.update_from(None, insert("a")).unwrap();
        assert!(app.join("config.json.lock").exists());

        let held = store.lock(Some(home.clone())).ok().unwrap();
        let err = store.update_from(None, insert("lost")).unwrap_err();
        assert_eq!(err.exit_code(), 5);
        drop(held);
        let held = store.lock(None).ok().unwrap();
        let err = store.update_from(Some(home), insert("lost")).unwrap_err();
        assert_eq!(err.exit_code(), 5);
        drop(held);
        let got: Counters = store.load().unwrap();
        assert_eq!(got.keys().collect::<Vec<_>>(), ["a"]);
        let _ = fs::remove_dir_all(dir);
    }

    /// A home the app's directory cannot be created in (here a file): the
    /// lock falls back to the config's directory, and only when that fails
    /// too is the write refused, naming both.
    #[test]
    fn an_uncreatable_app_directory_falls_back_to_the_configs_own() {
        let dir = fresh_dir("badhome");
        fs::create_dir_all(&dir).unwrap();
        let home = dir.join("home");
        fs::write(&home, "").unwrap();
        let store = store_at(dir.join("elsewhere/config.json"));
        store.update_from(Some(home.clone()), insert("a")).unwrap();
        assert!(dir.join("elsewhere/config.json.lock").exists());

        // Neither place can hold it: the fallback's name is a directory.
        let stuck = store_at(dir.join("stuck/config.json"));
        fs::create_dir_all(dir.join("stuck/config.json.lock")).unwrap();
        stuck
            .update_from(Some(home.clone()), |_: &mut Counters| Ok(()))
            .unwrap();
        let err = stuck.update_from(Some(home), insert("a")).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        let text = err.to_string();
        assert!(text.contains(".config") && text.contains("stuck"), "{text}");
        assert!(!dir.join("stuck/config.json").exists());
        let _ = fs::remove_dir_all(dir);
    }

    /// A preferred lock that exists and will not open is someone's lock:
    /// the update refuses rather than take another one.
    #[test]
    fn an_existing_lock_that_will_not_open_is_not_worked_around() {
        let dir = fresh_dir("foreign");
        let home = dir.join("home");
        let store = store_at(dir.join("elsewhere/config.json"));
        // A directory there fails to open whoever runs the test, root too.
        fs::create_dir_all(lock_with(&store, &home)).unwrap();
        let err = store.update_from(Some(home), insert("a")).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(!dir.join("elsewhere").exists());
        let _ = fs::remove_dir_all(dir);
    }

    /// A directory that cannot be searched may hold the preferred lock: the
    /// update refuses there too.
    #[cfg(unix)]
    #[test]
    fn a_lock_directory_that_cannot_be_searched_is_not_worked_around() {
        use std::os::unix::fs::PermissionsExt;
        let dir = fresh_dir("unsearchable");
        let home = dir.join("home");
        let store = store_at(dir.join("elsewhere/config.json"));
        let lock = lock_with(&store, &home);
        let app = lock.parent().unwrap();
        fs::create_dir_all(app).unwrap();
        fs::write(&lock, "").unwrap();
        fs::set_permissions(app, fs::Permissions::from_mode(0o000)).unwrap();
        // Root searches any directory; the refusal is then not testable.
        let hidden = fs::symlink_metadata(&lock).is_err();
        let result = store.update_from(Some(home.clone()), insert("a"));
        fs::set_permissions(app, fs::Permissions::from_mode(0o700)).unwrap();
        if hidden {
            assert_eq!(result.unwrap_err().exit_code(), 1);
            assert!(!dir.join("elsewhere").exists());
        }
        let _ = fs::remove_dir_all(dir);
    }

    /// A holder that goes away without unlocking (its file closed, as when
    /// its process dies) blocks nobody.
    #[test]
    fn a_dropped_holder_does_not_block() {
        let dir = fresh_dir("dropped");
        let store = store_in(&dir).with_lock_wait(Duration::ZERO);
        let held = hold_lock(&store);
        assert!(store.update(|_: &mut Counters| Ok(())).is_err());
        drop(held);
        // Not `Duration::ZERO`: another test spawning a process at this
        // moment holds a copy of every descriptor until it execs, the lock
        // with them, for a moment.
        store_in(&dir)
            .with_lock_wait(Duration::from_secs(2))
            .update(insert("after"))
            .unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    const HOLDER_DIR: &str = "PK_CLI_CONFIG_TEST_HOLDER";

    /// Does nothing unless run by `a_killed_holder_process_does_not_block`.
    /// Its stderr is the parent's, so a failure here shows in that test's
    /// output.
    #[test]
    fn holder_process() {
        if let Some(dir) = std::env::var_os(HOLDER_DIR) {
            let dir = PathBuf::from(dir);
            store_in(&dir)
                .update(|_: &mut Counters| {
                    if let Err(e) = fs::write(dir.join("held"), "") {
                        eprintln!("holder_process: writing the marker: {e}");
                        std::process::exit(1);
                    }
                    std::thread::sleep(Duration::from_secs(120));
                    Ok(())
                })
                .unwrap();
        }
    }

    /// Kills and reaps the child on every way out of the test, a failed
    /// assertion included, so it never sleeps on holding the lock.
    struct KillOnDrop(std::process::Child);

    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn a_killed_holder_process_does_not_block() {
        let dir = fresh_dir("killed");
        fs::create_dir_all(&dir).unwrap();
        let mut holder = KillOnDrop(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tests::holder_process", "--test-threads=1"])
                .env(HOLDER_DIR, &dir)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        while !dir.join("held").exists() {
            if let Some(status) = holder.0.try_wait().unwrap() {
                panic!("the holder exited ({status}) before taking the lock");
            }
            assert!(Instant::now() < deadline, "the holder never took the lock");
            std::thread::sleep(Duration::from_millis(5));
        }
        let contend = |wait| {
            store_in(&dir)
                .with_lock_wait(wait)
                .update(insert("contender"))
        };
        assert!(contend(Duration::from_millis(50)).is_err());
        holder.0.kill().unwrap();
        holder.0.wait().unwrap();
        contend(Duration::from_secs(10)).unwrap();
        drop(holder);
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn the_lock_file_is_owner_only_and_kept() {
        use std::os::unix::fs::PermissionsExt;
        let dir = fresh_dir("lockmode");
        fs::create_dir_all(&dir).unwrap();
        let store = store_in(&dir);
        let lock = store.lock_path().unwrap();
        fs::write(&lock, "").unwrap();
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o644)).unwrap();
        store.update(insert("a")).unwrap();
        assert_eq!(mode(&lock), 0o600);
        let fresh = fresh_dir("lockmode-new");
        let store = store_in(&fresh.join("app"));
        store.update(insert("a")).unwrap();
        assert_eq!(mode(&fresh.join("app/config.json.lock")), 0o600);
        assert_eq!(mode(&fresh.join("app")), 0o700);
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(fresh);
    }

    /// A config linked into a dotfiles checkout is locked in the app's own
    /// directory, keyed to the real file: nothing lands in the checkout, the
    /// link and the real path share one lock, and the update writes through
    /// the link.
    #[cfg(unix)]
    #[test]
    fn a_symlinked_config_is_locked_in_the_app_directory_keyed_to_its_target() {
        let dir = fresh_dir("linklock");
        let (dotfiles, app) = (dir.join("dotfiles"), dir.join("app"));
        fs::create_dir_all(&dotfiles).unwrap();
        fs::create_dir_all(&app).unwrap();
        let target = dotfiles.join("config.json");
        let link = app.join("config.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let store = |path: &Path| {
            ConfigStore::new("test")
                .with_override(Some(path.to_path_buf()))
                .with_lock_dir(&app)
        };
        let (via_link, direct) = (store(&link), store(&target));
        let lock = via_link.lock_path().unwrap();
        assert_eq!(lock.parent(), Some(app.as_path()));
        assert_ne!(lock, app.join("config.json.lock"));
        assert_eq!(lock, direct.lock_path().unwrap());

        let held = hold_lock(&direct);
        let impatient = store(&link).with_lock_wait(Duration::from_millis(50));
        assert!(impatient.update(|_: &mut Counters| Ok(())).is_err());
        drop(held);

        via_link.update(insert("a")).unwrap();
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        let in_checkout: Vec<_> = fs::read_dir(&dotfiles)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(in_checkout, ["config.json"]);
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

    use crate::profile::command::{update_in, Change};
    use crate::profile::{ProfileName, Profiles, NEWER_KEY};

    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    struct WithProfiles {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
        #[serde(default)]
        profiles: Profiles,
    }

    fn name(name: &str) -> ProfileName {
        ProfileName::parse(name).unwrap()
    }

    fn change(store: &ConfigStore, change: Change<'_>) {
        update_in(store, |c: &mut WithProfiles| &mut c.profiles, change).unwrap();
    }

    /// A config of a release before storage names, with two profiles of its own.
    const BEFORE: &str = r#"{ "account": "owner1", "unknown": 1,
        "profiles": { "work": {"org": "a"}, "home": {"org": "b"} } }"#;

    fn before(tag: &str) -> (PathBuf, ConfigStore) {
        let dir = fresh_dir(tag);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.json"), BEFORE).unwrap();
        (dir.clone(), store_in(&dir))
    }

    #[test]
    fn the_first_storage_name_leaves_a_copy_of_the_config_and_no_later_one_does() {
        let (dir, store) = before("copy");
        let copy = dir.join("config.json.before-storage-names");
        assert_eq!(store.storage_names_copy().unwrap(), copy);
        // A setting alone records no storage name.
        store
            .update(|c: &mut WithProfiles| {
                c.account = Some("owner2".into());
                Ok(())
            })
            .unwrap();
        assert!(!copy.exists() && just_copied().is_none());
        let was = fs::read_to_string(dir.join("config.json")).unwrap();
        change(&store, &mut |p| {
            p.add(name("new"));
            Ok(())
        });
        assert!(fs::read_to_string(dir.join("config.json"))
            .unwrap()
            .contains(NEWER_KEY));
        assert_eq!(fs::read_to_string(&copy).unwrap(), was);
        #[cfg(unix)]
        assert_eq!(mode(&copy), 0o600);
        // Named once.
        assert_eq!(just_copied(), Some(copy.clone()));
        change(&store, &mut |p| {
            p.add(name("another"));
            Ok(())
        });
        assert!(just_copied().is_none());
        assert_eq!(fs::read_to_string(&copy).unwrap(), was);
        let _ = fs::remove_dir_all(dir);
    }

    /// One that is there, whoever made it, is never written over, and a config made
    /// with its first profile has nothing to keep.
    #[test]
    fn an_existing_copy_stays_and_a_new_config_makes_none() {
        let (dir, store) = before("kept-copy");
        let copy = store.storage_names_copy().unwrap();
        fs::write(&copy, "an earlier one").unwrap();
        change(&store, &mut |p| {
            p.add(name("new"));
            Ok(())
        });
        assert_eq!(fs::read_to_string(&copy).unwrap(), "an earlier one");
        assert!(just_copied().is_none());
        let fresh = fresh_dir("no-copy");
        let store = store_in(&fresh);
        change(&store, &mut |p| {
            p.add(name("first"));
            Ok(())
        });
        assert!(!store.storage_names_copy().unwrap().exists());
        for dir in [dir, fresh] {
            let _ = fs::remove_dir_all(dir);
        }
    }

    /// What is removed goes from the copy too, under the name it had there.
    #[test]
    fn a_removed_profile_goes_from_the_copy() {
        let (dir, store) = before("copy-remove");
        change(&store, &mut |p| p.rename(&name("work"), &name("office")));
        let copy = || -> serde_json::Value {
            serde_json::from_str(&fs::read_to_string(store.storage_names_copy().unwrap()).unwrap())
                .unwrap()
        };
        assert_eq!(copy()["profiles"]["work"]["org"], "a");
        // Another `work`, made since, is not the copy's.
        change(&store, &mut |p| {
            p.add(name("work"));
            Ok(())
        });
        let remove = |n: &'static str| {
            change(&store, &mut |p| {
                p.remove(&name(n));
                Ok(())
            })
        };
        remove("work");
        assert_eq!(copy()["profiles"]["work"]["org"], "a");
        remove("office");
        assert_eq!(
            copy()["profiles"],
            serde_json::json!({"home": {"org": "b"}})
        );
        assert_eq!(
            (&copy()["account"], &copy()["unknown"]),
            (&"owner1".into(), &1.into())
        );

        // The adopted one's settings are the copy's own: it goes whole.
        change(&store, &mut |p| {
            p.adopt_legacy(name("first"), "session").map(drop)
        });
        remove("first");
        assert!(!store.storage_names_copy().unwrap().exists());
        let _ = fs::remove_dir_all(dir);
    }

    /// The copy goes with the config, also when it is all there is.
    #[test]
    fn clear_removes_the_copy_too() {
        let (dir, store) = before("copy-clear");
        change(&store, &mut |p| {
            p.add(name("new"));
            Ok(())
        });
        let copy = store.storage_names_copy().unwrap();
        assert!(copy.exists());
        assert!(store.clear().unwrap());
        assert!(!copy.exists() && !dir.join("config.json").exists());
        fs::write(&copy, BEFORE).unwrap();
        assert!(store.clear().unwrap(), "the copy alone");
        assert!(!copy.exists());
        assert!(!store.clear().unwrap());
        let _ = fs::remove_dir_all(dir);
    }

    /// Nothing changes when the copy cannot be kept, and a removal that cannot take
    /// the profile out of it leaves the profile listed, for the same command again.
    #[cfg(unix)]
    #[test]
    fn a_copy_that_cannot_be_written_stops_the_change() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, store) = before("copy-refused");
        // The copy is beside the link, and the config beside what it leads to.
        let links = fresh_dir("copy-refused-link");
        fs::create_dir_all(&links).unwrap();
        let link = links.join("config.json");
        std::os::unix::fs::symlink(dir.join("config.json"), &link).unwrap();
        let store = ConfigStore {
            override_path: Some(link),
            ..store
        };
        let mode = |m| fs::set_permissions(&links, fs::Permissions::from_mode(m)).unwrap();
        let try_change =
            |change: Change<'_>| update_in(&store, |c: &mut WithProfiles| &mut c.profiles, change);
        let add = |p: &mut Profiles| {
            p.add(name("new"));
            Ok(())
        };
        mode(0o500);
        let refused = try_change(&mut { add });
        mode(0o700);
        // Root writes into a 0500 directory; the refusal is then not testable.
        if refused.is_err() {
            assert_eq!(fs::read_to_string(dir.join("config.json")).unwrap(), BEFORE);
        }
        let _ = try_change(&mut { add });
        assert!(store.storage_names_copy().unwrap().exists());
        let remove = |p: &mut Profiles| {
            p.remove(&name("work"));
            Ok(())
        };
        mode(0o500);
        let refused = try_change(&mut { remove });
        mode(0o700);
        let listed = || {
            store
                .load::<WithProfiles>()
                .unwrap()
                .profiles
                .contains(&name("work"))
        };
        if refused.is_err() {
            assert!(listed(), "to be removed again");
            try_change(&mut { remove }).unwrap();
        }
        assert!(!listed());
        let copy = fs::read_to_string(store.storage_names_copy().unwrap()).unwrap();
        assert!(!copy.contains("\"work\""), "{copy}");
        for dir in [dir, links] {
            let _ = fs::remove_dir_all(dir);
        }
    }
}
