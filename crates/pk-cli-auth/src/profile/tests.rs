use std::cell::{Cell, RefCell};
use std::time::Duration;

use super::*;
use crate::refresh_lock::Renewing;
use crate::vault::MemoryKeys;

fn name(s: &str) -> ProfileName {
    ProfileName::parse(s).unwrap()
}

fn lock(dir: &tempfile::TempDir) -> RefreshLock {
    RefreshLock::at(dir.path().join("token-refresh.lock"))
}

#[test]
fn an_adopted_profile_reads_its_old_item_and_others_the_vault() {
    let mut p: Profiles = serde_json::from_str(r#"{"adult2":{}}"#).unwrap();
    p.adopt_legacy(name("adult1"), "credentials").unwrap();
    p.add(name("adult3"));
    let of = |p: &Profiles, n: &str| Slot::of(p, &name(n), "session").unwrap();
    assert_eq!(of(&p, "adult1"), Slot::Keychain("credentials".into()));
    assert_eq!(of(&p, "adult2"), Slot::Vault("adult2/session".into()));
    let Slot::Vault(new) = of(&p, "adult3") else {
        panic!("a new profile's sign-in is in the vault");
    };
    assert!(new.starts_with("adult3.") && new.ends_with("/session"));

    p.rename(&name("adult2"), &name("parent")).unwrap();
    assert_eq!(of(&p, "parent"), Slot::Vault("adult2/session".into()));
    // The freed name is no profile, and reaches no profile's entry.
    assert!(Slot::of(&p, &name("adult2"), "session").is_err());
}

/// What `stored` refuses is an error here too, never a slot that reads as
/// signed out, and a profile that is gone has none to write to.
#[test]
fn a_damaged_or_missing_profile_has_no_slot() {
    let of = |json: &str, n: &str| {
        let p: Profiles = serde_json::from_str(json).unwrap();
        Slot::of(&p, &name(n), "session")
    };
    for damaged in [r#""a/b""#, r#""""#, "7"] {
        let json = format!(r#"{{"adult1":{{"storage_name":{damaged}}},"adult2":{{}}}}"#);
        let err = of(&json, "adult1").unwrap_err();
        assert_eq!(err.exit_code(), 1, "{damaged}");
        assert!(err.to_string().contains("not a storage name"), "{err}");
        of(&json, "adult2").expect("the other profile works");
    }
    // A hand-made copy of another profile's entry, and one that takes the
    // name a profile from before storage names is kept under.
    for json in [
        r#"{"adult1":{"storage_name":"x"},"adult2":{"storage_name":"x"}}"#,
        r#"{"adult1":{},"adult2":{"storage_name":"adult1"}}"#,
        r#"{"adult1":{"legacy_credential":"c","storage_name":"adult2"},"adult2":{}}"#,
    ] {
        for n in ["adult1", "adult2"] {
            let err = of(json, n).unwrap_err();
            assert_eq!(err.exit_code(), 1, "{json}");
            assert!(err.to_string().contains("are both stored as"), "{err}");
        }
    }

    let mut p = Profiles::new();
    p.add(name("adult1"));
    p.remove(&name("adult1"));
    let gone = Slot::of(&p, &name("adult1"), "session").unwrap_err();
    assert_eq!(gone.exit_code(), 2);
    assert!(gone.to_string().contains("no profile `adult1`"), "{gone}");
}

#[test]
fn a_sign_in_is_stored_only_while_its_profile_is_there() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = RefCell::new(Profiles::new());
    profiles.borrow_mut().add(name("adult1"));
    let started = profiles.borrow().stored(&name("adult1")).unwrap();
    let stored = Cell::new(0);
    let store = || {
        store_signin(
            &lock(&dir),
            || Ok(profiles.borrow().clone()),
            &started,
            |now| {
                stored.set(stored.get() + 1);
                Ok(now.clone())
            },
        )
    };
    assert_eq!(store().unwrap(), name("adult1"));
    profiles
        .borrow_mut()
        .rename(&name("adult1"), &name("parent"))
        .unwrap();
    assert_eq!(store().unwrap(), name("parent"));

    profiles.borrow_mut().remove(&name("parent"));
    profiles.borrow_mut().add(name("adult1"));
    assert_eq!(store().unwrap_err().exit_code(), 1);
    assert_eq!(stored.get(), 2);
}

/// Whether the lock is taken, tried through a handle of its own.
fn held_by_another(dir: &tempfile::TempDir) -> bool {
    lock(dir).try_hold(|| Ok(())).unwrap().is_none()
}

/// A sign-in that waited for the lock must find the entry gone, so it goes
/// before the lock does.
#[test]
fn an_uncontended_removal_drops_the_entry_with_the_lock_held() {
    let dir = tempfile::tempdir().unwrap();
    let dropped = Cell::new(false);
    lock(&dir)
        .forget_then(
            || Ok(()),
            || {
                assert!(held_by_another(&dir));
                dropped.set(true);
                Ok(())
            },
        )
        .unwrap();
    assert!(dropped.get() && !held_by_another(&dir));
}

/// `profiles remove` while a sign-in holds the lock: the delete runs at
/// once, again once the sign-in has stored, and only then the entry goes. A
/// sign-in that comes after finds the profile gone.
#[test]
fn a_removal_deletes_at_once_and_again_and_then_refuses_a_late_sign_in() {
    use std::sync::{mpsc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let profiles = Mutex::new(Profiles::new());
    profiles.lock().unwrap().add(name("adult1"));
    let started = profiles.lock().unwrap().stored(&name("adult1")).unwrap();
    let kept = Mutex::new(Some("earlier"));
    let deletes = Mutex::new(Vec::new());
    let load = || Ok(profiles.lock().unwrap().clone());
    let (deleted_once, wait_for_delete) = mpsc::channel();
    let (signing_in, wait_for_sign_in) = mpsc::channel();

    let lock_file = lock(&dir);
    std::thread::scope(|scope| {
        let (lock, load) = (&lock_file, &load);
        let (kept, started) = (&kept, &started);
        scope.spawn(move || {
            store_signin(lock, load, started, |_| {
                signing_in.send(()).unwrap();
                // The removal does not wait for this sign-in to delete.
                wait_for_delete
                    .recv_timeout(Duration::from_secs(20))
                    .expect("the delete runs while the lock is held");
                *kept.lock().unwrap() = Some("in flight");
                Ok(())
            })
            .unwrap();
        });
        wait_for_sign_in
            .recv_timeout(Duration::from_secs(20))
            .unwrap();
        lock.forget_then(
            || {
                deletes.lock().unwrap().push(kept.lock().unwrap().take());
                let _ = deleted_once.send(());
                Ok(())
            },
            || {
                assert!(kept.lock().unwrap().is_none());
                assert!(held_by_another(&dir), "the waited path");
                profiles.lock().unwrap().remove(&name("adult1"));
                Ok(())
            },
        )
        .unwrap();
    });
    assert_eq!(
        *deletes.lock().unwrap(),
        [Some("earlier"), Some("in flight")]
    );
    let late = store_signin(&lock(&dir), load, &started, |_| -> Result<(), CliError> {
        panic!("stored for a removed profile")
    });
    assert!(late.unwrap_err().to_string().contains("was removed"));
}

/// Without the lock in time the profile stays listed, for the same command
/// to finish; and an unusable lock keeps nothing on the machine.
#[test]
fn a_removal_that_never_gets_the_lock_leaves_the_profile_listed() {
    let dir = tempfile::tempdir().unwrap();
    let holder = lock(&dir);
    let contender = lock(&dir).wait_at_most(Duration::from_millis(50));
    holder
        .hold(|| {
            let deletes = Cell::new(0);
            let err = contender
                .forget_then(
                    || {
                        deletes.set(deletes.get() + 1);
                        Ok(())
                    },
                    || panic!("the entry is dropped only under the lock"),
                )
                .unwrap_err();
            assert_eq!((err.exit_code(), deletes.get()), (5, 1));
            Ok(())
        })
        .unwrap();

    // A directory where the lock file would be.
    std::fs::create_dir(dir.path().join("broken")).unwrap();
    let dropped = Cell::new(false);
    RefreshLock::at(dir.path().join("broken"))
        .forget_then(
            || Ok(()),
            || {
                dropped.set(true);
                Ok(())
            },
        )
        .unwrap();
    assert!(dropped.get());
}

/// A renewal holds the lock from its read to its write, so its write-back
/// checks the profile without taking the lock again.
#[test]
fn a_renewal_stores_under_the_lock_it_holds_while_its_profile_is_there() {
    use crate::vault::MemoryKeys;

    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::new(MemoryKeys::new(), dir.path().join("vault"));
    let profiles = RefCell::new(Profiles::new());
    profiles.borrow_mut().add(name("adult1"));
    let started = profiles.borrow().stored(&name("adult1")).unwrap();
    let session = started.storage().entry("session");
    vault.put_json(&session, &0).unwrap();
    // Short, so a write-back that took the lock again would fail here rather
    // than wait out its patience.
    let lock = lock(&dir).wait_at_most(Duration::from_millis(50));
    // `meanwhile` is another process's change to the config: that takes the
    // config's lock, not this one.
    let renew = |meanwhile: &dyn Fn(&mut Profiles)| {
        lock.renew(
            Renewing::KeyNamesTheAccount,
            || Ok(vault.get_json::<u32>(&session)?.unwrap_or_default()),
            |_| true,
            |latest| {
                let fresh = latest + 1;
                meanwhile(&mut profiles.borrow_mut());
                store_renewal(
                    || Ok(profiles.borrow().clone()),
                    &started,
                    |_| vault.put_json(&session, &fresh),
                )?;
                Ok(fresh)
            },
        )
    };
    let kept = || vault.get_json::<u32>(&session).unwrap();
    assert_eq!((renew(&|_| {}).unwrap(), kept()), (1, Some(1)));

    // Renamed meanwhile: the renamed profile's, stored where it was.
    renew(&|p| p.rename(&name("adult1"), &name("parent")).unwrap()).unwrap();
    assert_eq!(kept(), Some(2));
    let renamed = Slot::of(&profiles.borrow(), &name("parent"), "session").unwrap();
    assert_eq!(renamed, Slot::Vault(session.clone().into()));

    // Removed meanwhile, even with the name added again: refused.
    let err = renew(&|p| {
        p.remove(&name("parent"));
        p.add(name("parent"));
    })
    .unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("was removed"), "{err}");
    assert_eq!(kept(), Some(2));
}

/// Why a renewal has its own call: a sign-in's, made while the lock is held,
/// waits on its own holder and then stores nothing.
#[test]
fn a_sign_in_s_store_inside_the_lock_fails_and_stores_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let lock = lock(&dir).wait_at_most(Duration::from_millis(20));
    let mut profiles = Profiles::new();
    profiles.add(name("adult1"));
    let started = profiles.stored(&name("adult1")).unwrap();
    let err = lock
        .hold(|| {
            store_signin(
                &lock,
                || Ok(profiles.clone()),
                &started,
                |_| -> Result<(), CliError> { panic!("stored without the lock") },
            )
        })
        .unwrap_err();
    assert_eq!(err.exit_code(), 5);
}

