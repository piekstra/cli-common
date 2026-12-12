use super::*;
use crate::refresh_lock::DELETED_UNSETTLED;
use crate::vault::{MemoryKeys, Refusal, Vault};
use pk_cli_core::Reason;
use std::sync::Arc;
use std::time::Duration;

/// A CLI with one sign-in in its vault, `<token>` or `<token>+<n>` once renewed.
struct Cli {
    dir: tempfile::TempDir,
    keys: Arc<MemoryKeys>,
    vault: Vault,
    lock: RefreshLock,
    /// What the provider was asked to end, in order.
    asked: RefCell<Vec<String>>,
    /// Whether it confirms.
    confirms: Cell<bool>,
    /// Each step, to see the order.
    steps: RefCell<Vec<&'static str>>,
    browser: Cell<bool>,
}

const ENTRY: &str = "work/session";

impl Cli {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let keys = Arc::new(MemoryKeys::new());
        let vault = Vault::new(keys.clone(), dir.path().join("vault"));
        let cli = Cli {
            lock: RefreshLock::at(dir.path().join("refresh.lock"))
                .wait_at_most(Duration::from_millis(60)),
            keys,
            vault,
            asked: RefCell::default(),
            confirms: Cell::new(true),
            steps: RefCell::default(),
            browser: Cell::new(true),
            dir,
        };
        cli.sign_in("first");
        cli
    }

    /// The same vault in a process that has not read its key yet.
    fn afresh(&self) -> Vault {
        Vault::new(self.keys.clone(), self.vault.dir())
    }

    fn sign_in(&self, token: &str) {
        self.vault
            .put_json(ENTRY, &serde_json::json!({ "token": token }))
            .unwrap();
    }

    fn held(&self, vault: &Vault) -> Result<Held<String>, CliError> {
        vault.held(ENTRY, |secret| {
            let v: serde_json::Value = match serde_json::from_str(secret.expose()) {
                Ok(v) => v,
                Err(_) => return Ok(None),
            };
            if v["format"] == 9 {
                return Err(CliError::Other("written by a newer release".into()));
            }
            Ok(v["token"].as_str().map(str::to_string))
        })
    }

    fn step(&self, step: &'static str) {
        self.steps.borrow_mut().push(step);
    }

    /// Run `with` on the sign-out of `vault`, `delete` in place of its own.
    fn out<R>(
        &self,
        vault: &Vault,
        delete: &dyn Fn() -> Result<bool, CliError>,
        with: impl FnOnce(&SignOut<'_, String>) -> R,
    ) -> R {
        with(&SignOut {
            lock: &self.lock,
            read: &|| Ok(vec![self.held(vault)?]),
            delete,
            same: &|a: &String, b: &String| a.split('+').next() == b.split('+').next(),
            end: &|token: &String| {
                self.step("end");
                self.asked.borrow_mut().push(token.clone());
                self.confirms.get()
            },
        })
    }

    fn logout(&self, vault: &Vault) -> Result<SignedOut, CliError> {
        self.out(vault, &|| self.delete(vault), |out| {
            out.logout(Some(&|| self.forget_browser()))
        })
    }

    fn remove(&self, vault: &Vault) -> Result<SignedOut, CliError> {
        self.out(vault, &|| self.delete(vault), |out| {
            out.remove(Some(&|| self.forget_browser()), &|| {
                self.step("drop");
                Ok(())
            })
        })
    }

    fn delete(&self, vault: &Vault) -> Result<bool, CliError> {
        self.step("delete");
        vault.delete(ENTRY)
    }

    fn forget_browser(&self) -> Result<bool, CliError> {
        self.step("browser");
        Ok(self.browser.replace(false))
    }

    fn stored(&self) -> bool {
        self.vault.contains(ENTRY).unwrap()
    }
}

