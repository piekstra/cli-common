//! Template family CLI (SPEC v1). Copy this crate to start a new one: it
//! wires every pk-cli-* crate into the standard surface — `auth`, `config`,
//! `self-update`, `completions`, `info` — plus two domain profiles: utility/v1
//! (`summary`, `balance`, `bills list`) and documents/v1 (`documents list`),
//! to show the shared DTOs in use, and a plain `devices` noun showing the
//! generic list/get/mutate mechanisms (`emit_list`, `resolve::pick`, the
//! `confirm` gate). Credentials show both 1Password paths: `auth login --op`
//! (or a configured `op_ref`) at login, and a `SecretResolver` walking env,
//! keychain and 1Password in the configured `secret_sources` order when
//! `summary` needs the credential. `auth key` is the first call after an
//! install: the one command sure to read the keychain, saying whether macOS
//! asked. `--version` and `info` say which commit the binary was built from
//! (`version!`, `build_info!`). The `state` noun keeps small files in the
//! owner's Drive (`pk-cli-drive`): a mounted folder (`data_root`) or a
//! Drive folder through the Drive API (`drive`, signed in with `drive
//! login`) behind the stale-while-revalidate read cache, with `state sync`
//! as the background refresh's child. `auth login
//! --browser` is the browser sign-in (`pk-cli-browser`) a bot-protected
//! portal offers: a Chrome window the owner signs in through, in a profile
//! the CLI keeps so the portal remembers the device (`--fresh-profile` for
//! a one-off scratch one, `auth status` reports it, `auth logout` removes
//! it), and the web session read back out of it. The demo portal keeps its
//! tokens in `localStorage`, so the profile keeps only its cookies. `mcp`
//! serves the demo devices as MCP tools
//! (`pk-cli-mcp`) over stdio, for Claude and other MCP clients.
//!
//! Every command that touches an account takes the required global
//! `--profile <NAME>` (DESIGN.md §2.5): there is no default profile, and a
//! command run without it fails naming the profiles that exist. `profiles
//! list|add|rename|remove|adopt` manages them; `--help`, `--version`,
//! `info`, `profiles`, `self-update`, `completions` and `mcp` need none
//! (`state` and `drive` carry their own Drive profile).

use std::sync::Arc;

use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::Shell;
use pk_cli_auth::refresh_lock::RefreshLock;
use pk_cli_auth::vault::KeyStore;
use pk_cli_auth::{key, AuthStatus, KeyArgs, LoginArgs, LogoutArgs, SetCredentialArgs};
use pk_cli_browser::{BrowserArgs, BrowserError, Capture, Captured, Confirm, HostRule, Launch};
use pk_cli_config::profile::command::{update_in, Change, DropEntry, ProfileHost, ProfilesCommand};
use pk_cli_config::profile::{
    DefaultHelp, FlagHelp, ProfileArg, Profiles, StorageName, StoredProfile,
};
use pk_cli_config::ConfigStore;
use pk_cli_core::info::{AuthInfo, CliInfo};
use pk_cli_core::{confirm, output, resolve, CliError, CommonArgs};
use pk_cli_documents::Document;
use pk_cli_drive::google::{Drive, DriveArgs, DriveCli, DriveSpec, Scope};
use pk_cli_drive::{cache, Backend, CachedRemote, Kind};
use pk_cli_secrets::{
    CredentialStore, OnePassword, OpArgs, OpRef, SecretResolver, SecretSpec, SourceOrder,
};
use pk_cli_selfupdate::{SelfUpdateArgs, Updater};
use pk_cli_utility::{Paged, RangeArgs, Statement, UtilitySummary};
use serde::{Deserialize, Serialize};

mod mcp;

const BIN: &str = "example-cli";
const REPO: &str = "piekstra/cli-common";
const CONFIG_KEYS: &str = "username, account, op_ref, secret_sources, data_root, drive";
/// How this CLI mounts the Drive sign-in commands, for their remedies.
const DRIVE_COMMAND: &str = "example-cli drive";

/// Example member of the piekstra CLI family (conforms to piekstra-cli/1).
#[derive(Parser, Debug)]
// `--version` says what the binary was built from; `-V` is the version alone.
#[command(
    name = BIN,
    version,
    long_version = pk_cli_core::version!(),
    about,
    long_about = None
)]
struct Cli {
    #[command(flatten)]
    common: CommonArgs,

    #[command(flatten)]
    profile: ProfileArg,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Credential management and session status.
    #[command(subcommand)]
    Auth(AuthCmd),
    /// The profiles (one account each) this CLI keeps: list, add, rename,
    /// remove, adopt.
    #[command(subcommand)]
    Profiles(ProfilesCommand),
    /// Non-secret settings.
    #[command(subcommand)]
    Config(ConfigCmd),
    /// Account overview: amount due and due date (utility-summary/v1).
    Summary,
    /// Same DTO as `summary` — the profile's second entry point.
    Balance,
    /// Bills/statements (utility/v1 profile).
    #[command(subcommand)]
    Bills(BillsCmd),
    /// Published documents (documents/v1 profile).
    #[command(subcommand)]
    Documents(DocumentsCmd),
    /// Devices — a plain (non-profile) noun: list, resolve a reference, mutate.
    #[command(subcommand)]
    Devices(DevicesCmd),
    /// Small state files in the owner's Drive (mount or Drive folder).
    State(StateArgs),
    /// Drive sign-ins for `state`: one Google account per profile.
    Drive(DriveArgs),
    /// Serve this CLI's tools to Claude and other MCP clients over stdio.
    Mcp(pk_cli_mcp::McpArgs),
    /// Update to the latest release from GitHub.
    SelfUpdate(SelfUpdateArgs),
    /// Print a shell completion script.
    Completions { shell: Shell },
    /// Machine-readable capability discovery (cli-info/v1).
    Info,
}

#[derive(Subcommand, Debug)]
enum AuthCmd {
    /// Store the demo credential in the OS keychain (with --browser, a session
    /// captured from a browser sign-in).
    Login(LoginCmd),
    /// Report credential/session state (auth-status/v1).
    Status,
    /// Read the stored credential from the keychain once, past every cache,
    /// and say what the keychain did (auth-key/v1).
    Key(KeyArgs),
    /// Clear the session and the browser profile a --browser sign-in keeps;
    /// --forget also removes the stored credential.
    Logout(LogoutArgs),
    /// Raw keychain write for rotation / headless setup.
    SetCredential(SetCredentialArgs),
}

/// The standard login flags plus `--op` and `--browser`. `OpArgs` and
/// `BrowserArgs` are flattened beside `LoginArgs` rather than inside it, so
/// CLIs that build `LoginArgs` by hand keep compiling.
#[derive(clap::Args, Debug)]
struct LoginCmd {
    #[command(flatten)]
    login: LoginArgs,
    #[command(flatten)]
    op: OpArgs,
    #[command(flatten)]
    browser: BrowserArgs,
}

