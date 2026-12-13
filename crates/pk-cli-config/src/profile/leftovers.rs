//! `profiles leftovers`: what is kept on this machine under storage names no
//! profile of this config has, and removing it by storage name.
//!
//! Something is left behind when a config is made anew, when a removal is
//! interrupted at the wrong moment, or by an older release. No profile ever
//! finds it, so it does no harm but stay. Nothing removes it unasked:
//! another `--config` may have a profile stored under that name, and this
//! command cannot see it.

use std::collections::{BTreeMap, BTreeSet};

use pk_cli_core::{confirm, output, CliError, CommonArgs};
use serde::{Deserialize, Serialize};

use super::command::ProfileHost;
use super::{reserved, ProfileName, Profiles, StorageName, LEGACY_KEY};

/// The `profiles leftovers` flags. The key's are `auth key`'s: listing a
/// vault's entries reads its key, which on macOS may raise a dialog, at most
/// one and never again.
#[derive(clap::Args, Debug, Default, Clone)]
pub struct LeftoversArgs {
    /// Remove what is kept under this storage name. Asks first
    /// (profile-leftover-removed/v1).
    #[arg(long, value_name = "STORAGE_NAME")]
    pub remove: Option<String>,
    /// Remove without asking.
    #[arg(long, requires = "remove")]
    pub force: bool,
    /// Raise no keychain dialog: exit 3 if reading the key would need one.
    #[arg(long)]
    pub no_dialog: bool,
    /// Wait this long for the keychain dialog to be answered (default: at a
    /// terminal, until it is answered; without one, 60 s; `<PREFIX>_KEYCHAIN_WAIT`
    /// changes that).
    #[arg(
        long,
        value_name = "SECONDS",
        conflicts_with = "no_dialog",
        value_parser = clap::value_parser!(u64).range(1..)
    )]
    pub wait: Option<u64>,
}

/// `profiles leftovers --json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LeftoverList {
    pub schema: String,
    /// Sorted by storage name.
    pub leftovers: Vec<Leftover>,
    /// Files in the vault that do not decrypt, which name no profile.
    pub unreadable: usize,
}

impl LeftoverList {
    pub const SCHEMA: &'static str = "profile-leftovers/v1";
}

/// What is kept under one storage name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Leftover {
    pub storage_name: StorageName,
    /// Vault entries. None is counted under a name the vault uses for
    /// something else ([`Leftovers::reserve`]).
    pub entries: usize,
    pub browser_profile: bool,
    /// Files and indexes the CLI keeps under the storage name.
    pub files: usize,
}

impl Leftover {
    const COLUMNS: [&'static str; 4] = ["storage_name", "entries", "browser_profile", "files"];

    /// What is there, for the question before it is removed.
    fn what(&self) -> String {
        let count = |n: usize, one: &str, many: &str| match n {
            0 => None,
            1 => Some(format!("1 {one}")),
            n => Some(format!("{n} {many}")),
        };
        [
            count(self.entries, "vault entry", "vault entries"),
            self.browser_profile.then(|| "a browser profile".into()),
            count(self.files, "file", "files"),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ")
    }
}

/// `profiles leftovers --remove <STORAGE_NAME> --json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LeftoverRemoved {
    pub schema: String,
    pub storage_name: StorageName,
}

impl LeftoverRemoved {
    pub const SCHEMA: &'static str = "profile-leftover-removed/v1";

