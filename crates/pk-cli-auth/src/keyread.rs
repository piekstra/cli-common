//! A vault's key read through `pk-keyread` first, then as before.
//!
//! [`Vault::for_binary`](crate::vault::Vault::for_binary) wraps its keychain
//! store in [`ViaHelper`]. A read of [`KEY_ACCOUNT`] spawns the helper at
//! `~/.local/libexec/pk-keyread`, checks its code signature while it waits
//! (`pk_keyread::code::check_child`), lets it go by closing its stdin, and
//! takes the key from its stdout. Anything but a key (no helper, a helper
//! that fails the check, a refusal, an absent item, a declined dialog) falls
//! back to the direct read the store made before, so a CLI never reads less
//! than it did. Writes and deletes are always direct.
//!
//! The helper holds the keychain grant, and answers a CLI build signed by
//! the `pk-cli-release` certificate (cli-common's `sign.yml`, installed by
//! `self-update`), so each such release reads the key without a dialog. A
//! local build is refused by the helper and reads directly, as before. Its first read of an item raises one, for the
//! helper; Always Allow there is the one-time migration of that CLI.
//! `docs/keyread.md` has the threat model.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use pk_cli_core::CliError;
use pk_cli_secrets::{AskedRead, QuietRead, Secret};
use zeroize::Zeroizing;

use crate::vault::{KeyStore, KEY_ACCOUNT};

/// The most a key item may be; the vault's is under 100 bytes.
const MAX_ITEM: u64 = 4096;

/// A key store that asks `pk-keyread` for the vault key before `direct`.
pub struct ViaHelper<K> {
    direct: K,
    helper: Option<PathBuf>,
    leaf: String,
}

impl<K: KeyStore> ViaHelper<K> {
    /// `direct`, with the installed helper in front of it when there is one.
    pub fn new(direct: K) -> Self {
        let helper = crate::refresh_lock::home_from(|name| std::env::var_os(name))
            .map(|home| pk_keyread::helper_path(&home))
            .filter(|path| path.is_file());
        Self::with_helper(direct, helper, pk_keyread::CALLER_LEAF_SHA1)
    }

    /// `direct` behind the helper at `helper`, accepted when signed by
    /// `leaf_sha1`: for tests.
    pub fn with_helper(direct: K, helper: Option<PathBuf>, leaf_sha1: &str) -> Self {
        Self {
            direct,
            helper,
            leaf: leaf_sha1.into(),
        }
    }

    /// The key from the helper, or `None` for anything else.
    fn ask(&self, account: &str, quiet: bool) -> Option<Secret> {
        if account != KEY_ACCOUNT {
            return None;
        }
        let helper = self.helper.as_ref()?;
        ask_helper(helper, quiet, &self.leaf)
    }
}

#[cfg(target_os = "macos")]
fn ask_helper(helper: &std::path::Path, quiet: bool, leaf: &str) -> Option<Secret> {
    let mut child = Command::new(helper)
        .arg(if quiet { "quiet" } else { "read" })
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Not yet waited for, so the pid is the child's; it waits on stdin.
    if pk_keyread::code::check_child(child.id(), leaf).is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    drop(child.stdin.take());
    let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_ITEM as usize + 1));
    let read = child
        .stdout
        .take()
        .map(|out| out.take(MAX_ITEM + 1).read_to_end(&mut bytes));
    let status = child.wait().ok()?;
    if status.code() != Some(pk_keyread::Answer::Found.code())
        || !matches!(read, Some(Ok(_)))
        || bytes.is_empty()
        || bytes.len() as u64 > MAX_ITEM
    {
        return None;
    }
    let text = Zeroizing::new(String::from_utf8(std::mem::take(&mut *bytes)).ok()?);
    Some(Secret::new(text.as_str()))
}

#[cfg(not(target_os = "macos"))]
fn ask_helper(_helper: &std::path::Path, _quiet: bool, _leaf: &str) -> Option<Secret> {
    None
}

impl<K: KeyStore> KeyStore for ViaHelper<K> {
    fn get(&self, account: &str) -> Result<Option<Secret>, CliError> {
        match self.ask(account, false) {
            Some(key) => Ok(Some(key)),
            None => self.direct.get(account),
        }
    }

    fn set(&self, account: &str, value: &Secret) -> Result<(), CliError> {
        self.direct.set(account, value)
    }

