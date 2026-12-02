//! `pk-keyread read|quiet`: hand the calling family CLI its own vault key.
//! The CLI spawns this suspended, checks it and resumes it
//! (`pk_keyread::client::ask`); then, over Mach messages (`pk_keyread::mach`):
//!
//! 1. announce a port of this process to the one the CLI registered;
//! 2. take one request; the token that sent it must name this process's
//!    parent and pass [`code::check_token`] as a family CLI. It is the token
//!    the sender had when it sent, so a parent that exec'd a genuine CLI
//!    after sending is refused;
//! 3. read `piekstra.<identifier>` / `vault-key` (`quiet`: with the
//!    keychain's dialogs off);
//! 4. check the token again, then answer on the request's reply right with
//!    one [`Answer`] and, for [`Answer::Found`], the item's bytes, and zero
//!    them.
//!
//! Diagnostics go to stderr and never carry the key. The exit status is the
//! same [`Answer`].

use pk_keyread::Answer;

const USAGE: &str = "usage: pk-keyread read|quiet | --version\n\
    Spawned by a family CLI to read its own vault key; not for running by hand.";

/// What `--version` adds for a test build. The marker is in no other build,
/// which keyread-release.yml and the Makefile check.
#[cfg(feature = "test-keychain")]
const TEST_BUILD: &str =
    " (test-keychain build: reads only a test keychain) pk-keyread-test-keychain-build";
#[cfg(not(feature = "test-keychain"))]
const TEST_BUILD: &str = "";

fn main() {
    std::process::exit(run().code());
}

