//! `auth reset`: every sign-in the CLI keeps on this machine, removed with the
//! vault's key (`auth-reset/v1`, DESIGN.md §2.5).
//!
//! For a key that is lost or damaged, when no entry reads and nothing can be
//! stored, and for handing a machine on. `auth logout` is for one profile;
//! this is for all of them, whichever `--config` they are of, since one vault
//! serves every config. It reads no key and raises no dialog.
//!
//! What it does not do has to be said as well: nothing is ended at the provider,
//! and what else the vault holds goes too. A vault can hold `pk-cli-drive`'s Google
//! sign-ins and a secret the CLI shares between profiles, so the question and the
//! document name both. A sign-in kept outside the vault, as the keychain item a
//! profile adopted, is the CLI's to remove ([`Reset::also`]).
//!
//! ```ignore
//! AuthCommand::Reset(args) => Reset::new(BIN, "the member site", &vault, &lock)
//!     .profiles(&|| Ok(config.load::<Config>()?.profiles))
//!     .shared("client/secret", "the app's client secret")
//!     .also("kept browser profiles", &forget_every_browser_profile)
//!     .count_as("sessions_removed")
//!     .run(&args, &common)?,
//! ```

use std::collections::BTreeSet;

use pk_cli_config::profile::leftovers::{Leftovers, LeftoversArgs};
use pk_cli_config::profile::{is_library_entry, Profiles};
use pk_cli_core::{confirm, output, CliError, CommonArgs};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::profile::vault_leftovers;
use crate::refresh_lock::RefreshLock;
use crate::vault::{QuietLoad, Vault};

/// The `auth reset` flags.
#[derive(clap::Args, Debug, Default, Clone)]
pub struct ResetArgs {
    /// Reset without asking.
    #[arg(long)]
    pub force: bool,
}

/// `auth reset --json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResetDone {
    pub schema: String,
    /// The vault's entries, all of them: sign-ins, Drive's and shared ones too.
    pub entries_removed: usize,
    /// How many of those no profile of this config had: another `--config`'s, or
    /// left over. Absent when the names could not be read without a dialog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entries_of_no_profile: Option<usize>,
    /// Google Drive sign-ins among them. Absent for a CLI with none, and when the
    /// names could not be read without a dialog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive_sign_ins_removed: Option<usize>,
    /// What went that no profile has, in words ([`Reset::shared`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_removed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<AlsoRemoved>,
    /// Always `false`: a session can still be live at the provider.
    pub ended_at_provider: bool,
    /// The fields the CLI adds ([`Reset::count_as`], [`Reset::also_as`]).
    #[serde(flatten)]
    pub own: Map<String, Value>,
}

impl ResetDone {
    pub const SCHEMA: &'static str = "auth-reset/v1";
}

/// What was removed beside the vault.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlsoRemoved {
    pub what: String,
    pub removed: usize,
}

/// Something beside the vault that goes with a reset. How many there were.
pub type RemoveAlso<'a> = &'a dyn Fn() -> Result<usize, CliError>;

struct Also<'a> {
    what: &'a str,
    field: Option<&'a str>,
    remove: RemoveAlso<'a>,
}

type Load<'a> = &'a dyn Fn() -> Result<Profiles, CliError>;

/// `auth reset` of one CLI. See the [module docs](self).
pub struct Reset<'a> {
    bin: &'a str,
    provider: &'a str,
    vault: &'a Vault,
    lock: &'a RefreshLock,
    profiles: Option<Load<'a>>,
    shared: Vec<(&'a str, &'a str)>,
    drive: bool,
    count_as: Option<&'a str>,
    also: Vec<Also<'a>>,
}

/// What the vault holds, as far as it can be told without a dialog.
#[derive(Default)]
struct Contents<'a> {
    entries: usize,
    no_profile: Option<usize>,
    drive: Option<usize>,
    shared: Vec<&'a str>,
}

impl<'a> Reset<'a> {
    /// `provider` is whom the sign-ins are with, as a person says it ("the member
    /// site", "Google").
    pub fn new(bin: &'a str, provider: &'a str, vault: &'a Vault, lock: &'a RefreshLock) -> Self {
        Self {
            bin,
            provider,
            vault,
            lock,
            profiles: None,
            shared: Vec::new(),
            drive: false,
            count_as: None,
            also: Vec::new(),
        }
    }

    /// This config's profiles, to say how many entries no profile of it has. A
    /// config that does not read is no obstacle: the count is left out.
    pub fn profiles(mut self, load: &'a dyn Fn() -> Result<Profiles, CliError>) -> Self {
        self.profiles = Some(load);
        self
    }

