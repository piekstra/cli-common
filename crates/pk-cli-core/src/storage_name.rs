//! The name what a CLI keeps for a profile is stored under.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};

use crate::CliError;

/// The longest storage name.
pub const MAX_LEN: usize = 64;

/// What a profile's vault entries, browser profile and any index are keyed
/// by (DESIGN.md §2.5). It stays the same when the profile is renamed, and
/// no two profiles ever get the same one, so it is not the profile's name
/// and has no conversion from one: `pk_cli_config`'s `Profiles::stored`
/// gives a configured profile's.
///
/// 1 to [`MAX_LEN`] ASCII letters, digits, `-`, `_` or `.`, starting with a
/// letter or a digit.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct StorageName(String);

impl StorageName {
    /// A storage name read back from where it was kept (an index, a vault
    /// entry's prefix, a command line), or a test's. Never a profile's name:
    /// after a rename that can be another profile's storage name.
    pub fn parse(name: &str) -> Result<Self, CliError> {
        let ok = name.len() <= MAX_LEN
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            && name
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphanumeric());
        if ok {
            Ok(Self(name.to_string()))
        } else {
            Err(CliError::Usage(format!(
                "`{}` is not a storage name: 1 to {MAX_LEN} ASCII letters, digits, `-`, `_` or \
                 `.`, starting with a letter or a digit",
                name.escape_debug()
            )))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The vault entry `entry` of this profile: `<storage name>/<entry>`.
    pub fn entry(&self, entry: &str) -> String {
        format!("{}/{entry}", self.0)
    }
}

impl fmt::Display for StorageName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for StorageName {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let name = String::deserialize(d)?;
        StorageName::parse(&name).map_err(|e| serde::de::Error::custom(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_storage_name_is_checked_never_rewritten() {
        for ok in [
            "adult1",
            "adult1.7f3a",
            "Member-A",
            "a_b",
            &"x".repeat(MAX_LEN),
        ] {
            assert_eq!(StorageName::parse(ok).unwrap().as_str(), ok);
        }
        for bad in [
            "",
            ".a",
            "-a",
            "../x",
            "a/b",
            "a b",
            "a+b",
            "é",
            &"x".repeat(MAX_LEN + 1),
        ] {
            assert_eq!(StorageName::parse(bad).unwrap_err().exit_code(), 2, "{bad}");
        }
        let name = StorageName::parse("adult1.7f3a").unwrap();
        assert_eq!(name.entry("session"), "adult1.7f3a/session");
        let json = serde_json::to_string(&name).unwrap();
        assert_eq!(serde_json::from_str::<StorageName>(&json).unwrap(), name);
        assert!(serde_json::from_str::<StorageName>(r#""a/b""#).is_err());
    }
}
