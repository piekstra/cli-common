//! `pk-keyread read` / `pk-keyread quiet`: hand the calling family CLI its
//! own vault key over its pipe. The crate docs have the checks; the
//! sequence is:
//!
//! 1. stdout must be a pipe or socket;
//! 2. the parent must pass [`code::check_parent`];
//! 3. stdin is read to its end: the parent closes it once it has checked
//!    this process, so nothing is read for a parent that has not;
//! 4. the parent must still be the same process;
//! 5. the item `piekstra.<identifier>` / `vault-key` is read (`quiet`: with
//!    the keychain's dialogs off), written to stdout, and its buffer zeroed.
//!
//! Diagnostics go to stderr and never carry the key. The exit status is an
//! [`Answer`].

use pk_keyread::Answer;

const USAGE: &str = "usage: pk-keyread read | quiet | --version\n\
    Spawned by a family CLI to read its own vault key; not for running by hand.";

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
        ["read"] => false,
        ["quiet"] => true,
        ["--version"] => {
            let build = if cfg!(feature = "test-keychain") {
                " (test-keychain build: reads only a test keychain)"
            } else {
                ""
            };
            println!("pk-keyread {}{build}", env!("CARGO_PKG_VERSION"));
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
    use std::fs::File;
    use std::io::{Read, Write};
    use std::mem::ManuallyDrop;
    use std::os::fd::FromRawFd;
    use std::os::unix::fs::FileTypeExt;

    use core_foundation::base::{CFTypeRef, TCFType};
    use pk_keyread::code::{self, Refusal};
    use pk_keyread::{service_for, Answer, KEY_ACCOUNT};
    use security_framework::os::macos::keychain::{SecKeychain, SecPreferencesDomain};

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
        let _ = SecPreferencesDomain::User;
        let (Some(path), Some(leaf)) = (
            std::env::var_os("PK_KEYREAD_TEST_KEYCHAIN"),
            std::env::var("PK_KEYREAD_TEST_LEAF").ok(),
        ) else {
            eprintln!("pk-keyread: a test-keychain build needs PK_KEYREAD_TEST_KEYCHAIN and PK_KEYREAD_TEST_LEAF");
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

    fn refused(why: Refusal) -> Answer {
        eprintln!("pk-keyread: refused: {why}");
        Answer::Refused
    }

    /// Fd 1, written without a buffer of std's in between, so the key's
    /// bytes are copied nowhere but the pipe.
    fn stdout() -> ManuallyDrop<File> {
        // SAFETY: fd 1 is open for the life of the process, and ManuallyDrop
        // keeps it from being closed here.
        ManuallyDrop::new(unsafe { File::from_raw_fd(1) })
    }

    pub(super) fn serve(quiet: bool) -> Answer {
        let piped = stdout()
            .metadata()
            .map(|m| m.file_type().is_fifo() || m.file_type().is_socket())
            .unwrap_or(false);
        if !piped {
            eprintln!("pk-keyread: refused: stdout is not a pipe");
            return Answer::Refused;
        }
        let config = match config() {
            Ok(c) => c,
            Err(answer) => return answer,
        };
        let (parent, identifier) = match code::check_parent(&config.leaf) {
            Ok(found) => found,
            Err(why) => return refused(why),
        };
        // The parent's go: the end of stdin.
        let mut sink = [0u8; 64];
        let mut stdin = std::io::stdin().lock();
        loop {
            match stdin.read(&mut sink) {
                Ok(0) => break,
                Ok(_) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        if code::parent_pid() != parent {
            return refused(Refusal::ParentChanged);
        }
        let _off = if quiet {
            match SecKeychain::disable_user_interaction() {
                Ok(off) => Some(off),
                Err(e) => {
                    eprintln!("pk-keyread: turning the keychain's dialogs off: {e}");
                    return Answer::Failed;
                }
            }
        } else {
            None
        };
        read_and_send(&config.keychain, &service_for(&identifier), parent)
    }

    fn read_and_send(keychain: &SecKeychain, service: &str, parent: i32) -> Answer {
        let mut len = 0u32;
        let mut data: *mut c_void = std::ptr::null_mut();
        // SAFETY: the lengths are of the strings passed; on success `data`
        // holds `len` bytes this process frees with SecKeychainItemFreeContent.
        let status = unsafe {
            SecKeychainFindGenericPassword(
                keychain.as_CFTypeRef(),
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
            ITEM_NOT_FOUND => return Answer::Absent,
            USER_CANCELED => return Answer::Denied,
            s if NEEDS_PERSON.contains(&s) => return Answer::NeedsPerson,
            s => {
                eprintln!("pk-keyread: reading the keychain failed ({s})");
                return Answer::Failed;
            }
        }
        let answer = if code::parent_pid() != parent {
            refused(Refusal::ParentChanged)
        } else {
            // SAFETY: `data` holds `len` bytes, read before they are zeroed.
            let bytes = unsafe { std::slice::from_raw_parts(data as *const u8, len as usize) };
            match stdout().write_all(bytes) {
                Ok(()) => Answer::Found,
                Err(e) => {
                    eprintln!("pk-keyread: writing to the pipe failed: {e}");
                    Answer::Failed
                }
            }
        };
        // SAFETY: no reference to the bytes is left; they are zeroed, then
        // handed back to the framework that allocated them.
        unsafe {
            for i in 0..len as usize {
                std::ptr::write_volatile((data as *mut u8).add(i), 0);
            }
            SecKeychainItemFreeContent(std::ptr::null_mut(), data);
        }
        answer
    }
}