    /// The vault entry `entry` is no profile's, and goes too: `what` names it in the
    /// question, the document and the answer ("the app's client secret").
    pub fn shared(mut self, entry: &'a str, what: &'a str) -> Self {
        self.shared.push((entry, what));
        self
    }

    /// The CLI keeps Google Drive sign-ins of `pk-cli-drive` in this vault.
    pub fn with_drive(mut self) -> Self {
        self.drive = true;
        self
    }

    /// Write `entries_removed` into the document a second time, as `field`: the
    /// name a CLI's `auth-reset/v1` had for it before this command was shared.
    pub fn count_as(mut self, field: &'a str) -> Self {
        self.count_as = Some(field);
        self
    }

    /// Remove `what` as well ("kept browser profiles", "synced copies"), of every
    /// profile. One that fails does not stop the rest.
    pub fn also(mut self, what: &'a str, remove: RemoveAlso<'a>) -> Self {
        self.also.push(Also {
            what,
            field: None,
            remove,
        });
        self
    }

    /// [`also`](Self::also), with its count in the document as `field` too.
    pub fn also_as(mut self, field: &'a str, what: &'a str, remove: RemoveAlso<'a>) -> Self {
        self.also.push(Also {
            what,
            field: Some(field),
            remove,
        });
        self
    }

    /// The command: asks, resets and prints. Exit 6 when it cannot ask, before
    /// anything is opened, and exit 5 with nothing removed while the keychain is
    /// out of reach.
    pub fn run(&self, args: &ResetArgs, common: &CommonArgs) -> Result<(), CliError> {
        confirm::require_confirmable(
            args.force,
            common.interactive(),
            &format!(
                "removing every sign-in of `{}` and its vault's key",
                self.bin
            ),
        )?;
        self.vault.reachable()?;
        let contents = self.look()?;
        confirm::confirm(args.force, &self.question(&contents))?;
        let done = self.reset(contents)?;
        let text = self.said(&done);
        let payload = serde_json::to_value(&done)
            .map_err(|e| CliError::Other(format!("encoding the reset: {e}")))?;
        output::emit(common.json, "auth-reset", payload, |_| {
            if !common.quiet {
                eprintln!("{text}");
            }
        });
        Ok(())
    }

