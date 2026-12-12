use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use pk_cli_config::profile::{ProfileName, Profiles};

use super::*;

/// A directory of the test's own, removed when it ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "pk-cli-vault-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        TempDir(dir)
    }

    fn vault_with(&self, keys: &Arc<MemoryKeys>) -> Vault {
        Vault::new(Arc::clone(keys), self.0.join("vault"))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn secret(text: &str) -> Secret {
    Secret::new(text)
}

#[test]
fn an_entry_reads_back_and_is_gone_once_deleted() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    vault.put("adult1/org-1/p-1", &secret("one")).unwrap();
    vault.put("adult1/org-1/p-2", &secret("two")).unwrap();
    vault
        .put("adult1/org-1/p-1", &secret("one, renewed"))
        .unwrap();
    assert_eq!(
        vault.get("adult1/org-1/p-1").unwrap().unwrap().expose(),
        "one, renewed"
    );
    assert_eq!(
        vault.names().unwrap(),
        ["adult1/org-1/p-1", "adult1/org-1/p-2"]
    );
    assert!(vault.delete("adult1/org-1/p-1").unwrap());
    assert!(!vault.delete("adult1/org-1/p-1").unwrap());
    assert!(vault.get("adult1/org-1/p-1").unwrap().is_none());
    assert_eq!(vault.names().unwrap(), ["adult1/org-1/p-2"]);
}

#[test]
fn contains_finds_an_entry_without_the_key() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    assert!(!vault.contains("_client/sandbox").unwrap());
    vault.put("_client/sandbox", &secret("pair")).unwrap();
    // A new process: nothing cached, and the check reads no key.
    let fresh = tmp.vault_with(&keys);
    let reads = keys.reads();
    assert!(fresh.contains("_client/sandbox").unwrap());
    assert!(!fresh.contains("_client/production").unwrap());
    assert_eq!(keys.reads(), reads);
    assert!(fresh.delete("_client/sandbox").unwrap());
    assert!(!fresh.contains("_client/sandbox").unwrap());
}

#[test]
fn nothing_stored_reads_no_key_and_writes_none() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    assert!(vault.get("adult1/org-1/p-1").unwrap().is_none());
    assert!(vault.names().unwrap().is_empty());
    assert!(!vault.delete("adult1/org-1/p-1").unwrap());
    assert!(!vault.contains("adult1/org-1/p-1").unwrap());
    assert_eq!((keys.reads(), keys.writes()), (0, 0));
    assert!(!vault.dir().exists(), "a read creates nothing");
}

#[test]
fn the_key_is_made_once_and_read_once_per_process() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    for i in 0..5 {
        vault.put(&format!("entry-{i}"), &secret("x")).unwrap();
    }
    assert_eq!(keys.writes(), 1);
    let reads = keys.reads();

    // A second process: one more read, however many entries.
    let again = tmp.vault_with(&keys);
    assert_eq!(again.names().unwrap().len(), 5);
    for i in 0..5 {
        assert!(again.get(&format!("entry-{i}")).unwrap().is_some());
    }
    assert_eq!(keys.reads(), reads + 1);
    assert_eq!(keys.writes(), 1);
}

#[test]
fn two_first_writers_share_one_key() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let dir = tmp.0.join("vault");
    let writers: Vec<_> = (0..8)
        .map(|i| {
            let (keys, dir) = (Arc::clone(&keys), dir.clone());
            std::thread::spawn(move || {
                Vault::new(keys, dir)
                    .put(&format!("entry-{i}"), &Secret::new("x"))
                    .unwrap()
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap();
    }
    assert_eq!(keys.writes(), 1, "one key for every writer");
    assert_eq!(tmp.vault_with(&keys).names().unwrap().len(), 8);
}

#[test]
fn a_file_copied_over_another_reads_as_an_error() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    vault.put("a", &secret("for a")).unwrap();
    vault.put("b", &secret("for b")).unwrap();
    fs::copy(vault.entry_path("a"), vault.entry_path("b")).unwrap();
    let err = vault.get("b").unwrap_err();
    assert!(err.to_string().contains("does not decrypt"), "{err}");
    assert!(!err.to_string().contains("for a"), "{err}");
    assert_eq!(err.remedy(), Some(REMEDY_DELETE_ENTRY));
}

#[test]
fn a_changed_byte_reads_as_an_error_with_no_value_in_it() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    vault.put("a", &secret("the value")).unwrap();
    let path = vault.entry_path("a");
    let mut bytes = fs::read(&path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    fs::write(&path, bytes).unwrap();
    let err = vault.get("a").unwrap_err();
    assert!(!err.to_string().contains("the value"), "{err}");
    assert!(vault.names().unwrap().is_empty());
}

#[test]
fn one_damaged_entry_leaves_the_others_listed() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    vault.put("a", &secret("x")).unwrap();
    vault.put("b", &secret("y")).unwrap();
    fs::write(vault.entry_path("a"), b"PKV1 damaged").unwrap();
    let listing = vault.list().unwrap();
    assert_eq!(listing.names, ["b"]);
    assert_eq!(listing.unreadable, [vault.entry_path("a")]);
    assert_eq!(vault.names().unwrap(), ["b"]);
    assert!(vault.get("b").unwrap().is_some());
}

#[test]
fn a_lost_key_is_an_error_and_never_replaced_while_entries_exist() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    tmp.vault_with(&keys).put("a", &secret("x")).unwrap();
    keys.forget();
    let vault = tmp.vault_with(&keys);
    let err = vault.get("a").unwrap_err();
    assert_eq!(err.exit_code(), 1, "{err}");
    assert!(err.to_string().contains(KEY_ACCOUNT), "{err}");
    assert!(vault.put("b", &secret("y")).is_err());
    assert_eq!(keys.writes(), 1, "no second key");
    assert_eq!(err.remedy(), Some(REMEDY_CLEAR));
    // Once the entries are cleared, a new key can be made.
    assert!(vault.delete("a").unwrap());
    vault.put("b", &secret("y")).unwrap();
    assert_eq!(keys.writes(), 2);
}

