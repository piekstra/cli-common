//! The cases the storage name was designed against (DESIGN.md §2.5), over a
//! config file and a vault of the test's own: no case may reach another
//! account's sign-in.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pk_cli_auth::profile::{
    remove_vault_leftover, store_renewal, store_signin, vault_leftovers, Slot,
    ADOPTED_BY_ANOTHER_PROFILE,
};
use pk_cli_auth::refresh_lock::{RefreshLock, Renewing};
use pk_cli_auth::vault::{MemoryKeys, Vault};
use pk_cli_config::profile::command::{
    run, update_in, Change, DropEntry, ProfileHost, ProfilesCommand,
};
use pk_cli_config::profile::leftovers::{Leftover, Leftovers, LeftoversArgs};
use pk_cli_config::profile::{
    require, DefaultHelp, ProfileName, Profiles, StorageName, StoredProfile, NEWER_KEY,
};
use pk_cli_config::ConfigStore;
use pk_cli_core::{CliError, CommonArgs};
use pk_cli_secrets::CredentialStore;
use serde::{Deserialize, Serialize};

mod release_0_51;

#[derive(Serialize, Deserialize, Default, Debug)]
struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<String>,
    #[serde(default, skip_serializing_if = "Profiles::is_empty")]
    profiles: Profiles,
}

/// The same config as a CLI on cli-common v0.51.0 reads it.
#[derive(Serialize, Deserialize, Default, Debug)]
struct Config051 {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<String>,
    #[serde(default)]
    profiles: release_0_51::Profiles,
}

/// And as one from before profiles does.
#[derive(Serialize, Deserialize, Default, Debug)]
struct ConfigBeforeProfiles {
    #[serde(default)]
    account: Option<String>,
}

/// One machine: a vault and a refresh lock, shared by every config.
struct Machine {
    dir: tempfile::TempDir,
    vault: Vault,
    keys: Arc<MemoryKeys>,
    /// The storage names a browser profile is kept under.
    browsers: RefCell<Vec<StorageName>>,
    /// The storage names a file is kept under.
    files: RefCell<Vec<StorageName>>,
}

/// The CLI run with one config file.
struct Cli<'a> {
    machine: &'a Machine,
    config: ConfigStore,
    path: PathBuf,
    /// The sign-in from before profiles.
    legacy: Cell<&'static str>,
    reserved: Cell<&'static [&'static str]>,
    /// Another command, run while a removal has deleted and still holds the
    /// lock.
    during_removal: Cell<Option<fn(&Cli<'_>)>>,
}

impl Machine {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let keys = Arc::new(MemoryKeys::new());
        let vault = Vault::new(Arc::clone(&keys), dir.path().join("vault"));
        Self {
            dir,
            vault,
            keys,
            browsers: RefCell::default(),
            files: RefCell::default(),
        }
    }

    fn cli(&self, file: &str) -> Cli<'_> {
        let path = self.dir.path().join(file);
        Cli {
            machine: self,
            config: ConfigStore::new("ex")
                .with_override(Some(path.clone()))
                .with_lock_dir(self.dir.path()),
            path,
            legacy: Cell::new("session"),
            reserved: Cell::new(&["client", "upload"]),
            during_removal: Cell::new(None),
        }
    }

    fn lock(&self) -> RefreshLock {
        RefreshLock::at(self.dir.path().join("token-refresh.lock"))
    }
}

impl ProfileHost for Cli<'_> {
    type Help = DefaultHelp;
    fn bin(&self) -> &str {
        "ex"
    }
    fn load(&self) -> Result<Profiles, CliError> {
        Ok(self.config.load::<Config>()?.profiles)
    }
    fn save(&self, _: &Profiles) -> Result<(), CliError> {
        unreachable!("every change is an update")
    }
    fn update(&self, change: Change<'_>) -> Result<(), CliError> {
        update_in(&self.config, |cfg: &mut Config| &mut cfg.profiles, change)
    }
    fn remove_data(&self, gone: &StoredProfile, drop_entry: DropEntry<'_>) -> Result<(), CliError> {
        self.machine
            .lock()
            .forget_then(
                || {
                    let removed = self.machine.vault.remove_owned(gone);
                    if let Some(run) = self.during_removal.get() {
                        run(self);
                    }
                    removed
                },
                drop_entry,
            )
            .map(drop)
    }
    /// `client/secret` is the OAuth client every profile uses, and
    /// `upload/…` a ledger from before profiles.
    fn reserved_names(&self) -> &[&str] {
        self.reserved.get()
    }
    fn leftovers(&self, args: &LeftoversArgs, found: &mut Leftovers) -> Result<(), CliError> {
        for storage in self.machine.browsers.borrow().iter() {
            found.browser_profile(storage.clone());
        }
        for storage in self.machine.files.borrow().iter() {
            found.file(storage.clone());
        }
        vault_leftovers(&self.machine.vault, args, &[], found)
    }
    fn remove_leftover(&self, left: &Leftover) -> Result<(), CliError> {
        let mut browsers = self.machine.browsers.borrow_mut();
        browsers.retain(|b| *b != left.storage_name);
        let mut files = self.machine.files.borrow_mut();
        files.retain(|f| *f != left.storage_name);
        self.machine
            .lock()
            .forget(|| remove_vault_leftover(&self.machine.vault, left))
            .map(drop)
    }
    fn legacy_credential(&self) -> Result<Option<String>, CliError> {
        Ok(Some(self.legacy.get().into()))
    }
}

