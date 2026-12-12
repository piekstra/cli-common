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
//!
//! Every config change goes through [`ProfileHost::update`], one locked
//! read-modify-write, so a command storing a per-profile setting at the same
//! moment is never undone. Keychain and vault work (`rename_data`,
//! `remove_data`, `legacy_credential`) runs outside the lock: `rename` and
//! `remove` read the profile, do that work, then commit in an `update` that
//! first checks the profile is still as they read it. If it changed meanwhile
//! they refuse, leaving the config as the other writer left it, and a re-run
//! finishes the job. If the change they meant to make is already there (a
//! concurrent run made it), that is success.

use clap::Subcommand;
use pk_cli_core::{confirm, output, CliError, CommonArgs};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

use super::{ProfileName, Profiles};
use crate::ConfigStore;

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

    /// Move what the CLI keeps under `from` to `to` (vault entries
    /// `<from>/…`, a browser profile). Called before the config changes, so
    /// a failure leaves the profile under its old name, and outside the
    /// config lock, so it may take a keychain prompt. Run again after a
    /// failure (or after `rename` refused because the profile changed
    /// meanwhile), it must finish the move: what is already under `to` is
    /// not an error. The default keeps nothing per profile.
    fn rename_data(&self, from: &ProfileName, to: &ProfileName) -> Result<(), CliError> {
        let _ = (from, to);
        Ok(())
    }

    /// Remove what the CLI keeps under `name`: its sign-in, its browser
    /// profile, its cache. `legacy` is where an adopted earlier sign-in is
    /// kept, which this removes too. Called before the config changes, and
    /// outside the config lock. Run again after a failure it must succeed:
    /// what is already gone is not an error.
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

/// What [`ProfileHost::update`] applies: a change to the profiles, run
/// once.
pub type Change<'a> = &'a mut dyn FnMut(&mut Profiles) -> Result<(), CliError>;

