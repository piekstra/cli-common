//! How long a keychain read waits for the person in front of its dialog.
//!
//! A read by a program macOS has not yet granted raises a dialog and waits for
//! its answer. At a terminal somebody is there to give it. A scheduled run, an
//! agent's command or a server started by another program has nobody, and would
//! wait for ever. So a read there is bounded by itself: it fails with exit 3,
//! reason `key_not_read` ([`unanswered`]).
//!
//! **One process asks once.** Every read of a program that has no grant raises a
//! dialog of its own, so while one is open ([`one_is_open`]) each later bounded
//! read fails at once. Once it is answered the next read runs as usual.
//!
//! **The dialog after the process ended.** The `pk-keyread` helper is a process of
//! its own and goes on waiting, so its dialog stays and "Always Allow" there still
//! grants it; it gives the key to nobody then. A dialog of the process's own read
//! is the system's to close once the process is gone. So the error says "if it is
//! still open", and names `auth key` for when it is not.

use std::io::IsTerminal;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use pk_cli_core::{CliError, Reason};

use crate::Secret;

/// How long a read waits where nobody may be there to answer.
pub const UNATTENDED_WAIT: Duration = Duration::from_secs(60);

/// The bound on `bin`'s keychain reads: `<PREFIX>_KEYCHAIN_WAIT` when it is set
/// (whole seconds; `0` is no limit; anything else is exit 2), otherwise none at a
/// terminal and [`UNATTENDED_WAIT`] without one. `<PREFIX>` is `bin` uppercased
/// with `-` as `_`.
///
/// "At a terminal" is any of standard input, output and error: a command whose
/// output is piped, or that is given a secret on standard input, still has the
/// person who typed it.
///
/// `Vault::for_binary`, `pk_cli_auth::vault::keychain_for` and
/// [`CredentialStore::for_binary`](crate::CredentialStore::for_binary) apply it.
pub fn key_wait(bin: &str) -> Result<Option<Duration>, CliError> {
    let name = variable(bin);
    let set = std::env::var_os(&name);
    let set = set.as_ref().map(|v| v.to_string_lossy());
    let terminal = std::io::stdin().is_terminal()
        || std::io::stdout().is_terminal()
        || std::io::stderr().is_terminal();
    key_wait_from(&name, set.as_deref(), terminal)
}

/// `<PREFIX>_KEYCHAIN_WAIT` for `bin`.
pub fn variable(bin: &str) -> String {
    let prefix: String = bin
        .chars()
        .map(|c| match c {
            '-' | '.' | ' ' => '_',
            c => c.to_ascii_uppercase(),
        })
        .collect();
    format!("{prefix}_KEYCHAIN_WAIT")
}

/// [`key_wait`] with the variable's value and the terminal given, for a test.
pub fn key_wait_from(
    name: &str,
    set: Option<&str>,
    terminal: bool,
) -> Result<Option<Duration>, CliError> {
    match set.map(str::trim).filter(|s| !s.is_empty()) {
        Some(text) => match text.parse::<u64>() {
            Ok(0) => Ok(None),
            Ok(secs) => Ok(Some(Duration::from_secs(secs))),
            Err(_) => Err(CliError::Usage(format!(
                "{name} is `{}`; it takes a whole number of seconds, or 0 for no limit",
                text.escape_debug()
            ))),
        },
        None if terminal => Ok(None),
        None => Ok(Some(UNATTENDED_WAIT)),
    }
}

/// The error of a bounded read that ran out: exit 3, reason `key_not_read`. `bin` is
/// the CLI whose `auth key` the remedy names. It tells a caller that is no person
/// not to run the command again at once.
pub fn unanswered(wait: Option<Duration>, bin: Option<&str>) -> CliError {
    let within = wait.map_or(" yet".into(), |w| format!(" in {} s", w.as_secs().max(1)));
    let auth_key = bin.map_or("auth key".into(), |bin| format!("{bin} auth key"));
    CliError::Auth(format!("the keychain's dialog was not answered{within}"))
        .because(Reason::KeyNotRead)
        .with_remedy(format!(
            "do not run this again yet, since every run raises another dialog: answer the dialog \
             if it is still open, or run `{auth_key}` at the screen, choosing Always Allow, and \
             then run this again"
        ))
}

/// How many reads ran out with their dialog unanswered.
static OPEN: AtomicUsize = AtomicUsize::new(0);

/// Whether a bounded read of this process ran out and is still unanswered, so that
/// another would raise a second dialog.
pub fn one_is_open() -> bool {
    OPEN.load(Ordering::SeqCst) > 0
}

/// One keychain read on a thread of its own, for [`one_is_open`].
#[derive(Clone, Default)]
pub struct OneRead(Arc<Mutex<Progress>>);

#[derive(Default, PartialEq)]
enum Progress {
    #[default]
    Asking,
    RanOut,
    Answered,
}

