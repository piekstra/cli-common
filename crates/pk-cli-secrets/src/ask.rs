//! Keychain reads that say whether the platform asked the person: one that
//! may not ask ([`QuietRead`]) and one that may, told apart from every other
//! failure ([`AskedRead`]).
//!
//! On macOS a binary that is not yet in a keychain item's lists raises a
//! dialog when it reads the item, and [`CredentialStore::get`] waits on it: for as
//! long as it takes, unless the store's reads are bounded ([`crate::wait`]), as those
//! of `for_binary` are where no terminal is. A quiet read turns that off
//! (`SecKeychainSetUserInteractionAllowed`): macOS answers "refused" in
//! milliseconds instead, whether it is the access list, the partition list
//! (a newly built binary) or a locked keychain that would have needed the
//! person.

use pk_cli_core::CliError;

use crate::{CredentialStore, Secret};

/// What a read that may not ask the person anything found.
#[derive(Debug)]
#[non_exhaustive]
pub enum QuietRead {
    /// The item, without a dialog.
    Found(Secret),
    /// No such item, and storing one asks nobody.
    Absent,
    /// No such item, in a keychain that is locked: the read needed nobody,
    /// and storing one would raise the unlock dialog.
    AbsentLocked,
    /// The item is there, and reading it needs a person: on macOS a dialog,
    /// which was not raised.
    NeedsPerson,
    /// This store cannot be read without possibly asking. Nothing was read.
    Unsupported,
}

/// What a read that may ask the person found.
#[derive(Debug)]
#[non_exhaustive]
pub enum AskedRead {
    /// The item.
    Found(Secret),
    /// No such item.
    Absent,
    /// The person said no, or the platform could not ask (a locked
    /// keychain). `status` is the platform's own code, which does not tell
    /// those apart reliably. A process whose login session ended gets
    /// [`reach::unreachable`](crate::reach::unreachable) instead.
    Refused { status: i32 },
}

impl CredentialStore {
    /// Read `account` without asking the person anything. It never raises a
    /// dialog and never waits on one.
    ///
    /// On macOS the switch behind it covers the whole process while the
    /// read lasts (milliseconds), so a read on another thread that would
    /// have raised a dialog is refused instead: call it before such reads
    /// start. On Windows the store never asks, so this is
    /// [`get`](Self::get). Elsewhere (the Linux Secret Service may ask to
    /// unlock) it is [`QuietRead::Unsupported`].
    pub fn get_quiet(&self, account: &str) -> Result<QuietRead, CliError> {
        #[cfg(target_os = "macos")]
        {
            macos::quiet(&self.entry(account)?)
        }
        #[cfg(windows)]
        {
            Ok(match self.get(account)? {
                Some(secret) => QuietRead::Found(secret),
                None => QuietRead::Absent,
            })
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = account;
            Ok(QuietRead::Unsupported)
        }
    }