fn name(s: &str) -> ProfileName {
    ProfileName::parse(s).unwrap()
}

impl Cli<'_> {
    fn profiles(&self, args: ProfilesCommand) {
        self.try_profiles(args).unwrap();
    }
    fn try_profiles(&self, args: ProfilesCommand) -> Result<(), CliError> {
        let common = CommonArgs {
            json: true,
            quiet: true,
            ..CommonArgs::default()
        };
        run(&args, self, &common)
    }
    fn add(&self, n: &str) {
        self.profiles(ProfilesCommand::Add { name: n.into() });
    }
    fn rename(&self, from: &str, to: &str) {
        self.profiles(ProfilesCommand::Rename {
            from: from.into(),
            to: to.into(),
        });
    }
    fn remove(&self, n: &str) {
        self.profiles(ProfilesCommand::Remove {
            name: n.into(),
            force: true,
        });
    }
    fn stored(&self, n: &str) -> StoredProfile {
        self.load().unwrap().stored(&name(n)).unwrap()
    }
    /// The end of an `auth login` that started with `started`.
    fn store(&self, started: &StoredProfile, who: &str) -> Result<(), CliError> {
        store_signin(
            &self.machine.lock(),
            || self.load(),
            started,
            |_| {
                self.machine
                    .vault
                    .put_json(&started.storage().entry("session"), &who)
            },
        )
    }
    fn login(&self, n: &str, who: &str) {
        self.store(&self.stored(n), who).unwrap();
    }
    /// `auth logout --forget`: the entries this CLI keeps for a sign-in.
    fn logout_forget(&self, n: &str) {
        let profile = self.stored(n);
        let vault = &self.machine.vault;
        self.machine
            .lock()
            .forget(|| vault.remove_entries(profile.storage(), &["session", "credential"]))
            .unwrap();
        vault.clear_if_empty().unwrap();
    }
    /// The config file edited by hand.
    fn edit(&self, change: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>)) {
        let mut config: serde_json::Value = serde_json::from_str(&self.file()).unwrap();
        change(config["profiles"].as_object_mut().unwrap());
        write(&self.path, &config.to_string());
    }
    fn listed(&self) -> Vec<Leftover> {
        let mut found = Leftovers::new("ex", &self.load().unwrap()).unwrap();
        // As `run` does before it asks the host.
        for own in self.reserved_names() {
            found.reserve(own);
        }
        self.leftovers(&LeftoversArgs::default(), &mut found)
            .unwrap();
        found.list().leftovers
    }
    /// Whose sign-in `--profile <n>` finds.
    fn whose(&self, n: &str) -> Option<String> {
        let vault = &self.machine.vault;
        match Slot::of(&self.load().unwrap(), &name(n), "session").unwrap() {
            Slot::Vault(entry) => vault.get_json(&entry).unwrap(),
            Slot::Keychain(entry) => vault.get_json(&entry).unwrap(),
        }
    }
    fn file(&self) -> String {
        std::fs::read_to_string(&self.path).unwrap()
    }
}

fn write(path: &Path, json: &str) {
    std::fs::write(path, json).unwrap();
}

/// A sign-in that looks up where to store after the fact, with no check
/// under the lock, has nowhere to once its profile is gone.
#[test]
fn a_write_for_a_profile_that_is_gone_is_refused() {
    let machine = Machine::new();
    let cli = machine.cli("config.json");
    cli.add("adult1");
    cli.login("adult1", "one");
    cli.remove("adult1");
    let keychain = pk_cli_secrets::CredentialStore::for_binary("never-reached");
    let err = Slot::of(&cli.load().unwrap(), &name("adult1"), "session")
        .and_then(|slot| slot.set_json(&keychain, &machine.vault, &"late"))
        .unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(machine.vault.names().unwrap().is_empty());
}

/// A config and vault as a 0.51 release left them: two profiles, signed in.
fn left_by_0_51(machine: &Machine) -> Cli<'_> {
    let cli = machine.cli("config.json");
    write(
        &cli.path,
        r#"{"account":"a","profiles":{"adult1":{},"adult2":{"org":"o"}}}"#,
    );
    machine.vault.put_json("adult1/session", &"one").unwrap();
    machine.vault.put_json("adult2/session", &"two").unwrap();
    cli
}

