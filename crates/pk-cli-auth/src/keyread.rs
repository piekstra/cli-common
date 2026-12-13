//! A vault's key read through `pk-keyread` first, then as before.
//!
//! [`Vault::for_binary`](crate::vault::Vault::for_binary) wraps its keychain
//! store in [`ViaHelper`]. A read of [`KEY_ACCOUNT`] asks the helper at
//! `~/.local/libexec/pk-keyread` through [`pk_keyread::client::ask`]: this
//! process spawns the helper suspended, checks its code before it runs, then
//! exchanges Mach messages with it, believing only the token the helper
//! announced itself with. Writes and deletes are always direct.
//!
//! The helper answers a CLI build signed by the `pk-cli-release` certificate
//! (cli-common's `sign.yml`, installed by `self-update`), so each such
//! release reads its key with no dialog. A read goes:
//!
//! 1. the helper, with dialogs off: the key, once the helper holds the grant;
//! 2. when the helper needs a person for it: this build's own read with
//!    dialogs off, which finds the key when this build was granted before;
//! 3. when that also needs a person, and the read may ask: the helper again,
//!    with dialogs on. Its one dialog is the CLI's migration: Always Allow
//!    grants the helper, which then answers every later release silently.
//!    A declined dialog is final; a second one from this build is not raised.
//!
//! Anything else from the helper (no helper, one that fails the check, a
//! refusal of a local build, an absent item, a failure) falls back to the
//! direct read this store made before, so a CLI never reads less than it did.
//! `docs/keyread.md` has the threat model.

use std::path::PathBuf;

use pk_cli_core::{CliError, Reason};
use pk_cli_secrets::{AskedRead, QuietRead, Secret};

use serde::{Deserialize, Serialize};

use crate::vault::{KeyStore, KEY_ACCOUNT};

/// What `pk-keyread` did with a read of the vault key: `helper` in
/// `auth-key/v1`, a closed vocabulary a driver can branch on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum HelperAnswer {
    /// It gave the key.
    Answered,
    /// No helper at `~/.local/libexec/pk-keyread`.
    NotInstalled,
    /// It refused this build: not release-signed as this CLI.
    Refused,
    /// It failed the CLI's check, or the exchange broke.
    Unavailable,
    /// The item is there and the helper is not yet granted it.
    NotGranted,
    /// The person declined the helper's dialog.
    Declined,
    /// No such item.
    Absent,
    /// Any other answer.
    Failed,
}

/// [`HelperAnswer`], with the reason in words (`helper_detail`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelperReport {
    pub answer: HelperAnswer,
    pub detail: String,
}

/// `errSecUserCanceled`: what a declined dialog reports.
const USER_CANCELED: i32 = -128;
/// `errSecInteractionNotAllowed`: the keychain is locked, or no one is there.
const INTERACTION_NOT_ALLOWED: i32 = -25308;

/// What the helper said, as far as a read here goes.
#[derive(Debug)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum Said {
    Key(Secret),
    /// The item is there and reading it needs a person.
    NeedsPerson,
    /// The person declined the helper's dialog.
    Denied,
    /// Anything else, and why: read directly, as before.
    Nothing(HelperAnswer, String),
}

impl Said {
    /// What `auth key` reports of it.
    fn report(&self) -> HelperReport {
        let (answer, detail) = match self {
            Said::Key(_) => (HelperAnswer::Answered, "answered with the key".into()),
            Said::NeedsPerson => (
                HelperAnswer::NotGranted,
                "the item needs a person: not yet granted to the helper".into(),
            ),
            Said::Denied => (
                HelperAnswer::Declined,
                "the helper's dialog was declined".into(),
            ),
            Said::Nothing(answer, why) => (*answer, why.clone()),
        };
        HelperReport { answer, detail }
    }
}

type Asker = Box<dyn Fn(bool) -> Said + Send + Sync>;