/// [`ProfileHost::update`] for a host whose profiles are a field of the
/// config in `store`: one [`ConfigStore::update`], the locked
/// read-modify-write, with `field` picking the `profiles` out of the CLI's
/// config type `C`.
pub fn update_in<C>(
    store: &ConfigStore,
    field: impl FnOnce(&mut C) -> &mut Profiles,
    change: Change<'_>,
) -> Result<(), CliError>
where
    C: Serialize + DeserializeOwned + Default,
{
    store.update(|cfg: &mut C| change(field(cfg)))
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
            host.update(&mut |profiles| {
                if profiles.add(name.clone()) {
                    Ok(())
                } else {
                    Err(CliError::Usage(format!("profile `{name}` exists already")))
                }
            })?;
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
            // Read the profile and check the change first, so data is moved
            // only when the rename can land. The file is replaced atomically,
            // so this read is whole; the commit below re-checks it under the
            // lock.
            let profiles = host.load()?;
            profiles.clone().rename(&from, &to)?;
            let read = profiles.entry(&from).cloned();
            // Keychain and vault work, unlocked: it can prompt.
            host.rename_data(&from, &to)?;
            host.update(&mut |now| {
                if now.entry(&from).is_none() && now.entry(&to) == read.as_ref() {
                    // Already renamed, by a run that got here first.
                    return Ok(());
                }
                if now.entry(&from) != read.as_ref() {
                    return Err(changed(&bin, &from, &format!("rename {from} {to}")));
                }
                if now.contains(&to) {
                    return Err(CliError::Other(format!(
                        "profile `{to}` was added while `{from}`'s data was moving to it; \
                         the config is unchanged"
                    ))
                    .with_remedy(format!(
                        "remove or rename the new `{to}`, then run `{bin} profiles rename \
                         {from} {to}` again"
                    )));
                }
                now.rename(&from, &to)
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
            let profiles = host.load()?;
            let Some(read) = profiles.entry(&name).cloned() else {
                return Err(super::unknown(&name, &profiles));
            };
            confirm::confirm(
                *force,
                &format!("Remove profile `{name}` and its sign-in from this machine?"),
            )?;
            let legacy = profiles.legacy_credential(&name).map(str::to_string);
            // Keychain and vault work, unlocked: it can prompt.
            host.remove_data(&name, legacy.as_deref())?;
            host.update(&mut |now| match now.entry(&name) {
                // Already removed, by a run that got here first.
                None => Ok(()),
                Some(entry) if *entry == read => {
                    now.remove(&name);
                    Ok(())
                }
                Some(_) => Err(changed(&bin, &name, &format!("remove {name}"))),
            })?;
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
            // The keychain look above ran unlocked; `adopt_legacy` checks
            // under the lock that no profile owns the sign-in by now.
            let mut added = false;
            host.update(&mut |profiles| {
                added = profiles.adopt_legacy(name.clone(), &legacy)?;
                Ok(())
            })?;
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

/// `name` changed (another command wrote its settings, or adopted or
/// removed it) while `rename` or `remove` worked on its data unlocked.
fn changed(bin: &str, name: &ProfileName, retry: &str) -> CliError {
    CliError::Other(format!(
        "profile `{name}` changed while this command worked on its sign-in; the config is \
         left as the other change made it"
    ))
    .with_remedy(format!(
        "run `{bin} profiles {retry}` again to finish; it picks up from where this stopped"
    ))
}

fn encode(e: serde_json::Error) -> CliError {
    CliError::Other(format!("encoding the profile list: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// Another command's write, landing while `rename_data` or
    /// `remove_data` runs unlocked.
    type Concurrent = Box<dyn FnOnce(&mut Profiles)>;

    #[derive(Default)]
    struct Host {
        profiles: RefCell<Profiles>,
        legacy: Option<String>,
        moved: RefCell<Vec<(String, String)>>,
        removed: RefCell<Vec<(String, Option<String>)>>,
        fail_move: bool,
        saves: Cell<usize>,
        during: RefCell<Option<Concurrent>>,
    }

    impl Host {
        fn meanwhile(&self, write: impl FnOnce(&mut Profiles) + 'static) {
            *self.during.borrow_mut() = Some(Box::new(write));
        }
        fn concurrent_write(&self) {
            if let Some(write) = self.during.borrow_mut().take() {
                write(&mut self.profiles.borrow_mut());
            }
        }
    }

    impl ProfileHost for Host {
        fn bin(&self) -> &str {
            "ex"
        }
        fn load(&self) -> Result<Profiles, CliError> {
            Ok(self.profiles.borrow().clone())
        }
        fn save(&self, profiles: &Profiles) -> Result<(), CliError> {
            self.saves.set(self.saves.get() + 1);
            *self.profiles.borrow_mut() = profiles.clone();
            Ok(())
        }
        /// In memory, one thread: nothing else writes while it runs.
        fn update(&self, change: Change<'_>) -> Result<(), CliError> {
            update_unlocked(self, change)
        }
        fn rename_data(&self, from: &ProfileName, to: &ProfileName) -> Result<(), CliError> {
            self.concurrent_write();
            if self.fail_move {
                return Err(CliError::Other("disk full".into()));
            }
            self.moved
                .borrow_mut()
                .push((from.to_string(), to.to_string()));
            Ok(())
        }
        fn remove_data(&self, name: &ProfileName, legacy: Option<&str>) -> Result<(), CliError> {
            self.concurrent_write();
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

    fn n(s: &str) -> ProfileName {
        ProfileName::parse(s).unwrap()
    }

    fn rename(host: &Host, from: &str, to: &str) -> Result<(), CliError> {
        run(
            &ProfilesCommand::Rename {
                from: from.into(),
                to: to.into(),
            },
            host,
            &quiet_json(),
        )
    }

    fn remove(host: &Host, name: &str) -> Result<(), CliError> {
        run(
            &ProfilesCommand::Remove {
                name: name.into(),
                force: true,
            },
            host,
            &quiet_json(),
        )
    }

    fn org(id: &str) -> serde_json::Map<String, Value> {
        let mut map = serde_json::Map::new();
        map.insert("org".into(), Value::String(id.into()));
        map
    }

    /// A scheduler stores a setting on the profile while its data moves:
    /// the commit refuses rather than dropping that setting, and a re-run
    /// finishes the rename with it.
    #[test]
    fn a_rename_refuses_when_the_profile_changed_while_its_data_moved() {
        let host = Host::default();
        add(&host, "work");
        host.meanwhile(|p| p.set_settings(&n("work"), &org("org-1")).unwrap());
        let err = rename(&host, "work", "job").unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("changed"), "{err}");
        assert_eq!(names(&host), ["work"]);
        let kept: serde_json::Map<String, Value> =
            host.profiles.borrow().settings(&n("work")).unwrap();
        assert_eq!(kept, org("org-1"));

        rename(&host, "work", "job").unwrap();
        assert_eq!(names(&host), ["job"]);
        let moved: serde_json::Map<String, Value> =
            host.profiles.borrow().settings(&n("job")).unwrap();
        assert_eq!(moved, org("org-1"));
        assert_eq!(host.moved.borrow().len(), 2);
    }

    #[test]
    fn a_rename_refuses_when_the_new_name_was_added_meanwhile() {
        let host = Host::default();
        add(&host, "work");
        host.meanwhile(|p| {
            p.add(n("job"));
        });
        let err = rename(&host, "work", "job").unwrap_err();
        assert!(err.to_string().contains("was added"), "{err}");
        assert_eq!(names(&host), ["job", "work"]);
    }

    #[test]
    fn a_rename_another_run_finished_meanwhile_is_success() {
        let host = Host::default();
        add(&host, "work");
        host.meanwhile(|p| p.rename(&n("work"), &n("job")).unwrap());
        rename(&host, "work", "job").unwrap();
        assert_eq!(names(&host), ["job"]);
    }

    /// The adopted-credential marker is what a concurrent `adopt` writes:
    /// a remove that read the profile without it must not drop it.
    #[test]
    fn a_remove_refuses_when_the_profile_changed_while_its_sign_in_went() {
        let host = Host::default();
        add(&host, "work");
        host.meanwhile(|p| p.set_settings(&n("work"), &org("org-1")).unwrap());
        let err = remove(&host, "work").unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("changed"), "{err}");
        assert_eq!(names(&host), ["work"]);

        // A re-run finishes it: the data step runs again, then the commit.
        remove(&host, "work").unwrap();
        assert!(names(&host).is_empty());
        assert_eq!(host.removed.borrow().len(), 2);
    }

    #[test]
    fn a_remove_another_run_finished_meanwhile_is_success() {
        let host = Host::default();
        add(&host, "work");
        add(&host, "home");
        host.meanwhile(|p| {
            p.remove(&n("work"));
        });
        remove(&host, "work").unwrap();
        assert_eq!(names(&host), ["home"]);
    }

    /// Other profiles changing meanwhile is not a conflict: only the one
    /// being renamed or removed is re-checked, and the other change lands.
    #[test]
    fn a_change_to_another_profile_meanwhile_is_kept() {
        let host = Host::default();
        add(&host, "work");
        add(&host, "home");
        host.meanwhile(|p| p.set_settings(&n("home"), &org("org-2")).unwrap());
        rename(&host, "work", "job").unwrap();
        assert_eq!(names(&host), ["home", "job"]);
        let home: serde_json::Map<String, Value> =
            host.profiles.borrow().settings(&n("home")).unwrap();
        assert_eq!(home, org("org-2"));
    }

    #[test]
    fn the_unlocked_update_saves_only_a_change() {
        let host = Host {
            legacy: Some("credentials".into()),
            ..Host::default()
        };
        add(&host, "work");
        assert_eq!(host.saves.get(), 1);
        let adopt = || {
            run(
                &ProfilesCommand::Adopt {
                    name: "owner1".into(),
                },
                &host,
                &quiet_json(),
            )
            .unwrap()
        };
        adopt();
        assert_eq!(host.saves.get(), 2);
        // Adopted already: `unchanged`, nothing written.
        adopt();
        assert_eq!(host.saves.get(), 2);
        // A refused add writes nothing either.
        assert!(run(
            &ProfilesCommand::Add {
                name: "work".into()
            },
            &host,
            &quiet_json()
        )
        .is_err());
        assert_eq!(host.saves.get(), 2);
    }
}