#[test]
fn an_existing_config_keeps_working_and_stays_readable_by_the_older_release() {
    let machine = Machine::new();
    let cli = left_by_0_51(&machine);
    assert_eq!(cli.whose("adult1").as_deref(), Some("one"));
    // Signing in again and storing a setting record no storage name.
    cli.login("adult1", "one again");
    cli.config
        .update(|cfg: &mut Config| {
            cfg.account = Some("b".into());
            cfg.profiles
                .set_settings(&name("adult1"), &serde_json::json!({"org": "n"}))
        })
        .unwrap();
    assert!(!cli.file().contains(NEWER_KEY), "{}", cli.file());
    let old: Config051 = cli.config.load().unwrap();
    let adult1 = release_0_51::ProfileName::parse("adult1").unwrap();
    let entry = release_0_51::slot(&old.profiles, &adult1, "session");
    assert_eq!(
        machine.vault.get_json::<String>(&entry).unwrap().as_deref(),
        Some("one again")
    );
}

#[test]
fn the_old_name_added_again_renames_back_and_chains_keep_each_sign_in() {
    let machine = Machine::new();
    let cli = left_by_0_51(&machine);
    cli.rename("adult1", "adult3");
    cli.add("adult1");
    assert_eq!(cli.whose("adult1"), None, "a new profile starts signed out");
    cli.login("adult1", "new");
    // A chain through every name, onto names other profiles had.
    cli.rename("adult2", "home");
    cli.rename("adult3", "adult2");
    cli.rename("home", "adult3");
    assert_eq!(cli.whose("adult1").as_deref(), Some("new"));
    assert_eq!(cli.whose("adult2").as_deref(), Some("one"));
    assert_eq!(cli.whose("adult3").as_deref(), Some("two"));
    cli.remove("adult1");
    cli.rename("adult2", "adult1");
    cli.rename("adult3", "adult2");
    assert_eq!(cli.whose("adult1").as_deref(), Some("one"));
    assert_eq!(cli.whose("adult2").as_deref(), Some("two"));
    // Back where it started, so the older release may read it again.
    assert!(!cli.file().contains(NEWER_KEY), "{}", cli.file());
    cli.config.load::<Config051>().unwrap();
}

#[test]
fn a_rename_needs_no_key_and_writes_nothing_in_the_vault() {
    let machine = Machine::new();
    let cli = left_by_0_51(&machine);
    let before = machine.vault.names().unwrap();
    let reads = machine.keys.reads();
    cli.rename("adult1", "adult3");
    cli.add("adult1");
    assert_eq!(machine.keys.reads(), reads);
    assert_eq!(machine.vault.names().unwrap(), before);
}

