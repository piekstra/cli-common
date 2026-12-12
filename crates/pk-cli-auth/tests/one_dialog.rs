//! What a process has open at the keychain is the process's, so this is the only
//! test of its binary: another that leaves a read unanswered would be seen here.

use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use pk_cli_auth::vault::{KeyLoad, KeyStore, MemoryKeys, Vault};
use pk_cli_core::{CliError, Reason};
use pk_cli_secrets::{Reach, Secret};

/// Two vaults over the keychain in one process raise one dialog: the second fails
/// at once, and reads once the first is answered.
#[test]
fn a_process_asks_the_keychain_once() {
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
