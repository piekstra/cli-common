//! One keychain item per CLI, however many secrets it keeps.
//!
//! macOS asks once per keychain item for each newly built or upgraded binary
//! (the partition list holds the binary's `cdhash:` when it has no team ID;
//! see AGENTS.md's signing notes). A CLI that keeps one item per sign-in
//! therefore asks once per sign-in after every upgrade, and an unattended run
//! after an upgrade waits on a dialog nobody answers. A [`Vault`] keeps one
//! item, [`KEY_ACCOUNT`], holding a random 256-bit key, and every secret in
//! its own file encrypted with that key (XChaCha20-Poly1305), so a new binary
//! asks once, whatever the number of secrets. A release-signed build asks not
//! at all: [`Vault::for_binary`] reads the key through `pk-keyread`, which
//! holds the grant for every vault ([`crate::keyread`]).
//!
//! - **Where.** `~/.config/<bin>/vault/` ([`Vault::for_binary`]), anchored
//!   to the home directory alone, as [`RefreshLock`](crate::refresh_lock)
//!   is, so a launchd agent and a terminal open the same vault. The directory
//!   is owner-only (0700) and each entry file 0600.
//! - **What a file holds.** `PKV1`, a 24-byte random nonce, and the
//!   ciphertext of `{"name", "value"}`. The file is named by the SHA-256 of
//!   the entry's name, so no name is on disk in the clear. The hash is not
//!   keyed (a read of a missing entry would otherwise need the key), so
//!   someone who can list the owner-only directory can test a guessed name,
//!   never read one. The file name is
//!   the authenticated data, and the decrypted name must be the one asked
//!   for, so a file copied over another's reads as an error, never as the
//!   other entry.
//! - **Writes** go to a temporary file, synced, then renamed over the entry,
//!   so a crash leaves the old entry or the new one. Serialise writes to one
//!   entry the way its CLI already does (a session under the refresh lock):
//!   the vault keeps entries apart, so a write to one never touches another.
//! - **The key** is read from the keychain once per `Vault` value and kept,
//!   and only when an entry exists or is written: a read with nothing
//!   stored costs no keychain read, so a logged-out run raises no dialog and
//!   a test pointed at an empty directory reads nothing. It is created by the
//!   first write, under a lock in the directory so two processes cannot
//!   create two keys, and never while entries exist: those would be lost to a new key, so a missing key
//!   with entries present is an error naming the remedy. A random key id
//!   beside the entries changes whenever a key is made or the vault cleared:
//!   a write holds the key lock and checks it, so a long-running process
//!   whose cached key another process cleared makes a new key rather than
//!   seal an entry nothing can read, and a read that fails to decrypt
//!   reloads the key once when the id moved.
//!
//! - **One vault per process.** A process that opens its secrets more than
//!   once (a server, a run that builds several clients) shares one
//!   `Arc<Vault>`, so it reads the key once. [`Vault::load_key`] makes that
//!   first read with a bound: on a thread of its own, holding none of the
//!   vault's locks. A keychain dialog nobody answers is then
//!   [`KeyLoad::Waiting`], and the vault's reads and writes that need the
//!   key fail at once (exit 3) until it is answered, rather than block.
//!   [`Vault::bound_key_reads`] holds every later keychain read of the key
//!   to a bound the same way, so a key another process replaced while a
//!   server ran is a timed-out read, not a hang.
//!   [`Vault::load_key_quietly`] raises no dialog at all and says when one
//!   is needed, for a run nobody is watching. [`Vault::check_key`] is `auth
//!   key`, the command that raises it for someone at the screen.
//!
//! - **Moving in and resetting.** [`Vault::migrate_from`] moves a CLI's
//!   old keychain items in, deleting each only once its copy reads back.
//!   [`Vault::clear`] removes every entry and the key, the reset after a
//!   lost key; one damaged entry needs only [`Vault::delete`], and
//!   [`Vault::list`] names it while listing the others.
//!
//! - **A keychain this process cannot reach is not a lost key.** A macOS
//!   process that outlived its login session finds no keychain item at all,
//!   the key included ([`pk_cli_secrets::reach`]). The vault asks its store
//!   ([`KeyStore::reach`]) before it calls a key missing, and before
//!   [`Vault::delete`] or [`Vault::clear`] remove anything: while the
//!   keychain is unreachable each fails with exit 5, reason
//!   `keychain_unreachable`, removes nothing and advises no reset. A lost
//!   or damaged key is exit 1, reason [`KEY_UNUSABLE`], with
//!   [`REMEDY_CLEAR`].
//!
//! Tests give [`Vault::new`] a [`MemoryKeys`] and a directory of their own;
//! a CLI's tests give it their `<PREFIX>_KEYCHAIN_SERVICE` override and a
//! temporary directory, so nothing reads the real keychain or vault.

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use pk_cli_config::profile::{is_library_entry, StoredProfile};
use pk_cli_core::private_file::{self, Replace};
use pk_cli_core::{CliError, Reason, StorageName};
use pk_cli_secrets::wait::{self, GivenUp, NotNow, OneRead};
use pk_cli_secrets::{AskedRead, CredentialStore, QuietRead, Reach, Secret};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::key::{self, KeyArgs, KeyCheck};

/// The keychain account holding the vault's key.
pub const KEY_ACCOUNT: &str = "vault-key";

const MAGIC: &[u8; 4] = b"PKV1";
const NONCE_LEN: usize = 24;
const EXTENSION: &str = "pkv";
const KEY_FORMAT: u32 = 1;
const LOCK_FILE: &str = ".key.lock";
/// A random id that changes whenever the key is made or the vault cleared,
/// so a process holding a cached key sees it was replaced.
const ID_FILE: &str = ".key.id";

/// The remedy of an entry that does not decrypt, for a CLI to replace with
/// its own command: remove that one entry ([`Vault::delete`]) and sign in
/// again. The CLI's other entries are unaffected.
pub const REMEDY_DELETE_ENTRY: &str =
    "remove this sign-in and sign in again; the others are unaffected";

/// The remedy of a key that is missing or is not a key, for a CLI to
/// replace with its own command: [`Vault::clear`] and sign in again, since
/// nothing can read the entries without their key.
pub const REMEDY_CLEAR: &str =
    "remove every sign-in this CLI keeps and sign in again: none can be read without the vault's key";

/// The reason of a key that is missing from a keychain this process reaches,
/// or is not a key, while the vault has entries: none can be read until the
/// vault is cleared ([`REMEDY_CLEAR`]). A CLI matches on it to name its own
/// commands. A keychain the process cannot reach is never this: it is exit
/// 5, [`Reason::KeychainUnreachable`].
pub const KEY_UNUSABLE: Reason = Reason::Provider("vault_key_unusable");

/// How long a first write, or [`Vault::clear`], waits by default for
/// another process holding the key lock.
pub const KEY_WAIT: Duration = Duration::from_secs(30);

/// Where the vault's key item lives: the keychain, or memory in a test.
/// Also the store [`Vault::migrate_from`] moves items out of.
///
/// A CLI's own store around a [`CredentialStore`] forwards the provided
/// methods too: their defaults cannot tell whether the keychain asks, so
/// `auth key` and [`Vault::load_key_quietly`] would not either.
pub trait KeyStore: Send + Sync {
    fn get(&self, account: &str) -> Result<Option<Secret>, CliError>;
    fn set(&self, account: &str, value: &Secret) -> Result<(), CliError>;
    /// `true` when there was an item to delete.
    fn delete(&self, account: &str) -> Result<bool, CliError>;

    /// [`get`](Self::get), never asking the person anything
    /// ([`CredentialStore::get_quiet`]).
    fn get_quiet(&self, _account: &str) -> Result<QuietRead, CliError> {
        Ok(QuietRead::Unsupported)
    }

    /// [`get`](Self::get), saying when it was refused
    /// ([`CredentialStore::get_asking`]).
    fn get_asking(&self, account: &str) -> Result<AskedRead, CliError> {
        Ok(match self.get(account)? {
            Some(item) => AskedRead::Found(item),
            None => AskedRead::Absent,
        })
    }

    /// The keychain service the items are under, to name in a report.
    fn keychain_service(&self) -> Option<&str> {
        None
    }

    /// How long a read of this store waits for its answer, `None` without a limit:
    /// what `auth key` waits where no `--wait` is given ([`CredentialStore::read_wait`]).
    /// An error is a setting of it that does not read.
    ///
    /// A store that names a [`keychain_service`](Self::keychain_service) and does not
    /// forward this has that CLI's wait
    /// ([`wait::key_wait_of`](pk_cli_secrets::wait::key_wait_of)), so a wrapper that
    /// forgets it does not wait for ever where nobody is. Any other store has none.
    fn read_wait(&self) -> Result<Option<Duration>, CliError> {
        match self.keychain_service() {
            Some(service) => wait::key_wait_of(service),
            None => Ok(None),
        }
    }