#[test]
fn two_configs_sharing_a_vault_never_reach_each_other_s_new_profiles() {
    let machine = Machine::new();
    let (a, b) = (machine.cli("a.json"), machine.cli("b.json"));
    // Both add the name before either signs in.
    a.add("adult1");
    b.add("adult1");
    a.login("adult1", "a's");
    assert_eq!(b.whose("adult1"), None);
    b.login("adult1", "b's");
    assert_eq!(a.whose("adult1").as_deref(), Some("a's"));
    b.remove("adult1");
    assert_eq!(a.whose("adult1").as_deref(), Some("a's"));

    // One that both configs had from before: a rename in one leaves the
    // other's as it was.
    for cli in [&a, &b] {
        write(&cli.path, r#"{"profiles":{"home":{}}}"#);
    }
    a.login("home", "shared");
    a.rename("home", "house");
    a.add("home");
    assert_eq!(a.whose("home"), None);
    assert_eq!(a.whose("house").as_deref(), Some("shared"));
    assert_eq!(b.whose("home").as_deref(), Some("shared"));
}

#[test]
fn a_config_made_again_finds_none_of_the_earlier_sign_ins() {
    let machine = Machine::new();
    let cli = left_by_0_51(&machine);
    std::fs::remove_file(&cli.path).unwrap();
    cli.add("adult1");
    assert_eq!(cli.whose("adult1"), None);
}

/// Another process renames, or removes and adds again, while a sign-in
/// waits for a person.
#[test]
fn a_sign_in_lands_in_the_profile_it_started_for_or_nowhere() {
    let machine = Machine::new();
    let cli = machine.cli("config.json");
    cli.add("adult1");
    let started = cli.stored("adult1");
    cli.rename("adult1", "adult3");
    cli.add("adult1");
    cli.store(&started, "one").unwrap();
    assert_eq!(cli.whose("adult3").as_deref(), Some("one"));
    assert_eq!(cli.whose("adult1"), None);

    cli.remove("adult3");
    cli.add("adult3");
    assert_eq!(cli.store(&started, "late").unwrap_err().exit_code(), 1);
    assert_eq!(cli.whose("adult3"), None);
    assert!(machine.vault.names().unwrap().is_empty());
}

/// A sign-in stored after the delete by a release or a path without the
/// check: left behind, and never another profile's.
#[test]
fn what_is_left_behind_is_never_attached_to_a_new_profile() {
    let machine = Machine::new();
    let cli = machine.cli("config.json");
    cli.add("adult1");
    let gone = cli.stored("adult1");
    cli.remove("adult1");
    machine
        .vault
        .put_json(&gone.storage().entry("session"), &"late")
        .unwrap();
    cli.add("adult1");
    assert_eq!(cli.whose("adult1"), None);
    cli.remove("adult1");
    assert_eq!(machine.vault.names().unwrap().len(), 1);
    cli.profiles(ProfilesCommand::Leftovers(LeftoversArgs {
        remove: Some(gone.storage().to_string()),
        force: true,
        ..LeftoversArgs::default()
    }));
    assert!(machine.vault.names().unwrap().is_empty());
}

/// An older release's profile named `drive` left its browser profile, and the
/// vault keeps `drive/…` for `pk-cli-drive`: only the browser profile goes.
/// The same for a name the CLI uses itself.
#[test]
fn a_browser_profile_left_under_a_reserved_name_goes_alone() {
    let machine = Machine::new();
    let cli = machine.cli("config.json");
    let entries = ["drive/work/client", "drive/work/token", "upload/1"];
    for entry in entries {
        machine.vault.put_json(entry, &"kept").unwrap();
    }
    for reserved in ["drive", "upload"] {
        let storage = StorageName::parse(reserved).unwrap();
        machine.browsers.borrow_mut().push(storage.clone());
        let listed = cli.listed();
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0].storage_name, storage);
        assert_eq!((listed[0].entries, listed[0].browser_profile), (0, true));

        cli.profiles(ProfilesCommand::Leftovers(LeftoversArgs {
            remove: Some(reserved.into()),
            force: true,
            ..LeftoversArgs::default()
        }));
        assert!(machine.browsers.borrow().is_empty());
        assert_eq!(machine.vault.names().unwrap(), entries);
        // Now only the entries are there, and they are no leftover.
        let again = cli.try_profiles(ProfilesCommand::Leftovers(LeftoversArgs {
            remove: Some(reserved.into()),
            force: true,
            ..LeftoversArgs::default()
        }));
        assert_eq!(again.unwrap_err().exit_code(), 4);
    }
}

#[test]
fn an_adopted_profile_is_renamed_and_its_freed_name_added_again() {
    let machine = Machine::new();
    let cli = machine.cli("config.json");
    machine.vault.put_json("session", &"earlier").unwrap();
    cli.profiles(ProfilesCommand::Adopt {
        name: "owner1".into(),
    });
    assert_eq!(cli.whose("owner1").as_deref(), Some("earlier"));
    cli.rename("owner1", "owner");
    cli.add("owner1");
    assert_eq!(cli.whose("owner").as_deref(), Some("earlier"));
    assert_eq!(cli.whose("owner1"), None);
}

/// A 0.51 `rename_data` that stopped partway: what it had moved is under a
/// name no profile has, and a profile added with that name does not get it.
#[test]
fn a_rename_the_older_release_left_half_done_crosses_no_accounts() {
    let machine = Machine::new();
    let cli = left_by_0_51(&machine);
    machine.vault.put_json("home/session", &"one").unwrap();
    machine.vault.delete("adult1/session").unwrap();
    assert_eq!(cli.whose("adult1"), None);
    cli.add("home");
    assert_eq!(cli.whose("home"), None);
}

/// The reason for [`NEWER_KEY`]. Without it, 0.51 opens the wrong account:
/// this is what it does with the recorded names alone.
#[test]
fn without_the_key_the_older_release_would_open_another_account() {
    let machine = Machine::new();
    let cli = left_by_0_51(&machine);
    cli.rename("adult1", "adult3");
    cli.add("adult1");
    cli.login("adult1", "new");

    // A config serialised to be shown has no such key; 0.51 reads that.
    let shown = serde_json::to_string(&cli.load().unwrap()).unwrap();
    let mut old: release_0_51::Profiles = serde_json::from_str(&shown).unwrap();
    let old_name = |s: &str| release_0_51::ProfileName::parse(s).unwrap();
    let entry = release_0_51::slot(&old, &old_name("adult1"), "session");
    let found: Option<String> = machine.vault.get_json(&entry).unwrap();
    assert_eq!(found.as_deref(), Some("one"), "adult3's sign-in");
    // And its settings write drops the recorded name.
    old.set_settings(&old_name("adult3"), &serde_json::json!({"org": "x"}))
        .unwrap();
    let dropped = serde_json::to_value(&old).unwrap();
    assert_eq!(dropped["adult3"], serde_json::json!({"org": "x"}));
}

