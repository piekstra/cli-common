//! Profiles: every account a CLI acts on is a named profile, and every
//! command that touches an account or its credentials names one.
//!
//! The family rule (DESIGN.md §2.5, 2026-12-11): there is no default
//! profile, no "current" profile, and no environment variable or config
//! value that picks one. A command that uses an account takes
//! `--profile <NAME>` ([`ProfileArg`]) and calls [`require`]; without the
//! flag it fails at once with a usage error (exit 2) that lists the
//! configured names and says how to pass one. A lone profile is never picked
//! for the caller. Commands that touch no account (`--help`, `--version`,
//! `info`, `profiles list`, `self-update`, `completions`) never ask.
//!
//! The configured profiles are [`Profiles`], a field of the CLI's own config
//! (`#[serde(default)] profiles: Profiles`), each with an object of
//! settings the CLI shapes. The `profiles` subcommand ([`command`]) lists,
//! adds, renames and removes them, and adopts a sign-in kept from before
//! profiles as a named one. `profiles list --json` is [`ProfileList`]
//! (`profile-list/v1`). Names are the owner's own (`adult1`) and stay in
//! local config; a CLI keys what it keeps for a login by the name (a vault
//! entry `<profile>/…`, a browser profile `Launch::profile_name`).

pub mod command;

use std::collections::BTreeMap;
use std::fmt;

use pk_cli_core::CliError;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

/// The longest profile name.
pub const MAX_LEN: usize = 32;

/// The setting that marks a profile as the owner of a sign-in kept from
/// before profiles, and holds where that credential is stored. A CLI's own
/// settings never use this name.
pub const LEGACY_KEY: &str = "legacy_credential";

/// A profile's name: 1 to [`MAX_LEN`] lowercase ASCII letters, digits, `-`
/// or `_`, starting with a letter or a digit. Lowercase only, so two names
/// never differ by case alone where a file system or a keychain folds it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct ProfileName(String);

