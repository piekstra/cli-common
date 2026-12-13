//! The Drive commands a CLI mounts ([`DriveCommand`]) and the context they
//! run in ([`DriveCli`]): profiles, sign-in, status, logout, `about`.
//!
//! A CLI with no `--profile` of its own mounts [`DriveArgs`]
//! (`<bin> drive --profile <NAME> login`). One whose global `--profile`
//! means something else (medrec's records folders) mounts [`DriveCommand`]
//! and passes the Drive profile it resolved to [`DriveCli::run`].

use std::cell::RefCell;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use clap::{Args, Subcommand, ValueEnum};
use pk_cli_auth::oauth::{self, AuthorizationCodeFlow, OAuthClient, TokenSet};
use pk_cli_auth::refresh_lock::RefreshLock;
use pk_cli_auth::sign_out::SignOut;
use pk_cli_auth::vault::Vault;
use pk_cli_auth::{AuthLogin, AuthMethod, AuthStatus};
use pk_cli_config::profile::ProfileName;
use pk_cli_core::{block_on, confirm, output, CliError, Reason};
use serde_json::{json, Value};

use super::account::{now, of_account, token_account, Account, FixedToken};
use super::api::{Api, Retry};
use super::client::{id_hint, DesktopClient, StoredClient};
use super::drive::{Drive, DriveSpec};
use super::endpoints::Endpoints;
use super::profiles::{client_entry, token_entry, DriveProfile, ProfileStore};

/// A Drive scope a profile asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Scope {
    /// `drive.file`: only the files a client of this Cloud project created
    /// or the person opened with one; every client of the project sees
    /// them. Not a restricted scope.
    File,
    /// `drive.readonly`: read every file (restricted).
    Readonly,
    /// `drive`: read and write every file (restricted).
    Full,
}

impl Scope {
    pub fn url(self) -> &'static str {
        match self {
            Scope::File => "https://www.googleapis.com/auth/drive.file",
            Scope::Readonly => "https://www.googleapis.com/auth/drive.readonly",
            Scope::Full => "https://www.googleapis.com/auth/drive",
        }
    }

    /// `drive.file` for its URL; any other URL as given.
    pub fn short(url: &str) -> &str {
        url.strip_prefix("https://www.googleapis.com/auth/")
            .unwrap_or(url)
    }
}

/// The Drive commands with their own `--profile`, for a CLI that has none.
#[derive(Args, Debug, Clone)]
pub struct DriveArgs {
    /// The Drive profile: one Google account. Required; there is no default
    /// and no environment fallback.
    #[arg(long, value_name = "NAME", global = true)]
    pub profile: Option<String>,
    #[command(subcommand)]
    pub command: DriveCommand,
}

#[derive(Subcommand, Debug, Clone)]
pub enum DriveCommand {
    /// Sign a Drive profile in to one Google account, in the browser.
    Login(LoginArgs),
    /// Whether a Drive profile is signed in (auth-status/v1).
    Status(StatusArgs),
    /// Remove a Drive profile's sign-in from this machine.
    Logout(LogoutArgs),
    /// The profile's Google account and its storage (drive-about/v1).
    About,
    /// The OAuth client a Drive profile signs in with.
    #[command(subcommand)]
    Client(ClientCommand),
    /// The Drive profiles on this machine.
    #[command(subcommand)]
    Profiles(ProfilesCommand),
    /// Folders at the top of My Drive, for a store.
    #[command(subcommand)]
    Folder(FolderCommand),
}

#[derive(Subcommand, Debug, Clone)]
pub enum FolderCommand {
    /// Make a folder at the top of My Drive, and print its id and the store
    /// spec naming it. Under `drive.file` a store must be a folder this
    /// app's client made. One of that name already there is reused.
    Create {
        /// The folder's name.
        name: String,
    },
    /// The folders at the top of My Drive this sign-in can see (under
    /// `drive.file`, the ones this app's client made).
    List,
}

/// How long `login` waits for the browser by default, in minutes.
pub const LOGIN_WAIT_MINUTES: u64 = 5;

#[derive(Args, Debug, Clone)]
pub struct LoginArgs {
    /// Import this Desktop app client JSON (from the Google Cloud console)
    /// first.
    #[arg(long, value_name = "PATH", conflicts_with = "client_stdin")]
    pub client_file: Option<PathBuf>,
    /// Import the Desktop app client JSON from stdin first.
    #[arg(long)]
    pub client_stdin: bool,
    /// A Drive scope to ask for; repeat for more. Default: the CLI's.
    #[arg(long = "scope", value_enum, value_name = "SCOPE")]
    pub scopes: Vec<Scope>,
    /// The Google account to sign in as; a sign-in to another is refused.
    /// Default: the profile's account, for a profile signed in before.
    #[arg(long, value_name = "EMAIL")]
    pub account: Option<String>,
    /// Print the sign-in address instead of opening the browser.
    #[arg(long)]
    pub no_browser: bool,
    /// Minutes to wait for the browser.
    #[arg(long, value_name = "MINUTES", default_value_t = LOGIN_WAIT_MINUTES)]
    pub wait: u64,
}

/// As clap parses `login` with no flags: the browser opened, five minutes
/// to finish the sign-in.
impl Default for LoginArgs {
    fn default() -> Self {
        Self {
            client_file: None,
            client_stdin: false,
            scopes: Vec::new(),
            account: None,
            no_browser: false,
            wait: LOGIN_WAIT_MINUTES,
        }
    }
}

#[derive(Args, Debug, Clone, Default)]
pub struct StatusArgs {
    /// Report only what is stored: no keychain read, no request to Google.
    #[arg(long)]
    pub local: bool,
}

#[derive(Args, Debug, Clone, Default)]
pub struct LogoutArgs {
    /// Also revoke the grant at Google. It ends every sign-in of this
    /// account through any OAuth client of this Cloud project (another
    /// CLI's, a web app's), on every machine.
    #[arg(long)]
    pub revoke: bool,
    /// Also remove the profile and its OAuth client.
    #[arg(long)]
    pub forget: bool,
}

#[derive(Subcommand, Debug, Clone)]
pub enum ClientCommand {
    /// Store a Desktop app client's JSON for the profile (in the vault).
    Import {
        /// The JSON file the Cloud console's "Download JSON" gave.
        #[arg(
            long,
            alias = "client-file",
            value_name = "PATH",
            required_unless_present_any = ["stdin", "from_profile", "from_cli"],
            conflicts_with_all = ["stdin", "from_profile"]
        )]
        file: Option<PathBuf>,
        /// Read the JSON from stdin.
        #[arg(long, alias = "client-stdin", conflicts_with_all = ["from_profile", "from_cli"])]
        stdin: bool,
        /// Copy the client another Drive profile of this CLI on this machine
        /// already holds. It stays sealed in the vault; a second account
        /// through one app's client needs no file.
        #[arg(long, value_name = "NAME", conflicts_with = "from_cli")]
        from_profile: Option<String>,
        /// Copy the client from another family CLI's Drive profile (`gdrv`):
        /// read from that CLI's vault, sealed into this one, never printed.
        /// Reading another CLI's vault raises one keychain dialog for its key.
        /// Its profile is `--cli-profile`, which is required with it.
        #[arg(long, value_name = "CLI", conflicts_with = "file")]
        from_cli: Option<String>,
        /// With `--from-cli`: that CLI's Drive profile to copy the client
        /// from. Required: a lone profile is never picked.
        #[arg(
            long,
            value_name = "NAME",
            requires = "from_cli",
            conflicts_with = "from_profile"
        )]
        cli_profile: Option<String>,
        /// Replace a different client already stored; its sign-in is removed.
        #[arg(long)]
        overwrite: bool,
    },
}

/// Where `client import` takes the client from.
struct ClientSource<'a> {
    file: Option<&'a std::path::Path>,
    stdin: bool,
    from_profile: Option<&'a str>,
    from_cli: Option<&'a str>,
    cli_profile: Option<&'a str>,
}

