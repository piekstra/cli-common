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

use pk_cli_config::profile::{ProfileName, Profiles, StoredProfile};
use pk_cli_core::CliError;
use pk_cli_secrets::CredentialStore;
use serde::{de::DeserializeOwned, Serialize};

use crate::refresh_lock::RefreshLock;
use crate::vault::Vault;

/// Where one profile's credential lives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Slot {
    /// The keychain item the CLI used before profiles, by account, in the
    /// CLI's own service (`piekstra.<bin>`).
    Keychain(String),
    /// The vault entry `<storage name>/<entry>`.
    Vault(String),
}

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
            None => Slot::Vault(stored.storage().entry(entry)),
        }
    }

    pub fn get_json<T: DeserializeOwned>(
        &self,
        keychain: &CredentialStore,
        vault: &Vault,
    ) -> Result<Option<T>, CliError> {
        match self {
            Slot::Keychain(account) => keychain.get_json(account),
            Slot::Vault(entry) => vault.get_json(entry),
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
            Slot::Vault(entry) => vault.put_json(entry, value),
        }
    }

    /// Remove the credential. `true` when one was there.
    pub fn delete(&self, keychain: &CredentialStore, vault: &Vault) -> Result<bool, CliError> {
        match self {
            Slot::Keychain(account) => keychain.delete(account),
            Slot::Vault(entry) => vault.delete(entry),
        }
    }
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

/// [`store_signin`] for a renewal's write-back, inside the `grant` of
/// [`RefreshLock::renew`], which holds the lock: the same check, and the lock
/// not taken again. `renewing` is the profile as the command read it
/// ([`Profiles::stored`]).
///
/// ```ignore
/// lock.renew(read, due, |latest| {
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

#[cfg(test)]
mod tests;
