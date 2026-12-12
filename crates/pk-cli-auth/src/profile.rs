//! Where a profile's credential is kept (DESIGN.md §2.5).
//!
//! A profile signed in since profiles existed keeps its credential in the
//! CLI's [`Vault`] under `<profile>/<entry>`: one keychain item (the vault's
//! key) serves every profile, so adding a profile asks the keychain for
//! nothing new. A profile that adopted the sign-in the CLI kept before it
//! had profiles (`profiles adopt`) keeps reading that keychain item where it
//! always was, so its Always Allow grant carries over.
//!
//! ```ignore
//! let name = cli.profile.require(&config.profiles, BIN)?;
//! let slot = Slot::of(&config.profiles, &name, "session");
//! let session: Option<Session> = slot.get_json(&keychain, &vault)?;
//! ```

use pk_cli_config::profile::{ProfileName, Profiles};
use pk_cli_core::CliError;
use pk_cli_secrets::CredentialStore;
use serde::{de::DeserializeOwned, Serialize};

use crate::vault::Vault;

/// Where one profile's credential lives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Slot {
    /// The keychain item the CLI used before profiles, by account, in the
    /// CLI's own service (`piekstra.<bin>`).
    Keychain(String),
    /// The vault entry `<profile>/<entry>`.
    Vault(String),
}

impl Slot {
    /// The slot of `name`'s credential: the adopted keychain item when it
    /// owns one, else the vault entry `<name>/<entry>`.
    pub fn of(profiles: &Profiles, name: &ProfileName, entry: &str) -> Self {
        match profiles.legacy_credential(name) {
            Some(account) => Slot::Keychain(account.to_string()),
            None => Slot::Vault(format!("{name}/{entry}")),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn name(s: &str) -> ProfileName {
        ProfileName::parse(s).unwrap()
    }

    #[test]
    fn an_adopted_profile_reads_its_old_item_and_others_the_vault() {
        let mut p = Profiles::new();
        p.add(name("adult2"));
        p.adopt_legacy(name("adult1"), "credentials").unwrap();
        assert_eq!(
            Slot::of(&p, &name("adult1"), "session"),
            Slot::Keychain("credentials".into())
        );
        assert_eq!(
            Slot::of(&p, &name("adult2"), "session"),
            Slot::Vault("adult2/session".into())
        );
    }
}