#[test]
fn a_lost_key_names_its_reason() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    tmp.vault_with(&keys).put("a", &secret("x")).unwrap();
    keys.forget();
    let vault = tmp.vault_with(&keys);
    for err in [
        vault.get("a").unwrap_err(),
        vault.list().unwrap_err(),
        vault.put("b", &secret("y")).unwrap_err(),
        KeyLoad::Missing.failure().unwrap(),
        QuietLoad::Missing.failure().unwrap(),
    ] {
        assert_eq!(err.exit_code(), 1, "{err}");
        assert_eq!(err.reason(), Some(KEY_UNUSABLE), "{err}");
    }
    assert_eq!(
        vault.load_key(Duration::from_secs(5)).unwrap(),
        KeyLoad::Missing
    );
    assert_eq!(vault.load_key_quietly().unwrap(), QuietLoad::Missing);
    keys.set(KEY_ACCOUNT, &secret("not a key")).unwrap();
    let err = tmp.vault_with(&keys).get("a").unwrap_err();
    assert_eq!(err.reason(), Some(KEY_UNUSABLE), "{err}");
}

/// What a macOS process that outlived its login session sees: the key item
/// is there, and every keychain call fails. Nothing is called lost, nothing
/// is removed, and once the keychain answers again every entry reads.
#[test]
fn an_unreachable_keychain_is_never_a_lost_key_and_removes_nothing() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let writer = tmp.vault_with(&keys);
    writer.put("drive/p/client", &secret("client")).unwrap();
    writer.put("drive/p/token", &secret("token")).unwrap();
    keys.cut_off();
    let vault = tmp.vault_with(&keys);
    let unreachable = |err: CliError| {
        assert_eq!(err.exit_code(), 5, "{err}");
        assert_eq!(err.reason(), Some(Reason::KeychainUnreachable), "{err}");
        assert_ne!(err.remedy(), Some(REMEDY_CLEAR), "{err}");
        let text = err.to_string();
        assert!(!text.contains(KEY_ACCOUNT), "not a missing key: {text}");
    };
    unreachable(vault.get("drive/p/token").unwrap_err());
    unreachable(vault.list().unwrap_err());
    unreachable(vault.load_key(Duration::from_secs(5)).unwrap_err());
    unreachable(vault.load_key_quietly().unwrap_err());
    unreachable(vault.put("drive/q/token", &secret("other")).unwrap_err());
    unreachable(vault.delete("drive/p/token").unwrap_err());
    unreachable(vault.clear().unwrap_err());
    let check = vault.check_key(&KeyArgs::default()).unwrap();
    unreachable(check.failure().cloned().unwrap());
    // Nothing was removed or replaced: the entries and the key are as they
    // were, and a deletion of an entry that is not there still answers.
    assert!(vault.contains("drive/p/token").unwrap());
    assert!(vault.contains("drive/p/client").unwrap());
    assert!(!vault.delete("drive/q/token").unwrap());
    assert_eq!(keys.writes(), 1, "no new key");
    keys.reconnect();
    let back = tmp.vault_with(&keys);
    assert_eq!(
        back.get("drive/p/token").unwrap().unwrap().expose(),
        "token"
    );
    assert_eq!(back.names().unwrap(), ["drive/p/client", "drive/p/token"]);
}

/// A wrapper around the OS keychain that does not forward `reach` still
/// gets an answer: the vault asks the keychain itself. A store that is not
/// a keychain's, or that answers, is taken at its word.
#[test]
fn a_keychain_store_that_cannot_say_its_reach_is_asked_of_the_keychain() {
    struct Wrapper(Option<&'static str>, Reach);
    impl KeyStore for Wrapper {
        fn get(&self, _: &str) -> Result<Option<Secret>, CliError> {
            Ok(None)
        }
        fn set(&self, _: &str, _: &Secret) -> Result<(), CliError> {
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<bool, CliError> {
            Ok(false)
        }
        fn keychain_service(&self) -> Option<&str> {
            self.0
        }
        fn reach(&self) -> Reach {
            self.1.clone()
        }
    }
    let cut = || Reach::Unreachable("status -50".into());
    let unasked = || -> Reach { panic!("the keychain asked when the store answered") };
    let keychain = Some("piekstra.wrapper.hermetic-tests");
    assert_eq!(reach_of(&Wrapper(keychain, Reach::Unknown), cut), cut());
    assert_eq!(
        reach_of(&Wrapper(None, Reach::Unknown), unasked),
        Reach::Unknown
    );
    assert_eq!(
        reach_of(&Wrapper(keychain, Reach::Reachable), unasked),
        Reach::Reachable
    );
    assert_eq!(reach_of(&Wrapper(keychain, cut()), unasked), cut());
}

/// A store whose reads answer "absent" while it says it cannot be reached:
/// the vault asks before calling the key missing, whatever the store's reads
/// answer.
#[test]
fn a_store_that_answers_absent_while_out_of_reach_is_not_believed() {
    struct Blind;
    impl KeyStore for Blind {
        fn get(&self, _: &str) -> Result<Option<Secret>, CliError> {
            Ok(None)
        }
        fn set(&self, _: &str, _: &Secret) -> Result<(), CliError> {
            panic!("a key written to a keychain out of reach")
        }
        fn delete(&self, _: &str) -> Result<bool, CliError> {
            panic!("a key deleted from a keychain out of reach")
        }
        fn get_quiet(&self, _: &str) -> Result<QuietRead, CliError> {
            Ok(QuietRead::Absent)
        }
        fn reach(&self) -> Reach {
            Reach::Unreachable("the keychain search list does not read: status -50".into())
        }
    }
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    tmp.vault_with(&keys).put("a", &secret("x")).unwrap();
    let vault = Vault::new(Blind, tmp.0.join("vault"));
    for err in [
        vault.get("a").unwrap_err(),
        vault.list().unwrap_err(),
        vault.load_key(Duration::from_secs(5)).unwrap_err(),
        vault.load_key_quietly().unwrap_err(),
        vault.put("b", &secret("y")).unwrap_err(),
        vault.delete("a").unwrap_err(),
        vault.clear().unwrap_err(),
    ] {
        assert_eq!(err.exit_code(), 5, "{err}");
        assert_eq!(err.reason(), Some(Reason::KeychainUnreachable), "{err}");
    }
    assert!(vault.contains("a").unwrap());
    // An empty vault out of reach makes no key either.
    let empty = TempDir::new();
    let err = Vault::new(Blind, empty.0.join("vault"))
        .put("a", &secret("x"))
        .unwrap_err();
    assert_eq!(err.exit_code(), 5, "{err}");
}

#[test]
fn clear_removes_every_entry_and_the_key() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    vault.put("a", &secret("x")).unwrap();
    vault.put("b", &secret("y")).unwrap();
    fs::write(vault.dir().join(".stray.tmp"), b"").unwrap();
    assert_eq!(vault.clear().unwrap(), 2);
    assert!(keys.get(KEY_ACCOUNT).unwrap().is_none());
    assert!(vault.names().unwrap().is_empty());
    assert!(!vault.dir().join(".stray.tmp").exists());
    // A key that is not a key is cleared the same way.
    keys.set(KEY_ACCOUNT, &secret("not a key")).unwrap();
    assert!(vault.put("c", &secret("z")).is_err());
    assert_eq!(vault.clear().unwrap(), 0);
    vault.put("c", &secret("z")).unwrap();
    assert_eq!(vault.get("c").unwrap().unwrap().expose(), "z");
    // A vault that never existed: nothing to remove, nothing created.
    let other = TempDir::new();
    let fresh = other.vault_with(&Arc::new(MemoryKeys::new()));
    assert_eq!(fresh.clear().unwrap(), 0);
    assert!(!fresh.dir().exists());
}

#[test]
fn a_writer_holding_the_old_key_makes_a_new_one_after_a_clear() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let agent = tmp.vault_with(&keys);
    agent.put("adult1/session", &secret("one")).unwrap();
    // Another process forgets every sign-in.
    assert_eq!(tmp.vault_with(&keys).clear().unwrap(), 1);
    // The agent's renewal lands after it, with its key still cached.
    agent.put("adult1/session", &secret("two")).unwrap();
    let fresh = tmp.vault_with(&keys);
    assert_eq!(
        fresh.get("adult1/session").unwrap().unwrap().expose(),
        "two"
    );
    assert_eq!(keys.writes(), 2, "a second key, made after the clear");
}

