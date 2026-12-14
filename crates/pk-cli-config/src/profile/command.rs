//! The `profiles` subcommand every family CLI carries: `list`, `add`,
//! `rename`, `remove` and `adopt`. None of them takes `--profile`: they
//! manage profiles, and `list` needs no account at all.
//!
//! A CLI flattens [`ProfilesCommand`] into its command tree as `profiles`,
//! implements [`ProfileHost`] for what it keeps per profile, and calls
//! [`run`]:
//!
//! ```ignore
//! Command::Profiles(cmd) => profile::command::run(&cmd, &host, &common)?,
//! ```
//!
//! - `list` prints the names (`profile-list/v1`), never a credential.
//! - `add <NAME>` records the name with a new storage name
//!   ([`super::StorageName`]), so it starts signed out even where an earlier
//!   profile of that name left something. Signing it in is the CLI's own
//!   command ([`ProfileHost::Help`]).
//! - `rename <FROM> <TO>` is one config write: the entry moves to the new
//!   name and keeps its storage name, so nothing the CLI keeps for it moves
//!   and there is no half-done rename.
//! - `remove <NAME>` asks first (`--force` to skip; exit 6 when it cannot
//!   ask), removes what the CLI keeps ([`ProfileHost::remove_data`]), then
//!   the config entry. Stopped in between, the profile is still listed and
//!   the same command finishes it.
//! - `add`, `adopt` and `rename` refuse a new name the CLI's vault uses for
//!   something else ([`ProfileHost::reserved_names`]; exit 2). A profile from
//!   before that rule keeps working, can be renamed away, and is removed
//!   without deleting what is not its own.
//! - `leftovers` lists what is kept under storage names no profile of this
//!   config has, and removes one on request ([`leftovers`]).
//! - `adopt <NAME>` names the sign-in a CLI kept before it had profiles
//!   ([`ProfileHost::legacy_credential`]) as profile `<NAME>`, leaving the
//!   credential where it is. A CLI that had profiles from the start uses
//!   [`ProfilesWithoutAdopt`] and [`run_without_adopt`].
//!
//! Every config change goes through [`ProfileHost::update`], one locked
//! read-modify-write, so a command storing a per-profile setting at the same
//! moment is never undone. Keychain and vault work (`remove_data`,
//! `legacy_credential`) runs outside that lock.

use std::cell::Cell;

use clap::Subcommand;
use pk_cli_core::{confirm, output, CliError, CommonArgs};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

use super::leftovers::{self, Leftover, Leftovers, LeftoversArgs};
use super::{reserved, FlagHelp, ProfileName, Profiles, StoredProfile, KEPT_UNDER_ANOTHER_PROFILE};
use crate::ConfigStore;

/// `<bin> profiles …`.
#[derive(Subcommand, Debug, Clone)]
pub enum ProfilesCommand {
    /// The profiles on this machine, by name (profile-list/v1). Needs no
    /// --profile.
    #[command(visible_alias = "ls")]
    List,
    /// Add a profile. It starts signed out; the answer names the command that
    /// signs it in.
    Add {
        /// 1 to 32 lowercase letters, digits, `-` or `_`, and not a name this
        /// CLI keeps other data under, such as `drive`.
        name: String,
    },
    /// Rename a profile. Its sign-in and settings stay as they are.
    Rename {
        /// The profile's name now.
        from: String,
        /// Its new name: 1 to 32 lowercase letters, digits, `-` or `_`, and
        /// not a name this CLI keeps other data under, such as `drive`.
        to: String,
    },
    /// Remove a profile, with its sign-in and anything else kept for it.
    /// Asks first.
    #[command(visible_alias = "rm")]
    Remove {
        name: String,
        /// Remove without asking.
        #[arg(long)]
        force: bool,
    },
    /// What is kept on this machine under storage names no profile of this
    /// config has (profile-leftovers/v1), and removing it by that name.
    Leftovers(LeftoversArgs),
    /// Name the sign-in this CLI kept before it had profiles as profile
    /// <NAME>. The credential stays where it is, so the keychain asks for
    /// nothing new.
    Adopt {
        /// 1 to 32 lowercase letters, digits, `-` or `_`, and not a name this
        /// CLI keeps other data under, such as `drive`.
        name: String,
    },
}