/// The demo portal's web session: its single-page app keeps it in
/// `localStorage` once the owner is signed in. A real CLI names its
/// provider's app host and storage key (DESIGN.md §2.2).
fn browser_session() -> Result<Capture, CliError> {
    Ok(Capture::new("Example", HostRule::exact("app.example.com")?)
        .expression("localStorage.getItem('session') || null")
        .hint("password and any code")
        .confirm(confirm_session))
}

/// The capture's confirm hook. A real CLI confirms the candidate with one
/// provider read before the tab closes, answering `NotYet` on an auth
/// error; the demo portal has no read, so it checks the session's shape. A
/// named function rather than a closure, so the unit tests below run it on
/// a `Captured` built by hand.
fn confirm_session(candidate: &Captured) -> Confirm {
    match candidate.value() {
        Some(session) if session.expose().contains("access_token") => Confirm::Ready,
        _ => Confirm::NotYet("the stored session holds no access token yet".into()),
    }
}

#[derive(Subcommand, Debug)]
enum BillsCmd {
    /// List statements, newest first (statement-list/v1).
    #[command(visible_alias = "ls")]
    List(RangeArgs),
}

#[derive(Subcommand, Debug)]
enum DocumentsCmd {
    /// List published documents, newest first (document-list/v1).
    #[command(visible_alias = "ls")]
    List(RangeArgs),
    // A real CLI adds `download <ID> -o <PATH>` (document-download/v1) here;
    // the demo has no files to stream, so it shows the list shape only.
}

#[derive(Subcommand, Debug)]
enum DevicesCmd {
    /// List devices (device-list/v1 — a plain list, no paging).
    #[command(visible_alias = "ls")]
    List,
    /// Show one device by name, id, or a unique part of its name (device/v1).
    Get { device: String },
    /// Rename a device. Asks first unless --force; exit 6 when it cannot ask.
    Rename {
        device: String,
        name: String,
        /// Skip the confirmation prompt (required when non-interactive).
        #[arg(long)]
        force: bool,
    },
}

#[derive(clap::Args, Debug)]
struct StateArgs {
    /// Read straight from Drive, bypassing the read cache (writes
    /// still update it). Same as `EXAMPLE_CLI_NO_CACHE=1`.
    #[arg(long, global = true)]
    no_cache: bool,
    #[command(subcommand)]
    cmd: StateCmd,
}

#[derive(Subcommand, Debug)]
enum StateCmd {
    /// Print a state file (state-file/v1). Exit 4 when it does not exist.
    Get { rel: String },
    /// Write a state file from stdin.
    Put { rel: String },
    /// List the files under a folder, recursively (state-entry-list/v1).
    #[command(visible_alias = "ls")]
    List {
        #[arg(default_value = "")]
        rel: String,
    },
    /// Wipe the read cache (`--clear`); hidden: the background refresh.
    Sync(StateSyncArgs),
}

/// `state sync`. The revalidate arguments are what
/// `pk_cli_drive::cache::SpawnRevalidator` passes; they are hidden because
/// only the cache runs them.
#[derive(clap::Args, Debug)]
struct StateSyncArgs {
    /// Wipe the read cache for the configured Drive folder.
    #[arg(long)]
    clear: bool,
    #[arg(long, hide = true, value_name = "REL", conflicts_with_all = ["clear", "revalidate_listing"])]
    revalidate_file: Option<String>,
    #[arg(long, hide = true, value_name = "REL", conflicts_with = "clear")]
    revalidate_listing: Option<String>,
    #[arg(long, hide = true, value_name = "SPEC")]
    remote_spec: Option<String>,
}

#[derive(Subcommand, Debug)]
enum ConfigCmd {
    /// Print the resolved config file path.
    Path,
    /// Show the effective configuration.
    Show,
    /// Set a config key (e.g. `config set account 123`).
    Set { key: String, value: String },
    /// Remove a config key.
    Unset { key: String },
}

/// A demo record for the `devices` noun. A real CLI reads these from its
/// provider; the mechanisms below do not care where they came from.
#[derive(Debug, Clone, Serialize)]
struct Device {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    room: Option<String>,
}

fn demo_devices() -> Vec<Device> {
    let dev = |id: &str, name: &str, room: Option<&str>| Device {
        id: id.into(),
        name: name.into(),
        room: room.map(str::to_string),
    };
    vec![
        dev("H6076_AA11BB22", "Office Lamp", Some("Office")),
        dev("KP115_CC33DD44", "Desk Plug", Some("Office")),
        dev("H6159_EE55FF66", "Kitchen Strip", None),
    ]
}

/// `<REF>` may be a name, an id (any case), or a unique part of a name;
/// a tie is exit 4 naming the candidates, never a silent first pick.
fn find_device<'a>(devices: &'a [Device], q: &str) -> Result<&'a Device, CliError> {
    resolve::pick(devices, q, |d| vec![d.id.clone()], |d| &d.name, "device")
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Config {
    #[serde(skip_serializing_if = "Option::is_none")]
    username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    account: Option<String>,
    /// Where 1Password keeps the password (`op://vault/item/field`).
    #[serde(skip_serializing_if = "Option::is_none")]
    op_ref: Option<OpRef>,
    /// Source order for runtime reads, e.g. `op,keychain` (default
    /// `env,keychain,op`).
    #[serde(skip_serializing_if = "Option::is_none")]
    secret_sources: Option<SourceOrder>,
    /// A local folder for `state` — a Drive-for-desktop mount, or any dir.
    #[serde(skip_serializing_if = "Option::is_none")]
    data_root: Option<String>,
    /// A Drive folder for `state` (`gdrive:<profile>/<folder id>`), signed
    /// in with `drive login --profile <profile>`; preferred over `data_root`
    /// when both are set.
    #[serde(skip_serializing_if = "Option::is_none")]
    drive: Option<String>,
    /// The retired rclone remote for `state`. Still read, so `state` can
    /// name it rather than report no store, and `config unset remote`
    /// removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    remote: Option<String>,
    /// The profiles, one per account; every account command names one.
    #[serde(default, skip_serializing_if = "Profiles::is_empty")]
    profiles: Profiles,
}

/// The username at the provider: what `auth status` shows.
fn username(cfg: &Config) -> &str {
    cfg.username.as_deref().unwrap_or("demo")
}

/// The keychain account a profile's credential is kept under: the account
/// the CLI used before it had profiles, for the profile that adopted it, so
/// its grant carries over; else `<storage name>/<username>`, which a rename
/// leaves as it is. A CLI with a vault uses `pk_cli_auth::profile::Slot`
/// instead, which keeps every profile but an adopted one in the vault and so
/// adds no keychain item per profile. A key, never shown as the username.
fn credential_account(cfg: &Config, profile: &StoredProfile) -> String {
    match profile.legacy_credential() {
        Some(legacy) => legacy.to_string(),
        None => profile.storage().entry(username(cfg)),
    }
}

