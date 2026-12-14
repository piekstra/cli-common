//! Profiles: every account a CLI acts on is a named profile, and every
//! command that touches an account or its credentials names one.
//!
//! The family rule (DESIGN.md §2.5, 2026-12-11): there is no default
//! profile, no "current" profile, and no environment variable or config
//! value that picks one. A command that uses an account takes
//! `--profile <NAME>` ([`ProfileArg`]) and calls [`require`]; without the
//! flag it fails at once with a usage error (exit 2) that lists the
//! configured names and says how to pass one. A lone profile is never picked
//! for the caller. Commands that touch no account (`--help`, `--version`,
//! `info`, `profiles list`, `self-update`, `completions`) never ask.
//!
//! The configured profiles are [`Profiles`], a field of the CLI's own config
//! (`#[serde(default)] profiles: Profiles`), each with an object of
//! settings the CLI shapes. The `profiles` subcommand ([`command`]) lists,
//! adds, renames and removes them, and adopts a sign-in kept from before
//! profiles as a named one. `profiles list --json` is [`ProfileList`]
//! (`profile-list/v1`). Names are the owner's own (`adult1`) and stay in
//! local config.
//!
//! What a CLI keeps for a profile (vault entries, a browser profile, an
//! index) is keyed by the profile's [`StorageName`], never by its name:
//! [`Profiles::stored`] gives it. It does not change when the profile is
//! renamed, so a rename is one config write and moves nothing, and every
//! [`Profiles::add`] makes a new one, so a profile never finds what an
//! earlier one of that name left behind. A profile from before storage names
//! has none recorded, and then it is the profile's name.

pub mod command;
mod file;
mod flag;
pub mod leftovers;
mod pinned;
mod reserved;

pub(crate) use file::for_file;
pub use file::NEWER_KEY;
pub use flag::{DefaultHelp, FlagHelp, ProfileFlag};
pub use pinned::{Pinned, PROFILE_REMOVED};
pub use pk_cli_core::StorageName;
pub use reserved::is_library_entry;

use std::collections::BTreeMap;
use std::fmt;

use pk_cli_core::{CliError, Reason};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

/// The longest profile name.
pub const MAX_LEN: usize = 32;

/// The setting that marks a profile as the owner of a sign-in kept from
/// before profiles, and holds where that credential is stored. A CLI's own
/// settings never use this name.
pub const LEGACY_KEY: &str = "legacy_credential";

/// Where a profile's entry records its [`StorageName`], when that is not the
/// profile's name. Beside [`LEGACY_KEY`], and like it never among a CLI's
/// own settings.
pub const STORAGE_KEY: &str = "storage_name";

/// Why [`Profiles::adopt_legacy`] refuses a sign-in that is kept under
/// another profile's storage name. `profiles adopt` matches it to name the
/// CLI's own command in the remedy; so does a command of the CLI's own that
/// adopts.
pub const KEPT_UNDER_ANOTHER_PROFILE: Reason = Reason::Provider("kept_under_another_profile");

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
            ))
            .because(Reason::ProfileInvalid))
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

/// The global `--profile <NAME>` flag with the help every CLI can use.
/// A CLI whose sign-in command is not `auth login --profile <NAME>`, or that
/// has commands which read an account without this flag, says so in a
/// [`FlagHelp`] and flattens [`ProfileFlag`] with it.
pub type ProfileArg = ProfileFlag<DefaultHelp>;

