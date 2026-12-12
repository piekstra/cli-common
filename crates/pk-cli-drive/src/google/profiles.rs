//! Drive profiles: one per Google account. What is not secret (the account
//! email verified at sign-in, the scopes granted, the client id) is in
//! `drive.json` beside the CLI's config; the OAuth client and the token set
//! are vault entries (`drive/<profile>/client`, `drive/<profile>/token`), so
//! the CLI's one keychain item covers every profile.

use std::path::{Path, PathBuf};

use pk_cli_auth::vault::Vault;
use pk_cli_config::profile::{ProfileName, Profiles};
use pk_cli_config::ConfigStore;
use pk_cli_core::CliError;
use serde::{Deserialize, Serialize};

/// What a Drive profile records about its account, none of it secret.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveProfile {
    /// The account's email, as Drive's `about` named it at sign-in. A later
    /// sign-in to another account is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The scopes Google granted at the last sign-in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    /// The OAuth client's id (not its secret).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// RFC 3339, the last sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_in_at: Option<String>,
}

/// A record as `profiles rename` writes it while it runs: the new name's,
/// marked with the old one until everything has moved.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Renaming {
    #[serde(flatten)]
    pub(crate) record: DriveProfile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) renaming_from: Option<ProfileName>,
}

/// A rename that was recorded and has not been finished. The two names hold
/// one sign-in, and no command but the same rename changes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unfinished {
    pub(crate) from: ProfileName,
    pub(crate) to: ProfileName,
}

impl Unfinished {
    /// The one `name` is part of, as either of its names.
    pub(crate) fn of(profiles: &Profiles, name: &ProfileName) -> Result<Option<Self>, CliError> {
        for to in profiles.names() {
            if let Some(from) = profiles.settings::<Renaming>(to)?.renaming_from {
                if to == name || from == *name {
                    return Ok(Some(Unfinished {
                        from,
                        to: to.clone(),
                    }));
                }
            }
        }
        Ok(None)
    }
}

/// The vault entry `name`'s client or token is in (`entry` is
/// [`client_entry`] or [`token_entry`]). During an unfinished rename both
/// names read and renew one copy: the old name's until it is deleted, then
/// the new name's. A rename copies from the old name and deletes there last,
/// so the copy used is always the newest, and a refresh token the provider
/// replaced is never left behind in the other.
pub(crate) fn holder(
    profiles: &Profiles,
    vault: &Vault,
    name: &ProfileName,
    entry: fn(&ProfileName) -> String,
) -> Result<String, CliError> {
    Ok(match Unfinished::of(profiles, name)? {
        Some(renaming) if vault.contains(&entry(&renaming.from))? => entry(&renaming.from),
        Some(renaming) => entry(&renaming.to),
        None => entry(name),
    })
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ProfileFile {
    #[serde(default)]
    profiles: Profiles,
}

/// The vault entry holding a profile's OAuth client.
pub fn client_entry(profile: &ProfileName) -> String {
    format!("drive/{profile}/client")
}

/// The vault entry holding a profile's token set.
pub fn token_entry(profile: &ProfileName) -> String {
    format!("drive/{profile}/token")
}

/// `drive.json`: the configured Drive profiles.
pub struct ProfileStore {
    path: PathBuf,
    /// The binary whose config directory holds the lock; `None` for a store
    /// at an explicit path, locked in that path's directory.
    bin: Option<String>,
}

impl ProfileStore {
    /// `${XDG_CONFIG_HOME:-~/.config}/<bin>/drive.json`.
    pub fn for_binary(bin: &str) -> Result<Self, CliError> {
        let config = ConfigStore::new(bin).path()?;
        let dir = config.parent().unwrap_or(Path::new("."));
        Ok(ProfileStore {
            path: dir.join("drive.json"),
            bin: Some(bin.to_string()),
        })
    }

    /// A store at an explicit path. [`ProfileStore::update`]'s lock goes in
    /// the same directory.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        ProfileStore {
            path: path.into(),
            bin: None,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn store(&self) -> ConfigStore {
        match &self.bin {
            Some(bin) => ConfigStore::new(bin).with_override(Some(self.path.clone())),
            None => {
                let dir = self
                    .path
                    .parent()
                    .filter(|dir| !dir.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                ConfigStore::new("unused")
                    .with_override(Some(self.path.clone()))
                    .with_lock_dir(dir)
            }
        }
    }

    pub fn load(&self) -> Result<Profiles, CliError> {
        Ok(self.store().load::<ProfileFile>()?.profiles)
    }

    pub fn save(&self, profiles: &Profiles) -> Result<(), CliError> {
        self.store().save(&ProfileFile {
            profiles: profiles.clone(),
        })
    }

    /// Change the profiles under the file's lock
    /// ([`ConfigStore::update`]): a sign-in recording its account and a
    /// `logout` of another profile at the same moment both land.
    pub fn update<R>(
        &self,
        change: impl FnOnce(&mut Profiles) -> Result<R, CliError>,
    ) -> Result<R, CliError> {
        self.store()
            .update(|file: &mut ProfileFile| change(&mut file.profiles))
    }

    /// `name`'s record; `None` when it is not configured.
    pub fn get(&self, name: &ProfileName) -> Result<Option<DriveProfile>, CliError> {
        let profiles = self.load()?;
        if !profiles.contains(name) {
            return Ok(None);
        }
        profiles.settings(name).map(Some)
    }

    /// Add or replace `name`'s record.
    pub fn put(&self, name: &ProfileName, profile: &DriveProfile) -> Result<(), CliError> {
        self.update(|profiles| {
            profiles.add(name.clone());
            profiles.set_settings(name, profile)
        })
    }

    /// Remove `name`; `false` when it was not there.
    pub fn remove(&self, name: &ProfileName) -> Result<bool, CliError> {
        self.update(|profiles| Ok(profiles.remove(name)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_round_trip_owner_only_and_names_key_the_vault() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ProfileStore::at(tmp.path().join("cfg/drive.json"));
        let name = ProfileName::parse("adult1").unwrap();
        assert_eq!(store.get(&name).unwrap(), None);
        let record = DriveProfile {
            account: Some("person@example.test".into()),
            scopes: vec!["https://www.googleapis.com/auth/drive.file".into()],
            client_id: Some("1-x.apps.googleusercontent.com".into()),
            signed_in_at: Some("2026-01-02T03:04:05Z".into()),
        };
        store.put(&name, &record).unwrap();
        assert_eq!(store.get(&name).unwrap(), Some(record));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(store.path())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(client_entry(&name), "drive/adult1/client");
        assert_eq!(token_entry(&name), "drive/adult1/token");
        assert!(store.remove(&name).unwrap());
        assert!(!store.remove(&name).unwrap());
        assert_eq!(store.get(&name).unwrap(), None);
    }
}
