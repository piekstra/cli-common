//! The one program that holds the Keychain grant for every family CLI's
//! vault key, and the checks both sides of it make.
//!
//! A family CLI signed by a certificate with no Apple team ID needs a
//! `cdhash:` entry in its keychain item's partition list for every build,
//! so every release used to raise one dialog per CLI. `pk-keyread` is built
//! and granted once, and hands each release-signed CLI its own vault key:
//!
//! - **The channel.** Mach messages between the CLI and the helper it
//!   spawns ([`client::ask`], [`mach`]). Each message carries the audit
//!   token its sender had when it sent it, so each side checks the image
//!   that sent, which no later `exec` changes.
//! - **Who asks.** The helper's parent, whose request's token must pass
//!   [`code::check_token`]: signed by the leaf whose SHA-1 is
//!   [`CALLER_LEAF_SHA1`], with the hardened runtime, and an identifier that
//!   names a family CLI ([`valid_identifier`]).
//! - **What it gets.** Only the item [`service_for`] its identifier names, at
//!   [`KEY_ACCOUNT`]. A CLI cannot ask for another's.
//! - **Who answers.** The CLI checks the helper while it is suspended from
//!   its spawn, and every message from it, so a program put at the helper's
//!   path never runs and cannot hand a CLI a key of its choosing.
//!
//! `docs/keyread.md` has the threat model.

use std::path::{Path, PathBuf};

/// The keychain account a vault keeps its key in (`pk_cli_auth::vault`).
pub const KEY_ACCOUNT: &str = "vault-key";

/// The identifier the helper is signed with.
pub const HELPER_IDENTIFIER: &str = "pk-keyread";

/// The SHA-1 of the leaf certificate a caller, and the helper itself, must
/// be signed by: `pk-cli-release` (`signing/pk-cli-release.pem`), whose
/// private key exists only as a secret of cli-common's `release-signing`
/// environment, used by `.github/workflows/sign.yml`. Not `pk-cli-codesign`:
/// its key lets any process of the user sign silently (`docs/keyread.md`).
pub const CALLER_LEAF_SHA1: &str = "654788addb01b3654cac16128cc637b54504cd1c";

/// Where the helper is installed, under the user's home directory.
pub const HELPER_PATH_IN_HOME: &str = ".local/libexec/pk-keyread";

/// The helper's path for the user whose home is `home`.
pub fn helper_path(home: &Path) -> PathBuf {
    home.join(HELPER_PATH_IN_HOME)
}

/// What the helper answers: the first byte it sends, and its exit status.
/// Only [`Answer::Found`] is followed by anything: the key item's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Found,
    Usage,
    /// No such item.
    Absent,
    /// The item is there, and the helper may not read it without a dialog
    /// (`quiet`), or the keychain is locked.
    NeedsPerson,
    /// The caller did not pass the signature check, or is not the helper's
    /// parent. Nothing was read, or nothing was sent.
    Refused,
    /// The person declined the dialog.
    Denied,
    /// Any other keychain failure.
    Failed,
}

impl Answer {
    pub const fn code(self) -> i32 {
        match self {
            Answer::Found => 0,
            Answer::Usage => 2,
            Answer::Absent => 10,
            Answer::NeedsPerson => 11,
            Answer::Refused => 12,
            Answer::Denied => 13,
            Answer::Failed => 14,
        }
    }

    pub fn from_code(code: i32) -> Option<Answer> {
        [
            Answer::Found,
            Answer::Usage,
            Answer::Absent,
            Answer::NeedsPerson,
            Answer::Refused,
            Answer::Denied,
            Answer::Failed,
        ]
        .into_iter()
        .find(|a| a.code() == code)
    }
}

/// A family CLI's identifier: lowercase ASCII letters, digits and `-`,
/// starting with a letter, at most 64 bytes, and not the helper's own. It is
/// spliced into a code requirement and a keychain service, so nothing that
/// could quote or wildcard either gets through.
pub fn valid_identifier(id: &str) -> bool {
    id.len() <= 64
        && id != HELPER_IDENTIFIER
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// The keychain service of the CLI signed as `identifier`.
pub fn service_for(identifier: &str) -> String {
    format!("piekstra.{identifier}")
}

/// The code requirement for `identifier` signed by the leaf `leaf_sha1`.
/// `None` when either could break out of the requirement's quoting.
pub fn requirement(identifier: &str, leaf_sha1: &str) -> Option<String> {
    let hex = leaf_sha1.len() == 40 && leaf_sha1.chars().all(|c| c.is_ascii_hexdigit());
    let id_ok = valid_identifier(identifier) || identifier == HELPER_IDENTIFIER;
    (hex && id_ok).then(|| {
        format!(
            "identifier \"{identifier}\" and certificate leaf = H\"{}\"",
            leaf_sha1.to_ascii_lowercase()
        )
    })
}

#[cfg(target_os = "macos")]
pub mod client;
#[cfg(target_os = "macos")]
pub mod code;
#[cfg(target_os = "macos")]
pub mod mach;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_that_could_quote_or_wildcard_are_refused() {
        for ok in ["medrec", "ab", "xyz", "two-words", "a1"] {
            assert!(valid_identifier(ok), "{ok}");
        }
        for bad in [
            "",
            "pk-keyread",
            "Medrec",
            "1abc",
            "-x",
            "a\"b",
            "a b",
            "a.b",
            "a*",
            "piekstra.medrec",
            &"a".repeat(65),
        ] {
            assert!(!valid_identifier(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_requirement_pins_identifier_and_leaf() {
        assert_eq!(
            requirement("medrec", CALLER_LEAF_SHA1).unwrap(),
            "identifier \"medrec\" and certificate leaf = H\"654788addb01b3654cac16128cc637b54504cd1c\""
        );
        assert!(requirement(HELPER_IDENTIFIER, CALLER_LEAF_SHA1).is_some());
        assert!(requirement("a\" or anchor apple or identifier \"b", CALLER_LEAF_SHA1).is_none());
        assert!(requirement("medrec", "a79b\"").is_none());
        assert!(requirement("medrec", "").is_none());
    }

    #[test]
    fn a_cli_gets_only_its_own_service() {
        assert_eq!(service_for("medrec"), "piekstra.medrec");
    }

    #[test]
    fn answers_round_trip_through_exit_codes() {
        for a in [
            Answer::Found,
            Answer::Usage,
            Answer::Absent,
            Answer::NeedsPerson,
            Answer::Refused,
            Answer::Denied,
            Answer::Failed,
        ] {
            assert_eq!(Answer::from_code(a.code()), Some(a));
        }
        assert_eq!(Answer::from_code(1), None);
        assert_eq!(Answer::from_code(101), None);
    }

    #[test]
    fn the_helper_lives_under_home() {
        assert_eq!(
            helper_path(Path::new("/Users/x")),
            PathBuf::from("/Users/x/.local/libexec/pk-keyread")
        );
    }
}
