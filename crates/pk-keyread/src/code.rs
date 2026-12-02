//! The code-signature checks, made on a process's audit token or on a file.
//!
//! A token names a pid and its pid version, which `exec` changes; macOS
//! finds no code for a token whose version is gone (`errSecCSNoSuchCode`).
//! The tokens checked are a Mach message's (`crate::mach`), as the sender
//! had it when it sent, and a suspended child's ([`token_of`]), which cannot
//! change until it runs.
//!
//! A Unix socket's peer token would not do: macOS gives the peer's token as
//! it is when asked, not as it was when the peer connected or listened.

use std::fmt;
use std::path::Path;

use core_foundation::base::{CFType, TCFType};
use core_foundation::data::CFData;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::CFURL;
use security_framework::os::macos::code_signing::{
    Flags, GuestAttributes, SecCode, SecRequirement, SecStaticCode,
};

use crate::{requirement, valid_identifier, HELPER_IDENTIFIER};

/// `kSecCSDynamicInformation`: the running process's status too.
const DYNAMIC_INFORMATION: u32 = 1 << 3;
/// `kSecCodeSignatureAdhoc`, in the static flags.
const ADHOC: i64 = 1 << 1;
/// `CS_VALID` and `CS_RUNTIME`, in the running process's status; the code
/// directory's runtime flag is the same bit.
const CS_VALID: i64 = 0x1;
const CS_RUNTIME: i64 = 0x1_0000;
/// `TASK_AUDIT_TOKEN` and its count of `natural_t` (mach/task_info.h).
const TASK_AUDIT_TOKEN: i32 = 15;
const TASK_AUDIT_TOKEN_COUNT: u32 = 8;

#[link(name = "Security", kind = "framework")]
extern "C" {
    static kSecCodeInfoIdentifier: CFStringRef;
    static kSecCodeInfoFlags: CFStringRef;
    static kSecCodeInfoStatus: CFStringRef;

    /// Takes a running code object where it names a static one
    /// (Security/SecCode.h).
    fn SecCodeCopySigningInformation(
        code: core_foundation::base::CFTypeRef,
        flags: u32,
        information: *mut CFDictionaryRef,
    ) -> i32;
}

extern "C" {
    static mach_task_self_: u32;
    fn task_name_for_pid(target: u32, pid: i32, name: *mut u32) -> i32;
    fn task_info(task: u32, flavor: i32, info: *mut u32, count: *mut u32) -> i32;
    fn mach_port_deallocate(task: u32, name: u32) -> i32;
    fn getppid() -> i32;
}

/// An `audit_token_t`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Token([u32; 8]);

impl Token {
    /// The pid it names.
    pub fn pid(&self) -> u32 {
        self.0[5]
    }

    pub(crate) fn from_words(words: [u32; 8]) -> Token {
        Token(words)
    }

    fn bytes(&self) -> Vec<u8> {
        self.0.iter().flat_map(|w| w.to_ne_bytes()).collect()
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Token(pid {}, version {})", self.0[5], self.0[7])
    }
}

/// What a checked process must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    /// A family CLI: any [`valid_identifier`].
    Cli,
    /// The helper: [`HELPER_IDENTIFIER`].
    Helper,
}

/// Why a process or file was not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// macOS gave no token for the process (a `kern_return_t`).
    Token(i32),
    /// The process is not the one it must be: not the helper's parent, or
    /// not the child the CLI spawned.
    WrongProcess,
    /// macOS has no code for the token, as after the process exec'd (an
    /// OSStatus).
    Guest(i32),
    Unsigned,
    AdHoc,
    /// Signed without the hardened runtime, so `DYLD_INSERT_LIBRARIES` could
    /// run another program's code inside it.
    NoRuntime,
    /// The running code is not marked valid.
    Invalid,
    /// The identifier is not a family CLI's (or, for the helper, not its).
    Identifier(String),
    /// The signature does not satisfy the requirement (an OSStatus).
    Requirement(i32),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::Token(e) => write!(f, "macOS gave no token for the process ({e})"),
            Refusal::WrongProcess => f.write_str("not the expected process"),
            Refusal::Guest(st) => write!(f, "macOS has no code for the process ({st})"),
            Refusal::Unsigned => f.write_str("not signed"),
            Refusal::AdHoc => f.write_str("signed ad hoc"),
            Refusal::NoRuntime => f.write_str("not signed with the hardened runtime"),
            Refusal::Invalid => f.write_str("the running code is not valid"),
            Refusal::Identifier(id) => write!(f, "the identifier {id:?} is not accepted"),
            Refusal::Requirement(st) => {
                write!(f, "the signature does not satisfy the requirement ({st})")
            }
        }
    }
}