fn run() -> Answer {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let quiet = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [mode @ ("read" | "quiet")] => *mode == "quiet",
        ["--version"] => {
            println!("pk-keyread {}{TEST_BUILD}", env!("CARGO_PKG_VERSION"));
            return Answer::Found;
        }
        ["--help" | "-h"] => {
            println!("{USAGE}");
            return Answer::Found;
        }
        _ => {
            eprintln!("{USAGE}");
            return Answer::Usage;
        }
    };
    #[cfg(target_os = "macos")]
    {
        macos::serve(quiet)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = quiet;
        eprintln!("pk-keyread: macOS only");
        Answer::Failed
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::c_void;

    use core_foundation::base::{CFTypeRef, TCFType};
    use pk_keyread::code::{self, Expect, Refusal, Token};
    use pk_keyread::mach::{self, ReceiveRight, SendRight};
    use pk_keyread::{service_for, Answer, KEY_ACCOUNT};
    use security_framework::os::macos::keychain::SecKeychain;

    const ITEM_NOT_FOUND: i32 = -25300;
    const USER_CANCELED: i32 = -128;
    /// `errSecAuthFailed`, `errSecInteractionNotAllowed`,
    /// `errSecInteractionRequired`.
    const NEEDS_PERSON: [i32; 3] = [-25293, -25308, -25315];

    #[link(name = "Security", kind = "framework")]
    extern "C" {
        fn SecKeychainFindGenericPassword(
            keychain_or_array: CFTypeRef,
            service_length: u32,
            service: *const u8,
            account_length: u32,
            account: *const u8,
            password_length: *mut u32,
            password: *mut *mut c_void,
            item: *mut CFTypeRef,
        ) -> i32;
        fn SecKeychainItemFreeContent(attributes: *mut c_void, data: *mut c_void) -> i32;
    }

    struct Config {
        leaf: String,
        keychain: SecKeychain,
    }

    #[cfg(not(feature = "test-keychain"))]
    fn config() -> Result<Config, Answer> {
        use security_framework::os::macos::keychain::SecPreferencesDomain;
        let keychain =
            SecKeychain::default_for_domain(SecPreferencesDomain::User).map_err(|e| {
                eprintln!("pk-keyread: opening the login keychain: {e}");
                Answer::Failed
            })?;
        Ok(Config {
            leaf: pk_keyread::CALLER_LEAF_SHA1.into(),
            keychain,
        })
    }

    /// A test build reads only the keychain file and accepts only the leaf
    /// its environment names, and refuses to start without them.
    #[cfg(feature = "test-keychain")]
    fn config() -> Result<Config, Answer> {
        let (Some(path), Some(leaf)) = (
            std::env::var_os("PK_KEYREAD_TEST_KEYCHAIN"),
            std::env::var("PK_KEYREAD_TEST_LEAF").ok(),
        ) else {
            eprintln!(
                "pk-keyread: a test-keychain build needs PK_KEYREAD_TEST_KEYCHAIN and PK_KEYREAD_TEST_LEAF"
            );
            return Err(Answer::Usage);
        };
        if !std::path::Path::new(&path).is_file() {
            // Opening a keychain whose file is missing would reach the login keychain.
            eprintln!("pk-keyread: no test keychain at {}", path.to_string_lossy());
            return Err(Answer::Usage);
        }
        let keychain = SecKeychain::open(path).map_err(|e| {
            eprintln!("pk-keyread: opening the test keychain: {e}");
            Answer::Failed
        })?;
        Ok(Config { leaf, keychain })
    }

    /// How long the CLI has to send its request after the announcement.
    const REQUEST_WAIT_MS: u32 = 10_000;

    /// Answer `answer` with no key, and end with it.
    fn answer(to: SendRight, answer: Answer) -> Answer {
        let _ = mach::reply(to, answer, &[]);
        answer
    }

    fn refused(to: SendRight, why: Refusal) -> Answer {
        eprintln!("pk-keyread: refused: {why}");
        answer(to, Answer::Refused)
    }

    /// The CLI that sent `token`: its identifier, when it is this process's
    /// parent and a family CLI.
    fn caller(token: &Token, leaf: &str) -> Result<String, Refusal> {
        if token.pid() != code::parent_pid() {
            return Err(Refusal::WrongProcess);
        }
        code::check_token(token, Expect::Cli, leaf)
    }

    pub(super) fn serve(quiet: bool) -> Answer {
        let config = match config() {
            Ok(c) => c,
            Err(answer) => return answer,
        };
        let Some(cli) = mach::registered_port() else {
            eprintln!("pk-keyread: no port to answer on; a family CLI spawns this");
            return Answer::Usage;
        };
        let mine = match ReceiveRight::new() {
            Ok(p) => p,
            Err(kr) => {
                eprintln!("pk-keyread: making a port failed ({kr:#x})");
                return Answer::Failed;
            }
        };
        if let Err(kr) = mach::announce(&cli, &mine) {
            eprintln!("pk-keyread: announcing to the caller failed ({kr:#x})");
            return Answer::Failed;
        }
        drop(cli);
        let (reply_to, token) = match mach::receive_request(&mine, REQUEST_WAIT_MS) {
            Ok(found) => found,
            Err(kr) => {
                eprintln!("pk-keyread: no request from the caller ({kr:#x})");
                return Answer::Failed;
            }
        };
        let identifier = match caller(&token, &config.leaf) {
            Ok(id) => id,
            Err(why) => return refused(reply_to, why),
        };
        let _off = if quiet {
            match SecKeychain::disable_user_interaction() {
                Ok(off) => Some(off),
                Err(e) => {
                    eprintln!("pk-keyread: turning the keychain's dialogs off: {e}");
                    return answer(reply_to, Answer::Failed);
                }
            }
        } else {
            None
        };
        read_and_send(&config, &service_for(&identifier), &token, reply_to)
    }

    fn read_and_send(config: &Config, service: &str, token: &Token, to: SendRight) -> Answer {
        let mut len = 0u32;
        let mut data: *mut c_void = std::ptr::null_mut();
        // SAFETY: the lengths are of the strings passed; on success `data`
        // holds `len` bytes this process frees with SecKeychainItemFreeContent.
        let status = unsafe {
            SecKeychainFindGenericPassword(
                config.keychain.as_CFTypeRef(),
                service.len() as u32,
                service.as_ptr(),
                KEY_ACCOUNT.len() as u32,
                KEY_ACCOUNT.as_ptr(),
                &mut len,
                &mut data,
                std::ptr::null_mut(),
            )
        };
        match status {
            0 => {}
            ITEM_NOT_FOUND => return answer(to, Answer::Absent),
            USER_CANCELED => return answer(to, Answer::Denied),
            s if NEEDS_PERSON.contains(&s) => return answer(to, Answer::NeedsPerson),
            s => {
                eprintln!("pk-keyread: reading the keychain failed ({s})");
                return answer(to, Answer::Failed);
            }
        }
        // Still the image that asked: a dialog may have taken minutes.
        let result = match caller(token, &config.leaf) {
            Err(why) => refused(to, why),
            // An empty item is no key, and the framework may give no buffer for it.
            Ok(_) if data.is_null() || len == 0 => {
                eprintln!("pk-keyread: the item is empty");
                answer(to, Answer::Failed)
            }
            Ok(_) => {
                // SAFETY: `data` is not null and holds `len` bytes, read before
                // they are zeroed.
                let bytes = unsafe { std::slice::from_raw_parts(data as *const u8, len as usize) };
                match mach::reply(to, Answer::Found, bytes) {
                    Ok(()) => Answer::Found,
                    Err(kr) => {
                        eprintln!("pk-keyread: answering the caller failed ({kr:#x})");
                        Answer::Failed
                    }
                }
            }
        };
        if !data.is_null() {
            // SAFETY: no reference to the bytes is left; they are zeroed, then
            // handed back to the framework that allocated them.
            unsafe {
                for i in 0..len as usize {
                    std::ptr::write_volatile((data as *mut u8).add(i), 0);
                }
                SecKeychainItemFreeContent(std::ptr::null_mut(), data);
            }
        }
        result
    }
}
