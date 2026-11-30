//! The code-signature checks: the helper's of its parent, and a CLI's of the
//! helper it spawned.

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
/// `CS_VALID` and `CS_RUNTIME`, in the running process's status.
const CS_VALID: i64 = 0x1;
const CS_RUNTIME: i64 = 0x1_0000;
/// `TASK_AUDIT_TOKEN` and its size in `natural_t`s.
const TASK_AUDIT_TOKEN: u32 = 15;
const AUDIT_TOKEN_COUNT: u32 = 8;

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
    fn task_info(task: u32, flavor: u32, out: *mut u32, count: *mut u32) -> i32;
    fn mach_port_deallocate(task: u32, name: u32) -> i32;
    fn getppid() -> i32;
}

/// Why a process was not answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The helper was not started by a process that still runs.
    NoParent,
    /// The parent's audit token could not be read (a Mach status).
    Token(i32),
    /// macOS gave no code object for the process (an OSStatus).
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
    /// The parent exited while it was checked.
    ParentChanged,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NoParent => f.write_str("no parent process to answer"),
            Refusal::Token(kr) => write!(f, "the parent's audit token is unreadable (mach {kr})"),
            Refusal::Guest(st) => write!(f, "macOS has no code object for the process ({st})"),
            Refusal::Unsigned => f.write_str("the process is not signed"),
            Refusal::AdHoc => f.write_str("the process is signed ad hoc"),
            Refusal::NoRuntime => {
                f.write_str("the process is not signed with the hardened runtime")
            }
            Refusal::Invalid => f.write_str("the running code is not valid"),
            Refusal::Identifier(id) => write!(f, "the identifier {id:?} is not accepted"),
            Refusal::Requirement(st) => {
                write!(f, "the signature does not satisfy the requirement ({st})")
            }
            Refusal::ParentChanged => f.write_str("the parent process exited during the check"),
        }
    }
}

/// The helper's parent, as `(pid, identifier)`, when it passes: signed by
/// `leaf_sha1` with the hardened runtime and a family CLI's identifier.
///
/// The parent is named by its audit token, which holds the pid's version as
/// well as the pid, so the check is of that process and no other. The pid
/// is read before the token, and the parent is checked to be the same after
/// it: a process whose parent exits is moved to launchd, never back, so an
/// unchanged parent pid means the token is the parent's.
pub fn check_parent(leaf_sha1: &str) -> Result<(i32, String), Refusal> {
    let pid = parent_pid();
    if pid <= 1 {
        return Err(Refusal::NoParent);
    }
    let token = audit_token(pid)?;
    if parent_pid() != pid {
        return Err(Refusal::ParentChanged);
    }
    let token = CFData::from_buffer(&token);
    let mut attrs = GuestAttributes::new();
    attrs.set_audit_token(token.as_concrete_TypeRef());
    let code = SecCode::copy_guest_with_attribues(None, &attrs, Flags::NONE)
        .map_err(|e| Refusal::Guest(e.code()))?;
    let identifier = check_code(&code, None, leaf_sha1)?;
    Ok((pid, identifier))
}

/// The helper's parent pid now, to see it has not changed since the check.
pub fn parent_pid() -> i32 {
    // SAFETY: no arguments, no failure.
    unsafe { getppid() }
}

/// A child the caller spawned and has not yet waited for, which is
/// therefore the process `pid` names, when it is the helper: signed by
/// `leaf_sha1` with the hardened runtime and [`HELPER_IDENTIFIER`].
pub fn check_child(pid: u32, leaf_sha1: &str) -> Result<(), Refusal> {
    let pid = i32::try_from(pid).map_err(|_| Refusal::NoParent)?;
    let mut attrs = GuestAttributes::new();
    attrs.set_pid(pid);
    let code = SecCode::copy_guest_with_attribues(None, &attrs, Flags::NONE)
        .map_err(|e| Refusal::Guest(e.code()))?;
    check_code(&code, Some(HELPER_IDENTIFIER), leaf_sha1).map(drop)
}