#[test]
fn a_logout_ends_then_deletes_and_a_removal_drops_the_profile_last() {
    let cli = Cli::new();
    let done = cli.logout(&cli.vault).unwrap();
    assert!(done.removed && done.lost.is_empty());
    assert_eq!(
        (done.ended, done.browser_profile_removed),
        (Some(true), Some(true))
    );
    assert_eq!(*cli.steps.borrow(), ["end", "delete", "browser"]);
    assert!(!cli.stored());

    // Again: nothing is there to end.
    let done = cli.logout(&cli.vault).unwrap();
    assert!(!done.removed);
    assert_eq!(
        (done.ended, done.browser_profile_removed),
        (None, Some(false))
    );
    assert_eq!(*cli.asked.borrow(), ["first"]);

    let cli = Cli::new();
    let done = cli.remove(&cli.vault).unwrap();
    assert!(done.removed);
    assert_eq!(
        *cli.steps.borrow(),
        ["browser", "end", "delete", "browser", "drop"]
    );
}

/// Denied, refused, not answered and out of reach: nothing is deleted, ended or
/// dropped, and the same command does it all once the key is given.
#[test]
fn a_key_that_is_not_given_stops_it_with_nothing_changed() {
    for how in Refusal::ALL.map(Some).into_iter().chain([None]) {
        for remove in [false, true] {
            let cli = Cli::new();
            match how {
                Some(how) => cli.keys.refuse(how),
                None => cli.keys.cut_off(),
            }
            let run = || match remove {
                true => cli.remove(&cli.afresh()),
                false => cli.logout(&cli.afresh()),
            };
            let e = run().unwrap_err();
            assert!(e.key_not_given(), "{how:?}: {e}");
            assert!(cli.steps.borrow().is_empty(), "{how:?}");
            assert!(cli.browser.get());
            cli.keys.reconnect();
            assert!(cli.stored());
            assert_eq!(run().unwrap().ended, Some(true));
            assert!(!cli.stored());
        }
    }
}

/// With the key gone, the entry damaged, or what it holds no sign-in, it is
/// deleted, the provider is not told, and that is said once.
#[test]
fn a_lost_sign_in_is_deleted_and_said_once() {
    let damage: [fn(&Cli); 3] = [
        |cli| cli.keys.forget(),
        |cli| {
            for f in std::fs::read_dir(cli.vault.dir()).unwrap().flatten() {
                if f.path().extension().is_some_and(|x| x == "pkv") {
                    std::fs::write(f.path(), b"PKV1 damaged").unwrap();
                }
            }
        },
        |cli| {
            let junk = pk_cli_secrets::Secret::new("{nope");
            cli.vault.put(ENTRY, &junk).unwrap();
        },
    ];
    for damage in damage {
        let cli = Cli::new();
        damage(&cli);
        let done = cli.logout(&cli.afresh()).unwrap();
        assert!(done.removed);
        assert_eq!((done.ended, done.lost.len()), (None, 1));
        assert!(cli.asked.borrow().is_empty() && !cli.stored());
    }
    // One a newer release wrote is not lost: nothing is removed over it.
    let cli = Cli::new();
    cli.vault
        .put_json(ENTRY, &serde_json::json!({ "format": 9 }))
        .unwrap();
    let e = cli.logout(&cli.vault).unwrap_err();
    assert!(e.message().contains("newer release") && cli.stored());
}

/// A renewal finished meanwhile is the same sign-in and is ended once. Another
/// sign-in is ended as well, the newest first.
#[test]
fn what_was_stored_meanwhile_is_ended_when_it_is_another_sign_in() {
    for (meanwhile, asked) in [
        ("first+1", vec!["first"]),
        ("second", vec!["first", "second"]),
    ] {
        let cli = Cli::new();
        let once = Cell::new(true);
        let out = SignOut {
            lock: &cli.lock,
            read: &|| Ok(vec![cli.held(&cli.vault)?]),
            delete: &|| cli.delete(&cli.vault),
            same: &|a: &String, b: &String| a.split('+').next() == b.split('+').next(),
            end: &|token: &String| {
                cli.asked.borrow_mut().push(token.clone());
                if once.replace(false) {
                    cli.sign_in(meanwhile);
                }
                true
            },
        };
        assert_eq!(out.logout(None).unwrap().ended, Some(true));
        assert_eq!(*cli.asked.borrow(), asked);
        assert!(!cli.stored());
    }
}