/// A key store that asks `pk-keyread` for the vault key before `direct`.
pub struct ViaHelper<K> {
    direct: K,
    asker: Option<Asker>,
    /// What the helper said to the last read of the key, for `auth key`.
    last: std::sync::Mutex<Option<HelperReport>>,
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
        let leaf = leaf_sha1.to_string();
        Self {
            direct,
            last: Default::default(),
            asker: helper
                .map(|path| -> Asker { Box::new(move |quiet| ask_helper(&path, quiet, &leaf)) }),
        }
    }

    fn ask(&self, account: &str, quiet: bool) -> Said {
        if account != KEY_ACCOUNT {
            return Said::Nothing(HelperAnswer::Failed, "not the vault key".into());
        }
        let said = match &self.asker {
            Some(asker) => asker(quiet),
            None => Said::Nothing(
                HelperAnswer::NotInstalled,
                format!("not installed at ~/{}", pk_keyread::HELPER_PATH_IN_HOME),
            ),
        };
        *self
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(said.report());
        said
    }

    /// Steps 1 and 2: the key with no dialog, or what stopped it.
    fn quietly(&self, account: &str) -> Result<Said, CliError> {
        match self.ask(account, true) {
            Said::NeedsPerson => match self.direct.get_quiet(account)? {
                QuietRead::Found(key) => Ok(Said::Key(key)),
                _ => Ok(Said::NeedsPerson),
            },
            said => Ok(said),
        }
    }

    /// Steps 1 to 3.
    fn asking(&self, account: &str) -> Result<Said, CliError> {
        Ok(match self.quietly(account)? {
            Said::NeedsPerson => match self.ask(account, false) {
                Said::Nothing(..) => Said::NeedsPerson,
                said => said,
            },
            said => said,
        })
    }
}