impl ProfileName {
    /// Check `name`; anything else is exit 2, quoting it.
    pub fn parse(name: &str) -> Result<Self, CliError> {
        let ok = !name.is_empty()
            && name.len() <= MAX_LEN
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
            && name
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        if ok {
            Ok(Self(name.to_string()))
        } else {
            Err(CliError::Usage(format!(
                "`{}` is not a profile name: use 1 to {MAX_LEN} lowercase letters, digits, \
                 `-` or `_`, starting with a letter or a digit",
                name.escape_debug()
            )))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProfileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ProfileName {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let name = String::deserialize(d)?;
        ProfileName::parse(&name).map_err(|e| serde::de::Error::custom(e.to_string()))
    }
}

/// The global `--profile <NAME>` flag, `#[command(flatten)]`ed into a CLI's
/// top-level arguments. It has no environment variable and no default: a
/// command that touches an account calls [`ProfileArg::require`].
#[derive(clap::Args, Debug, Default, Clone)]
pub struct ProfileArg {
    /// The profile (one account) this command acts on. Required by every
    /// command that touches an account or its credentials; there is no
    /// default. `profiles list` names them.
    #[arg(long, global = true, value_name = "NAME")]
    pub profile: Option<String>,
}

impl ProfileArg {
    /// The configured profile named by `--profile`; see [`require`].
    pub fn require(&self, configured: &Profiles, bin: &str) -> Result<ProfileName, CliError> {
        require(self.profile.as_deref(), configured, bin)
    }
}

/// The configured profiles, name to the CLI's settings for it. Serialised as
/// an object, `{"adult1": {}, "adult2": {"org": "…"}}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Profiles(BTreeMap<ProfileName, Map<String, Value>>);

impl Profiles {
    pub fn new() -> Self {
        Self::default()
    }

    /// The names, sorted.
    pub fn names(&self) -> impl Iterator<Item = &ProfileName> {
        self.0.keys()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, name: &ProfileName) -> bool {
        self.0.contains_key(name)
    }

    /// Add `name` with no settings. `false` when it was there already, its
    /// settings kept.
    pub fn add(&mut self, name: ProfileName) -> bool {
        if self.0.contains_key(&name) {
            return false;
        }
        self.0.insert(name, Map::new());
        true
    }

    /// Remove `name` and its settings. `false` when it was not there. What
    /// the CLI keeps for the login (its sign-ins, its browser profile) is the
    /// CLI's to remove, before this.
    pub fn remove(&mut self, name: &ProfileName) -> bool {
        self.0.remove(name).is_some()
    }

    /// Rename `from` to `to`, keeping its settings. `from` must be
    /// configured and `to` must not be. What the CLI keeps under the name
    /// (vault entries, a browser profile) is the CLI's to move, before this;
    /// [`command::ProfileHost::rename_data`] is where it does.
    pub fn rename(&mut self, from: &ProfileName, to: &ProfileName) -> Result<(), CliError> {
        if self.0.contains_key(to) {
            return Err(CliError::Usage(format!("profile `{to}` exists already")));
        }
        let Some(settings) = self.0.remove(from) else {
            return Err(unknown(from, self));
        };
        self.0.insert(to.clone(), settings);
        Ok(())
    }

    /// Add `name` as the owner of the sign-in this CLI kept before it had
    /// profiles, stored under `legacy` (the keychain account or vault entry
    /// it has always used). The credential is not moved or renamed, so its
    /// keychain grant carries over with no new Always Allow; the CLI reads
    /// [`Profiles::legacy_credential`] to find it. Only one profile may own
    /// it. `false` when `name` exists already.
    pub fn adopt_legacy(&mut self, name: ProfileName, legacy: &str) -> Result<bool, CliError> {
        if let Some(owner) = self.legacy_owner() {
            if owner != &name {
                return Err(CliError::Usage(format!(
                    "the sign-in kept from before profiles is profile `{owner}` already"
                )));
            }
            return Ok(false);
        }
        if self.0.contains_key(&name) {
            return Err(CliError::Usage(format!(
                "profile `{name}` exists already; adopt the earlier sign-in under a new name"
            )));
        }
        let mut settings = Map::new();
        settings.insert(LEGACY_KEY.into(), Value::String(legacy.to_string()));
        self.0.insert(name, settings);
        Ok(true)
    }

    /// Where `name`'s credential is kept when it is the sign-in adopted by
    /// [`Profiles::adopt_legacy`]; `None` for a profile signed in since,
    /// whose credential the CLI keys by its name.
    pub fn legacy_credential(&self, name: &ProfileName) -> Option<&str> {
        self.0.get(name)?.get(LEGACY_KEY)?.as_str()
    }

    /// `name`'s whole entry as stored, the adopted-credential pointer
    /// included: what `profiles rename|remove` compare to see whether the
    /// profile changed while they worked outside the lock.
    fn entry(&self, name: &ProfileName) -> Option<&Map<String, Value>> {
        self.0.get(name)
    }

    /// The profile that adopted the earlier sign-in, if one did.
    pub fn legacy_owner(&self) -> Option<&ProfileName> {
        self.0
            .iter()
            .find(|(_, settings)| settings.contains_key(LEGACY_KEY))
            .map(|(name, _)| name)
    }

    /// `name`'s settings as `T`; `T::default()` when it has none. Settings
    /// that do not read as `T` are an error naming the profile. The
    /// adopted-credential pointer ([`LEGACY_KEY`]) is not part of them: it is
    /// left out here, so a `T` with `deny_unknown_fields` reads.
    pub fn settings<T: DeserializeOwned + Default>(
        &self,
        name: &ProfileName,
    ) -> Result<T, CliError> {
        let mut map = self.0.get(name).cloned().unwrap_or_default();
        map.remove(LEGACY_KEY);
        if map.is_empty() {
            return Ok(T::default());
        }
        serde_json::from_value(Value::Object(map)).map_err(|e| {
            CliError::Other(format!("the settings of profile `{name}` do not read: {e}"))
        })
    }

    /// Replace `name`'s settings; the profile must be configured. The
    /// adopted-credential pointer is kept whatever `settings` holds.
    pub fn set_settings<T: Serialize>(
        &mut self,
        name: &ProfileName,
        settings: &T,
    ) -> Result<(), CliError> {
        let Some(slot) = self.0.get_mut(name) else {
            return Err(unknown(name, self));
        };
        match serde_json::to_value(settings) {
            Ok(Value::Object(mut map)) => {
                // The adopted-credential pointer is the library's, not the
                // CLI's: it survives a CLI writing its own settings, and a
                // CLI cannot set it this way.
                map.remove(LEGACY_KEY);
                if let Some(pointer) = slot.get(LEGACY_KEY).cloned() {
                    map.insert(LEGACY_KEY.into(), pointer);
                }
                *slot = map;
                Ok(())
            }
            Ok(_) => Err(CliError::Other(
                "profile settings must serialise as a JSON object".into(),
            )),
            Err(e) => Err(CliError::Other(format!("encoding profile settings: {e}"))),
        }
    }

    /// The `profiles list --json` document.
    pub fn list(&self) -> ProfileList {
        ProfileList {
            schema: ProfileList::SCHEMA.to_string(),
            profiles: self
                .names()
                .map(|name| ProfileEntry {
                    name: name.to_string(),
                })
                .collect(),
        }
    }

    fn joined(&self) -> String {
        self.names()
            .map(ProfileName::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The profile a command runs as: `given` (the CLI's `--profile`), which
/// must name a configured profile. There is no fallback of any kind: no
/// environment variable, no config value, and a lone profile is never
/// picked. Missing (or empty) is exit 2 saying the command needs
/// `--profile <NAME>`, listing the configured names, or, with none, naming
/// `<bin> profiles add <NAME>` and `<bin> profiles adopt <NAME>`; malformed or unknown is exit 2 too.
pub fn require(
    given: Option<&str>,
    configured: &Profiles,
    bin: &str,
) -> Result<ProfileName, CliError> {
    let Some(raw) = given.filter(|g| !g.is_empty()) else {
        return Err(missing(configured, bin));
    };
    let name = ProfileName::parse(raw)?;
    if !configured.contains(&name) {
        let mut remedy = format!("add it with `{bin} profiles add {name}`");
        if configured.is_empty() {
            remedy.push_str(&adopt_hint(bin, name.as_str()));
        }
        return Err(unknown(&name, configured).with_remedy(remedy));
    }
    Ok(name)
}

/// How to get a first profile. Right after an upgrade there is none, and the
/// sign-in from before profiles is still there: `profiles add` alone would
/// leave it, and whatever the CLI keeps with it, behind unused.
fn first_profile(bin: &str) -> String {
    format!(
        "add one with `{bin} profiles add <NAME>`{}",
        adopt_hint(bin, "<NAME>")
    )
}

fn adopt_hint(bin: &str, name: &str) -> String {
    format!(
        ", or, if {bin} was signed in before it had profiles, keep that sign-in with \
         `{bin} profiles adopt {name}`"
    )
}

fn missing(configured: &Profiles, bin: &str) -> CliError {
    let base = "this command acts on an account and needs `--profile <NAME>`; \
                there is no default profile";
    if configured.is_empty() {
        CliError::Usage(format!("{base}; no profile is configured")).with_remedy(first_profile(bin))
    } else {
        CliError::Usage(format!("{base}; profiles: {}", configured.joined()))
            .with_remedy(format!("pass one, e.g. `{bin} --profile <NAME> …`"))
    }
}

/// [`require`], for a CLI that used to read `env_var` (`<PREFIX>_PROFILE`)
/// as a fallback. The variable is no longer read: when it is set and
/// `--profile` is not, this fails with exit 2 naming the variable and the
/// flag to pass instead, so a script that relied on it learns why at once
/// rather than acting on nothing.
#[deprecated(
    since = "0.48.0",
    note = "a profile comes from --profile only; call `require` (or `ProfileArg::require`)"
)]
pub fn resolve(
    given: Option<&str>,
    env_var: &str,
    configured: &Profiles,
    bin: &str,
) -> Result<ProfileName, CliError> {
    let from_env = std::env::var(env_var).ok().filter(|v| !v.is_empty());
    #[allow(deprecated)]
    resolve_from(given, from_env.as_deref(), env_var, configured, bin)
}

/// [`resolve`] with the environment's value passed in, for a test.
#[deprecated(
    since = "0.48.0",
    note = "a profile comes from --profile only; call `require`"
)]
pub fn resolve_from(
    given: Option<&str>,
    from_env: Option<&str>,
    env_var: &str,
    configured: &Profiles,
    bin: &str,
) -> Result<ProfileName, CliError> {
    match (given.filter(|g| !g.is_empty()), from_env) {
        (None, Some(value)) => Err(CliError::Usage(format!(
            "{env_var} is no longer read: a profile is named on the command line only"
        ))
        .with_remedy(format!("pass `--profile {}` instead", value.escape_debug()))),
        (given, _) => require(given, configured, bin),
    }
}

fn unknown(name: &ProfileName, configured: &Profiles) -> CliError {
    if configured.is_empty() {
        CliError::Usage(format!("no profile `{name}`; no profile is configured"))
    } else {
        CliError::Usage(format!(
            "no profile `{name}`; configured: {}",
            configured.joined()
        ))
    }
}

/// `profiles list --json`. Fields are added within `/v1` only as optional
/// ones.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProfileList {
    pub schema: String,
    /// Sorted by name.
    pub profiles: Vec<ProfileEntry>,
}

impl ProfileList {
    pub const SCHEMA: &'static str = "profile-list/v1";
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProfileEntry {
    pub name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(s: &str) -> ProfileName {
        ProfileName::parse(s).unwrap()
    }

    fn two() -> Profiles {
        let mut p = Profiles::new();
        p.add(name("adult2"));
        p.add(name("adult1"));
        p
    }

    #[test]
    fn names_are_lowercase_letters_digits_dash_and_underscore() {
        for ok in [
            "adult1",
            "a",
            "1st",
            "kid_one",
            "kid-one",
            &"x".repeat(MAX_LEN),
        ] {
            assert!(ProfileName::parse(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "Adult1",
            "adult 1",
            "a/b",
            "a%2Fb",
            "-a",
            "_a",
            "é",
            &"x".repeat(MAX_LEN + 1),
        ] {
            let err = ProfileName::parse(bad).unwrap_err();
            assert_eq!(err.exit_code(), 2, "{bad}");
        }
    }

    #[test]
    fn a_missing_profile_is_exit_2_and_lists_the_configured_ones() {
        for given in [None, Some("")] {
            let err = require(given, &two(), "ex").unwrap_err();
            assert_eq!(err.exit_code(), 2);
            let text = err.to_string();
            assert!(text.contains("--profile <NAME>"), "{text}");
            assert!(text.contains("no default profile"), "{text}");
            assert!(text.contains("profiles: adult1, adult2"), "{text}");
            assert_eq!(err.remedy(), Some("pass one, e.g. `ex --profile <NAME> …`"));
        }
    }

    #[test]
    fn a_lone_profile_is_never_picked() {
        let mut one = Profiles::new();
        one.add(name("adult1"));
        let err = require(None, &one, "ex").unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("profiles: adult1"), "{err}");
    }

    #[test]
    fn with_none_configured_the_remedy_is_profiles_add() {
        let err = require(None, &Profiles::new(), "ex").unwrap_err();
        assert_eq!(err.exit_code(), 2);
        let remedy = err.remedy().unwrap();
        assert!(remedy.contains("`ex profiles add <NAME>`"), "{remedy}");
        assert!(remedy.contains("`ex profiles adopt <NAME>`"), "{remedy}");
        // A named profile on a CLI that has none: the same choice. Once one
        // exists, an unknown name is only added.
        let err = require(Some("owner1"), &Profiles::new(), "ex").unwrap_err();
        let remedy = err.remedy().unwrap();
        assert!(remedy.contains("`ex profiles adopt owner1`"), "{remedy}");
        let mut one = Profiles::new();
        one.add(ProfileName::parse("owner1").unwrap());
        let err = require(Some("owner2"), &one, "ex").unwrap_err();
        assert_eq!(err.remedy(), Some("add it with `ex profiles add owner2`"));
    }

    #[test]
    fn the_flag_must_name_a_configured_profile() {
        let p = two();
        assert_eq!(require(Some("adult1"), &p, "ex").unwrap(), name("adult1"));
        let err = require(Some("adult3"), &p, "ex").unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(
            err.to_string()
                .contains("no profile `adult3`; configured: adult1, adult2"),
            "{err}"
        );
        let err = require(Some("Adult1"), &p, "ex").unwrap_err();
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    #[allow(deprecated)]
    fn the_old_environment_variable_is_refused_by_name_and_never_used() {
        let p = two();
        let err = resolve_from(None, Some("adult2"), "EX_PROFILE", &p, "ex").unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(
            err.to_string().contains("EX_PROFILE is no longer read"),
            "{err}"
        );
        assert_eq!(err.remedy(), Some("pass `--profile adult2` instead"));
        assert_eq!(
            resolve_from(Some("adult1"), Some("adult2"), "EX_PROFILE", &p, "ex").unwrap(),
            name("adult1")
        );
        assert!(resolve_from(None, None, "EX_PROFILE", &p, "ex").is_err());
    }

    #[test]
    fn the_flag_parses_globally_and_has_no_environment_fallback() {
        use clap::Parser;
        #[derive(Parser)]
        struct Probe {
            #[command(flatten)]
            profile: ProfileArg,
            #[command(subcommand)]
            cmd: Sub,
        }
        #[derive(clap::Subcommand)]
        enum Sub {
            Go,
        }
        let probe = Probe::try_parse_from(["ex", "go", "--profile", "adult1"]).unwrap();
        assert!(matches!(probe.cmd, Sub::Go));
        assert_eq!(probe.profile.require(&two(), "ex").unwrap(), name("adult1"));
        let probe = Probe::try_parse_from(["ex", "go"]).unwrap();
        assert!(probe.profile.profile.is_none());
    }

    #[test]
    fn rename_keeps_settings_and_refuses_clashes() {
        let mut p = two();
        p.set_settings(&name("adult2"), &serde_json::json!({"org": "o"}))
            .unwrap();
        p.rename(&name("adult2"), &name("parent")).unwrap();
        assert_eq!(
            p.names().map(ProfileName::as_str).collect::<Vec<_>>(),
            ["adult1", "parent"]
        );
        let back: serde_json::Value = p.settings(&name("parent")).unwrap();
        assert_eq!(back, serde_json::json!({"org": "o"}));
        assert_eq!(
            p.rename(&name("adult1"), &name("parent"))
                .unwrap_err()
                .exit_code(),
            2
        );
        assert_eq!(
            p.rename(&name("nobody"), &name("x"))
                .unwrap_err()
                .exit_code(),
            2
        );
    }

    #[test]
    fn the_earlier_sign_in_is_adopted_once_and_found_by_name() {
        let mut p = two();
        assert!(p.adopt_legacy(name("adult1"), "token").is_err());
        assert!(p.adopt_legacy(name("owner1"), "token").unwrap());
        assert!(!p.adopt_legacy(name("owner1"), "token").unwrap());
        assert!(p.adopt_legacy(name("other"), "token").is_err());
        assert_eq!(p.legacy_credential(&name("owner1")), Some("token"));
        assert_eq!(p.legacy_credential(&name("adult1")), None);
        assert_eq!(p.legacy_owner(), Some(&name("owner1")));
        #[derive(Serialize, Deserialize, Default, PartialEq, Debug)]
        #[serde(deny_unknown_fields)]
        struct Strict {
            org: Option<String>,
        }
        p.set_settings(
            &name("owner1"),
            &Strict {
                org: Some("o".into()),
            },
        )
        .unwrap();
        assert_eq!(p.legacy_credential(&name("owner1")), Some("token"));
        assert_eq!(
            p.settings::<Strict>(&name("owner1"))
                .unwrap()
                .org
                .as_deref(),
            Some("o")
        );
        p.set_settings(
            &name("owner1"),
            &serde_json::json!({ LEGACY_KEY: "elsewhere" }),
        )
        .unwrap();
        assert_eq!(p.legacy_credential(&name("owner1")), Some("token"));
        p.rename(&name("owner1"), &name("owner")).unwrap();
        assert_eq!(p.legacy_credential(&name("owner")), Some("token"));
    }

    #[test]
    fn profiles_keep_settings_and_serialise_as_an_object() {
        #[derive(Serialize, Deserialize, Default, PartialEq, Debug)]
        struct Settings {
            org: Option<String>,
        }
        let mut p = two();
        assert!(!p.add(name("adult1")));
        p.set_settings(
            &name("adult2"),
            &Settings {
                org: Some("o-1".into()),
            },
        )
        .unwrap();
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(json, r#"{"adult1":{},"adult2":{"org":"o-1"}}"#);
        let back: Profiles = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back.settings::<Settings>(&name("adult2"))
                .unwrap()
                .org
                .as_deref(),
            Some("o-1")
        );
        assert_eq!(
            back.settings::<Settings>(&name("adult1")).unwrap(),
            Settings::default()
        );
        assert!(serde_json::from_str::<Profiles>(r#"{"Bad":{}}"#).is_err());
        assert!(p.remove(&name("adult1")) && !p.remove(&name("adult1")));
        assert!(p
            .set_settings(&name("adult1"), &Settings::default())
            .is_err());
    }

    #[test]
    fn the_list_document_is_fixed() {
        let json = serde_json::to_value(two().list()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "schema": "profile-list/v1",
                "profiles": [{"name": "adult1"}, {"name": "adult2"}]
            })
        );
        let empty = serde_json::to_value(Profiles::new().list()).unwrap();
        assert_eq!(
            empty,
            serde_json::json!({"schema": "profile-list/v1", "profiles": []})
        );
    }
}
