//! Where a profile's credential is kept (DESIGN.md §2.5).
//!
//! A profile signed in since profiles existed keeps its credential in the
//! CLI's [`Vault`] under `<storage name>/<entry>`: one keychain item (the vault's
//! key) serves every profile, so adding a profile asks the keychain for
//! nothing new. A profile that adopted the sign-in the CLI kept before it
//! had profiles (`profiles adopt`) keeps reading that keychain item where it
//! always was, so its Always Allow grant carries over.
//!
//! ```ignore
//! let name = cli.profile.require(&config.profiles, BIN)?;
//! let slot = Slot::of(&config.profiles, &name, "session")?;
//! let session: Option<Session> = slot.get_json(&keychain, &vault)?;
//! ```
//!
//! The storage name is not the profile's name once the profile was renamed,
//! and a new profile never has an earlier one's, so a key is never built
//! from a [`ProfileName`]. An entry [`Slot`] does not cover is
//! `profiles.stored(&name)?.storage().entry("<entry>")`.

use std::fmt;
use std::ops::Deref;
use std::time::Duration;

use pk_cli_config::profile::command::DropEntry;
use pk_cli_config::profile::leftovers::{Leftover, Leftovers, LeftoversArgs};
use pk_cli_config::profile::{is_library_entry, ProfileName, Profiles, StorageName, StoredProfile};
use pk_cli_core::{CliError, Reason};
use pk_cli_secrets::{CredentialStore, Secret};
use serde::{de::DeserializeOwned, Serialize};

use crate::refresh_lock::RefreshLock;
use crate::vault::{damaged, spared, Held, ProfileRemoval, QuietLoad, Vault};

/// Why [`SlotEntry::own`], [`Slot::get_json`] and [`Slot::set_json`] refuse an
/// entry that is the sign-in another profile adopted
/// ([`StoredProfile::adopter_of`] names it). The remedy says the way out in
/// words; a CLI matches this to give it in its own commands.
pub const ADOPTED_BY_ANOTHER_PROFILE: Reason = Reason::Provider("adopted_by_another_profile");

/// Where one profile's credential lives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Slot {
    /// The keychain item the CLI used before profiles, by account, in the
    /// CLI's own service (`piekstra.<bin>`).
    Keychain(String),
    /// The vault entry `<storage name>/<entry>`.
    Vault(SlotEntry),
}

/// The name of a [`Slot`]'s vault entry, which reads as a `&str`:
/// `vault.get(entry)`. A test makes one with `"work/session".into()`.
///
/// One that [`Slot::of`] or [`Slot::for_profile`] gives also knows whether
/// the entry is another's, so not the profile's to read, write or delete. A
/// CLI that calls the vault itself rather than `Slot` asks
/// [`own`](Self::own) for the name before it reads or writes, and
/// [`spared`](Self::spared) before it deletes. Two are equal when the names
/// are.
#[derive(Clone, Debug)]
pub struct SlotEntry {
    name: String,
    not_own: Option<NotOwn>,
}

/// Why a [`SlotEntry`] is not its profile's.
#[derive(Clone, Debug)]
struct NotOwn {
    profile: ProfileName,
    /// Who adopted it; `None` for `pk-cli-drive`'s.
    adopter: Option<ProfileName>,
}

impl SlotEntry {
    /// Whether [`Slot::delete`] leaves the entry: it is the sign-in another
    /// profile adopted ([`StorageName::spared`]), or `pk-cli-drive`'s
    /// ([`is_library_entry`]). A CLI that deletes by the name itself, with
    /// `Vault::delete`, must look at this first.
    pub fn spared(&self) -> bool {
        self.not_own.is_some()
    }