#[test]
fn the_older_release_refuses_the_config_and_leaves_it() {
    let machine = Machine::new();
    for change in ["rename", "add", "adopt"] {
        let cli = left_by_0_51(&machine);
        match change {
            "rename" => cli.rename("adult1", "adult3"),
            "add" => cli.add("home"),
            _ => cli.profiles(ProfilesCommand::Adopt {
                name: "owner1".into(),
            }),
        }
        let before = cli.file();
        let read = cli.config.load::<Config051>().unwrap_err();
        assert_eq!(read.exit_code(), 1);
        let written = cli
            .config
            .update(|old: &mut Config051| {
                old.account = None;
                Ok(())
            })
            .unwrap_err();
        assert_eq!(cli.file(), before);
        for err in [read, written] {
            let text = err.to_string();
            let (_, said) = text.split_once("config.json: ").unwrap();
            assert_eq!(
                said,
                "`this file was written by a newer version of this program; update this copy \
                 of the program to use it` is not a profile name: use 1 to 32 lowercase \
                 letters, digits, `-` or `_`, starting with a letter or a digit at line 4 \
                 column 105"
            );
        }
    }
}

/// Going back past profiles, the way the migrated CLIs document it: that
/// release knows no `profiles` and reads the rest of the file.
#[test]
fn a_release_from_before_profiles_still_reads_the_file() {
    let machine = Machine::new();
    let cli = left_by_0_51(&machine);
    machine.vault.put_json("session", &"earlier").unwrap();
    cli.profiles(ProfilesCommand::Adopt {
        name: "owner1".into(),
    });
    assert!(cli.file().contains(NEWER_KEY));
    let old: ConfigBeforeProfiles = cli.config.load().unwrap();
    assert_eq!(old.account.as_deref(), Some("a"));
    let found: Option<String> = machine.vault.get_json("session").unwrap();
    assert_eq!(found.as_deref(), Some("earlier"));
}

#[test]
fn the_key_goes_with_the_last_recorded_storage_name() {
    let machine = Machine::new();
    let cli = left_by_0_51(&machine);
    cli.add("home");
    assert!(cli.file().contains(NEWER_KEY));
    cli.remove("home");
    assert!(!cli.file().contains(NEWER_KEY));
    cli.config.load::<Config051>().unwrap();
}

/// Settings the CLI's type cannot read, from an edit by hand or another
/// release, keep no one from signing the profile out, renaming it or
/// removing it.
#[test]
fn a_profile_whose_settings_do_not_read_is_still_signed_out_renamed_and_removed() {
    #[derive(Deserialize, Default, Debug)]
    struct Settings {
        #[allow(dead_code)]
        org: Option<String>,
    }
    let machine = Machine::new();
    let cli = machine.cli("config.json");
    write(
        &cli.path,
        r#"{"profiles":{"adult1":{"org":["not a string"]},"adult2":{}}}"#,
    );
    let settings = |n: &str| cli.load().unwrap().settings::<Settings>(&name(n));
    assert!(settings("adult1").is_err());
    let given = |n: &str| require(Some(n), &cli.load().unwrap(), "ex").unwrap();
    assert_eq!(given("adult1"), name("adult1"));
    cli.login("adult1", "one");
    cli.login("adult2", "two");

    cli.rename("adult1", "adult3");
    assert!(settings("adult3").is_err(), "kept as they were");
    assert_eq!(cli.whose("adult3").as_deref(), Some("one"));

    let Slot::Vault(entry) = Slot::of(&cli.load().unwrap(), &given("adult3"), "session").unwrap()
    else {
        panic!("no adopted item");
    };
    assert!(machine
        .lock()
        .forget(|| machine.vault.delete(&entry))
        .unwrap());
    assert_eq!(cli.whose("adult3"), None);

    cli.login("adult3", "one again");
    cli.remove("adult3");
    assert_eq!(machine.vault.names().unwrap(), ["adult2/session"]);
    assert_eq!(cli.load().unwrap().names().count(), 1);
}