/// Store a sign-in, unless its profile was removed while it ran.
fn store_credential(
    store: &ConfigStore,
    creds: &dyn KeyStore,
    lock: &RefreshLock,
    profile: &StoredProfile,
    account: &str,
    secret: &pk_cli_secrets::Secret,
) -> Result<(), CliError> {
    pk_cli_auth::profile::store_signin(
        lock,
        || Ok(store.load::<Config>()?.profiles),
        profile,
        |_name| creds.set(account, secret),
    )
}

/// `auth login --browser`: `capture` opens Chrome on `profile`'s browser
/// profile and reads the session, which is stored. `profiles remove` can run
/// while this waits for the lock or for the person, so the profile is checked
/// before Chrome starts, and a browser profile made after the removal
/// deleted its own is deleted here: nothing else would find it.
fn sign_in_through_browser(
    store: &ConfigStore,
    creds: &dyn KeyStore,
    lock: &RefreshLock,
    profile: &StoredProfile,
    account: &str,
    capture: impl FnOnce() -> Result<pk_cli_secrets::Secret, CliError>,
    forget_browser: impl FnOnce(&StorageName) -> Result<bool, BrowserError>,
) -> Result<(), CliError> {
    lock.before_signin()?;
    store.load::<Config>()?.profiles.holder(profile)?;
    let stored = capture()
        .and_then(|session| store_credential(store, creds, lock, profile, account, &session));
    if stored.is_err() {
        // A config that does not read does not say that it is gone.
        let now = store.load::<Config>();
        if now.is_ok_and(|cfg| cfg.profiles.holder(profile).is_err()) {
            if let Err(e) = forget_browser(profile.storage()) {
                eprintln!("warning: the removed profile's browser profile is still here: {e}");
            }
        }
    }
    stored
}

/// `auth status`, from what was found.
fn auth_status(cfg: &Config, stored: bool, browser_profile: Option<bool>) -> AuthStatus {
    let mut status = AuthStatus::new(true, false, pk_cli_auth::AuthMethod::Password);
    status.username = Some(username(cfg).to_string());
    status.account = cfg.account.clone();
    status.credential_in_keychain = Some(stored);
    status.authenticated = stored;
    status.browser_profile = browser_profile;
    status
}

/// The `profiles` command's view of this CLI: profiles in its config, and
/// one keychain item per profile.
struct Host<'a> {
    store: &'a ConfigStore,
    creds: &'a dyn KeyStore,
    /// What a sign-in is stored under, so a removal and a sign-in of one
    /// profile cannot cross. Made when it is needed: it has no place without
    /// a home directory, and no other change to the profiles needs it.
    lock: &'a dyn Fn() -> Result<RefreshLock, CliError>,
    /// Removes the browser profile kept for a profile: under the per-user
    /// data dir in the binary, under a temp root in the tests.
    forget_browser: &'a dyn Fn(&StorageName) -> Result<bool, BrowserError>,
}

impl ProfileHost for Host<'_> {
    type Help = DefaultHelp;
    fn bin(&self) -> &str {
        BIN
    }
    fn load(&self) -> Result<Profiles, CliError> {
        Ok(self.store.load::<Config>()?.profiles)
    }
    fn save(&self, profiles: &Profiles) -> Result<(), CliError> {
        self.update(&mut |now| {
            *now = profiles.clone();
            Ok(())
        })
    }
    /// The profiles live in the config file other commands write too, so
    /// every change is the store's locked read-modify-write.
    fn update(&self, change: Change<'_>) -> Result<(), CliError> {
        update_in(self.store, |cfg: &mut Config| &mut cfg.profiles, change)
    }
    fn remove_data(&self, gone: &StoredProfile, drop_entry: DropEntry<'_>) -> Result<(), CliError> {
        // The browser profile first: it is the step that refuses (a Chrome
        // still open on it), and refusing then leaves everything in place.
        (self.forget_browser)(gone.storage())?;
        let account = credential_account(&self.store.load()?, gone);
        (self.lock)()?.forget_then(
            || self.creds.delete(&account),
            || {
                // Again for a sign-in that opened Chrome since. Quick with
                // the lock held: it is gone already, or it is removed or
                // refused at once, never waited for.
                (self.forget_browser)(gone.storage())?;
                drop_entry()
            },
        )?;
        Ok(())
    }
    fn legacy_credential(&self) -> Result<Option<String>, CliError> {
        // Before profiles the credential's account was the username. Look
        // for it without raising a dialog; only where the keychain would
        // need the person (a build not yet granted) does `adopt` ask, once,
        // and the owner runs `adopt` at the keyboard.
        let user = username(&self.store.load()?).to_string();
        let present = match self.creds.get_quiet(&user)? {
            pk_cli_secrets::QuietRead::Found(_) => true,
            pk_cli_secrets::QuietRead::Absent => false,
            _ => self.creds.get(&user)?.is_some(),
        };
        Ok(present.then_some(user))
    }
}

/// What replaces the retired `remote` key: a Drive sign-in and folder.
const DRIVE_SETUP: &str = "`example-cli drive login --profile <name>`, then \
     `example-cli config set drive gdrive:<name>/<folder id>`";

/// The Drive sign-ins: this CLI's own OAuth client and tokens in its vault,
/// `drive.file` unless a login asks for more.
fn drive_cli() -> Result<DriveCli, CliError> {
    Ok(
        DriveCli::new(BIN, env!("CARGO_PKG_VERSION"), DRIVE_COMMAND)?
            .default_scopes(&[Scope::File]),
    )
}

/// The Drive folder at `spec` — one constructor, so the background
/// refresh's child reads exactly what its parent read.
fn state_remote(spec: &str) -> Result<Drive, CliError> {
    drive_cli()?.drive(&DriveSpec::parse(spec)?)
}

/// The cache policy: `EXAMPLE_CLI_CACHE_*` from the environment, plus the
/// `--no-cache` flag.
fn state_cache_policy(no_cache: bool) -> cache::CachePolicy {
    let mut policy = cache::CachePolicy::from_env(BIN);
    policy.bypass_reads |= no_cache;
    policy
}

/// The store `state` works on: the Drive folder behind the read cache when
/// one is configured, else the mount.
fn state_backend(cfg: &Config, no_cache: bool) -> Result<Backend, CliError> {
    if let Some(spec) = &cfg.drive {
        let Some(dir) = cache::cache_dir_for(BIN, spec) else {
            return Ok(Backend::Drive(state_remote(spec)?));
        };
        let policy = state_cache_policy(no_cache);
        let mut cached = CachedRemote::new(state_remote(spec)?, dir, policy);
        if let Some(r) = cache::background_revalidator(&policy, &["state", "sync"], spec) {
            cached = cached.with_revalidator(r);
        }
        return Ok(Backend::CachedDrive(cached));
    }
    if cfg.remote.is_some() {
        return Err(CliError::Usage(format!(
            "config key `remote` (an rclone remote) is no longer read — \
             {DRIVE_SETUP}, and `{BIN} config unset remote`"
        )));
    }
    match &cfg.data_root {
        Some(root) => Ok(Backend::Mount(root.into())),
        None => Err(CliError::Usage(format!(
            "no state store configured — `{BIN} config set data_root <dir>`, or {DRIVE_SETUP}"
        ))),
    }
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(&cli) {
        std::process::exit(output::fail(&e, cli.common.json));
    }
}

