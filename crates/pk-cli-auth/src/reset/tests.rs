use std::cell::Cell;
use std::sync::Arc;

use pk_cli_config::profile::ProfileName;
use pk_cli_secrets::Secret;

use super::*;
use crate::refresh_lock::DELETED_UNSETTLED;
use crate::vault::{MemoryKeys, Refusal};

struct Home {
    _dir: tempfile::TempDir,
    keys: Arc<MemoryKeys>,
    vault: Vault,
    lock: RefreshLock,
    profiles: Profiles,
}

/// Two profiles of this config, one of another, a shared secret and a Drive sign-in.
fn home() -> Home {
    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(MemoryKeys::new());
    let vault = Vault::new(Arc::clone(&keys), dir.path().join("vault"));
    let mut profiles = Profiles::default();
    for name in ["owner1", "owner2"] {
        let name = ProfileName::parse(name).unwrap();
        profiles.add(name.clone());
        let entry = profiles.stored(&name).unwrap().storage().entry("session");
        vault.put(&entry, &Secret::new("{}")).unwrap();
    }
    for entry in [
        "elsewhere.0123456789abcdef/session",
        "client/secret",
        "drive/work/client",
        "drive/work/token",
    ] {
        vault.put(entry, &Secret::new("{}")).unwrap();
    }
    Home {
        _dir: dir,
        keys,
        vault,
        lock: RefreshLock::for_test(),
        profiles,
    }
}

fn forced() -> (ResetArgs, CommonArgs) {
    let common = CommonArgs {
        quiet: true,
        ..CommonArgs::default()
    };
    (ResetArgs { force: true }, common)
}

#[test]
fn the_question_and_the_document_name_everything_that_goes() {
    let h = home();
    let load = || Ok(h.profiles.clone());
    let browsers = || Ok(2);
    let reset = Reset::new("svc", "the member site", &h.vault, &h.lock)
        .profiles(&load)
        .shared("client/secret", "the app's client secret")
        .shared("client/other", "never stored")
        .also_as(
            "browser_profiles_removed",
            "kept browser profiles",
            &browsers,
        )
        .count_as("sessions_removed");
    let contents = reset.look().unwrap();
    let question = reset.question(&contents);
    for part in [
        "every profile and every --config (6 entries in the vault, 1 of no profile in this config)",
        "1 Google Drive sign-in, the app's client secret, kept browser profiles",
        "Nothing is ended at the member site",
    ] {
        assert!(question.contains(part), "{part}: {question}");
    }
    assert!(!question.contains("never stored"), "{question}");
    let done = serde_json::to_value(reset.reset(contents).unwrap()).unwrap();
    assert_eq!(
        done,
        json!({
            "schema": "auth-reset/v1", "entries_removed": 6, "entries_of_no_profile": 1,
            "drive_sign_ins_removed": 1, "shared_removed": ["the app's client secret"],
            "also": [{"what": "kept browser profiles", "removed": 2}],
            "ended_at_provider": false,
            "sessions_removed": 6, "browser_profiles_removed": 2,
        })
    );
    assert_eq!(h.vault.entry_count().unwrap(), 0);
}

/// The reason for the command: the key is lost. Nothing is counted that only the
/// key could tell, and no dialog is raised for it.
#[test]
fn a_lost_key_is_reset_without_a_count_of_names() {
    let h = home();
    h.keys.forget();
    let vault = Vault::new(Arc::clone(&h.keys), h.vault.dir());
    let load = || Ok(h.profiles.clone());
    let reset = Reset::new("svc", "Google", &vault, &h.lock)
        .profiles(&load)
        .with_drive();
    let contents = reset.look().unwrap();
    let question = reset.question(&contents);
    assert!(
        question.contains("(6 entries in the vault)")
            && question.contains("any Google Drive sign-in it keeps"),
        "{question}"
    );
    let done = reset.reset(contents).unwrap();
    assert_eq!(
        (done.entries_removed, done.entries_of_no_profile),
        (6, None)
    );
    assert_eq!(done.drive_sign_ins_removed, None);
    let (args, common) = forced();
    reset.run(&args, &common).unwrap();
}