/// `<bin> profiles …` for a CLI that had profiles from its first release:
/// [`ProfilesCommand`] without `adopt`, run by [`run_without_adopt`]. Its
/// account commands check the flag with
/// [`require_without_adopt`](super::require_without_adopt).
#[derive(Subcommand, Debug, Clone)]
pub enum ProfilesWithoutAdopt {
    /// The profiles on this machine, by name (profile-list/v1). Needs no
    /// --profile.
    #[command(visible_alias = "ls")]
    List,
    /// Add a profile. It starts signed out; the answer names the command that
    /// signs it in.
    Add {
        /// 1 to 32 lowercase letters, digits, `-` or `_`, and not a name this
        /// CLI keeps other data under, such as `drive`.
        name: String,
    },
    /// Rename a profile. Its sign-in and settings stay as they are.
    Rename {
        /// The profile's name now.
        from: String,
        /// Its new name: 1 to 32 lowercase letters, digits, `-` or `_`, and
        /// not a name this CLI keeps other data under, such as `drive`.
        to: String,
    },
    /// Remove a profile, with its sign-in and anything else kept for it.
    /// Asks first.
    #[command(visible_alias = "rm")]
    Remove {
        name: String,
        /// Remove without asking.
        #[arg(long)]
        force: bool,
    },
    /// What is kept on this machine under storage names no profile of this
    /// config has (profile-leftovers/v1), and removing it by that name.
    Leftovers(LeftoversArgs),
}

impl From<&ProfilesWithoutAdopt> for ProfilesCommand {
    fn from(cmd: &ProfilesWithoutAdopt) -> Self {
        match cmd.clone() {
            ProfilesWithoutAdopt::List => Self::List,
            ProfilesWithoutAdopt::Add { name } => Self::Add { name },
            ProfilesWithoutAdopt::Rename { from, to } => Self::Rename { from, to },
            ProfilesWithoutAdopt::Remove { name, force } => Self::Remove { name, force },
            ProfilesWithoutAdopt::Leftovers(args) => Self::Leftovers(args),
        }
    }
}

/// Removes the profile from the config: what [`ProfileHost::remove_data`]
/// runs once the profile's data is gone.
pub type DropEntry<'a> = &'a dyn Fn() -> Result<(), CliError>;

/// What a CLI provides to [`run`]: where its profiles are kept, and how what
/// it keeps for one is removed.
pub trait ProfileHost {
    /// The help the CLI's `--profile` flag is declared with, whose
    /// [`SIGN_IN`](FlagHelp::SIGN_IN) is also what `add`'s answer names:
    /// [`DefaultHelp`](super::DefaultHelp) for a `ProfileArg`, `H` for a
    /// `ProfileFlag<H>`.
    type Help: FlagHelp;

    /// The binary's name, for messages (`gdrv`).
    fn bin(&self) -> &str;

    /// The configured profiles (the `profiles` field of the CLI's config).
    fn load(&self) -> Result<Profiles, CliError>;

    /// Write `profiles` back into the CLI's config.
    fn save(&self, profiles: &Profiles) -> Result<(), CliError>;