/// A CLI with a kept browser profile: its config, its one stored session and
/// whether a browser profile is there.
struct Browsing {
    dir: tempfile::TempDir,
    profiles: std::sync::Mutex<Profiles>,
    started: StoredProfile,
    stored: Cell<Option<&'static str>>,
    browser: Cell<bool>,
}

impl Browsing {
    fn new() -> Self {
        let mut profiles = Profiles::new();
        profiles.add(name("adult1"));
        Self {
            dir: tempfile::tempdir().unwrap(),
            started: profiles.stored(&name("adult1")).unwrap(),
            profiles: profiles.into(),
            stored: Cell::new(None),
            browser: Cell::new(false),
        }
    }
    fn load(&self) -> Result<Profiles, CliError> {
        Ok(self.profiles.lock().unwrap().clone())
    }
    fn forget(&self, storage: &StorageName) -> Result<bool, CliError> {
        assert_eq!(storage, self.started.storage());
        Ok(self.browser.replace(false))
    }
    fn drop_entry(&self) -> Result<(), CliError> {
        self.profiles.lock().unwrap().remove(&name("adult1"));
        Ok(())
    }
    fn remove(&self) {
        remove_with_browser(
            &lock(&self.dir),
            &self.started,
            || Ok(()),
            |storage| self.forget(storage),
            || Ok(self.stored.take()),
            &|| self.drop_entry(),
        )
        .unwrap();
    }
    /// `capture` runs with the browser open, so its profile is there.
    fn sign_in(
        &self,
        capture: impl FnOnce() -> Result<&'static str, CliError>,
    ) -> Result<ProfileName, CliError> {
        browser_signin(
            &lock(&self.dir),
            || self.load(),
            &self.started,
            || {
                let read = capture();
                self.browser.set(true);
                read
            },
            |now, session| {
                self.stored.set(Some(session));
                Ok(now.clone())
            },
            |storage| self.forget(storage),
        )
    }
}

