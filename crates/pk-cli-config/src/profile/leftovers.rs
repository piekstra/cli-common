//! `profiles leftovers`: what is kept on this machine under storage names no
//! profile of this config has, and deleting it by storage name.
//!
//! Something is left behind when a config is made anew, when a removal is
//! interrupted at the wrong moment, or by an older release. No profile ever
//! finds it, so it does no harm but stay. Nothing deletes it unasked:
//! another `--config` may have a profile stored under that name, and this
//! command cannot see it.

use std::collections::BTreeMap;

use pk_cli_core::{confirm, output, CliError, CommonArgs};
use serde::{Deserialize, Serialize};

use super::command::ProfileHost;
use super::{ProfileName, Profiles, StorageName, LEGACY_KEY};

/// The `profiles leftovers` flags. The key's are `auth key`'s: listing a
/// vault's entries reads its key, which on macOS may raise a dialog, at most
/// one and never again.
#[derive(clap::Args, Debug, Default, Clone)]
pub struct LeftoversArgs {
    /// Delete what is kept under this storage name. Asks first.
    #[arg(long, value_name = "STORAGE_NAME")]
    pub delete: Option<String>,
    /// Delete without asking.
    #[arg(long, requires = "delete")]
    pub force: bool,
    /// Raise no keychain dialog: exit 3 if reading the key would need one.
    #[arg(long)]
    pub no_dialog: bool,
    /// Wait this long for the keychain dialog to be answered (default: until
    /// it is).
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
    /// Vault entries.
    pub entries: usize,
    pub browser_profile: bool,
}

/// What [`ProfileHost::leftovers`] finds, less what a profile of this config
/// has: the host names everything it keeps, and this drops the rest.
#[derive(Debug)]
pub struct Leftovers {
    /// What a profile uses, and which profile.
    used: BTreeMap<String, ProfileName>,
    found: BTreeMap<StorageName, (usize, bool)>,
    unreadable: usize,
}

impl Leftovers {
    /// What `profiles` use, which is never a leftover: their storage names,
    /// and the prefix of an adopted sign-in that is a vault entry. A profile
    /// whose storage name or adopted sign-in does not read is an error: what
    /// it keeps would look like a leftover.
    pub fn new(profiles: &Profiles) -> Result<Self, CliError> {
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
            found: BTreeMap::new(),
            unreadable: 0,
        })
    }

    /// A vault entry kept under `storage`.
    pub fn entry(&mut self, storage: StorageName) {
        if let Some(found) = self.found(storage) {
            found.0 += 1;
        }
    }

    /// A browser profile kept under `storage`.
    pub fn browser_profile(&mut self, storage: StorageName) {
        if let Some(found) = self.found(storage) {
            found.1 = true;
        }
    }

    /// Files in the vault that do not decrypt.
    pub fn unreadable(&mut self, files: usize) {
        self.unreadable += files;
    }

    fn found(&mut self, storage: StorageName) -> Option<&mut (usize, bool)> {
        (!self.used.contains_key(storage.as_str())).then(|| self.found.entry(storage).or_default())
    }

    pub fn list(&self) -> LeftoverList {
        LeftoverList {
            schema: LeftoverList::SCHEMA.to_string(),
            leftovers: self
                .found
                .iter()
                .map(|(storage_name, &(entries, browser_profile))| Leftover {
                    storage_name: storage_name.clone(),
                    entries,
                    browser_profile,
                })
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
    let Some(wanted) = &args.delete else {
        let list = look(args, host)?.list();
        if common.json {
            output::json(&serde_json::to_value(&list).map_err(super::command::encode)?);
            return Ok(());
        }
        for left in &list.leftovers {
            let browser = if left.browser_profile {
                ", a browser profile"
            } else {
                ""
            };
            println!("{}  {} stored{browser}", left.storage_name, left.entries);
        }
        if common.quiet {
            return Ok(());
        }
        if list.leftovers.is_empty() {
            eprintln!("found nothing that no profile of this config has");
        } else {
            eprintln!(
                "no profile of this config has these. Before deleting one with `{bin} profiles \
                 leftovers --delete <STORAGE_NAME>`: {SHARED}"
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
        &format!("deleting what is kept under `{storage}`"),
    )?;
    refuse_used(host, &storage)?;
    if !look(args, host)?.found.contains_key(&storage) {
        return Err(
            CliError::NotFound(format!("nothing is kept under `{storage}`"))
                .with_remedy(format!("`{bin} profiles leftovers` lists what is")),
        );
    }
    confirm::confirm(
        args.force,
        &format!("Delete what is kept under `{storage}`? This cannot be undone, and {SHARED}."),
    )?;
    // A person can take a while to answer.
    refuse_used(host, &storage)?;
    host.remove_leftover(&storage)?;
    output::emit(
        common.json,
        "profile-leftover-deleted",
        serde_json::json!({ "storage_name": storage }),
        |_| {
            if !common.quiet {
                eprintln!("deleted what was kept under `{storage}`");
            }
        },
    );
    Ok(())
}

fn look(args: &LeftoversArgs, host: &impl ProfileHost) -> Result<Leftovers, CliError> {
    let mut found = Leftovers::new(&host.load()?)?;
    host.leftovers(args, &mut found)?;
    Ok(found)
}

/// Refuse a storage name that a profile uses, by the config as it is now.
fn refuse_used(host: &impl ProfileHost, storage: &StorageName) -> Result<(), CliError> {
    match Leftovers::new(&host.load()?)?.used.get(storage.as_str()) {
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
