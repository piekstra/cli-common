use super::*;
use crate::profile::StorageName;
use std::cell::{Cell, RefCell};

/// Another command's write, landing while `remove_data` runs unlocked.
type Concurrent = Box<dyn FnOnce(&mut Profiles)>;

#[derive(Default)]
struct Host {
    profiles: RefCell<Profiles>,
    legacy: Option<String>,
    removed: RefCell<Vec<StoredProfile>>,
    /// `remove_data` stops before it drops the entry.
    fail_remove: Cell<bool>,
    /// `remove_data` never runs `drop_entry`.
    forgets_to_drop: bool,
    saves: Cell<usize>,
    /// The storage name of each thing the CLI keeps.
    kept: RefCell<Vec<String>>,
    /// The host removes a profile stored as a reserved name itself.
    tells_apart: bool,
    /// `leftovers` reserves a name `reserved_names` leaves out.
    undeclared: Option<&'static str>,
    during: RefCell<Option<Concurrent>>,
    /// Another command's write, landing between two reads of the profiles.
    after_load: RefCell<Option<Concurrent>>,
    /// The storage names holding a developer app, for `copy_app`; `None`:
    /// the CLI keeps none per profile, and the default answers.
    apps: Option<RefCell<Vec<String>>>,
    /// `copy_app` fails after it added the profile and wrote its copy.
    copy_fails_after_add: bool,
    /// The profiles `copy_app` read from.
    copied_from: RefCell<Vec<StoredProfile>>,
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

struct Help;
impl FlagHelp for Help {
    const SIGN_IN: &'static str = "auth login --browser --profile <NAME>";
}

impl ProfileHost for Host {
    type Help = Help;
    fn bin(&self) -> &str {
        "ex"
    }
    fn load(&self) -> Result<Profiles, CliError> {
        let read = self.profiles.borrow().clone();
        if let Some(write) = self.after_load.borrow_mut().take() {
            write(&mut self.profiles.borrow_mut());
        }
        Ok(read)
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
    fn remove_data(&self, gone: &StoredProfile, drop_entry: DropEntry<'_>) -> Result<(), CliError> {
        self.concurrent_write();
        self.removed.borrow_mut().push(gone.clone());
        self.kept
            .borrow_mut()
            .retain(|k| k != gone.storage().as_str());
        if self.fail_remove.get() {
            return Err(CliError::Other("interrupted".into()));
        }
        if self.forgets_to_drop {
            return Ok(());
        }
        drop_entry()
    }
    fn reserved_names(&self) -> &[&str] {
        &["client", "upload"]
    }
    fn remove_beside_reserved(
        &self,
        gone: &StoredProfile,
        drop_entry: DropEntry<'_>,
    ) -> Result<(), CliError> {
        if !self.tells_apart {
            return Err(reserved::not_told_apart(self.bin(), gone));
        }
        self.remove_data(gone, drop_entry)
    }
    fn leftovers_failure(&self, e: CliError) -> CliError {
        e.with_remedy("ex auth reset")
    }
    fn leftovers(&self, _: &LeftoversArgs, found: &mut Leftovers) -> Result<(), CliError> {
        if self.kept.borrow().iter().any(|k| k == "lost") {
            return Err(CliError::Keychain("the key is lost".into()));
        }
        for kept in self.kept.borrow().iter() {
            found.entry(StorageName::parse(kept).unwrap());
        }
        if let Some(name) = self.undeclared {
            found.reserve(name);
        }
        // The question is answered after this and before `remove_leftover`.
        self.concurrent_write();
        Ok(())
    }
    fn remove_leftover(&self, left: &Leftover) -> Result<(), CliError> {
        if left.storage_name.as_str() == "stuck" {
            return Err(CliError::Keychain("the key is lost".into()));
        }
        self.kept
            .borrow_mut()
            .retain(|k| k != left.storage_name.as_str());
        Ok(())
    }
    fn legacy_credential(&self) -> Result<Option<String>, CliError> {
        Ok(self.legacy.clone())
    }
    fn copy_app(&self, from: &StoredProfile, add: AddEntry<'_>) -> Result<AppCopied, CliError> {
        let Some(apps) = &self.apps else {
            return Err(CliError::Usage(
                "ex keeps no developer app per profile".into(),
            ));
        };
        self.copied_from.borrow_mut().push(from.clone());
        if !apps.borrow().iter().any(|a| a == from.storage().as_str()) {
            return Err(CliError::Usage(format!(
                "profile `{}` holds no app",
                from.name()
            )));
        }
        let new = add()?;
        apps.borrow_mut().push(new.storage().as_str().to_string());
        self.kept
            .borrow_mut()
            .push(new.storage().as_str().to_string());
        if self.copy_fails_after_add {
            return Err(CliError::Keychain("the vault could not be written".into()));
        }
        Ok(AppCopied {
            settings: vec!["app_id".into()],
            secrets: vec!["app-secret".into()],
        })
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
    run(&ProfilesCommand::add(name), host, &quiet_json()).unwrap();
}

fn stored(host: &Host, name: &str) -> StoredProfile {
    host.profiles.borrow().stored(&n(name)).unwrap()
}

/// The shared texts of `add` and `adopt` hold for a CLI that keeps a sign-in and for
/// one that keeps only an account's data (DESIGN.md §2.5).
#[test]
fn add_and_adopt_speak_of_a_sign_in_or_data() {
    let note = super::added_note("ex", &n("home"), "import --profile home <FOLDER>");
    assert!(note.contains("with no sign-in or data yet"), "{note}");
    assert!(
        note.contains("`ex import --profile home <FOLDER>`"),
        "{note}"
    );
    assert!(!note.contains("signed out"), "{note}");

    let host = Host::default();
    let adopt = ProfilesCommand::Adopt {
        name: "home".into(),
    };
    let err = run(&adopt, &host, &quiet_json()).unwrap_err();
    assert!(
        err.message()
            .contains("no sign-in or data from before profiles"),
        "{err}"
    );

    let host = Host {
        legacy: Some("snapshot.json".into()),
        ..Host::default()
    };
    add(&host, "home");
    let err = run(&adopt, &host, &quiet_json()).unwrap_err();
    assert!(
        err.message()
            .contains("adopt the earlier sign-in or data under a new name"),
        "{err}"
    );
}

/// A CLI that keeps an account's data and no sign-in (lnc's snapshot) adopts it with
/// the same `adopt_legacy`: `legacy_credential` names the data's location, adopt records
/// it and moves nothing, only the adopter has it, and a removal hands it to
/// `remove_data`, which decides what to delete (DESIGN.md §2.5).
#[test]
fn a_data_location_is_adopted_recorded_and_handed_to_remove_data() {
    let host = Host {
        legacy: Some("snapshot.json".into()),
        ..Host::default()
    };
    add(&host, "work");
    let adopt = ProfilesCommand::Adopt {
        name: "home".into(),
    };
    run(&adopt, &host, &quiet_json()).unwrap();
    assert_eq!(
        stored(&host, "home").legacy_credential(),
        Some("snapshot.json")
    );
    assert_eq!(stored(&host, "work").legacy_credential(), None);
    // Once adopted, no other profile can adopt it.
    let again = ProfilesCommand::Adopt {
        name: "other".into(),
    };
    let err = run(&again, &host, &quiet_json()).unwrap_err();
    assert!(
        err.message()
            .contains("sign-in or data kept from before profiles"),
        "{err}"
    );
    assert!(err.message().contains("is profile `home` already"), "{err}");

    let remove = ProfilesCommand::Remove {
        name: "home".into(),
        force: true,
    };
    run(&remove, &host, &quiet_json()).unwrap();
    let removed = host.removed.borrow();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].legacy_credential(), Some("snapshot.json"));
    assert_eq!(names(&host), ["work"]);
}

#[test]
fn add_names_the_sign_in_command_the_flag_s_help_names() {
    assert_eq!(
        sign_in(&Host::default(), &n("adult1")),
        "auth login --browser --profile adult1"
    );
}

#[test]
fn add_rename_remove() {
    let host = Host::default();
    add(&host, "adult1");
    add(&host, "adult2");
    let again = run(&ProfilesCommand::add("adult1"), &host, &quiet_json());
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
    let adult1 = stored(&host, "adult1");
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
    assert_eq!(*host.removed.borrow(), [adult1]);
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
fn a_rename_onto_an_existing_name_changes_nothing() {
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
    assert_eq!(names(&host), ["a", "b"]);
    assert_eq!(host.saves.get(), 2);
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
        host.removed.borrow()[0].legacy_credential(),
        Some("credentials")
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

/// A rename is one config write, which another command's write cannot
/// come between, and keeps the storage name; so does renaming it on and back.
#[test]
fn a_rename_is_one_write_that_keeps_the_storage_name() {
    let host = Host::default();
    add(&host, "work");
    let before = stored(&host, "work");
    rename(&host, "work", "job").unwrap();
    assert_eq!(host.saves.get(), 2);
    rename(&host, "job", "post").unwrap();
    rename(&host, "post", "work").unwrap();
    assert_eq!(stored(&host, "work"), before);
    assert_eq!(rename(&host, "job", "x").unwrap_err().exit_code(), 2);
}

/// Stopped after the data went, the profile is still listed, and the same
/// command finishes it.
#[test]
fn an_interrupted_remove_is_finished_by_the_same_command() {
    let host = Host::default();
    add(&host, "work");
    host.fail_remove.set(true);
    assert!(remove(&host, "work").is_err());
    assert_eq!(names(&host), ["work"]);
    host.fail_remove.set(false);
    remove(&host, "work").unwrap();
    assert!(names(&host).is_empty());
    let removed = host.removed.borrow();
    assert_eq!(removed[0], removed[1]);
}

#[test]
fn a_host_that_never_drops_the_entry_has_it_dropped() {
    let host = Host {
        forgets_to_drop: true,
        ..Host::default()
    };
    add(&host, "work");
    remove(&host, "work").unwrap();
    assert!(names(&host).is_empty());
}

/// A setting stored, or a rename made, while the sign-in is deleted does not
/// save the profile: it is the same one, whose sign-in is gone.
#[test]
fn a_remove_follows_a_change_to_the_same_profile() {
    let host = Host::default();
    add(&host, "work");
    host.meanwhile(|p| {
        p.set_settings(&n("work"), &org("org-1")).unwrap();
        p.rename(&n("work"), &n("job")).unwrap();
    });
    remove(&host, "work").unwrap();
    assert!(names(&host).is_empty());
}

/// Another run removed it and the name was added again: the new profile is
/// not the one this run was asked to remove.
#[test]
fn a_remove_leaves_a_profile_added_under_the_name_meanwhile() {
    let host = Host::default();
    add(&host, "work");
    let first = stored(&host, "work");
    host.meanwhile(|p| {
        p.remove(&n("work"));
        p.add(n("work"));
    });
    remove(&host, "work").unwrap();
    assert_eq!(names(&host), ["work"]);
    assert_eq!(*host.removed.borrow(), std::slice::from_ref(&first));
    assert_ne!(stored(&host, "work").storage(), first.storage());
}

/// Other profiles changing meanwhile is not a conflict: the change lands.
#[test]
fn a_change_to_another_profile_meanwhile_is_kept() {
    let host = Host::default();
    add(&host, "work");
    add(&host, "home");
    host.meanwhile(|p| p.set_settings(&n("home"), &org("org-2")).unwrap());
    remove(&host, "work").unwrap();
    assert_eq!(names(&host), ["home"]);
    let home: serde_json::Map<String, Value> = host.profiles.borrow().settings(&n("home")).unwrap();
    assert_eq!(home, org("org-2"));
}

/// The subcommand of a CLI that had profiles from the start has no `adopt`,
/// and otherwise runs as the full one does.
#[test]
fn the_subcommand_without_adopt() {
    use clap::Parser;
    #[derive(Parser)]
    struct Probe {
        #[command(subcommand)]
        cmd: ProfilesWithoutAdopt,
    }
    assert!(Probe::try_parse_from(["profiles", "adopt", "work"]).is_err());
    let host = Host::default();
    for args in [
        vec!["profiles", "add", "work"],
        vec!["profiles", "rename", "work", "job"],
        vec!["profiles", "ls"],
        vec!["profiles", "add", "home"],
        vec!["profiles", "rm", "job", "--force"],
    ] {
        let cmd = Probe::try_parse_from(args).unwrap().cmd;
        run_without_adopt(&cmd, &host, &quiet_json()).unwrap();
    }
    assert_eq!(names(&host), ["home"]);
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
    assert!(run(&ProfilesCommand::add("work"), &host, &quiet_json()).is_err());
    assert_eq!(host.saves.get(), 2);
}

#[test]
fn leftovers_are_what_no_profile_has_and_go_only_by_name_on_request() {
    let host = Host::default();
    add(&host, "work");
    host.profiles
        .borrow_mut()
        .adopt_legacy(n("owner1"), "threads/session")
        .unwrap();
    let work = stored(&host, "work").storage().to_string();
    *host.kept.borrow_mut() = [work.as_str(), "threads", "work.0", "work.0", "old"]
        .map(String::from)
        .to_vec();
    let look = || {
        let mut found = Leftovers::new("ex", &host.profiles.borrow()).unwrap();
        host.leftovers(&LeftoversArgs::default(), &mut found)
            .unwrap();
        found.browser_profile(StorageName::parse("old").unwrap());
        found.browser_profile(StorageName::parse(&work).unwrap());
        serde_json::to_value(found.list()).unwrap()
    };
    assert_eq!(
        look(),
        json!({
            "schema": "profile-leftovers/v1",
            "leftovers": [
                {"storage_name": "old", "entries": 1, "browser_profile": true, "files": 0},
                {"storage_name": "work.0", "entries": 2, "browser_profile": false, "files": 0}
            ],
            "unreadable": 0
        })
    );

    let remove = |storage: &str, force: bool| {
        let args = LeftoversArgs {
            remove: Some(storage.into()),
            force,
            ..LeftoversArgs::default()
        };
        run(&ProfilesCommand::Leftovers(args), &host, &quiet_json())
    };
    assert_eq!(remove("work.0", false).unwrap_err().exit_code(), 6);
    let configured = remove(&work, true).unwrap_err();
    assert_eq!(configured.exit_code(), 2);
    assert!(configured.to_string().contains("profile `work`"));
    let adopted = remove("threads", true).unwrap_err();
    assert_eq!(adopted.exit_code(), 2);
    assert!(adopted.to_string().contains("profile `owner1`"));
    assert_eq!(remove("nobody", true).unwrap_err().exit_code(), 4);
    assert_eq!(host.kept.borrow().len(), 5);
    remove("work.0", true).unwrap();
    assert_eq!(*host.kept.borrow(), [work.as_str(), "threads", "old"]);
    // Listing removes nothing.
    run(
        &ProfilesCommand::Leftovers(LeftoversArgs::default()),
        &host,
        &quiet_json(),
    )
    .unwrap();
    assert_eq!(host.kept.borrow().len(), 3);
}

/// What a profile keeps whose entry was damaged by hand would look like a
/// leftover, so nothing is listed or removed until it is mended.
#[test]
fn leftovers_refuse_a_config_with_a_damaged_profile() {
    for damaged in [
        r#"{"work":{"storage_name":5}}"#,
        r#"{"work":{"storage_name":"a/b"}}"#,
        r#"{"work":{"legacy_credential":5}}"#,
    ] {
        let host = Host::default();
        *host.profiles.borrow_mut() = serde_json::from_str(damaged).unwrap();
        *host.kept.borrow_mut() = vec!["work.0".into()];
        for remove in [None, Some("work.0".to_string())] {
            let args = LeftoversArgs {
                force: remove.is_some(),
                remove,
                ..LeftoversArgs::default()
            };
            let err = run(&ProfilesCommand::Leftovers(args), &host, &quiet_json()).unwrap_err();
            assert_eq!(err.exit_code(), 1);
            assert!(err.to_string().contains("profile `work`"), "{err}");
        }
        assert_eq!(host.kept.borrow().len(), 1);
    }
}

/// A profile adopts the earlier sign-in, kept under the same prefix, while
/// the question waits for its answer: what was asked about is no leftover now.
#[test]
fn a_leftover_a_profile_came_to_use_while_the_question_waited_stays() {
    let host = Host::default();
    *host.kept.borrow_mut() = vec!["old".into()];
    host.meanwhile(|p| {
        p.adopt_legacy(n("adult1"), "old/session").unwrap();
    });
    let args = LeftoversArgs {
        remove: Some("old".into()),
        force: true,
        ..LeftoversArgs::default()
    };
    let err = run(&ProfilesCommand::Leftovers(args), &host, &quiet_json()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(err.to_string().contains("profile `adult1`"), "{err}");
    assert_eq!(*host.kept.borrow(), ["old"]);
}

#[test]
fn a_new_name_is_never_a_reserved_one() {
    let host = Host {
        legacy: Some("session".into()),
        ..Host::default()
    };
    add(&host, "adult1");
    for reserved in ["drive", "client", "upload"] {
        let before = (names(&host), host.saves.get());
        let name = || reserved.to_string();
        for cmd in [
            ProfilesCommand::add(name()),
            ProfilesCommand::Adopt { name: name() },
            ProfilesCommand::Rename {
                from: "adult1".into(),
                to: name(),
            },
        ] {
            let err = run(&cmd, &host, &quiet_json()).unwrap_err();
            assert_eq!(err.exit_code(), 2, "{cmd:?}");
            assert!(
                err.message().contains(&format!("`{reserved}` cannot be")),
                "{cmd:?}: {err}"
            );
        }
        assert_eq!((names(&host), host.saves.get()), before);
    }
    // The other mistake in the command is named first.
    let err = rename(&host, "nobody", "drive").unwrap_err();
    assert!(err.message().contains("no profile `nobody`"), "{err}");
}

#[test]
fn a_profile_that_has_a_reserved_name_works_and_is_renamed_away() {
    let host = Host {
        legacy: Some("session".into()),
        ..Host::default()
    };
    *host.profiles.borrow_mut() =
        serde_json::from_str(r#"{"drive":{"legacy_credential":"session"},"upload":{}}"#).unwrap();
    super::super::require(Some("drive"), &host.profiles.borrow(), "ex").unwrap();
    let adopt = ProfilesCommand::Adopt {
        name: "drive".into(),
    };
    run(&adopt, &host, &quiet_json()).expect("unchanged");
    let again = ProfilesCommand::add("upload");
    let err = run(&again, &host, &quiet_json()).unwrap_err();
    assert!(err.message().contains("exists already"), "{err}");

    rename(&host, "upload", "home").unwrap();
    assert_eq!(stored(&host, "home").storage().as_str(), "upload");
    // Its storage name is the reserved one still, and so is its removal.
    let err = remove(&host, "home").unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.message().contains("nothing was removed"), "{err}");
    assert!(host.removed.borrow().is_empty());
    assert_eq!(names(&host), ["drive", "home"]);
    // `drive` is the library's: the vault tells its entries apart.
    remove(&host, "drive").unwrap();
}

#[test]
fn a_host_that_tells_its_own_entries_apart_removes_the_profile() {
    let host = Host {
        tells_apart: true,
        ..Host::default()
    };
    *host.profiles.borrow_mut() = serde_json::from_str(r#"{"upload":{}}"#).unwrap();
    remove(&host, "upload").unwrap();
    assert_eq!(host.removed.borrow().len(), 1);
    assert!(names(&host).is_empty());
}

/// `profiles remove` would not protect it, so a CLI's tests stop on it.
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "reserved_names")]
fn a_name_leftovers_reserves_is_in_reserved_names() {
    let host = Host {
        undeclared: Some("ledger"),
        ..Host::default()
    };
    let list = ProfilesCommand::Leftovers(LeftoversArgs::default());
    let _ = run(&list, &host, &quiet_json());
}

/// The library's own reserved name need not be declared.
#[test]
fn drive_is_reserved_without_being_declared() {
    let host = Host {
        undeclared: Some("drive"),
        ..Host::default()
    };
    let list = ProfilesCommand::Leftovers(LeftoversArgs::default());
    run(&list, &host, &quiet_json()).unwrap();
}

#[test]
fn the_help_for_a_new_name_says_some_are_reserved() {
    use clap::CommandFactory;
    #[derive(clap::Parser)]
    struct With {
        #[command(subcommand)]
        _cmd: ProfilesCommand,
    }
    #[derive(clap::Parser)]
    struct Without {
        #[command(subcommand)]
        _cmd: ProfilesWithoutAdopt,
    }
    for (mut cli, commands) in [
        (With::command(), &["add", "rename", "adopt"][..]),
        (Without::command(), &["add", "rename"][..]),
    ] {
        for name in commands {
            let help = cli.find_subcommand_mut(name).unwrap().render_long_help();
            let help = help.to_string();
            let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(help.contains("such as `drive`"), "{name}: {help}");
        }
    }
}

/// What `remove_data` is given spares it, so `Vault::remove_profile` does.
#[test]
fn a_removal_knows_the_sign_in_another_profile_adopted_beside_it() {
    let host = Host::default();
    *host.profiles.borrow_mut() =
        serde_json::from_str(r#"{"work":{},"owner1":{"legacy_credential":"work/signin"}}"#)
            .unwrap();
    remove(&host, "work").unwrap();
    let gone = host.removed.borrow()[0].clone();
    assert_eq!(gone.storage().spared(), ["work/signin"]);
    let (json, text) = removed(&n("work"), &gone, &["owner1"]);
    assert_eq!(
        json,
        json!({"action": "removed", "name": "work", "kept_for": ["owner1"]})
    );
    assert_eq!(
        text,
        "removed profile `work`; `work/signin` is the sign-in profile `owner1` adopted and \
         stays, also if `work` used it too"
    );
    let (json, text) = removed(&n("work"), &gone, &[]);
    assert_eq!(json, json!({"action": "removed", "name": "work"}));
    assert_eq!(text, "removed profile `work`");
    assert_eq!(names(&host), ["owner1"]);
}

/// The question waits for a person, and a release before v0.55.0 can adopt
/// meanwhile what this one refuses.
#[test]
fn a_removal_knows_a_sign_in_adopted_while_its_question_waited() {
    let host = Host::default();
    *host.profiles.borrow_mut() = serde_json::from_str(r#"{"work":{}}"#).unwrap();
    assert!(stored(&host, "work").storage().spared().is_empty());
    *host.after_load.borrow_mut() = Some(Box::new(|profiles| {
        *profiles =
            serde_json::from_str(r#"{"work":{},"owner1":{"legacy_credential":"work/signin"}}"#)
                .unwrap();
    }));
    remove(&host, "work").unwrap();
    assert!(host.after_load.borrow().is_none());
    assert_eq!(host.removed.borrow()[0].storage().spared(), ["work/signin"]);
    assert_eq!(names(&host), ["owner1"]);
}

#[test]
fn adopt_refuses_what_is_kept_under_another_profile() {
    let host = Host {
        legacy: Some("work/signin".into()),
        ..Host::default()
    };
    *host.profiles.borrow_mut() = serde_json::from_str(r#"{"work":{}}"#).unwrap();
    let before = host.profiles.borrow().clone();
    let adopt = ProfilesCommand::Adopt {
        name: "owner1".into(),
    };
    let err = run(&adopt, &host, &quiet_json()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(err.to_string().contains("under profile `work`"), "{err}");
    assert_eq!(err.reason(), Some(KEPT_UNDER_ANOTHER_PROFILE));
    let remedy = err.remedy().unwrap();
    assert!(remedy.contains("`ex profiles add owner1`"), "{remedy}");
    assert_eq!(*host.profiles.borrow(), before);
    assert_eq!(host.saves.get(), 0);
    // Nor while `work` is being removed: it is listed until that is done.
    host.meanwhile(|profiles| {
        let err = profiles.adopt_legacy(n("owner1"), "work/signin");
        assert_eq!(err.unwrap_err().exit_code(), 2);
    });
    remove(&host, "work").unwrap();
    assert!(host.during.borrow().is_none());
    assert!(names(&host).is_empty());
}

/// `<bin> profiles migrate <NAME>`, a command of the CLI's own.
fn migrate(host: &Host, name: &str) -> Result<(), CliError> {
    let name = ProfileName::parse(name)?;
    check_new_name(host, &host.load()?, &name)?;
    host.update(&mut |profiles| {
        check_new_name(host, profiles, &name)?;
        profiles.add(name.clone());
        Ok(())
    })
}

#[test]
fn a_command_of_the_cli_s_own_refuses_a_reserved_name_as_add_does() {
    let host = Host::default();
    for reserved in ["drive", "client", "upload"] {
        let add = ProfilesCommand::add(reserved);
        let by_add = run(&add, &host, &quiet_json()).unwrap_err();
        let err = migrate(&host, reserved).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert_eq!(err.to_json(), by_add.to_json());
    }
    assert!(names(&host).is_empty());
    migrate(&host, "adult1").unwrap();
    // One that has the name already keeps it.
    *host.profiles.borrow_mut() = serde_json::from_str(r#"{"drive":{}}"#).unwrap();
    migrate(&host, "drive").unwrap();
    assert_eq!(names(&host), ["drive"]);
}

/// The CLI gives its own command for what stopped `leftovers`, in the list and
/// in the removal.
#[test]
fn a_failure_of_leftovers_has_the_clis_own_remedy() {
    let host = Host::default();
    let leftovers = |remove: Option<&str>| {
        let args = LeftoversArgs {
            remove: remove.map(str::to_string),
            force: remove.is_some(),
            ..LeftoversArgs::default()
        };
        run(&ProfilesCommand::Leftovers(args), &host, &quiet_json()).unwrap_err()
    };
    *host.kept.borrow_mut() = vec!["stuck".into()];
    assert_eq!(leftovers(Some("stuck")).remedy(), Some("ex auth reset"));
    *host.kept.borrow_mut() = vec!["lost".into()];
    assert_eq!(leftovers(None).remedy(), Some("ex auth reset"));
}

fn add_from(host: &Host, name: &str, from: &str) -> Result<(), CliError> {
    let add = ProfilesCommand::Add {
        name: name.into(),
        app_from: Some(from.into()),
    };
    run(&add, host, &quiet_json())
}

fn with_apps() -> Host {
    Host {
        apps: Some(RefCell::new(Vec::new())),
        ..Host::default()
    }
}

/// `add --app-from` gives the new profile a copy of the app under its own
/// storage name, and the source keeps its own.
#[test]
fn add_with_app_from_copies_the_app_under_the_new_storage_name() {
    let host = with_apps();
    add(&host, "work");
    let work = stored(&host, "work");
    host.apps
        .as_ref()
        .unwrap()
        .borrow_mut()
        .push(work.storage().as_str().into());
    add_from(&host, "home", "work").unwrap();
    assert_eq!(names(&host), ["home", "work"]);
    let home = stored(&host, "home");
    assert_ne!(home.storage(), work.storage());
    let apps = host.apps.as_ref().unwrap().borrow();
    assert_eq!(*apps, [work.storage().as_str(), home.storage().as_str()]);
    assert_eq!(*host.copied_from.borrow(), [work]);
}

/// A source without an app, an unknown source, a name in use and a CLI with
/// no app per profile are all exit 2 with no profile added. The two names are
/// checked before the host reads anything.
#[test]
fn add_with_app_from_refuses_before_it_adds() {
    let host = with_apps();
    add(&host, "work");
    let err = add_from(&host, "home", "work").unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(err.message().contains("holds no app"), "{err}");
    assert_eq!(names(&host), ["work"]);

    let reads = host.copied_from.borrow().len();
    for (name, from) in [
        ("home", "nobody"),
        ("work", "work"),
        ("drive", "work"),
        ("Bad", "work"),
    ] {
        let err = add_from(&host, name, from).unwrap_err();
        assert_eq!(err.exit_code(), 2, "{name} from {from}: {err}");
    }
    assert_eq!(host.copied_from.borrow().len(), reads, "nothing was read");
    assert_eq!(names(&host), ["work"]);

    let host = Host::default();
    add(&host, "work");
    let err = add_from(&host, "home", "work").unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(names(&host), ["work"]);
}

/// The trait's own answer: a CLI that keeps no app per profile refuses
/// without calling `add`.
#[test]
fn the_default_copy_app_refuses_without_adding() {
    struct NoApp(RefCell<Profiles>);
    impl ProfileHost for NoApp {
        type Help = Help;
        fn bin(&self) -> &str {
            "ex"
        }
        fn load(&self) -> Result<Profiles, CliError> {
            Ok(self.0.borrow().clone())
        }
        fn save(&self, profiles: &Profiles) -> Result<(), CliError> {
            *self.0.borrow_mut() = profiles.clone();
            Ok(())
        }
        fn update(&self, change: Change<'_>) -> Result<(), CliError> {
            update_unlocked(self, change)
        }
        fn leftovers(&self, _: &LeftoversArgs, _: &mut Leftovers) -> Result<(), CliError> {
            Ok(())
        }
        fn remove_leftover(&self, _: &Leftover) -> Result<(), CliError> {
            Ok(())
        }
    }
    let host = NoApp(RefCell::new(Profiles::default()));
    run(&ProfilesCommand::add("work"), &host, &quiet_json()).unwrap();
    let add = ProfilesCommand::Add {
        name: "home".into(),
        app_from: Some("work".into()),
    };
    let err = run(&add, &host, &quiet_json()).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(
        err.message().contains("no developer app per profile"),
        "{err}"
    );
    assert_eq!(host.0.borrow().names().count(), 1);
}

/// A copy that fails once the profile is added takes the profile out again,
/// with what was written for it, and returns the copy's error.
#[test]
fn a_copy_that_fails_after_the_add_is_undone() {
    let host = Host {
        copy_fails_after_add: true,
        ..with_apps()
    };
    add(&host, "work");
    let work = stored(&host, "work");
    host.apps
        .as_ref()
        .unwrap()
        .borrow_mut()
        .push(work.storage().as_str().into());
    let err = add_from(&host, "home", "work").unwrap_err();
    assert!(err.message().contains("could not be written"), "{err}");
    assert_eq!(err.remedy(), None);
    assert_eq!(names(&host), ["work"]);
    assert!(host.kept.borrow().is_empty(), "the copy went with it");
    assert_eq!(host.removed.borrow().len(), 1);

    // When the undo fails too, the error says the profile stays and how to
    // remove it.
    host.fail_remove.set(true);
    let err = add_from(&host, "home", "work").unwrap_err();
    assert!(
        err.remedy().unwrap().contains("`ex profiles remove home`"),
        "{err:?}"
    );
    assert!(err.message().contains("could not be written"), "{err}");
    assert!(
        err.message().contains("could not be taken out again"),
        "{err}"
    );
    assert_eq!(names(&host), ["home", "work"]);
}

/// A host that answers `Ok` without calling `add` gets an error, and no
/// profile is added under a claim that an app was copied.
#[test]
fn a_copy_that_never_adds_is_an_error() {
    struct Lazy(Host);
    impl ProfileHost for Lazy {
        type Help = Help;
        fn bin(&self) -> &str {
            "ex"
        }
        fn load(&self) -> Result<Profiles, CliError> {
            self.0.load()
        }
        fn save(&self, profiles: &Profiles) -> Result<(), CliError> {
            self.0.save(profiles)
        }
        fn update(&self, change: Change<'_>) -> Result<(), CliError> {
            update_unlocked(self, change)
        }
        fn leftovers(&self, _: &LeftoversArgs, _: &mut Leftovers) -> Result<(), CliError> {
            Ok(())
        }
        fn remove_leftover(&self, _: &Leftover) -> Result<(), CliError> {
            Ok(())
        }
        fn copy_app(&self, _: &StoredProfile, _: AddEntry<'_>) -> Result<AppCopied, CliError> {
            Ok(AppCopied::default())
        }
    }
    let host = Lazy(Host::default());
    run(&ProfilesCommand::add("work"), &host, &quiet_json()).unwrap();
    let err = add_from(&host.0, "home", "work").unwrap_err();
    assert_eq!(err.exit_code(), 2, "the test host's own refusal: {err}");
    let add = ProfilesCommand::Add {
        name: "home".into(),
        app_from: Some("work".into()),
    };
    let err = run(&add, &host, &quiet_json()).unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(
        err.message().contains("without adding the profile"),
        "{err}"
    );
    assert_eq!(names(&host.0), ["work"]);
}