/// The configured profiles, name to the CLI's settings for it. Serialised as
/// an object, `{"adult1": {}, "adult2": {"org": "…"}}`. In a config file,
/// and nowhere else, the object also holds [`NEWER_KEY`] while a profile
/// records a storage name.
#[derive(Clone, Debug, Default, PartialEq)]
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

    /// Add `name` with no settings and a new [`StorageName`], so it starts
    /// signed out whatever an earlier profile of that name left. `false` when
    /// it was there already, its settings and sign-in kept. Does not check for
    /// a reserved name: [`command::check_new_name`] does.
    ///
    /// # Panics
    /// When the operating system has no randomness to give, as
    /// `std::collections::HashMap` does.
    pub fn add(&mut self, name: ProfileName) -> bool {
        if self.0.contains_key(&name) {
            return false;
        }
        let mut entry = Map::new();
        record(&mut entry, &self.unused_storage(&name));
        self.0.insert(name, entry);
        true
    }

    /// [`Profiles::add`] for a store that keys what it keeps by the profile's
    /// name and never renames one (`pk-cli-drive`'s `drive.json`): records no
    /// storage name, so an older release still reads the file. Not for a
    /// CLI's own profiles, where a new one could find what an earlier one of
    /// that name left.
    pub fn add_keyed_by_name(&mut self, name: ProfileName) -> bool {
        if self.0.contains_key(&name) {
            return false;
        }
        self.0.insert(name, Map::new());
        true
    }

    /// `<name>.<16 hex digits>` from the OS random source. A `.` is in no
    /// profile name, so it is never the name a profile from before storage
    /// names is kept under. The name in front is for a person reading the
    /// file, and stays the one the profile was added with.
    fn unused_storage(&self, name: &ProfileName) -> StorageName {
        loop {
            let mut raw = [0u8; 8];
            getrandom::fill(&mut raw).expect("the operating system gave no random bytes");
            let drawn = format!("{name}.{:016x}", u64::from_be_bytes(raw));
            if !self.0.iter().any(|(n, e)| kept_under(n, e) == Some(&drawn)) {
                return StorageName::parse(&drawn).expect("a profile name, a dot and hex digits");
            }
        }
    }

    /// `name` with where what it keeps is stored: what a command that reads,
    /// writes or deletes any of it works from, and what it checks again with
    /// [`Profiles::holder`] before it stores. A `name` that is not configured
    /// is exit 2. A recorded storage name that is not one, or that another
    /// profile has too (a file edited by hand), is exit 1: guessing could
    /// open another account.
    pub fn stored(&self, name: &ProfileName) -> Result<StoredProfile, CliError> {
        let Some(entry) = self.0.get(name) else {
            return Err(unknown(name, self));
        };
        let storage = kept_under(name, entry)
            .and_then(|raw| StorageName::parse(raw).ok())
            .ok_or_else(|| {
                CliError::Other(format!(
                    "profile `{name}` has a `{STORAGE_KEY}` in the config file that is not a \
                     storage name"
                ))
                .with_remedy(
                    "put back the value it had, or delete the profile's entry from the config file",
                )
            })?;
        if let Some((other, _)) = self
            .0
            .iter()
            .find(|(n, e)| *n != name && kept_under(n, e) == Some(storage.as_str()))
        {
            return Err(CliError::Other(format!(
                "profiles `{name}` and `{other}` are both stored as `{storage}` in the config \
                 file, so which account is meant is unknown"
            ))
            .with_remedy("delete the entry that was added by hand from the config file"));
        }
        let adopted: Vec<(ProfileName, String)> = self
            .adopted_under(name, &storage)
            .map(|(other, entry)| (other.clone(), entry.to_string()))
            .collect();
        Ok(StoredProfile {
            name: name.clone(),
            storage: storage.sparing(adopted.iter().map(|(_, entry)| entry.clone())),
            legacy: self.legacy_credential(name).map(str::to_string),
            adopted,
        })
    }

    /// Each profile but `name` whose adopted sign-in is kept under `storage`,
    /// and that vault entry. `name`'s own data is there too, so deleting all of it
    /// would sign the other one out ([`StorageName::spared`]).
    fn adopted_under<'a>(
        &'a self,
        name: &'a ProfileName,
        storage: &StorageName,
    ) -> impl Iterator<Item = (&'a ProfileName, &'a str)> + use<'a> {
        let prefix = storage.entry("");
        self.names()
            .filter(move |other| *other != name)
            .filter_map(|other| Some((other, self.legacy_credential(other)?)))
            .filter(move |(_, entry)| entry.starts_with(&prefix))
    }

    /// The name `stored`'s profile has now, or an error (exit 1) when it was
    /// removed since it was read, even if a profile of that name was added
    /// again. Call it under the lock a sign-in or a renewal stores with, on
    /// the profiles as they are then. A rename meanwhile is no obstacle: the
    /// storage name is the same, and the sign-in is the renamed profile's.
    pub fn holder(&self, stored: &StoredProfile) -> Result<ProfileName, CliError> {
        self.0
            .iter()
            .find(|(n, e)| kept_under(n, e) == Some(stored.storage.as_str()))
            .map(|(n, _)| n.clone())
            .ok_or_else(|| {
                CliError::Other(format!(
                    "profile `{}` was removed while this command ran; its sign-in was not stored",
                    stored.name
                ))
                .with_remedy("add the profile and sign it in again if it is still wanted")
            })
    }

    /// Whether any profile records a storage name.
    fn records_storage(&self) -> bool {
        self.0.values().any(|e| e.contains_key(STORAGE_KEY))
    }

    /// Remove `name` and its settings. `false` when it was not there. What
    /// the CLI keeps for the login (its sign-ins, its browser profile) is the
    /// CLI's to remove, before this.
    pub fn remove(&mut self, name: &ProfileName) -> bool {
        self.0.remove(name).is_some()
    }

    /// Rename `from` to `to`. `from` must be configured and `to` must not be.
    /// The entry moves with its settings and records the storage name it
    /// has, so what the CLI keeps for the profile stays where it is.
    pub fn rename(&mut self, from: &ProfileName, to: &ProfileName) -> Result<(), CliError> {
        if self.0.contains_key(to) {
            return Err(CliError::Usage(format!("profile `{to}` exists already")));
        }
        let storage = self.stored(from)?.storage;
        let mut entry = self.0.remove(from).unwrap_or_default();
        entry.shift_remove(STORAGE_KEY);
        if storage.as_str() != to.as_str() {
            record(&mut entry, &storage);
        }
        self.0.insert(to.clone(), entry);
        Ok(())
    }

    /// Add `name` as the owner of the sign-in this CLI kept before it had
    /// profiles, stored under `legacy` (the keychain account or vault entry
    /// it has always used). The credential is not moved or renamed, so its
    /// keychain grant carries over with no new Always Allow; the CLI reads
    /// [`Profiles::legacy_credential`] to find it. Only one profile may own
    /// it. `false` when `name` adopted it already.
    ///
    /// Exit 2 ([`KEPT_UNDER_ANOTHER_PROFILE`]), with nothing changed, for
    /// a vault entry under another profile's storage name (`work/session`,
    /// and a profile stored as `work`): the two would share one sign-in. Call it inside the config's
    /// locked update, as `profiles adopt` does. That profile is configured
    /// until `profiles remove` has deleted what it keeps, so nothing is
    /// adopted from under a removal that is running.
    pub fn adopt_legacy(&mut self, name: ProfileName, legacy: &str) -> Result<bool, CliError> {
        if let Some(owner) = self.legacy_owner() {
            if owner != &name {
                return Err(CliError::Usage(format!(
                    "the sign-in or data kept from before profiles is profile `{owner}` already"
                )));
            }
            return Ok(false);
        }
        if self.0.contains_key(&name) {
            return Err(CliError::Usage(format!(
                "profile `{name}` exists already; adopt the earlier sign-in or data under a new name"
            )));
        }
        if let Some((first, _)) = legacy.split_once('/') {
            for other in self.names() {
                // One that does not read could be stored there: its error.
                if self.stored(other)?.storage.as_str() == first {
                    return Err(CliError::Usage(format!(
                        "the earlier sign-in or data `{legacy}` is kept under profile `{other}`, so \
                         profile `{name}` cannot adopt it; nothing was changed"
                    ))
                    .because(KEPT_UNDER_ANOTHER_PROFILE)
                    .with_remedy(format!(
                        "use profile `{other}` if the sign-in or data is its own; for another account, \
                         add profile `{name}` instead of adopting, and sign it in"
                    )));
                }
            }
        }
        let mut settings = Map::new();
        settings.insert(LEGACY_KEY.into(), Value::String(legacy.to_string()));
        // What the profile keeps besides that credential (a browser profile,
        // an upload ledger) is stored like any new profile's.
        record(&mut settings, &self.unused_storage(&name));
        self.0.insert(name, settings);
        Ok(true)
    }

    /// Where `name`'s credential is kept when it is the sign-in adopted by
    /// [`Profiles::adopt_legacy`]; `None` for a profile signed in since,
    /// whose credential the CLI keys by its storage name.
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
    /// adopted-credential pointer ([`LEGACY_KEY`]) and the storage name
    /// ([`STORAGE_KEY`]) are not part of them: they are left out here, so a
    /// `T` with `deny_unknown_fields` reads.
    pub fn settings<T: DeserializeOwned + Default>(
        &self,
        name: &ProfileName,
    ) -> Result<T, CliError> {
        let mut map = self.0.get(name).cloned().unwrap_or_default();
        for key in OURS {
            map.shift_remove(key);
        }
        if map.is_empty() {
            return Ok(T::default());
        }
        serde_json::from_value(Value::Object(map)).map_err(|e| {
            CliError::Other(format!("the settings of profile `{name}` do not read: {e}"))
        })
    }

    /// Replace `name`'s settings; the profile must be configured. The
    /// adopted-credential pointer and the storage name are kept whatever
    /// `settings` holds.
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
                // These are the library's, not the CLI's: they survive a CLI
                // writing its own settings, and a CLI cannot set them here.
                for key in OURS {
                    map.shift_remove(key);
                    if let Some(kept) = slot.get(key).cloned() {
                        map.insert(key.into(), kept);
                    }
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

    /// The `profiles list --json` document.
    pub fn list(&self) -> ProfileList {
        ProfileList {
            schema: ProfileList::SCHEMA.to_string(),
            profiles: self
                .names()
                .map(|name| ProfileEntry {
                    name: name.to_string(),
                })
                .collect(),
        }
    }

    fn joined(&self) -> String {
        self.names()
            .map(ProfileName::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The keys of a profile's entry that are the library's.
const OURS: [&str; 2] = [LEGACY_KEY, STORAGE_KEY];

/// What `entry` says `name` is kept under: what it records, else the name.
/// `None` for a recorded value that is no string.
fn kept_under<'a>(name: &'a ProfileName, entry: &'a Map<String, Value>) -> Option<&'a str> {
    match entry.get(STORAGE_KEY) {
        None => Some(name.as_str()),
        Some(recorded) => recorded.as_str(),
    }
}

/// Take the profile kept under `storage` out of each `profiles` object in `config`,
/// a config as JSON. Whether there was one.
pub(crate) fn forget_in(config: &mut Value, storage: &StorageName) -> bool {
    let mut found = false;
    match config {
        Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                if let ("profiles", Value::Object(profiles)) = (key.as_str(), &mut *value) {
                    let count = profiles.len();
                    profiles.retain(|name, entry| {
                        let recorded = entry.get(STORAGE_KEY).map(Value::as_str);
                        recorded.unwrap_or(Some(name)) != Some(storage.as_str())
                    });
                    found |= profiles.len() < count;
                } else {
                    found |= forget_in(value, storage);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                found |= forget_in(item, storage);
            }
        }
        _ => {}
    }
    found
}

fn record(entry: &mut Map<String, Value>, storage: &StorageName) {
    entry.insert(STORAGE_KEY.into(), Value::String(storage.to_string()));
}

/// A configured profile and where what it keeps is stored, as
/// [`Profiles::stored`] read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredProfile {
    name: ProfileName,
    storage: StorageName,
    legacy: Option<String>,
    /// [`Profiles::adopted_under`] its storage name.
    adopted: Vec<(ProfileName, String)>,
}

impl StoredProfile {
    /// The profile's name when it was read: for messages, never for a key.
    pub fn name(&self) -> &ProfileName {
        &self.name
    }

    /// What its vault entries, browser profile and indexes are keyed by.
    pub fn storage(&self) -> &StorageName {
        &self.storage
    }

    /// Where the sign-in it adopted is kept; [`Profiles::legacy_credential`].
    pub fn legacy_credential(&self) -> Option<&str> {
        self.legacy.as_deref()
    }

    /// The other profile that adopted the vault entry `entry`, kept under
    /// this one's storage name: this one must neither read, write nor delete
    /// it. Only a config from before v0.55.0 has such a pair, since
    /// [`Profiles::adopt_legacy`] refuses to make one. `pk_cli_auth`'s `Slot`
    /// checks it.
    pub fn adopter_of(&self, entry: &str) -> Option<&ProfileName> {
        self.adopted
            .iter()
            .find(|(_, adopted)| adopted == entry)
            .map(|(other, _)| other)
    }
}

/// The profile a command runs as: `given` (the CLI's `--profile`), which
/// must name a configured profile. There is no fallback of any kind: no
/// environment variable, no config value, and a lone profile is never
/// picked. Missing (or empty) is exit 2 saying the command needs
/// `--profile <NAME>`, listing the configured names, or, with none, naming
/// `<bin> profiles add <NAME>` and `<bin> profiles adopt <NAME>`; malformed or unknown is exit 2 too.
pub fn require(
    given: Option<&str>,
    configured: &Profiles,
    bin: &str,
) -> Result<ProfileName, CliError> {
    require_as(given, configured, bin, true)
}

/// [`require`], for a CLI that had profiles from its first release: it has
/// no earlier sign-in, so the remedies never name `profiles adopt`. Its
/// `profiles` subcommand is [`command::ProfilesWithoutAdopt`].
pub fn require_without_adopt(
    given: Option<&str>,
    configured: &Profiles,
    bin: &str,
) -> Result<ProfileName, CliError> {
    require_as(given, configured, bin, false)
}

fn require_as(
    given: Option<&str>,
    configured: &Profiles,
    bin: &str,
    adopts: bool,
) -> Result<ProfileName, CliError> {
    let Some(raw) = given.filter(|g| !g.is_empty()) else {
        return Err(missing(configured, bin, adopts));
    };
    let name = ProfileName::parse(raw)?;
    if !configured.contains(&name) {
        let mut remedy = format!("add it with `{bin} profiles add {name}`");
        if configured.is_empty() && adopts {
            remedy.push_str(&adopt_hint(bin, name.as_str()));
        }
        return Err(unknown(&name, configured).with_remedy(remedy));
    }
    // Nothing runs as a profile whose storage the config leaves in doubt.
    configured.stored(&name)?;
    Ok(name)
}

/// How to get a first profile. Right after an upgrade there is none, and the
/// sign-in from before profiles is still there: `profiles add` alone would
/// leave it, and whatever the CLI keeps with it, behind unused.
fn first_profile(bin: &str, adopts: bool) -> String {
    let adopt = if adopts {
        adopt_hint(bin, "<NAME>")
    } else {
        String::new()
    };
    format!("add one with `{bin} profiles add <NAME>`{adopt}")
}

fn adopt_hint(bin: &str, name: &str) -> String {
    format!(
        ", or, if {bin} kept a sign-in or data before it had profiles, keep it with \
         `{bin} profiles adopt {name}`"
    )
}

fn missing(configured: &Profiles, bin: &str, adopts: bool) -> CliError {
    let base = "this command acts on an account and needs `--profile <NAME>`; \
                there is no default profile";
    if configured.is_empty() {
        CliError::Usage(format!("{base}; no profile is configured"))
            .because(Reason::ProfileRequired)
            .with_remedy(first_profile(bin, adopts))
    } else {
        CliError::Usage(format!("{base}; profiles: {}", configured.joined()))
            .because(Reason::ProfileRequired)
            .with_remedy(format!("pass one, e.g. `{bin} --profile <NAME> …`"))
    }
}

/// [`require`], for a CLI that used to read `env_var` (`<PREFIX>_PROFILE`)
/// as a fallback. The variable is no longer read: when it is set and
/// `--profile` is not, this fails with exit 2 naming the variable and the
/// flag to pass instead, so a script that relied on it learns why at once
/// rather than acting on nothing.
#[deprecated(
    since = "0.48.0",
    note = "a profile comes from --profile only; call `require` (or `ProfileArg::require`)"
)]
pub fn resolve(
    given: Option<&str>,
    env_var: &str,
    configured: &Profiles,
    bin: &str,
) -> Result<ProfileName, CliError> {
    let from_env = std::env::var(env_var).ok().filter(|v| !v.is_empty());
    #[allow(deprecated)]
    resolve_from(given, from_env.as_deref(), env_var, configured, bin)
}