/// Another family CLI's Drive sign-ins, for `client import --from-cli`: its
/// vault and its `drive.json`.
pub struct OtherCli {
    vault: Vault,
    profiles: ProfileStore,
}

impl OtherCli {
    /// The sign-ins in `vault`, with the profiles `profiles` records: a
    /// test's, or a CLI's test mode ([`DriveCli::with_other_cli`]).
    pub fn new(vault: Vault, profiles: ProfileStore) -> Self {
        OtherCli { vault, profiles }
    }

    /// `bin`'s own: the vault [`Vault::for_binary`] opens (its keychain
    /// service `piekstra.<bin>`, or `<PREFIX>_KEYCHAIN_SERVICE`) and its
    /// `drive.json`.
    pub fn for_binary(bin: &str) -> Result<Self, CliError> {
        Ok(OtherCli::new(
            Vault::for_binary(bin)?,
            ProfileStore::for_binary(bin)?,
        ))
    }
}

type OtherOpener = Box<dyn Fn(&str) -> Result<OtherCli, CliError>>;
type Answer = Box<dyn Fn(&str) -> Result<bool, CliError>>;

/// A folder a sign-in must see before it is stored
/// ([`DriveCli::require_folder`]).
struct RequiredFolder {
    /// The profile it applies to; `None` for every profile.
    profile: Option<ProfileName>,
    id: String,
    what: String,
}

#[derive(Subcommand, Debug, Clone)]
pub enum ProfilesCommand {
    /// The Drive profiles (profile-list/v1). Reads no keychain.
    List,
    /// Remove a Drive profile: its sign-in, its OAuth client and its record.
    /// The profile is NAME, or else the one the profile flag names.
    Remove {
        name: Option<String>,
        /// Do not ask.
        #[arg(long)]
        force: bool,
    },
}

/// What the Drive commands run with: the CLI's name, its vault, where the
/// profiles are recorded, and Google's endpoints.
pub struct DriveCli {
    bin: String,
    version: String,
    command: String,
    profile_flag: String,
    store: ProfileStore,
    vault: Arc<Vault>,
    lock_path: PathBuf,
    endpoints: Endpoints,
    default_scopes: Vec<Scope>,
    browser: Box<dyn Fn(&str) -> bool>,
    retry: Retry,
    other_cli: OtherOpener,
    required: Vec<RequiredFolder>,
    answer: Answer,
}

impl DriveCli {
    /// The standard context for `bin`: its vault (the keychain service
    /// `piekstra.<bin>`, or `<PREFIX>_KEYCHAIN_SERVICE` in a test), its
    /// `drive.json`, its refresh lock, and Google's endpoints (or
    /// `<PREFIX>_DRIVE_TEST_ENDPOINT`'s fake server). `command` is how the
    /// CLI mounts these commands (`medrec drive`), for remedies.
    pub fn new(bin: &str, version: &str, command: &str) -> Result<Self, CliError> {
        let vault = Self::default_vault(bin)?;
        Ok(DriveCli {
            bin: bin.into(),
            version: version.into(),
            command: command.into(),
            profile_flag: "--profile".into(),
            store: ProfileStore::for_binary(bin)?,
            vault: Arc::new(vault),
            lock_path: RefreshLock::for_binary(bin)?.path().to_path_buf(),
            endpoints: Endpoints::from_env(bin)?,
            default_scopes: Vec::new(),
            browser: Box::new(oauth::open_browser),
            retry: Retry::DEFAULT,
            other_cli: Box::new(OtherCli::for_binary),
            required: Vec::new(),
            answer: Box::new(confirm::ask),
        })
    }

    /// The flag that names a Drive profile on the mounted commands, for
    /// remedies (default `--profile`). A CLI whose global `--profile` means
    /// something else gives its own (`--drive-profile`).
    pub fn profile_flag(mut self, flag: impl Into<String>) -> Self {
        self.profile_flag = flag.into();
        self
    }

    /// The vault [`DriveCli::new`] uses for `bin`: the keychain service
    /// `piekstra.<bin>` (or `<PREFIX>_KEYCHAIN_SERVICE`) and `bin`'s vault
    /// directory. Nothing is read until an entry is.
    pub fn default_vault(bin: &str) -> Result<Vault, CliError> {
        Vault::for_binary(bin)
    }

    /// Use `vault` instead: a test's, with its own keys and directory, or
    /// one `Arc<Vault>` shared by every `DriveCli` a process builds. A
    /// vault reads its key from the keychain once and keeps it, so sharing
    /// one means a process asks macOS at most once, whether the person
    /// chose Allow or Always Allow. [`Vault::load_key`] on the shared vault
    /// bounds that read.
    pub fn with_vault(mut self, vault: impl Into<Arc<Vault>>) -> Self {
        self.vault = vault.into();
        self
    }

    pub fn with_profiles(mut self, store: ProfileStore) -> Self {
        self.store = store;
        self
    }

