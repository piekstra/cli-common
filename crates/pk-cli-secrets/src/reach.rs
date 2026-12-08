//! Whether this process can reach the keychain at all, and whether its login
//! session is still alive.
//!
//! On macOS a process can outlive its login session. When the console
//! session ends and a new one begins, processes started in the old one keep
//! running, but their bootstrap port leads nowhere. In such a process:
//!
//! - every keychain lookup answers "the specified item could not be found",
//!   for items that are there;
//! - `SecKeychainCopySearchList` fails with `errSecParam` ("one or more
//!   parameters passed to a function were not valid");
//! - `launchctl managername` fails, and so do DNS and `open`.
//!
//! A process whose `HOME` is not its user's home is in the same position
//! for that user's items: its search list holds the System keychain alone,
//! and it has no default keychain, so it finds none of them and can write
//! none.
//!
//! A store that believed the first answer would report a lost credential
//! and advise removing what is stored, and following that advice deletes a
//! working sign-in. [`keychain`] tells the two apart without reading any
//! item, so it never raises a dialog: [`CredentialStore`](crate::CredentialStore)
//! believes an absent item, a refusal or a failure only while the search
//! list reads and a default keychain is there, and otherwise fails with
//! [`unreachable`]. [`login_session`] asks launchd directly, for a `doctor`
//! row.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use pk_cli_core::{CliError, Reason};

/// Whether the keychain answers this process.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reach {
    /// It answers: an absent item is absent.
    Reachable,
    /// It does not, and why, in words. Nothing it says about an item can be
    /// believed.
    Unreachable(String),
    /// This platform cannot tell. It is treated as reachable.
    Unknown,
}

impl Reach {
    /// The error a read or a removal refused on this answer fails with, or
    /// `None` when the keychain can be used.
    pub fn failure(&self) -> Option<CliError> {
        match self {
            Reach::Unreachable(why) => Some(unreachable(why)),
            Reach::Reachable | Reach::Unknown => None,
        }
    }
}

/// Whether this process can reach the keychain. On macOS it reads the
/// keychain search list and asks for the default keychain, which need no
/// item and raise no dialog; elsewhere it is [`Reach::Unknown`].
pub fn keychain() -> Reach {
    #[cfg(target_os = "macos")]
    {
        match macos::search_list() {
            Reach::Reachable => macos::default_keychain(),
            unreachable => unreachable,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        Reach::Unknown
    }
}

/// The error for a keychain this process cannot reach (exit 5, reason
/// [`Reason::KeychainUnreachable`]). It never advises signing out or in:
/// what is stored is intact, and a process in the current session reads it.
pub fn unreachable(why: &str) -> CliError {
    CliError::Upstream(format!(
        "this process cannot reach the keychain ({why}); nothing was read or removed, and what \
         is stored is untouched"
    ))
    .because(Reason::KeychainUnreachable)
    .with_remedy(
        "run it again from a terminal opened in the current login session, with HOME your home \
         directory: a process started before that session ended, or one whose HOME is \
         elsewhere, runs without the keychain. Nothing needs signing out or in again",
    )
}

/// Whether this process's login session is alive.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Session {
    /// launchd named the session's manager: `Aqua` for a desktop session,
    /// `Background` or `StandardIO` for others.
    Live { manager: String },
    /// launchd could not name it: the session this process was started in
    /// has ended. The keychain, DNS and `open` fail in it.
    Ended { why: String },
    /// Not asked, or launchd did not answer, and why.
    Unknown { why: String },
}

/// How long [`login_session`] waits for `launchctl`.
pub const SESSION_WAIT: Duration = Duration::from_secs(5);

/// Ask launchd for this process's session manager (`launchctl
/// managername`), waiting at most [`SESSION_WAIT`]. macOS only; elsewhere
/// [`Session::Unknown`]. It reads no keychain item.
pub fn login_session() -> Session {
    if !cfg!(target_os = "macos") {
        return Session::Unknown {
            why: "only macOS sessions are checked".into(),
        };
    }
    let mut launchctl = Command::new("/bin/launchctl");
    launchctl.arg("managername");
    session_of(launchctl, SESSION_WAIT)
}