fn run(cli: &Cli) -> Result<(), CliError> {
    let store = ConfigStore::new(BIN);
    let creds = CredentialStore::for_binary(BIN);

    match &cli.command {
        Command::Profiles(cmd) => pk_cli_config::profile::command::run(
            cmd,
            &Host {
                store: &store,
                creds: &creds,
                lock: &|| RefreshLock::for_binary(BIN),
                forget_browser: &|storage| pk_cli_browser::forget_named_profile(BIN, storage),
            },
            &cli.common,
        ),
        Command::Auth(cmd) => auth(cli, cmd, &store, &creds),
        Command::Config(cmd) => config(cli, cmd, &store),
        Command::Summary | Command::Balance => {
            // A real CLI resolves its profile, then its credential, before
            // the provider call.
            let cfg: Config = store.load()?;
            let profile = cli.profile.require(&cfg.profiles, BIN)?;
            let profile = cfg.profiles.stored(&profile)?;
            let spec = SecretSpec::new(credential_account(&cfg, &profile))
                .env("EXAMPLE_CLI_PASSWORD")
                .op(cfg.op_ref.clone());
            let resolved = SecretResolver::new(&creds)
                .order(cfg.secret_sources.clone().unwrap_or_default())
                .resolve(&spec)?
                .ok_or_else(|| {
                    CliError::Auth(format!(
                        "no credential stored; run `{BIN} {}`",
                        DefaultHelp::sign_in(profile.name())
                    ))
                })?;
            if cli.common.verbose {
                eprintln!("credential from {}", resolved.source);
            }
            let mut dto = UtilitySummary::new(pk_cli_core::Money::usd("42.00"));
            dto.due_date = Some("2026-08-01".into());
            pk_cli_utility::emit(&dto, cli.common.json);
            Ok(())
        }
        Command::Bills(BillsCmd::List(range)) => {
            range.validate()?;
            cli.profile
                .require(&store.load::<Config>()?.profiles, BIN)?;
            let statements = vec![
                Statement {
                    id: "2026-07".into(),
                    date: Some("2026-07-15".into()),
                    amount: pk_cli_core::Money::usd("42.00"),
                    due_date: Some("2026-08-01".into()),
                    paid: Some(false),
                },
                Statement {
                    id: "2026-06".into(),
                    date: Some("2026-06-15".into()),
                    amount: pk_cli_core::Money::usd("39.75"),
                    due_date: Some("2026-07-01".into()),
                    paid: Some(true),
                },
            ];
            let n = range.limit.unwrap_or(u32::MAX) as usize;
            Paged::new("statement", statements.into_iter().take(n).collect()).emit(cli.common.json);
            Ok(())
        }
        Command::Documents(DocumentsCmd::List(range)) => {
            range.validate()?;
            cli.profile
                .require(&store.load::<Config>()?.profiles, BIN)?;
            let mut stmt = Document::new("2026-07", "July 2026 Statement");
            stmt.date = Some("2026-07-15".into());
            stmt.category = Some("statement".into());
            stmt.file = Some("2026-07-statement.pdf".into());
            let mut tax = Document::new("2025-1098", "2025 Form 1098");
            tax.date = Some("2026-01-31".into());
            tax.category = Some("tax".into());
            tax.file = Some("2025-1098.pdf".into());
            let docs = vec![stmt, tax];
            let n = range.limit.unwrap_or(u32::MAX) as usize;
            Paged::new("document", docs.into_iter().take(n).collect()).emit(cli.common.json);
            Ok(())
        }
        Command::Devices(cmd) => {
            cli.profile
                .require(&store.load::<Config>()?.profiles, BIN)?;
            devices(cli, cmd)
        }
        Command::State(args) => state(cli, args, &store),
        Command::Drive(args) => drive_cli()?.run(
            &args.command,
            args.profile.as_deref(),
            cli.common.json,
            cli.common.interactive(),
        ),
        Command::Mcp(args) => pk_cli_mcp::run(args, mcp::ExampleTools),
        Command::SelfUpdate(args) => Updater {
            repo: REPO.into(),
            binary: BIN.into(),
            target: env!("BUILD_TARGET").into(),
            current: env!("CARGO_PKG_VERSION").into(),
        }
        .run_noting(
            args,
            cli.common.json,
            cli.common.quiet,
            &pk_cli_mcp::restart_note(BIN),
        ),
        Command::Completions { shell } => {
            clap_complete::generate(*shell, &mut Cli::command(), BIN, &mut std::io::stdout());
            Ok(())
        }
        Command::Info => {
            let info = CliInfo::new(
                BIN,
                env!("CARGO_PKG_VERSION"),
                &format!("https://github.com/{REPO}"),
                AuthInfo {
                    required: true,
                    method: "password".into(),
                    login_hint: Some(format!("{BIN} {}", DefaultHelp::SIGN_IN)),
                },
                &[
                    "summary",
                    "balance",
                    "bills",
                    "documents",
                    "devices",
                    "state",
                    "drive",
                    "mcp",
                ],
            )
            .with_profiles(&[pk_cli_utility::PROFILE, pk_cli_documents::PROFILE])
            .with_build(pk_cli_core::build_info!());
            output::json(&serde_json::to_value(&info).expect("CliInfo serializes to JSON"));
            Ok(())
        }
    }
}

