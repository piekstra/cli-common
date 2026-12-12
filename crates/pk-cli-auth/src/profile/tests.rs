use std::cell::{Cell, RefCell};
use std::time::Duration;

use super::*;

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
    assert_eq!(renamed, Slot::Vault(session.clone()));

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