    /// What `pk-keyread` said to the last read of the vault key through it,
    /// for `auth key` to report; `None` when no read went to it.
    fn helper(&self) -> Option<crate::keyread::HelperReport> {
        None
    }

    /// Whether this process can reach the store at all
    /// ([`CredentialStore::reach`]). The vault asks before it calls its key
    /// missing and before it removes anything. It must read no item. By
    /// default [`Reach::Unknown`]: the vault then asks the OS keychain
    /// itself when [`keychain_service`](Self::keychain_service) names one,
    /// so a wrapper around a [`CredentialStore`] that does not forward this
    /// still refuses, and treats any other store as reachable.
    fn reach(&self) -> Reach {
        Reach::Unknown
    }
}

impl KeyStore for CredentialStore {
    fn get(&self, account: &str) -> Result<Option<Secret>, CliError> {
        CredentialStore::get(self, account)
    }

    fn set(&self, account: &str, value: &Secret) -> Result<(), CliError> {
        CredentialStore::set(self, account, value)
    }

    fn delete(&self, account: &str) -> Result<bool, CliError> {
        CredentialStore::delete(self, account)
    }

    fn get_quiet(&self, account: &str) -> Result<QuietRead, CliError> {
        CredentialStore::get_quiet(self, account)
    }

    fn get_asking(&self, account: &str) -> Result<AskedRead, CliError> {
        CredentialStore::get_asking(self, account)
    }

    fn keychain_service(&self) -> Option<&str> {
        Some(self.service())
    }

    fn read_wait(&self) -> Result<Option<Duration>, CliError> {
        CredentialStore::read_wait(self)
    }

    fn reach(&self) -> Reach {
        CredentialStore::reach(self)
    }
}

/// A key store in memory, for tests. It counts reads and writes, so a test
/// can show which operations reach the keychain.
#[derive(Default)]
pub struct MemoryKeys {
    items: Mutex<HashMap<String, String>>,
    reads: Mutex<usize>,
    writes: Mutex<usize>,
    /// Why the store is out of reach, while [`MemoryKeys::cut_off`] holds.
    cut_off: Mutex<Option<String>>,
    /// How reads are refused, and whether only the next one is.
    refusing: Mutex<Option<(Refusal, bool)>>,
}

/// How [`MemoryKeys::refuse`] does not give what it holds. With
/// [`MemoryKeys::cut_off`] these are the ways a key is not given though nothing
/// is lost; a CLI's tests run its sign-in, logout and removal against each and
/// find nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The dialog was denied: exit 1.
    Denied,
    /// macOS refused the read, as `auth key` reports it: exit 3.
    Refused,
    /// Nobody answered the dialog: exit 3.
    Unanswered,
}

impl Refusal {
    pub const ALL: [Refusal; 3] = [Self::Denied, Self::Refused, Self::Unanswered];

    fn error(self) -> CliError {
        match self {
            Self::Denied => key::not_read(CliError::Keychain(
                "reading credential: the dialog was denied".into(),
            )),
            Self::Refused => key::refused(REFUSED_STATUS),
            Self::Unanswered => wait::unanswered(None, None),
        }
    }
}

/// `errSecUserCanceled`, for [`Refusal::Refused`].
const REFUSED_STATUS: i32 = -128;

impl MemoryKeys {
    pub fn new() -> Self {
        Self::default()
    }

    /// How many times the key item was read.
    pub fn reads(&self) -> usize {
        *self.reads.lock().unwrap()
    }

    /// How many times the key item was written.
    pub fn writes(&self) -> usize {
        *self.writes.lock().unwrap()
    }

    /// Drop the key item, as a keychain reset would.
    pub fn forget(&self) {
        self.items.lock().unwrap().clear();
    }

    /// Put the store out of reach, keeping its items, as a macOS process
    /// that outlived its login session finds the keychain: until
    /// [`reconnect`](Self::reconnect), every read, write and delete fails as
    /// `CredentialStore`'s do then (exit 5, `keychain_unreachable`), and
    /// [`KeyStore::reach`] says why.
    pub fn cut_off(&self) {
        *self.cut_off.lock().unwrap() =
            Some("the keychain search list does not read: status -50".into());
    }

    /// Bring a store [`cut_off`](Self::cut_off) back, its items as they were,
    /// and end [`refuse`](Self::refuse).
    pub fn reconnect(&self) {
        *self.cut_off.lock().unwrap() = None;
        *self.refusing.lock().unwrap() = None;
    }

    /// Refuse every read as `how`, keeping the items, until
    /// [`reconnect`](Self::reconnect). [`KeyStore::get_quiet`] then answers
    /// that a person is needed, as macOS does before its dialog. An item that is
    /// not there is still answered as absent: macOS raises no dialog for one.
    pub fn refuse(&self, how: Refusal) {
        *self.refusing.lock().unwrap() = Some((how, false));
    }

    /// Refuse the next read as `how` and give the one after it, as with a
    /// dialog that is denied and then allowed.
    pub fn refuse_next(&self, how: Refusal) {
        *self.refusing.lock().unwrap() = Some((how, true));
    }

    fn refusal(&self) -> Option<Refusal> {
        let mut refusing = self.refusing.lock().unwrap();
        let (how, once) = (*refusing)?;
        if once {
            *refusing = None;
        }
        Some(how)
    }

    fn reached(&self) -> Result<(), CliError> {
        match self.reach().failure() {
            Some(unreachable) => Err(unreachable),
            None => Ok(()),
        }
    }
}

impl KeyStore for MemoryKeys {
    fn get(&self, account: &str) -> Result<Option<Secret>, CliError> {
        *self.reads.lock().unwrap() += 1;
        self.reached()?;
        let item = self.items.lock().unwrap().get(account).map(Secret::new);
        match item.is_some().then(|| self.refusal()).flatten() {
            Some(how) => Err(how.error()),
            None => Ok(item),
        }
    }

    fn set(&self, account: &str, value: &Secret) -> Result<(), CliError> {
        *self.writes.lock().unwrap() += 1;
        self.reached()?;
        self.items
            .lock()
            .unwrap()
            .insert(account.to_string(), value.expose().to_string());
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<bool, CliError> {
        self.reached()?;
        Ok(self.items.lock().unwrap().remove(account).is_some())
    }

    fn get_quiet(&self, account: &str) -> Result<QuietRead, CliError> {
        let there = self.items.lock().unwrap().contains_key(account);
        if there && self.refusing.lock().unwrap().is_some() {
            return Ok(QuietRead::NeedsPerson);
        }
        Ok(match self.get(account)? {
            Some(item) => QuietRead::Found(item),
            None => QuietRead::Absent,
        })
    }

    fn get_asking(&self, account: &str) -> Result<AskedRead, CliError> {
        match self.get(account) {
            Ok(Some(item)) => Ok(AskedRead::Found(item)),
            Ok(None) => Ok(AskedRead::Absent),
            Err(e) if e == Refusal::Refused.error() => Ok(AskedRead::Refused {
                status: REFUSED_STATUS,
            }),
            Err(e) => Err(e),
        }
    }

    fn reach(&self) -> Reach {
        match self.cut_off.lock().unwrap().clone() {
            Some(why) => Reach::Unreachable(why),
            None => Reach::Reachable,
        }
    }
}

impl<K: KeyStore + ?Sized> KeyStore for std::sync::Arc<K> {
    fn get(&self, account: &str) -> Result<Option<Secret>, CliError> {
        (**self).get(account)
    }

    fn set(&self, account: &str, value: &Secret) -> Result<(), CliError> {
        (**self).set(account, value)
    }

    fn delete(&self, account: &str) -> Result<bool, CliError> {
        (**self).delete(account)
    }

    fn get_quiet(&self, account: &str) -> Result<QuietRead, CliError> {
        (**self).get_quiet(account)
    }

    fn get_asking(&self, account: &str) -> Result<AskedRead, CliError> {
        (**self).get_asking(account)
    }

    fn keychain_service(&self) -> Option<&str> {
        (**self).keychain_service()
    }

    fn read_wait(&self) -> Result<Option<Duration>, CliError> {
        (**self).read_wait()
    }

    fn helper(&self) -> Option<crate::keyread::HelperReport> {
        (**self).helper()
    }

    fn reach(&self) -> Reach {
        (**self).reach()
    }
}

/// What [`Vault::list`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    /// The names of the entries that read, sorted.
    pub names: Vec<String>,
    /// The files that do not decrypt with the key, sorted. Each holds one
    /// entry, which only signing in again replaces.
    pub unreadable: Vec<PathBuf>,
}

/// What [`Vault::remove_profile`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProfileRemoval {
    /// Entries removed.
    pub removed: usize,
    /// Files in the vault that do not decrypt, left as they are. A CLI says
    /// so, naming the vault's directory ([`Vault::dir`]) for its owner to
    /// remove them from. `auth logout --forget` does not remove one it cannot
    /// tell is its profile's, and such a file keeps the vault's key
    /// ([`Vault::clear_if_empty`]); only [`Vault::clear`] removes every file.
    pub unreadable: usize,
}