#[test]
fn a_reader_holding_the_old_key_follows_a_new_one() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let reader = tmp.vault_with(&keys);
    reader.put("a", &secret("old")).unwrap();
    assert_eq!(reader.get("a").unwrap().unwrap().expose(), "old");
    let other = tmp.vault_with(&keys);
    other.clear().unwrap();
    other.put("a", &secret("new")).unwrap();
    other.put("b", &secret("b")).unwrap();
    assert_eq!(reader.get("a").unwrap().unwrap().expose(), "new");
    assert_eq!(reader.names().unwrap(), ["a", "b"]);
}

#[test]
fn items_move_in_read_back_and_only_then_leave() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    let old = MemoryKeys::new();
    old.set("smart/org-1/p-1", &secret("session one")).unwrap();
    old.set("smart/org-1/p-2", &secret("session two, older"))
        .unwrap();
    vault
        .put("adult1/org-1/p-2", &secret("session two"))
        .unwrap();
    let pairs = [
        ("smart/org-1/p-1", "adult1/org-1/p-1"),
        ("smart/org-1/p-2", "adult1/org-1/p-2"),
        ("smart/org-1/p-3", "adult1/org-1/p-3"),
    ];
    let done = vault.migrate_from(&old, &pairs).unwrap();
    assert_eq!(
        done,
        Migration {
            moved: 1,
            kept: 1,
            absent: 1
        }
    );
    assert_eq!(
        vault.get("adult1/org-1/p-1").unwrap().unwrap().expose(),
        "session one"
    );
    assert_eq!(
        vault.get("adult1/org-1/p-2").unwrap().unwrap().expose(),
        "session two"
    );
    assert!(old.get("smart/org-1/p-1").unwrap().is_none());
    assert!(old.get("smart/org-1/p-2").unwrap().is_none());
    // Again: nothing left to move, and no item read but absent ones.
    let reads = old.reads();
    let again = vault.migrate_from(&old, &pairs[..1]).unwrap();
    assert_eq!(again.kept, 1);
    assert_eq!(old.reads(), reads, "a kept entry reads no item");
}

#[test]
fn a_failed_move_keeps_the_item() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    tmp.vault_with(&keys).put("x", &secret("x")).unwrap();
    keys.forget();
    // A new process: the key is gone and an entry is there.
    let vault = tmp.vault_with(&keys);
    let old = MemoryKeys::new();
    old.set("item", &secret("the session")).unwrap();
    assert!(vault.migrate_from(&old, &[("item", "entry")]).is_err());
    assert_eq!(old.get("item").unwrap().unwrap().expose(), "the session");
}

#[test]
fn a_held_key_lock_is_waited_for_and_then_refused() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp
        .vault_with(&keys)
        .wait_at_most(Duration::from_millis(200));
    vault.ensure_dir().unwrap();
    let held = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(vault.dir().join(LOCK_FILE))
        .unwrap();
    held.lock().unwrap();
    let started = Instant::now();
    let err = vault.put("a", &secret("x")).unwrap_err();
    assert!(started.elapsed() >= Duration::from_millis(200));
    assert_eq!(err.exit_code(), 5, "{err}");
    assert!(err.to_string().contains(LOCK_FILE), "{err}");
    assert_eq!(keys.writes(), 0);
    drop(held);
    vault.put("a", &secret("x")).unwrap();
}