/// The current audit token of process `pid`.
pub fn token_of(pid: u32) -> Result<Token, Refusal> {
    let pid = i32::try_from(pid).map_err(|_| Refusal::WrongProcess)?;
    let mut name = 0u32;
    let mut words = [0u32; 8];
    let mut count = TASK_AUDIT_TOKEN_COUNT;
    // SAFETY: `name` receives a send right this function releases; `words`
    // holds the `count` words `task_info` may write.
    unsafe {
        let task = mach_task_self_;
        let kr = task_name_for_pid(task, pid, &mut name);
        if kr != 0 {
            return Err(Refusal::Token(kr));
        }
        let kr = task_info(name, TASK_AUDIT_TOKEN, words.as_mut_ptr(), &mut count);
        mach_port_deallocate(task, name);
        if kr != 0 || count != TASK_AUDIT_TOKEN_COUNT {
            return Err(Refusal::Token(kr));
        }
    }
    let token = Token(words);
    if token.pid() != pid as u32 {
        return Err(Refusal::WrongProcess);
    }
    Ok(token)
}

/// This process's parent pid.
pub fn parent_pid() -> u32 {
    // SAFETY: no arguments, no failure.
    unsafe { getppid() as u32 }
}

/// The process `token` names, when it is still that image and is signed by
/// `leaf_sha1` with the hardened runtime and an identifier `expect` accepts:
/// that identifier.
pub fn check_token(token: &Token, expect: Expect, leaf_sha1: &str) -> Result<String, Refusal> {
    let data = CFData::from_buffer(&token.bytes());
    let mut attrs = GuestAttributes::new();
    attrs.set_audit_token(data.as_concrete_TypeRef());
    let code = SecCode::copy_guest_with_attribues(None, &attrs, Flags::NONE)
        .map_err(|e| Refusal::Guest(e.code()))?;
    let info = signing_information(code.as_CFTypeRef(), DYNAMIC_INFORMATION)?;
    let identifier = judge(&info, expect, leaf_sha1)?;
    let req = parsed(&identifier, leaf_sha1)?;
    code.check_validity(Flags::NONE, &req)
        .map_err(|e| Refusal::Requirement(e.code()))?;
    Ok(identifier)
}

/// The file at `path`, before it is installed: signed as `identifier` by
/// `leaf_sha1`, with the hardened runtime, every architecture valid. For
/// `self-update`, which installs a release build only when it passes.
pub fn check_file(path: &Path, identifier: &str, leaf_sha1: &str) -> Result<(), Refusal> {
    let url = CFURL::from_path(path, false).ok_or(Refusal::Unsigned)?;
    let code = SecStaticCode::from_path(&url, Flags::NONE).map_err(|e| Refusal::Guest(e.code()))?;
    let mut info = signing_information(code.as_CFTypeRef(), 0)?;
    // A file has no running status; its code directory carries the flag.
    info.status = CS_VALID | (info.flags & CS_RUNTIME);
    let found = judge(&info, Expect::Cli, leaf_sha1).or_else(|e| match e {
        Refusal::Identifier(id) if id == HELPER_IDENTIFIER => Ok(id),
        e => Err(e),
    })?;
    if found != identifier {
        return Err(Refusal::Identifier(found));
    }
    let req = parsed(identifier, leaf_sha1)?;
    code.check_validity(
        Flags::STRICT_VALIDATE | Flags::CHECK_ALL_ARCHITECTURES,
        &req,
    )
    .map_err(|e| Refusal::Requirement(e.code()))
}