fn auth(
    cli: &Cli,
    cmd: &AuthCmd,
    store: &ConfigStore,
    creds: &CredentialStore,
) -> Result<(), CliError> {
    let cfg: Config = store.load()?;
    // What the command started for: a sign-in checks it again when it stores.
    let profile = cfg
        .profiles
        .stored(&cli.profile.require(&cfg.profiles, BIN)?)?;
    let user = credential_account(&cfg, &profile);
    match cmd {
        AuthCmd::Login(LoginCmd {
            login: args,
            op,
            browser,
        }) => {
            // Flags first: a refused combination never reaches the keychain.
            if browser.browser
                && (args.source.stdin || args.source.from_env.is_some() || op.op.is_some())
            {
                return Err(CliError::Usage(
                    "--browser takes the session from the browser; drop --stdin, --from-env and --op"
                        .into(),
                ));
            }
            if creds.get(&user)?.is_some() && !args.overwrite {
                return Err(CliError::Usage(
                    "a credential is already stored; pass --overwrite to replace it".into(),
                ));
            }
            let lock = RefreshLock::for_binary(BIN)?;
            if browser.browser {
                let capture = || {
                    pk_cli_browser::capture(
                        Launch::new(BIN)
                            .profile_name(profile.storage())
                            .url("https://app.example.com/login")
                            // The demo portal keeps its tokens in `localStorage`
                            // (`browser_session`).
                            .clear_site_storage(true)
                            .fresh_profile(browser.fresh_profile)
                            .quiet(cli.common.quiet),
                        &browser_session()?,
                        pk_cli_browser::DEFAULT_TIMEOUT,
                    )?
                    .into_value()
                    .ok_or_else(|| CliError::Other("the capture read no session".into()))
                };
                // `browser_session`'s confirm hook is where a real CLI
                // verifies the session with one provider read; it stores
                // it as one JSON item.
                sign_in_through_browser(
                    store,
                    creds,
                    &lock,
                    &profile,
                    &user,
                    capture,
                    |storage| pk_cli_browser::forget_named_profile(BIN, storage),
                )?;
                eprintln!("session captured from the browser and stored in the OS keychain");
                return Ok(());
            }
            lock.before_signin()?;
            let prompt = if args.non_interactive {
                None
            } else {
                Some("Password")
            };
            // No explicit source: a configured 1Password reference comes
            // before the prompt.
            let explicit = args.source.stdin || args.source.from_env.is_some();
            let op = match (&op.op, &cfg.op_ref) {
                (None, Some(r)) if !explicit => OpArgs::reference(r.clone()),
                _ => op.clone(),
            };
            let secret = args.source.read_with_op(&op, &OnePassword::new(), prompt)?;
            store_credential(store, creds, &lock, &profile, &user, &secret)?;
            eprintln!("credential stored in the OS keychain");
            Ok(())
        }
        AuthCmd::Status => {
            let stored = creds.get(&user)?.is_some();
            let browser = browser_profile_status(|| {
                pk_cli_browser::named_profile_exists(BIN, profile.storage())
            });
            auth_status(&cfg, stored, browser).emit(cli.common.json);
            Ok(())
        }
        AuthCmd::Key(args) => {
            // A CLI that keeps a vault checks its key instead:
            // `Vault::for_binary(BIN)?.check_key(args)`.
            let keys: Arc<dyn KeyStore> = Arc::new(CredentialStore::for_binary(BIN));
            // `auth key` takes a profile here, so its remedy names one.
            let code = key::check_item(&keys, &user, args, |_| Ok(()))?
                .in_command(&format!("{BIN} auth key --profile {}", profile.name()))
                .emit(cli.common.json);
            if code != 0 {
                // The report is the one document; an error would be another.
                std::process::exit(code);
            }
            Ok(())
        }
        AuthCmd::Logout(args) => {
            if args.forget {
                // This profile's only: the config holds the others, and where
                // each one's sign-in is kept.
                RefreshLock::forget_for_binary(BIN, || creds.delete(&user))?;
            }
            // Last, so a refusal (its window still open) leaves the rest
            // done.
            eprintln!(
                "{}",
                logout_browser(|| {
                    pk_cli_browser::forget_named_profile(BIN, profile.storage())
                })?
            );
            Ok(())
        }
        AuthCmd::SetCredential(args) => {
            if creds.get(&user)?.is_some() && !args.overwrite {
                return Err(CliError::Usage(
                    "a credential is already stored; pass --overwrite to replace it".into(),
                ));
            }
            let lock = RefreshLock::for_binary(BIN)?;
            lock.before_signin()?;
            let secret = args.source.read(None)?;
            store_credential(store, creds, &lock, &profile, &user, &secret)?;
            eprintln!("credential stored");
            Ok(())
        }
    }
}

/// `auth status`'s browser field: whether a `--browser` sign-in keeps a
/// profile here. `auth status` works whatever state the CLI is in, so a
/// profile that needs repair is a warning on stderr and leaves the field out.
/// The check is passed in: the binary binds it to `named_profile_exists`, the
/// tests to `named_profile_exists_in` under a temp dir, so a test never reads
/// the owner's real data dir.
fn browser_profile_status(exists: impl FnOnce() -> Result<bool, BrowserError>) -> Option<bool> {
    match exists() {
        Ok(kept) => Some(kept),
        Err(e) => {
            eprintln!("warning: {e}");
            None
        }
    }
}

/// `auth logout`'s browser step. The profile a `--browser` sign-in keeps
/// holds the portal's own cookies (its remembered device and session), so a
/// logout removes it too and the next sign-in starts signed out. The
/// removal is passed in: the binary binds it to `forget_named_profile`, the
/// tests to `forget_named_profile_in` under a temp dir, so a test never removes
/// the owner's real profile. Returns the status line.
fn logout_browser(forget: impl FnOnce() -> Result<bool, BrowserError>) -> Result<String, CliError> {
    let removed = forget()?;
    Ok(format!(
        "logged out{}",
        if removed {
            "; browser profile removed"
        } else {
            ""
        }
    ))
}

fn devices(cli: &Cli, cmd: &DevicesCmd) -> Result<(), CliError> {
    let json = cli.common.json;
    let value = |d: &Device| {
        serde_json::to_value(d).map_err(|e| CliError::Other(format!("serializing device: {e}")))
    };
    match cmd {
        DevicesCmd::List => {
            let rows = demo_devices()
                .iter()
                .map(value)
                .collect::<Result<Vec<_>, _>>()?;
            output::emit_list(json, "device", rows, &["id", "name", "room"]);
            Ok(())
        }
        DevicesCmd::Get { device } => {
            let all = demo_devices();
            output::emit_one(json, "device", value(find_device(&all, device)?)?);
            Ok(())
        }
        DevicesCmd::Rename {
            device,
            name,
            force,
        } => {
            // Gate first: a driver that forgot --force gets exit 6 before any
            // keychain or network work (SPEC §1.3).
            confirm::require_confirmable(*force, cli.common.interactive(), "renaming a device")?;
            let all = demo_devices(); // a real CLI: session, then the provider read
            let d = find_device(&all, device)?;
            confirm::confirm(*force, &format!("Rename \"{}\" to \"{name}\"?", d.name))?;
            // A real CLI sends the write here, then reads the device back and
            // emits what it read — never the write's status code.
            let mut renamed = d.clone();
            renamed.name = name.clone();
            output::emit_one(json, "device", value(&renamed)?);
            Ok(())
        }
    }
}