#[test]
fn a_key_item_that_is_not_a_key_is_an_error() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    keys.set(KEY_ACCOUNT, &secret(r#"{"format":1,"key":"not hex"}"#))
        .unwrap();
    let err = tmp.vault_with(&keys).put("a", &secret("x")).unwrap_err();
    assert!(err.to_string().contains("not a vault key"), "{err}");
}

/// A key item that is no text, which the keychain read itself refuses.
struct NotText;

impl KeyStore for NotText {
    fn get(&self, _: &str) -> Result<Option<Secret>, CliError> {
        Err(CliError::Keychain("not UTF-8".into()).because(Reason::CredentialUnreadable))
    }
    fn set(&self, _: &str, _: &Secret) -> Result<(), CliError> {
        panic!("a key was written over it")
    }
    fn delete(&self, _: &str) -> Result<bool, CliError> {
        Ok(true)
    }
}

/// The vault's key is lost then, with the remedy of that, as one that does not
/// parse: it is no damaged entry that a new sign-in replaces.
#[test]
fn a_key_item_that_is_no_text_is_a_lost_key() {
    let tmp = TempDir::new();
    tmp.vault_with(&Arc::new(MemoryKeys::new()))
        .put("a", &secret("x"))
        .unwrap();
    let vault = || Vault::new(NotText, tmp.0.join("vault"));
    let lost = |e: &CliError| {
        assert_eq!(
            (e.reason(), e.remedy()),
            (Some(KEY_UNUSABLE), Some(REMEDY_CLEAR))
        );
    };
    match vault().read_key().unwrap() {
        KeyState::Lost(e) => lost(&e),
        other => panic!("{other:?}"),
    }
    lost(&vault().before_signin().unwrap_err());
    lost(&vault().get("a").unwrap_err());
    let check = vault().check_key(&KeyArgs::default()).unwrap();
    lost(check.failure().unwrap());
}

#[test]
fn no_name_or_value_is_on_disk_in_the_clear() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    vault
        .put("adult1/org-1/patient-77", &secret("refresh-token-value"))
        .unwrap();
    for entry in fs::read_dir(vault.dir()).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            !name.contains("adult1") && !name.contains("patient"),
            "{name}"
        );
        let bytes = fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("patient-77") && !text.contains("refresh-token"));
    }
}

#[cfg(unix)]
#[test]
fn the_directory_and_entries_are_the_owners_alone() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    vault.put("a", &secret("x")).unwrap();
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(vault.dir()), 0o700);
    assert_eq!(mode(&vault.entry_path("a")), 0o600);
    let leftovers: Vec<_> = fs::read_dir(vault.dir())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "no temporary file is left behind");
}

/// After a clear the directory holds the lock and the key id, both the
/// owner's alone, and nothing that names or holds a secret.
#[cfg(unix)]
#[test]
fn a_clear_leaves_only_the_lock_and_the_key_id_both_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    vault.put("a", &secret("x")).unwrap();
    // A lock file an earlier release created at the umask's mode.
    let lock = vault.dir().join(LOCK_FILE);
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(vault.clear().unwrap(), 1);
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let mut left: Vec<String> = fs::read_dir(vault.dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, [ID_FILE, LOCK_FILE]);
    assert_eq!(mode(&lock), 0o600);
    assert_eq!(mode(&vault.dir().join(ID_FILE)), 0o600);
    assert_eq!(fs::metadata(&lock).unwrap().len(), 0);
}

#[test]
fn json_round_trips_and_a_bad_entry_names_no_value() {
    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    struct Session {
        token: String,
    }
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    let session = Session {
        token: "t-1".into(),
    };
    vault.put_json("s", &session).unwrap();
    assert_eq!(vault.get_json::<Session>("s").unwrap(), Some(session));
    vault.put("s", &secret("not json, secret-ish")).unwrap();
    let err = vault.get_json::<Session>("s").unwrap_err();
    assert!(err.to_string().contains("line 1"), "{err}");
    assert!(!err.to_string().contains("secret-ish"), "{err}");
}

#[test]
fn debug_shows_no_key() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    vault.put("a", &secret("x")).unwrap();
    let shown = format!("{vault:?}");
    assert!(shown.contains("dir"), "{shown}");
    assert!(!shown.contains("key"), "{shown}");
}

#[test]
fn the_default_directory_is_under_the_home_config() {
    let dir = default_dir("example").unwrap();
    assert!(dir.ends_with(".config/example/vault"), "{}", dir.display());
}

/// A key store whose reads wait until it is opened, as a keychain read
/// waits on a dialog until a person answers it.
#[derive(Default)]
struct GatedKeys {
    inner: MemoryKeys,
    open: std::sync::Mutex<bool>,
    opened: std::sync::Condvar,
    reads: AtomicUsize,
    /// Reads that have answered.
    answered: AtomicUsize,
    /// Close the gate when a key is stored, so only its read-back waits.
    close_on_set: std::sync::atomic::AtomicBool,
}

impl GatedKeys {
    fn set_open(&self, open: bool) {
        *self.open.lock().unwrap() = open;
        self.opened.notify_all();
    }
}

impl KeyStore for GatedKeys {
    fn get(&self, account: &str) -> Result<Option<Secret>, CliError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.opened.wait(open).unwrap();
        }
        drop(open);
        let read = self.inner.get(account);
        self.answered.fetch_add(1, Ordering::SeqCst);
        read
    }

    fn set(&self, account: &str, value: &Secret) -> Result<(), CliError> {
        self.inner.set(account, value)?;
        if self.close_on_set.load(Ordering::SeqCst) {
            self.set_open(false);
        }
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<bool, CliError> {
        self.inner.delete(account)
    }
}