/// Another process holds the lock, then stores a sign-in and frees it: the
/// second delete finds that one, and it is ended too.
#[test]
fn a_sign_in_stored_under_the_lock_meanwhile_is_deleted_and_ended() {
    let mut cli = Cli::new();
    cli.lock = cli.lock.clone().wait_at_most(Duration::from_secs(20));
    let (held, holding) = std::sync::mpsc::channel();
    let other = Vault::new(cli.keys.clone(), cli.vault.dir());
    let lock = RefreshLock::at(cli.dir.path().join("refresh.lock"));
    let thread = std::thread::spawn(move || {
        lock.hold(|| {
            held.send(()).unwrap();
            while other.contains(ENTRY)? {
                std::thread::sleep(Duration::from_millis(5));
            }
            other.put_json(ENTRY, &serde_json::json!({ "token": "theirs" }))
        })
        .unwrap();
    });
    holding.recv().unwrap();
    let done = cli.logout(&cli.vault).unwrap();
    thread.join().unwrap();
    assert!(done.removed);
    assert_eq!(*cli.asked.borrow(), ["first", "theirs"]);
    assert!(!cli.stored());
}

/// The lock stays another process's past the wait: the sign-in is deleted and
/// ended, also one that only the delete found, and the browser profile goes. Only
/// then is it an error, which says that the sign-in is gone and, when the provider
/// did not confirm it, that it may be live there. A removal keeps the profile.
#[test]
fn without_the_lock_everything_deleted_is_ended_before_the_error() {
    for confirms in [true, false] {
        for remove in [false, true] {
            let cli = Cli::new();
            cli.confirms.set(confirms);
            let first = Cell::new(true);
            let delete = || cli.delete(&cli.vault);
            let out = SignOut {
                lock: &cli.lock,
                read: &|| {
                    // Another one is stored after the first read.
                    let held = cli.held(&cli.vault)?;
                    if first.replace(false) {
                        cli.sign_in("second");
                    }
                    Ok(vec![held])
                },
                delete: &delete,
                same: &|a: &String, b: &String| a == b,
                end: &|token: &String| {
                    cli.asked.borrow_mut().push(token.clone());
                    cli.confirms.get()
                },
            };
            let holder = RefreshLock::at(cli.dir.path().join("refresh.lock"));
            let e = holder
                .hold(|| {
                    Ok(match remove {
                        true => out.remove(Some(&|| cli.forget_browser()), &|| {
                            panic!("the profile was dropped")
                        }),
                        false => out.logout(Some(&|| cli.forget_browser())),
                    })
                })
                .unwrap()
                .unwrap_err();
            assert_eq!((e.exit_code(), e.reason()), (5, Some(DELETED_UNSETTLED)));
            assert_eq!(*cli.asked.borrow(), ["first", "second"]);
            assert_eq!(e.message().contains("may still be live"), !confirms, "{e}");
            assert!(!cli.stored() && !cli.browser.get());
        }
    }
}

/// Without the lock, one that does not read is said to have gone unended too.
#[test]
fn without_the_lock_a_lost_sign_in_is_said_in_the_error() {
    let cli = Cli::new();
    cli.keys.forget();
    let fresh = cli.afresh();
    let holder = RefreshLock::at(cli.dir.path().join("refresh.lock"));
    let e = holder.hold(|| Ok(cli.logout(&fresh))).unwrap().unwrap_err();
    assert_eq!(e.reason(), Some(DELETED_UNSETTLED));
    assert!(e.message().contains("may still be live"), "{e}");
    assert!(cli.asked.borrow().is_empty() && !cli.stored());
}

/// A sign-in the provider did not end is deleted all the same, and the answer
/// says so.
#[test]
fn a_failed_end_still_deletes_and_is_answered() {
    let cli = Cli::new();
    cli.confirms.set(false);
    let done = cli.logout(&cli.vault).unwrap();
    assert!(done.removed);
    assert_eq!(done.ended, Some(false));
    assert!(!cli.stored());
}

