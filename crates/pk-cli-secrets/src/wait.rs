//! How long a keychain read waits for the person in front of its dialog.
//!
//! A read by a program macOS has not yet granted raises a dialog and waits for
//! its answer. At a terminal somebody is there to give it. A scheduled run, an
//! agent's command or a server started by another program has nobody, and would
//! wait for ever. So a read there is bounded by itself: it fails with exit 3,
//! reason `key_not_read` ([`unanswered`]).
//!
//! **One process asks once.** Every read of a program that has no grant raises a
//! dialog of its own, so the bounded reads of a process go one at a time. One that
//! comes while another runs waits for it, as long as its own bound, and then reads.
//! Once a read has run out with its dialog unanswered ([`one_is_open`]) each later one
//! fails at once, until that dialog is answered.
//!
//! **What a late answer gave is not kept.** Between the dialog and the next read the
//! item can have been replaced or deleted, by this process or another, so only that it
//! was answered is remembered, and the next read asks the keychain itself.
//!
//! **The dialog after the process ended.** The `pk-keyread` helper is a process of
//! its own and goes on waiting, so its dialog stays and "Always Allow" there still
//! grants it; it gives the key to nobody then. A dialog of the process's own read
//! is the system's to close once the process is gone. So the error says "if it is
//! still open", and names `auth key` for when it is not.

use std::cell::Cell;
use std::io::IsTerminal;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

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

/// [`key_wait`] for the keychain service `service`, `piekstra.<bin>`. Another
/// service has no variable: no limit at a terminal and [`UNATTENDED_WAIT`] without.
pub fn key_wait_of(service: &str) -> Result<Option<Duration>, CliError> {
    key_wait(service.strip_prefix("piekstra.").unwrap_or(service))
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

/// The bounded read that runs, of the whole process: a CLI may make a store for each
/// read, and the dialogs are one person's.
#[derive(Default)]
struct Gate {
    /// The read that runs, by number, and whether its caller gave up on it.
    running: Option<(u64, bool)>,
    next: u64,
}

static GATE: Mutex<Gate> = Mutex::new(Gate {
    running: None,
    next: 0,
});
static CHANGED: Condvar = Condvar::new();

thread_local! {
    /// This thread is inside [`OneRead::run`]: a store with a bound of its own under a
    /// vault with one reads within the vault's.
    static WITHIN: Cell<bool> = const { Cell::new(false) };
}

fn gate() -> MutexGuard<'static, Gate> {
    GATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a bounded read of this process ran out and is still unanswered, so that
/// another would raise a second dialog.
pub fn one_is_open() -> bool {
    matches!(gate().running, Some((_, true)))
}

/// The process's one bounded keychain read, from before it starts until it ended,
/// however long after its caller gave up. Dropping it ends it.
#[derive(Debug)]
pub struct OneRead(u64);

/// Why a read may not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotNow {
    /// Another one runs, and its caller still waits for it.
    Running,
    /// One ran out, and nobody has answered its dialog.
    Unanswered,
}

impl OneRead {
    /// Take the turn, if no other bounded read has it.
    pub fn try_begin() -> Result<Self, NotNow> {
        let mut gate = gate();
        match gate.running {
            Some((_, true)) => Err(NotNow::Unanswered),
            Some((_, false)) => Err(NotNow::Running),
            None => {
                gate.next += 1;
                gate.running = Some((gate.next, false));
                Ok(Self(gate.next))
            }
        }
    }

    /// [`try_begin`](Self::try_begin), waiting for a running read until `deadline`.
    pub fn begin(deadline: Instant) -> Result<Self, NotNow> {
        loop {
            match Self::try_begin() {
                Err(NotNow::Running) => {}
                done => return done,
            }
            let held = gate();
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(NotNow::Running);
            }
            if matches!(held.running, Some((_, false))) {
                let woken = CHANGED.wait_timeout(held, left);
                drop(woken.unwrap_or_else(PoisonError::into_inner));
            }
        }
    }

    /// For its caller: [`GivenUp::now`] once it stops waiting for the read.
    pub fn caller(&self) -> GivenUp {
        GivenUp(self.0)
    }

    /// Run `read`, on a thread of its own, and end the turn however it ends.
    pub fn run<T>(self, read: impl FnOnce() -> T) -> T {
        WITHIN.set(true);
        let answer = read();
        WITHIN.set(false);
        answer
    }
}

impl Drop for OneRead {
    fn drop(&mut self) {
        gate().running = None;
        CHANGED.notify_all();
    }
}

/// The caller's end of a [`OneRead`].
#[derive(Debug, Clone, Copy)]
pub struct GivenUp(u64);