#[test]
fn a_bounded_key_read_nobody_answers_waits_and_blocks_no_one() {
    let tmp = TempDir::new();
    let keys = Arc::new(GatedKeys::default());
    keys.set_open(true);
    Vault::new(Arc::clone(&keys), tmp.0.join("vault"))
        .put("a", &secret("one"))
        .unwrap();
    keys.set_open(false);
    let before = keys.reads.load(Ordering::SeqCst);
    let vault = Arc::new(Vault::new(Arc::clone(&keys), tmp.0.join("vault")));
    let started = std::time::Instant::now();
    assert_eq!(
        vault.load_key(Duration::from_millis(50)).unwrap(),
        KeyLoad::Waiting
    );
    // While the dialog is open, reads and writes fail at once instead of
    // blocking or asking again, and another load waits on the same read.
    let err = vault.get("a").unwrap_err();
    assert_eq!(err.exit_code(), 3, "{err}");
    assert!(err.to_string().contains("dialog"), "{err}");
    assert_eq!(vault.put("b", &secret("two")).unwrap_err().exit_code(), 3);
    assert_eq!(
        vault.load_key(Duration::from_millis(50)).unwrap(),
        KeyLoad::Waiting
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(keys.reads.load(Ordering::SeqCst) - before, 1);
    // Answered: the key is cached, and nothing reads the keychain again.
    keys.set_open(true);
    assert_eq!(
        vault.load_key(Duration::from_secs(5)).unwrap(),
        KeyLoad::Loaded
    );
    assert_eq!(vault.get("a").unwrap().unwrap().expose(), "one");
    vault.put("b", &secret("two")).unwrap();
    assert_eq!(keys.reads.load(Ordering::SeqCst) - before, 1);
}

#[test]
fn a_bounded_read_that_answers_after_the_wait_is_taken_by_the_next_read() {
    let tmp = TempDir::new();
    let keys = Arc::new(GatedKeys::default());
    keys.set_open(true);
    Vault::new(Arc::clone(&keys), tmp.0.join("vault"))
        .put("a", &secret("one"))
        .unwrap();
    keys.set_open(false);
    let vault = Arc::new(Vault::new(Arc::clone(&keys), tmp.0.join("vault")));
    assert_eq!(
        vault.load_key(Duration::from_millis(20)).unwrap(),
        KeyLoad::Waiting
    );
    keys.set_open(true);
    // A plain read after the answer uses it rather than reading again.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let value = loop {
        match vault.get("a") {
            Ok(v) => break v,
            Err(e) if e.exit_code() == 3 && std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(e) => panic!("{e}"),
        }
    };
    assert_eq!(value.unwrap().expose(), "one");
}

#[test]
fn a_bounded_load_reads_nothing_for_an_empty_vault_and_names_a_lost_key() {
    let tmp = TempDir::new();
    let keys = Arc::new(GatedKeys::default());
    let vault = Arc::new(Vault::new(Arc::clone(&keys), tmp.0.join("vault")));
    assert_eq!(
        vault.load_key(Duration::from_millis(20)).unwrap(),
        KeyLoad::Empty
    );
    assert_eq!(keys.reads.load(Ordering::SeqCst), 0);
    // Entries sealed under a key this keychain does not hold.
    Vault::new(MemoryKeys::new(), tmp.0.join("vault"))
        .put("a", &secret("one"))
        .unwrap();
    keys.set_open(true);
    let vault = Arc::new(Vault::new(Arc::clone(&keys), tmp.0.join("vault")));
    assert_eq!(
        vault.load_key(Duration::from_secs(5)).unwrap(),
        KeyLoad::Missing
    );
}

#[test]
fn a_bounded_vault_rereads_a_replaced_key_without_blocking_anyone() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("vault");
    let keys = Arc::new(GatedKeys::default());
    keys.set_open(true);
    let server =
        Arc::new(Vault::new(Arc::clone(&keys), &dir).bound_key_reads(Duration::from_millis(50)));
    server.put("a", &secret("one")).unwrap();
    assert_eq!(server.get("a").unwrap().unwrap().expose(), "one");
    // Another process resets the vault and signs in again: a new key.
    let other = Vault::new(Arc::clone(&keys), &dir);
    other.clear().unwrap();
    other.put("a", &secret("two")).unwrap();
    // The server's next read cannot open the entry with its cached key and
    // asks the keychain for the new one, which waits on a dialog.
    keys.set_open(false);
    let before = keys.reads.load(Ordering::SeqCst);
    let started = std::time::Instant::now();
    let err = server.get("a").unwrap_err();
    assert_eq!(err.exit_code(), 3, "{err}");
    assert!(err.to_string().contains("dialog"), "{err}");
    // Another thread using the vault is not held behind it.
    let peer = Arc::clone(&server);
    let other_thread = std::thread::spawn(move || peer.get("a").unwrap_err().exit_code());
    assert_eq!(other_thread.join().unwrap(), 3);
    assert_eq!(server.put("b", &secret("x")).unwrap_err().exit_code(), 3);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(keys.reads.load(Ordering::SeqCst) - before, 1);
    // Answered: the next read takes the new key, and asks nothing more.
    keys.set_open(true);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let value = loop {
        match server.get("a") {
            Ok(v) => break v,
            Err(e) if e.exit_code() == 3 && std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(e) => panic!("{e}"),
        }
    };
    assert_eq!(value.unwrap().expose(), "two");
    assert_eq!(keys.reads.load(Ordering::SeqCst) - before, 1);
}

#[test]
fn a_bounded_vaults_first_read_waits_at_most_the_bound() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("vault");
    let keys = Arc::new(GatedKeys::default());
    keys.set_open(true);
    Vault::new(Arc::clone(&keys), &dir)
        .put("a", &secret("one"))
        .unwrap();
    keys.set_open(false);
    let before = keys.reads.load(Ordering::SeqCst);
    let vault = Vault::new(Arc::clone(&keys), &dir).bound_key_reads(Duration::from_millis(50));
    let started = std::time::Instant::now();
    assert_eq!(vault.get("a").unwrap_err().exit_code(), 3);
    assert_eq!(vault.get("a").unwrap_err().exit_code(), 3);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(keys.reads.load(Ordering::SeqCst) - before, 1);
    keys.set_open(true);
    assert_eq!(
        vault.load_key(Duration::from_secs(5)).unwrap(),
        KeyLoad::Loaded
    );
    assert_eq!(vault.get("a").unwrap().unwrap().expose(), "one");
}