#[test]
fn a_browser_sign_in_is_stored_and_keeps_its_browser_profile() {
    let cli = Browsing::new();
    assert_eq!(cli.sign_in(|| Ok("one")).unwrap(), name("adult1"));
    assert_eq!((cli.stored.get(), cli.browser.get()), (Some("one"), true));

    let renamed = cli.sign_in(|| {
        let mut profiles = cli.profiles.lock().unwrap();
        profiles.rename(&name("adult1"), &name("parent"))?;
        Ok("two")
    });
    assert_eq!(renamed.unwrap(), name("parent"));
    assert_eq!((cli.stored.get(), cli.browser.get()), (Some("two"), true));

    // One that fails keeps the browser profile, and so the remembered device.
    let failed = cli.sign_in(|| Err(CliError::Auth("closed".into())));
    assert_eq!(failed.unwrap_err(), CliError::Auth("closed".into()));
    assert!(cli.browser.get());
}

/// `profiles remove` while this sign-in waits for the lock: the browser does
/// not open for it.
#[test]
fn a_browser_never_opens_for_a_profile_removed_during_the_wait() {
    let dir = tempfile::tempdir().unwrap();
    let mut with = Profiles::new();
    with.add(name("adult1"));
    let started = with.stored(&name("adult1")).unwrap();
    let profiles = std::sync::Mutex::new(with);
    let (held, wait_for_hold) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let (dir, profiles) = (&dir, &profiles);
        scope.spawn(move || {
            lock(dir)
                .hold(|| {
                    held.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(200));
                    profiles.lock().unwrap().remove(&name("adult1"));
                    Ok(())
                })
                .unwrap();
        });
        wait_for_hold.recv_timeout(Duration::from_secs(20)).unwrap();
        let late = browser_signin(
            &lock(dir),
            || Ok(profiles.lock().unwrap().clone()),
            &started,
            || -> Result<(), CliError> { panic!("the browser opened") },
            |_, ()| Ok(()),
            |_| -> Result<bool, CliError> { panic!("nothing was made to forget") },
        );
        assert!(late.unwrap_err().to_string().contains("was removed"));
    });
}