impl GivenUp {
    /// Nobody waits for the read any more. Nothing when it has ended meanwhile.
    pub fn now(&self) {
        let mut gate = gate();
        if let Some((running, given_up)) = &mut gate.running {
            if *running == self.0 {
                *given_up = true;
                CHANGED.notify_all();
            }
        }
    }
}

type Answer = Result<Option<Secret>, CliError>;

/// Run `read` in this process's turn, on a thread of its own, waiting at most `wait`
/// for both.
pub(crate) fn bounded(
    wait: Duration,
    bin: Option<&str>,
    read: impl FnOnce() -> Answer + Send + 'static,
) -> Answer {
    if WITHIN.get() {
        return read();
    }
    let deadline = Instant::now() + wait;
    let one = OneRead::begin(deadline).map_err(|_| unanswered(Some(wait), bin))?;
    let caller = one.caller();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // The turn ends first, so that who hears the answer can read again at once.
        let answer = one.run(read);
        let _ = tx.send(answer);
    });
    match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(answer) => answer,
        Err(RecvTimeoutError::Disconnected) => Err(CliError::Keychain(
            "the keychain read ended without an answer".into(),
        )
        .because(Reason::KeyNotRead)),
        Err(RecvTimeoutError::Timeout) => {
            caller.now();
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

    /// The gate is the process's, so the tests that use it take turns.
    static TURN: Mutex<()> = Mutex::new(());

    const SHORT: Duration = Duration::from_millis(30);
    const LONG: Duration = Duration::from_secs(20);

    fn text(answer: Answer) -> Option<String> {
        answer.unwrap().map(|s| s.expose().to_string())
    }

    fn until(done: impl Fn() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < LONG);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// One dialog: each later read fails at once while it is unanswered. What it gave
    /// when it was answered is not handed out: the item was stored anew or deleted
    /// since, here or by another process, and the next read sees that.
    #[test]
    fn a_late_answer_is_not_kept() {
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        for now in [Some("new"), None] {
            let (answer, dialog) = mpsc::channel::<()>();
            let e = bounded(SHORT, Some("demo"), move || {
                let _ = dialog.recv();
                Ok(Some(Secret::new("old")))
            })
            .unwrap_err();
            assert_eq!((e.exit_code(), e.reason()), (3, Some(Reason::KeyNotRead)));
            let remedy = e.remedy().unwrap();
            assert!(
                remedy.starts_with("do not run this again yet")
                    && remedy.contains("`demo auth key`"),
                "{remedy}"
            );
            let started = Instant::now();
            let e = bounded(LONG, None, || panic!("a second dialog")).unwrap_err();
            assert!(one_is_open() && e.key_not_given());
            assert!(started.elapsed() < LONG / 2, "it did not wait");
            answer.send(()).unwrap();
            until(|| !one_is_open());
            let read = bounded(LONG, None, move || Ok(now.map(Secret::new)));
            assert_eq!(text(read).as_deref(), now);
        }
    }

    /// Two reads at once: the second waits for the first, so no two dialogs are open,
    /// and fails with it when nobody answers that one.
    #[test]
    fn overlapping_reads_raise_one_dialog() {
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        for answered in [true, false] {
            let (answer, dialog) = mpsc::channel::<()>();
            let (opened, open) = mpsc::channel::<()>();
            let wait = if answered { LONG } else { SHORT * 3 };
            let first = std::thread::spawn(move || {
                bounded(wait, None, move || {
                    opened.send(()).unwrap();
                    let _ = dialog.recv();
                    Ok(Some(Secret::new("first")))
                })
            });
            open.recv_timeout(LONG).unwrap();
            let (asked, second_asked) = mpsc::channel::<()>();
            let second = std::thread::spawn(move || {
                bounded(LONG, None, move || {
                    asked.send(()).unwrap();
                    Ok(Some(Secret::new("second")))
                })
            });
            assert!(second_asked.recv_timeout(SHORT).is_err(), "two dialogs");
            if answered {
                answer.send(()).unwrap();
                assert_eq!(text(first.join().unwrap()).as_deref(), Some("first"));
                assert_eq!(text(second.join().unwrap()).as_deref(), Some("second"));
            } else {
                for read in [first, second] {
                    assert!(read.join().unwrap().unwrap_err().key_not_given());
                }
                drop(answer);
                until(|| !one_is_open());
            }
        }
    }

    /// A vault's own bound over a store that has one too is one read.
    #[test]
    fn a_bounded_read_within_one_takes_no_turn_of_its_own() {
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        let read = bounded(LONG, None, || {
            bounded(SHORT, None, || Ok(Some(Secret::new("the key"))))
        });
        assert_eq!(text(read).as_deref(), Some("the key"));
    }
}