fn state(cli: &Cli, args: &StateArgs, store: &ConfigStore) -> Result<(), CliError> {
    let json = cli.common.json;
    let cfg: Config = store.load()?;
    if let StateCmd::Sync(sync) = &args.cmd {
        return state_sync(json, &cfg, sync, args.no_cache);
    }
    let backend = state_backend(&cfg, args.no_cache)?;
    match &args.cmd {
        StateCmd::Get { rel } => {
            let content = backend.read_file(rel)?.ok_or_else(|| {
                CliError::NotFound(format!("{}: no such file", backend.display_path(rel)))
            })?;
            let payload = serde_json::json!({
                "rel": rel,
                "location": backend.display_path(rel),
                "content": content,
            });
            output::emit(json, "state-file", payload, |p| {
                print!("{}", p["content"].as_str().unwrap_or_default());
            });
            Ok(())
        }
        StateCmd::Put { rel } => {
            let mut content = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut content)
                .map_err(|e| CliError::Other(format!("reading stdin: {e}")))?;
            backend.write_file(rel, &content)?;
            // Read back, never trust the write's status (SPEC §1.3).
            let stored = backend.read_file(rel)?.unwrap_or_default();
            let payload = serde_json::json!({
                "rel": rel,
                "location": backend.display_path(rel),
                "bytes": stored.len(),
            });
            output::emit(json, "state-write", payload, |p| {
                eprintln!(
                    "wrote {} bytes to {}",
                    p["bytes"],
                    p["location"].as_str().unwrap_or("")
                );
            });
            Ok(())
        }
        StateCmd::List { rel } => {
            let rows = backend
                .list_entries(rel)?
                .iter()
                .map(|e| serde_json::to_value(e).unwrap_or_default())
                .collect();
            output::emit_list(json, "state-entry", rows, &["rel", "size", "modified"]);
            Ok(())
        }
        StateCmd::Sync(_) => unreachable!("handled above"),
    }
}

/// `state sync`: the background refresh a stale cached read spawns, or
/// `--clear`.
fn state_sync(
    json: bool,
    cfg: &Config,
    args: &StateSyncArgs,
    no_cache: bool,
) -> Result<(), CliError> {
    let spec = args
        .remote_spec
        .as_ref()
        .or(cfg.drive.as_ref())
        .ok_or_else(|| {
            CliError::Usage(
                "`state sync` manages the read cache of a Drive folder, and none is configured"
                    .into(),
            )
        })?;
    let target = match (&args.revalidate_file, &args.revalidate_listing) {
        (Some(rel), _) => Some((Kind::File, rel)),
        (None, Some(rel)) => Some((Kind::Listing, rel)),
        (None, None) => None,
    };
    let dir = cache::cache_dir_for(BIN, spec).ok_or_else(|| {
        CliError::Other("cannot resolve a cache directory (is $HOME set?)".into())
    })?;
    if let Some((kind, rel)) = target {
        // Built exactly as the parent built its cache.
        let policy = state_cache_policy(no_cache);
        let outcome = cache::run_revalidation(state_remote(spec)?, dir.clone(), policy, kind, rel)?;
        let payload = serde_json::json!({
            "cache_dir": dir.display().to_string(),
            "revalidated": { "kind": kind.as_str(), "rel": rel, "outcome": outcome.as_str() },
        });
        output::emit(json, "state-sync", payload, |_| {
            eprintln!("{} {rel}: {}", kind.as_str(), outcome.as_str());
        });
        return Ok(());
    }
    if !args.clear {
        return Err(CliError::Usage(
            "nothing to do — pass --clear to wipe the read cache".into(),
        ));
    }
    if dir.exists() {
        std::fs::remove_dir_all(&dir)
            .map_err(|e| CliError::Other(format!("clearing cache {}: {e}", dir.display())))?;
    }
    let payload = serde_json::json!({ "cache_dir": dir.display().to_string(), "cleared": true });
    output::emit(json, "state-sync", payload, |_| {
        eprintln!("cache cleared: {}", dir.display());
    });
    Ok(())
}