#[test]
fn a_removal_during_a_browser_sign_in_leaves_no_browser_profile() {
    // The session was read: it is refused, and the browser profile goes.
    let cli = Browsing::new();
    let late = cli.sign_in(|| {
        cli.remove();
        Ok("late")
    });
    assert!(late.unwrap_err().to_string().contains("was removed"));
    assert_eq!((cli.stored.get(), cli.browser.get()), (None, false));

    // The sign-in failed by itself: its own error, and it goes too.
    let cli = Browsing::new();
    let failed = cli.sign_in(|| {
        cli.remove();
        Err(CliError::Auth("closed".into()))
    });
    assert_eq!(failed.unwrap_err(), CliError::Auth("closed".into()));
    assert!(!cli.browser.get());

    // The browser opened after the removal's first delete: deleted again
    // before the entry goes, with the lock held.
    let cli = Browsing::new();
    let forgets = Cell::new(0);
    remove_with_browser(
        &lock(&cli.dir),
        &cli.started,
        || Ok(()),
        |storage| {
            let gone = cli.forget(storage);
            forgets.set(forgets.get() + 1);
            assert_eq!(held_by_another(&cli.dir), forgets.get() == 2);
            cli.browser.set(forgets.get() == 1);
            gone
        },
        || Ok(()),
        &|| {
            assert!(!cli.browser.get(), "before the entry");
            cli.drop_entry()
        },
    )
    .unwrap();
    assert_eq!((forgets.get(), cli.browser.get()), (2, false));
    assert!(cli.load().unwrap().is_empty());
}

/// A session that was not stored is ended, once and only then, and the error says
/// whether the provider confirmed it.
#[test]
fn a_sign_in_that_could_not_be_stored_is_ended_at_the_provider() {
    for (confirmed, says) in [(true, "was ended"), (false, "may still be live")] {
        let cli = Browsing::new();
        let ended = RefCell::new(Vec::new());
        let sign_in = |removed: bool| {
            browser_signin_or_end(
                &lock(&cli.dir),
                || cli.load(),
                &cli.started,
                || {
                    if removed {
                        cli.drop_entry()?;
                    }
                    Ok("one")
                },
                |now, session| {
                    cli.stored.set(Some(*session));
                    Ok(now.clone())
                },
                |storage| cli.forget(storage),
                |session| {
                    ended.borrow_mut().push(*session);
                    confirmed
                },
            )
        };
        sign_in(false).unwrap();
        assert!(ended.borrow().is_empty());
        let lost = sign_in(true).unwrap_err().to_string();
        assert!(
            lost.contains("was removed") && lost.contains(says),
            "{lost}"
        );
        assert_eq!(*ended.borrow(), ["one"]);
    }
}