/// [`resolve`] with the environment's value passed in, for a test.
#[deprecated(
    since = "0.48.0",
    note = "a profile comes from --profile only; call `require`"
)]
pub fn resolve_from(
    given: Option<&str>,
    from_env: Option<&str>,
    env_var: &str,
    configured: &Profiles,
    bin: &str,
) -> Result<ProfileName, CliError> {
    match (given.filter(|g| !g.is_empty()), from_env) {
        (None, Some(value)) => Err(CliError::Usage(format!(
            "{env_var} is no longer read: a profile is named on the command line only"
        ))
        .because(Reason::ProfileRequired)
        .with_remedy(format!("pass `--profile {}` instead", value.escape_debug()))),
        (given, _) => require(given, configured, bin),
    }
}

fn unknown(name: &ProfileName, configured: &Profiles) -> CliError {
    let configured = match configured.is_empty() {
        true => "no profile is configured".to_string(),
        false => format!("configured: {}", configured.joined()),
    };
    CliError::Usage(format!("no profile `{name}`; {configured}")).because(Reason::ProfileUnknown)
}

/// `profiles list --json`. Fields are added within `/v1` only as optional
/// ones.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProfileList {
    pub schema: String,
    /// Sorted by name.
    pub profiles: Vec<ProfileEntry>,
}

impl ProfileList {
    pub const SCHEMA: &'static str = "profile-list/v1";
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProfileEntry {
    pub name: String,
}

#[cfg(test)]
mod tests;
