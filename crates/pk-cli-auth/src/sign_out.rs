//! Ending a sign-in at its provider and removing it here, for `auth logout` and
//! `profiles remove` of a CLI that does both.
//!
//! The two halves can be cut apart by an interrupt, a keychain dialog left unanswered,
//! a network that is down and another process that renews or signs in at that
//! moment. [`SignOut`] does them in the one order that leaves no live session
//! nobody can end and no deleted one nobody was told of:
//!
//! 1. What is stored is read first, outside the lock: a key that is not given
//!    stops here, with nothing changed and no dialog waited for under the lock.
//! 2. That sign-in is ended while it is still stored, so a run that is
//!    interrupted can be run again.
//! 3. With the lock held it is read again and deleted: a renewal or another
//!    sign-in may have finished since.
//! 4. What was deleted and is another sign-in than the one ended is ended too,
//!    once the lock is released. Each is ended once.
//!
//! **Run again, it finishes.** A run that is interrupted or panics before the
//! delete leaves the sign-in stored, perhaps ended already: the same command ends
//! it again, which the provider answers with "no such session", and deletes it.
//! One that stops after the delete has ended what it read first.
//!
//! **A sign-in that could not be ended is deleted all the same**, since keeping it
//! on the machine does not end it either. [`SignedOut::ended`] is then
//! `Some(false)` and the CLI has to say it, with where the person ends it.
//!
//! A sign-in that is lost ([`Held::Lost`]) is deleted, and [`SignedOut::lost`]
//! says so: the provider was not told.
//!
//! A CLI with nothing to end at its provider needs none of this, and no key:
//! [`RefreshLock::forget_settling`] with `Vault::remove_entries`, and
//! [`remove_with_browser`](crate::profile::remove_with_browser).

use std::cell::{Cell, RefCell};

use pk_cli_config::profile::command::DropEntry;
use pk_cli_core::CliError;

use crate::refresh_lock::RefreshLock;
use crate::vault::Held;

/// What a sign-out reads, deletes and ends. `S` is one stored sign-in.
///
/// ```ignore
/// let read = || Ok(vec![store.held(&store.key_now(&profile)?)?]);
/// let done = SignOut {
///     lock: &store.lock,
///     read: &read,
///     delete: &|| store.forget(&profile),
///     same: &|a: &Session, b| a.refresh_token == b.refresh_token,
///     end: &|session| provider.revoke(session).map_err(|e| warn(&e)).is_ok(),
/// }
/// .logout(Some(&|| Ok(forget_named_profile(BIN, profile.storage())?)))?;
/// ```
pub struct SignOut<'a, S> {
    pub lock: &'a RefreshLock,
    /// The profile's sign-ins as they are stored now: one for most CLIs, one for
    /// each account where a profile has several. Called before anything goes and
    /// again under the lock, so it reads whatever names the entries (the
    /// profile's settings) each time too. An error is a key that was not given,
    /// never a sign-in that is lost ([`Vault::held`](crate::vault::Vault::held)).
    /// With nothing to end at the provider it answers no item at all, reading no
    /// key, and `delete` still runs.
    pub read: &'a dyn Fn() -> Result<Vec<Held<S>>, CliError>,
    /// Delete what `read` reads, and whatever else goes with it. Whether there was
    /// anything. Runs with the lock held, and twice when another process had it,
    /// so it must not mind finding nothing.
    pub delete: &'a dyn Fn() -> Result<bool, CliError>,
    /// Whether two are one sign-in to the provider: a renewal of one is. Ending
    /// one sign-in twice reports a failure where the first had worked.
    pub same: &'a dyn Fn(&S, &S) -> bool,
    /// End it at the provider, best effort, with its own warning. Whether the
    /// provider confirmed it. Never with the lock held.
    pub end: &'a dyn Fn(&S) -> bool,
}

/// What a sign-out did.
#[derive(Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SignedOut {
    /// Whether anything was stored.
    pub removed: bool,
    /// Whether the provider confirmed the end of every sign-in; `None` with none
    /// to end. `Some(false)` has to be said: that sign-in is deleted here and may
    /// still be live there.
    pub ended: Option<bool>,
    /// Why each sign-in that was deleted unread could not be read: the provider
    /// was not told of it.
    pub lost: Vec<CliError>,
    /// Whether there was a browser profile; `None` where none was asked for.
    pub browser_profile_removed: Option<bool>,
}

/// Forgets the profile's browser profile, or refuses while a browser is open on
/// it. Whether there was one.
pub type ForgetBrowser<'a> = &'a dyn Fn() -> Result<bool, CliError>;