impl OneRead {
    /// Nobody waits for it any more, and it has not answered.
    pub fn ran_out(&self) {
        let mut now = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if *now == Progress::Asking {
            *now = Progress::RanOut;
            OPEN.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Run `read`, and count it as answered however it ends.
    pub fn run<T>(self, read: impl FnOnce() -> T) -> T {
        struct Answered(OneRead);
        impl Drop for Answered {
            fn drop(&mut self) {
                let mut now = self.0 .0.lock().unwrap_or_else(PoisonError::into_inner);
                if *now == Progress::RanOut {
                    OPEN.fetch_sub(1, Ordering::SeqCst);
                }
                *now = Progress::Answered;
            }
        }
        let _answered = Answered(self);
        read()
    }
}

type Answer = Result<Option<Secret>, CliError>;

/// A keychain item: its service and its account.
type Item = (String, String);

/// The reads left to answer in the background, by service and account. The
/// process's, not a store's: a CLI may make a store for each read, and a second
/// read of the same item would raise a second dialog.
static PENDING: Mutex<Vec<(Item, Receiver<Answer>)>> = Mutex::new(Vec::new());

/// Run `read` on a thread of its own and wait at most `wait` for it. One still on
/// its way from before is not asked again: its answer is taken when it has come,
/// and until then this fails at once, for any item.
pub(crate) fn bounded(
    item: Item,
    wait: Duration,
    bin: Option<&str>,
    read: impl FnOnce() -> Answer + Send + 'static,
) -> Answer {
    let ended = || {
        CliError::Keychain("the keychain read ended without an answer".into())
            .because(Reason::KeyNotRead)
    };
    let mut pending = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(at) = pending.iter().position(|(held, _)| *held == item) {
        return match pending[at].1.try_recv() {
            Err(TryRecvError::Empty) => Err(unanswered(Some(wait), bin)),
            answered => {
                pending.swap_remove(at);
                answered.unwrap_or_else(|_| Err(ended()))
            }
        };
    }
    drop(pending);
    if one_is_open() {
        return Err(unanswered(Some(wait), bin));
    }
    let (tx, rx) = mpsc::channel();
    let one = OneRead::default();
    let running = one.clone();
    std::thread::spawn(move || {
        let _ = tx.send(running.run(read));
    });
    match rx.recv_timeout(wait) {
        Ok(answer) => answer,
        Err(RecvTimeoutError::Disconnected) => Err(ended()),
        Err(RecvTimeoutError::Timeout) => {
            let mut pending = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
            pending.push((item, rx));
            one.ran_out();
            Err(unanswered(Some(wait), bin))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_is_bounded_only_where_nobody_is_there() {
        let wait = |set, terminal| key_wait_from("DEMO_KEYCHAIN_WAIT", set, terminal);
        assert_eq!(wait(None, true).unwrap(), None);
        assert_eq!(wait(None, false).unwrap(), Some(UNATTENDED_WAIT));
        assert_eq!(wait(Some(""), false).unwrap(), Some(UNATTENDED_WAIT));
        for terminal in [true, false] {
            assert_eq!(
                wait(Some(" 5 "), terminal).unwrap(),
                Some(Duration::from_secs(5))
            );
            assert_eq!(wait(Some("0"), terminal).unwrap(), None);
            let e = wait(Some("soon"), terminal).unwrap_err();
            assert_eq!(e.exit_code(), 2);
            assert!(e.message().contains("DEMO_KEYCHAIN_WAIT"));
        }
        assert_eq!(variable("example-cli"), "EXAMPLE_CLI_KEYCHAIN_WAIT");
    }

    /// One dialog, however often the item is read: the second read fails at once,
    /// and the answer is taken by the first read after it came.
    #[test]
    fn a_read_that_ran_out_is_not_asked_again_and_its_answer_is_kept() {
        let item = || ("piekstra.demo".to_string(), "pending".to_string());
        let (answer, dialog) = mpsc::channel::<()>();
        let short = Duration::from_millis(20);
        let e = bounded(item(), short, Some("demo"), move || {
            let _ = dialog.recv();
            Ok(Some(Secret::new("the key")))
        })
        .unwrap_err();
        assert_eq!((e.exit_code(), e.reason()), (3, Some(Reason::KeyNotRead)));
        let remedy = e.remedy().unwrap();
        assert!(
            remedy.starts_with("do not run this again yet") && remedy.contains("`demo auth key`"),
            "{remedy}"
        );
        let again = || bounded(item(), short, Some("demo"), || panic!("a second dialog"));
        assert!(again().unwrap_err().key_not_given());
        // Nor is any other item: that would be a second dialog too.
        let other = ("piekstra.demo".to_string(), "other".to_string());
        let other = || bounded(other.clone(), short, None, || Ok(None));
        assert!(one_is_open() && other().unwrap_err().key_not_given());
        answer.send(()).unwrap();
        let key = loop {
            match again() {
                Ok(key) => break key.unwrap(),
                Err(e) => assert!(e.key_not_given()),
            }
        };
        assert_eq!(key.expose(), "the key");
        // Settled: the next one reads for itself.
        assert!(!one_is_open() && other().unwrap().is_none());
        assert!(bounded(item(), short, Some("demo"), || Ok(None))
            .unwrap()
            .is_none());
    }
}