/// What [`Vault::migrate_from`] did, pair by pair.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Migration {
    /// Copied into the vault and deleted from the old store.
    pub moved: usize,
    /// Already in the vault: that entry kept and the old item deleted.
    pub kept: usize,
    /// In neither: nothing to do.
    pub absent: usize,
}

#[derive(Serialize, Deserialize)]
struct KeyItem {
    format: u32,
    /// 32 bytes, hex.
    key: String,
}

/// What an entry seals, as read back.
#[derive(Deserialize)]
struct Plain {
    name: String,
    value: String,
}

/// What an entry seals, as written: borrowed, so no copy of the value is
/// left behind unzeroed.
#[derive(Serialize)]
struct PlainRef<'a> {
    name: &'a str,
    value: &'a str,
}

type Key = Zeroizing<[u8; 32]>;

/// The key as this process read it, with the vault's key id at the time.
struct Cached {
    key: Key,
    id: Option<String>,
}

/// A bounded key read's answer: the key, none, or an error.
type KeyRead = Result<Option<Key>, CliError>;

/// What [`Vault::load_key`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyLoad {
    /// The key is in this vault's cache: its reads and writes ask the
    /// keychain nothing more.
    Loaded,
    /// No entries: nothing needs the key, and none was read.
    Empty,
    /// Entries, but the keychain holds no key; a read reports the lost key.
    /// A keychain this process cannot reach is never this:
    /// [`Vault::load_key`] fails with exit 5 instead.
    Missing,
    /// The keychain did not answer within the wait (on macOS, a dialog
    /// nobody has answered). The read goes on in the background. Until it
    /// answers, this vault's reads and writes that need the key fail at once
    /// (exit 3) instead of asking again or blocking, and a later
    /// [`Vault::load_key`] waits on the same read.
    Waiting,
}

impl KeyLoad {
    /// What a CLI that stops on this answer fails with, so that every CLI
    /// says the same and exits the same. `None` where the vault can be used,
    /// [`Empty`](Self::Empty) among them: what an empty vault means is the
    /// command's own answer.
    pub fn failure(self) -> Option<CliError> {
        match self {
            Self::Loaded | Self::Empty => None,
            Self::Missing => Some(lost("the vault")),
            Self::Waiting => Some(wait::unanswered(None, None)),
        }
    }
}

/// What [`Vault::load_key_quietly`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum QuietLoad {
    /// The key is in this vault's cache: its reads and writes ask the
    /// keychain nothing more.
    Loaded,
    /// No entries and no key: nothing needs it, and the first write makes
    /// one without asking.
    Empty,
    /// No entries and no key, in a keychain that is locked: nothing needs
    /// the key, and the write that makes one would ask to unlock it.
    EmptyLocked,
    /// Entries, but the keychain holds no key; a read reports the lost key.
    /// A keychain this process cannot reach is never this:
    /// [`Vault::load_key_quietly`] fails with exit 5 instead.
    Missing,
    /// Reading the key needs a person, and no dialog was raised: `auth key`
    /// run at the screen raises it. A key left by an earlier sign-in counts
    /// with no entries too, since a write would read it.
    NeedsPerson,
    /// This keychain cannot be read without possibly asking; nothing was
    /// read. [`Vault::load_key`] bounds a read that may.
    Unsupported,
}

impl QuietLoad {
    /// What a CLI that stops on this answer fails with, so that every CLI
    /// says the same and exits the same: exit 3 for
    /// [`NeedsPerson`](Self::NeedsPerson) (reason `key_not_read`)
    /// and [`EmptyLocked`](Self::EmptyLocked) (reason `no_credential`), 1
    /// for [`Missing`](Self::Missing) and
    /// [`Unsupported`](Self::Unsupported). `None` where the vault can be
    /// used, [`Empty`](Self::Empty) among them: what an empty vault means is
    /// the command's own answer.
    ///
    /// ```no_run
    /// # fn run(vault: &pk_cli_auth::vault::Vault) -> Result<(), pk_cli_core::CliError> {
    /// if let Some(failure) = vault.load_key_quietly()?.failure() {
    ///     return Err(failure);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// A later answer gets its words here, so a CLI that calls this needs no
    /// arm for it.
    pub fn failure(self) -> Option<CliError> {
        self.failure_in("auth key")
    }

    /// [`failure`](Self::failure), its remedy naming the CLI's own command
    /// for `auth key` as the person types it. A CLI whose `auth key` takes a
    /// profile gives `gdrv auth key --profile <NAME>`, with the name where it
    /// knows it, since `auth key` alone would be refused.
    pub fn failure_in(self, auth_key: &str) -> Option<CliError> {
        match self {
            Self::Loaded | Self::Empty => None,
            Self::EmptyLocked => Some(
                CliError::Auth(
                    "nothing is stored, and storing a sign-in needs someone to unlock the login \
                     keychain"
                        .into(),
                )
                .because(Reason::NoCredential)
                .with_remedy("unlock the login keychain, then sign in"),
            ),
            Self::Missing => Some(lost("the vault")),
            Self::NeedsPerson => Some(key::unread(
                "the vault's key cannot be used until someone answers the keychain at the screen"
                    .into(),
                &format!("run `{auth_key}` at the screen and choose Always Allow"),
            )),
            Self::Unsupported => Some(
                CliError::Keychain(
                    "this keychain cannot be read without possibly asking someone; nothing was \
                     read"
                        .into(),
                )
                .with_remedy(
                    "run this where someone can answer the keychain; on macOS or Windows, update \
                     this CLI",
                ),
            ),
        }
    }
}

/// A bounded key read left to answer in the background, with the vault's
/// key id from before it started. Its key is cached under that id, so a
/// vault cleared and rekeyed while it waited reads the key again rather
/// than seal with the one it got.
struct Pending {
    id: Option<String>,
    rx: mpsc::Receiver<KeyRead>,
    caller: Option<GivenUp>,
}

/// Whether a bounded key read is still waiting on the keychain.
enum Settled {
    Idle,
    Waiting,
}

/// What is stored for a sign-in. A read that answers none of these is an
/// error, and the error means that the keychain did not give it
/// ([`CliError::key_not_given`]): nothing is lost, and the same command can do
/// it all later. So a command that removes or replaces a sign-in may go on
/// with each of these, and stops on an error with nothing changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held<T> {
    /// Nothing is stored.
    Nothing,
    Is(T),
    /// Something is stored that can never be read: the vault's key is gone or is
    /// no key ([`KEY_UNUSABLE`]), or the entry itself does not decrypt or parse
    /// ([`Reason::CredentialUnreadable`]). It can only be replaced or removed.
    Lost(CliError),
}

impl<T> Held<T> {
    /// For a command that needs the sign-in: `None` with nothing stored, and the
    /// error of one that is lost.
    pub fn into_result(self) -> Result<Option<T>, CliError> {
        match self {
            Self::Nothing => Ok(None),
            Self::Is(held) => Ok(Some(held)),
            Self::Lost(e) => Err(e),
        }
    }

    /// The error of a lost one, in the CLI's own words: the command that mends
    /// it.
    pub fn map_lost(self, say: impl FnOnce(CliError) -> CliError) -> Self {
        match self {
            Self::Lost(e) => Self::Lost(say(e)),
            kept => kept,
        }
    }
}

/// What [`Vault::read_key`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyState {
    /// The vault has no entry, so nothing was read: the first write makes a key.
    NoEntries,
    /// The key is in this vault's cache.
    Read,
    /// The vault has entries, and its key is gone or is no key
    /// ([`KEY_UNUSABLE`]).
    Lost(CliError),
}

/// An entry [`Vault::take`] deleted, still sealed.
pub struct TakenEntry {
    name: String,
    sealed: Vec<u8>,
}

/// Secrets in owner-only encrypted files, under one keychain key. See the
/// [module docs](self).
pub struct Vault {
    keys: Arc<dyn KeyStore>,
    dir: PathBuf,
    key: Mutex<Option<Cached>>,
    /// A bounded key read still on its way. Locked after `key`.
    loading: Mutex<Option<Pending>>,
    wait: Duration,
    /// [`Vault::bound_key_reads`]: how long a keychain read of the key may
    /// take before it is left to answer in the background.
    read_bound: Option<Duration>,
    /// The CLI whose `auth key` an unanswered read names.
    bin: Option<String>,
}

/// The keychain store `bin`'s vault keeps its key in: the service
/// `piekstra.<bin>`, or the one `<PREFIX>_KEYCHAIN_SERVICE` names (a test's
/// empty service), `<PREFIX>` being `bin` uppercased with `-` as `_`.
///
/// Its reads are bounded where nobody may be there to answer a dialog
/// ([`pk_cli_secrets::wait::key_wait`]).
pub fn keychain_for(bin: &str) -> CredentialStore {
    store_of(bin).bound_reads_for(bin)
}

