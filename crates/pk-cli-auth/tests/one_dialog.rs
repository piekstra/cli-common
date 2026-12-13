//! What a process has open at the keychain is the process's, so the tests here take
//! turns: one that leaves a read unanswered would be seen by the other.

use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use pk_cli_auth::vault::{KeyLoad, KeyStore, MemoryKeys, Vault};
use pk_cli_core::{CliError, Reason};
use pk_cli_secrets::wait::{NotNow, OneRead};
use pk_cli_secrets::{Reach, Secret};

static TURN: Mutex<()> = Mutex::new(());

/// The keychain, whose first read here waits on a dialog.
struct Keychain(Arc<MemoryKeys>, Mutex<Option<mpsc::Receiver<()>>>);
impl KeyStore for Keychain {
    fn get(&self, account: &str) -> Result<Option<Secret>, CliError> {
        if let Some(dialog) = self.1.lock().unwrap().take() {
            let _ = dialog.recv();
        }
        self.0.get(account)
    }
    fn set(&self, account: &str, value: &Secret) -> Result<(), CliError> {
        self.0.set(account, value)
    }
    fn delete(&self, account: &str) -> Result<bool, CliError> {
        self.0.delete(account)
    }
    fn keychain_service(&self) -> Option<&str> {
        Some("piekstra.demo")
    }
    fn reach(&self) -> Reach {
        self.0.reach()
    }
}
/// Two vaults over the keychain in one process raise one dialog: the second fails
/// at once, and reads once the first is answered.
#[test]
fn a_process_asks_the_keychain_once() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(MemoryKeys::new());
    Vault::new(Arc::clone(&keys), dir.path())
        .put("work/session", &Secret::new("one"))
        .unwrap();
    let reads = keys.reads();
    let (answer, dialog) = mpsc::channel();
    let open = |dialog, wait| {
        Vault::new(Keychain(Arc::clone(&keys), Mutex::new(dialog)), dir.path())
            .bound_key_reads(wait)
    };
    let first = open(Some(dialog), Duration::from_millis(20));
    // Long enough that a read which waited would show.
    let second = open(None, Duration::from_secs(60));
    for vault in [&first, &second] {
        let e = vault.get("work/session").unwrap_err();
        assert_eq!((e.exit_code(), e.reason()), (3, Some(Reason::KeyNotRead)));
        assert!(e.remedy().unwrap().starts_with("do not run this again yet"));
    }
    assert_eq!(second.load_key(Duration::ZERO).unwrap(), KeyLoad::Waiting);
    assert_eq!(keys.reads(), reads, "only the first asked");
    answer.send(()).unwrap();
    let started = Instant::now();
    while pk_cli_secrets::wait::one_is_open() {
        assert!(started.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(5));
    }
    for vault in [&first, &second] {
        let held = vault.get("work/session").unwrap().unwrap();
        assert_eq!(held.expose(), "one");
    }
}

/// While one vault's read waits on its dialog, `load_key` and a read of another vault
/// wait for it, and then read: neither raises a dialog, reports the key missing or
/// fails for a read that is merely running.
#[test]
fn a_vault_waits_for_another_read_of_the_process() {
    const LONG: Duration = Duration::from_secs(20);
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(MemoryKeys::new());
    Vault::new(Arc::clone(&keys), dir.path())
        .put("work/session", &Secret::new("one"))
        .unwrap();
    let before = keys.reads();
    let open = |dialog| {
        Vault::new(Keychain(Arc::clone(&keys), Mutex::new(dialog)), dir.path())
            .bound_key_reads(LONG)
    };
    let (answer, dialog) = mpsc::channel();
    let (first, loads, gets) = (open(Some(dialog)), open(None), open(None));
    let get = |vault: &Vault| {
        vault
            .get("work/session")
            .unwrap()
            .unwrap()
            .expose()
            .to_string()
    };
    std::thread::scope(|scope| {
        let first = scope.spawn(|| get(&first));
        // Its read has begun: a turn is taken, and no other can be.
        let started = Instant::now();
        while OneRead::try_begin().map(drop) != Err(NotNow::Running) {
            assert!(started.elapsed() < LONG);
            std::thread::sleep(Duration::from_millis(2));
        }
        let loads = scope.spawn(|| loads.load_key(LONG).unwrap());
        let gets = scope.spawn(|| get(&gets));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!loads.is_finished() && !gets.is_finished());
        assert_eq!(
            keys.reads(),
            before,
            "a second read while the dialog is open"
        );
        answer.send(()).unwrap();
        assert_eq!(first.join().unwrap(), "one");
        assert_eq!(loads.join().unwrap(), KeyLoad::Loaded);
        assert_eq!(gets.join().unwrap(), "one");
    });
    assert_eq!(keys.reads(), before + 3);
}