#[test]
fn a_read_that_answers_after_a_rekey_is_not_used_to_seal() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("vault");
    let keys = Arc::new(GatedKeys::default());
    keys.set_open(true);
    Vault::new(Arc::clone(&keys), &dir)
        .put("a", &secret("one"))
        .unwrap();
    let server = Vault::new(Arc::clone(&keys), &dir).bound_key_reads(Duration::from_millis(50));
    keys.set_open(false);
    assert_eq!(server.get("a").unwrap_err().exit_code(), 3);
    // The dialog is answered with the old key, and nothing in the server
    // takes the answer yet.
    let answered = keys.answered.load(Ordering::SeqCst);
    keys.set_open(true);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while keys.answered.load(Ordering::SeqCst) == answered {
        assert!(
            std::time::Instant::now() < deadline,
            "the read never answered"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    // Meanwhile a terminal resets the vault and signs in again: a new key.
    let terminal = Vault::new(Arc::clone(&keys), &dir);
    terminal.clear().unwrap();
    terminal.put("a", &secret("two")).unwrap();
    // The server's write must use the new key, not the answer it held.
    server.put("b", &secret("three")).unwrap();
    let fresh = Vault::new(Arc::clone(&keys), &dir);
    assert_eq!(fresh.get("b").unwrap().unwrap().expose(), "three");
    assert_eq!(server.get("a").unwrap().unwrap().expose(), "two");
}

#[test]
fn a_new_keys_read_back_waits_at_most_the_bound() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("vault");
    let keys = Arc::new(GatedKeys::default());
    keys.set_open(true);
    keys.close_on_set.store(true, Ordering::SeqCst);
    let vault = Vault::new(Arc::clone(&keys), &dir).bound_key_reads(Duration::from_millis(50));
    let started = std::time::Instant::now();
    let err = vault.put("a", &secret("one")).unwrap_err();
    assert_eq!(err.exit_code(), 3, "{err}");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(vault.put("a", &secret("one")).unwrap_err().exit_code(), 3);
    // Answered: the key read back is the one stored, and a write uses it.
    keys.close_on_set.store(false, Ordering::SeqCst);
    keys.set_open(true);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match vault.put("a", &secret("one")) {
            Ok(()) => break,
            Err(e) if e.exit_code() == 3 && std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(e) => panic!("{e}"),
        }
    }
    let fresh = Vault::new(Arc::clone(&keys), &dir);
    assert_eq!(fresh.get("a").unwrap().unwrap().expose(), "one");
}

fn storage(name: &str) -> StorageName {
    StorageName::parse(name).unwrap()
}

#[test]
fn a_profile_is_removed_with_its_entries_only() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    vault.put("adult1/token", &secret("t1")).unwrap();
    vault.put("adult1/client", &secret("c1")).unwrap();
    vault.put("adult10/token", &secret("other")).unwrap();
    vault.put("adult2/token", &secret("t2")).unwrap();
    // A later profile of that name is stored under a name of its own.
    vault
        .put("adult1.00f3a1b2c4d5e6f7/token", &secret("later"))
        .unwrap();
    assert_eq!(vault.remove_profile(&storage("adult1")).unwrap().removed, 2);
    let left = [
        "adult1.00f3a1b2c4d5e6f7/token",
        "adult10/token",
        "adult2/token",
    ];
    assert_eq!(vault.names().unwrap(), left);
    assert_eq!(vault.remove_profile(&storage("nobody")).unwrap().removed, 0);
    assert_eq!(vault.names().unwrap(), left);
}

#[test]
fn a_damaged_entry_is_counted_and_left_while_the_rest_go() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    vault.put("work/token", &secret("t")).unwrap();
    vault.put("work/refresh", &secret("r")).unwrap();
    vault.put("home/token", &secret("h")).unwrap();
    let damaged = vault.entry_path("work/refresh");
    fs::write(&damaged, b"PKV1 damaged").unwrap();

    let removed = vault.remove_profile(&storage("work")).unwrap();
    assert_eq!(
        removed,
        ProfileRemoval {
            removed: 1,
            unreadable: 1
        }
    );
    assert_eq!(vault.names().unwrap(), ["home/token"]);
    assert!(
        damaged.exists(),
        "a file that does not decrypt is left alone"
    );
}

#[test]
fn clear_if_empty_keeps_the_key_while_any_entry_is_left() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let writer = tmp.vault_with(&keys);
    writer.put("home/token", &secret("one")).unwrap();
    writer.put("stranded/token", &secret("two")).unwrap();

    // A new process, so no cached key answers for the keychain.
    let vault = tmp.vault_with(&keys);
    let reads = keys.reads();
    assert!(vault.delete("home/token").unwrap());
    assert!(!vault.clear_if_empty().unwrap());
    assert_eq!(
        tmp.vault_with(&keys)
            .get("stranded/token")
            .unwrap()
            .unwrap()
            .expose(),
        "two"
    );
    let after_get = keys.reads();
    assert_eq!(after_get, reads + 1, "only the get read the keychain");

    // An entry that does not decrypt still counts.
    let damaged = vault.entry_path("stranded/token");
    fs::write(&damaged, b"not a vault entry").unwrap();
    assert!(!vault.clear_if_empty().unwrap());

    assert!(vault.delete("stranded/token").unwrap());
    assert!(vault.clear_if_empty().unwrap());
    assert_eq!(keys.reads(), after_get, "clearing read nothing");
    assert!(keys.get(KEY_ACCOUNT).unwrap().is_none());

    // The writer cached the deleted key: its next write makes a new one.
    writer.put("home/token", &secret("three")).unwrap();
    assert_eq!(
        tmp.vault_with(&keys)
            .get("home/token")
            .unwrap()
            .unwrap()
            .expose(),
        "three"
    );
}

#[test]
fn clear_if_empty_on_a_vault_never_written_is_done() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    assert!(tmp.vault_with(&keys).clear_if_empty().unwrap());
    keys.cut_off();
    let err = tmp.vault_with(&keys).clear_if_empty().unwrap_err();
    assert_eq!(err.exit_code(), 5);
}

/// A directory that cannot be looked at is not an empty vault: the key stays.
#[cfg(unix)]
#[test]
fn a_vault_that_cannot_be_read_keeps_its_key() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let parent = tmp.vault_with(&keys).dir().join("locked");
    let vault = Vault::new(Arc::clone(&keys), parent.join("vault"));
    vault.put("home/token", &secret("one")).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads any directory; the refusal is then not testable.
    let hidden = fs::metadata(parent.join("vault")).is_err();
    let results = hidden.then(|| (vault.clear(), vault.clear_if_empty()));
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    if let Some((clear, if_empty)) = results {
        assert!(clear.is_err());
        assert!(if_empty.is_err());
    }
    assert_eq!(
        vault.get("home/token").unwrap().unwrap().expose(),
        "one",
        "the key is still there"
    );
}