/// A profile named `drive` from before v0.53.0, stored under that name, in
/// the vault `pk-cli-drive` keeps its own sign-ins in: removing it, renamed or
/// not, deletes its entries and none of Drive's.
#[test]
fn removing_a_profile_stored_as_drive_keeps_the_drive_sign_ins() {
    for renamed in [false, true] {
        let machine = Machine::new();
        let cli = machine.cli("config.json");
        write(&cli.path, r#"{"profiles":{"drive":{}}}"#);
        let drives = ["drive/work/client", "drive/work/token"];
        for entry in drives {
            machine.vault.put_json(entry, &"kept").unwrap();
        }
        cli.login("drive", "one");
        machine
            .vault
            .put_json("drive/upload/1", &"its own")
            .unwrap();
        let n = if renamed { "home" } else { "drive" };
        if renamed {
            cli.rename("drive", "home");
        }
        assert_eq!(cli.whose(n).as_deref(), Some("one"));
        cli.remove(n);
        assert_eq!(machine.vault.names().unwrap(), drives, "renamed: {renamed}");
        assert!(cli.load().unwrap().is_empty());
    }
}

/// What an earlier profile stored as `drive` left is listed and removed; what
/// `pk-cli-drive` keeps there is neither.
#[test]
fn a_leftover_under_drive_is_removed_and_the_drive_sign_ins_stay() {
    let machine = Machine::new();
    let cli = machine.cli("config.json");
    for entry in ["drive/session", "drive/work/token"] {
        machine.vault.put_json(entry, &"kept").unwrap();
    }
    assert_eq!(cli.listed()[0].entries, 1);
    cli.profiles(ProfilesCommand::Leftovers(LeftoversArgs {
        remove: Some("drive".into()),
        force: true,
        ..LeftoversArgs::default()
    }));
    assert_eq!(machine.vault.names().unwrap(), ["drive/work/token"]);
}

/// A name this CLI uses itself, under which it cannot say what is whose: the
/// removal is refused with nothing deleted. Then what the error advises, to
/// the end: what is left is what it says is left.
#[test]
fn a_profile_stored_under_the_cli_s_own_prefix_is_removed_by_hand_as_the_error_says() {
    let machine = Machine::new();
    let cli = machine.cli("config.json");
    write(&cli.path, r#"{"profiles":{"upload":{},"adult1":{}}}"#);
    machine.vault.put_json("upload/1", &"ledger").unwrap();
    cli.login("upload", "one");
    cli.login("adult1", "two");
    machine.vault.put_json("upload/draft", &"its own").unwrap();
    let storage = StorageName::parse("upload").unwrap();
    machine.browsers.borrow_mut().push(storage.clone());
    machine.files.borrow_mut().push(storage.clone());
    cli.rename("upload", "home");
    let before = (machine.vault.names().unwrap(), cli.file());
    let err = cli
        .try_profiles(ProfilesCommand::Remove {
            name: "home".into(),
            force: true,
        })
        .unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert_eq!((machine.vault.names().unwrap(), cli.file()), before);
    assert_eq!(
        err.remedy().unwrap(),
        "delete its sign-in with `ex auth logout --profile home --forget`, then its entry from \
         `profiles` in the config file; `ex profiles leftovers` then lists its browser profile \
         and files, if any are left. Any other vault entry it has under `upload/` is not \
         removed, and no command lists it"
    );

    cli.logout_forget("home");
    cli.edit(|profiles| drop(profiles.remove("home")));
    let listed = cli.listed();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].storage_name, storage);
    assert!(listed[0].browser_profile);
    assert_eq!((listed[0].entries, listed[0].files), (0, 1));
    cli.profiles(ProfilesCommand::Leftovers(LeftoversArgs {
        remove: Some("upload".into()),
        force: true,
        ..LeftoversArgs::default()
    }));
    assert!(machine.browsers.borrow().is_empty() && machine.files.borrow().is_empty());
    assert!(cli.listed().is_empty());
    assert_eq!(
        machine.vault.names().unwrap(),
        ["adult1/session", "upload/1", "upload/draft"]
    );
    assert_eq!(cli.whose("adult1").as_deref(), Some("two"));
    cli.add("adult2");
}