/// [`keychain_for`] with no bound: the vault has its own, which answers other
/// threads meanwhile.
fn store_of(bin: &str) -> CredentialStore {
    let prefix: String = bin
        .chars()
        .map(|c| match c {
            '-' | '.' | ' ' => '_',
            c => c.to_ascii_uppercase(),
        })
        .collect();
    match std::env::var(format!("{prefix}_KEYCHAIN_SERVICE")) {
        Ok(s) if !s.is_empty() => CredentialStore::new(s),
        _ => CredentialStore::new(format!("piekstra.{bin}")),
    }
}

impl fmt::Debug for Vault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Vault")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

impl Vault {
    /// The CLI's vault: its key in [`keychain_for`]`(bin)` at
    /// [`KEY_ACCOUNT`], its entries in `~/.config/<bin>/vault/`.
    ///
    /// When the store is the CLI's own service and the running binary is
    /// signed as `bin`, the key is read through the `pk-keyread` helper
    /// first ([`crate::keyread`]), so a release-signed build reads it
    /// without a dialog. A test's `<PREFIX>_KEYCHAIN_SERVICE` never reaches it.
    ///
    /// Where nobody may be there to answer a dialog, a read of the key waits 60 s
    /// at most, as [`bound_key_reads`](Self::bound_key_reads) does it
    /// (`<PREFIX>_KEYCHAIN_WAIT` changes that;
    /// [`pk_cli_secrets::wait::key_wait`]). A server calls `bound_key_reads` with
    /// its own wait.
    pub fn for_binary(bin: &str) -> Result<Self, CliError> {
        let wait = pk_cli_secrets::wait::key_wait(bin)?;
        let keys = store_of(bin);
        let dir = default_dir(bin)?;
        let mut vault = if crate::keyread::applies(bin, keys.service()) {
            Self::new(crate::keyread::ViaHelper::new(keys), dir)
        } else {
            Self::new(keys, dir)
        };
        vault.bin = Some(bin.to_string());
        Ok(match wait {
            Some(wait) => vault.bound_key_reads(wait),
            None => vault,
        })
    }

    /// A vault with its key in `keys` and its entries in `dir`: a CLI's
    /// keychain-service override, or a test's [`MemoryKeys`].
    pub fn new(keys: impl KeyStore + 'static, dir: impl Into<PathBuf>) -> Self {
        Self {
            keys: Arc::new(keys),
            dir: dir.into(),
            key: Mutex::new(None),
            loading: Mutex::new(None),
            wait: KEY_WAIT,
            read_bound: None,
            bin: None,
        }
    }

    /// Hold every keychain read of the key to `wait`, as [`Vault::load_key`]
    /// holds the first: the first read for an entry, the read again after
    /// another process replaced the key, and a write's. Each runs on a
    /// thread of its own. One that does not answer in time fails with exit
    /// 3 ([`pk_cli_secrets::wait::unanswered`]), and is left to answer in the
    /// background. Until it is answered, this vault's reads and writes that need the
    /// key, and every other bounded read in the process, fail at once instead of
    /// blocking or asking again. For a process nobody may be
    /// watching: a server, a scheduled run. Without it a read waits for the
    /// keychain's answer, as a command run at the screen should.
    pub fn bound_key_reads(mut self, wait: Duration) -> Self {
        self.read_bound = Some(wait);
        self
    }

    /// Take the bound away: a read waits for the person, however long. For a
    /// command that is run at the screen in a way
    /// [`for_binary`](Self::for_binary) cannot see.
    pub fn unbound_key_reads(mut self) -> Self {
        self.read_bound = None;
        self
    }

    /// The bound on this vault's reads, if it has one: for a caller that
    /// opens a second vault and holds its reads to the same wait.
    pub fn key_read_bound(&self) -> Option<Duration> {
        self.read_bound
    }

    /// Read the key into this vault's cache now, waiting at most `wait` for
    /// the keychain. The read runs on a thread of its own and holds no lock
    /// of the vault's, so a dialog nobody answers is [`KeyLoad::Waiting`],
    /// never a hang, and never a hang for another thread using this vault.
    /// Call it on the one `Arc<Vault>` a process shares, before the first
    /// read: on macOS a person's "Allow" covers that one read, and the
    /// cached key then serves every later one. Reads nothing when the vault
    /// has no entries.
    pub fn load_key(&self, wait: Duration) -> Result<KeyLoad, CliError> {
        let deadline = Instant::now() + wait;
        let mut started = false;
        loop {
            {
                let mut cached = self.key.lock().unwrap();
                let idle = matches!(self.settle(&mut cached)?, Settled::Idle);
                if cached.is_some() {
                    return Ok(KeyLoad::Loaded);
                }
                if idle && started {
                    self.refuse_unreachable()?;
                    return Ok(KeyLoad::Missing);
                }
                if idle {
                    if self.entry_files()?.is_empty() {
                        return Ok(KeyLoad::Empty);
                    }
                    // No lock is held while another read of the process has its turn.
                    match self.turn(None) {
                        Ok(one) => {
                            let id = self.current_id()?;
                            let (rx, caller) = self.spawn_read(one);
                            *self.loading.lock().unwrap() = Some(Pending { id, rx, caller });
                        }
                        Err(NotNow::Unanswered) => return Ok(KeyLoad::Waiting),
                        Err(NotNow::Running) => {}
                    }
                }
                started |= self.loading.lock().unwrap().is_some();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                if let Some(pending) = self.loading.lock().unwrap().as_ref() {
                    given_up(&pending.caller);
                }
                return Ok(KeyLoad::Waiting);
            }
            std::thread::sleep(left.min(Duration::from_millis(20)));
        }
    }

    /// Read the key into this vault's cache without raising a dialog, and
    /// say when that needs a person ([`CredentialStore::get_quiet`], with its
    /// note on other threads). For a scheduled or background run, which then
    /// reports at once instead of raising a dialog nobody is there to
    /// answer. Unlike [`load_key`](Self::load_key) it reads an empty vault's
    /// key too, so a write after [`QuietLoad::Loaded`] or
    /// [`QuietLoad::Empty`] raises no dialog either.
    pub fn load_key_quietly(&self) -> Result<QuietLoad, CliError> {
        let mut cached = self.key.lock().unwrap();
        if let Settled::Waiting = self.settle(&mut cached)? {
            return Ok(QuietLoad::NeedsPerson);
        }
        if cached.is_some() {
            return Ok(QuietLoad::Loaded);
        }
        let id = self.current_id()?;
        Ok(
            match self.keys.get_quiet(KEY_ACCOUNT).map_err(key_failure)? {
                QuietRead::Found(item) => {
                    *cached = Some(Cached {
                        key: parse_key(&item)?,
                        id,
                    });
                    QuietLoad::Loaded
                }
                QuietRead::Absent if self.entry_files()?.is_empty() => QuietLoad::Empty,
                QuietRead::AbsentLocked if self.entry_files()?.is_empty() => QuietLoad::EmptyLocked,
                QuietRead::Absent | QuietRead::AbsentLocked => {
                    self.refuse_unreachable()?;
                    QuietLoad::Missing
                }
                QuietRead::NeedsPerson => QuietLoad::NeedsPerson,
                // `Unsupported`, as any answer not known here is taken to be.
                _ => QuietLoad::Unsupported,
            },
        )
    }

    /// `auth key`: read the vault's key from the keychain once, past this
    /// vault's cache and leaving it as it was, and say what the keychain did
    /// ([`key`](crate::key)). Whether or not there are entries: the point is
    /// the keychain's answer. A key that is missing while there are entries,
    /// or is not a key, is the report's failure (exit 1), and with neither
    /// key nor entries there is none.
    ///
    /// Without `--wait` it waits as long as the vault's reads do: for ever at a
    /// terminal, and where nobody may be there, [`key_read_bound`](Self::key_read_bound).
    pub fn check_key(&self, args: &KeyArgs) -> Result<KeyCheck, CliError> {
        let mut args = args.clone();
        if args.wait.is_none() && !args.no_dialog {
            args.wait = self.read_bound.map(|bound| bound.as_secs().max(1));
        }
        key::check_item(&self.keys, KEY_ACCOUNT, &args, |found| match found {
            Some(item) => parse_key(item).map(drop),
            None if self.entry_files()?.is_empty() => Ok(()),
            None => Err(self.lost_key()),
        })
        .map(|check| {
            // An item that is no text, which the read itself refused.
            check.map_failure(|e| match e.reason() {
                Some(Reason::CredentialUnreadable) => bad_key(),
                _ => e,
            })
        })
    }

    /// A keychain read of the key on a thread of its own, holding none of
    /// the vault's locks, in the turn `one`.
    fn spawn_read(&self, one: Option<OneRead>) -> (mpsc::Receiver<KeyRead>, Option<GivenUp>) {
        let (tx, rx) = mpsc::channel();
        let keys = Arc::clone(&self.keys);
        let caller = one.as_ref().map(OneRead::caller);
        std::thread::spawn(move || {
            let read = || read_key_from(&*keys);
            let key = match one {
                Some(one) => one.run(read),
                None => read(),
            };
            let _ = tx.send(key);
        });
        (rx, caller)
    }

