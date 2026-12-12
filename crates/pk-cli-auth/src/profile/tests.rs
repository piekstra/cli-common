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
    let of = |p: &Profiles, n: &str| Slot::of(p, &name(n), "session");
    assert_eq!(of(&p, "adult1"), Slot::Keychain("credentials".into()));
    assert_eq!(of(&p, "adult2"), Slot::Vault("adult2/session".into()));
    let Slot::Vault(new) = of(&p, "adult3") else {
        panic!("a new profile's sign-in is in the vault");
    };
    assert!(new.starts_with("adult3.") && new.ends_with("/session"));

    p.rename(&name("adult2"), &name("parent")).unwrap();
    assert_eq!(of(&p, "parent"), Slot::Vault("adult2/session".into()));
    // The freed name is no profile, and reaches no profile's entry.
    let Slot::Vault(none) = of(&p, "adult2") else {
        panic!("no adopted item");
    };
    assert!(none.starts_with('_'), "{none}");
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