/// Cut off between the end and the delete, by a panic here as by an interrupt:
/// the sign-in is still stored, the lock is free, and the same command finishes.
#[test]
fn a_run_cut_off_before_the_delete_is_finished_by_the_next() {
    for remove in [false, true] {
        let cli = Cli::new();
        let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            cli.out(&cli.vault, &|| panic!("cut off"), |out| match remove {
                true => out.remove(None, &|| Ok(())),
                false => out.logout(None),
            })
        }));
        assert!(cut.is_err());
        assert!(cli.stored());
        assert_eq!(*cli.asked.borrow(), ["first"]);
        let done = match remove {
            true => cli.remove(&cli.vault),
            false => cli.logout(&cli.vault),
        }
        .unwrap();
        assert!(done.removed && !cli.stored());
        // The provider is asked again, as it may not have been told.
        assert_eq!(*cli.asked.borrow(), ["first", "first"]);
    }
}

/// When the delete fails, the browser profile and the profile stay, and the error
/// is the delete's.
#[test]
fn a_delete_that_fails_keeps_the_rest() {
    let cli = Cli::new();
    let fails = || Err(CliError::Other("read-only".into()).because(Reason::Forbidden));
    let e = cli
        .out(&cli.vault, &fails, |out| {
            out.logout(Some(&|| cli.forget_browser()))
        })
        .unwrap_err();
    assert_eq!(e.reason(), Some(Reason::Forbidden));
    assert!(cli.stored() && cli.browser.get());
    let e = cli
        .out(&cli.vault, &fails, |out| {
            out.remove(None, &|| panic!("the profile was dropped"))
        })
        .unwrap_err();
    assert_eq!(e.reason(), Some(Reason::Forbidden));
}

/// The browser profile is refused after the sign-in is gone: the error still says
/// that the provider did not confirm the end, or was not told of one that does not
/// read, since the next run finds nothing to say it of.
#[test]
fn a_browser_error_after_the_delete_says_what_may_still_be_live() {
    let open = || Err(CliError::Other("a browser is open on the profile".into()));
    for (confirms, lost) in [(true, false), (false, false), (true, true)] {
        let cli = Cli::new();
        cli.confirms.set(confirms);
        if lost {
            cli.keys.forget();
        }
        let vault = cli.afresh();
        let e = cli
            .out(&vault, &|| cli.delete(&vault), |out| {
                out.logout(Some(&open))
            })
            .unwrap_err();
        assert!(e.message().contains("a browser is open"), "{e}");
        let said = |what: &str| e.message().contains(what);
        assert_eq!(said("did not confirm"), !confirms, "{e}");
        assert_eq!(said("without telling the provider"), lost, "{e}");
        assert!(!cli.stored());
    }
}

/// A sign-in that does not read and is still stored was not deleted, and the error
/// does not say that it was.
#[test]
fn a_delete_that_fails_says_no_unread_sign_in_is_gone() {
    let cli = Cli::new();
    cli.keys.forget();
    let fails = || Err(CliError::Other("read-only".into()));
    for remove in [false, true] {
        let e = cli
            .out(&cli.afresh(), &fails, |out| match remove {
                true => out.remove(None, &|| panic!("the profile was dropped")),
                false => out.logout(None),
            })
            .unwrap_err();
        assert_eq!(e.message(), "read-only");
        assert!(cli.stored());
    }
}

/// A CLI with nothing to end reads nothing: what is stored goes whatever the
/// keychain says, short of being out of reach.
#[test]
fn with_nothing_to_end_no_key_is_read() {
    for how in Refusal::ALL {
        let cli = Cli::new();
        cli.keys.refuse(how);
        let reads = cli.keys.reads();
        let vault = cli.afresh();
        let out = SignOut::<String> {
            lock: &cli.lock,
            read: &|| Ok(Vec::new()),
            delete: &|| cli.delete(&vault),
            same: &|_, _| true,
            end: &|_| panic!("something was ended"),
        };
        let done = out.logout(Some(&|| cli.forget_browser())).unwrap();
        assert!(done.removed && done.lost.is_empty());
        assert_eq!(done.ended, None);
        assert_eq!(cli.keys.reads(), reads);
    }
}