    pub fn with_endpoints(mut self, endpoints: Endpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    pub fn with_lock(mut self, path: impl Into<PathBuf>) -> Self {
        self.lock_path = path.into();
        self
    }

    /// The scopes `login` asks for when given none.
    pub fn default_scopes(mut self, scopes: &[Scope]) -> Self {
        self.default_scopes = scopes.to_vec();
        self
    }

    /// Open the sign-in address with `open` instead of the system browser.
    pub fn with_browser(mut self, open: impl Fn(&str) -> bool + 'static) -> Self {
        self.browser = Box::new(open);
        self
    }

    pub fn with_retry(mut self, retry: Retry) -> Self {
        self.retry = retry;
        self
    }

    /// Open another family CLI's sign-ins with `open` instead of
    /// [`OtherCli::for_binary`]: a test's, or a CLI's test mode, which keeps
    /// every vault it touches apart from the real ones. Either way, reads of
    /// that vault's key are bounded as this CLI's own vault bounds its
    /// ([`Vault::bound_key_reads`]), unless it has a bound already.
    pub fn with_other_cli(
        mut self,
        open: impl Fn(&str) -> Result<OtherCli, CliError> + 'static,
    ) -> Self {
        self.other_cli = Box::new(open);
        self
    }

    /// Answer the question `login` asks before it signs a profile in with
    /// the client another profile holds with `answer`, instead of asking on
    /// the terminal: a test's.
    pub fn with_answer(
        mut self,
        answer: impl Fn(&str) -> Result<bool, CliError> + 'static,
    ) -> Self {
        self.answer = Box::new(answer);
        self
    }

    /// A folder a sign-in must see before it is stored: `login` asks Drive
    /// for folder `id` with the new token, and an account that cannot see
    /// it, or sees it in the trash, is refused with nothing stored (exit 3,
    /// reason `folder_not_visible`). `profile` is the Drive profile it
    /// applies to, or `None` for every profile. `what` names the folder in
    /// the refusal (`the data root, the \`drive\` setting`). For the store a
    /// CLI reads, so a sign-in to the wrong Google account fails at login
    /// rather than on the first read.
    pub fn require_folder(
        mut self,
        profile: Option<ProfileName>,
        id: impl Into<String>,
        what: impl Into<String>,
    ) -> Self {
        self.required.push(RequiredFolder {
            profile,
            id: id.into(),
            what: what.into(),
        });
        self
    }

    pub fn profiles(&self) -> &ProfileStore {
        &self.store
    }

    /// The environment variable that once named the Drive profile,
    /// `<PREFIX>_DRIVE_PROFILE`. It is no longer read; a run that sets it
    /// without `--profile` fails naming it.
    pub fn profile_env(&self) -> String {
        format!("{}_DRIVE_PROFILE", crate::cache::env_prefix(&self.bin))
    }

    fn login_command(&self, name: &ProfileName) -> String {
        format!("{} login {} {name}", self.command, self.profile_flag)
    }

    /// A configured Drive profile, named by `given` (`--profile`) alone.
    /// Missing, malformed or unknown is exit 2 naming the configured ones.
    /// The remedy is to pass the flag, or, for a name that is not configured
    /// or with none configured, the sign-in that adds one.
    /// `<PREFIX>_DRIVE_PROFILE` is no longer read, and a run that sets it
    /// without the flag is told so.
    pub fn profile(&self, given: Option<&str>) -> Result<ProfileName, CliError> {
        let flag = &self.profile_flag;
        let names = self.configured_names()?;
        let pass = format!("pass `{flag} <NAME>`");
        let Some(raw) = given.filter(|g| !g.is_empty()) else {
            let env = self.profile_env();
            let why = if std::env::var_os(&env).is_some_and(|v| !v.is_empty()) {
                format!("{env} is no longer read: a Drive profile is named by `{flag} <NAME>` only")
            } else {
                format!(
                    "this command acts on an account and needs `{flag} <NAME>`; there is no \
                     default profile"
                )
            };
            return Err(CliError::Usage(format!("{why}; {names}")).with_remedy(
                if self.has_profiles()? {
                    pass
                } else {
                    self.sign_in_one()
                },
            ));
        };
        let name = ProfileName::parse(raw).map_err(|e| {
            let remedy = if self.has_profiles().unwrap_or(false) {
                pass
            } else {
                self.sign_in_one()
            };
            CliError::Usage(format!("{}; {names}", e.message())).with_remedy(remedy)
        })?;
        // The name alone: a logout must work on a record that does not read.
        if self.store.load()?.contains(&name) {
            return Ok(name);
        }
        Err(
            CliError::Usage(format!("no Drive profile `{name}`; {names}")).with_remedy(format!(
                "name a configured profile with `{flag}`, or sign this one in with `{}`",
                self.login_command(&name)
            )),
        )
    }

    fn sign_in_one(&self) -> String {
        format!(
            "sign a Drive profile in with `{} login {} <NAME>`",
            self.command, self.profile_flag
        )
    }

    fn has_profiles(&self) -> Result<bool, CliError> {
        Ok(!self.store.load()?.is_empty())
    }

    /// The configured Drive profiles in words, for an error that must list
    /// them: `configured: adult1, adult2`, or `no Drive profile is
    /// configured`. Reads `drive.json` alone.
    pub fn configured_names(&self) -> Result<String, CliError> {
        let profiles = self.store.load()?;
        let names: Vec<&str> = profiles.names().map(ProfileName::as_str).collect();
        Ok(if names.is_empty() {
            "no Drive profile is configured".into()
        } else {
            format!("configured: {}", names.join(", "))
        })
    }

    /// `name`, from an address or a setting, must be configured: otherwise
    /// exit 2, reason `no_credential`, naming the configured ones and the
    /// sign-in that adds it. [`DriveCli::drive`] asks first; a CLI that
    /// confirms before it opens a store asks before that. Reads `drive.json`
    /// alone.
    pub fn require_configured(&self, name: &ProfileName) -> Result<(), CliError> {
        if self.store.get(name)?.is_some() {
            return Ok(());
        }
        Err(CliError::Usage(format!(
            "Drive profile `{name}` is not configured on this machine; {}",
            self.configured_names()?
        ))
        .because(Reason::NoCredential)
        .with_remedy(format!(
            "name a configured profile, or sign this one in with `{}`",
            self.login_command(name)
        )))
    }

    /// The token source for a profile.
    pub fn account(&self, profile: &ProfileName) -> Account {
        Account {
            bin: self.bin.clone(),
            version: self.version.clone(),
            command: self.command.clone(),
            profile_flag: self.profile_flag.clone(),
            profile: profile.clone(),
            vault: self.vault.clone(),
            lock: RefreshLock::at(self.lock_path.clone()),
            endpoints: self.endpoints.clone(),
            profiles: self.store.path().to_path_buf(),
            // A record that does not read is refused where it is needed.
            account: (self.store.get(profile).ok().flatten())
                .and_then(|record| record.account)
                .map_or_else(OnceLock::new, OnceLock::from),
        }
    }

    fn api(&self, profile: &ProfileName) -> Result<Api, CliError> {
        let mut api = Api::new(
            &self.bin,
            &self.version,
            self.endpoints.clone(),
            Box::new(self.account(profile)),
        )?;
        api.retry = self.retry;
        Ok(api)
    }

    /// The store at `spec`. Its profile must be configured
    /// ([`DriveCli::require_configured`]). Nothing is read yet.
    pub fn drive(&self, spec: &DriveSpec) -> Result<Drive, CliError> {
        self.require_configured(spec.profile())?;
        Ok(Drive::new(self.api(spec.profile())?, spec.clone()).temp_prefix(self.bin.clone()))
    }

    /// Run one Drive command as `profile` (the CLI's `--profile` for these
    /// commands, or the one it resolved). `interactive` is
    /// `CommonArgs::interactive`, for the confirmation a removal asks.
    pub fn run(
        &self,
        command: &DriveCommand,
        profile: Option<&str>,
        json_mode: bool,
        interactive: bool,
    ) -> Result<(), CliError> {
        match command {
            DriveCommand::Login(args) => self.login(profile, args, json_mode, interactive),
            DriveCommand::Status(args) => self.status(profile, args, json_mode),
            DriveCommand::Logout(args) => self.logout(profile, args, json_mode),
            DriveCommand::About => self.about(profile, json_mode),
            DriveCommand::Client(ClientCommand::Import {
                file,
                stdin,
                from_profile,
                from_cli,
                cli_profile,
                overwrite,
            }) => self.import_client(
                profile,
                ClientSource {
                    file: file.as_deref(),
                    stdin: *stdin,
                    from_profile: from_profile.as_deref(),
                    from_cli: from_cli.as_deref(),
                    cli_profile: cli_profile.as_deref(),
                },
                *overwrite,
                json_mode,
            ),
            DriveCommand::Profiles(ProfilesCommand::List) => self.list(json_mode),
            DriveCommand::Profiles(ProfilesCommand::Remove { name, force }) => {
                let flag = profile.filter(|p| !p.is_empty());
                let name = match (name.as_deref().filter(|n| !n.is_empty()), flag) {
                    (Some(a), Some(b)) if a != b => {
                        return Err(CliError::Usage(format!(
                            "two profiles named: `{a}` and {} `{b}`; name one",
                            self.profile_flag
                        )))
                    }
                    (Some(given), _) | (None, Some(given)) => given,
                    (None, None) => {
                        return Err(CliError::Usage(format!(
                            "name the Drive profile to remove; {}",
                            self.configured_names()?
                        ))
                        .with_remedy(format!("run `{} profiles remove <NAME>`", self.command)))
                    }
                };
                self.remove(name, *force, interactive, json_mode)
            }
            DriveCommand::Folder(FolderCommand::Create { name }) => {
                self.folder_create(profile, name, json_mode)
            }
            DriveCommand::Folder(FolderCommand::List) => self.folder_list(profile, json_mode),
        }
    }

    /// A profile name for a command that may create the profile.
    fn new_name(&self, given: Option<&str>) -> Result<ProfileName, CliError> {
        match given.filter(|g| !g.is_empty()) {
            Some(name) => self.parse_name(name),
            None => self.profile(None),
        }
    }

    /// A profile name as typed; a malformed one is exit 2 listing the
    /// configured ones.
    fn parse_name(&self, raw: &str) -> Result<ProfileName, CliError> {
        ProfileName::parse(raw).map_err(|e| match self.configured_names() {
            Ok(names) => CliError::Usage(format!("{}; {names}", e.message())),
            Err(_) => e,
        })
    }

    /// `name`'s record is as `before` had it when the command started: asked
    /// under the refresh lock by a command that stores a sign-in or a client,
    /// which can wait minutes for a person first.
    fn as_before(&self, name: &ProfileName, before: &Option<DriveProfile>) -> Result<(), CliError> {
        if self.store.get(name)? == *before {
            return Ok(());
        }
        Err(CliError::Other(format!(
            "another command changed Drive profile `{name}` while this one ran; nothing was \
             stored; {}",
            self.configured_names()?
        ))
        .with_remedy(format!(
            "`{} profiles list` shows what is there now; run this again for the name you mean",
            self.command
        )))
    }

    fn read_client(
        &self,
        file: Option<&std::path::Path>,
        stdin: bool,
    ) -> Result<Option<DesktopClient>, CliError> {
        if let Some(path) = file {
            let text = std::fs::read_to_string(path)
                .map_err(|e| CliError::Usage(format!("reading {}: {e}", path.display())))?;
            return DesktopClient::from_json(&text).map(Some);
        }
        if stdin {
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .map_err(|e| CliError::Usage(format!("reading the client JSON from stdin: {e}")))?;
            let client = DesktopClient::from_json(&text);
            zeroize::Zeroize::zeroize(&mut text);
            return client.map(Some);
        }
        Ok(None)
    }

    fn login(
        &self,
        given: Option<&str>,
        args: &LoginArgs,
        json_mode: bool,
        interactive: bool,
    ) -> Result<(), CliError> {
        let name = self.new_name(given)?;
        let scopes: Vec<Scope> = if args.scopes.is_empty() {
            self.default_scopes.clone()
        } else {
            args.scopes.clone()
        };
        if scopes.is_empty() {
            return Err(CliError::Usage(
                "name the Drive scope to ask for: `--scope file`, `--scope readonly` or `--scope full`"
                    .into(),
            ));
        }
        let before = self.store.get(&name)?;
        let record = before.clone().unwrap_or_default();
        let expected = args.account.clone().or_else(|| record.account.clone());
        let given_client = self.read_client(args.client_file.as_deref(), args.client_stdin)?;
        let account = self.account(&name);
        let client = match given_client {
            Some(c) => c,
            None => match account.client() {
                Err(e) if e.reason() == Some(crate::reason::NO_CLIENT) => {
                    self.offer_client(&name, e, interactive)?
                }
                found => found?,
            },
        };
        let lock = RefreshLock::at(self.lock_path.clone());
        lock.before_signin()?;
        self.vault
            .before_signin()
            .map_err(|e| account.in_commands(e))?;
        let scope_text = scopes.iter().map(|s| s.url()).collect::<Vec<_>>().join(" ");
        let mut flow =
            AuthorizationCodeFlow::new(&self.bin, &self.endpoints.authorize, client.client_id())
                .scope(scope_text)
                .param("access_type", "offline")
                .param("prompt", "consent");
        if let Some(email) = &expected {
            flow = flow.param("login_hint", email);
        }
        let pending = flow.start()?;
        // The account itself is named once, in the sign-in line below.
        if let (None, Some(_)) = (&args.account, &record.account) {
            eprintln!(
                "Drive profile `{name}` was signed in before, so only a sign-in to the same \
                 account (named below) is kept. To sign the profile in to another account: `{} \
                 --account <EMAIL>`",
                self.login_command(&name)
            );
        }
        eprintln!(
            "Sign in to Google for Drive profile `{name}`{}. If no browser opens, go to:\n{}",
            expected
                .as_deref()
                .map(|e| format!(" as {e}"))
                .unwrap_or_default(),
            pending.url()
        );
        if !args.no_browser {
            (self.browser)(pending.url());
        }
        let code = pending
            .wait_for_code_with(Duration::from_secs(args.wait.max(1) * 60), |why| {
                eprintln!("{why}. Still waiting; press Ctrl-C to start again.")
            })?;
        let oauth = OAuthClient::new(
            pk_cli_http::BlockingTransport::new()?,
            self.bin.clone(),
            self.version.clone(),
        );
        let answer = block_on(oauth.token(
            &self.endpoints.token,
            &client.auth(),
            &pending.token_request(&code),
        ))?;
        let tokens = TokenSet::from_response(answer, now(), None);
        if tokens.refresh_token.is_none() {
            return Err(CliError::Auth(
                "Google sent no refresh token, so the sign-in could not be kept; nothing was stored"
                    .into(),
            )
            .with_remedy(format!(
                "remove this app's access at https://myaccount.google.com/permissions, then `{}`",
                self.login_command(&name)
            )));
        }
        let granted: Vec<String> = tokens
            .scope
            .as_deref()
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let missing: Vec<&str> = scopes
            .iter()
            .map(|s| s.url())
            .filter(|url| !granted.iter().any(|g| g == url))
            .collect();
        if !missing.is_empty() {
            return Err(CliError::Auth(format!(
                "Google granted {} but not {}; nothing was stored",
                if granted.is_empty() {
                    "nothing".to_string()
                } else {
                    granted
                        .iter()
                        .map(|g| Scope::short(g))
                        .collect::<Vec<_>>()
                        .join(", ")
                },
                missing
                    .iter()
                    .map(|m| Scope::short(m))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
            .because(Reason::Forbidden)
            .with_remedy(format!(
                "sign in again with `{}` and tick every permission the consent screen asks",
                self.login_command(&name)
            )));
        }
        let mut probe = Api::new(
            &self.bin,
            &self.version,
            self.endpoints.clone(),
            Box::new(FixedToken(tokens.access_token.clone())),
        )?;
        probe.retry = self.retry;
        let about = probe.about()?;
        if let Some(want) = &expected {
            if !want.eq_ignore_ascii_case(&about.email) {
                let remedy = if args.account.is_some() {
                    format!("choose {want} in Google's account chooser")
                } else {
                    format!(
                        "choose {want} in Google's account chooser, or move the profile to {} \
                         with `{} --account {}`",
                        about.email,
                        self.login_command(&name),
                        about.email
                    )
                };
                return Err(CliError::Auth(format!(
                    "signed in as {}, but Drive profile `{name}` is {want}'s; nothing was stored",
                    about.email
                ))
                .because(Reason::CredentialRefused)
                .with_remedy(remedy));
            }
        }
        self.check_folders(&name, &probe, &about.email)?;
        let tokens = of_account(tokens, &about.email);
        let new_record = DriveProfile {
            account: Some(about.email.clone()),
            scopes: granted.clone(),
            client_id: Some(client.client_id().to_string()),
            signed_in_at: Some(pk_cli_core::dates::fmt_rfc3339(now() as i64)),
        };
        lock.store_signin(|| {
            self.as_before(&name, &before)?;
            self.vault
                .put_json(&client_entry(&name), &client.to_stored())?;
            self.vault.put_json(&token_entry(&name), &tokens)?;
            self.store.put(&name, &new_record)
        })
        .map_err(|e| account.in_commands(e))?;
        let mut payload = AuthLogin::stored(true).to_json();
        if let Value::Object(map) = &mut payload {
            map.insert("profile".into(), json!(name.as_str()));
            map.insert("username".into(), json!(about.email));
            map.insert(
                "scopes".into(),
                json!(granted.iter().map(|g| Scope::short(g)).collect::<Vec<_>>()),
            );
        }
        if json_mode {
            output::json(&payload);
        } else {
            println!(
                "Signed in Drive profile `{name}` as {} ({}).",
                about.email,
                granted
                    .iter()
                    .map(|g| Scope::short(g))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        if let Some(path) = &args.client_file {
            eprintln!(
                "note: the OAuth client is in the vault now; {} can be deleted",
                path.display()
            );
        }
        Ok(())
    }

    /// Refuse a sign-in, before anything is stored, that cannot see a
    /// folder [`DriveCli::require_folder`] names for `name`.
    fn check_folders(&self, name: &ProfileName, probe: &Api, email: &str) -> Result<(), CliError> {
        let applies = |f: &&RequiredFolder| f.profile.as_ref().is_none_or(|p| p == name);
        for folder in self.required.iter().filter(applies) {
            let what = format!("checking that {email} can see {}", folder.what);
            let (shown, id) = (&folder.what, &folder.id);
            let problem = match probe.get_meta(&what, id)? {
                None => format!("cannot see {shown} (folder id {id})"),
                Some(f) if f.trashed => format!("finds {shown} (folder id {id}) in the trash"),
                Some(f) if !f.is_folder() => format!("finds a file, not {shown}, at id {id}"),
                Some(_) => continue,
            };
            return Err(CliError::Auth(format!(
                "signed in as {email}, which {problem}; nothing was stored"
            ))
            .because(crate::reason::FOLDER_NOT_VISIBLE)
            .with_remedy(format!(
                "sign in as the Google account that owns that folder or was given access to it: \
                 `{} --account <EMAIL>`",
                self.login_command(name)
            )));
        }
        Ok(())
    }

    /// The client to sign `name` in with when it holds none: the one another
    /// profile here holds, when the person at the terminal accepts it.
    /// Otherwise `missing`, its remedy naming each profile it could be
    /// copied from.
    fn offer_client(
        &self,
        name: &ProfileName,
        missing: CliError,
        interactive: bool,
    ) -> Result<DesktopClient, CliError> {
        let configured = self.store.load()?;
        // One profile per client: two that share one are one choice.
        let mut holders: Vec<(ProfileName, Option<String>)> = Vec::new();
        for other in configured.names().filter(|n| *n != name) {
            if !self.vault.contains(&client_entry(other))? {
                continue;
            }
            let id = configured.settings::<DriveProfile>(other)?.client_id;
            if id.is_none() || !holders.iter().any(|(_, seen)| *seen == id) {
                holders.push((other.clone(), id));
            }
        }
        if holders.is_empty() {
            return Err(missing);
        }
        if let [(from, id)] = holders.as_slice() {
            if interactive {
                let hint = id.as_deref().map(id_hint).unwrap_or_default();
                let take = (self.answer)(&format!(
                    "Drive profile `{name}` has no OAuth client. Sign it in with the one profile \
                     `{from}` uses ({hint})?"
                ))?;
                if take {
                    return self.profile_client(from.as_str(), name);
                }
            }
        }
        let copies: Vec<String> = holders
            .iter()
            .map(|(from, _)| {
                format!(
                    "`{} client import {} {name} --from-profile {from}`",
                    self.command, self.profile_flag
                )
            })
            .collect();
        Err(missing.with_remedy(format!(
            "copy the client another profile here signs in with ({}), or import the Desktop \
             app client's JSON with `{} client import {} {name} --file <PATH>`; then `{}`",
            copies.join(" or "),
            self.command,
            self.profile_flag,
            self.login_command(name)
        )))
    }

    fn status(
        &self,
        given: Option<&str>,
        args: &StatusArgs,
        json_mode: bool,
    ) -> Result<(), CliError> {
        let name = self.profile(given)?;
        let record = self.store.get(&name)?.unwrap_or_default();
        let present = self.vault.contains(&token_entry(&name))?;
        let mut status = AuthStatus::new(true, present, AuthMethod::BrowserSession);
        status.username = record.account.clone();
        status.credential_in_keychain = Some(present);
        let mut problem = None;
        if present && !args.local {
            let asked = self.vault.get_json::<TokenSet>(&token_entry(&name)).ok();
            match self.api(&name)?.about() {
                Ok(about)
                    if record
                        .account
                        .as_deref()
                        .is_none_or(|a| a.eq_ignore_ascii_case(&about.email)) =>
                {
                    status.session_valid = Some(true);
                    if let (Some(account), Some(Some(asked))) = (&record.account, &asked) {
                        self.name_the_account(&name, account, asked);
                    }
                }
                Ok(_) => {
                    status.session_valid = Some(false);
                    status.authenticated = false;
                    problem = Some(ANOTHER_ACCOUNT.to_string());
                }
                // The sign-in was not checked, and a new one needs the same key.
                Err(e) if e.key_not_given() => return Err(e),
                Err(e) if e.is_auth() => {
                    status.session_valid = Some(false);
                    status.authenticated = false;
                    problem = Some(status_problem(&e).to_string());
                }
                Err(e) => return Err(e),
            }
        }
        let scopes: Vec<&str> = record.scopes.iter().map(|s| Scope::short(s)).collect();
        let mut payload = status.to_json();
        if let Value::Object(map) = &mut payload {
            map.insert("profile".into(), json!(name.as_str()));
            map.insert("scopes".into(), json!(scopes));
            if let Some(id) = &record.client_id {
                map.insert("client".into(), json!(id_hint(id)));
            }
            if let Some(at) = &record.signed_in_at {
                map.insert("signed_in_at".into(), json!(at));
            }
        }
        if json_mode {
            output::json(&payload);
        } else {
            println!("Profile: {name}");
            status.render();
            if !scopes.is_empty() {
                println!("Scopes: {}", scopes.join(", "));
            }
            if let Some(id) = &record.client_id {
                println!("Client: {}", id_hint(id));
            }
        }
        if let Some(problem) = problem {
            eprintln!(
                "warning: {problem}. Sign in again with `{}`",
                self.login_command(&name)
            );
        } else if !present {
            eprintln!(
                "Drive profile `{name}` is not signed in: `{}`",
                self.login_command(&name)
            );
        }
        Ok(())
    }

    /// Write the account Google just confirmed into a token entry that names none:
    /// one a release before v0.56.0 stored, which is otherwise taken to be the
    /// record's. Only the sign-in that was `asked` about, and only when the lock is
    /// free: the next `status` does it as well as this one.
    fn name_the_account(&self, name: &ProfileName, account: &str, asked: &TokenSet) {
        if token_account(asked).is_some() {
            return;
        }
        let entry = token_entry(name);
        let lock = RefreshLock::at(self.lock_path.clone());
        let _ = lock.try_hold(|| {
            let Some(now) = self.vault.get_json::<TokenSet>(&entry)? else {
                return Ok(());
            };
            let same = now.refresh_token == asked.refresh_token;
            if same && token_account(&now).is_none() {
                self.vault.put_json(&entry, &of_account(now, account))?;
            }
            Ok(())
        });
    }

    fn logout(
        &self,
        given: Option<&str>,
        args: &LogoutArgs,
        json_mode: bool,
    ) -> Result<(), CliError> {
        let name = self.profile(given)?;
        let (signed_out, revoked) = self.sign_out(&name, args.revoke, args.forget)?;
        let payload = json!({
            "profile": name.as_str(),
            "signed_out": signed_out,
            "revoked": revoked,
            "forgotten": args.forget,
        });
        output::emit(json_mode, "drive-logout", payload, |_| {
            println!(
                "Drive profile `{name}`: {}{}{}.",
                if signed_out {
                    "signed out"
                } else {
                    "was not signed in"
                },
                if revoked {
                    ", the grant revoked at Google"
                } else {
                    ""
                },
                if args.forget {
                    ", profile and client removed"
                } else {
                    ""
                }
            );
        });
        Ok(())
    }

    /// Delete `name`'s tokens, with `forget` its client, its record and the
    /// vault's key once nothing needs that, and revoke the grant at Google
    /// when asked. Whether it was signed in, and whether the grant was
    /// revoked.
    ///
    /// The order is [`SignOut`]'s: a key that is not given stops a revocation
    /// with nothing changed, the grant is revoked while the sign-in is still
    /// stored, and the entries are deleted whether or not the lock is free and
    /// whether or not Google could be told.
    /// What each combination of the two reports: [`grant_note`] on stderr and
    /// [`logout_result`].
    fn sign_out(
        &self,
        name: &ProfileName,
        revoke: bool,
        forget: bool,
    ) -> Result<(bool, bool), CliError> {
        // Named when the grant must be ended by hand, and gone by then with
        // `forget`. A record that cannot be read names none: removing the
        // profile is how it is cleared.
        let recorded = (self.store.get(name).ok().flatten()).and_then(|record| record.account);
        // The account of the first revocation that failed, which is the one
        // reported: by its tokens, where their entry says.
        let failed_for = RefCell::new(None);
        let lock = RefreshLock::at(self.lock_path.clone());
        let entry = token_entry(name);
        let grant = RefCell::new(match revoke {
            true => Grant::NothingStored,
            false => Grant::NotAsked,
        });
        let done = SignOut {
            lock: &lock,
            // The key is read for a revocation alone: without one, what is
            // stored goes whether or not it can be read.
            read: &|| match revoke {
                true => Ok(vec![self.vault.held_json::<TokenSet>(&entry)?]),
                false => Ok(Vec::new()),
            },
            delete: &|| {
                let signed_in = self.vault.delete(&entry)?;
                if forget {
                    self.vault.delete(&client_entry(name))?;
                }
                Ok(signed_in)
            },
            same: &|a, b| a.refresh_token == b.refresh_token,
            end: &|tokens| {
                let Some(token) = &tokens.refresh_token else {
                    return true;
                };
                let (ended, confirmed) = match revoke_at(&self.endpoints.revoke, token) {
                    Ok(true) => (Grant::Revoked, true),
                    Ok(false) => (Grant::AlreadyEnded, true),
                    Err(e) => (Grant::Failed(e), false),
                };
                // One that failed stays what is reported.
                let mut grant = grant.borrow_mut();
                if !matches!(*grant, Grant::Failed(_)) {
                    *grant = ended;
                    if !confirmed {
                        failed_for.replace(token_account(tokens).map(str::to_string));
                    }
                }
                confirmed
            },
        }
        .logout(None);
        let mut grant = grant.into_inner();
        let mut done = done.map(|done| {
            if let (Some(e), false) = (
                done.lost.into_iter().next(),
                matches!(grant, Grant::Failed(_)),
            ) {
                grant = Grant::Failed(self.account(name).in_commands(e));
            }
            done.removed
        });
        if done.is_ok() && forget {
            if let Err(e) = self.drop_profile(&lock, name) {
                done = Err(e);
            }
        }
        if let Some(note) = grant_note(name, &done, &grant) {
            eprintln!("{note}");
        }
        logout_result(
            name,
            failed_for.into_inner().or(recorded).as_deref(),
            forget,
            done,
            grant,
        )
    }

    /// The last of a profile whose entries are deleted: the vault's key, once
    /// nothing in the vault needs it, then the record. In that order, a
    /// failure leaves the profile configured, and running the command again
    /// finishes it.
    ///
    /// Under the lock where it is free, deleting the entries once more: a
    /// sign-in stored since would otherwise stay in the vault under a name no
    /// profile has.
    fn drop_profile(&self, lock: &RefreshLock, name: &ProfileName) -> Result<(), CliError> {
        let ran = std::cell::Cell::new(false);
        let drop = || {
            ran.set(true);
            for entry in [token_entry(name), client_entry(name)] {
                self.vault.delete(&entry)?;
            }
            self.vault.clear_if_empty()?;
            self.store.remove(name)?;
            Ok(())
        };
        let dropped = lock.try_hold(drop);
        if ran.get() {
            dropped.map(|_| ())
        } else {
            drop()
        }
    }

    fn about(&self, given: Option<&str>, json_mode: bool) -> Result<(), CliError> {
        let name = self.profile(given)?;
        let about = self.api(&name)?.about()?;
        let payload = json!({
            "profile": name.as_str(),
            "account": about.email,
            "limit": about.limit,
            "usage": about.usage,
            "usage_in_drive": about.usage_in_drive,
            "usage_in_trash": about.usage_in_trash,
            "free": about.free(),
        });
        output::emit(json_mode, "drive-about", payload, |v| output::kv(v, 0));
        Ok(())
    }

    fn folder_create(
        &self,
        given: Option<&str>,
        name: &str,
        json_mode: bool,
    ) -> Result<(), CliError> {
        let profile = self.profile(given)?;
        let name = name.trim();
        if name.is_empty() || name.contains('/') {
            return Err(CliError::Usage(
                "a folder name is needed, with no `/` in it".into(),
            ));
        }
        let api = self.api(&profile)?;
        let what = format!("making the folder `{name}` in Drive profile `{profile}`");
        let mut found = api.named(&what, "root", name, Some(true))?;
        let (folder, existing) =
            match found.len() {
                0 => (api.create_folder(&what, "root", name)?, false),
                1 => (found.pop().expect("one"), true),
                n => {
                    return Err(CliError::Usage(format!(
                    "My Drive has {n} folders named `{name}` that this sign-in can see (ids {}); \
                     nothing was made",
                    found.iter().map(|f| f.id.as_str()).collect::<Vec<_>>().join(", ")
                ))
                    .because(crate::reason::DUPLICATE_NAME)
                    .with_remedy("keep one of them in Google Drive, or choose another name"))
                }
            };
        let spec = DriveSpec::new(profile.clone(), folder.id.clone())?;
        let payload = json!({
            "profile": profile.as_str(),
            "name": folder.name,
            "id": folder.id,
            "spec": spec.to_string(),
            "existing": existing,
        });
        output::emit(json_mode, "drive-folder", payload, |_| {
            println!(
                "{} folder `{}` in Drive profile `{profile}`: {}",
                if existing { "Found the" } else { "Made the" },
                folder.name,
                spec
            );
        });
        Ok(())
    }

    fn folder_list(&self, given: Option<&str>, json_mode: bool) -> Result<(), CliError> {
        let profile = self.profile(given)?;
        let api = self.api(&profile)?;
        let what = format!("listing the folders in Drive profile `{profile}`");
        let q = format!(
            "'root' in parents and trashed = false and mimeType = {}",
            super::files::quote(super::files::FOLDER_MIME)
        );
        let mut folders = api.list(&what, &q)?;
        folders.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        let items: Vec<Value> = folders
            .iter()
            .map(|f| {
                json!({
                    "name": f.name,
                    "id": f.id,
                    "spec": format!("{}{profile}/{}", super::drive::SPEC_PREFIX, f.id),
                    "modified": f.modified_time,
                })
            })
            .collect();
        if json_mode {
            output::json(
                &json!({"schema": "drive-folder-list/v1", "profile": profile.as_str(), "folders": items}),
            );
        } else if items.is_empty() {
            eprintln!(
                "(no folders this sign-in can see; make one with `{} folder create {} {profile} <NAME>`)",
                self.command, self.profile_flag
            );
        } else {
            output::table(&items);
        }
        Ok(())
    }

    /// The client a Drive profile of another family CLI holds, read from that
    /// CLI's vault, and that profile: `from`, which is required. A lone
    /// profile holding one is never picked; with none named the error lists
    /// the ones that hold a client.
    fn other_cli_client(
        &self,
        bin: &str,
        from: Option<&str>,
    ) -> Result<(DesktopClient, ProfileName), CliError> {
        let valid = !bin.is_empty()
            && bin
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !valid {
            return Err(CliError::Usage(format!(
                "`--from-cli {bin}` is not a CLI's name: lowercase letters, digits and `-`"
            )));
        }
        if bin == self.bin {
            return Err(CliError::Usage(format!(
                "`--from-cli {bin}` names this CLI; copy from one of its own profiles with \
                 `--from-profile <NAME>` instead"
            )));
        }
        let mut other = (self.other_cli)(bin)?;
        // Its key sits behind a dialog of its own: the wait this CLI puts on
        // its own vault's reads holds for that one too.
        if let (Some(wait), None) = (self.vault.key_read_bound(), other.vault.key_read_bound()) {
            other.vault = other.vault.bound_key_reads(wait);
        }
        let configured = other.profiles.load()?;
        let mut holding = Vec::new();
        for name in configured.names() {
            if other.vault.contains(&client_entry(name))? {
                holding.push(name.clone());
            }
        }
        let shown: Vec<&str> = holding.iter().map(ProfileName::as_str).collect();
        let from = match (from, holding.as_slice()) {
            (Some(given), _) => {
                let given = ProfileName::parse(given)?;
                if !holding.contains(&given) {
                    return Err(CliError::Usage(format!(
                        "{bin} has no Drive profile `{given}` holding an OAuth client; {}",
                        if shown.is_empty() {
                            "it holds none".to_string()
                        } else {
                            format!("these hold one: {}", shown.join(", "))
                        }
                    ))
                    .because(crate::reason::NO_CLIENT));
                }
                given
            }
            (None, []) => {
                return Err(CliError::Usage(format!(
                    "{bin} has no Drive profile holding an OAuth client on this machine"
                ))
                .because(crate::reason::NO_CLIENT))
            }
            (None, _) => {
                return Err(CliError::Usage(format!(
                    "copying {bin}'s OAuth client needs `--cli-profile <NAME>`; these of its \
                     Drive profiles hold one: {}",
                    shown.join(", ")
                )))
            }
        };
        let stored = other
            .vault
            .get_json::<StoredClient>(&client_entry(&from))
            .map_err(|e| {
                if e.reason() != Some(Reason::KeyNotRead) || !e.is_auth() {
                    return e;
                }
                // The vault's own remedy is Always Allow, for the CLI whose
                // key it is. This read is one CLI's of another's, once.
                CliError::Auth(format!(
                    "{bin}'s vault key could not be read, which its OAuth client needs: {}",
                    e.message()
                ))
                .because(Reason::KeyNotRead)
                .with_remedy(format!(
                    "run this again at the screen and answer Allow (not Always Allow) to the \
                     keychain dialog for {bin}'s key"
                ))
            })?;
        match stored {
            Some(stored) => Ok((DesktopClient::from_stored(&stored), from)),
            None => Err(CliError::Usage(format!(
                "{bin}'s Drive profile `{from}` has no OAuth client to copy"
            ))
            .because(crate::reason::NO_CLIENT)),
        }
    }

    /// The client another configured profile holds, read from the vault.
    fn profile_client(&self, from: &str, into: &ProfileName) -> Result<DesktopClient, CliError> {
        let from = self.parse_name(from)?;
        if &from == into {
            return Err(CliError::Usage(format!(
                "`--from-profile {from}` names the profile being imported into"
            )));
        }
        let configured = self.store.load()?;
        if !configured.contains(&from) {
            return Err(CliError::Usage(format!(
                "no Drive profile `{from}` to copy a client from; {}",
                self.configured_names()?
            )));
        }
        let stored = self
            .vault
            .get_json::<StoredClient>(&client_entry(&from))
            .map_err(|e| self.account(&from).in_commands(e))?;
        match stored {
            Some(stored) => Ok(DesktopClient::from_stored(&stored)),
            None => Err(CliError::Usage(format!(
                "Drive profile `{from}` has no OAuth client to copy"
            ))
            .because(crate::reason::NO_CLIENT)),
        }
    }

    fn import_client(
        &self,
        given: Option<&str>,
        source: ClientSource<'_>,
        overwrite: bool,
        json_mode: bool,
    ) -> Result<(), CliError> {
        let name = self.new_name(given)?;
        let before = self.store.get(&name)?;
        // Before the client is asked for or read.
        self.vault
            .before_signin()
            .map_err(|e| self.account(&name).in_commands(e))?;
        let mut copied_from = None;
        let client = match (source.from_cli, source.from_profile) {
            (Some(bin), _) => {
                let (client, from) = self.other_cli_client(bin, source.cli_profile)?;
                copied_from = Some(from);
                client
            }
            (None, Some(from)) => self.profile_client(from, &name)?,
            (None, None) => self
                .read_client(source.file, source.stdin)?
                .ok_or_else(|| {
                    CliError::Usage(
                        "give `--file <PATH>`, `--stdin`, `--from-profile <NAME>` or \
                         `--from-cli <CLI>`"
                            .into(),
                    )
                })?,
        };
        let file = source.file;
        // Under the refresh lock, so no renewal or sign-in has the profile
        // half changed meanwhile.
        RefreshLock::at(self.lock_path.clone()).hold(|| {
            self.as_before(&name, &before)?;
            let mut record = before.clone().unwrap_or_default();
            let changed = record
                .client_id
                .as_deref()
                .is_some_and(|id| id != client.client_id());
            if changed && !overwrite {
                return Err(CliError::Usage(format!(
                    "Drive profile `{name}` already has another OAuth client ({}); nothing was \
                     changed",
                    record.client_id.as_deref().map(id_hint).unwrap_or_default()
                ))
                .with_remedy(
                    "pass --overwrite to replace it; the profile's sign-in is removed with it",
                ));
            }
            if changed {
                record.scopes.clear();
                record.signed_in_at = None;
            }
            // The new client and its record first, the old sign-in last: a
            // failure between leaves a token Google refuses for the new client
            // (exit 3, naming the sign-in), never a profile that lost its
            // sign-in while still naming the old client.
            self.vault
                .put_json(&client_entry(&name), &client.to_stored())
                .map_err(|e| self.account(&name).in_commands(e))?;
            record.client_id = Some(client.client_id().to_string());
            self.store.put(&name, &record)?;
            if changed {
                self.vault.delete(&token_entry(&name))?;
            }
            Ok(())
        })?;
        let mut payload = json!({
            "profile": name.as_str(),
            "client": client.id_hint(),
            "project": client.project_id(),
            "stored": true,
        });
        if let Some(from) = source.from_profile {
            payload["from_profile"] = json!(from);
        }
        if let Some(bin) = source.from_cli {
            payload["from_cli"] = json!(bin);
        }
        if let Some(from) = &copied_from {
            payload["cli_profile"] = json!(from.as_str());
        }
        output::emit(json_mode, "drive-client", payload, |_| {
            println!(
                "Stored OAuth client {} for Drive profile `{name}`. Sign in with `{}`.",
                client.id_hint(),
                self.login_command(&name)
            );
        });
        if let Some(path) = file {
            eprintln!(
                "note: the OAuth client is in the vault now; {} can be deleted",
                path.display()
            );
        }
        Ok(())
    }

    fn list(&self, json_mode: bool) -> Result<(), CliError> {
        let profiles = self.store.load()?;
        let mut items = Vec::new();
        for name in profiles.names() {
            let record: DriveProfile = profiles.settings(name)?;
            items.push(json!({
                "name": name.as_str(),
                "account": record.account,
                "signed_in": self.vault.contains(&token_entry(name))?,
                "scopes": record.scopes.iter().map(|s| Scope::short(s)).collect::<Vec<_>>(),
                "client": record.client_id.as_deref().map(id_hint),
            }));
        }
        if json_mode {
            output::json(&json!({"schema": "profile-list/v1", "profiles": items}));
        } else if items.is_empty() {
            eprintln!(
                "(no Drive profiles; add one with `{} login {} <NAME>`)",
                self.command, self.profile_flag
            );
        } else {
            let rows: Vec<Value> = items
                .iter()
                .map(|i| {
                    json!({
                        "name": i["name"],
                        "account": i["account"],
                        "signed_in": i["signed_in"],
                        "scopes": i["scopes"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")),
                    })
                })
                .collect();
            output::table(&rows);
        }
        Ok(())
    }

    fn remove(
        &self,
        name: &str,
        force: bool,
        interactive: bool,
        json_mode: bool,
    ) -> Result<(), CliError> {
        let name = self.parse_name(name)?;
        let configured = self.store.load()?;
        if !configured.contains(&name) {
            return Err(CliError::Usage(format!(
                "no Drive profile `{name}`; {}",
                self.configured_names()?
            )));
        }
        confirm::require_confirmable(
            force,
            interactive,
            &format!("removing Drive profile `{name}`"),
        )?;
        confirm::confirm(
            force,
            &format!("Remove Drive profile `{name}`, its sign-in and its OAuth client, from this machine?"),
        )?;
        self.sign_out(&name, false, true)?;
        output::emit(
            json_mode,
            "drive-profile-removed",
            json!({"profile": name.as_str(), "removed": true}),
            |_| println!("Removed Drive profile `{name}`."),
        );
        Ok(())
    }
}

/// Where a person ends an app's access by hand.
const PERMISSIONS_PAGE: &str = "https://myaccount.google.com/permissions";

/// What became of the grant at Google in a logout.
enum Grant {
    NotAsked,
    Revoked,
    /// Google no longer knew the token: revoked or expired before.
    AlreadyEnded,
    /// No sign-in, or none with a refresh token, was there to revoke.
    NothingStored,
    Failed(CliError),
}

/// The line a logout writes to stderr about the grant, where its result does
/// not say it. stderr is often kept in a log, so it does not name the Google
/// account; the error does.
fn grant_note(name: &ProfileName, done: &Result<bool, CliError>, grant: &Grant) -> Option<String> {
    let by_hand = format!("remove this app's access at {PERMISSIONS_PAGE}");
    match (done, grant) {
        (_, Grant::NotAsked) | (Ok(_), Grant::Revoked | Grant::Failed(_)) => None,
        (Err(_), Grant::Revoked) => Some(format!(
            "note: the grant of Drive profile `{name}` was revoked at Google; what failed is on \
             this machine"
        )),
        (Err(_), Grant::Failed(e)) => Some(format!(
            "warning: the grant of Drive profile `{name}` was not revoked at Google ({}), and \
             running this again cannot revoke it: {by_hand}",
            e.message()
        )),
        (_, Grant::AlreadyEnded) => Some(format!(
            "note: Google no longer had the grant of Drive profile `{name}`: it was revoked or \
             had expired"
        )),
        (Ok(_), Grant::NothingStored) => Some(format!(
            "warning: Drive profile `{name}` had no sign-in stored to revoke, so nothing was \
             revoked. If this app may still have access, {by_hand}"
        )),
        // The error says why. A token still stored is revoked by the next run.
        (Err(_), Grant::NothingStored) => None,
    }
}

/// What `status` says of a sign-in that is another account's. The profile's
/// address is the status's username; the other account's is not shown, since
/// stderr is often logged.
const ANOTHER_ACCOUNT: &str = "the stored sign-in is another Google account's, not this profile's";

/// Why a stored sign-in does not work, for `status` on stderr.
fn status_problem(e: &CliError) -> &str {
    match e.reason() {
        // Its message names both accounts.
        Some(Reason::AccountMismatch) => ANOTHER_ACCOUNT,
        _ => e.message(),
    }
}

/// Whether the profile was signed in and whether the grant was revoked, or the
/// error. `done` is the delete's result, with the record's when `forget`, and
/// its error comes first.
///
/// The token is gone once its delete worked, so a second run cannot revoke
/// anything. A failed revocation is therefore exit 1, whatever its cause: not 5
/// ("retry later") nor 3 ("sign in"). It names the Google account, which
/// `forget` has removed from the record by now. A run with nothing stored to
/// revoke is exit 0, because what a logout promises of this machine is so, as
/// it is without `--revoke`, and a clean-up script may run it twice; whether a
/// grant is left it cannot know, which [`grant_note`] says.
fn logout_result(
    name: &ProfileName,
    google_account: Option<&str>,
    forget: bool,
    done: Result<bool, CliError>,
    grant: Grant,
) -> Result<(bool, bool), CliError> {
    let signed_in = done?;
    let Grant::Failed(e) = grant else {
        return Ok((signed_in, matches!(grant, Grant::Revoked)));
    };
    let here = if forget {
        "is signed out and removed from this machine"
    } else {
        "is signed out on this machine"
    };
    let whose = google_account.unwrap_or("the Google account it signed in");
    Err(CliError::Other(format!(
        "Drive profile `{name}` {here}, but the grant of {whose} was not revoked at Google: {}. \
         Running this again cannot revoke it",
        e.message()
    ))
    .with_remedy(format!(
        "open {PERMISSIONS_PAGE} as {whose} and remove this app's access"
    )))
}

/// Revoke a token at Google: `true` when revoked, `false` when Google no
/// longer knew it (already revoked or expired).
fn revoke_at(endpoint: &str, token: &str) -> Result<bool, CliError> {
    pk_cli_core::transport::require_secure_url(endpoint)?;
    let http = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| CliError::Other(format!("failed to build the HTTP client: {e}")))?;
    let resp = http
        .post(endpoint)
        .form(&[("token", token)])
        .send()
        .map_err(|e| {
            CliError::Upstream(format!("revoking at Google failed: {}", e.without_url()))
        })?;
    match resp.status().as_u16() {
        200 => Ok(true),
        400 => Ok(false),
        s => Err(CliError::Upstream(format!("revoking at Google: HTTP {s}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The refusal names both accounts in its message, and `status` neither.
    #[test]
    fn status_names_no_other_account() {
        let e = CliError::Auth("recorded as a@example.test, stored b@example.test's".into());
        assert!(status_problem(&e).contains('@'));
        let e = e.because(Reason::AccountMismatch);
        assert!(!status_problem(&e).contains('@'));
    }

    #[test]
    fn a_logout_reports_each_way_its_two_halves_can_end() {
        let name = ProfileName::parse("home").unwrap();
        let email = "person@example.test";
        let held = || Err(CliError::Upstream("the lock is held".into()));
        let offline = || Grant::Failed(CliError::Upstream("HTTP 503".into()));
        let note = |done: Result<bool, CliError>, grant| grant_note(&name, &done, &grant);

        for forget in [false, true] {
            let result = |done, grant| logout_result(&name, Some(email), forget, done, grant);
            assert_eq!(result(Ok(true), Grant::NotAsked), Ok((true, false)));
            assert_eq!(result(Ok(true), Grant::Revoked), Ok((true, true)));
            assert_eq!(result(Ok(true), Grant::AlreadyEnded), Ok((true, false)));
            assert_eq!(result(Ok(false), Grant::NothingStored), Ok((false, false)));

            let err = result(Ok(true), offline()).unwrap_err();
            assert_eq!((err.exit_code(), err.reason()), (1, None));
            let (message, remedy) = (err.message(), err.remedy().unwrap());
            assert!(message.contains(email) && message.contains("HTTP 503"));
            assert_eq!(message.contains("removed from this machine"), forget);
            assert!(remedy.contains(email) && remedy.contains(PERMISSIONS_PAGE));

            for grant in [
                Grant::NotAsked,
                Grant::Revoked,
                Grant::AlreadyEnded,
                Grant::NothingStored,
                offline(),
            ] {
                assert_eq!(result(held(), grant).unwrap_err().exit_code(), 5);
            }
        }
        // A profile whose record never had the account.
        let err = logout_result(&name, None, false, Ok(true), offline()).unwrap_err();
        assert!(err.remedy().unwrap().contains(PERMISSIONS_PAGE));

        // Said by the result, or not asked.
        assert_eq!(note(Ok(true), Grant::NotAsked), None);
        assert_eq!(note(Ok(true), Grant::Revoked), None);
        assert_eq!(note(Ok(true), offline()), None);
        assert_eq!(note(held(), Grant::NotAsked), None);
        assert_eq!(note(held(), Grant::NothingStored), None);
        let revoked = note(held(), Grant::Revoked).unwrap();
        assert!(revoked.contains("was revoked at Google"), "{revoked}");
        let failed = note(held(), offline()).unwrap();
        assert!(failed.contains("was not revoked"), "{failed}");
        assert!(failed.contains(PERMISSIONS_PAGE), "{failed}");
        let nothing = note(Ok(false), Grant::NothingStored).unwrap();
        assert!(nothing.contains("nothing was revoked"), "{nothing}");
        assert!(nothing.contains(PERMISSIONS_PAGE), "{nothing}");
        for done in [Ok(true), held()] {
            let ended = note(done, Grant::AlreadyEnded).unwrap();
            assert!(ended.contains("no longer had the grant"), "{ended}");
        }
    }
}