    /// Apply `change` to the configured profiles and save them, when it
    /// returns `Ok` and changed them, as one step no other writer can come
    /// between. [`run`] makes every config change through this.
    ///
    /// Required, with no default, so a host cannot leave the lock out by
    /// accident. A host whose profiles are in a `ConfigStore` file (every
    /// family CLI) calls [`update_in`] in one line:
    ///
    /// ```ignore
    /// fn update(&self, change: Change<'_>) -> Result<(), CliError> {
    ///     update_in(self.store, |cfg: &mut Config| &mut cfg.profiles, change)
    /// }
    /// ```
    ///
    /// A host whose profiles nothing else can write at the same time (an
    /// in-memory test double) says so with [`update_unlocked`].
    fn update(&self, change: Change<'_>) -> Result<(), CliError>;

    /// Remove what the CLI keeps for `gone` ([`StoredProfile::storage`]): its
    /// sign-in, its browser profile, its cache; and an adopted earlier
    /// sign-in ([`StoredProfile::legacy_credential`]). Then run `drop_entry`,
    /// which removes the profile from the config.
    ///
    /// In a vault, `pk_cli_auth`'s `Vault::remove_owned(gone)` is all of it.
    /// In parts: entries under `gone.storage()` go through
    /// `Vault::remove_profile` or `Vault::remove_entries`, which leave a
    /// sign-in another profile adopted ([`StorageName::spared`]). The
    /// profile's own adopted sign-in (`gone.legacy_credential()`), when it is
    /// kept outside `gone.storage()`, is still deleted by its full name
    /// (`Vault::delete` for a vault entry, the CLI's `CredentialStore` for a
    /// keychain item).
    ///
    /// Where a sign-in is stored under a lock, run `drop_entry` while this
    /// holds it: a sign-in that gets the lock next finds the profile gone
    /// ([`Profiles::holder`]) and stores nothing. With `pk_cli_auth`'s
    /// `RefreshLock` that is
    /// `lock.forget_then(|| /* delete */, drop_entry)`. A CLI with `auth
    /// login --browser` calls `pk_cli_auth::profile::remove_with_browser`
    /// instead, which also forgets the browser profile, before the delete and
    /// again under the lock. A host that never runs `drop_entry` has it run on
    /// return.
    ///
    /// Runs outside the config lock, so it may take a keychain prompt. An
    /// error leaves the profile listed. Run again after one it must succeed:
    /// what is already gone is not an error. The default keeps nothing per
    /// profile.
    fn remove_data(&self, gone: &StoredProfile, drop_entry: DropEntry<'_>) -> Result<(), CliError> {
        let _ = gone;
        drop_entry()
    }

    /// The first part of each vault entry the CLI keeps beside its profiles:
    /// `&["client", "upload"]` for `client/secret` and an upload ledger from
    /// before profiles, `upload/…`. Also that of its sign-in from before
    /// profiles, when that is a vault entry with a `/`. `drive`, which
    /// `pk-cli-drive` uses, is reserved without being named here.
    ///
    /// No profile is added, adopted or renamed to one (a command of the CLI's
    /// own that makes a profile calls [`check_new_name`]), `profiles leftovers`
    /// counts no entry under one, and a profile that is stored under one from
    /// before v0.53.0 is removed through
    /// [`remove_beside_reserved`](Self::remove_beside_reserved).
    ///
    /// The CLI's `auth logout --forget` is its own code, and this does not
    /// reach it: it deletes the profile's entries by name, with
    /// `pk_cli_auth`'s `Vault::remove_entries`, never all of them with
    /// `Vault::remove_profile`, which would take `client/secret` along.
    fn reserved_names(&self) -> &[&str] {
        &[]
    }

    /// [`remove_data`](Self::remove_data) for a profile whose storage name is
    /// one of [`reserved_names`](Self::reserved_names), so that the entries
    /// under it are partly the profile's and partly not. The default refuses
    /// (exit 1) with nothing removed, and names the way to do it by hand,
    /// which leaves any vault entry the logout does not name. So a CLI that
    /// keeps more than a sign-in for a profile implements this: as
    /// `remove_data`, with `pk_cli_auth`'s `Vault::remove_profile_except` in
    /// place of `Vault::remove_owned`. That leaves the sign-in the profile
    /// adopted itself, so `gone.legacy_credential()` is deleted by its full
    /// name as well: `Vault::delete` for a vault entry, the CLI's
    /// `CredentialStore` for a keychain item.
    fn remove_beside_reserved(
        &self,
        gone: &StoredProfile,
        drop_entry: DropEntry<'_>,
    ) -> Result<(), CliError> {
        let _ = drop_entry;
        Err(reserved::not_told_apart(self.bin(), gone))
    }

    /// Name every storage name the CLI keeps something under to `found`,
    /// which leaves out the ones this config's profiles have:
    /// `pk_cli_auth::profile::vault_leftovers` does a vault's,
    /// `pk_cli_browser::named_profiles` gives the browser profiles'
    /// ([`Leftovers::browser_profile`]), and [`Leftovers::file`] takes each
    /// file or index the CLI names for a storage name. `args`
    /// says what the read of a vault's key may ask of a person. Required, so
    /// that a CLI never reports nothing left when it did not look.
    fn leftovers(&self, args: &LeftoversArgs, found: &mut Leftovers) -> Result<(), CliError>;

    /// Delete what `left` says is there, and nothing it does not say: no
    /// profile of this config has its storage name, but the vault may use
    /// that name for something else, whose entries `left` does not count
    /// ([`Leftovers::reserve`]). So the vault's part goes through
    /// `pk_cli_auth::profile::remove_vault_leftover`, never
    /// `Vault::remove_profile`. The browser profile goes first: it is the
    /// part that can be refused. `profiles leftovers --remove` has asked
    /// already.
    fn remove_leftover(&self, left: &Leftover) -> Result<(), CliError>;

    /// Whether the CLI ends a sign-in at its provider when it removes one. Then
    /// the question of `profiles leftovers --remove` says that another
    /// `--config` with a profile stored there is signed out as well.
    fn ends_signins(&self) -> bool {
        false
    }

    /// An error of [`leftovers`](Self::leftovers) or
    /// [`remove_leftover`](Self::remove_leftover) in this CLI's words: for a
    /// lost vault key (`pk_cli_auth::vault::KEY_UNUSABLE`) the CLI's own command
    /// as the remedy, as its other commands give it.
    fn leftovers_failure(&self, e: CliError) -> CliError {
        e
    }

    /// Where the CLI kept its one sign-in before it had profiles (a keychain
    /// account, a vault entry), when it holds one; `None` when it holds none
    /// or never had one. Look without raising a keychain dialog where the
    /// store allows: a vault entry by `Vault::contains`, a keychain item by
    /// `CredentialStore::get_quiet`, falling back to a read that may ask only
    /// where that cannot answer (a build not yet granted). The owner runs
    /// `adopt` at the keyboard, once.
    fn legacy_credential(&self) -> Result<Option<String>, CliError> {
        Ok(None)
    }
}

/// What [`ProfileHost::update`] applies: a change to the profiles, run
/// once.
pub type Change<'a> = &'a mut dyn FnMut(&mut Profiles) -> Result<(), CliError>;

/// [`ProfileHost::update`] for a host whose profiles are a field of the
/// config in `store`: one [`ConfigStore::update`], the locked
/// read-modify-write, with `field` picking the `profiles` out of the CLI's
/// config type `C`. A profile `change` removes goes from the copy kept from before
/// storage names too ([`ConfigStore::forget_in_copy`]).
pub fn update_in<C>(
    store: &ConfigStore,
    field: impl FnOnce(&mut C) -> &mut Profiles,
    change: Change<'_>,
) -> Result<(), CliError>
where
    C: Serialize + DeserializeOwned + Default,
{
    let gone = store.update(|cfg: &mut C| {
        let profiles = field(cfg);
        let before = profiles.clone();
        change(profiles)?;
        let left = |p: &StoredProfile| profiles.holder(p).is_err();
        // One whose entry does not read names nothing to look for.
        let gone: Vec<_> = before
            .names()
            .filter_map(|name| before.stored(name).ok())
            .filter(left)
            .collect();
        // With the config's lock held and before it is written: two removals take
        // turns, and one that fails here leaves the profile listed.
        for gone in &gone {
            store.forget_in_copy(gone)?;
        }
        Ok(gone)
    })?;
    // A change that removes one profile and is the first to record a storage name
    // made the copy only now.
    if crate::copied_now() {
        for gone in &gone {
            store.forget_in_copy(gone)?;
        }
    }
    Ok(())
}

/// [`ProfileHost::update`] without a lock: [`ProfileHost::load`], `change`,
/// then [`ProfileHost::save`] when it changed something. Only for a host
/// whose profiles no other writer can touch at the same time, such as an
/// in-memory test double; a host over a file uses [`update_in`]. A
/// concurrent writer between the load and the save is silently undone.
pub fn update_unlocked(
    host: &(impl ProfileHost + ?Sized),
    change: Change<'_>,
) -> Result<(), CliError> {
    let mut profiles = host.load()?;
    let before = profiles.clone();
    change(&mut profiles)?;
    if profiles != before {
        host.save(&profiles)?;
    }
    Ok(())
}

/// Run a `profiles` command, printing its result (`--json` aware).
pub fn run(
    cmd: &ProfilesCommand,
    host: &impl ProfileHost,
    common: &CommonArgs,
) -> Result<(), CliError> {
    run_as(cmd, host, common, true)
}

/// [`run`] for a CLI that had profiles from its first release: no message
/// names `profiles adopt`.
pub fn run_without_adopt(
    cmd: &ProfilesWithoutAdopt,
    host: &impl ProfileHost,
    common: &CommonArgs,
) -> Result<(), CliError> {
    run_as(&cmd.into(), host, common, false)
}

/// Refuse `name` for a profile about to be made, as `profiles add` does, when
/// the library or the CLI reserves it ([`ProfileHost::reserved_names`]): exit
/// 2. `Ok` for a profile that is in `profiles` already, which keeps its name.
///
/// [`run`] checks `add`, `adopt` and `rename`. A CLI's own command that makes
/// a profile (`profiles migrate <NAME>`) calls this before any other work, and
/// again in the [`ProfileHost::update`] that adds it: [`Profiles::add`] does
/// not check.
///
/// ```ignore
/// check_new_name(&host, &host.load()?, &name)?;
/// // … read what is to be moved …
/// host.update(&mut |profiles| {
///     check_new_name(&host, profiles, &name)?;
///     profiles.add(name.clone());
///     Ok(())
/// })?;
/// ```
pub fn check_new_name(
    host: &(impl ProfileHost + ?Sized),
    profiles: &Profiles,
    name: &ProfileName,
) -> Result<(), CliError> {
    if profiles.contains(name) {
        return Ok(());
    }
    reserved::refuse(name, host.reserved_names())
}

/// What `profiles add` says: the profile holds no sign-in or data yet, the command that
/// starts it, and that what an earlier profile left is not used.
fn added_note(bin: &str, name: &ProfileName, sign_in: &str) -> String {
    format!(
        "added profile `{name}`, with no sign-in or data yet; start it with `{bin} {sign_in}`. \
         What an earlier profile or config left is not used: `{bin} profiles leftovers` lists it"
    )
}

fn sign_in<H: ProfileHost>(_: &H, name: &ProfileName) -> String {
    <H::Help as FlagHelp>::sign_in(name)
}

fn run_as(
    cmd: &ProfilesCommand,
    host: &impl ProfileHost,
    common: &CommonArgs,
    adopts: bool,
) -> Result<(), CliError> {
    let bin = host.bin().to_string();
    match cmd {
        ProfilesCommand::List => {
            let profiles = host.load()?;
            let list = profiles.list();
            if common.json {
                output::json(&serde_json::to_value(&list).map_err(encode)?);
            } else if list.profiles.is_empty() {
                eprintln!("no profiles; {}", super::first_profile(&bin, adopts));
            } else {
                for entry in &list.profiles {
                    println!("{}", entry.name);
                }
            }
            Ok(())
        }
        ProfilesCommand::Add { name } => {
            let name = ProfileName::parse(name)?;
            host.update(&mut |profiles| {
                if profiles.contains(&name) {
                    return Err(CliError::Usage(format!("profile `{name}` exists already")));
                }
                check_new_name(host, profiles, &name)?;
                profiles.add(name.clone());
                Ok(())
            })?;
            done(
                common,
                json!({"action": "added", "name": name.as_str()}),
                &added_note(&bin, &name, &sign_in(host, &name)),
            );
            Ok(())
        }
        ProfilesCommand::Rename { from, to } => {
            let from = ProfileName::parse(from)?;
            let to = ProfileName::parse(to)?;
            host.update(&mut |profiles| {
                profiles.rename(&from, &to)?;
                // After it, so an unknown `from` is named first. An error
                // saves nothing.
                reserved::refuse(&to, host.reserved_names())
            })?;
            done(
                common,
                json!({"action": "renamed", "name": to.as_str(), "from": from.as_str()}),
                &format!("renamed profile `{from}` to `{to}`"),
            );
            Ok(())
        }
        ProfilesCommand::Remove { name, force } => {
            let name = ProfileName::parse(name)?;
            confirm::require_confirmable(
                *force,
                common.interactive(),
                &format!("removing profile `{name}`"),
            )?;
            let mut gone = host.load()?.stored(&name)?;
            confirm::confirm(
                *force,
                &format!("Remove profile `{name}` and its sign-in from this machine?"),
            )?;
            // A person can take a while to answer, and the config may have
            // changed: renamed, or, by a release before v0.55.0, what is kept
            // under this one's storage name adopted as another profile.
            let now = host.load()?;
            if let Ok(current) = now.holder(&gone) {
                gone = now.stored(&current)?;
            }
            let kept_for: Vec<&str> = now
                .adopted_under(gone.name(), gone.storage())
                .map(|(other, _)| other.as_str())
                .collect();
            let beside_reserved = host.reserved_names().contains(&gone.storage().as_str());
            let dropped = Cell::new(false);
            // By storage name: a rename meanwhile is followed, and a profile
            // removed and added again meanwhile is another one, left alone.
            let drop_entry = || {
                host.update(&mut |now| {
                    if let Ok(name) = now.holder(&gone) {
                        now.remove(&name);
                    }
                    Ok(())
                })?;
                dropped.set(true);
                Ok(())
            };
            if beside_reserved {
                host.remove_beside_reserved(&gone, &drop_entry)?;
            } else {
                host.remove_data(&gone, &drop_entry)?;
            }
            if !dropped.get() {
                drop_entry()?;
            }
            let (payload, text) = removed(&name, &gone, &kept_for);
            done(common, payload, &text);
            Ok(())
        }
        ProfilesCommand::Leftovers(args) => leftovers::run(args, host, common),
        ProfilesCommand::Adopt { name } => {
            let name = ProfileName::parse(name)?;
            // Before the look below, which may ask the person. The profile
            // that adopted the sign-in already keeps the name it has.
            check_new_name(host, &host.load()?, &name)?;
            let Some(legacy) = host.legacy_credential()? else {
                return Err(CliError::Usage(format!(
                    "{bin} holds no sign-in or data from before profiles to adopt"
                ))
                .with_remedy(format!(
                    "add a profile with `{bin} profiles add {name}` and sign it in"
                )));
            };
            // The keychain look above ran unlocked; `adopt_legacy` checks
            // under the lock that no profile owns the sign-in by now.
            let mut added = false;
            host.update(&mut |profiles| {
                added = profiles.adopt_legacy(name.clone(), &legacy)?;
                Ok(())
            })
            .map_err(|e| match e.reason() {
                Some(KEPT_UNDER_ANOTHER_PROFILE) => e.with_remedy(format!(
                    "use that profile if the sign-in or data is its own; for another account, add one \
                     with `{bin} profiles add {name}` and sign it in"
                )),
                _ => e,
            })?;
            done(
                common,
                json!({"action": if added { "adopted" } else { "unchanged" }, "name": name.as_str()}),
                &format!(
                    "the earlier sign-in or data is profile `{name}`; use it with `{bin} --profile {name} …`"
                ),
            );
            Ok(())
        }
    }
}

/// The answer to a removal, as JSON and as text. `kept_for`: whose adopted
/// sign-ins were spared.
fn removed(name: &ProfileName, gone: &StoredProfile, kept_for: &[&str]) -> (Value, String) {
    let mut payload = json!({"action": "removed", "name": name.as_str()});
    let mut text = format!("removed profile `{name}`");
    if !kept_for.is_empty() {
        payload["kept_for"] = json!(kept_for);
        text.push_str(&format!(
            "; `{}` is the sign-in profile `{}` adopted and stays, also if `{name}` used it too",
            gone.storage().spared().join("`, `"),
            kept_for.join("`, `"),
        ));
    }
    (payload, text)
}

/// `profile-change/v1`: `action` (`added`, `renamed`, `removed`,
/// `adopted`, `unchanged`), `name`, and `from` for a rename. `kept_for`, on
/// a removal and only where there is one: the profiles whose adopted sign-in
/// was kept beside the removed profile's data, and stays.
pub const CHANGE_SCHEMA: &str = "profile-change";

fn done(common: &CommonArgs, payload: Value, text: &str) {
    if let Some(copy) = crate::just_copied().filter(|_| !common.quiet) {
        eprintln!(
            "note: an older release cannot read this config from now on; the config as it was is \
             kept at {}",
            copy.display()
        );
    }
    output::emit(common.json, CHANGE_SCHEMA, payload, |_| {
        if !common.quiet {
            eprintln!("{text}");
        }
    });
}

pub(super) fn encode(e: serde_json::Error) -> CliError {
    CliError::Other(format!("encoding the profile list: {e}"))
}

#[cfg(test)]
mod tests;
