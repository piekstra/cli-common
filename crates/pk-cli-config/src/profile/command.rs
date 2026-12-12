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
//! - `add <NAME>` records the name; signing it in is the CLI's
//!   `auth login --profile <NAME>`.
//! - `rename <FROM> <TO>` moves what the CLI keeps under the name
//!   ([`ProfileHost::rename_data`]: vault entries, a browser profile) and
//!   then the config entry. A profile that adopted the earlier sign-in keeps
//!   pointing at the same keychain item, so nothing asks for a new grant.
//! - `remove <NAME>` asks first (`--force` to skip; exit 6 when it cannot
//!   ask), removes what the CLI keeps ([`ProfileHost::remove_data`]), then
//!   the config entry.
//! - `adopt <NAME>` names the sign-in a CLI kept before it had profiles
//!   ([`ProfileHost::legacy_credential`]) as profile `<NAME>`, leaving the
//!   credential where it is.

use clap::Subcommand;
use pk_cli_core::{confirm, output, CliError, CommonArgs};
use serde_json::{json, Value};

use super::{ProfileName, Profiles};

/// `<bin> profiles …`.
#[derive(Subcommand, Debug, Clone)]
pub enum ProfilesCommand {
    /// The profiles on this machine, by name (profile-list/v1). Needs no
    /// --profile.
    #[command(visible_alias = "ls")]
    List,
    /// Add a profile. Sign it in afterwards with
    /// `auth login --profile <NAME>`.
    Add {
        /// 1 to 32 lowercase letters, digits, `-` or `_`.
        name: String,
    },
    /// Rename a profile and what this CLI keeps under its name.
    Rename {
        /// The profile's name now.
        from: String,
        /// Its new name.
        to: String,
    },
    /// Remove a profile, with its sign-in and anything else kept under its
    /// name. Asks first.
    #[command(visible_alias = "rm")]
    Remove {
        name: String,
        /// Remove without asking.
        #[arg(long)]
        force: bool,
    },
    /// Name the sign-in this CLI kept before it had profiles as profile
    /// <NAME>. The credential stays where it is, so the keychain asks for
    /// nothing new.
    Adopt { name: String },
}

/// What a CLI provides to [`run`]: where its profiles are kept, and what it
/// keeps under each name.
pub trait ProfileHost {
    /// The binary's name, for messages (`gdrv`).
    fn bin(&self) -> &str;

    /// The configured profiles (the `profiles` field of the CLI's config).
    fn load(&self) -> Result<Profiles, CliError>;

    /// Write `profiles` back into the CLI's config.
    fn save(&self, profiles: &Profiles) -> Result<(), CliError>;

    /// Move what the CLI keeps under `from` to `to` (vault entries
    /// `<from>/…`, a browser profile). Called before the config changes, so
    /// a failure leaves the profile under its old name. The default keeps
    /// nothing per profile.
    fn rename_data(&self, from: &ProfileName, to: &ProfileName) -> Result<(), CliError> {
        let _ = (from, to);
        Ok(())
    }