    /// This process's turn to read the keychain, waited for until `deadline`. A store
    /// that is no keychain raises no dialog and needs none.
    fn turn(&self, deadline: Option<Instant>) -> Result<Option<OneRead>, NotNow> {
        if self.keys.keychain_service().is_none() {
            return Ok(None);
        }
        match deadline {
            Some(deadline) => OneRead::begin(deadline),
            None => OneRead::try_begin(),
        }
        .map(Some)
    }

    fn unanswered(&self) -> CliError {
        wait::unanswered(self.read_bound, self.bin.as_deref())
    }

    /// The keychain's key, for a caller holding the key lock: read on the
    /// caller's thread, or under [`Vault::bound_key_reads`] on a thread of
    /// its own, waiting at most the bound and then left to `loading` with
    /// `id`, the vault's key id read before this call.
    fn fetch_key(&self, id: &Option<String>) -> KeyRead {
        let Some(bound) = self.read_bound else {
            return self.ask_for_key();
        };
        let deadline = Instant::now() + bound;
        let one = self.turn(Some(deadline)).map_err(|_| self.unanswered())?;
        let (rx, caller) = self.spawn_read(one);
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(read) => read,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                given_up(&caller);
                *self.loading.lock().unwrap() = Some(Pending {
                    id: id.clone(),
                    rx,
                    caller,
                });
                Err(self.unanswered())
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(key::not_read(CliError::Keychain(
                "the keychain read of the vault's key ended without an answer".into(),
            ))),
        }
    }

    /// Take a bounded key read that has answered into the cache, under the
    /// key id from before it started. `Waiting` while it has not.
    fn settle(&self, cached: &mut Option<Cached>) -> Result<Settled, CliError> {
        let mut loading = self.loading.lock().unwrap();
        let Some(pending) = loading.as_ref() else {
            return Ok(Settled::Idle);
        };
        match pending.rx.try_recv() {
            Ok(read) => {
                let id = loading.take().and_then(|p| p.id);
                if let Some(key) = read? {
                    *cached = Some(Cached { key, id });
                }
                Ok(Settled::Idle)
            }
            Err(mpsc::TryRecvError::Empty) => Ok(Settled::Waiting),
            Err(mpsc::TryRecvError::Disconnected) => {
                *loading = None;
                Ok(Settled::Idle)
            }
        }
    }

    /// Wait at most `wait` for the key lock instead of [`KEY_WAIT`].
    pub fn wait_at_most(mut self, wait: Duration) -> Self {
        self.wait = wait;
        self
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The entry `name`, or `None` when nothing is stored under it. Reads
    /// the keychain only when the entry exists.
    pub fn get(&self, name: &str) -> Result<Option<Secret>, CliError> {
        let path = self.entry_path(name);
        let sealed = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_error("reading", &path, &e)),
        };
        self.unseal(name, &path, &sealed).map(Some)
    }

    fn unseal(&self, name: &str, path: &Path, sealed: &[u8]) -> Result<Secret, CliError> {
        let Some(key) = self.read_side_key()? else {
            return Err(self.lost_key());
        };
        let stem = file_stem(path);
        let read = |key: &Key| open(key, &stem, sealed).filter(|plain| plain.name == name);
        let plain = match read(&key) {
            Some(plain) => plain,
            // Another process may have cleared the vault and made a new key.
            None => self
                .reload_if_replaced()?
                .and_then(|newer| read(&newer))
                .ok_or_else(|| unreadable(path))?,
        };
        Ok(Secret::new(plain.value))
    }

    /// The entry `name` as nothing, held or lost ([`Held`]). `parse` gives
    /// `None` for one that does not read, which is lost, and an error for one
    /// that is not lost though this build cannot use it, as one a newer release
    /// wrote: that error is returned, and nothing may be removed over it.
    /// Otherwise an error is the keychain's, not having given the key, or the
    /// file's that could not be opened.
    ///
    /// It reads the key only when the entry is there. A command that is to
    /// store something asks [`before_signin`](Self::before_signin) as well:
    /// another profile's entry needs the key too.
    pub fn held<T>(
        &self,
        name: &str,
        parse: impl FnOnce(&Secret) -> Result<Option<T>, CliError>,
    ) -> Result<Held<T>, CliError> {
        Ok(match self.get(name) {
            Ok(None) => Held::Nothing,
            Ok(Some(secret)) => match parse(&secret)? {
                Some(held) => Held::Is(held),
                None => Held::Lost(damaged()),
            },
            Err(e) if is_lost(&e) => Held::Lost(e),
            Err(e) => return Err(e),
        })
    }

    /// [`held`](Self::held) of an entry kept as JSON
    /// ([`put_json`](Self::put_json)). JSON that is not a `T` is lost, so a CLI
    /// whose entries have a format that can be newer than it is uses `held`.
    pub fn held_json<T: DeserializeOwned>(&self, name: &str) -> Result<Held<T>, CliError> {
        self.held(
            name,
            |secret| Ok(serde_json::from_str(secret.expose()).ok()),
        )
    }

    /// Read the key into the cache when the vault has any entry, and say
    /// whether it is lost. For a command that removes: it goes on with each
    /// answer and stops on an error, which is the keychain's not having given
    /// the key. Ask before anything is removed and outside the locks, since the
    /// read can wait on a dialog. With no entry nothing is read: a locked
    /// keychain is no error, and only one out of reach is (exit 5).
    pub fn read_key(&self) -> Result<KeyState, CliError> {
        if self.entry_files()?.is_empty() {
            self.refuse_unreachable()?;
            return Ok(KeyState::NoEntries);
        }
        match self.read_side_key() {
            Ok(Some(_)) => Ok(KeyState::Read),
            Ok(None) => match self.lost_key() {
                e if is_lost(&e) => Ok(KeyState::Lost(e)),
                e => Err(e),
            },
            Err(e) if is_lost(&e) => Ok(KeyState::Lost(e)),
            Err(e) => Err(e),
        }
    }

    /// Whether a sign-in could be stored, asked before it starts: before a
    /// browser opens, a password is read or a code is sent. It reads the key
    /// wherever there is one, also with no entry left, since a logout leaves the
    /// key and the write would read it then; that write asks nothing more. With
    /// no key yet nothing is made, and a first-ever sign-in raises no dialog,
    /// except that a locked keychain may ask to be unlocked. A lost key is an
    /// error: no entry is written while there are ones it cannot read.
    pub fn before_signin(&self) -> Result<(), CliError> {
        self.refuse_unreachable()?;
        match self.read_side_key()? {
            Some(_) => Ok(()),
            None if self.entry_files()?.is_empty() => Ok(()),
            None => Err(self.lost_key()),
        }
    }

    /// Exit 5 when the keychain is out of reach: [`delete`](Self::delete) would
    /// refuse then. It reads nothing and raises no dialog, for a removal that
    /// needs no key.
    pub fn reachable(&self) -> Result<(), CliError> {
        self.refuse_unreachable()
    }

    /// Store `value` under `name`, replacing what was there.
    pub fn put(&self, name: &str, value: &Secret) -> Result<(), CliError> {
        self.ensure_dir()?;
        // Held through the write, so a `clear` in another process cannot
        // remove the key between this check and the entry landing.
        let _lock = self.lock_key()?;
        let key = self.write_side_key()?;
        let path = self.entry_path(name);
        let plain = Zeroizing::new(
            serde_json::to_vec(&PlainRef {
                name,
                value: value.expose(),
            })
            .map_err(|e| CliError::Other(format!("encoding a vault entry: {e}")))?,
        );
        let sealed = seal(&key, &file_stem(&path), &plain)?;
        write_atomically(&path, &sealed)
    }

    /// How many entries there are, whosever. It counts the files, so it reads no key
    /// and raises no dialog.
    pub fn entry_count(&self) -> Result<usize, CliError> {
        Ok(self.entry_files()?.len())
    }

    /// Whether an entry `name` is stored. It looks for the entry's file and
    /// never reads the keychain, so a command that only reports whether a
    /// secret is there (`info`, a status line) raises no prompt for a newly
    /// built binary. It does not decrypt: an entry sealed with a lost or
    /// replaced key is still there, and [`get`](Self::get) reports it.
    pub fn contains(&self, name: &str) -> Result<bool, CliError> {
        let path = self.entry_path(name);
        match fs::metadata(&path) {
            Ok(meta) => Ok(meta.is_file()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(io_error("reading", &path, &e)),
        }
    }

    /// Delete the entry `name`, whoever's it is. `true` when one was there.
    /// For a profile's entries use [`remove_owned`](Self::remove_owned) or
    /// [`remove_entries`](Self::remove_entries), which leave the sign-in
    /// another profile adopted. Needs no key, but
    /// removes nothing while the keychain is unreachable (exit 5): the entry
    /// is intact, and a process in the current login session reads it.
    pub fn delete(&self, name: &str) -> Result<bool, CliError> {
        let path = self.entry_path(name);
        if !self.contains(name)? {
            return Ok(false);
        }
        self.refuse_unreachable()?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(io_error("deleting", &path, &e)),
        }
    }

    /// [`delete`](Self::delete) the entry `name`, keeping its sealed bytes in
    /// memory for [`open_taken`](Self::open_taken): for a logout that also
    /// revokes the credential at its provider. Opening it can wait on a
    /// keychain dialog and the revocation on the network, and neither may
    /// keep the credential on the machine meanwhile. `None` when there was no
    /// entry. Like `delete` it takes the entry whoever's it is: for a
    /// profile's, look in `StoredProfile::storage().spared()` first.
    pub fn take(&self, name: &str) -> Result<Option<TakenEntry>, CliError> {
        let path = self.entry_path(name);
        let sealed = match fs::read(&path) {
            Ok(sealed) => sealed,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_error("reading", &path, &e)),
        };
        self.delete(name)?;
        Ok(Some(TakenEntry {
            name: name.to_string(),
            sealed,
        }))
    }

    /// The value of an entry [`take`](Self::take) deleted. Reads the key, so
    /// before anything that may delete that
    /// ([`clear_if_empty`](Self::clear_if_empty)).
    pub fn open_taken(&self, taken: &TakenEntry) -> Result<Secret, CliError> {
        self.unseal(&taken.name, &self.entry_path(&taken.name), &taken.sealed)
    }

    /// Delete everything `gone` owns in this vault, for
    /// `ProfileHost::remove_data`: its entries `<storage name>/…`, as
    /// [`remove_profile`](Self::remove_profile) does, and the sign-in it
    /// adopted itself (`StoredProfile::legacy_credential`), by its full name,
    /// which is normally under no storage name of its own. The sign-in
    /// another profile adopted stays.
    ///
    /// When the CLI's earlier sign-in is a keychain item, only the vault's
    /// part goes here: delete the item too, through its `CredentialStore`. No
    /// vault entry may then have that item's name and be something else's.
    /// Like `remove_profile`, not under a name the CLI reserved:
    /// `ProfileHost::remove_beside_reserved` calls
    /// [`remove_profile_except`](Self::remove_profile_except) and deletes the
    /// adopted entry with [`delete`](Self::delete).
    pub fn remove_owned(&self, gone: &StoredProfile) -> Result<ProfileRemoval, CliError> {
        // First, so one that does not decrypt is not counted as left.
        let adopted = match gone.legacy_credential() {
            Some(entry) => self.delete(entry)?,
            None => false,
        };
        let mut removal = self.remove_profile(gone.storage())?;
        removal.removed += usize::from(adopted);
        Ok(removal)
    }

    /// Delete every entry of the profile stored as `storage`
    /// (`<storage name>/…`), and only those. `profiles remove` uses
    /// [`remove_owned`](Self::remove_owned), which also deletes the sign-in
    /// the profile adopted: that is kept under another name, so this leaves it.
    /// How many went, and how many files in the vault do not decrypt: those may
    /// hold this profile's entries and are left, since a file that does not
    /// decrypt names no profile.
    ///
    /// A profile from before v0.53.0 can be stored as `drive`, where
    /// `pk-cli-drive` keeps its sign-ins: those stay ([`is_library_entry`]).
    /// The sign-in another profile adopted stays too, when `storage` is the
    /// one `Profiles::stored` gave ([`StorageName::spared`]).
    ///
    /// Not under a name the CLI itself uses for something else
    /// (`ProfileHost::reserved_names`), which this does not know: it would
    /// delete `client/secret` with a profile stored as `client`. `profiles
    /// remove` calls `ProfileHost::remove_beside_reserved` there. And so not
    /// in `auth logout --forget`, which can run as such a profile: that names
    /// its entries, with [`remove_entries`](Self::remove_entries).
    pub fn remove_profile(&self, storage: &StorageName) -> Result<ProfileRemoval, CliError> {
        self.remove_profile_except(storage, |_| false)
    }

    /// Delete the entries `entries` of the profile stored as `storage`, each
    /// `<storage name>/<entry>`, and nothing else: for `auth logout --forget`,
    /// given every entry the CLI keeps for a profile's sign-in (`&["session",
    /// "credential"]`). How many there were. Unlike
    /// [`remove_profile`](Self::remove_profile) it needs no key, and it is
    /// safe for a profile stored under a name the CLI also uses for something
    /// else (`ProfileHost::reserved_names`), as long as `entries` does not
    /// name that. The sign-in another profile adopted stays
    /// ([`StorageName::spared`]), as do `pk-cli-drive`'s entries. The sign-in
    /// the profile adopted itself is not under `storage`, so it stays as well:
    /// delete it by its full name (`StoredProfile::legacy_credential`), with
    /// [`delete`](Self::delete) for a vault entry. A CLI whose
    /// entries have no fixed names uses
    /// [`remove_profile_except`](Self::remove_profile_except).
    pub fn remove_entries(
        &self,
        storage: &StorageName,
        entries: &[&str],
    ) -> Result<usize, CliError> {
        let mut removed = 0;
        for entry in entries {
            let name = storage.entry(entry);
            if !spared(storage, &name) && self.delete(&name)? {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// [`remove_profile`](Self::remove_profile), leaving each entry `keep`
    /// answers `true` for, given what follows `<storage name>/`: for
    /// `ProfileHost::remove_beside_reserved`, when the CLI keeps something
    /// that is no profile's under the same first part
    /// (`client/secret`: `|entry| entry == "secret"`). The profile's own
    /// adopted sign-in is deleted apart, by its full name, as after
    /// [`remove_entries`](Self::remove_entries).
    pub fn remove_profile_except(
        &self,
        storage: &StorageName,
        keep: impl Fn(&str) -> bool,
    ) -> Result<ProfileRemoval, CliError> {
        let prefix = storage.entry("");
        let listing = self.list()?;
        let mut removed = 0;
        for name in &listing.names {
            let own = name
                .strip_prefix(&prefix)
                .is_some_and(|entry| !spared(storage, name) && !keep(entry));
            if own && self.delete(name)? {
                removed += 1;
            }
        }
        Ok(ProfileRemoval {
            removed,
            unreadable: listing.unreadable.len(),
        })
    }

    /// Every entry's name, sorted, leaving out entries that do not decrypt
    /// ([`list`](Self::list) names those). Reads the keychain only when
    /// there are entries.
    pub fn names(&self) -> Result<Vec<String>, CliError> {
        Ok(self.list()?.names)
    }

    /// The entries' names, sorted, and the files that do not decrypt: one
    /// damaged entry leaves the others listed. A key that is missing while
    /// entries exist is still an error, since no entry can be read.
    pub fn list(&self) -> Result<Listing, CliError> {
        let entries = self.entry_files()?;
        if entries.is_empty() {
            return Ok(Listing::default());
        }
        let key = self.read_side_key()?.ok_or_else(|| self.lost_key())?;
        let listing = list_with(&key, &entries)?;
        if listing.unreadable.is_empty() {
            return Ok(listing);
        }
        // Another process may have cleared the vault and made a new key.
        match self.reload_if_replaced()? {
            Some(newer) => list_with(&newer, &self.entry_files()?),
            None => Ok(listing),
        }
    }

    /// Remove every entry and the key item: the reset after a lost or
    /// damaged key, and a CLI's "forget every sign-in". The next write makes
    /// a new key. Takes the key lock, so it does not race a first write; run
    /// it when no other run of the CLI is using the vault. How many entries
    /// were removed. While the keychain is unreachable it removes nothing
    /// and fails with exit 5: a key that only looks missing is not lost.
    ///
    /// The directory keeps two files, neither secret, both `0600`. One is
    /// `.key.lock`, empty: removing a lock file another run is waiting on
    /// would give the two of them different locks. The other is `.key.id`,
    /// renewed here: a process that cached the old key sees it changed and
    /// makes a new key on its next write, rather than sealing with the
    /// deleted one. A removed id could not tell such a process that its key
    /// is gone if it cached the key before any id existed.
    pub fn clear(&self) -> Result<usize, CliError> {
        // A vault that never existed is left so: nothing is created.
        let exists = self
            .dir
            .try_exists()
            .map_err(|e| io_error("reading", &self.dir, &e))?;
        self.clear_where(exists, |_| true)
            .map(|removed| removed.unwrap_or(0))
    }

    /// [`clear`](Self::clear), only when no entry is left: the key item goes
    /// and the answer is `true`. With any entry it removes nothing and
    /// answers `false`.
    ///
    /// For `auth logout --forget` with profiles: delete the profile's own
    /// entries ([`remove_entries`](Self::remove_entries)), then call this. It looks at the entry files and not at a
    /// list of profiles, so an entry no configured profile has (another
    /// `--config`'s, one an interrupted removal left, one that does not
    /// decrypt) keeps the key it needs.
    /// The look and the removal are one step under the key lock, which
    /// [`put`](Self::put) holds through its write, so a sign-in stored
    /// meanwhile is never left without its key. The directory is created
    /// where there is none, to hold that lock. Reads no keychain item.
    pub fn clear_if_empty(&self) -> Result<bool, CliError> {
        self.refuse_unreachable()?;
        self.ensure_dir()?;
        self.clear_where(true, <[PathBuf]>::is_empty)
            .map(|removed| removed.is_some())
    }

    /// The removal behind both: `allowed` sees the entry files under the key
    /// lock; `None` when it refuses. `exists`: the directory is there, to
    /// lock and to list.
    fn clear_where(
        &self,
        exists: bool,
        allowed: impl FnOnce(&[PathBuf]) -> bool,
    ) -> Result<Option<usize>, CliError> {
        self.refuse_unreachable()?;
        let mut removed = 0;
        // The lock before the cache, the order `put` takes them in.
        let held = if exists { Some(self.lock_key()?) } else { None };
        let entries = if held.is_some() {
            self.entry_files()?
        } else {
            Vec::new()
        };
        if !allowed(&entries) {
            return Ok(None);
        }
        let mut cached = self.key.lock().unwrap();
        if held.is_some() {
            for path in entries {
                fs::remove_file(&path).map_err(|e| io_error("deleting", &path, &e))?;
                removed += 1;
            }
            for path in self.temp_files()? {
                let _ = fs::remove_file(&path);
            }
            // A new id, so a process that cached the old key makes a new
            // one on its next write instead of sealing with the old.
            self.write_id()?;
        }
        self.keys.delete(KEY_ACCOUNT)?;
        *cached = None;
        // A read still waiting would answer with the deleted key.
        *self.loading.lock().unwrap() = None;
        Ok(Some(removed))
    }

    /// Move items from `from` (the keychain items a CLI kept before the
    /// vault) into entries here. `pairs` maps each item's account to its
    /// entry's name. Per pair: an entry already here is kept (it is the
    /// newer: nothing writes the old item once a CLI has moved) and the item
    /// deleted; otherwise the item is read, written here, read back and
    /// compared, and only then deleted. A failure leaves the item in place,
    /// so the next run picks up where this one stopped; a run with nothing
    /// left to move reads no item, only looks up absent ones, which raises
    /// no dialog on macOS. Hold whatever lock the CLI writes these secrets
    /// under (a session's refresh lock) around the call.
    ///
    /// Each item read by a newly built binary costs one macOS dialog, once.
    /// The previous release reads only the items, so once they are moved a
    /// downgrade finds no sign-in. They are not kept for it: a renewal after
    /// the move rotates the refresh token, and the item's would be stale.
    pub fn migrate_from(
        &self,
        from: &dyn KeyStore,
        pairs: &[(&str, &str)],
    ) -> Result<Migration, CliError> {
        let mut done = Migration::default();
        for &(account, name) in pairs {
            if self.get(name)?.is_some() {
                from.delete(account)?;
                done.kept += 1;
                continue;
            }
            let Some(item) = from.get(account)? else {
                done.absent += 1;
                continue;
            };
            self.put(name, &item)?;
            let same = self
                .get(name)?
                .is_some_and(|back| back.expose() == item.expose());
            if !same {
                return Err(CliError::Other(
                    "a secret written to the vault did not read back the same; the keychain item \
                     is kept"
                        .into(),
                ));
            }
            from.delete(account)?;
            done.moved += 1;
        }
        Ok(done)
    }

    /// The entry `name` as JSON. One that is present but does not parse as
    /// `T` is an error, never `None`, as [`CredentialStore::get_json`].
    pub fn get_json<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, CliError> {
        let Some(secret) = self.get(name)? else {
            return Ok(None);
        };
        serde_json::from_str(secret.expose())
            .map(Some)
            .map_err(|e| {
                CliError::Other(format!(
                    "a vault entry does not read: line {}, column {}",
                    e.line(),
                    e.column()
                ))
                .because(Reason::CredentialUnreadable)
                .with_remedy(REMEDY_DELETE_ENTRY)
            })
    }

    /// Store `value` as JSON under `name`.
    pub fn put_json<T: Serialize>(&self, name: &str, value: &T) -> Result<(), CliError> {
        let text = Zeroizing::new(
            serde_json::to_string(value)
                .map_err(|e| CliError::Other(format!("encoding a vault entry: {e}")))?,
        );
        self.put(name, &Secret::new(text.as_str()))
    }

    fn entry_path(&self, name: &str) -> PathBuf {
        let digest = Sha256::new()
            .chain_update(b"pk-cli-vault/1\0")
            .chain_update(name.as_bytes())
            .finalize();
        self.dir.join(format!("{}.{EXTENSION}", hex(&digest)))
    }

    fn entry_files(&self) -> Result<Vec<PathBuf>, CliError> {
        let read = match fs::read_dir(&self.dir) {
            Ok(read) => read,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io_error("listing", &self.dir, &e)),
        };
        let mut files = Vec::new();
        for entry in read {
            let path = entry
                .map_err(|e| io_error("listing", &self.dir, &e))?
                .path();
            if path.extension().is_some_and(|x| x == EXTENSION) {
                files.push(path);
            }
        }
        Ok(files)
    }

    /// The key for a read: the one this process cached, else the
    /// keychain's. `None` when the keychain has none.
    fn read_side_key(&self) -> Result<Option<Key>, CliError> {
        let mut cached = self.key.lock().unwrap();
        if let Settled::Waiting = self.settle(&mut cached)? {
            return Err(self.unanswered());
        }
        if let Some(c) = cached.as_ref() {
            return Ok(Some(c.key.clone()));
        }
        let id = self.current_id()?;
        let Some(key) = self.fetch_key(&id)? else {
            return Ok(None);
        };
        *cached = Some(Cached {
            key: key.clone(),
            id,
        });
        Ok(Some(key))
    }

    /// After a read failed to decrypt: the keychain's key when the vault's
    /// key id moved since this process cached its key (another process
    /// cleared the vault and made a new one), else `None`.
    fn reload_if_replaced(&self) -> Result<Option<Key>, CliError> {
        let mut cached = self.key.lock().unwrap();
        if let Settled::Waiting = self.settle(&mut cached)? {
            return Err(self.unanswered());
        }
        let id = self.current_id()?;
        if cached.as_ref().is_some_and(|c| c.id == id) {
            return Ok(None);
        }
        *cached = None;
        let Some(key) = self.fetch_key(&id)? else {
            return Ok(None);
        };
        *cached = Some(Cached {
            key: key.clone(),
            id,
        });
        Ok(Some(key))
    }

    /// The key for a write, holding the key lock: the cached one while the
    /// vault's key id is unchanged, else the keychain's, else a new one when
    /// the vault has no entries. Entries without a key are an error.
    fn write_side_key(&self) -> Result<Key, CliError> {
        let mut cached = self.key.lock().unwrap();
        if let Settled::Waiting = self.settle(&mut cached)? {
            return Err(self.unanswered());
        }
        let id = self.current_id()?;
        if let Some(c) = cached.as_ref().filter(|c| c.id == id) {
            return Ok(c.key.clone());
        }
        *cached = None;
        if let Some(key) = self.fetch_key(&id)? {
            *cached = Some(Cached {
                key: key.clone(),
                id,
            });
            return Ok(key);
        }
        if !self.entry_files()?.is_empty() {
            return Err(self.lost_key());
        }
        // Not a key made for a keychain that cannot keep it.
        self.refuse_unreachable()?;
        let mut fresh: Key = Zeroizing::new([0u8; 32]);
        getrandom::fill(fresh.as_mut()).map_err(|e| {
            CliError::Other(format!("drawing the vault's key from the system: {e}"))
        })?;
        let item = Zeroizing::new(
            serde_json::to_string(&KeyItem {
                format: KEY_FORMAT,
                key: hex(fresh.as_ref()).to_string(),
            })
            .map_err(|e| CliError::Other(format!("encoding the vault's key: {e}")))?,
        );
        self.keys.set(KEY_ACCOUNT, &Secret::new(item.as_str()))?;
        // The new id first: a process holding an older key reads the
        // keychain again even if this one stops at the read-back.
        let id = Some(self.write_id()?);
        // Read it back: a store that dropped the write would otherwise seal
        // entries with a key nothing can find again.
        match self.fetch_key(&id)? {
            Some(stored) if *stored == *fresh => {}
            _ => {
                return Err(CliError::Keychain(
                    "the vault's new key did not read back from the keychain".into(),
                ))
            }
        }
        *cached = Some(Cached {
            key: fresh.clone(),
            id,
        });
        Ok(fresh)
    }

    /// Whether the key store reaches its keychain ([`reach_of`]).
    fn reach(&self) -> Reach {
        reach_of(self.keys.as_ref(), pk_cli_secrets::reach::keychain)
    }

    /// Exit 5 when the store says it cannot be reached
    /// ([`KeyStore::reach`]), before anything is called missing or removed.
    fn refuse_unreachable(&self) -> Result<(), CliError> {
        match self.reach().failure() {
            Some(unreachable) => Err(unreachable),
            None => Ok(()),
        }
    }

    /// The error of a key the keychain does not hold while there are
    /// entries: [`KEY_UNUSABLE`], or exit 5 when the keychain cannot be
    /// reached at all, since then it only looks missing.
    fn lost_key(&self) -> CliError {
        match self.reach().failure() {
            Some(unreachable) => unreachable,
            None => key_lost(&self.dir),
        }
    }

    /// The vault's key id, `None` before the first key.
    fn current_id(&self) -> Result<Option<String>, CliError> {
        let path = self.dir.join(ID_FILE);
        match fs::read_to_string(&path) {
            Ok(id) => Ok(Some(id.trim().to_string())),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_error("reading", &path, &e)),
        }
    }

    /// Give the vault a new key id; under the key lock.
    fn write_id(&self) -> Result<String, CliError> {
        let mut raw = [0u8; 16];
        getrandom::fill(&mut raw)
            .map_err(|e| CliError::Other(format!("drawing a key id from the system: {e}")))?;
        let id = hex(&raw);
        write_atomically(&self.dir.join(ID_FILE), id.as_bytes())?;
        Ok(id)
    }

    /// The key lock, waited for at most `self.wait`: a holder stalled on a
    /// keychain dialog must not hang an unattended run. Released on drop.
    /// The lock file is created `0600`, as `RefreshLock`'s is; one that
    /// v0.33.0 or v0.33.1 created at the umask's mode is narrowed.
    fn lock_key(&self) -> Result<File, CliError> {
        let path = self.dir.join(LOCK_FILE);
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options
            .open(&path)
            .map_err(|e| io_error("opening", &path, &e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if file
                .metadata()
                .is_ok_and(|m| m.permissions().mode() & 0o077 != 0)
            {
                let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
            }
        }
        let started = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::Error(e)) => return Err(io_error("locking", &path, &e)),
                Err(TryLockError::WouldBlock) => {
                    if started.elapsed() >= self.wait {
                        return Err(CliError::Upstream(format!(
                            "another process has held {} for over {:?}, making or removing the \
                             vault's key (a keychain prompt waiting for an answer keeps it there)",
                            path.display(),
                            self.wait
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }

    fn temp_files(&self) -> Result<Vec<PathBuf>, CliError> {
        let read = fs::read_dir(&self.dir).map_err(|e| io_error("listing", &self.dir, &e))?;
        Ok(read
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|x| x == "tmp"))
            .collect())
    }

    fn ask_for_key(&self) -> KeyRead {
        read_key_from(&*self.keys)
    }

    fn ensure_dir(&self) -> Result<(), CliError> {
        fs::create_dir_all(&self.dir).map_err(|e| io_error("creating", &self.dir, &e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))
                .map_err(|e| io_error("restricting", &self.dir, &e))?;
        }
        Ok(())
    }
}

fn given_up(caller: &Option<GivenUp>) {
    if let Some(caller) = caller {
        caller.now();
    }
}

/// `~/.config/<bin>/vault`.
pub fn default_dir(bin: &str) -> Result<PathBuf, CliError> {
    let home = crate::refresh_lock::home_from(|name| std::env::var_os(name)).ok_or_else(|| {
        CliError::Other("cannot locate the home directory for the vault ($HOME unset)".into())
    })?;
    Ok(home.join(".config").join(bin).join("vault"))
}

/// The names in `entries` that decrypt with `key`, and the files that do not.
fn list_with(key: &Key, entries: &[PathBuf]) -> Result<Listing, CliError> {
    let mut listing = Listing::default();
    for path in entries {
        let sealed = fs::read(path).map_err(|e| io_error("reading", path, &e))?;
        match open(key, &file_stem(path), &sealed) {
            Some(plain) => listing.names.push(plain.name),
            None => listing.unreadable.push(path.clone()),
        }
    }
    listing.names.sort();
    listing.unreadable.sort();
    Ok(listing)
}

fn seal(key: &Key, stem: &str, plain: &[u8]) -> Result<Vec<u8>, CliError> {
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce)
        .map_err(|e| CliError::Other(format!("drawing a nonce from the system: {e}")))?;
    let cipher = XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(key.as_ref()));
    let sealed = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: plain,
                aad: stem.as_bytes(),
            },
        )
        .map_err(|_| CliError::Other("sealing a vault entry failed".into()))?;
    let mut out = Vec::with_capacity(MAGIC.len() + NONCE_LEN + sealed.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

fn open(key: &Key, stem: &str, sealed: &[u8]) -> Option<Plain> {
    let body = sealed.strip_prefix(MAGIC.as_slice())?;
    if body.len() < NONCE_LEN {
        return None;
    }
    let (nonce, ciphertext) = body.split_at(NONCE_LEN);
    let cipher = XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(key.as_ref()));
    let plain = Zeroizing::new(
        cipher
            .decrypt(
                XNonce::from_slice(nonce),
                Payload {
                    msg: ciphertext,
                    aad: stem.as_bytes(),
                },
            )
            .ok()?,
    );
    serde_json::from_slice(&plain).ok()
}