#[test]
fn a_taken_entry_is_deleted_before_the_key_is_read() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    tmp.vault_with(&keys)
        .put("home/token", &secret("one"))
        .unwrap();
    let vault = tmp.vault_with(&keys);
    let reads = keys.reads();
    let taken = vault.take("home/token").unwrap().unwrap();
    assert!(!vault.contains("home/token").unwrap());
    assert_eq!(keys.reads(), reads, "the delete read no key");
    assert_eq!(vault.open_taken(&taken).unwrap().expose(), "one");
    assert!(vault.take("home/token").unwrap().is_none());

    vault.put("home/token", &secret("two")).unwrap();
    keys.cut_off();
    assert_eq!(vault.take("home/token").err().unwrap().exit_code(), 5);
    keys.reconnect();
    assert_eq!(vault.get("home/token").unwrap().unwrap().expose(), "two");
}

#[test]
fn a_removed_profile_leaves_what_the_cli_keeps_beside_it() {
    let tmp = TempDir::new();
    let vault = tmp.vault_with(&Arc::new(MemoryKeys::new()));
    for entry in [
        "client/secret",
        "client/signin",
        "client/upload/secret",
        "drive/client",
        "drive/work/client",
        "drive/work/token",
    ] {
        vault.put(entry, &secret("x")).unwrap();
    }
    let removed = vault
        .remove_profile_except(&storage("client"), |entry| entry == "secret")
        .unwrap();
    assert_eq!(removed.removed, 2);
    assert_eq!(vault.remove_profile(&storage("drive")).unwrap().removed, 1);
    assert_eq!(
        vault.names().unwrap(),
        ["client/secret", "drive/work/client", "drive/work/token"]
    );
}

#[test]
fn entries_removed_by_name_need_no_key_and_spare_what_another_owns() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    let all = [
        "client/secret",
        "client/session",
        "client/signin",
        "drive/work/token",
    ];
    for entry in all {
        vault.put(entry, &secret("x")).unwrap();
    }
    let adopted = storage("client").sparing(["client/signin".to_string()]);
    let reads = keys.reads();
    let named = ["session", "signin", "nothing"];
    assert_eq!(vault.remove_entries(&adopted, &named).unwrap(), 1);
    let drive = storage("drive");
    assert_eq!(vault.remove_entries(&drive, &["work/token"]).unwrap(), 0);
    assert_eq!(keys.reads(), reads);
    assert_eq!(
        vault.names().unwrap(),
        ["client/secret", "client/signin", "drive/work/token"]
    );
}