    fn new(storage_name: StorageName) -> Self {
        Self {
            schema: Self::SCHEMA.to_string(),
            storage_name,
        }
    }
}

/// What was found under one storage name.
#[derive(Debug, Default)]
struct Found {
    entries: usize,
    browser_profile: bool,
    files: usize,
}

/// What [`ProfileHost::leftovers`] finds, less what a profile of this config
/// has: the host names everything it keeps, and this drops the rest.
#[derive(Debug)]
pub struct Leftovers {
    /// What a profile uses, and which profile.
    used: BTreeMap<String, ProfileName>,
    /// What the vault uses for something that is no profile's.
    reserved: BTreeSet<String>,
    found: BTreeMap<StorageName, Found>,
    /// `<bin> profiles leftovers`.
    command: String,
    unreadable: usize,
}

impl Leftovers {
    /// What `profiles` use, which is never a leftover: their storage names,
    /// and the prefix of an adopted sign-in that is a vault entry. A profile
    /// whose storage name or adopted sign-in does not read is an error: what
    /// it keeps would look like a leftover. `bin` is
    /// [`ProfileHost::bin`], for remedies.
    pub fn new(bin: &str, profiles: &Profiles) -> Result<Self, CliError> {
        let mut used = BTreeMap::new();
        for (name, entry) in &profiles.0 {
            let stored = profiles.stored(name)?;
            if entry.contains_key(LEGACY_KEY) && stored.legacy_credential().is_none() {
                return Err(CliError::Other(format!(
                    "profile `{name}` has a `{LEGACY_KEY}` in the config file that does not read"
                ))
                .with_remedy("put back the value it had"));
            }
            if let Some((prefix, _)) = stored.legacy_credential().and_then(|a| a.split_once('/')) {
                used.insert(prefix.to_string(), name.clone());
            }
            used.insert(stored.storage().to_string(), name.clone());
        }
        Ok(Self {
            used,
            reserved: BTreeSet::new(),
            found: BTreeMap::new(),
            command: format!("{bin} profiles leftovers"),
            unreadable: 0,
        })
    }

    /// This command as the person types it, `<bin> profiles leftovers`.
    pub fn command(&self) -> &str {
        &self.command
    }

    /// The vault's entries under `prefix` are no profile's, though it could
    /// be a storage name: none is counted, so none is removed. A browser
    /// profile or a file under it is an earlier profile's and still listed.
    /// [`run`](super::command::run) has reserved
    /// [`ProfileHost::reserved_names`] already, and one reserved here must be
    /// among them, unless the library reserves it (`drive`).
    pub fn reserve(&mut self, prefix: &str) {
        self.reserved.insert(prefix.to_string());
    }

    /// A vault entry kept under `storage`.
    pub fn entry(&mut self, storage: StorageName) {
        if let Some(found) = self.found(storage) {
            found.entries += 1;
        }
    }

    /// A browser profile kept under `storage`.
    pub fn browser_profile(&mut self, storage: StorageName) {
        if let Some(found) = self.found(storage) {
            found.browser_profile = true;
        }
    }

    /// A file or an index kept under `storage`: call it once for each.
    pub fn file(&mut self, storage: StorageName) {
        if let Some(found) = self.found(storage) {
            found.files += 1;
        }
    }

    /// Files in the vault that do not decrypt.
    pub fn unreadable(&mut self, files: usize) {
        self.unreadable += files;
    }

    fn found(&mut self, storage: StorageName) -> Option<&mut Found> {
        (!self.used.contains_key(storage.as_str())).then(|| self.found.entry(storage).or_default())
    }