#[test]
fn a_browser_profile_that_cannot_be_forgotten_is_said_after_the_first_error() {
    let cli = Browsing::new();
    let both = browser_signin(
        &lock(&cli.dir),
        || cli.load(),
        &cli.started,
        || -> Result<(), CliError> {
            cli.drop_entry()?;
            Err(CliError::Auth("the sign-in timed out".into()).with_remedy("try again"))
        },
        |_, ()| Ok(()),
        |_| Err::<bool, _>(CliError::Other("a window is open on x".into())),
    )
    .unwrap_err();
    assert_eq!((both.exit_code(), both.remedy()), (3, Some("try again")));
    let text = both.message();
    assert!(text.starts_with("the sign-in timed out; "), "{text}");
    assert!(
        text.ends_with("its session: a window is open on x"),
        "{text}"
    );

    // A config that stops reading does not say the profile is gone.
    let cli = Browsing::new();
    let reads = Cell::new(0);
    let kept = browser_signin(
        &lock(&cli.dir),
        || {
            reads.set(reads.get() + 1);
            match reads.get() {
                1 => cli.load(),
                _ => Err(CliError::Other("parsing config.json".into())),
            }
        },
        &cli.started,
        || Err::<(), _>(CliError::Auth("closed".into())),
        |_, ()| Ok(()),
        |_| -> Result<bool, CliError> { panic!("forgotten on a guess") },
    );
    assert_eq!(kept.unwrap_err(), CliError::Auth("closed".into()));
}

