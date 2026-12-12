//! The global `--profile <NAME>` flag.

use std::fmt;
use std::marker::PhantomData;

use clap::{Arg, ArgMatches, Command};
use pk_cli_core::CliError;

use super::{require, require_without_adopt, ProfileName, Profiles};

/// What `--profile`'s help says in one CLI. The default is right for a CLI
/// where every account command needs the flag and
/// `auth login --profile <NAME>` signs in:
///
/// ```ignore
/// pub struct Help;
/// impl FlagHelp for Help {
///     const ABOUT: &'static str = "The login this command signs in as. A command that reads \
///                                  records takes this or --files; there is no default.";
///     const SIGN_IN: &'static str = "auth login --browser --profile <NAME>";
/// }
/// // #[command(flatten)] profile: ProfileFlag<Help>,
/// // impl ProfileHost for Host { type Help = Help; … }
/// ```
///
/// [`ProfileHost::Help`](super::command::ProfileHost::Help) names the same
/// type, so `--help` and `profiles add` name one sign-in command.
pub trait FlagHelp {
    /// What the flag names, and which commands need it.
    const ABOUT: &'static str = "The profile (one account) this command acts on. Required by \
                                 every command that touches an account or its credentials; there \
                                 is no default.";
    /// The command that signs a profile in, without the binary's name, with
    /// `<NAME>` where the profile's name goes.
    const SIGN_IN: &'static str = "auth login --profile <NAME>";

    /// [`SIGN_IN`](FlagHelp::SIGN_IN) for `name`, for an answer or an error
    /// that has one.
    fn sign_in(name: &ProfileName) -> String {
        Self::SIGN_IN.replace("<NAME>", name.as_str())
    }
}

/// [`FlagHelp`]'s defaults.
pub struct DefaultHelp;
impl FlagHelp for DefaultHelp {}

/// The global `--profile <NAME>` flag, `#[command(flatten)]`ed into a CLI's
/// top-level arguments, with the help text `H` gives. It has no environment
/// variable and no default: a command that touches an account calls
/// [`ProfileFlag::require`]. [`ProfileArg`](super::ProfileArg) is the one
/// with the default help.
pub struct ProfileFlag<H = DefaultHelp> {
    pub profile: Option<String>,
    help: PhantomData<fn() -> H>,
}

impl<H> ProfileFlag<H> {
    pub fn new(profile: Option<String>) -> Self {
        Self {
            profile,
            help: PhantomData,
        }
    }

    /// The configured profile named by `--profile`; see [`require`].
    pub fn require(&self, configured: &Profiles, bin: &str) -> Result<ProfileName, CliError> {
        require(self.profile.as_deref(), configured, bin)
    }

    /// [`ProfileFlag::require`] for a CLI that had profiles from its first
    /// release; see [`require_without_adopt`].
    pub fn require_without_adopt(
        &self,
        configured: &Profiles,
        bin: &str,
    ) -> Result<ProfileName, CliError> {
        require_without_adopt(self.profile.as_deref(), configured, bin)
    }
}

impl<H> Default for ProfileFlag<H> {
    fn default() -> Self {
        Self::new(None)
    }
}

impl<H> Clone for ProfileFlag<H> {
    fn clone(&self) -> Self {
        Self::new(self.profile.clone())
    }
}

impl<H> fmt::Debug for ProfileFlag<H> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProfileFlag")
            .field("profile", &self.profile)
            .finish()
    }
}

impl<H: FlagHelp> clap::Args for ProfileFlag<H> {
    fn augment_args(cmd: Command) -> Command {
        cmd.arg(
            Arg::new("profile")
                .long("profile")
                .global(true)
                .value_name("NAME")
                .help(format!(
                    "{} `profiles list` names them; `{}` signs one in.",
                    H::ABOUT,
                    H::SIGN_IN
                )),
        )
    }
    fn augment_args_for_update(cmd: Command) -> Command {
        Self::augment_args(cmd)
    }
}

impl<H> clap::FromArgMatches for ProfileFlag<H> {
    fn from_arg_matches(matches: &ArgMatches) -> Result<Self, clap::Error> {
        Self::from_arg_matches_mut(&mut matches.clone())
    }
    fn from_arg_matches_mut(matches: &mut ArgMatches) -> Result<Self, clap::Error> {
        Ok(Self::new(matches.remove_one::<String>("profile")))
    }
    fn update_from_arg_matches(&mut self, matches: &ArgMatches) -> Result<(), clap::Error> {
        if let Some(given) = matches.get_one::<String>("profile") {
            self.profile = Some(given.clone());
        }
        Ok(())
    }
}