    pub fn list(&self) -> LeftoverList {
        LeftoverList {
            schema: LeftoverList::SCHEMA.to_string(),
            leftovers: self
                .found
                .iter()
                .map(|(storage_name, found)| Leftover {
                    storage_name: storage_name.clone(),
                    entries: match self.reserved.contains(storage_name.as_str()) {
                        true => 0,
                        false => found.entries,
                    },
                    browser_profile: found.browser_profile,
                    files: found.files,
                })
                .filter(|l| l.entries > 0 || l.browser_profile || l.files > 0)
                .collect(),
            unreadable: self.unreadable,
        }
    }
}

const SHARED: &str = "another --config of this CLI may have a profile stored under it, which this \
                      command cannot see";

pub(super) fn run(
    args: &LeftoversArgs,
    host: &impl ProfileHost,
    common: &CommonArgs,
) -> Result<(), CliError> {
    let bin = host.bin();
    let Some(wanted) = &args.remove else {
        let list = look(args, host)?.list();
        if common.json {
            output::json(&value(&list)?);
            return Ok(());
        }
        // An empty list prints no row, as every list does.
        if !list.leftovers.is_empty() {
            output::table(&rows(&list)?);
        }
        if common.quiet {
            return Ok(());
        }
        if list.leftovers.is_empty() {
            eprintln!("found nothing that no profile of this config has");
        } else {
            eprintln!(
                "no profile of this config has these. Before removing one with `{bin} profiles \
                 leftovers --remove <STORAGE_NAME>`: {SHARED}"
            );
        }
        if list.unreadable > 0 {
            eprintln!(
                "{} file(s) in the vault do not decrypt, so whose they are is unknown",
                list.unreadable
            );
        }
        return Ok(());
    };

    let storage = StorageName::parse(wanted)?;
    confirm::require_confirmable(
        args.force,
        common.interactive(),
        &format!("removing what is kept under `{storage}`"),
    )?;
    refuse_used(host, &storage)?;
    let left = look(args, host)?.list().leftovers;
    let Some(left) = left.into_iter().find(|l| l.storage_name == storage) else {
        return Err(
            CliError::NotFound(format!("nothing is kept under `{storage}`"))
                .with_remedy(format!("`{bin} profiles leftovers` lists what is")),
        );
    };
    confirm::confirm(args.force, &question(&left, host.ends_signins()))?;
    // A person can take a while to answer.
    refuse_used(host, &storage)?;
    host.remove_leftover(&left)
        .map_err(|e| host.leftovers_failure(e))?;
    if common.json {
        output::json(&value(&LeftoverRemoved::new(storage))?);
    } else if !common.quiet {
        eprintln!("removed what was kept under `{storage}`");
    }
    Ok(())
}

/// What a person is asked before `left` goes. `ends`:
/// [`ProfileHost::ends_signins`].
fn question(left: &Leftover, ends: bool) -> String {
    let shared = match ends {
        true => format!("{SHARED} and which would be signed out too"),
        false => SHARED.to_string(),
    };
    format!(
        "Remove what is kept under `{}` ({})? This cannot be undone, and {shared}.",
        left.storage_name,
        left.what()
    )
}

fn look(args: &LeftoversArgs, host: &impl ProfileHost) -> Result<Leftovers, CliError> {
    let mut found = Leftovers::new(host.bin(), &host.load()?)?;
    let own = host.reserved_names();
    for name in own {
        found.reserve(name);
    }
    host.leftovers(args, &mut found)
        .map_err(|e| host.leftovers_failure(e))?;
    // One left out of `reserved_names` is not protected from `profiles
    // remove`, so it fails the CLI's tests.
    debug_assert!(
        found
            .reserved
            .iter()
            .all(|r| reserved::is_library(r) || own.contains(&r.as_str())),
        "`leftovers` reserves {:?}; name each in `ProfileHost::reserved_names`",
        found.reserved
    );
    Ok(found)
}

fn value(v: &impl Serialize) -> Result<serde_json::Value, CliError> {
    serde_json::to_value(v).map_err(super::command::encode)
}

/// The text table's rows: the JSON's fields, in its order.
fn rows(list: &LeftoverList) -> Result<Vec<serde_json::Value>, CliError> {
    let items = list.leftovers.iter().map(value);
    Ok(output::table_view(
        &items.collect::<Result<Vec<_>, _>>()?,
        &Leftover::COLUMNS,
    ))
}

/// Refuse a storage name that a profile uses, by the config as it is now.
fn refuse_used(host: &impl ProfileHost, storage: &StorageName) -> Result<(), CliError> {
    match Leftovers::new(host.bin(), &host.load()?)?
        .used
        .get(storage.as_str())
    {
        None => Ok(()),
        Some(name) => Err(CliError::Usage(format!(
            "`{storage}` is where profile `{name}` is stored, not a leftover"
        ))
        .with_remedy(format!(
            "remove the profile with `{} profiles remove {name}`",
            host.bin()
        ))),
    }
}

#[cfg(test)]
mod tests;