    /// Read `account` once, as [`get`](Self::get) does, saying when it was
    /// the person or the platform that refused. On macOS it may raise one
    /// dialog and waits for its answer; elsewhere a refusal is an error as
    /// it is from `get`.
    pub fn get_asking(&self, account: &str) -> Result<AskedRead, CliError> {
        #[cfg(target_os = "macos")]
        {
            match macos::asking(&self.entry(account)?)? {
                Some(read) => Ok(read),
                // Not the login keychain, whose statuses are known here.
                None => self.get(account).map(|item| match item {
                    Some(item) => AskedRead::Found(item),
                    None => AskedRead::Absent,
                }),
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Ok(match self.get(account)? {
                Some(secret) => AskedRead::Found(secret),
                None => AskedRead::Absent,
            })
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::sync::{Mutex, PoisonError};

    use core_foundation::base::{CFTypeRef, TCFType};
    use keyring::macos::{MacCredential, MacKeychainDomain};
    use keyring::Entry;
    use pk_cli_core::{CliError, Reason};
    use security_framework::os::macos::keychain::{SecKeychain, SecPreferencesDomain};
    use security_framework::os::macos::passwords::find_generic_password;

    use super::{AskedRead, QuietRead};
    use crate::Secret;

    const ITEM_NOT_FOUND: i32 = -25300;
    /// `kSecUnlockStateStatus`.
    const UNLOCKED: u32 = 1;

    #[link(name = "Security", kind = "framework")]
    extern "C" {
        /// `SecKeychainStatus` is a `UInt32` (Security/SecKeychain.h).
        fn SecKeychainGetStatus(keychain: CFTypeRef, state: *mut u32) -> i32;
    }

    /// `errSecAuthFailed`, `errSecUserCanceled`,
    /// `errSecInteractionNotAllowed` and `errSecInteractionRequired`.
    pub(super) fn is_refusal(status: i32) -> bool {
        matches!(status, -25293 | -128 | -25308 | -25315)
    }

    /// A keychain whose state macOS does not give (its file is gone) is not
    /// one a write can be promised in.
    pub(super) fn is_unlocked(status: i32, state: u32) -> bool {
        status == 0 && state & UNLOCKED != 0
    }

    fn unlocked(keychain: &SecKeychain) -> bool {
        let mut state = 0;
        // SAFETY: `keychain` outlives the call, which writes `state` alone.
        let status = unsafe { SecKeychainGetStatus(keychain.as_CFTypeRef(), &mut state) };
        is_unlocked(status, state)
    }

    fn login() -> Result<SecKeychain, CliError> {
        SecKeychain::default_for_domain(SecPreferencesDomain::User)
            .map_err(|e| CliError::Keychain(format!("opening the login keychain: {e}")))
            .map_err(|e| e.because(Reason::KeyNotRead))
    }

    /// Two quiet reads at once would turn the dialogs back on under each
    /// other: the switch is the process's, not the call's.
    static QUIET: Mutex<()> = Mutex::new(());

    /// The item `entry` names, in the login keychain. `keyring` is what
    /// decides how an item is addressed: it refuses an empty service or
    /// account, which macOS would read as a wildcard, and these reads are of
    /// the item its own would be, or `None`.
    fn item(entry: &Entry) -> Option<&MacCredential> {
        entry
            .get_credential()
            .downcast_ref::<MacCredential>()
            .filter(|item| item.domain == MacKeychainDomain::User)
    }

    pub(super) fn quiet(entry: &Entry) -> Result<QuietRead, CliError> {
        let Some(item) = item(entry) else {
            return Ok(QuietRead::Unsupported);
        };
        let _one = QUIET.lock().unwrap_or_else(PoisonError::into_inner);
        let _off = match SecKeychain::user_interaction_allowed() {
            // Off already, and not this function's to turn back on.
            Ok(false) => None,
            _ => match SecKeychain::disable_user_interaction() {
                Ok(off) => Some(off),
                Err(_) => return Ok(QuietRead::Unsupported),
            },
        };
        Ok(match read(item)? {
            AskedRead::Found(secret) => QuietRead::Found(secret),
            // macOS looks for an item in a locked keychain without asking.
            AskedRead::Absent if !unlocked(&login()?) => QuietRead::AbsentLocked,
            AskedRead::Absent => QuietRead::Absent,
            AskedRead::Refused { .. } => QuietRead::NeedsPerson,
        })
    }

    /// `None` when the entry is not a login keychain item.
    pub(super) fn asking(entry: &Entry) -> Result<Option<AskedRead>, CliError> {
        item(entry).map(read).transpose()
    }

    /// The read `keyring` makes, with macOS's own status kept. Any answer
    /// but the item is believed only while the keychain is reachable
    /// ([`crate::reach`]): a process whose session ended finds nothing.
    fn read(item: &MacCredential) -> Result<AskedRead, CliError> {
        let login = login().map_err(crate::reached_or)?;
        let answer = find_generic_password(Some(&[login]), &item.service, &item.account);
        if answer.is_err() {
            if let Some(unreachable) = crate::reach::keychain().failure() {
                return Err(unreachable);
            }
        }
        match answer {
            Ok((bytes, _item)) => String::from_utf8(bytes.to_owned())
                .map(|text| AskedRead::Found(Secret::new(text)))
                .map_err(|_| {
                    CliError::Keychain("reading credential: not UTF-8".into())
                        .because(Reason::CredentialUnreadable)
                }),
            Err(e) if e.code() == ITEM_NOT_FOUND => Ok(AskedRead::Absent),
            Err(e) if is_refusal(e.code()) => Ok(AskedRead::Refused { status: e.code() }),
            Err(e) => {
                Err(CliError::Keychain(format!("reading credential: {e}"))
                    .because(Reason::KeyNotRead))
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// No keychain here: a test that read one would be a dialog.
        #[test]
        fn a_refusal_is_told_from_an_absent_item_and_from_a_failure() {
            for status in [-25293, -128, -25308, -25315] {
                assert!(is_refusal(status), "{status}");
            }
            for status in [0, ITEM_NOT_FOUND, -25291, -25294, -50] {
                assert!(!is_refusal(status), "{status}");
            }
        }

        /// The states are those macOS gave for a scratch keychain, checked by
        /// hand. Such a probe opens only a keychain file that exists, and
        /// asserts so first: a write through a `SecKeychain` whose
        /// file is gone succeeds, into the login keychain.
        #[test]
        fn a_keychain_is_unlocked_only_where_macos_says_so() {
            assert!(is_unlocked(0, 7));
            assert!(!is_unlocked(0, 2), "locked: readable alone");
            assert!(!is_unlocked(-25294, 0), "no such keychain");
            assert!(!is_unlocked(-25294, 7));
        }

        /// macOS takes an empty attribute as a wildcard, so each of these
        /// would be some other item. They are refused before any read.
        #[test]
        fn an_empty_service_or_account_is_refused() {
            use crate::CredentialStore;
            let store = CredentialStore::new("piekstra.svc.hermetic-tests");
            for refused in [
                store.get_quiet("").map(drop),
                store.get_asking("").map(drop),
                CredentialStore::new("").get_quiet("session").map(drop),
            ] {
                let error = refused.unwrap_err();
                assert!(error.to_string().contains("cannot be empty"), "{error}");
            }
        }

        #[test]
        fn the_item_read_is_the_one_keyring_names() {
            let entry = Entry::new("piekstra.svc", "vault-key").unwrap();
            let named = item(&entry).unwrap();
            assert_eq!(
                (named.service.as_str(), named.account.as_str()),
                ("piekstra.svc", "vault-key")
            );
            let elsewhere = Entry::new_with_target("System", "piekstra.svc", "vault-key").unwrap();
            assert!(item(&elsewhere).is_none());
        }
    }
}
