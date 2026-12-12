//! Names a CLI's vault uses for something other than a profile
//! (DESIGN.md §2.5).
//!
//! A vault entry's first part is a profile's storage name, or the name of
//! something the CLI or another crate keeps beside its profiles. Storage
//! names drawn since v0.53.0 hold a `.` and are never one of those. A profile
//! from before is stored under its own name, which can be one, and renaming
//! it does not change that. So no new profile takes such a name, and removing
//! a profile stored under one deletes only what is known to be its own.

use pk_cli_core::CliError;

use super::{ProfileName, StoredProfile};

/// Reserved in every CLI: `pk-cli-drive` keeps `drive/<its own profile>/…`.
const LIBRARY: [&str; 1] = ["drive"];

/// Whether the vault entry `entry` is one another crate of this library keeps
/// beside the CLI's profiles: `pk-cli-drive`'s `drive/<Drive profile>/client`
/// and `…/token`. It is never a profile's, even one stored as `drive`.
pub fn is_library_entry(entry: &str) -> bool {
    let mut parts = entry.split('/');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some("drive"), Some(profile), Some("client" | "token"), None) => {
            ProfileName::parse(profile).is_ok()
        }
        _ => false,
    }
}

/// Refuse `name` for a new profile when it is reserved, by the library or by
/// the CLI (`own`, [`ProfileHost::reserved_names`]): exit 2.
///
/// [`ProfileHost::reserved_names`]: super::command::ProfileHost::reserved_names
pub(super) fn refuse(name: &ProfileName, own: &[&str]) -> Result<(), CliError> {
    if !is_library(name.as_str()) && !own.contains(&name.as_str()) {
        return Ok(());
    }
    Err(CliError::Usage(format!(
        "`{name}` cannot be a profile's name: what this CLI keeps beside its profiles is stored \
         under it"
    ))
    .with_remedy("choose another name"))
}

/// Whether the library reserves `name` itself, so a CLI need not.
pub(super) fn is_library(name: &str) -> bool {
    LIBRARY.contains(&name)
}

/// Why a profile stored under a name the CLI reserved is not removed, and how
/// to do it by hand with what that leaves.
pub(super) fn not_told_apart(bin: &str, gone: &StoredProfile) -> CliError {
    let (name, storage) = (gone.name(), gone.storage());
    CliError::Other(format!(
        "profile `{name}` is stored as `{storage}`, under which {bin} also keeps what is no \
         profile's, and it cannot tell them apart; nothing was removed"
    ))
    .with_remedy(format!(
        "delete its sign-in with `{bin} auth logout --profile {name} --forget`, then its entry \
         from `profiles` in the config file; `{bin} profiles leftovers` then lists its browser \
         profile and files, if any are left. Any other vault entry it has under `{storage}/` is \
         not removed, and no command lists it"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_drive_s_own_entries_are_the_library_s() {
        for drives in ["drive/work/client", "drive/client/token"] {
            assert!(is_library_entry(drives), "{drives}");
        }
        for not in [
            "drive/session",
            "drive/token",
            "drive/upload/1",
            "drive/work/token/old",
            "drive/No Profile/token",
            "drive.00112233aabbccdd/work/token",
            "upload/work/token",
            "drive",
        ] {
            assert!(!is_library_entry(not), "{not}");
        }
    }
}