/// [`login_session`] with `ask` in place of `launchctl managername`, for tests.
fn session_of(mut ask: Command, wait: Duration) -> Session {
    let mut child = match ask
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            return Session::Unknown {
                why: format!("launchctl could not be run: {e}"),
            }
        }
    };
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() >= wait => {
                let _ = child.kill();
                let _ = child.wait();
                return Session::Unknown {
                    why: format!("launchctl did not answer within {} s", wait.as_secs()),
                };
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                return Session::Unknown {
                    why: format!("waiting for launchctl: {e}"),
                }
            }
        }
    };
    let output = child.wait_with_output();
    let (stdout, stderr) = match &output {
        Ok(out) => (
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ),
        Err(_) => (String::new(), String::new()),
    };
    if status.success() && !stdout.is_empty() {
        return Session::Live { manager: stdout };
    }
    let said = if stderr.is_empty() { stdout } else { stderr };
    Session::Ended {
        why: format!(
            "`launchctl managername` failed ({}){}",
            status
                .code()
                .map_or_else(|| "killed".to_string(), |c| format!("exit {c}")),
            if said.is_empty() {
                String::new()
            } else {
                format!(": {said}")
            }
        ),
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use core_foundation::array::{CFArray, CFArrayRef};
    use core_foundation::base::{CFRelease, CFType, CFTypeRef, TCFType};

    use super::Reach;

    #[link(name = "Security", kind = "framework")]
    extern "C" {
        /// Deprecated since macOS 10.10 and still the call that fails, with
        /// `errSecParam`, in a process whose session has ended.
        fn SecKeychainCopySearchList(search_list: *mut CFArrayRef) -> i32;
        /// Fails with `errSecNoDefaultKeychain` (-25307) in a process whose
        /// `HOME` has no login keychain.
        fn SecKeychainCopyDefault(keychain: *mut CFTypeRef) -> i32;
    }

    pub(super) fn search_list() -> Reach {
        let mut list: CFArrayRef = std::ptr::null();
        // SAFETY: the call writes `list` alone, a +1 reference on success,
        // which `wrap_under_create_rule` takes over and releases.
        let status = unsafe { SecKeychainCopySearchList(&mut list) };
        if status != 0 {
            return Reach::Unreachable(failed(status));
        }
        if !list.is_null() {
            drop(unsafe { CFArray::<CFType>::wrap_under_create_rule(list) });
        }
        // An empty search list is not this case: reads name the login
        // keychain itself, which a live session still reaches.
        Reach::Reachable
    }

    pub(super) fn default_keychain() -> Reach {
        let mut keychain: CFTypeRef = std::ptr::null();
        // SAFETY: the call writes `keychain` alone, a +1 reference on
        // success, released here.
        let status = unsafe { SecKeychainCopyDefault(&mut keychain) };
        if !keychain.is_null() {
            unsafe { CFRelease(keychain) };
        }
        if status != 0 {
            return Reach::Unreachable(no_default(status));
        }
        Reach::Reachable
    }

    pub(super) fn failed(status: i32) -> String {
        format!("the keychain search list does not read: status {status}")
    }

    pub(super) fn no_default(status: i32) -> String {
        format!("this process has no default keychain, as when HOME is not this user's home: status {status}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unreachable_keychain_is_exit_5_and_never_advises_signing_out() {
        let e = unreachable("the keychain search list cannot be read");
        assert_eq!(e.exit_code(), 5);
        assert_eq!(e.reason(), Some(Reason::KeychainUnreachable));
        assert_eq!(e.to_json()["error"]["reason"], "keychain_unreachable");
        let text = e.to_string().to_lowercase();
        assert!(text.contains("untouched"), "{text}");
        for advice in ["logout", "log out", "--forget", "remove every", "clear"] {
            assert!(!text.contains(advice), "{advice}: {text}");
        }
        assert_eq!(
            Reach::Unreachable("x".into())
                .failure()
                .map(|e| e.exit_code()),
            Some(5)
        );
        assert!(Reach::Reachable.failure().is_none());
        assert!(Reach::Unknown.failure().is_none());
    }

    /// The keychain is asked on the machine running the tests, in whatever
    /// session that is: no item, no dialog. It answers a desktop session
    /// with this user's `HOME`, never one that has ended, and always names
    /// why it does not answer.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_keychain_answers_a_desktop_session_and_not_an_ended_one() {
        let reach = keychain();
        if let Reach::Unreachable(why) = &reach {
            assert!(why.contains("status"), "{why}");
        }
        let home_is_mine = std::env::var_os("HOME").is_some_and(|home| {
            std::path::Path::new(&home)
                .join("Library/Keychains")
                .is_dir()
        });
        match login_session() {
            Session::Live { manager } if manager == "Aqua" && home_is_mine => {
                assert_eq!(reach, Reach::Reachable)
            }
            Session::Ended { why } => {
                assert!(matches!(reach, Reach::Unreachable(_)), "{why}: {reach:?}")
            }
            session => eprintln!("{session:?}: the keychain answered {reach:?}"),
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_status_names_its_meaning() {
        let why = macos::failed(-50);
        assert!(why.contains("status -50"), "{why}");
        assert!(why.contains("search list"), "{why}");
        let why = macos::no_default(-25307);
        assert!(why.contains("status -25307"), "{why}");
        assert!(why.contains("HOME"), "{why}");
    }

    /// `sh -c <body>` standing in for `launchctl managername`: no file is
    /// written, so nothing can be busy when it runs.
    #[cfg(unix)]
    fn shell(body: &str) -> Command {
        let mut sh = Command::new("/bin/sh");
        sh.args(["-c", body]);
        sh
    }

    #[cfg(unix)]
    #[test]
    fn launchd_s_answer_is_the_session() {
        assert_eq!(
            session_of(shell("echo Aqua"), SESSION_WAIT),
            Session::Live {
                manager: "Aqua".into()
            }
        );
        let ended = shell("echo 'Could not get manager name.' >&2; exit 153");
        match session_of(ended, SESSION_WAIT) {
            Session::Ended { why } => {
                assert!(why.contains("exit 153"), "{why}");
                assert!(why.contains("Could not get manager name"), "{why}");
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            session_of(shell("sleep 30"), Duration::from_millis(200)),
            Session::Unknown { .. }
        ));
        assert!(matches!(
            session_of(Command::new("/nonexistent/launchctl"), SESSION_WAIT),
            Session::Unknown { .. }
        ));
    }
}
