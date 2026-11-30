//! A stand-in family CLI for pk-keyread's tests: it spawns the helper and
//! prints what it answered. The tests sign copies of it with a throwaway
//! certificate; it never runs against the real keychain, since the helper
//! it is given is a `test-keychain` build.
//!
//! `caller <helper> <read|quiet>` prints `exit=<code> out=<what stdout held>`.
//! `--stdout-file <path>` points the helper's stdout at a file instead.
//! `--orphan <stderr-path>` exits before the helper is let go, with its
//! stderr in the file.
//! `--verify <leaf>` checks the helper's signature, as a CLI does, before
//! letting it go, and prints `exit=unverified` when it fails.

use std::process::{Command, Stdio};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (helper, mode) = (&args[0], &args[1]);
    let mut cmd = Command::new(helper);
    cmd.arg(mode).stdin(Stdio::piped());
    match args.get(2).map(String::as_str) {
        Some("--stdout-file") => {
            let file = std::fs::File::create(&args[3]).unwrap();
            let status = cmd.stdout(file).spawn().unwrap().wait().unwrap();
            println!("exit={}", status.code().unwrap_or(-1));
        }
        Some("--orphan") => {
            let err = std::fs::File::create(&args[3]).unwrap();
            let child = cmd.stdout(Stdio::piped()).stderr(err).spawn().unwrap();
            // Exit with the helper's stdin still open, once it has had time
            // to check this process: it is let go only once its parent is
            // gone.
            std::thread::sleep(std::time::Duration::from_secs(1));
            std::mem::forget(child);
            std::process::exit(0);
        }
        Some("--verify") => {
            let mut child = cmd.stdout(Stdio::piped()).spawn().unwrap();
            if pk_keyread::code::check_child(child.id(), &args[3]).is_err() {
                child.kill().unwrap();
                child.wait().unwrap();
                println!("exit=unverified");
                return;
            }
            drop(child.stdin.take());
            let out = child.wait_with_output().unwrap();
            println!(
                "exit={} out={}",
                out.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&out.stdout)
            );
        }
        _ => {
            let out = cmd.stdout(Stdio::piped()).output().unwrap();
            println!(
                "exit={} out={}",
                out.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&out.stdout)
            );
        }
    }
}