#[test]
fn it_asks_first_and_reads_no_key_that_needs_a_person() {
    let h = home();
    let vault = Vault::new(Arc::clone(&h.keys), h.vault.dir());
    let reset = Reset::new("svc", "Google", &vault, &h.lock);
    let common = CommonArgs {
        json: true,
        ..CommonArgs::default()
    };
    let e = reset.run(&ResetArgs::default(), &common).unwrap_err();
    assert_eq!(e.exit_code(), 6);
    assert_eq!(vault.entry_count().unwrap(), 6);

    h.keys.refuse(Refusal::Refused);
    let (args, common) = forced();
    reset.run(&args, &common).unwrap();
    assert_eq!(vault.entry_count().unwrap(), 0);
}

#[test]
fn one_part_that_fails_leaves_the_others_removed_and_is_named() {
    let h = home();
    let copies = Cell::new(false);
    let browsers = || Err(CliError::Other("a browser is open".into()));
    let synced = || {
        copies.set(true);
        Ok(3)
    };
    let reset = Reset::new("svc", "Google", &h.vault, &h.lock)
        .also("kept browser profiles", &browsers)
        .also("synced copies", &synced);
    let (args, common) = forced();
    let e = reset.run(&args, &common).unwrap_err();
    assert_eq!(e.exit_code(), 1);
    let said = e.to_string();
    assert!(
        said.contains("not removed: kept browser profiles (a browser is open)")
            && said.contains("6 vault entries and the key, synced copies (3)"),
        "{said}"
    );
    assert!(copies.get());
    assert_eq!(h.vault.entry_count().unwrap(), 0);
}

#[test]
fn a_lock_that_stays_held_is_the_last_word() {
    let h = home();
    let lock = h
        .lock
        .clone()
        .wait_at_most(std::time::Duration::from_millis(50));
    let browsers = || Ok(1);
    let reset =
        Reset::new("svc", "Google", &h.vault, &lock).also("kept browser profiles", &browsers);
    let (args, common) = forced();
    h.lock
        .hold(|| {
            let e = reset.run(&args, &common).unwrap_err();
            assert_eq!((e.exit_code(), e.reason()), (5, Some(DELETED_UNSETTLED)));
            Ok(())
        })
        .unwrap();
    assert_eq!(h.vault.entry_count().unwrap(), 0);
}

#[test]
fn nothing_goes_while_the_keychain_is_out_of_reach() {
    let h = home();
    h.keys.cut_off();
    let browsers = || panic!("removed beside a vault that stayed");
    let reset =
        Reset::new("svc", "Google", &h.vault, &h.lock).also("kept browser profiles", &browsers);
    let (args, common) = forced();
    assert_eq!(reset.run(&args, &common).unwrap_err().exit_code(), 5);
    assert_eq!(h.vault.entry_count().unwrap(), 6);
}

/// The entries go before the key. When the key stays, what went is said.
#[test]
fn a_vault_that_is_cleared_in_part_is_told_as_that() {
    struct Keeps(Arc<MemoryKeys>);
    impl crate::vault::KeyStore for Keeps {
        fn get(&self, account: &str) -> Result<Option<Secret>, CliError> {
            self.0.get(account)
        }
        fn set(&self, account: &str, value: &Secret) -> Result<(), CliError> {
            self.0.set(account, value)
        }
        fn delete(&self, _: &str) -> Result<bool, CliError> {
            Err(CliError::Keychain("deleting the key was denied".into()))
        }
        fn reach(&self) -> pk_cli_secrets::Reach {
            self.0.reach()
        }
    }
    let h = home();
    let vault = Vault::new(Keeps(Arc::clone(&h.keys)), h.vault.dir());
    let reset = Reset::new("svc", "Google", &vault, &h.lock);
    let (args, common) = forced();
    let said = reset.run(&args, &common).unwrap_err().to_string();
    assert!(
        said.contains("not removed: all of the vault (")
            && said.contains("deleting the key was denied")
            && said.contains("removed: 6 vault entries"),
        "{said}"
    );
    assert!(!said.contains("nothing was removed"), "{said}");
}