/// Refused at the first delete everything is left; at the second the profile
/// stays listed, for the same command to finish.
#[test]
fn a_removal_refused_by_an_open_browser_keeps_the_profile_listed() {
    let cli = Browsing::new();
    for refuse_at in [1, 2] {
        let (forgets, deletes) = (Cell::new(0), Cell::new(0));
        let err = remove_with_browser(
            &lock(&cli.dir),
            &cli.started,
            || Ok(()),
            |_| {
                forgets.set(forgets.get() + 1);
                if forgets.get() == refuse_at {
                    Err(CliError::Other("a window is open".into()))
                } else {
                    Ok(false)
                }
            },
            || {
                deletes.set(deletes.get() + 1);
                Ok(())
            },
            &|| panic!("the entry is dropped"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("a window is open"));
        assert_eq!(deletes.get(), refuse_at - 1);
    }
    cli.remove();
    assert!(cli.load().unwrap().is_empty());
}

#[test]
fn a_vault_s_leftovers_are_listed_under_auth_key_s_rules() {
    use crate::vault::MemoryKeys;
    use pk_cli_secrets::Secret;
    use std::sync::Arc;

    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(MemoryKeys::new());
    let open = || Vault::new(Arc::clone(&keys), dir.path().join("vault"));
    let mut profiles: Profiles = serde_json::from_str(r#"{"home":{}}"#).unwrap();
    profiles
        .rename(&name("home"), &name("adult1"))
        .expect("stored as home still");
    let list = |args: &LeftoversArgs| {
        let mut found = Leftovers::new("ex", &profiles).unwrap();
        vault_leftovers(&open(), args, &["upload"], &mut found).map(|()| found.list())
    };
    let bounded = LeftoversArgs {
        wait: Some(5),
        ..LeftoversArgs::default()
    };
    // Nothing stored: nothing left.
    for args in [&bounded, &LeftoversArgs::default()] {
        assert!(list(args).unwrap().leftovers.is_empty());
    }

    for entry in [
        "home/session",
        "adult1.0/session",
        "adult1.0/org/patient",
        "drive/work/token",
        "upload/1",
        "_shared/client",
        "session",
    ] {
        open().put(entry, &Secret::new("x")).unwrap();
    }
    for args in [&bounded, &LeftoversArgs::default()] {
        let reads = keys.reads();
        let found = list(args).unwrap();
        assert_eq!(keys.reads(), reads + 1, "one read");
        assert_eq!(found.leftovers.len(), 1, "{found:?}");
        assert_eq!(found.leftovers[0].storage_name.as_str(), "adult1.0");
        assert_eq!(found.leftovers[0].entries, 2);
    }
}

/// A keychain that has the key and would have to ask for it.
struct Asking;

impl crate::vault::KeyStore for Asking {
    fn get(&self, _: &str) -> Result<Option<pk_cli_secrets::Secret>, CliError> {
        panic!("a read that may ask, with --no-dialog")
    }
    fn set(&self, _: &str, _: &pk_cli_secrets::Secret) -> Result<(), CliError> {
        unreachable!()
    }
    fn delete(&self, _: &str) -> Result<bool, CliError> {
        unreachable!()
    }
    fn get_quiet(&self, _: &str) -> Result<pk_cli_secrets::QuietRead, CliError> {
        Ok(pk_cli_secrets::QuietRead::NeedsPerson)
    }
}

#[test]
fn leftovers_with_no_dialog_fail_rather_than_ask() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::new(crate::vault::MemoryKeys::new(), dir.path());
    vault
        .put("old/session", &pk_cli_secrets::Secret::new("x"))
        .unwrap();
    let quiet = LeftoversArgs {
        no_dialog: true,
        ..LeftoversArgs::default()
    };
    let mut found = Leftovers::new("ex", &Profiles::new()).unwrap();
    let vault = Vault::new(Asking, dir.path());
    let err = vault_leftovers(&vault, &quiet, &[], &mut found).unwrap_err();
    assert_eq!(err.exit_code(), 3);
    let said = err.remedy().unwrap();
    assert!(said.contains("`ex profiles leftovers`"), "{said}");
    assert!(!said.contains("auth key"), "{said}");
    assert!(found.list().leftovers.is_empty());
}

/// A keychain whose dialog is answered after three seconds.
struct Slow(crate::vault::MemoryKeys);

impl crate::vault::KeyStore for Slow {
    fn get(&self, account: &str) -> Result<Option<pk_cli_secrets::Secret>, CliError> {
        std::thread::sleep(Duration::from_secs(3));
        self.0.get(account)
    }
    fn set(&self, account: &str, value: &pk_cli_secrets::Secret) -> Result<(), CliError> {
        self.0.set(account, value)
    }
    fn delete(&self, account: &str) -> Result<bool, CliError> {
        self.0.delete(account)
    }
}

#[test]
fn leftovers_wait_no_longer_than_they_are_told_to() {
    let dir = tempfile::tempdir().unwrap();
    let keys = std::sync::Arc::new(Slow(crate::vault::MemoryKeys::new()));
    Vault::new(std::sync::Arc::clone(&keys), dir.path())
        .put("old/session", &pk_cli_secrets::Secret::new("x"))
        .unwrap();
    let bounded = LeftoversArgs {
        wait: Some(1),
        ..LeftoversArgs::default()
    };
    let mut found = Leftovers::new("ex", &Profiles::new()).unwrap();
    let vault = Vault::new(keys, dir.path());
    let err = vault_leftovers(&vault, &bounded, &[], &mut found).unwrap_err();
    assert_eq!(err.exit_code(), 3);
    assert!(found.list().leftovers.is_empty());
}

#[test]
fn a_slot_leaves_the_sign_in_another_profile_adopted() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::new(
        std::sync::Arc::new(MemoryKeys::new()),
        dir.path().join("vault"),
    );
    let keychain = CredentialStore::new("pk-cli-auth-test.slot-delete");
    let profiles: Profiles = serde_json::from_str(
        r#"{"work":{},"drive":{},"owner1":{"legacy_credential":"work/session"}}"#,
    )
    .unwrap();
    let of = |n: &str, entry: &str| Slot::of(&profiles, &name(n), entry).unwrap();
    for (n, entry, left) in [
        ("work", "session", true),
        ("work", "credential", false),
        ("drive", "work/token", true),
        ("drive", "session", false),
    ] {
        let at = format!("{n}/{entry}");
        vault.put_json(&at, &"x").unwrap();
        let slot = of(n, entry);
        assert_eq!(slot, Slot::Vault(at.as_str().into()));
        assert!(
            matches!(&slot, Slot::Vault(e) if e.spared() == left),
            "{at}"
        );
        assert_eq!(slot.get_json::<String>(&keychain, &vault).is_err(), left);
        assert_eq!(slot.set_json(&keychain, &vault, &"x").is_err(), left);
        assert_eq!(slot.delete(&keychain, &vault).unwrap(), !left, "{at}");
        assert_eq!(vault.contains(&at).unwrap(), left, "{at}");
        assert!(!slot.delete(&keychain, &vault).unwrap());
    }
}