impl<S> SignOut<'_, S> {
    /// `auth logout`. The browser profile goes last: also when the lock was not
    /// had, since the sign-in is deleted then too, and not when the delete
    /// failed. The error, the browser profile's too, is returned after everything
    /// that was deleted is ended; it says when the provider did not confirm that or
    /// was not told, since a second run finds nothing to say it of. One with [`DELETED_UNSETTLED`](crate::refresh_lock::DELETED_UNSETTLED)
    /// says that it was.
    pub fn logout(&self, forget_browser: Option<ForgetBrowser<'_>>) -> Result<SignedOut, CliError> {
        let first = (self.read)()?;
        let (mut done, unsettled) = self.run(first, || Ok(()))?;
        let browser = forget_browser.map(|forget| forget()).transpose();
        match (unsettled, browser) {
            (None, Ok(browser)) => {
                done.browser_profile_removed = browser;
                Ok(done)
            }
            (None, Err(e)) => Err(unended(e, done.ended, !done.lost.is_empty())),
            (Some(e), Ok(_)) => Err(e),
            (Some(e), Err(browser)) => Err(e.with_note(format_args!(
                "the browser profile is still on this machine and may hold its session: {browser}"
            ))),
        }
    }

    /// `ProfileHost::remove_data`. The browser profile goes right after the first
    /// read, as the step that refuses while everything is in place, and again
    /// with the lock held just before `drop_entry`, for a sign-in that opened the
    /// browser in between. `drop_entry` does not run when the lock was not had:
    /// the profile stays listed, and the same command finishes it.
    pub fn remove(
        &self,
        forget_browser: Option<ForgetBrowser<'_>>,
        drop_entry: DropEntry<'_>,
    ) -> Result<SignedOut, CliError> {
        let first = (self.read)()?;
        let browser = forget_browser.map(|forget| forget()).transpose()?;
        let (mut done, unsettled) = self.run(first, || {
            if let Some(forget) = forget_browser {
                forget()?;
            }
            drop_entry()
        })?;
        done.browser_profile_removed = browser;
        match unsettled {
            None => Ok(done),
            Some(e) => Err(e),
        }
    }

    /// Steps 2 to 4, for what was read `first`. The error, if the delete was not
    /// settled, is beside what was done.
    fn run(
        &self,
        first: Vec<Held<S>>,
        drop_entry: impl FnOnce() -> Result<(), CliError>,
    ) -> Result<(SignedOut, Option<CliError>), CliError> {
        let mut ended: Vec<S> = Vec::new();
        let mut confirmed = None;
        let mut end = |session: S| {
            if ended.iter().any(|e| (self.same)(e, &session)) {
                return;
            }
            let ok = (self.end)(&session);
            confirmed = Some(confirmed.unwrap_or(true) && ok);
            ended.push(session);
        };
        // A lost one is told of when it is deleted.
        for held in first {
            if let Held::Is(session) = held {
                end(session);
            }
        }
        let (taken, lost) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
        let removed = Cell::new(false);
        // Whether one that does not read is really gone.
        let deleted_unread = Cell::new(false);
        let gone = self.lock.forget_settling(
            || {
                let now = (self.read)()?;
                for held in now {
                    match held {
                        Held::Nothing => {}
                        Held::Is(session) => taken.borrow_mut().push(session),
                        Held::Lost(e) => lost.borrow_mut().push(e),
                    }
                }
                let any = (self.delete)()?;
                removed.set(removed.get() || any);
                deleted_unread.set(!lost.borrow().is_empty());
                Ok(())
            },
            drop_entry,
        );
        // Also when the delete failed. The newest first: its tokens are the ones
        // most likely to work.
        for session in taken.take().into_iter().rev() {
            end(session);
        }
        // An error leaves no `SignedOut` to say it with.
        let live = |e: CliError| unended(e, confirmed, deleted_unread.get());
        let gone = gone.map_err(live)?;
        Ok((
            SignedOut {
                removed: removed.get(),
                ended: confirmed,
                lost: lost.take(),
                browser_profile_removed: None,
            },
            gone.unsettled.map(live),
        ))
    }
}

/// `e`, returned in place of a [`SignedOut`], with what that would have said: a
/// sign-in may still be live at the provider.
fn unended(e: CliError, ended: Option<bool>, deleted_unread: bool) -> CliError {
    let e = match ended {
        Some(false) => e.with_note(
            "the provider did not confirm that the sign-in ended, so it may still be live there",
        ),
        _ => e,
    };
    match deleted_unread {
        true => e.with_note(
            "a sign-in that does not read was deleted without telling the provider, so it may \
             still be live there",
        ),
        false => e,
    }
}

#[cfg(test)]
mod tests;
