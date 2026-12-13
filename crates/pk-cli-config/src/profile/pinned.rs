//! The profile a long-running server was started with.

use std::sync::OnceLock;

use pk_cli_core::{CliError, Reason};

use super::{require, Profiles, StoredProfile};

/// The profile a server was started with was removed while it ran.
pub const PROFILE_REMOVED: Reason = Reason::Provider("profile_removed");

/// `<bin> mcp --profile <NAME>`: the one profile the server acts as, however long
/// it runs. A name can be given to another profile meanwhile, so it is the storage
/// name that is kept: a rename is followed, and a profile that was removed is
/// refused even where another now has its name.
///
/// Nothing here fails at the start: a client lists a server's tools before its
/// person has a profile, and each call says what is missing.
#[derive(Debug, Default)]
pub struct Pinned {
    given: Option<String>,
    profile: OnceLock<StoredProfile>,
}

impl Pinned {
    /// `given` is the CLI's `--profile`, and `load` its configured profiles. One
    /// that is not configured yet is pinned by the first call that finds it.
    pub fn at_start(
        given: Option<&str>,
        load: impl FnOnce() -> Result<Profiles, CliError>,
    ) -> Self {
        let pinned = Self {
            given: given.map(str::to_string),
            profile: OnceLock::new(),
        };
        if pinned.given.is_some() {
            if let Ok(configured) = load() {
                let _ = pinned.find(&configured, "");
            }
        }
        pinned
    }

    fn find(&self, configured: &Profiles, bin: &str) -> Result<StoredProfile, CliError> {
        let name = require(self.given.as_deref(), configured, bin)?;
        let found = configured.stored(&name)?;
        Ok(self.profile.get_or_init(|| found).clone())
    }

    /// The profile as it is in `configured`, under the name it has now, for a tool
    /// call that acts on the account. With none given, or one that is not
    /// configured, the error is [`require`]'s; one that was removed since is exit 1,
    /// reason [`PROFILE_REMOVED`].
    pub fn now(&self, configured: &Profiles, bin: &str) -> Result<StoredProfile, CliError> {
        let Some(pinned) = self.profile.get() else {
            return self.find(configured, bin);
        };
        match configured.holder(pinned) {
            Ok(name) => configured.stored(&name),
            Err(_) => Err(CliError::Other(format!(
                "profile `{}` was removed after this server started; nothing was done",
                pinned.name()
            ))
            .because(PROFILE_REMOVED)
            .with_remedy(format!(
                "start the server again with the profile it is to use: `{bin} mcp --profile <NAME>`"
            ))),
        }
    }

    /// The name the profile has in `configured`, for `Toolset::profile`; `None` when
    /// a call would fail.
    pub fn name(&self, configured: &Profiles) -> Option<String> {
        let name = match self.profile.get() {
            Some(pinned) => configured.holder(pinned).ok()?,
            None => require(self.given.as_deref(), configured, "").ok()?,
        };
        Some(name.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::super::ProfileName;
    use super::*;

    fn name(name: &str) -> ProfileName {
        ProfileName::parse(name).unwrap()
    }

    fn configured(names: &[&str]) -> Profiles {
        let mut profiles = Profiles::default();
        for n in names {
            profiles.add(name(n));
        }
        profiles
    }

    #[test]
    fn a_rename_is_followed_and_a_new_profile_of_the_old_name_is_not() {
        let mut profiles = configured(&["work", "home"]);
        let pinned = Pinned::at_start(Some("work"), || Ok(profiles.clone()));
        let storage = profiles.stored(&name("work")).unwrap().storage().clone();
        profiles.rename(&name("work"), &name("office")).unwrap();
        profiles.add(name("work"));
        let now = pinned.now(&profiles, "ex").unwrap();
        assert_eq!((now.name(), now.storage()), (&name("office"), &storage));
        assert_eq!(pinned.name(&profiles).as_deref(), Some("office"));

        profiles.remove(&name("office"));
        let gone = pinned.now(&profiles, "ex").unwrap_err();
        assert_eq!(
            (gone.exit_code(), gone.reason()),
            (1, Some(PROFILE_REMOVED))
        );
        assert!(gone.remedy().unwrap().contains("`ex mcp --profile <NAME>`"));
        assert_eq!(pinned.name(&profiles), None);
    }

    /// None is picked, and the server starts all the same.
    #[test]
    fn what_is_missing_at_the_start_is_said_by_each_call() {
        let one = configured(&["work"]);
        let none = Pinned::at_start(None, || panic!("no profile was named"));
        let e = none.now(&one, "ex").unwrap_err();
        assert_eq!(
            (e.exit_code(), e.reason()),
            (2, Some(Reason::ProfileRequired))
        );
        assert_eq!(none.name(&one), None);

        let early = Pinned::at_start(Some("later"), || Err(CliError::Other("no config".into())));
        let e = early.now(&one, "ex").unwrap_err();
        assert_eq!(
            (e.exit_code(), e.reason()),
            (2, Some(Reason::ProfileUnknown))
        );
        let mut both = configured(&["work", "later"]);
        assert_eq!(early.now(&both, "ex").unwrap().name(), &name("later"));
        // Pinned from here on.
        both.rename(&name("later"), &name("now")).unwrap();
        assert_eq!(early.now(&both, "ex").unwrap().name(), &name("now"));
    }
}