fn config(cli: &Cli, cmd: &ConfigCmd, store: &ConfigStore) -> Result<(), CliError> {
    match cmd {
        ConfigCmd::Path => {
            println!("{}", store.path()?.display());
            Ok(())
        }
        ConfigCmd::Show => {
            let cfg: Config = store.load()?;
            let v = serde_json::to_value(&cfg).unwrap_or_default();
            if cli.common.json {
                output::json(&v);
            } else {
                output::render(&v);
            }
            Ok(())
        }
        ConfigCmd::Set { key, value } => store.update(|cfg: &mut Config| {
            match key.as_str() {
                "username" => cfg.username = Some(value.clone()),
                "account" => cfg.account = Some(value.clone()),
                "op_ref" => cfg.op_ref = Some(value.parse().map_err(CliError::Usage)?),
                "secret_sources" => {
                    cfg.secret_sources = Some(value.parse().map_err(CliError::Usage)?)
                }
                "data_root" => cfg.data_root = Some(value.clone()),
                "drive" => cfg.drive = Some(DriveSpec::parse(value)?.to_string()),
                "remote" => {
                    return Err(CliError::Usage(format!(
                        "`remote` (an rclone remote) is retired — {DRIVE_SETUP}"
                    )))
                }
                other => {
                    return Err(CliError::Usage(format!(
                        "unknown config key `{other}` (known: {CONFIG_KEYS})"
                    )))
                }
            }
            Ok(())
        }),
        ConfigCmd::Unset { key } => store.update(|cfg: &mut Config| {
            match key.as_str() {
                "username" => cfg.username = None,
                "account" => cfg.account = None,
                "op_ref" => cfg.op_ref = None,
                "secret_sources" => cfg.secret_sources = None,
                "data_root" => cfg.data_root = None,
                "drive" => cfg.drive = None,
                "remote" => cfg.remote = None,
                other => {
                    return Err(CliError::Usage(format!(
                        "unknown config key `{other}` (known: {CONFIG_KEYS})"
                    )))
                }
            }
            Ok(())
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temp directory of the test's own, removed when it ends.
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "example-cli-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn name(n: &str) -> pk_cli_config::profile::ProfileName {
        pk_cli_config::profile::ProfileName::parse(n).unwrap()
    }

    /// A sign-in stays with its profile through a rename, with nothing moved;
    /// a new profile under the freed name has none of it; and removing that
    /// one leaves the renamed one's alone.
    #[test]
    fn a_renamed_profile_keeps_its_sign_in_and_a_new_one_never_gets_it() {
        let tmp = Scratch::new("rename");
        let root = tmp.0.join("browser");
        let store = ConfigStore::new(BIN)
            .with_override(Some(tmp.0.join("config.json")))
            .with_lock_dir(&tmp.0);
        let keys = pk_cli_auth::vault::MemoryKeys::new();
        let forget =
            |storage: &StorageName| pk_cli_browser::forget_named_profile_in(&root, BIN, storage);
        let lock = || Ok(RefreshLock::at(tmp.0.join("refresh.lock")));
        let host = || Host {
            store: &store,
            creds: &keys,
            lock: &lock,
            forget_browser: &forget,
        };
        let run = |cmd: ProfilesCommand| {
            let common = CommonArgs {
                json: true,
                quiet: true,
                ..CommonArgs::default()
            };
            pk_cli_config::profile::command::run(&cmd, &host(), &common)
        };
        let add = |n: &str| run(ProfilesCommand::Add { name: n.into() }).unwrap();
        let account = |n: &str| {
            let cfg: Config = store.load().unwrap();
            credential_account(&cfg, &cfg.profiles.stored(&name(n)).unwrap())
        };

        add("work");
        keys.set(
            &account("work"),
            &pk_cli_secrets::Secret::new("work-secret"),
        )
        .unwrap();
        run(ProfilesCommand::Rename {
            from: "work".into(),
            to: "job".into(),
        })
        .unwrap();
        add("work");
        let read = |n: &str| {
            keys.get(&account(n))
                .unwrap()
                .map(|s| s.expose().to_string())
        };
        assert_eq!(read("job").as_deref(), Some("work-secret"));
        assert_eq!(read("work"), None);

        run(ProfilesCommand::Remove {
            name: "work".into(),
            force: true,
        })
        .unwrap();
        assert_eq!(read("job").as_deref(), Some("work-secret"));

        // A sign-in started before its profile was removed stores nothing.
        let cfg: Config = store.load().unwrap();
        let signing_in = cfg.profiles.stored(&name("job")).unwrap();
        let user = credential_account(&cfg, &signing_in);
        run(ProfilesCommand::Remove {
            name: "job".into(),
            force: true,
        })
        .unwrap();
        add("job");
        let late = store_credential(
            &store,
            &keys,
            &lock().unwrap(),
            &signing_in,
            &user,
            &pk_cli_secrets::Secret::new("late"),
        );
        assert!(late.unwrap_err().to_string().contains("was removed"));
        assert!(keys.get(&user).unwrap().is_none());
        assert_eq!(read("job"), None);
    }

    /// Where a kept browser profile is under a test's `root`.
    fn browser_dir(root: &std::path::Path, storage: &StorageName) -> std::path::PathBuf {
        root.join("piekstra.example-cli")
            .join(format!("browser-profile-{storage}"))
    }

    /// `profiles remove` while `auth login --browser` runs leaves no browser
    /// profile, wherever the sign-in has got to.
    #[test]
    fn a_removal_during_a_browser_sign_in_leaves_no_browser_profile() {
        let tmp = Scratch::new("browser-race");
        let root = tmp.0.join("browser");
        let store = ConfigStore::new(BIN)
            .with_override(Some(tmp.0.join("config.json")))
            .with_lock_dir(&tmp.0);
        let keys = pk_cli_auth::vault::MemoryKeys::new();
        let lock = || RefreshLock::at(tmp.0.join("refresh.lock"));
        let forget =
            |storage: &StorageName| pk_cli_browser::forget_named_profile_in(&root, BIN, storage);
        let run = |cmd: ProfilesCommand, forget_browser: &dyn Fn(&StorageName) -> _| {
            let host = Host {
                store: &store,
                creds: &keys,
                lock: &|| Ok(lock()),
                forget_browser,
            };
            let common = CommonArgs {
                json: true,
                quiet: true,
                ..CommonArgs::default()
            };
            pk_cli_config::profile::command::run(&cmd, &host, &common).unwrap()
        };
        let remove = || ProfilesCommand::Remove {
            name: "adult1".into(),
            force: true,
        };
        let add = || {
            let cmd = ProfilesCommand::Add {
                name: "adult1".into(),
            };
            run(cmd, &forget);
            let cfg: Config = store.load().unwrap();
            cfg.profiles.stored(&name("adult1")).unwrap()
        };
        // Chrome makes its profile when it opens.
        let open = |p: &StoredProfile| {
            std::fs::create_dir_all(browser_dir(&root, p.storage())).unwrap();
        };
        let session = || Ok(pk_cli_secrets::Secret::new("session"));
        let sign_in = |p: &StoredProfile, capture: &dyn Fn() -> Result<_, CliError>| {
            sign_in_through_browser(&store, &keys, &lock(), p, "acct", capture, forget)
        };

        // Removed before Chrome starts: it does not start.
        let profile = add();
        run(remove(), &forget);
        let late = sign_in(&profile, &|| panic!("Chrome started for a removed profile"));
        assert!(late.unwrap_err().to_string().contains("was removed"));

        // Removed between that check and Chrome's start, so the removal
        // found no browser profile to delete.
        let profile = add();
        let late = sign_in(&profile, &|| {
            run(remove(), &forget);
            open(&profile);
            session()
        });
        assert!(late.unwrap_err().to_string().contains("was removed"));
        assert!(keys.get("acct").unwrap().is_none());
        assert!(!browser_dir(&root, profile.storage()).exists());

        // Chrome opened after the removal's first delete: deleted again
        // before the entry goes, with the lock held.
        let profile = add();
        let calls = std::cell::Cell::new(0);
        run(remove(), &|storage| {
            let gone = forget(storage);
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                open(&profile);
            } else {
                assert!(lock().try_hold(|| Ok(())).unwrap().is_none());
            }
            gone
        });
        assert_eq!(calls.get(), 2);
        assert!(!browser_dir(&root, profile.storage()).exists());

        // A sign-in that fails for another reason keeps the browser profile,
        // and with it the remembered device.
        let profile = add();
        let failed = sign_in(&profile, &|| {
            open(&profile);
            Err(CliError::Other("closed".into()))
        });
        assert!(failed.unwrap_err().to_string().contains("closed"));
        assert!(browser_dir(&root, profile.storage()).exists());
    }

    /// `auth status` shows the configured username, never the key the
    /// credential is stored under.
    #[test]
    fn auth_status_shows_the_username_and_no_storage_name() {
        let mut cfg = Config {
            username: Some("user@example.com".into()),
            ..Config::default()
        };
        cfg.profiles.add(name("adult1"));
        cfg.profiles
            .rename(&name("adult1"), &name("adult2"))
            .unwrap();
        let profile = cfg.profiles.stored(&name("adult2")).unwrap();
        assert!(credential_account(&cfg, &profile).starts_with("adult1."));
        let json = auth_status(&cfg, true, Some(false)).to_json();
        assert_eq!(json["username"], "user@example.com");
        assert!(!json.to_string().contains("adult1"), "{json}");
    }

    /// `profiles add` in several processes' worth of threads, and another
    /// command storing a setting at the same moment, all land: the host's
    /// `update` is the store's locked one.
    #[test]
    fn concurrent_profile_changes_and_settings_all_land() {
        let tmp = Scratch::new("concurrent");
        let path = tmp.0.join("config.json");
        let lock_dir = tmp.0.as_path();
        const ADDERS: usize = 6;
        let barrier = std::sync::Barrier::new(ADDERS + 1);
        std::thread::scope(|scope| {
            for i in 0..ADDERS {
                let (path, barrier) = (&path, &barrier);
                scope.spawn(move || {
                    let store = ConfigStore::new(BIN)
                        .with_override(Some(path.clone()))
                        .with_lock_dir(lock_dir);
                    let keys = pk_cli_auth::vault::MemoryKeys::new();
                    let host = Host {
                        store: &store,
                        creds: &keys,
                        lock: &|| Ok(RefreshLock::at(lock_dir.join("refresh.lock"))),
                        forget_browser: &|_| Ok(false),
                    };
                    let common = CommonArgs {
                        json: true,
                        quiet: true,
                        ..CommonArgs::default()
                    };
                    barrier.wait();
                    pk_cli_config::profile::command::run(
                        &ProfilesCommand::Add {
                            name: format!("p{i}"),
                        },
                        &host,
                        &common,
                    )
                    .unwrap();
                });
            }
            let (path, barrier) = (&path, &barrier);
            scope.spawn(move || {
                let store = ConfigStore::new(BIN)
                    .with_override(Some(path.clone()))
                    .with_lock_dir(lock_dir);
                barrier.wait();
                store
                    .update(|cfg: &mut Config| {
                        cfg.account = Some("acct-1".into());
                        Ok(())
                    })
                    .unwrap();
            });
        });
        let cfg: Config = ConfigStore::new(BIN)
            .with_override(Some(path))
            .load()
            .unwrap();
        assert_eq!(cfg.profiles.names().count(), ADDERS);
        assert_eq!(cfg.account.as_deref(), Some("acct-1"));
    }

    /// A config written before the Drive API store can still hold `remote`:
    /// `state` names it rather than reading `data_root` or reporting no store.
    #[test]
    fn a_leftover_rclone_remote_is_named_rather_than_ignored() {
        let cfg = Config {
            remote: Some("gdrive:State".into()),
            data_root: Some("/tmp/state".into()),
            ..Config::default()
        };
        let Err(CliError::Usage(msg)) = state_backend(&cfg, false) else {
            panic!("a config with only `remote` must be a usage error");
        };
        assert!(msg.contains("`remote`"), "{msg}");
        assert!(msg.contains("drive login"), "{msg}");
        assert!(msg.contains("config unset remote"), "{msg}");

        let none = Config::default();
        let Err(CliError::Usage(msg)) = state_backend(&none, false) else {
            panic!("no store is a usage error");
        };
        assert!(msg.starts_with("no state store configured"), "{msg}");
    }

    /// The capture `pk-cli-browser` checks before Chrome starts, checked
    /// offline.
    #[test]
    fn the_browser_capture_is_well_formed() {
        let capture = browser_session().unwrap();
        capture.validate().unwrap();
        assert_eq!(capture.label(), "Example");
    }

    /// The confirm hook on a `Captured` built by hand, through
    /// `pk-cli-browser`'s `test-util` feature (a dev-dependency in
    /// Cargo.toml, so the binary is built without it).
    #[test]
    fn the_confirm_hook_waits_for_an_access_token() {
        let candidate = |session: Option<&str>| {
            let built = Captured::for_test("Example", "app.example.com");
            match session {
                Some(session) => built.value(session),
                None => built,
            }
            .build()
        };
        let signed_in = candidate(Some(r#"{"access_token":"dummy-access"}"#));
        assert!(matches!(confirm_session(&signed_in), Confirm::Ready));
        for session in [Some(r#"{"refresh_token":"dummy-refresh"}"#), None] {
            match confirm_session(&candidate(session)) {
                Confirm::NotYet(reason) => {
                    assert_eq!(reason, "the stored session holds no access token yet")
                }
                other => panic!("{session:?} must keep the wait going: {other:?}"),
            }
        }
    }

    /// `--fresh-profile` is refused beside any other source, at parse time, so
    /// nothing runs with the flag ignored.
    #[test]
    fn a_fresh_profile_without_the_browser_flag_is_a_usage_error() {
        for args in [
            &["example-cli", "auth", "login", "--fresh-profile"][..],
            &["example-cli", "auth", "login", "--fresh-profile", "--stdin"][..],
        ] {
            let err = Cli::try_parse_from(args).unwrap_err();
            assert_eq!(err.exit_code(), 2, "{args:?}");
        }
        let cli = Cli::try_parse_from([
            "example-cli",
            "auth",
            "login",
            "--browser",
            "--fresh-profile",
        ])
        .unwrap();
        let Command::Auth(AuthCmd::Login(login)) = cli.command else {
            panic!("parsed as auth login");
        };
        assert!(login.browser.browser && login.browser.fresh_profile);
    }

    /// The status's browser field on a temp dir through `test-util`'s
    /// `named_profile_exists_in`, the seam a CLI's status tests use so they never
    /// read the owner's real data dir.
    #[test]
    fn auth_status_reports_the_kept_browser_profile() {
        let root = std::env::temp_dir().join(format!("example-cli-status-{}", std::process::id()));
        let storage = StorageName::parse("adult1.0").unwrap();
        let exists = || pk_cli_browser::named_profile_exists_in(&root, BIN, &storage);
        assert_eq!(browser_profile_status(exists), Some(false));
        assert!(!root.exists(), "asking creates nothing");

        let profile = browser_dir(&root, &storage);
        std::fs::create_dir_all(&profile).unwrap();
        assert_eq!(browser_profile_status(exists), Some(true));

        let mut status = auth_status(&Config::default(), false, browser_profile_status(exists));
        assert_eq!(status.to_json()["browser_profile"], true);

        // A profile that needs repair does not fail the status: the field
        // is left out, and the rest of the status still reports.
        std::fs::remove_dir(&profile).unwrap();
        std::fs::write(&profile, "x").unwrap();
        status.browser_profile = browser_profile_status(exists);
        assert!(status.to_json().get("browser_profile").is_none());
        assert_eq!(status.to_json()["schema"], "auth-status/v1");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The logout's browser step on a temp dir through `test-util`'s
    /// `forget_named_profile_in`, the seam a CLI's logout tests use so they never
    /// remove the owner's real profile.
    #[test]
    fn logout_removes_the_kept_browser_profile() {
        let root = std::env::temp_dir().join(format!("example-cli-logout-{}", std::process::id()));
        let storage = StorageName::parse("adult1.0").unwrap();
        let profile = browser_dir(&root, &storage);
        std::fs::create_dir_all(profile.join("Default")).unwrap();
        let other = browser_dir(&root, &StorageName::parse("adult2.0").unwrap());
        std::fs::create_dir_all(&other).unwrap();
        let forget = || pk_cli_browser::forget_named_profile_in(&root, BIN, &storage);
        assert_eq!(
            logout_browser(forget).unwrap(),
            "logged out; browser profile removed"
        );
        assert!(!profile.exists());
        assert!(other.exists(), "another profile's stays");
        assert_eq!(logout_browser(forget).unwrap(), "logged out");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