    /// The name, to read or write the entry: `vault.get(entry.own()?)`. Exit
    /// 1 for one that is another's ([`spared`](Self::spared)). For one another
    /// profile adopted ([`ADOPTED_BY_ANOTHER_PROFILE`]) it names both
    /// profiles and the way out: never an answer that reads as signed out,
    /// since signing in would then replace the other account's sign-in.
    pub fn own(&self) -> Result<&str, CliError> {
        let Some(NotOwn { profile, adopter }) = &self.not_own else {
            return Ok(&self.name);
        };
        let name = &self.name;
        let Some(adopter) = adopter else {
            return Err(CliError::Other(format!(
                "the vault entry `{name}` is a Drive sign-in, not profile `{profile}`'s"
            )));
        };
        Err(CliError::Other(format!(
            "profile `{profile}` has no sign-in of its own: the vault entry `{name}` is the one \
             profile `{adopter}` adopted, and was not used"
        ))
        .because(ADOPTED_BY_ANOTHER_PROFILE)
        .with_remedy(format!(
            "for that account use profile `{adopter}`. For another, remove profile `{profile}`, \
             which leaves `{adopter}`'s sign-in and deletes the rest kept for `{profile}`, then \
             add a profile under a new name and sign it in. If the removal is refused, do what \
             its error says first"
        )))
    }
}

impl Deref for SlotEntry {
    type Target = str;

    fn deref(&self) -> &str {
        &self.name
    }
}

impl fmt::Display for SlotEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

impl From<String> for SlotEntry {
    fn from(name: String) -> Self {
        Self {
            name,
            not_own: None,
        }
    }
}

impl From<&str> for SlotEntry {
    fn from(name: &str) -> Self {
        name.to_string().into()
    }
}

impl PartialEq for SlotEntry {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for SlotEntry {}

impl Slot {
    /// The slot of `name`'s credential: the adopted keychain item when it
    /// owns one, else the vault entry `<storage name>/<entry>`. Its errors are
    /// [`Profiles::stored`]'s: exit 2 for a `name` that is not configured in
    /// `profiles`, as after a removal, and exit 1 for a recorded storage name
    /// that is damaged or another profile's. Neither reads as signed out, and
    /// neither gives a slot to write to.
    pub fn of(profiles: &Profiles, name: &ProfileName, entry: &str) -> Result<Self, CliError> {
        Ok(Self::for_profile(&profiles.stored(name)?, entry))
    }

    /// [`Slot::of`] for a profile already read. What a sign-in or a renewal
    /// got is written to it through [`store_signin`] or [`store_renewal`].
    pub fn for_profile(stored: &StoredProfile, entry: &str) -> Self {
        match stored.legacy_credential() {
            Some(account) => Slot::Keychain(account.to_string()),
            None => {
                let name = stored.storage().entry(entry);
                let not_own = spared(stored.storage(), &name).then(|| NotOwn {
                    profile: stored.name().clone(),
                    adopter: stored.adopter_of(&name).cloned(),
                });
                Slot::Vault(SlotEntry { name, not_own })
            }
        }
    }

    /// The credential; `None` when signed out. A vault entry that is the
    /// sign-in another profile adopted is exit 1, naming both
    /// ([`SlotEntry::own`]), here and in [`set_json`](Self::set_json).
    pub fn get_json<T: DeserializeOwned>(
        &self,
        keychain: &CredentialStore,
        vault: &Vault,
    ) -> Result<Option<T>, CliError> {
        match self {
            Slot::Keychain(account) => keychain.get_json(account),
            Slot::Vault(entry) => vault.get_json(entry.own()?),
        }
    }

    /// The credential as nothing, held or lost ([`Held`], [`Vault::held`]), for
    /// a logout, a removal or a new sign-in. An error means the keychain did not
    /// give it and nothing is lost, or that the entry is another profile's
    /// ([`SlotEntry::own`]).
    pub fn held_json<T: DeserializeOwned>(
        &self,
        keychain: &CredentialStore,
        vault: &Vault,
    ) -> Result<Held<T>, CliError> {
        match self {
            Slot::Vault(entry) => vault.held_json(entry.own()?),
            Slot::Keychain(account) => held_item(keychain.get(account)),
        }
    }

    pub fn set_json<T: Serialize>(
        &self,
        keychain: &CredentialStore,
        vault: &Vault,
        value: &T,
    ) -> Result<(), CliError> {
        match self {
            Slot::Keychain(account) => keychain.set_json(account, value),
            Slot::Vault(entry) => vault.put_json(entry.own()?, value),
        }
    }