    fn look(&self) -> Result<Contents<'a>, CliError> {
        let mut contents = Contents {
            entries: self.vault.entry_count()?,
            ..Contents::default()
        };
        for (entry, what) in &self.shared {
            if self.vault.contains(entry)? {
                contents.shared.push(what);
            }
        }
        // Only a count for the person: a key that is lost is why one resets.
        if !matches!(self.vault.load_key_quietly(), Ok(QuietLoad::Loaded)) {
            return Ok(contents);
        }
        if let Ok(listing) = self.vault.list() {
            let drive: BTreeSet<&str> = listing
                .names
                .iter()
                .filter(|n| is_library_entry(n))
                .filter_map(|n| n.split('/').nth(1))
                .collect();
            contents.drive = (self.drive || !drive.is_empty()).then_some(drive.len());
        }
        contents.no_profile = self.profiles.and_then(|load| self.of_no_profile(load).ok());
        Ok(contents)
    }

    fn of_no_profile(&self, load: Load<'_>) -> Result<usize, CliError> {
        let mut found = Leftovers::new(self.bin, &load()?)?;
        let quietly = LeftoversArgs {
            no_dialog: true,
            ..LeftoversArgs::default()
        };
        let not_profiles: Vec<&str> = self
            .shared
            .iter()
            .filter_map(|(entry, _)| entry.split_once('/').map(|(first, _)| first))
            .collect();
        vault_leftovers(self.vault, &quietly, &not_profiles, &mut found)?;
        Ok(found.list().leftovers.iter().map(|l| l.entries).sum())
    }

    /// What goes beside the CLI's own sign-ins, in words.
    fn beside(&self, contents: &Contents<'_>) -> Vec<String> {
        let drive = match contents.drive {
            Some(0) => None,
            Some(1) => Some("1 Google Drive sign-in".to_string()),
            Some(n) => Some(format!("{n} Google Drive sign-ins")),
            None => self
                .drive
                .then(|| "any Google Drive sign-in it keeps".to_string()),
        };
        drive
            .into_iter()
            .chain(contents.shared.iter().map(|s| s.to_string()))
            .chain(self.also.iter().map(|a| a.what.to_string()))
            .collect()
    }

    fn question(&self, contents: &Contents<'_>) -> String {
        let entries = match contents.entries {
            1 => "1 entry".to_string(),
            n => format!("{n} entries"),
        };
        let others = match contents.no_profile {
            None | Some(0) => String::new(),
            Some(n) => format!(", {n} of no profile in this config"),
        };
        let beside = match self.beside(contents) {
            b if b.is_empty() => String::new(),
            b => format!(" This also removes {}.", b.join(", ")),
        };
        format!(
            "This removes every sign-in `{}` keeps on this machine, of every profile and every \
             --config ({entries} in the vault{others}), and the vault's key.{beside} Nothing is \
             ended at {}, where a session can stay live. Each profile has to sign in again. Go \
             on?",
            self.bin, self.provider
        )
    }

    /// Every step is tried, and what is left is the error. The lock last: the
    /// entries are gone without it, and a renewal may store one again.
    fn reset(&self, contents: Contents<'_>) -> Result<ResetDone, CliError> {
        let mut own = Map::new();
        let mut failed: Vec<(String, CliError)> = Vec::new();
        let mut unsettled = None;
        let entries_removed;
        match self.lock.forget_settling(|| self.vault.clear(), || Ok(())) {
            Ok(gone) => {
                entries_removed = gone.found + gone.again.unwrap_or(0);
                unsettled = gone.unsettled;
            }
            // Entries go one by one, and the key last: some can be gone.
            Err(e) => {
                entries_removed = match self.vault.entry_count() {
                    Ok(left) => contents.entries.saturating_sub(left),
                    Err(_) => 0,
                };
                failed.push(("all of the vault".into(), e));
            }
        }
        if let Some(field) = self.count_as {
            own.insert(field.into(), json!(entries_removed));
        }
        let mut also = Vec::new();
        for one in &self.also {
            match (one.remove)() {
                Ok(removed) => {
                    if let Some(field) = one.field {
                        own.insert(field.into(), json!(removed));
                    }
                    also.push(AlsoRemoved {
                        what: one.what.into(),
                        removed,
                    });
                }
                Err(e) => failed.push((one.what.into(), e)),
            }
        }
        let done = ResetDone {
            schema: ResetDone::SCHEMA.into(),
            entries_removed,
            entries_of_no_profile: contents.no_profile,
            drive_sign_ins_removed: contents.drive,
            shared_removed: contents.shared.iter().map(|s| s.to_string()).collect(),
            also,
            ended_at_provider: false,
            own,
        };
        if failed.is_empty() {
            return match unsettled {
                None => Ok(done),
                Some(e) => Err(e),
            };
        }
        let left: Vec<String> = failed
            .iter()
            .map(|(what, e)| format!("{what} ({e})"))
            .collect();
        let vault = match failed.iter().any(|(what, _)| what == "all of the vault") {
            true if entries_removed == 0 => None,
            true => Some(format!("{entries_removed} vault entries")),
            false => Some(format!("{entries_removed} vault entries and the key")),
        };
        let removed: Vec<String> = vault
            .into_iter()
            .chain(
                done.also
                    .iter()
                    .map(|a| format!("{} ({})", a.what, a.removed)),
            )
            .collect();
        let removed = match removed.is_empty() {
            true => "nothing was removed".to_string(),
            false => format!("removed: {}", removed.join(", ")),
        };
        let mut e = CliError::Other(format!("not removed: {}; {removed}", left.join(", ")))
            .with_remedy(format!(
                "see to what each names, then run `{} auth reset` again",
                self.bin
            ));
        if let Some(unsettled) = unsettled {
            e = e.with_note(unsettled);
        }
        Err(e)
    }

    fn said(&self, done: &ResetDone) -> String {
        let mut beside: Vec<String> = Vec::new();
        match done.drive_sign_ins_removed {
            None | Some(0) => {}
            Some(n) => beside.push(format!("{n} Google Drive sign-in(s)")),
        }
        beside.extend(done.shared_removed.iter().cloned());
        beside.extend(
            done.also
                .iter()
                .map(|a| format!("{} ({})", a.what, a.removed)),
        );
        let beside = match beside.is_empty() {
            true => String::new(),
            false => format!(", with {}", beside.join(", ")),
        };
        format!(
            "reset: {} vault entries and the key removed{beside}. Nothing was ended at {}. Sign \
             each profile in again",
            done.entries_removed, self.provider
        )
    }
}

#[cfg(test)]
mod tests;
