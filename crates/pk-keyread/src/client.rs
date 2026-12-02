//! A CLI's side: ask the helper for this CLI's vault key.
//!
//! 1. Spawn the helper suspended, inheriting a send right to a port of this
//!    process (`mach::with_registered`), with `/dev/null` for its stdio, no
//!    other descriptor and an empty environment.
//! 2. Check the suspended child: its token must pass [`check_token`] as the
//!    helper. It has not run an instruction, so a program at the helper's
//!    path that fails is killed before it does anything.
//! 3. Resume it. Its announcement, its port, must come from a token that
//!    names the child and passes the same check.
//! 4. Send it a request with a reply right to a new port of this process, and
//!    take the answer only from the token the announcement came from.
//!
//! The helper checks the request's token as a family CLI: the token the
//! image that sent it had, which no later `exec` changes. Only this process
//! holds the reply port, so only it receives the key.

use std::ffi::{CString, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

use zeroize::Zeroizing;

use crate::code::{check_token, token_of, Expect, Refusal, Token};
use crate::mach::{self, ReceiveRight};
use crate::Answer;

pub use crate::mach::MAX_ITEM;

/// How long the helper has to announce itself; it does before it reads the
/// keychain, so this never includes a dialog.
const ANNOUNCE_WAIT: Duration = Duration::from_secs(10);
/// How long a `quiet` read may take.
const QUIET_WAIT_MS: u32 = 30_000;

/// What the helper answered.
#[derive(Debug)]
pub enum Reply {
    /// The key item's bytes.
    Key(Zeroizing<Vec<u8>>),
    /// The helper ran, passed the check and answered this.
    Answer(Answer),
    /// No answer to believe: no helper, one that failed the check, or a
    /// broken exchange.
    Unavailable(String),
}

/// Ask the helper at `helper` for this CLI's key, `quiet` with no dialog,
/// accepting a helper signed by `leaf_sha1`. `envs` is for tests only (a
/// `test-keychain` helper's variables); a CLI passes none.
pub fn ask(helper: &Path, quiet: bool, leaf_sha1: &str, envs: &[(OsString, OsString)]) -> Reply {
    let port = match ReceiveRight::new() {
        Ok(p) => p,
        Err(kr) => return Reply::Unavailable(format!("making a port: {kr:#x}")),
    };
    let pid = match mach::with_registered(&port, || spawn_suspended(helper, quiet, envs)) {
        Ok(Ok(pid)) => pid,
        Ok(Err(e)) => return Reply::Unavailable(format!("spawning the helper: {e}")),
        Err(kr) => return Reply::Unavailable(format!("registering the port: {kr:#x}")),
    };
    let helper_ok = |token: &Token| -> Result<(), Refusal> {
        if token.pid() != pid {
            return Err(Refusal::WrongProcess);
        }
        check_token(token, Expect::Helper, leaf_sha1).map(|_| ())
    };
    if let Err(why) = token_of(pid).and_then(|t| helper_ok(&t)) {
        signal(pid, libc::SIGKILL);
        reap(pid);
        return Reply::Unavailable(format!("the helper failed the check: {why}"));
    }
    signal(pid, libc::SIGCONT);
    let reply = exchange(&port, pid, quiet, &helper_ok);
    if !matches!(reply, Reply::Key(_) | Reply::Answer(_)) {
        signal(pid, libc::SIGKILL);
    }
    reap(pid);
    reply
}

fn exchange(
    port: &ReceiveRight,
    pid: u32,
    quiet: bool,
    helper_ok: &dyn Fn(&Token) -> Result<(), Refusal>,
) -> Reply {
    let deadline = Instant::now() + ANNOUNCE_WAIT;
    let (to_helper, token) = loop {
        match mach::receive_announcement(port, 50) {
            Ok(found) => break found,
            Err(mach::TIMED_OUT) if Instant::now() < deadline && !exited(pid) => {}
            Err(kr) => {
                return Reply::Unavailable(format!("no announcement from the helper ({kr:#x})"))
            }
        }
    };
    if let Err(why) = helper_ok(&token) {
        return Reply::Unavailable(format!("the announcement failed the check: {why}"));
    }
    let reply_on = match ReceiveRight::new() {
        Ok(p) => p,
        Err(kr) => return Reply::Unavailable(format!("making a port: {kr:#x}")),
    };
    if let Err(kr) = mach::request(&to_helper, &reply_on) {
        return Reply::Unavailable(format!("asking the helper: {kr:#x}"));
    }
    drop(to_helper);
    // The reply must come from the image the announcement was checked as:
    // the one that held the port the request went to. The helper may have
    // exited by now, so its token is compared, not looked up again.
    match mach::receive_reply(&reply_on, quiet.then_some(QUIET_WAIT_MS)) {
        Err(kr) => Reply::Unavailable(format!("no answer from the helper ({kr:#x})")),
        Ok((_, _, from)) if from != token => {
            Reply::Unavailable("the answer came from another process".into())
        }
        Ok((Answer::Found, key, _)) => Reply::Key(key),
        Ok((answer, _, _)) => Reply::Answer(answer),
    }
}

fn spawn_suspended(
    helper: &Path,
    quiet: bool,
    envs: &[(OsString, OsString)],
) -> std::io::Result<u32> {
    let invalid = |_| std::io::Error::from(std::io::ErrorKind::InvalidInput);
    let path = CString::new(helper.as_os_str().as_bytes()).map_err(invalid)?;
    let mode = CString::new(if quiet { "quiet" } else { "read" }).map_err(invalid)?;
    let env: Vec<CString> = envs
        .iter()
        .map(|(k, v)| CString::new([k.as_bytes(), b"=", v.as_bytes()].concat()))
        .collect::<Result<_, _>>()
        .map_err(invalid)?;
    let argv = [path.as_ptr(), mode.as_ptr(), std::ptr::null()];
    let envp: Vec<*const libc::c_char> = env
        .iter()
        .map(|e| e.as_ptr())
        .chain([std::ptr::null()])
        .collect();
    let null = c"/dev/null";
    let mut pid: libc::pid_t = 0;
    // SAFETY: the attribute and file-action objects are initialised before
    // use and destroyed after; every pointer passed outlives the call, and
    // `argv` and `envp` end in null.
    let rc = unsafe {
        let mut attr: libc::posix_spawnattr_t = std::ptr::null_mut();
        let mut actions: libc::posix_spawn_file_actions_t = std::ptr::null_mut();
        let mut rc = libc::posix_spawnattr_init(&mut attr);
        if rc != 0 {
            return Err(std::io::Error::from_raw_os_error(rc));
        }
        rc = libc::posix_spawn_file_actions_init(&mut actions);
        if rc == 0 {
            let flags = libc::POSIX_SPAWN_START_SUSPENDED | libc::POSIX_SPAWN_CLOEXEC_DEFAULT;
            rc = libc::posix_spawnattr_setflags(&mut attr, flags as libc::c_short);
            for (fd, oflag) in [
                (0, libc::O_RDONLY),
                (1, libc::O_WRONLY),
                (2, libc::O_WRONLY),
            ] {
                if rc == 0 {
                    rc = libc::posix_spawn_file_actions_addopen(
                        &mut actions,
                        fd,
                        null.as_ptr(),
                        oflag,
                        0,
                    );
                }
            }
            if rc == 0 {
                rc = libc::posix_spawn(
                    &mut pid,
                    path.as_ptr(),
                    &actions,
                    &attr,
                    argv.as_ptr() as *const *mut libc::c_char,
                    envp.as_ptr() as *const *mut libc::c_char,
                );
            }
            libc::posix_spawn_file_actions_destroy(&mut actions);
        }
        libc::posix_spawnattr_destroy(&mut attr);
        rc
    };
    if rc != 0 {
        return Err(std::io::Error::from_raw_os_error(rc));
    }
    Ok(pid as u32)
}

fn signal(pid: u32, sig: i32) {
    // SAFETY: `pid` is this process's unreaped child.
    unsafe { libc::kill(pid as libc::pid_t, sig) };
}

/// Whether the child has exited (it stays unreaped, so its pid stays ours).
fn exited(pid: u32) -> bool {
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is written by the call; WNOWAIT leaves the child to reap.
    let rc = unsafe {
        libc::waitid(
            libc::P_PID,
            pid as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    rc == 0 && info.si_pid != 0
}

fn reap(pid: u32) {
    let mut status = 0;
    // SAFETY: as above; the loop retries only an interrupted wait.
    while unsafe { libc::waitpid(pid as libc::pid_t, &mut status, 0) } < 0
        && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
    {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_helper_is_unavailable() {
        let reply = ask(
            Path::new("/nonexistent/pk-keyread"),
            true,
            crate::CALLER_LEAF_SHA1,
            &[],
        );
        assert!(matches!(reply, Reply::Unavailable(_)), "{reply:?}");
    }

    #[test]
    fn a_program_that_is_not_the_helper_never_runs() {
        let dir = std::env::temp_dir().join(format!("pk-keyread-client-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let marker = dir.join("ran");
        let script = dir.join("pk-keyread");
        std::fs::write(
            &script,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let reply = ask(&script, true, crate::CALLER_LEAF_SHA1, &[]);
        assert!(matches!(reply, Reply::Unavailable(_)), "{reply:?}");
        assert!(!marker.exists(), "killed while suspended");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