    /// Remove what the CLI keeps under `name`: its sign-in, its browser
    /// profile, its cache. `legacy` is where an adopted earlier sign-in is
    /// kept, which this removes too. Called before the config changes.
    fn remove_data(&self, name: &ProfileName, legacy: Option<&str>) -> Result<(), CliError> {
        let _ = (name, legacy);
        Ok(())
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

/// Run a `profiles` command, printing its result (`--json` aware).
pub fn run(
    cmd: &ProfilesCommand,
    host: &impl ProfileHost,
    common: &CommonArgs,
) -> Result<(), CliError> {
    let bin = host.bin().to_string();
    match cmd {
        ProfilesCommand::List => {
            let profiles = host.load()?;
            let list = profiles.list();
            if common.json {
                output::json(&serde_json::to_value(&list).map_err(encode)?);
            } else if list.profiles.is_empty() {
                eprintln!("no profiles; add one with `{bin} profiles add <NAME>`");
            } else {
                for entry in &list.profiles {
                    println!("{}", entry.name);
                }
            }
            Ok(())
        }
        ProfilesCommand::Add { name } => {
            let name = ProfileName::parse(name)?;
            let mut profiles = host.load()?;
            if !profiles.add(name.clone()) {
                return Err(CliError::Usage(format!("profile `{name}` exists already")));
            }
            host.save(&profiles)?;
            done(
                common,
                json!({"action": "added", "name": name.as_str()}),
                &format!(
                    "added profile `{name}`; sign it in with `{bin} auth login --profile {name}`"
                ),
            );
            Ok(())
        }
        ProfilesCommand::Rename { from, to } => {
            let from = ProfileName::parse(from)?;
            let to = ProfileName::parse(to)?;
            let mut profiles = host.load()?;
            // Check the config change first, so data is moved only when the
            // rename will land.
            let mut after = profiles.clone();
            after.rename(&from, &to)?;
            host.rename_data(&from, &to)?;
            profiles = after;
            host.save(&profiles)?;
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
            let mut profiles = host.load()?;
            if !profiles.contains(&name) {
                return Err(super::unknown(&name, &profiles));
            }
            confirm::confirm(
                *force,
                &format!("Remove profile `{name}` and its sign-in from this machine?"),
            )?;
            let legacy = profiles.legacy_credential(&name).map(str::to_string);
            host.remove_data(&name, legacy.as_deref())?;
            profiles.remove(&name);
            host.save(&profiles)?;
            done(
                common,
                json!({"action": "removed", "name": name.as_str()}),
                &format!("removed profile `{name}`"),
            );
            Ok(())
        }
        ProfilesCommand::Adopt { name } => {
            let name = ProfileName::parse(name)?;
            let Some(legacy) = host.legacy_credential()? else {
                return Err(CliError::Usage(format!(
                    "{bin} holds no sign-in from before profiles to adopt"
                ))
                .with_remedy(format!(
                    "add a profile with `{bin} profiles add {name}` and sign it in"
                )));
            };
            let mut profiles = host.load()?;
            let added = profiles.adopt_legacy(name.clone(), &legacy)?;
            if added {
                host.save(&profiles)?;
            }
            done(
                common,
                json!({"action": if added { "adopted" } else { "unchanged" }, "name": name.as_str()}),
                &format!(
                    "the earlier sign-in is profile `{name}`; use it with `{bin} --profile {name} …`"
                ),
            );
            Ok(())
        }
    }
}

/// `profile-change/v1`: `action` (`added`, `renamed`, `removed`,
/// `adopted`, `unchanged`), `name`, and `from` for a rename.
pub const CHANGE_SCHEMA: &str = "profile-change";

fn done(common: &CommonArgs, payload: Value, text: &str) {
    output::emit(common.json, CHANGE_SCHEMA, payload, |_| {
        if !common.quiet {
            eprintln!("{text}");
        }
    });
}

fn encode(e: serde_json::Error) -> CliError {
    CliError::Other(format!("encoding the profile list: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Host {
        profiles: RefCell<Profiles>,
        legacy: Option<String>,
        moved: RefCell<Vec<(String, String)>>,
        removed: RefCell<Vec<(String, Option<String>)>>,
        fail_move: bool,
    }

    impl ProfileHost for Host {
        fn bin(&self) -> &str {
            "ex"
        }
        fn load(&self) -> Result<Profiles, CliError> {
            Ok(self.profiles.borrow().clone())
        }
        fn save(&self, profiles: &Profiles) -> Result<(), CliError> {
            *self.profiles.borrow_mut() = profiles.clone();
            Ok(())
        }
        fn rename_data(&self, from: &ProfileName, to: &ProfileName) -> Result<(), CliError> {
            if self.fail_move {
                return Err(CliError::Other("disk full".into()));
            }
            self.moved
                .borrow_mut()
                .push((from.to_string(), to.to_string()));
            Ok(())
        }
        fn remove_data(&self, name: &ProfileName, legacy: Option<&str>) -> Result<(), CliError> {
            self.removed
                .borrow_mut()
                .push((name.to_string(), legacy.map(str::to_string)));
            Ok(())
        }
        fn legacy_credential(&self) -> Result<Option<String>, CliError> {
            Ok(self.legacy.clone())
        }
    }

    fn quiet_json() -> CommonArgs {
        CommonArgs {
            json: true,
            quiet: true,
            ..CommonArgs::default()
        }
    }

    fn names(host: &Host) -> Vec<String> {
        host.profiles
            .borrow()
            .names()
            .map(|n| n.to_string())
            .collect()
    }

    fn add(host: &Host, name: &str) {
        run(
            &ProfilesCommand::Add { name: name.into() },
            host,
            &quiet_json(),
        )
        .unwrap();
    }

    #[test]
    fn add_rename_remove() {
        let host = Host::default();
        add(&host, "adult1");
        add(&host, "adult2");
        let again = run(
            &ProfilesCommand::Add {
                name: "adult1".into(),
            },
            &host,
            &quiet_json(),
        );
        assert_eq!(again.unwrap_err().exit_code(), 2);
        run(
            &ProfilesCommand::Rename {
                from: "adult2".into(),
                to: "parent".into(),
            },
            &host,
            &quiet_json(),
        )
        .unwrap();
        assert_eq!(names(&host), ["adult1", "parent"]);
        assert_eq!(
            *host.moved.borrow(),
            [("adult2".to_string(), "parent".to_string())]
        );
        run(
            &ProfilesCommand::Remove {
                name: "adult1".into(),
                force: true,
            },
            &host,
            &quiet_json(),
        )
        .unwrap();
        assert_eq!(names(&host), ["parent"]);
        assert_eq!(*host.removed.borrow(), [("adult1".to_string(), None)]);
    }

    #[test]
    fn remove_without_force_cannot_ask_under_json_and_changes_nothing() {
        let host = Host::default();
        add(&host, "adult1");
        let err = run(
            &ProfilesCommand::Remove {
                name: "adult1".into(),
                force: false,
            },
            &host,
            &quiet_json(),
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 6);
        assert_eq!(names(&host), ["adult1"]);
        assert!(host.removed.borrow().is_empty());
    }

    #[test]
    fn a_failed_data_move_leaves_the_old_name() {
        let host = Host {
            fail_move: true,
            ..Host::default()
        };
        add(&host, "adult1");
        let err = run(
            &ProfilesCommand::Rename {
                from: "adult1".into(),
                to: "x".into(),
            },
            &host,
            &quiet_json(),
        );
        assert!(err.is_err());
        assert_eq!(names(&host), ["adult1"]);
    }

    #[test]
    fn a_rename_onto_an_existing_name_moves_nothing() {
        let host = Host::default();
        add(&host, "a");
        add(&host, "b");
        let err = run(
            &ProfilesCommand::Rename {
                from: "a".into(),
                to: "b".into(),
            },
            &host,
            &quiet_json(),
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(host.moved.borrow().is_empty());
    }

    #[test]
    fn adopt_names_the_earlier_sign_in_and_remove_passes_it_on() {
        let host = Host {
            legacy: Some("credentials".into()),
            ..Host::default()
        };
        run(
            &ProfilesCommand::Adopt {
                name: "owner1".into(),
            },
            &host,
            &quiet_json(),
        )
        .unwrap();
        let owner1 = ProfileName::parse("owner1").unwrap();
        assert_eq!(
            host.profiles.borrow().legacy_credential(&owner1),
            Some("credentials")
        );
        run(
            &ProfilesCommand::Remove {
                name: "owner1".into(),
                force: true,
            },
            &host,
            &quiet_json(),
        )
        .unwrap();
        assert_eq!(
            *host.removed.borrow(),
            [("owner1".to_string(), Some("credentials".to_string()))]
        );
    }

    #[test]
    fn adopt_with_nothing_to_adopt_is_a_usage_error() {
        let host = Host::default();
        let err = run(
            &ProfilesCommand::Adopt {
                name: "owner1".into(),
            },
            &host,
            &quiet_json(),
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(names(&host).is_empty());
    }
}