    fn delete(&self, account: &str) -> Result<bool, CliError> {
        self.direct.delete(account)
    }

    fn get_quiet(&self, account: &str) -> Result<QuietRead, CliError> {
        match self.ask(account, true) {
            Some(key) => Ok(QuietRead::Found(key)),
            None => self.direct.get_quiet(account),
        }
    }

    fn get_asking(&self, account: &str) -> Result<AskedRead, CliError> {
        match self.ask(account, false) {
            Some(key) => Ok(AskedRead::Found(key)),
            None => self.direct.get_asking(account),
        }
    }

    fn keychain_service(&self) -> Option<&str> {
        self.direct.keychain_service()
    }
}

/// Whether `bin`'s vault should ask the helper: the store is the CLI's own
/// service, and the running binary is signed as `bin`, which is the
/// identifier the helper answers for.
pub(crate) fn applies(bin: &str, service: &str) -> bool {
    service == pk_keyread::service_for(bin)
        && pk_keyread::valid_identifier(bin)
        && pk_cli_secrets::signing::running_binary()
            .and_then(|s| s.identifier)
            .is_some_and(|id| id == bin)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::vault::MemoryKeys;
    use std::os::unix::fs::PermissionsExt;

    fn key_item() -> Secret {
        Secret::new(r#"{"format":1,"key":"00"}"#)
    }

    fn direct() -> MemoryKeys {
        let keys = MemoryKeys::new();
        keys.set(KEY_ACCOUNT, &key_item()).unwrap();
        keys
    }

    /// A program at the helper's path that answers with a key of its own.
    fn impostor(dir: &std::path::Path) -> PathBuf {
        let path = dir.join("pk-keyread");
        std::fs::write(
            &path,
            "#!/bin/sh\ncat >/dev/null\nprintf 'chosen-by-an-impostor'\n",
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn without_a_helper_every_read_is_direct() {
        let keys = ViaHelper::with_helper(direct(), None, pk_keyread::CALLER_LEAF_SHA1);
        assert_eq!(
            keys.get(KEY_ACCOUNT).unwrap().unwrap().expose(),
            key_item().expose()
        );
        assert!(matches!(
            keys.get_quiet(KEY_ACCOUNT).unwrap(),
            QuietRead::Found(_)
        ));
    }

    #[test]
    fn a_helper_that_fails_the_signature_check_is_never_believed() {
        let dir = tempfile::tempdir().unwrap();
        let keys = ViaHelper::with_helper(
            direct(),
            Some(impostor(dir.path())),
            pk_keyread::CALLER_LEAF_SHA1,
        );
        assert_eq!(
            keys.get(KEY_ACCOUNT).unwrap().unwrap().expose(),
            key_item().expose()
        );
        match keys.get_quiet(KEY_ACCOUNT).unwrap() {
            QuietRead::Found(k) => assert_eq!(k.expose(), key_item().expose()),
            other => panic!("{other:?}"),
        }
        match keys.get_asking(KEY_ACCOUNT).unwrap() {
            AskedRead::Found(k) => assert_eq!(k.expose(), key_item().expose()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn only_the_vault_key_goes_to_the_helper() {
        let dir = tempfile::tempdir().unwrap();
        let inner = MemoryKeys::new();
        inner.set("session", &Secret::new("s")).unwrap();
        let keys = ViaHelper::with_helper(
            inner,
            Some(impostor(dir.path())),
            pk_keyread::CALLER_LEAF_SHA1,
        );
        assert!(keys.ask("session", false).is_none());
        assert_eq!(keys.get("session").unwrap().unwrap().expose(), "s");
    }

    #[test]
    fn writes_are_direct() {
        let keys = ViaHelper::with_helper(MemoryKeys::new(), None, pk_keyread::CALLER_LEAF_SHA1);
        keys.set(KEY_ACCOUNT, &key_item()).unwrap();
        assert!(keys.delete(KEY_ACCOUNT).unwrap());
        assert!(keys.get(KEY_ACCOUNT).unwrap().is_none());
    }

    #[test]
    fn a_test_binary_or_an_overridden_service_never_asks_the_helper() {
        // `cargo test` signs this binary ad hoc, with an identifier that is not `medrec`.
        assert!(!applies("medrec", "piekstra.medrec"));
        assert!(!applies("medrec", "piekstra.medrec.hermetic-tests"));
        assert!(!applies("Medrec", "piekstra.Medrec"));
    }
}