/// The file at `path`, before it is installed: signed as `identifier` by
/// `leaf_sha1`, with the hardened runtime, every architecture valid. For
/// `self-update`, which installs a release build only when it passes.
pub fn check_file(path: &Path, identifier: &str, leaf_sha1: &str) -> Result<(), Refusal> {
    let url = CFURL::from_path(path, false).ok_or(Refusal::Unsigned)?;
    let code = SecStaticCode::from_path(&url, Flags::NONE).map_err(|e| Refusal::Guest(e.code()))?;
    let info = signing_information(code.as_CFTypeRef(), 0)?;
    let Some(found) = info.identifier else {
        return Err(Refusal::Unsigned);
    };
    if info.flags & ADHOC != 0 {
        return Err(Refusal::AdHoc);
    }
    // The code directory's runtime flag is the same bit as the process's.
    if info.flags & CS_RUNTIME == 0 {
        return Err(Refusal::NoRuntime);
    }
    if found != identifier {
        return Err(Refusal::Identifier(found));
    }
    let text =
        requirement(identifier, leaf_sha1).ok_or_else(|| Refusal::Identifier(identifier.into()))?;
    let req: SecRequirement = text
        .parse()
        .map_err(|e: security_framework::base::Error| Refusal::Requirement(e.code()))?;
    code.check_validity(
        Flags::STRICT_VALIDATE | Flags::CHECK_ALL_ARCHITECTURES,
        &req,
    )
    .map_err(|e| Refusal::Requirement(e.code()))
}

fn check_code(code: &SecCode, expected: Option<&str>, leaf_sha1: &str) -> Result<String, Refusal> {
    let info = signing_information(code.as_CFTypeRef(), DYNAMIC_INFORMATION)?;
    let Some(identifier) = info.identifier else {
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
    let accepted = match expected {
        Some(expected) => identifier == expected,
        None => valid_identifier(&identifier),
    };
    if !accepted {
        return Err(Refusal::Identifier(identifier));
    }
    let text = requirement(&identifier, leaf_sha1)
        .ok_or_else(|| Refusal::Identifier(identifier.clone()))?;
    let req: SecRequirement = text
        .parse()
        .map_err(|e: security_framework::base::Error| Refusal::Requirement(e.code()))?;
    // The running code, against its file and the requirement: the
    // identifier and flags above were only what decided which requirement.
    code.check_validity(Flags::NONE, &req)
        .map_err(|e| Refusal::Requirement(e.code()))?;
    Ok(identifier)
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

/// The audit token of the process `pid`, as the bytes of an
/// `audit_token_t`.
fn audit_token(pid: i32) -> Result<Vec<u8>, Refusal> {
    let mut name = 0u32;
    // SAFETY: `name` is written alone; the task port is this process's.
    let kr = unsafe { task_name_for_pid(mach_task_self_, pid, &mut name) };
    if kr != 0 {
        return Err(Refusal::Token(kr));
    }
    let mut token = [0u32; AUDIT_TOKEN_COUNT as usize];
    let mut count = AUDIT_TOKEN_COUNT;
    // SAFETY: `token` holds `count` natural_t's, as TASK_AUDIT_TOKEN writes.
    let kr = unsafe { task_info(name, TASK_AUDIT_TOKEN, token.as_mut_ptr(), &mut count) };
    // SAFETY: the name port was given to this process above.
    unsafe { mach_port_deallocate(mach_task_self_, name) };
    if kr != 0 || count != AUDIT_TOKEN_COUNT {
        return Err(Refusal::Token(kr));
    }
    Ok(token.iter().flat_map(|w| w.to_ne_bytes()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `cargo test` runs this binary ad hoc signed, and its parent is cargo,
    /// ad hoc signed too: neither passes, and nothing is read.
    #[test]
    fn an_ad_hoc_parent_is_refused() {
        let refusal = check_parent(crate::CALLER_LEAF_SHA1).unwrap_err();
        assert!(
            matches!(
                refusal,
                Refusal::AdHoc | Refusal::Unsigned | Refusal::NoRuntime
            ),
            "{refusal:?}"
        );
    }

    #[test]
    fn the_test_binary_is_no_release_build() {
        let me = std::env::current_exe().unwrap();
        let refusal = check_file(&me, "medrec", crate::CALLER_LEAF_SHA1).unwrap_err();
        assert!(matches!(refusal, Refusal::AdHoc), "{refusal:?}");
    }

    #[test]
    fn this_process_is_not_the_helper() {
        let me = std::process::id();
        let refusal = check_child(me, crate::CALLER_LEAF_SHA1).unwrap_err();
        assert!(
            matches!(refusal, Refusal::AdHoc | Refusal::NoRuntime),
            "{refusal:?}"
        );
    }
}