#[test]
fn a_removed_profile_takes_its_own_adopted_sign_in_and_no_one_else_s() {
    let gone = |json: &str, name: &str| {
        let profiles: Profiles = serde_json::from_str(json).unwrap();
        profiles.stored(&ProfileName::parse(name).unwrap()).unwrap()
    };
    let adopted =
        r#"{"work":{},"owner1":{"legacy_credential":"work/signin","storage_name":"owner1.1"}}"#;
    let all = [
        "other/session",
        "owner1.1/upload",
        "work/session",
        "work/signin",
    ];
    for (name, removed, left) in [
        ("owner1", 2, &["other/session", "work/session"][..]),
        (
            "work",
            1,
            &["other/session", "owner1.1/upload", "work/signin"][..],
        ),
    ] {
        let tmp = TempDir::new();
        let vault = tmp.vault_with(&Arc::new(MemoryKeys::new()));
        for entry in all {
            vault.put(entry, &secret("x")).unwrap();
        }
        let gone = gone(adopted, name);
        assert_eq!(vault.remove_owned(&gone).unwrap().removed, removed);
        assert_eq!(vault.names().unwrap(), left, "{name}");
        // Run again after an interruption.
        assert_eq!(vault.remove_owned(&gone).unwrap().removed, 0);
        // The other calls leave the adopted one, as their docs say.
        if name == "owner1" {
            vault.put("work/signin", &secret("x")).unwrap();
            vault.remove_profile(gone.storage()).unwrap();
            vault.remove_entries(gone.storage(), &["signin"]).unwrap();
            assert!(vault.contains("work/signin").unwrap());
        }
    }
    // Kept under the profile's own storage name, and a keychain item, which
    // is no vault entry.
    for legacy in ["work/signin", "credentials"] {
        let tmp = TempDir::new();
        let vault = tmp.vault_with(&Arc::new(MemoryKeys::new()));
        vault.put("work/signin", &secret("x")).unwrap();
        let json = format!(r#"{{"work":{{"legacy_credential":"{legacy}"}}}}"#);
        let removal = vault.remove_owned(&gone(&json, "work")).unwrap();
        assert_eq!(
            removal,
            ProfileRemoval {
                removed: 1,
                unreadable: 0
            }
        );
    }
}

/// Puts a keychain in one of the ways a key is not given.
type Stop = fn(&MemoryKeys);

/// Each of those ways, its name and its exit code.
fn not_given() -> Vec<(&'static str, Stop, i32)> {
    vec![
        ("denied", |k| k.refuse(Refusal::Denied), 1),
        ("refused", |k| k.refuse(Refusal::Refused), 3),
        ("unanswered", |k| k.refuse(Refusal::Unanswered), 3),
        ("unreachable", |k| k.cut_off(), 5),
    ]
}

/// A key that was not given is an error of its own kind, with the exit code it
/// always had, from every read; nothing is called lost and nothing is written.
#[test]
fn a_key_that_is_not_given_is_never_a_lost_one() {
    for (how, stop, exit) in not_given() {
        let tmp = TempDir::new();
        let keys = Arc::new(MemoryKeys::new());
        tmp.vault_with(&keys)
            .put("a/session", &secret("1"))
            .unwrap();
        stop(&keys);
        let fresh = || tmp.vault_with(&keys);
        let errors = [
            fresh().get("a/session").unwrap_err(),
            fresh().names().unwrap_err(),
            fresh().get_json::<String>("a/session").unwrap_err(),
            fresh().held_json::<String>("a/session").unwrap_err(),
            fresh().read_key().unwrap_err(),
            fresh().before_signin().unwrap_err(),
            fresh().put("b/session", &secret("2")).unwrap_err(),
        ];
        for e in errors {
            assert_eq!(e.exit_code(), exit, "{how}: {e}");
            assert!(e.key_not_given(), "{how}: {:?}", e.reason());
        }
        keys.reconnect();
        assert_eq!(fresh().names().unwrap(), ["a/session"], "{how}");
        assert_eq!(fresh().read_key().unwrap(), KeyState::Read);
    }
    // The next read alone.
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    vault.put("a/session", &secret("1")).unwrap();
    keys.refuse_next(Refusal::Denied);
    let fresh = tmp.vault_with(&keys);
    assert!(fresh.read_key().unwrap_err().key_not_given());
    assert_eq!(fresh.read_key().unwrap(), KeyState::Read);
}

/// Nothing, held, and the three kinds of lost: no key, no decrypting, no
/// parsing.
#[test]
fn an_entry_is_nothing_held_or_lost() {
    let tmp = TempDir::new();
    let keys = Arc::new(MemoryKeys::new());
    let vault = tmp.vault_with(&keys);
    assert_eq!(vault.held_json::<u32>("a").unwrap(), Held::Nothing);
    vault.put_json("a", &7).unwrap();
    assert_eq!(vault.held_json::<u32>("a").unwrap(), Held::Is(7));
    assert_eq!(
        vault.held_json::<u32>("a").unwrap().into_result(),
        Ok(Some(7))
    );

    let lost = |held: Held<u32>| match held {
        Held::Lost(e) => e,
        held => panic!("{held:?}"),
    };
    vault.put("a", &secret("seven")).unwrap();
    let e = lost(vault.held_json("a").unwrap());
    assert_eq!(e.reason(), Some(Reason::CredentialUnreadable));
    assert!(!e.to_string().contains("seven"), "{e}");
    // This build cannot use it, and it is not lost: the parser's own error.
    let newer = |_: &Secret| Err::<Option<u32>, _>(CliError::Other("newer".into()));
    assert_eq!(vault.held("a", newer).unwrap_err().message(), "newer");

    fs::write(vault.entry_path("a"), b"PKV1 damaged").unwrap();
    let e = lost(vault.held_json("a").unwrap());
    assert_eq!(e.reason(), Some(Reason::CredentialUnreadable));
    assert_eq!(e.remedy(), Some(REMEDY_DELETE_ENTRY));
    // That is the entry's fault: others are still stored.
    vault.before_signin().unwrap();

    keys.forget();
    let fresh = tmp.vault_with(&keys);
    let held = fresh.held_json::<u32>("a").unwrap();
    let e = lost(held.map_lost(|e| e.with_remedy("mine")));
    assert_eq!((e.reason(), e.remedy()), (Some(KEY_UNUSABLE), Some("mine")));
    assert!(matches!(fresh.read_key().unwrap(), KeyState::Lost(_)));
    assert_eq!(
        fresh.before_signin().unwrap_err().reason(),
        Some(KEY_UNUSABLE)
    );
}

/// A keychain that is only locked, or that cannot be read quietly, and has no
/// key.
struct Locked(QuietRead);

impl KeyStore for Locked {
    fn get(&self, _: &str) -> Result<Option<Secret>, CliError> {
        Ok(None)
    }
    fn set(&self, _: &str, _: &Secret) -> Result<(), CliError> {
        panic!("the keychain was written")
    }
    fn delete(&self, _: &str) -> Result<bool, CliError> {
        panic!("the keychain was written")
    }
    fn get_quiet(&self, _: &str) -> Result<QuietRead, CliError> {
        Ok(match self.0 {
            QuietRead::AbsentLocked => QuietRead::AbsentLocked,
            _ => QuietRead::Unsupported,
        })
    }
}

/// The first sign-in ever raises no dialog before it starts and makes no key, and
/// only a keychain out of reach stops it.
#[test]
fn a_first_sign_in_raises_no_dialog() {
    for quiet in [QuietRead::AbsentLocked, QuietRead::Unsupported] {
        let tmp = TempDir::new();
        let vault = Vault::new(Locked(quiet), tmp.0.join("vault"));
        vault.before_signin().unwrap();
        assert_eq!(vault.read_key().unwrap(), KeyState::NoEntries);
    }
    for how in Refusal::ALL {
        let (tmp, keys) = (TempDir::new(), Arc::new(MemoryKeys::new()));
        keys.refuse(how);
        tmp.vault_with(&keys).before_signin().unwrap();
        assert_eq!(keys.writes(), 0);
        // The key a logout left with no entry is read, and asked for now rather
        // than after the sign-in. Every other command leaves it be.
        keys.reconnect();
        let vault = tmp.vault_with(&keys);
        vault.put("a/session", &secret("1")).unwrap();
        vault.delete("a/session").unwrap();
        keys.refuse(how);
        let fresh = tmp.vault_with(&keys);
        let reads = keys.reads();
        assert_eq!(fresh.read_key().unwrap(), KeyState::NoEntries);
        assert_eq!(keys.reads(), reads);
        assert!(fresh.before_signin().unwrap_err().key_not_given());
        keys.reconnect();
        fresh.before_signin().unwrap();
        let reads = keys.reads();
        fresh.put("a/session", &secret("2")).unwrap();
        assert_eq!(keys.reads(), reads, "the write asked again");
    }
    let (tmp, keys) = (TempDir::new(), Arc::new(MemoryKeys::new()));
    keys.cut_off();
    let e = tmp.vault_with(&keys).before_signin().unwrap_err();
    assert_eq!((e.exit_code(), e.key_not_given()), (5, true));
    assert_eq!(
        tmp.vault_with(&keys).reachable().unwrap_err().exit_code(),
        5
    );
}