    /// Remove the credential. `true` when one was there.
    ///
    /// A vault entry that is another profile's adopted sign-in is left, and
    /// the answer is `false` ([`SlotEntry::spared`]).
    pub fn delete(&self, keychain: &CredentialStore, vault: &Vault) -> Result<bool, CliError> {
        match self {
            Slot::Keychain(account) => keychain.delete(account),
            Slot::Vault(entry) if entry.spared() => Ok(false),
            Slot::Vault(entry) => vault.delete(entry),
        }
    }
}

/// What a read of a keychain item says of the JSON in it. An item that is no text,
/// or that Windows keeps in parts of which one is missing, is as lost as one that
/// does not parse.
fn held_item<T: DeserializeOwned>(
    read: Result<Option<Secret>, CliError>,
) -> Result<Held<T>, CliError> {
    Ok(match read {
        Ok(None) => Held::Nothing,
        Ok(Some(item)) => match serde_json::from_str(item.expose()) {
            Ok(held) => Held::Is(held),
            Err(_) => Held::Lost(damaged()),
        },
        Err(e) if e.reason() == Some(Reason::CredentialUnreadable) => Held::Lost(e),
        Err(e) => return Err(e),
    })
}

/// Store what `signed_in`'s sign-in got, under `lock`, only while the
/// profile it started for is still there: `load` reads the profiles as
/// they are once the lock is held, and one removed meanwhile, even if added
/// again, is an error (exit 1) with nothing stored. `store` is given the name
/// the profile has now, for its messages and its settings; a rename
/// meanwhile does not move what it stores.
///
/// Read `signed_in` ([`Profiles::stored`]) before the sign-in starts. The
/// lock and its messages are [`RefreshLock::store_signin`]'s.
///
/// For a sign-in only. A renewal holds the lock already
/// ([`RefreshLock::renew`]), and the lock is not reentrant: called in there,
/// this waits on its own holder and loses the renewed session. A renewal
/// stores with [`store_renewal`].
pub fn store_signin<T>(
    lock: &RefreshLock,
    load: impl FnOnce() -> Result<Profiles, CliError>,
    signed_in: &StoredProfile,
    store: impl FnOnce(&ProfileName) -> Result<T, CliError>,
) -> Result<T, CliError> {
    lock.store_signin(|| store(&load()?.holder(signed_in)?))
}

/// [`store_signin`] for a CLI that can end a session at its provider: a session
/// that could not be stored is live there and known to nobody, so `on_lost` ends
/// it, with the lock released. It answers whether the provider confirmed that, and
/// the error says which. `store` must have stored nothing when it fails.
pub fn store_signin_or_end<S, T>(
    lock: &RefreshLock,
    load: impl FnOnce() -> Result<Profiles, CliError>,
    signed_in: &StoredProfile,
    session: S,
    store: impl FnOnce(&ProfileName, &S) -> Result<T, CliError>,
    on_lost: impl FnOnce(&S) -> bool,
) -> Result<T, CliError> {
    store_signin(lock, load, signed_in, |name| store(name, &session)).map_err(|e| {
        e.with_note(match on_lost(&session) {
            true => "the new session was ended at the provider",
            false => {
                "the new session could not be ended at the provider, so it may still be live there"
            }
        })
    })
}

/// [`store_signin`] for a renewal's write-back, inside the `grant` of
/// [`RefreshLock::renew`], which holds the lock: the same check, and the lock
/// not taken again. `renewing` is the profile as the command read it
/// ([`Profiles::stored`]).
///
/// ```ignore
/// lock.renew(Renewing::For(&same_account), read, due, |latest| {
///     let fresh = post_grant(&latest)?;
///     store_renewal(load, &profile, |_| slot.set_json(&keychain, &vault, &fresh))?;
///     Ok(fresh)
/// })
/// ```
pub fn store_renewal<T>(
    load: impl FnOnce() -> Result<Profiles, CliError>,
    renewing: &StoredProfile,
    store: impl FnOnce(&ProfileName) -> Result<T, CliError>,
) -> Result<T, CliError> {
    store(&load()?.holder(renewing)?)
}

/// `auth login --browser` for `signed_in`: `capture` opens the browser on the
/// profile's browser profile and reads the session, and `store` stores it as
/// [`store_signin`] does. `profiles remove` can run while this waits for the
/// lock or for the person, and a browser profile made after the removal
/// deleted its own would stay, with the provider's session in it, under a
/// storage name no profile has. So this
///
/// - waits for the lock ([`RefreshLock::before_signin`]), then checks that the
///   profile is still there, before `capture`. Ask [`Vault::before_signin`]
///   before this, so that nobody signs in for a session that cannot be stored;
/// - runs `forget_browser` when the sign-in fails, or is refused, and the
///   profile is gone. One that fails with the profile still there keeps its
///   browser profile, and with it the remembered device.
///
/// The error is the sign-in's; a `forget_browser` that fails too is added to
/// it. [`remove_with_browser`] is the removal's half. With `pk-cli-browser`:
///
/// ```ignore
/// browser_signin(
///     &lock,
///     || Ok(config.load::<Config>()?.profiles),
///     &profile,
///     || read_session(Launch::new(BIN).profile_name(profile.storage())),
///     |_name, session| {
///         Slot::for_profile(&profile, "session").set_json(&keychain, &vault, &session)
///     },
///     |storage| pk_cli_browser::forget_named_profile(BIN, storage),
/// )?;
/// ```
pub fn browser_signin<S, T, E: Into<CliError>>(
    lock: &RefreshLock,
    load: impl Fn() -> Result<Profiles, CliError>,
    signed_in: &StoredProfile,
    capture: impl FnOnce() -> Result<S, CliError>,
    store: impl FnOnce(&ProfileName, S) -> Result<T, CliError>,
    forget_browser: impl FnOnce(&StorageName) -> Result<bool, E>,
) -> Result<T, CliError> {
    beside_a_removal(lock, &load, signed_in, forget_browser, || {
        let session = capture()?;
        store_signin(lock, &load, signed_in, |name| store(name, session))
    })
}

/// [`browser_signin`] for a CLI that can end a session at its provider: one that
/// could not be stored is ended as [`store_signin_or_end`] does it.
pub fn browser_signin_or_end<S, T, E: Into<CliError>>(
    lock: &RefreshLock,
    load: impl Fn() -> Result<Profiles, CliError>,
    signed_in: &StoredProfile,
    capture: impl FnOnce() -> Result<S, CliError>,
    store: impl FnOnce(&ProfileName, &S) -> Result<T, CliError>,
    forget_browser: impl FnOnce(&StorageName) -> Result<bool, E>,
    on_lost: impl FnOnce(&S) -> bool,
) -> Result<T, CliError> {
    beside_a_removal(lock, &load, signed_in, forget_browser, || {
        let session = capture()?;
        store_signin_or_end(lock, &load, signed_in, session, store, on_lost)
    })
}

/// `sign_in`, with the two checks of [`browser_signin`] around it.
fn beside_a_removal<T, E: Into<CliError>>(
    lock: &RefreshLock,
    load: &impl Fn() -> Result<Profiles, CliError>,
    signed_in: &StoredProfile,
    forget_browser: impl FnOnce(&StorageName) -> Result<bool, E>,
    sign_in: impl FnOnce() -> Result<T, CliError>,
) -> Result<T, CliError> {
    lock.before_signin()?;
    load()?.holder(signed_in)?;
    sign_in().map_err(|failed| {
        // A config that does not read does not say the profile is gone.
        if !load().is_ok_and(|now| now.holder(signed_in).is_err()) {
            return failed;
        }
        match forget_browser(signed_in.storage()) {
            Ok(_) => failed,
            Err(e) => failed.with_note(format_args!(
                "the browser profile of the removed profile is still on this machine and may hold \
                 its session: {}",
                e.into()
            )),
        }
    })
}

/// [`ProfileHost::remove_data`](pk_cli_config::profile::command::ProfileHost::remove_data)
/// for a CLI with `auth login --browser`: `check`, `forget_browser`, then
/// [`RefreshLock::forget_then`] with `delete`, which removes everything else
/// kept for `gone` (its vault entries with [`Vault::remove_owned`], which takes
/// its own adopted sign-in too), and `drop_entry`.
///
/// `check` is what stops the removal while everything is in place: the keychain
/// that would make `delete` fail once the browser profile is gone. Where
/// `delete` reads the vault's key ([`Vault::remove_owned`]) that is
/// `|| vault.read_key().map(drop)`; where it deletes by name
/// ([`Vault::remove_entries`]) it is `|| vault.reachable()`, which raises no
/// dialog. A CLI that ends the sign-in at its provider uses
/// [`SignOut`](crate::sign_out::SignOut) instead.
///
/// `forget_browser` comes next because it is the step that refuses (a
/// browser still open on the profile), with everything then left in place. It
/// runs again with the lock held, just before `drop_entry`, for a sign-in
/// that opened the browser in between; refused there, the profile stays
/// listed and the same command finishes it. It must not wait for the browser:
/// `pk_cli_browser::forget_named_profile` removes or refuses at once.
pub fn remove_with_browser<T, E: Into<CliError>>(
    lock: &RefreshLock,
    gone: &StoredProfile,
    check: impl FnOnce() -> Result<(), CliError>,
    forget_browser: impl Fn(&StorageName) -> Result<bool, E>,
    delete: impl Fn() -> Result<T, CliError>,
    drop_entry: DropEntry<'_>,
) -> Result<T, CliError> {
    check()?;
    forget_browser(gone.storage()).map_err(Into::into)?;
    lock.forget_then(delete, || {
        forget_browser(gone.storage()).map_err(Into::into)?;
        drop_entry()
    })
}

/// The vault's part of `profiles leftovers`: every entry `<storage name>/…`.
/// The entries another crate keeps beside profiles ([`is_library_entry`]:
/// `pk-cli-drive`'s) are left out, as is one with no `/` or whose first part
/// is no storage name (`_shared/…`).
///
/// `not_profiles` is the first part of the CLI's own entries that belong to
/// no profile, reserved in `found` ([`Leftovers::reserve`]). `&[]` in a CLI
/// that names them in `ProfileHost::reserved_names`, which also protects them
/// from `profiles remove`; one given here must be named there.
///
/// Reading the names needs the vault's key, so `args` is obeyed as `auth key`
/// obeys it: `--no-dialog` fails with exit 3 rather than ask, `--wait` bounds
/// the one read that may ask, and no read is tried twice. An empty vault
/// reads nothing that could ask.
pub fn vault_leftovers(
    vault: &Vault,
    args: &LeftoversArgs,
    not_profiles: &[&str],
    found: &mut Leftovers,
) -> Result<(), CliError> {
    for prefix in not_profiles {
        found.reserve(prefix);
    }
    let failure = if args.no_dialog {
        match vault.load_key_quietly()? {
            // Nothing is stored, which is all that is asked here.
            QuietLoad::EmptyLocked => None,
            // `auth key` may not be this CLI's, or may want a profile.
            asks @ (QuietLoad::NeedsPerson | QuietLoad::Unsupported) => asks.failure().map(|e| {
                e.with_remedy(format!(
                    "run `{}` at the screen without `--no-dialog`, and answer the keychain \
                         with Always Allow",
                    found.command()
                ))
            }),
            other => other.failure(),
        }
    } else if let Some(seconds) = args.wait {
        vault.load_key(Duration::from_secs(seconds))?.failure()
    } else {
        None
    };
    if let Some(failure) = failure {
        return Err(failure);
    }
    let listing = vault.list()?;
    let names = listing.names.iter().filter(|n| !is_library_entry(n));
    for (first, _) in names.filter_map(|n| n.split_once('/')) {
        if let Ok(storage) = StorageName::parse(first) {
            found.entry(storage);
        }
    }
    found.unreadable(listing.unreadable.len());
    Ok(())
}

/// The vault's part of `ProfileHost::remove_leftover`, inside
/// [`RefreshLock::forget`]: deletes the entries [`vault_leftovers`] counted.
/// With none counted it does not touch the vault, so a browser profile left
/// under a name the vault uses for something else (`drive`) goes alone.
pub fn remove_vault_leftover(vault: &Vault, left: &Leftover) -> Result<ProfileRemoval, CliError> {
    if left.entries == 0 {
        return Ok(ProfileRemoval::default());
    }
    vault.remove_profile(&left.storage_name)
}

#[cfg(test)]
mod tests;