/// Through the family's one owner-only writer: a `0600` temporary file,
/// synced, renamed over `path`, the directory synced.
fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    private_file::write(path, bytes, Replace::Always).map_err(|e| io_error("writing", path, &e))
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str, out: &mut [u8]) -> Option<()> {
    if text.len() != out.len() * 2 {
        return None;
    }
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(())
}

fn io_error(doing: &str, path: &Path, e: &std::io::Error) -> CliError {
    CliError::Other(format!("{doing} {}: {e}", path.display()))
}

fn unreadable(path: &Path) -> CliError {
    CliError::Other(format!(
        "the vault entry {} does not decrypt with this vault's key",
        path.display()
    ))
    .because(Reason::CredentialUnreadable)
    .with_remedy(REMEDY_DELETE_ENTRY)
}

/// The vault's key as `keys` holds it, or `None` when it holds none.
fn read_key_from(keys: &dyn KeyStore) -> KeyRead {
    keys.get(KEY_ACCOUNT)
        .map_err(key_failure)?
        .map(|item| parse_key(&item))
        .transpose()
}

/// A read of the key item that failed: an item that does not read is no key, and
/// anything else means that the key was not given.
fn key_failure(e: CliError) -> CliError {
    match e.reason() {
        Some(Reason::CredentialUnreadable) => bad_key(),
        _ => key::not_read(e),
    }
}

