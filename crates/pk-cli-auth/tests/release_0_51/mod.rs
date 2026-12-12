//! cli-common v0.51.0's profile types (commit 053f8b4), copied as they were:
//! what an older release does with a config this one wrote. Never updated.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fmt;

use pk_cli_core::CliError;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

/// The longest profile name.
pub const MAX_LEN: usize = 32;

/// The setting that marks a profile as the owner of a sign-in kept from
/// before profiles, and holds where that credential is stored. A CLI's own
/// settings never use this name.
pub const LEGACY_KEY: &str = "legacy_credential";

/// A profile's name: 1 to [`MAX_LEN`] lowercase ASCII letters, digits, `-`
/// or `_`, starting with a letter or a digit. Lowercase only, so two names
/// never differ by case alone where a file system or a keychain folds it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct ProfileName(String);

impl ProfileName {
    /// Check `name`; anything else is exit 2, quoting it.
    pub fn parse(name: &str) -> Result<Self, CliError> {
        let ok = !name.is_empty()
            && name.len() <= MAX_LEN
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
            && name
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        if ok {
            Ok(Self(name.to_string()))
        } else {
            Err(CliError::Usage(format!(
                "`{}` is not a profile name: use 1 to {MAX_LEN} lowercase letters, digits, \
                 `-` or `_`, starting with a letter or a digit",
                name.escape_debug()
            )))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProfileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ProfileName {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let name = String::deserialize(d)?;
        ProfileName::parse(&name).map_err(|e| serde::de::Error::custom(e.to_string()))
    }
}

/// The configured profiles, name to the CLI's settings for it. Serialised as
/// an object, `{"adult1": {}, "adult2": {"org": "…"}}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Profiles(BTreeMap<ProfileName, Map<String, Value>>);

impl Profiles {
    pub fn new() -> Self {
        Self::default()
    }

    /// The names, sorted.
    pub fn names(&self) -> impl Iterator<Item = &ProfileName> {
        self.0.keys()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, name: &ProfileName) -> bool {
        self.0.contains_key(name)
    }

    /// Add `name` with no settings. `false` when it was there already, its
    /// settings kept.
    pub fn add(&mut self, name: ProfileName) -> bool {
        if self.0.contains_key(&name) {
            return false;
        }
        self.0.insert(name, Map::new());
        true
    }

    /// Remove `name` and its settings. `false` when it was not there. What
    /// the CLI keeps for the login (its sign-ins, its browser profile) is the
    /// CLI's to remove, before this.
    pub fn remove(&mut self, name: &ProfileName) -> bool {
        self.0.remove(name).is_some()
    }

    /// Rename `from` to `to`, keeping its settings. `from` must be
    /// configured and `to` must not be. What the CLI keeps under the name
    /// (vault entries, a browser profile) is the CLI's to move, before this;
    /// `rename_data` is where it does.
    pub fn rename(&mut self, from: &ProfileName, to: &ProfileName) -> Result<(), CliError> {
        if self.0.contains_key(to) {
            return Err(CliError::Usage(format!("profile `{to}` exists already")));
        }
        let Some(settings) = self.0.remove(from) else {
            return Err(unknown(from, self));
        };
        self.0.insert(to.clone(), settings);
        Ok(())
    }

    /// Add `name` as the owner of the sign-in this CLI kept before it had
    /// profiles, stored under `legacy` (the keychain account or vault entry
    /// it has always used). The credential is not moved or renamed, so its
    /// keychain grant carries over with no new Always Allow; the CLI reads
    /// [`Profiles::legacy_credential`] to find it. Only one profile may own
    /// it. `false` when `name` exists already.
    pub fn adopt_legacy(&mut self, name: ProfileName, legacy: &str) -> Result<bool, CliError> {
        if let Some(owner) = self.legacy_owner() {
            if owner != &name {
                return Err(CliError::Usage(format!(
                    "the sign-in kept from before profiles is profile `{owner}` already"
                )));
            }
            return Ok(false);
        }
        if self.0.contains_key(&name) {
            return Err(CliError::Usage(format!(
                "profile `{name}` exists already; adopt the earlier sign-in under a new name"
            )));
        }
        let mut settings = Map::new();
        settings.insert(LEGACY_KEY.into(), Value::String(legacy.to_string()));
        self.0.insert(name, settings);
        Ok(true)
    }

    /// Where `name`'s credential is kept when it is the sign-in adopted by
    /// [`Profiles::adopt_legacy`]; `None` for a profile signed in since,
    /// whose credential the CLI keys by its name.
    pub fn legacy_credential(&self, name: &ProfileName) -> Option<&str> {
        self.0.get(name)?.get(LEGACY_KEY)?.as_str()
    }

    /// The profile that adopted the earlier sign-in, if one did.
    pub fn legacy_owner(&self) -> Option<&ProfileName> {
        self.0
            .iter()
            .find(|(_, settings)| settings.contains_key(LEGACY_KEY))
            .map(|(name, _)| name)
    }

    /// `name`'s settings as `T`; `T::default()` when it has none. Settings
    /// that do not read as `T` are an error naming the profile. The
    /// adopted-credential pointer ([`LEGACY_KEY`]) is not part of them: it is
    /// left out here, so a `T` with `deny_unknown_fields` reads.
    pub fn settings<T: DeserializeOwned + Default>(
        &self,
        name: &ProfileName,
    ) -> Result<T, CliError> {
        let mut map = self.0.get(name).cloned().unwrap_or_default();
        map.remove(LEGACY_KEY);
        if map.is_empty() {
            return Ok(T::default());
        }
        serde_json::from_value(Value::Object(map)).map_err(|e| {
            CliError::Other(format!("the settings of profile `{name}` do not read: {e}"))
        })
    }

    /// Replace `name`'s settings; the profile must be configured. The
    /// adopted-credential pointer is kept whatever `settings` holds.
    pub fn set_settings<T: Serialize>(
        &mut self,
        name: &ProfileName,
        settings: &T,
    ) -> Result<(), CliError> {
        let Some(slot) = self.0.get_mut(name) else {
            return Err(unknown(name, self));
        };
        match serde_json::to_value(settings) {
            Ok(Value::Object(mut map)) => {
                // The adopted-credential pointer is the library's, not the
                // CLI's: it survives a CLI writing its own settings, and a
                // CLI cannot set it this way.
                map.remove(LEGACY_KEY);
                if let Some(pointer) = slot.get(LEGACY_KEY).cloned() {
                    map.insert(LEGACY_KEY.into(), pointer);
                }
                *slot = map;
                Ok(())
            }
            Ok(_) => Err(CliError::Other(
                "profile settings must serialise as a JSON object".into(),
            )),
            Err(e) => Err(CliError::Other(format!("encoding profile settings: {e}"))),
        }
    }
}

fn unknown(name: &ProfileName, _: &Profiles) -> CliError {
    CliError::Usage(format!("no profile `{name}`"))
}

/// `pk_cli_auth::profile::Slot::of`, as the vault entry or keychain account
/// it names.
pub fn slot(profiles: &Profiles, name: &ProfileName, entry: &str) -> String {
    match profiles.legacy_credential(name) {
        Some(account) => account.to_string(),
        None => format!("{name}/{entry}"),
    }
}
