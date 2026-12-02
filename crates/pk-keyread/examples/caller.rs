//! A stand-in family CLI for pk-keyread's tests. The tests sign copies of it
//! with throwaway certificates; it never reaches the real keychain, since
//! the helpers it is given are `test-keychain` builds.
//!
//! - `caller ask <helper> <read|quiet>`: ask through the production client
//!   ([`pk_keyread::client::ask`]) and print `key=<bytes>`, `answer=<code>`
//!   or `unavailable`.
//! - `caller request-then-exec <helper> <program>`: spawn the helper, take
//!   its announcement and send it a request, then exec `<program>` (a
//!   correctly signed copy of this caller) in this process, as an attacker
//!   would to pass as a family CLI.
//! - `caller reap <pid>`: what the exec'd program runs: wait for the helper
//!   and print its exit status, `exit=<code>`.
//! - `caller read|quiet`: how the client calls a copy of this caller put at
//!   the helper's path; it marks that it ran (`<own path>.ran`).

#[cfg(target_os = "macos")]
fn main() {
    macos::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::OsString;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::path::Path;
    use std::process::{Command, Stdio};

    use pk_keyread::client::{ask, Reply};
    use pk_keyread::mach::{self, ReceiveRight};

    fn test_env() -> Vec<(OsString, OsString)> {
        ["PK_KEYREAD_TEST_KEYCHAIN", "PK_KEYREAD_TEST_LEAF"]
            .iter()
            .filter_map(|k| std::env::var_os(k).map(|v| (OsString::from(k), v)))
            .collect()
    }

    pub(super) fn main() {
        let args: Vec<String> = std::env::args().collect();
        let arg = |i: usize| args[i].as_str();
        match arg(1) {
            "ask" => {
                let leaf = std::env::var("PK_KEYREAD_TEST_LEAF").unwrap();
                match ask(Path::new(arg(2)), arg(3) == "quiet", &leaf, &test_env()) {
                    Reply::Key(k) => println!("key={}", String::from_utf8_lossy(&k)),
                    Reply::Answer(a) => println!("answer={}", a.code()),
                    Reply::Unavailable(why) => {
                        eprintln!("{why}");
                        println!("unavailable")
                    }
                }
            }
            "request-then-exec" => {
                let port = ReceiveRight::new().unwrap();
                let helper = mach::with_registered(&port, || {
                    Command::new(arg(2))
                        .arg("quiet")
                        .env_clear()
                        .envs(test_env())
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .spawn()
                        .unwrap()
                })
                .unwrap();
                let (to_helper, _) = mach::receive_announcement(&port, 10_000).unwrap();
                let reply_on = ReceiveRight::new().unwrap();
                mach::request(&to_helper, &reply_on).unwrap();
                let pid = helper.id();
                // The exec'd program inherits the child, and reaps it.
                std::mem::forget(helper);
                let err = Command::new(arg(3)).arg("reap").arg(pid.to_string()).exec();
                panic!("exec: {err}");
            }
            "reap" => {
                let pid: i32 = arg(2).parse().unwrap();
                let mut status = 0;
                // SAFETY: the pid is this process's child, inherited across exec.
                unsafe { libc_waitpid(pid, &mut status, 0) };
                let status = std::process::ExitStatus::from_raw(status);
                println!("exit={}", status.code().unwrap_or(-1));
            }
            "read" | "quiet" => {
                std::fs::write(format!("{}.ran", arg(0)), b"").unwrap();
            }
            other => panic!("unknown mode {other}"),
        }
    }

    extern "C" {
        #[link_name = "waitpid"]
        fn libc_waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    }
}