/// The key a key item holds.
fn parse_key(item: &Secret) -> Result<Key, CliError> {
    let item: KeyItem = serde_json::from_str(item.expose()).map_err(|_| bad_key())?;
    if item.format != KEY_FORMAT {
        return Err(bad_key());
    }
    let mut key: Key = Zeroizing::new([0u8; 32]);
    unhex(&item.key, key.as_mut()).ok_or_else(bad_key)?;
    Ok(key)
}

/// The error of an entry that decrypts and is not what the CLI stores.
pub(crate) fn damaged() -> CliError {
    CliError::Other("what is stored does not read".into())
        .because(Reason::CredentialUnreadable)
        .with_remedy(REMEDY_DELETE_ENTRY)
}

/// Whether `e`, of a read here, says that what is stored can never be read.
fn is_lost(e: &CliError) -> bool {
    matches!(e.reason(), Some(r) if r == KEY_UNUSABLE || r == Reason::CredentialUnreadable)
}

/// What `keys` says of its reach; when it cannot say and it keeps its
/// items in the OS keychain (a CLI's wrapper around a [`CredentialStore`]
/// that does not forward [`KeyStore::reach`]), what `keychain` says. A
/// guard against removing what is stored must not pass for want of an
/// answer.
fn reach_of(keys: &dyn KeyStore, keychain: impl FnOnce() -> Reach) -> Reach {
    match keys.reach() {
        Reach::Unknown if keys.keychain_service().is_some() => keychain(),
        known => known,
    }
}

fn key_lost(dir: &Path) -> CliError {
    lost(&format!("the vault at {}", dir.display()))
}

fn lost(vault: &str) -> CliError {
    CliError::Keychain(format!(
        "{vault} has entries but its key ({KEY_ACCOUNT}) is not in the keychain"
    ))
    .because(KEY_UNUSABLE)
    .with_remedy(REMEDY_CLEAR)
}

/// Whether the entry `name`, under `storage`, is known not to be the
/// profile's: `pk-cli-drive`'s, or a sign-in another profile adopted.
pub(crate) fn spared(storage: &StorageName, name: &str) -> bool {
    is_library_entry(name) || storage.spared().iter().any(|s| s == name)
}

fn bad_key() -> CliError {
    CliError::Keychain(format!(
        "the keychain item {KEY_ACCOUNT} is not a vault key"
    ))
    .because(KEY_UNUSABLE)
    .with_remedy(REMEDY_CLEAR)
}

#[cfg(test)]
mod tests;