/// A keychain that would make the delete fail stops a removal before the browser
/// profile goes.
#[test]
fn a_removal_checks_the_keychain_before_the_browser_profile_goes() {
    use crate::vault::{Refusal, Vault};
    use std::sync::Arc;
    for how in Refusal::ALL.map(Some).into_iter().chain([None]) {
        let dir = tempfile::tempdir().unwrap();
        let keys = Arc::new(MemoryKeys::new());
        let open = || Vault::new(keys.clone(), dir.path().join("vault"));
        let mut profiles = Profiles::default();
        profiles.add(name("adult1"));
        let gone = profiles.stored(&name("adult1")).unwrap();
        let entry = gone.storage().entry("session");
        open()
            .put(&entry, &pk_cli_secrets::Secret::new("s"))
            .unwrap();
        match how {
            Some(how) => keys.refuse(how),
            None => keys.cut_off(),
        }
        let (browser, dropped) = (Cell::new(true), Cell::new(false));
        let remove = |vault: &Vault| {
            remove_with_browser(
                &lock(&dir),
                &gone,
                || vault.read_key().map(drop),
                |_| Ok::<_, CliError>(browser.replace(false)),
                || vault.remove_owned(&gone),
                &|| {
                    dropped.set(true);
                    Ok(())
                },
            )
        };
        let e = remove(&open()).unwrap_err();
        assert!(e.key_not_given(), "{how:?}: {e}");
        assert!(browser.get() && !dropped.get());
        // By name it needs no key, only a keychain in reach.
        assert_eq!(open().reachable().is_ok(), how.is_some());
        keys.reconnect();
        assert!(open().contains(&entry).unwrap());
        remove(&open()).unwrap();
        assert!(!browser.get() && dropped.get() && !open().contains(&entry).unwrap());
    }
}

/// [`Slot::held_json`] over the vault, as [`Vault::held`] answers.
#[test]
fn a_slot_is_nothing_held_or_lost() {
    use crate::vault::{Held, Refusal, Vault};
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(MemoryKeys::new());
    let vault = Vault::new(keys.clone(), dir.path().join("vault"));
    // Never read: the slot is a vault entry.
    let keychain = CredentialStore::new("piekstra.pk-cli-auth.tests");
    let slot = Slot::Vault("work/session".into());
    let held = |vault: &Vault| slot.held_json::<u32>(&keychain, vault);
    assert_eq!(held(&vault).unwrap(), Held::Nothing);
    vault.put_json("work/session", &7).unwrap();
    assert_eq!(held(&vault).unwrap(), Held::Is(7));
    for how in Refusal::ALL {
        keys.refuse(how);
        let fresh = Vault::new(keys.clone(), vault.dir());
        assert!(held(&fresh).unwrap_err().key_not_given());
    }
    vault
        .put("work/session", &pk_cli_secrets::Secret::new("seven"))
        .unwrap();
    assert!(matches!(held(&vault).unwrap(), Held::Lost(_)));
}

/// A keychain item that is damaged is lost, so a logout can clear it: one that is
/// no text, one that Windows keeps in parts of which one is missing, and one that is
/// not the JSON asked for. One the keychain did not give is an error.
#[test]
fn a_damaged_keychain_item_is_lost_and_one_not_given_is_an_error() {
    use crate::vault::Held;
    use pk_cli_secrets::Secret;
    let held = |read| held_item::<u32>(read);
    assert_eq!(held(Ok(None)).unwrap(), Held::Nothing);
    assert_eq!(held(Ok(Some(Secret::new("7")))).unwrap(), Held::Is(7));
    let failed = |reason| Err(CliError::Keychain("reading".into()).because(reason));
    for lost in [
        Ok(Some(Secret::new("seven"))),
        failed(Reason::CredentialUnreadable),
    ] {
        assert!(matches!(held(lost).unwrap(), Held::Lost(_)));
    }
    for reason in [Reason::KeyNotRead, Reason::KeychainUnreachable] {
        assert!(held(failed(reason)).unwrap_err().key_not_given());
    }
}