/// The identifier, when the signature's flags and identifier pass. The
/// requirement check that follows is what proves them.
fn judge(info: &Information, expect: Expect, leaf_sha1: &str) -> Result<String, Refusal> {
    let Some(identifier) = info.identifier.clone() else {
        return Err(Refusal::Unsigned);
    };
    if info.flags & ADHOC != 0 {
        return Err(Refusal::AdHoc);
    }
    if info.status & CS_VALID == 0 {
        return Err(Refusal::Invalid);
    }
    if info.status & CS_RUNTIME == 0 {
        return Err(Refusal::NoRuntime);
    }
    let accepted = match expect {
        Expect::Helper => identifier == HELPER_IDENTIFIER,
        Expect::Cli => valid_identifier(&identifier),
    };
    if !accepted || requirement(&identifier, leaf_sha1).is_none() {
        return Err(Refusal::Identifier(identifier));
    }
    Ok(identifier)
}

fn parsed(identifier: &str, leaf_sha1: &str) -> Result<SecRequirement, Refusal> {
    let text =
        requirement(identifier, leaf_sha1).ok_or_else(|| Refusal::Identifier(identifier.into()))?;
    text.parse()
        .map_err(|e: security_framework::base::Error| Refusal::Requirement(e.code()))
}

struct Information {
    identifier: Option<String>,
    flags: i64,
    status: i64,
}

fn signing_information(
    code: core_foundation::base::CFTypeRef,
    flags: u32,
) -> Result<Information, Refusal> {
    let mut raw: CFDictionaryRef = std::ptr::null();
    // SAFETY: `code` outlives the call, and a status of 0 means `raw` holds a
    // dictionary this caller owns.
    let info: CFDictionary<CFString, CFType> = unsafe {
        let status = SecCodeCopySigningInformation(code, flags, &mut raw);
        if status != 0 || raw.is_null() {
            return Err(Refusal::Guest(status));
        }
        CFDictionary::wrap_under_create_rule(raw)
    };
    // SAFETY: each key is a constant of the framework linked above.
    let value = |key: CFStringRef| {
        let key = unsafe { CFString::wrap_under_get_rule(key) };
        info.find(&key).map(|found| found.clone())
    };
    let number = |v: Option<CFType>| {
        v.and_then(|v| v.downcast::<CFNumber>())
            .and_then(|v| v.to_i64())
            .unwrap_or(0)
    };
    // SAFETY: as above.
    let (identifier, flags, status) = unsafe {
        (
            value(kSecCodeInfoIdentifier)
                .and_then(|v| v.downcast::<CFString>())
                .map(|v| v.to_string()),
            number(value(kSecCodeInfoFlags)),
            number(value(kSecCodeInfoStatus)),
        )
    };
    Ok(Information {
        identifier,
        flags,
        status,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `cargo test` runs this binary ad hoc signed: it passes as neither a CLI
    /// nor the helper.
    /// `cargo test` runs this binary ad hoc signed: it passes as neither a CLI
    /// nor the helper.
    #[test]
    fn an_ad_hoc_process_is_refused() {
        let me = token_of(std::process::id()).unwrap();
        assert_eq!(me.pid(), std::process::id());
        for expect in [Expect::Cli, Expect::Helper] {
            let refusal = check_token(&me, expect, crate::CALLER_LEAF_SHA1).unwrap_err();
            assert!(
                matches!(refusal, Refusal::AdHoc | Refusal::NoRuntime),
                "{refusal:?}"
            );
        }
    }

    #[test]
    fn no_process_no_token() {
        assert!(token_of(0x7fff_fff0).is_err());
    }
    #[test]
    fn the_test_binary_is_no_release_build() {
        let me = std::env::current_exe().unwrap();
        let refusal = check_file(&me, "medrec", crate::CALLER_LEAF_SHA1).unwrap_err();
        assert!(matches!(refusal, Refusal::AdHoc), "{refusal:?}");
    }
}