#[cfg(target_os = "macos")]
fn ask_helper(helper: &std::path::Path, quiet: bool, leaf: &str) -> Said {
    use pk_keyread::client::{ask, Reply};
    use pk_keyread::Answer;
    match ask(helper, quiet, leaf, &[]) {
        Reply::Key(bytes) => match std::str::from_utf8(&bytes) {
            Ok(text) => Said::Key(Secret::new(text)),
            Err(_) => Said::Nothing(HelperAnswer::Failed, "the key it gave is not text".into()),
        },
        Reply::Answer(Answer::NeedsPerson) => Said::NeedsPerson,
        Reply::Answer(Answer::Denied) => Said::Denied,
        Reply::Answer(Answer::Refused) => Said::Nothing(
            HelperAnswer::Refused,
            "refused this build: not signed by the release certificate as this CLI".into(),
        ),
        Reply::Answer(Answer::Absent) => Said::Nothing(HelperAnswer::Absent, "no such item".into()),
        Reply::Answer(other) => Said::Nothing(HelperAnswer::Failed, format!("answered {other:?}")),
        Reply::Unavailable(why) => {
            Said::Nothing(HelperAnswer::Unavailable, format!("not used: {why}"))
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn ask_helper(_helper: &std::path::Path, _quiet: bool, _leaf: &str) -> Said {
    Said::Nothing(HelperAnswer::Unavailable, "macOS only".into())
}

fn declined() -> CliError {
    CliError::Keychain("the keychain dialog for pk-keyread was declined".into())
        .because(Reason::KeyNotRead)
}

impl<K: KeyStore> KeyStore for ViaHelper<K> {
    fn get(&self, account: &str) -> Result<Option<Secret>, CliError> {
        match self.asking(account)? {
            Said::Key(key) => Ok(Some(key)),
            Said::Denied => Err(declined()),
            // Locked, or no one to ask: the direct read reports it as before.
            Said::NeedsPerson | Said::Nothing(..) => self.direct.get(account),
        }
    }

    fn set(&self, account: &str, value: &Secret) -> Result<(), CliError> {
        self.direct.set(account, value)
    }

    fn delete(&self, account: &str) -> Result<bool, CliError> {
        self.direct.delete(account)
    }

    fn get_quiet(&self, account: &str) -> Result<QuietRead, CliError> {
        match self.quietly(account)? {
            Said::Key(key) => Ok(QuietRead::Found(key)),
            Said::NeedsPerson => Ok(QuietRead::NeedsPerson),
            Said::Denied | Said::Nothing(..) => self.direct.get_quiet(account),
        }
    }

    fn get_asking(&self, account: &str) -> Result<AskedRead, CliError> {
        match self.asking(account)? {
            Said::Key(key) => Ok(AskedRead::Found(key)),
            Said::Denied => Ok(AskedRead::Refused {
                status: USER_CANCELED,
            }),
            Said::NeedsPerson => Ok(AskedRead::Refused {
                status: INTERACTION_NOT_ALLOWED,
            }),
            Said::Nothing(..) => self.direct.get_asking(account),
        }
    }

    fn keychain_service(&self) -> Option<&str> {
        self.direct.keychain_service()
    }

    fn read_wait(&self) -> Result<Option<std::time::Duration>, CliError> {
        self.direct.read_wait()
    }

    fn helper(&self) -> Option<HelperReport> {
        self.last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn reach(&self) -> pk_cli_secrets::Reach {
        self.direct.reach()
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
        std::fs::write(&path, "#!/bin/sh\nprintf 'chosen-by-an-impostor'\n").unwrap();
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
        assert!(matches!(keys.ask("session", false), Said::Nothing(..)));
        assert_eq!(keys.get("session").unwrap().unwrap().expose(), "s");
    }

    #[test]
    fn auth_key_hears_why_the_helper_was_not_used() {
        let keys = ViaHelper::with_helper(direct(), None, pk_keyread::CALLER_LEAF_SHA1);
        assert_eq!(keys.helper(), None, "nothing asked yet");
        keys.get(KEY_ACCOUNT).unwrap();
        let report = keys.helper().unwrap();
        assert_eq!(report.answer, HelperAnswer::NotInstalled);
        assert!(report.detail.starts_with("not installed"), "{report:?}");
        let (keys, _) = faked(
            direct(),
            || Said::Nothing(HelperAnswer::Unavailable, "not used: signed ad hoc".into()),
            || panic!("asked with a dialog"),
        );
        keys.get_quiet(KEY_ACCOUNT).unwrap();
        assert_eq!(
            keys.helper(),
            Some(HelperReport {
                answer: HelperAnswer::Unavailable,
                detail: "not used: signed ad hoc".into()
            })
        );
        let (keys, _) = faked(direct(), helper_key, || panic!("asked with a dialog"));
        keys.get(KEY_ACCOUNT).unwrap();
        assert_eq!(
            keys.helper().map(|r| r.answer),
            Some(HelperAnswer::Answered)
        );
        assert_eq!(
            serde_json::to_value(HelperAnswer::NotGranted).unwrap(),
            serde_json::json!("not_granted")
        );
    }

    #[test]
    fn writes_are_direct() {
        let keys = ViaHelper::with_helper(MemoryKeys::new(), None, pk_keyread::CALLER_LEAF_SHA1);
        keys.set(KEY_ACCOUNT, &key_item()).unwrap();
        assert!(keys.delete(KEY_ACCOUNT).unwrap());
        assert!(keys.get(KEY_ACCOUNT).unwrap().is_none());
    }

    /// `direct()` behind a helper that answers `quiet` and `asked` reads as
    /// given, counting each.
    fn faked(
        inner: MemoryKeys,
        quiet: fn() -> Said,
        asked: fn() -> Said,
    ) -> (
        ViaHelper<MemoryKeys>,
        std::sync::Arc<std::sync::Mutex<Vec<bool>>>,
    ) {
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = calls.clone();
        let keys = ViaHelper {
            direct: inner,
            last: Default::default(),
            asker: Some(Box::new(move |q| {
                seen.lock().unwrap().push(q);
                if q {
                    quiet()
                } else {
                    asked()
                }
            })),
        };
        (keys, calls)
    }

    fn helper_key() -> Said {
        Said::Key(Secret::new("from-the-helper"))
    }

    /// A store whose quiet read always needs a person: an item this build
    /// was never granted.
    struct Ungranted;
    impl KeyStore for Ungranted {
        fn get(&self, _: &str) -> Result<Option<Secret>, CliError> {
            panic!("a direct read that could raise a dialog")
        }
        fn set(&self, _: &str, _: &Secret) -> Result<(), CliError> {
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<bool, CliError> {
            Ok(false)
        }
        fn get_quiet(&self, _: &str) -> Result<QuietRead, CliError> {
            Ok(QuietRead::NeedsPerson)
        }
        fn get_asking(&self, _: &str) -> Result<AskedRead, CliError> {
            panic!("a direct read that could raise a dialog")
        }
    }

    fn ungranted(
        quiet: fn() -> Said,
        asked: fn() -> Said,
    ) -> (
        ViaHelper<Ungranted>,
        std::sync::Arc<std::sync::Mutex<Vec<bool>>>,
    ) {
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = calls.clone();
        let keys = ViaHelper {
            direct: Ungranted,
            last: Default::default(),
            asker: Some(Box::new(move |q| {
                seen.lock().unwrap().push(q);
                if q {
                    quiet()
                } else {
                    asked()
                }
            })),
        };
        (keys, calls)
    }

    #[test]
    fn a_granted_helper_answers_without_a_dialog() {
        let (keys, calls) = faked(direct(), helper_key, || panic!("asked with a dialog"));
        assert_eq!(
            keys.get(KEY_ACCOUNT).unwrap().unwrap().expose(),
            "from-the-helper"
        );
        assert!(matches!(
            keys.get_quiet(KEY_ACCOUNT).unwrap(),
            QuietRead::Found(_)
        ));
        assert!(matches!(
            keys.get_asking(KEY_ACCOUNT).unwrap(),
            AskedRead::Found(_)
        ));
        assert_eq!(*calls.lock().unwrap(), [true, true, true]);
    }

    #[test]
    fn a_build_granted_before_reads_its_own_key_before_the_helper_asks() {
        let (keys, calls) = faked(
            direct(),
            || Said::NeedsPerson,
            || panic!("asked with a dialog"),
        );
        assert_eq!(
            keys.get(KEY_ACCOUNT).unwrap().unwrap().expose(),
            key_item().expose()
        );
        assert!(matches!(
            keys.get_quiet(KEY_ACCOUNT).unwrap(),
            QuietRead::Found(_)
        ));
        assert_eq!(*calls.lock().unwrap(), [true, true]);
    }

    #[test]
    fn the_migration_is_one_dialog_from_the_helper() {
        let (keys, calls) = ungranted(|| Said::NeedsPerson, helper_key);
        assert_eq!(
            keys.get(KEY_ACCOUNT).unwrap().unwrap().expose(),
            "from-the-helper"
        );
        assert_eq!(*calls.lock().unwrap(), [true, false]);
        let (keys, _) = ungranted(|| Said::NeedsPerson, helper_key);
        assert!(matches!(
            keys.get_asking(KEY_ACCOUNT).unwrap(),
            AskedRead::Found(_)
        ));
    }

    #[test]
    fn a_quiet_read_never_asks_and_says_a_person_is_needed() {
        let (keys, calls) = ungranted(|| Said::NeedsPerson, || panic!("asked with a dialog"));
        assert!(matches!(
            keys.get_quiet(KEY_ACCOUNT).unwrap(),
            QuietRead::NeedsPerson
        ));
        assert_eq!(*calls.lock().unwrap(), [true]);
    }

    #[test]
    fn a_declined_dialog_is_final() {
        let (keys, _) = ungranted(|| Said::NeedsPerson, || Said::Denied);
        assert!(keys.get(KEY_ACCOUNT).is_err());
        let (keys, _) = ungranted(|| Said::NeedsPerson, || Said::Denied);
        assert!(matches!(
            keys.get_asking(KEY_ACCOUNT).unwrap(),
            AskedRead::Refused {
                status: USER_CANCELED
            }
        ));
    }

    #[test]
    fn no_one_to_ask_is_a_refusal_not_a_second_dialog() {
        let (keys, _) = ungranted(|| Said::NeedsPerson, || Said::NeedsPerson);
        assert!(matches!(
            keys.get_asking(KEY_ACCOUNT).unwrap(),
            AskedRead::Refused {
                status: INTERACTION_NOT_ALLOWED
            }
        ));
    }

    #[test]
    fn anything_else_from_the_helper_reads_directly() {
        let (keys, _) = faked(
            direct(),
            || Said::Nothing(HelperAnswer::Unavailable, "unavailable".into()),
            || panic!("asked with a dialog"),
        );
        assert_eq!(
            keys.get(KEY_ACCOUNT).unwrap().unwrap().expose(),
            key_item().expose()
        );
        assert!(matches!(
            keys.get_quiet(KEY_ACCOUNT).unwrap(),
            QuietRead::Found(_)
        ));
        assert!(matches!(
            keys.get_asking(KEY_ACCOUNT).unwrap(),
            AskedRead::Found(_)
        ));
    }

    #[test]
    fn a_test_binary_or_an_overridden_service_never_asks_the_helper() {
        // `cargo test` signs this binary ad hoc, with an identifier that is not `medrec`.
        assert!(!applies("medrec", "piekstra.medrec"));
        assert!(!applies("medrec", "piekstra.medrec.hermetic-tests"));
        assert!(!applies("Medrec", "piekstra.Medrec"));
    }
}