/// The secret every profile uses, beside a profile stored under its prefix.
#[test]
fn a_logout_of_a_profile_stored_as_client_keeps_the_client_secret() {
    let machine = Machine::new();
    let cli = machine.cli("config.json");
    write(&cli.path, r#"{"profiles":{"client":{},"adult1":{}}}"#);
    machine.vault.put_json("client/secret", &"shared").unwrap();
    cli.login("client", "one");
    cli.login("adult1", "two");
    machine
        .vault
        .put_json("client/credential", &"one's")
        .unwrap();
    cli.logout_forget("client");
    assert_eq!(cli.whose("client"), None);
    assert_eq!(
        machine.vault.names().unwrap(),
        ["adult1/session", "client/secret"]
    );
    // It is listed still, and signs in again.
    cli.login("client", "one");
    assert_eq!(cli.whose("client").as_deref(), Some("one"));
}

/// The sign-in from before profiles was a vault entry under what is also an
/// earlier profile's storage name, or that profile's own entry.
#[test]
fn a_removal_keeps_the_sign_in_another_profile_adopted_and_takes_the_rest() {
    for adopted in ["work/signin", "work/session"] {
        let machine = Machine::new();
        let cli = machine.cli("config.json");
        write(
            &cli.path,
            &format!(
                r#"{{"profiles":{{"work":{{}},"owner1":{{"legacy_credential":"{adopted}"}}}}}}"#
            ),
        );
        cli.login("work", "work's");
        machine.vault.put_json("work/draft", &"work's").unwrap();
        machine.vault.put_json(adopted, &"owner1's").unwrap();
        cli.remove("work");
        assert_eq!(machine.vault.names().unwrap(), [adopted]);
        assert_eq!(cli.whose("owner1").as_deref(), Some("owner1's"));
        assert!(!cli.load().unwrap().contains(&name("work")));
        // Its own removal is not held back by its own sign-in.
        let owner1 = cli.stored("owner1");
        assert!(owner1.storage().spared().is_empty());
        cli.remove("owner1");
        assert!(machine.vault.names().unwrap().is_empty());
    }
}

/// DESIGN.md §2.5's steps for a profile that had a reserved name, which
/// `rename` does not give back. The older release refuses the file until the
/// last of them.
#[test]
fn a_reserved_name_is_put_back_by_hand_for_the_older_release() {
    let machine = Machine::new();
    let cli = machine.cli("config.json");
    write(&cli.path, r#"{"profiles":{"client":{"org":"o"}}}"#);
    cli.login("client", "one");
    cli.rename("client", "home");
    let back = ProfilesCommand::Rename {
        from: "home".into(),
        to: "client".into(),
    };
    assert_eq!(cli.try_profiles(back).unwrap_err().exit_code(), 2);
    let refused = || cli.config.load::<Config051>().is_err();
    assert!(refused());

    cli.edit(|profiles| {
        let entry = profiles.remove("home").unwrap();
        assert_eq!(entry["storage_name"], "client");
        profiles.insert("client".into(), entry);
    });
    assert!(refused());
    cli.edit(|profiles| {
        let entry = profiles["client"].as_object_mut().unwrap();
        entry.remove("storage_name");
    });
    assert!(refused());
    cli.edit(|profiles| drop(profiles.remove(NEWER_KEY).expect("the refusing entry")));

    let old: Config051 = cli.config.load().unwrap();
    let client = release_0_51::ProfileName::parse("client").unwrap();
    let entry = release_0_51::slot(&old.profiles, &client, "session");
    assert_eq!(
        machine.vault.get_json::<String>(&entry).unwrap().as_deref(),
        Some("one")
    );
    // This release reads it the same.
    assert_eq!(cli.whose("client").as_deref(), Some("one"));
}

/// A config an earlier release wrote: `owner1` adopted the entry `work`, from
/// before v0.53.0, also reads.
fn pair(machine: &Machine) -> Cli<'_> {
    let cli = machine.cli("config.json");
    write(
        &cli.path,
        r#"{"profiles":{"work":{},"owner1":{"legacy_credential":"work/session"}}}"#,
    );
    let vault = &machine.vault;
    vault.put_json("work/session", &"owner1's").unwrap();
    vault.put_json("work/draft", &"work's").unwrap();
    cli
}

fn slot(cli: &Cli<'_>, n: &str) -> Slot {
    match Slot::of(&cli.load().unwrap(), &name(n), "session").unwrap() {
        // This CLI's sign-in from before profiles is a vault entry.
        Slot::Keychain(entry) => Slot::Vault(entry.into()),
        own => own,
    }
}

/// Reading, signing in and renewing through `Slot`, as a CLI does.
#[test]
fn a_profile_never_uses_the_sign_in_another_adopted() {
    let machine = Machine::new();
    let cli = pair(&machine);
    let vault = &machine.vault;
    // Never reached: both slots are in the vault.
    let keychain = CredentialStore::new("pk-cli-auth-test.pair");
    let read = |n: &str| slot(&cli, n).get_json::<String>(&keychain, vault);
    let sign_in = |n: &str, who: &str| {
        store_signin(
            &machine.lock(),
            || cli.load(),
            &cli.stored(n),
            |_| slot(&cli, n).set_json(&keychain, vault, &who),
        )
    };
    let renew = |n: &str, who: &str| {
        let (slot, stored) = (slot(&cli, n), cli.stored(n));
        machine.lock().renew(
            Renewing::KeyNamesTheAccount,
            || slot.get_json::<String>(&keychain, vault),
            |_| true,
            |_| {
                let fresh = Some(who.to_string());
                store_renewal(
                    || cli.load(),
                    &stored,
                    |_| slot.set_json(&keychain, vault, &fresh),
                )?;
                Ok(fresh)
            },
        )
    };
    let kept = || vault.get_json::<String>("work/session").unwrap().unwrap();

    for failed in [
        read("work").unwrap_err(),
        sign_in("work", "work's").unwrap_err(),
        renew("work", "work's").unwrap_err(),
    ] {
        assert_eq!(failed.exit_code(), 1);
        let text = failed.to_string();
        assert!(text.contains("profile `work`"), "{text}");
        assert!(text.contains("profile `owner1`"), "{text}");
        let remedy = failed.remedy().unwrap();
        assert_eq!(failed.reason(), Some(ADOPTED_BY_ANOTHER_PROFILE));
        for part in [
            "use profile `owner1`",
            "remove profile `work`",
            "under a new name",
            "If the removal is refused",
        ] {
            assert!(remedy.contains(part), "{remedy}");
        }
    }
    assert_eq!(kept(), "owner1's");
    // A renewal that read nothing first writes nothing either.
    let refused = store_renewal(
        || cli.load(),
        &cli.stored("work"),
        |_| slot(&cli, "work").set_json(&keychain, vault, &"work's"),
    );
    assert_eq!(refused.unwrap_err().exit_code(), 1);
    assert_eq!(kept(), "owner1's");

    assert_eq!(read("owner1").unwrap().as_deref(), Some("owner1's"));
    sign_in("owner1", "owner1, again").unwrap();
    assert_eq!(read("owner1").unwrap().as_deref(), Some("owner1, again"));
    renew("owner1", "owner1, renewed").unwrap();
    assert_eq!(kept(), "owner1, renewed");

    // The way out the error names.
    cli.remove("work");
    assert_eq!(vault.names().unwrap(), ["work/session"]);
    cli.add("home");
    assert_eq!(read("home").unwrap(), None);
    sign_in("home", "home's").unwrap();
    assert_eq!(read("home").unwrap().as_deref(), Some("home's"));
    assert_eq!(read("owner1").unwrap().as_deref(), Some("owner1, renewed"));
}

/// The same pair in a CLI that follows the rule to reserve the first part of
/// its sign-in from before profiles: the removal is refused, and its remedy,
/// then the rest of the way out, ends with two sign-ins.
#[test]
fn the_way_out_of_a_shared_sign_in_works_where_its_prefix_is_reserved() {
    let machine = Machine::new();
    let cli = pair(&machine);
    cli.reserved.set(&["work"]);
    let vault = &machine.vault;
    let keychain = CredentialStore::new("pk-cli-auth-test.pair-reserved");
    let read = |n: &str| slot(&cli, n).get_json::<String>(&keychain, vault);
    assert_eq!(
        read("work").unwrap_err().reason(),
        Some(ADOPTED_BY_ANOTHER_PROFILE)
    );

    let before = (cli.file(), vault.names().unwrap());
    let refused = cli
        .try_profiles(ProfilesCommand::Remove {
            name: "work".into(),
            force: true,
        })
        .unwrap_err();
    assert_eq!(refused.exit_code(), 1);
    assert_eq!((cli.file(), vault.names().unwrap()), before);
    let remedy = refused.remedy().unwrap();
    assert!(
        remedy.contains("`ex auth logout --profile work --forget`"),
        "{remedy}"
    );
    cli.logout_forget("work");
    cli.edit(|profiles| drop(profiles.remove("work").unwrap()));

    // The old name is reserved, so the way out asks for a new one.
    let same = ProfilesCommand::Add {
        name: "work".into(),
    };
    assert_eq!(cli.try_profiles(same).unwrap_err().exit_code(), 2);
    cli.add("home");
    assert_eq!(read("home").unwrap(), None);
    cli.login("home", "home's");
    assert_eq!(read("home").unwrap().as_deref(), Some("home's"));
    assert_eq!(read("owner1").unwrap().as_deref(), Some("owner1's"));
    // What the removal's remedy says is left.
    assert!(vault.contains("work/draft").unwrap());
}

/// `adopt` run while `work` is being removed finds it still configured, so
/// no profile is left pointing at what the removal deleted.
#[test]
fn nothing_is_adopted_from_under_a_removal() {
    let machine = Machine::new();
    let cli = machine.cli("config.json");
    write(&cli.path, r#"{"profiles":{"work":{}}}"#);
    cli.login("work", "work's");
    cli.legacy.set("work/session");
    fn adopt(cli: &Cli<'_>) {
        let adopt = ProfilesCommand::Adopt {
            name: "owner1".into(),
        };
        let before = cli.file();
        let err = cli.try_profiles(adopt).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("under profile `work`"), "{err}");
        assert_eq!(cli.file(), before);
        cli.during_removal.set(None);
    }
    adopt(&cli);
    cli.during_removal.set(Some(adopt));
    cli.remove("work");
    assert!(cli.during_removal.get().is_none(), "it ran");
    assert!(machine.vault.names().unwrap().is_empty());
    assert!(cli.load().unwrap().is_empty());
}
