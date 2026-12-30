//! `<bin> self-update` — self-update from GitHub Releases (SPEC v1 §1.2).
//!
//! `--check` reports whether a newer version exists without installing;
//! otherwise the running binary is downloaded for this platform and replaced
//! in place. Release assets are named `<bin>-<target-triple>.tar.gz`; bake
//! the triple in with a two-line `build.rs`:
//!
//! ```no_run
//! // build.rs
//! println!("cargo:rustc-env=BUILD_TARGET={}", std::env::var("TARGET").unwrap());
//! ```
//!
//! ## macOS: the release-signed build
//!
//! On macOS a CLI's own release build is not what gets installed when a
//! release-signed one exists. cli-common's `sign.yml` signs each listed
//! repo's macOS assets with the `pk-cli-release` certificate and the hardened
//! runtime, and publishes them as the cli-common release
//! `signed-<bin>-v<version>`, with the same asset names. `self-update` takes
//! that build, checks it against the requirement `pk-keyread` pins
//! (identifier `<bin>`, that certificate, the hardened runtime, every
//! architecture), and installs it as it is, never re-signed: that signature
//! is what lets the CLI read its vault key through `pk-keyread` without a
//! dialog. A signed build that fails the check is an error. With no signed
//! build yet, or when it cannot be fetched (said so on stderr), the CLI's own
//! build is installed and re-signed the way `scripts/dev-sign.sh` signs a
//! local build: see "The re-signed build" below. A CLI that is up to date but not
//! release-signed is told, by `--check` (`release_signed_available`) and by
//! `self-update`, when a release-signed build of its version exists. On a
//! terminal `self-update` asks before putting it in place; `-y` puts it in
//! place without asking; otherwise nothing is replaced, since the running
//! build may be a local one of the same version.
//!
//! ## macOS: the re-signed build
//!
//! The repository's own build is re-signed before it replaces the running
//! one, with the identity `scripts/dev-sign.sh` would choose:
//!
//! 1. `PK_SIGN_IDENTITY` when it is set (a certificate name or SHA-1 hash);
//! 2. else the first valid `Apple Development:` identity, by its SHA-1 hash;
//! 3. else the self-signed `pk-cli-codesign` identity;
//! 4. else none: the build stays ad hoc signed.
//!
//! The code identifier is set to `<bin>`, as a local build's is, so the
//! designated requirement a keychain item's access list checks is the same
//! for both. An Apple Development build carries a team ID, which a keychain
//! item's partition list records as `teamid:`: once its team was allowed,
//! every later build reads the item with no dialog. A `pk-cli-codesign` or
//! ad hoc build carries none, so the partition list pins its `cdhash:` and
//! macOS asks once per keychain item for each new build. When `codesign`
//! fails with one identity the next one in the list is tried. The
//! release-signed build is never re-signed.
//!
//! ## Private repos
//!
//! Public repos need nothing extra. For a private repo, export a GitHub
//! token before running `self-update` — `GITHUB_TOKEN` is checked first,
//! then `GH_TOKEN` (first non-empty wins; this crate never reads a token
//! from anywhere else — no keychain, no shelling out to `gh` — to stay
//! dependency-light and side-effect-free). With a token set, the release
//! lookup is authenticated and assets are downloaded through the GitHub API
//! asset endpoint (the only way to fetch a private release's assets); with
//! no token, behavior is unchanged from a public-repo check. The token is
//! never logged.

use std::io::{IsTerminal, Read};
use std::time::Duration;

use pk_cli_core::{output, CliError};
use serde_json::{json, Value};

/// The standard `self-update` flags (SPEC v1): `--check` and `-y`.
#[derive(clap::Args, Debug, Default, Clone)]
pub struct SelfUpdateArgs {
    /// Only report whether a newer release exists; don't install it.
    #[arg(long)]
    pub check: bool,
    /// Don't ask before replacing the binary. Only one replacement asks: an
    /// up-to-date build that is not release-signed by the release-signed
    /// build of the same version. Without a terminal and without `-y`, that
    /// one is only offered.
    #[arg(short = 'y', long)]
    pub yes: bool,
    /// Emit the result as JSON (also implied by a global --json flag).
    #[arg(long)]
    pub json: bool,
}

/// One CLI's update identity. `target` is the built target triple
/// (`env!("BUILD_TARGET")`), `current` is `env!("CARGO_PKG_VERSION")`.
pub struct Updater {
    /// GitHub `owner/repo`.
    pub repo: String,
    /// Binary name inside the release archive.
    pub binary: String,
    /// Substring identifying this platform's release asset — a target triple
    /// (`env!("BUILD_TARGET")`) or an `<os>-<arch>` pair, whatever the
    /// repo's release workflow names assets with.
    pub target: String,
    pub current: String,
}

/// `<os>-<arch>` (e.g. `macos-aarch64`) for repos whose release assets are
/// named that way instead of with a full target triple.
pub fn os_arch() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Discover a GitHub token for authenticated API calls: `GITHUB_TOKEN` first,
/// then `GH_TOKEN`; empty values are skipped. No other sources — no
/// keychain, no `gh` invocation — so this crate stays dependency-light and
/// side-effect-free. `None` means "no token", which keeps every call
/// unauthenticated and byte-identical to a public-repo check. Never logged.
fn github_token() -> Option<String> {
    github_token_from(|key| std::env::var(key).ok())
}

/// Pure precedence logic behind [`github_token`], parameterized over the
/// lookup so tests exercise it without touching the real environment.
fn github_token_from(lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
    ["GITHUB_TOKEN", "GH_TOKEN"]
        .into_iter()
        .find_map(|key| lookup(key).filter(|v| !v.is_empty()))
}

/// The GitHub API asset-download endpoint for asset `id` in `repo` — the
/// only URL that works for a private repo's release assets (a bare token
/// against `browser_download_url` does not).
fn asset_api_url(repo: &str, id: i64) -> String {
    format!("https://api.github.com/repos/{repo}/releases/assets/{id}")
}

/// The message for a 404 on `releases/latest`. With a token, 404 plainly
/// means no releases. Without one, it could also mean the repo is private
/// (GitHub 404s rather than 401/403 on private-repo release lookups to
/// unauthenticated callers), so the message names both possibilities.
fn no_releases_message(repo: &str, has_token: bool) -> String {
    if has_token {
        format!("no published releases for {repo} yet — build from source")
    } else {
        format!(
            "no published releases for {repo} yet — build from source (or the repo is private — export GITHUB_TOKEN to check private repos)"
        )
    }
}

pub struct UpdateCheck {
    pub current: String,
    pub latest: String,
    pub available: bool,
    pub release_url: Option<String>,
    /// On macOS, when nothing newer exists and this build is not
    /// release-signed: whether a release-signed build of this version
    /// exists, which `self-update -y` puts in its place. `None` otherwise,
    /// and when the lookup failed.
    pub release_signed_available: Option<bool>,
    /// That lookup failed (`"release_signed_lookup": "failed"`).
    pub release_signed_lookup_failed: bool,
    release: Value,
}

impl UpdateCheck {
    /// The `self-update/v1` DTO (SPEC v1 §1.4).
    pub fn to_json(&self) -> Value {
        let mut out = json!({
            "schema": "self-update/v1",
            "current": self.current,
            "latest": self.latest,
            "update_available": self.available,
            "release_url": self.release_url,
        });
        self.add_same_version(&mut out);
        out
    }

    /// The optional, additive `/v1` fields about a release-signed build of
    /// the running version.
    fn add_same_version(&self, out: &mut Value) {
        if let Some(signed) = self.release_signed_available {
            out["release_signed_available"] = json!(signed);
        }
        if self.release_signed_lookup_failed {
            out["release_signed_lookup"] = json!("failed");
        }
    }
}

impl Updater {
    fn ua(&self) -> String {
        format!("{}/{}", self.binary, self.current)
    }

    fn http(&self) -> Result<reqwest::blocking::Client, CliError> {
        reqwest::blocking::Client::builder()
            .user_agent(self.ua())
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| CliError::Other(format!("failed to build HTTP client: {e}")))
    }

    pub fn check(&self) -> Result<UpdateCheck, CliError> {
        let release = self.latest_release()?;
        let tag = release
            .get("tag_name")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let latest = tag.trim_start_matches('v').to_string();
        Ok(UpdateCheck {
            current: self.current.clone(),
            available: version_gt(&latest, &self.current),
            release_url: release
                .get("html_url")
                .and_then(|v| v.as_str())
                .map(String::from),
            release_signed_available: None,
            release_signed_lookup_failed: false,
            latest,
            release,
        })
    }

    /// Download the release asset for this platform and atomically replace
    /// the running binary. On macOS, the release-signed build when there is
    /// one (see the crate docs).
    pub fn install(&self, check: &UpdateCheck) -> Result<(), CliError> {
        self.install_from(check).map(drop)
    }

    fn install_from(&self, check: &UpdateCheck) -> Result<Source, CliError> {
        #[cfg(target_os = "macos")]
        let fallback = match self.signed_binary(&check.latest)? {
            Signed::Found(binary) => {
                replace_self(&self.binary, &binary, false)?;
                return Ok(Source::ReleaseSigned);
            }
            Signed::None => None,
            Signed::Unreachable(why) => Some(why),
        };
        #[cfg(not(target_os = "macos"))]
        let fallback = None;
        let token = github_token();
        let url = self
            .find_asset(&check.release)
            .and_then(|asset| self.asset_target(asset, token.as_deref()))
            .ok_or_else(|| {
                CliError::NotFound(format!(
                    "release v{} has no `{}-{}.tar.gz` asset",
                    check.latest, self.binary, self.target
                ))
            })?;
        let archive = self.download(&url, token.as_deref())?;
        let binary = self.extract_binary(&archive)?;
        let resigned = replace_self(&self.binary, &binary, true)?;
        Ok(Source::Repository(fallback, resigned))
    }

    /// The release-signed build of `version` for this platform, checked. A
    /// build that fails the check is an error, never a fallback.
    #[cfg(target_os = "macos")]
    fn signed_binary(&self, version: &str) -> Result<Signed, CliError> {
        let fetched = self
            .signed_release(version)
            .and_then(|release| match release {
                Some(release) => self.download_signed(&release),
                None => Ok(None),
            })
            .map_err(|e| e.to_string());
        let check = |binary: &[u8]| -> Result<(), String> {
            let dir = TempDir::new().map_err(|e| e.to_string())?;
            let path = dir.0.join(&self.binary);
            std::fs::write(&path, binary)
                .map_err(|e| format!("writing {}: {e}", path.display()))?;
            pk_keyread::code::check_file(&path, &self.binary, pk_keyread::CALLER_LEAF_SHA1)
                .map_err(|why| why.to_string())
        };
        signed_outcome(fetched, check, version)
    }

    /// cli-common's release of the release-signed build of `version`, or
    /// `None` when there is none. With a token it is sent, and on a 401 or
    /// 403 the lookup is made again without one: the release is public.
    #[cfg(target_os = "macos")]
    fn signed_release(&self, version: &str) -> Result<Option<Value>, CliError> {
        let url = format!(
            "https://api.github.com/repos/{SIGNED_REPO}/releases/tags/{}",
            signed_tag(&self.binary, version)
        );
        let http = self.http()?;
        let get = |token: Option<&str>| {
            let mut req = http
                .get(&url)
                .header("Accept", "application/vnd.github+json");
            if let Some(t) = token {
                req = req.header("Authorization", format!("Bearer {t}"));
            }
            req.send().map_err(|e| CliError::Upstream(e.to_string()))
        };
        let token = github_token();
        let mut resp = get(token.as_deref())?;
        if token.is_some() && matches!(resp.status().as_u16(), 401 | 403) {
            resp = get(None)?;
        }
        if resp.status().as_u16() == 404 {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(CliError::Upstream(format!(
                "GitHub API HTTP {} looking for the release-signed build",
                resp.status().as_u16()
            )));
        }
        let release: Value = resp
            .json()
            .map_err(|e| CliError::Other(format!("parsing GitHub release JSON: {e}")))?;
        Ok(self.find_asset(&release).is_some().then_some(release))
    }

    /// The unchecked binary in `release`'s asset for this platform.
    #[cfg(target_os = "macos")]
    fn download_signed(&self, release: &Value) -> Result<Option<Vec<u8>>, CliError> {
        let Some(url) = self
            .find_asset(release)
            .and_then(|asset| self.asset_target(asset, None))
        else {
            return Ok(None);
        };
        Ok(Some(self.extract_binary(&self.download(&url, None)?)?))
    }

    /// Whether the running binary is a release-signed build of this CLI.
    #[cfg(target_os = "macos")]
    fn running_release_signed(&self) -> bool {
        std::env::current_exe().is_ok_and(|exe| {
            pk_keyread::code::check_file(&exe, &self.binary, pk_keyread::CALLER_LEAF_SHA1).is_ok()
        })
    }

    /// For an up-to-date CLI: whether a release-signed build of this version
    /// could replace the running one.
    fn same_version_signed(&self, check: &UpdateCheck) -> SameVersion {
        #[cfg(target_os = "macos")]
        {
            if check.available || self.running_release_signed() {
                return SameVersion::NotApplicable;
            }
            match self.signed_release(&check.current) {
                Ok(Some(_)) => SameVersion::Exists,
                Ok(None) => SameVersion::Absent,
                Err(e) => SameVersion::Unreachable(e.to_string()),
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = check;
            SameVersion::NotApplicable
        }
    }

    /// The full standard `self-update` command: check, report, and (unless
    /// `--check`) install. `json_mode` is the global/local `--json` OR.
    pub fn run(&self, args: &SelfUpdateArgs, json_mode: bool, quiet: bool) -> Result<(), CliError> {
        self.run_inner(args, json_mode, quiet, None)
    }

    /// [`run`](Self::run), and once a new binary is in place, `note` on stderr
    /// (unless `quiet`): what the owner still has to do for it to take effect.
    /// `--check` and an up-to-date binary print no note.
    pub fn run_noting(
        &self,
        args: &SelfUpdateArgs,
        json_mode: bool,
        quiet: bool,
        note: &str,
    ) -> Result<(), CliError> {
        self.run_inner(args, json_mode, quiet, Some(note))
    }

    fn run_inner(
        &self,
        args: &SelfUpdateArgs,
        json_mode: bool,
        quiet: bool,
        note: Option<&str>,
    ) -> Result<(), CliError> {
        let json_mode = json_mode || args.json;
        let mut check = self.check()?;
        let same = self.same_version_signed(&check);
        match &same {
            SameVersion::Exists => check.release_signed_available = Some(true),
            SameVersion::Absent => check.release_signed_available = Some(false),
            SameVersion::Unreachable(_) => check.release_signed_lookup_failed = true,
            SameVersion::NotApplicable => {}
        }
        let say = |line: String| {
            if !quiet {
                eprintln!("{line}");
            }
        };
        let offer = format!(
            "a release-signed build of {} exists: `{} self-update -y` puts it in place of this \
             build, so its keychain reads stop asking",
            check.current, self.binary
        );
        if let SameVersion::Unreachable(why) = &same {
            say(format!(
                "could not look up the release-signed build of {}: {why}",
                check.current
            ));
        }

        if args.check {
            if json_mode {
                output::json(&check.to_json());
            } else if check.available {
                println!(
                    "update available: {} -> {} (run `{} self-update`)",
                    check.current, check.latest, self.binary
                );
            } else if same == SameVersion::Exists {
                println!("up to date ({}); {offer}", check.current);
            } else {
                println!("up to date ({})", check.current);
            }
            return Ok(());
        }

        let interactive = !json_mode && std::io::stdin().is_terminal();
        let mut planned = plan(
            check.available,
            same == SameVersion::Exists,
            args.yes,
            interactive,
        );
        if planned == Plan::AskSigned {
            let asked = format!(
                "{} {} is not release-signed, so macOS asks before it reads the keychain. Replace \
                 it with the release-signed build of {}?",
                self.binary, check.current, check.current
            );
            planned = if pk_cli_core::confirm::ask(&asked)? {
                Plan::SignedOfCurrent
            } else {
                Plan::OfferSigned
            };
        }
        match planned {
            Plan::UpToDate | Plan::OfferSigned | Plan::AskSigned => {
                say(format!("already up to date ({})", check.current));
                if planned == Plan::OfferSigned {
                    say(offer);
                }
                if json_mode {
                    let mut out = json!({ "updated": false, "version": check.current });
                    check.add_same_version(&mut out);
                    output::json(&out);
                }
                return Ok(());
            }
            Plan::SignedOfCurrent => {
                #[cfg(target_os = "macos")]
                match self.signed_binary(&check.current)? {
                    Signed::Found(binary) => {
                        replace_self(&self.binary, &binary, false)?;
                        say(format!(
                            "{}: replaced this build with the release-signed one of the same version",
                            check.current
                        ));
                        if json_mode {
                            output::json(&json!({
                                "updated": true,
                                "version": check.current,
                                "release_signed": true,
                            }));
                        }
                        return Ok(());
                    }
                    Signed::None => {
                        return Err(CliError::NotFound(format!(
                            "the release-signed build of {} has no asset for {}",
                            check.current, self.target
                        )))
                    }
                    Signed::Unreachable(why) => {
                        return Err(CliError::Upstream(format!(
                            "fetching the release-signed build of {}: {why}",
                            check.current
                        )))
                    }
                }
                #[cfg(not(target_os = "macos"))]
                unreachable!("only macOS has release-signed builds");
            }
            Plan::Update => {}
        }

        say(format!("downloading {} for {}…", check.latest, self.target));
        let source = self.install_from(&check)?;
        say(installed_message(&check.latest, note));
        if let (true, Source::Repository(why, resigned)) = (cfg!(target_os = "macos"), &source) {
            let reason = match why {
                Some(why) => format!(
                    "the release-signed build of v{} could not be fetched ({why})",
                    check.latest
                ),
                None => format!("no release-signed build of v{} yet", check.latest),
            };
            say(format!(
                "{reason}: installed the repository's own build, {}",
                resigned_note(resigned)
            ));
        }
        if json_mode {
            let mut result = json!({
                "updated": true,
                "version": check.latest,
                "release_signed": source == Source::ReleaseSigned,
            });
            if let (true, Source::Repository(_, resigned)) = (cfg!(target_os = "macos"), &source) {
                result["signed_with"] =
                    json!(resigned.signed_with.as_ref().map(SignIdentity::kind));
            }
            output::json(&result);
        }
        Ok(())
    }

    fn latest_release(&self) -> Result<Value, CliError> {
        let token = github_token();
        let url = format!("https://api.github.com/repos/{}/releases/latest", self.repo);
        let mut req = self
            .http()?
            .get(&url)
            .header("Accept", "application/vnd.github+json");
        if let Some(t) = &token {
            req = req.header("Authorization", format!("Bearer {t}"));
        }
        let resp = req.send().map_err(|e| CliError::Upstream(e.to_string()))?;
        if resp.status().as_u16() == 404 {
            return Err(CliError::NotFound(no_releases_message(
                &self.repo,
                token.is_some(),
            )));
        }
        if !resp.status().is_success() {
            return Err(CliError::Upstream(format!(
                "GitHub API HTTP {} checking for releases",
                resp.status().as_u16()
            )));
        }
        resp.json::<Value>()
            .map_err(|e| CliError::Other(format!("parsing GitHub release JSON: {e}")))
    }

    /// Find this platform's release asset (the `.tar.gz` whose name contains
    /// `self.target`) in a `releases/latest` (or single-release) JSON payload.
    fn find_asset<'a>(&self, release: &'a Value) -> Option<&'a Value> {
        release
            .get("assets")
            .and_then(|a| a.as_array())?
            .iter()
            .find(|a| {
                a.get("name")
                    .and_then(|n| n.as_str())
                    .map(|n| n.contains(self.target.as_str()) && n.ends_with(".tar.gz"))
                    .unwrap_or(false)
            })
    }

    /// Where to fetch an asset's bytes from, given the current auth state.
    ///
    /// With a token: the GitHub API asset endpoint (`asset_api_url`), which
    /// works for private repos and requires `Accept: application/octet-stream`
    /// plus the `Authorization` header (added in [`Updater::download`]).
    /// Without one: the plain `browser_download_url` — unauthenticated,
    /// exactly as before private-repo support existed, so public-repo
    /// behavior is unchanged.
    fn asset_target(&self, asset: &Value, token: Option<&str>) -> Option<String> {
        if token.is_some() {
            let id = asset.get("id").and_then(|v| v.as_i64())?;
            Some(asset_api_url(&self.repo, id))
        } else {
            asset
                .get("browser_download_url")
                .and_then(|u| u.as_str())
                .map(String::from)
        }
    }

    /// Fetch asset bytes from `url`. When `token` is `Some`, `url` is
    /// expected to be the API asset endpoint: sends `Accept:
    /// application/octet-stream` and `Authorization: Bearer <token>`.
    /// GitHub's asset endpoint responds with a redirect to a different host
    /// (its blob storage); reqwest's default redirect policy strips
    /// `Authorization` (and `Cookie`/`Proxy-Authorization`) on any cross-host
    /// hop (see `reqwest::redirect::remove_sensitive_headers`), so the token
    /// is never forwarded past api.github.com. When `token` is `None`, this
    /// sends a bare `GET` with no extra headers — byte-identical to the
    /// pre-private-repo-support request.
    fn download(&self, url: &str, token: Option<&str>) -> Result<Vec<u8>, CliError> {
        let mut req = self.http()?.get(url);
        if let Some(t) = token {
            req = req
                .header("Accept", "application/octet-stream")
                .header("Authorization", format!("Bearer {t}"));
        }
        let resp = req.send().map_err(|e| CliError::Upstream(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(CliError::Upstream(format!(
                "download failed: HTTP {}",
                resp.status().as_u16()
            )));
        }
        Ok(resp
            .bytes()
            .map_err(|e| CliError::Upstream(e.to_string()))?
            .to_vec())
    }

    fn names_binary(&self, file: &std::ffi::OsStr) -> bool {
        file == self.binary.as_str() || file == format!("{}.exe", self.binary).as_str()
    }

    /// Pull the named binary out of a `.tar.gz` archive. A Windows archive holds it as
    /// `<binary>.exe`, whatever `binary` says.
    fn extract_binary(&self, archive: &[u8]) -> Result<Vec<u8>, CliError> {
        let decoder = flate2::read::GzDecoder::new(archive);
        let mut tar = tar::Archive::new(decoder);
        let entries = tar
            .entries()
            .map_err(|e| CliError::Other(format!("reading update archive: {e}")))?;
        for entry in entries {
            let mut entry =
                entry.map_err(|e| CliError::Other(format!("reading archive entry: {e}")))?;
            let is_bin = entry
                .path()
                .ok()
                .and_then(|p| p.file_name().map(|n| self.names_binary(n)))
                .unwrap_or(false);
            if is_bin {
                let mut buf = Vec::new();
                entry
                    .read_to_end(&mut buf)
                    .map_err(|e| CliError::Other(format!("extracting binary: {e}")))?;
                return Ok(buf);
            }
        }
        Err(CliError::NotFound(format!(
            "the release archive did not contain a `{}` binary",
            self.binary
        )))
    }
}

/// Which build was installed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    /// cli-common's release-signed build, installed as it is.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    ReleaseSigned,
    /// The repository's own release asset; with why the release-signed one
    /// could not be fetched, when it was not simply absent, and how it was
    /// re-signed.
    Repository(Option<String>, Resigned),
}

/// The release-signed build of a version, as found.
#[derive(Debug)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum Signed {
    Found(Vec<u8>),
    None,
    /// The lookup or download failed: fall back, and say why.
    Unreachable(String),
}

/// For an up-to-date CLI, the release-signed build of its own version.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum SameVersion {
    /// Something newer exists, the running build is release-signed, or this
    /// is not macOS.
    NotApplicable,
    Exists,
    Absent,
    Unreachable(String),
}

/// What `self-update` does.
#[derive(Debug, PartialEq, Eq)]
enum Plan {
    UpToDate,
    Update,
    /// Nothing newer, the running build is not release-signed, and a
    /// release-signed build of its version exists, with no terminal to ask
    /// on: say so, and that `-y` installs it. It may be a local build of the
    /// same version, so it is never replaced without being asked.
    OfferSigned,
    /// As above, on a terminal: ask.
    AskSigned,
    /// As above, with `-y` or a yes: put the release-signed build in its
    /// place.
    SignedOfCurrent,
}

fn plan(available: bool, same_version_signed: bool, yes: bool, interactive: bool) -> Plan {
    match (available, same_version_signed, yes, interactive) {
        (true, ..) => Plan::Update,
        (false, false, ..) => Plan::UpToDate,
        (false, true, true, _) => Plan::SignedOfCurrent,
        (false, true, false, true) => Plan::AskSigned,
        (false, true, false, false) => Plan::OfferSigned,
    }
}

/// The release-signed build as found: a fetch that failed falls back
/// (`Unreachable`), a build that fails `check` is an error.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn signed_outcome(
    fetched: Result<Option<Vec<u8>>, String>,
    check: impl FnOnce(&[u8]) -> Result<(), String>,
    version: &str,
) -> Result<Signed, CliError> {
    let binary = match fetched {
        Ok(Some(binary)) => binary,
        Ok(None) => return Ok(Signed::None),
        Err(why) => return Ok(Signed::Unreachable(why)),
    };
    check(&binary).map_err(|why| {
        CliError::Other(format!(
            "the release-signed build of v{version} failed its signature check ({why}); \
             nothing was installed"
        ))
    })?;
    Ok(Signed::Found(binary))
}

/// The cli-common repository whose releases hold the release-signed builds.
#[cfg(target_os = "macos")]
const SIGNED_REPO: &str = "piekstra/cli-common";

/// The cli-common release holding `bin`'s release-signed `version`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn signed_tag(bin: &str, version: &str) -> String {
    format!("signed-{bin}-v{}", version.trim_start_matches('v'))
}

/// A new private directory for a downloaded build being checked, removed
/// on drop.
#[cfg(target_os = "macos")]
struct TempDir(std::path::PathBuf);

#[cfg(target_os = "macos")]
impl TempDir {
    fn new() -> Result<TempDir, CliError> {
        use std::os::unix::fs::DirBuilderExt;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("pk-selfupdate-{}-{nanos:x}", std::process::id()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| CliError::Other(format!("creating {}: {e}", dir.display())))?;
        Ok(TempDir(dir))
    }
}

#[cfg(target_os = "macos")]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Write the new binary next to the current one and atomically swap it in,
/// re-signed when `resign` (see the crate docs). Returns how it was re-signed.
fn replace_self(binary_name: &str, binary: &[u8], resign: bool) -> Result<Resigned, CliError> {
    let exe = std::env::current_exe()
        .map_err(|e| CliError::Other(format!("locating current executable: {e}")))?;
    let dir = exe.parent().unwrap_or_else(|| std::path::Path::new("."));
    let tmp = dir.join(format!(".{binary_name}-update.tmp"));
    std::fs::write(&tmp, binary)
        .map_err(|e| CliError::Other(format!("writing new binary to {}: {e}", tmp.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| CliError::Other(format!("setting permissions: {e}")))?;
    }
    #[cfg(target_os = "macos")]
    let resigned = if resign {
        resign_stable_identity(&tmp, binary_name)
    } else {
        Resigned::default()
    };
    #[cfg(not(target_os = "macos"))]
    let resigned = {
        let _ = resign;
        Resigned::default()
    };
    let result = self_replace::self_replace(&tmp)
        .map_err(|e| CliError::Other(format!("replacing the running binary: {e}")));
    let _ = std::fs::remove_file(&tmp);
    result.map(|()| resigned)
}

/// The self-signed family identity (`cli-common/scripts/setup-dev-signing.sh`),
/// used when the keychain holds no Apple Development identity.
const SELF_SIGNED_IDENTITY: &str = "pk-cli-codesign";

/// The prefix of an Apple Development certificate's name in
/// `security find-identity`.
const APPLE_DEVELOPMENT_PREFIX: &str = "Apple Development: ";

/// An identity a repository build is re-signed with.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum SignIdentity {
    /// `PK_SIGN_IDENTITY`, as given: a certificate name or SHA-1 hash.
    Override(String),
    /// An Apple Development certificate, by its SHA-1 hash.
    AppleDevelopment(String),
    /// [`SELF_SIGNED_IDENTITY`].
    SelfSigned,
}

impl SignIdentity {
    /// What `codesign --sign` is given.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn argument(&self) -> &str {
        match self {
            SignIdentity::Override(id) | SignIdentity::AppleDevelopment(id) => id,
            SignIdentity::SelfSigned => SELF_SIGNED_IDENTITY,
        }
    }

    /// `signed_with` in `self-update --json`.
    fn kind(&self) -> &'static str {
        match self {
            SignIdentity::Override(_) => "override",
            SignIdentity::AppleDevelopment(_) => "apple_development",
            SignIdentity::SelfSigned => "self_signed",
        }
    }

    /// The identity as the note after an install names it.
    fn label(&self) -> String {
        match self {
            SignIdentity::Override(id) => format!("PK_SIGN_IDENTITY ({id})"),
            SignIdentity::AppleDevelopment(_) => "the Apple Development identity".to_string(),
            SignIdentity::SelfSigned => SELF_SIGNED_IDENTITY.to_string(),
        }
    }
}

/// How a repository build was re-signed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Resigned {
    /// The identity `codesign` accepted; `None`: left ad hoc signed.
    signed_with: Option<SignIdentity>,
    /// Identities `codesign` refused before that, in the order tried.
    rejected: Vec<SignIdentity>,
    /// `security find-identity` could not be run or failed, so only
    /// `PK_SIGN_IDENTITY` could be tried.
    listing_failed: bool,
}

/// Tries `identities` in order with `sign`, stopping at the first it accepts.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn resign_with(
    identities: Vec<SignIdentity>,
    listing_failed: bool,
    mut sign: impl FnMut(&SignIdentity) -> bool,
) -> Resigned {
    let mut resigned = Resigned {
        listing_failed,
        ..Resigned::default()
    };
    for identity in identities {
        if sign(&identity) {
            resigned.signed_with = Some(identity);
            break;
        }
        resigned.rejected.push(identity);
    }
    resigned
}

/// `codesign`'s arguments before the path. `-i`: without it the identifier
/// comes from the temporary file's name, and the designated requirement no
/// longer matches a local build's.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn codesign_args<'a>(identity: &'a SignIdentity, binary_name: &'a str) -> [&'a str; 5] {
    ["--force", "--sign", identity.argument(), "-i", binary_name]
}

/// The identities to re-sign with, best first, chosen as
/// `scripts/dev-sign.sh` chooses: `PK_SIGN_IDENTITY` alone when it is set;
/// otherwise the first Apple Development identity in `find_identity` (the
/// output of `security find-identity -v -p codesigning`), then
/// `pk-cli-codesign`, each only when listed.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn sign_identities(find_identity: &str, override_id: Option<&str>) -> Vec<SignIdentity> {
    if let Some(id) = override_id.map(str::trim).filter(|id| !id.is_empty()) {
        return vec![SignIdentity::Override(id.to_string())];
    }
    let listed: Vec<(&str, &str)> = find_identity.lines().filter_map(identity_line).collect();
    let mut identities = Vec::new();
    if let Some((hash, _)) = listed
        .iter()
        .find(|(_, name)| name.starts_with(APPLE_DEVELOPMENT_PREFIX))
    {
        identities.push(SignIdentity::AppleDevelopment((*hash).to_string()));
    }
    if listed.iter().any(|(_, name)| *name == SELF_SIGNED_IDENTITY) {
        identities.push(SignIdentity::SelfSigned);
    }
    identities
}

/// One identity line of `security find-identity`, such as
/// `  1) 0123…4567 "Apple Development: Name (TEAMID)"`, as its SHA-1 hash and
/// its name. Any other line (the count at the end) is `None`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn identity_line(line: &str) -> Option<(&str, &str)> {
    let (_, rest) = line.trim().split_once(") ")?;
    let (hash, name) = rest.split_once(' ')?;
    if hash.len() != 40 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let name = name.trim().strip_prefix('"')?.strip_suffix('"')?;
    Some((hash, name))
}

/// What `self-update` says after the repository's own build was installed.
fn resigned_note(resigned: &Resigned) -> String {
    let asks_per_build = "so macOS asks once for each keychain item it reads";
    let rejected = if resigned.rejected.is_empty() {
        String::new()
    } else {
        let names: Vec<String> = resigned.rejected.iter().map(SignIdentity::label).collect();
        format!(" (codesign refused {})", names.join(" and "))
    };
    match &resigned.signed_with {
        Some(SignIdentity::AppleDevelopment(_)) => format!(
            "signed with the Apple Development identity{rejected}, so macOS asks only for a \
             keychain item its team was never allowed to read"
        ),
        Some(SignIdentity::SelfSigned) => {
            format!("signed with {SELF_SIGNED_IDENTITY}{rejected}, {asks_per_build}")
        }
        Some(identity @ SignIdentity::Override(_)) => format!("signed with {}", identity.label()),
        None if !resigned.rejected.is_empty() => {
            format!("left ad hoc signed{rejected}, {asks_per_build}")
        }
        None if resigned.listing_failed => {
            format!("left ad hoc signed (`security find-identity` failed), {asks_per_build}")
        }
        None => format!("left ad hoc signed (no signing identity), {asks_per_build}"),
    }
}

/// Best-effort re-sign of the incoming binary at `path`, with code identifier
/// `binary_name`, using the first of [`sign_identities`] that `codesign`
/// accepts. With no identity, or when every attempt fails, the build stays ad
/// hoc signed and macOS asks once per keychain item, as it would for any new
/// build, so this never makes things worse.
#[cfg(target_os = "macos")]
fn resign_stable_identity(path: &std::path::Path, binary_name: &str) -> Resigned {
    let listing = std::process::Command::new("/usr/bin/security")
        .args(["find-identity", "-v", "-p", "codesigning"])
        .output();
    let listing_failed = !listing.as_ref().is_ok_and(|o| o.status.success());
    let listed = listing
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let override_id = std::env::var("PK_SIGN_IDENTITY").ok();
    let identities = sign_identities(&listed, override_id.as_deref());
    resign_with(identities, listing_failed, |identity| {
        std::process::Command::new("/usr/bin/codesign")
            .args(codesign_args(identity, binary_name))
            .arg(path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    })
}

fn version_gt(a: &str, b: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.split('.')
            .map(|x| x.trim().parse().unwrap_or(0))
            .collect()
    };
    let (pa, pb) = (parse(a), parse(b));
    for i in 0..pa.len().max(pb.len()) {
        let (x, y) = (
            pa.get(i).copied().unwrap_or(0),
            pb.get(i).copied().unwrap_or(0),
        );
        if x != y {
            return x > y;
        }
    }
    false
}

/// What `self-update` says once the new binary is in place.
fn installed_message(version: &str, note: Option<&str>) -> String {
    match note {
        Some(note) => format!("updated to {version}\n{note}"),
        None => format!("updated to {version}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: &str = include_str!("../tests/fixtures/find-identity-both.txt");
    const SELF_SIGNED: &str = include_str!("../tests/fixtures/find-identity-self-signed.txt");
    const NONE: &str = include_str!("../tests/fixtures/find-identity-none.txt");
    const EMPTY: &str = include_str!("../tests/fixtures/find-identity-empty.txt");

    #[test]
    fn the_first_apple_development_identity_comes_first_by_its_hash() {
        assert_eq!(
            sign_identities(BOTH, None),
            vec![
                SignIdentity::AppleDevelopment("3".repeat(40)),
                SignIdentity::SelfSigned,
            ]
        );
    }

    #[test]
    fn without_apple_development_it_is_the_self_signed_identity() {
        assert_eq!(
            sign_identities(SELF_SIGNED, None),
            vec![SignIdentity::SelfSigned]
        );
    }

    #[test]
    fn only_the_exact_names_count() {
        // `pk-cli-codesign-old` is not `pk-cli-codesign`, and a Developer ID
        // certificate is not an Apple Development one.
        assert_eq!(sign_identities(NONE, None), vec![]);
        assert_eq!(sign_identities(EMPTY, None), vec![]);
        assert_eq!(sign_identities("", None), vec![]);
    }

    #[test]
    fn pk_sign_identity_overrides_the_list() {
        for listed in [BOTH, EMPTY] {
            assert_eq!(
                sign_identities(listed, Some("ABCDEF")),
                vec![SignIdentity::Override("ABCDEF".into())]
            );
        }
        assert_eq!(
            sign_identities(SELF_SIGNED, Some("  ")),
            vec![SignIdentity::SelfSigned]
        );
    }

    #[test]
    fn codesign_is_given_a_hash_or_a_name() {
        let identities = sign_identities(BOTH, None);
        let arguments: Vec<&str> = identities.iter().map(SignIdentity::argument).collect();
        assert_eq!(arguments, vec!["3".repeat(40).as_str(), "pk-cli-codesign"]);
    }

    #[test]
    fn codesign_sets_the_identifier_to_the_binary_name() {
        let team = SignIdentity::AppleDevelopment("3".repeat(40));
        assert_eq!(
            codesign_args(&team, "fpl"),
            ["--force", "--sign", "3".repeat(40).as_str(), "-i", "fpl"]
        );
    }

    #[test]
    fn a_refused_identity_falls_back_to_the_next() {
        let mut tried = Vec::new();
        let resigned = resign_with(sign_identities(BOTH, None), false, |identity| {
            tried.push(identity.clone());
            *identity == SignIdentity::SelfSigned
        });
        let team = SignIdentity::AppleDevelopment("3".repeat(40));
        assert_eq!(tried, vec![team.clone(), SignIdentity::SelfSigned]);
        assert_eq!(resigned.signed_with, Some(SignIdentity::SelfSigned));
        assert_eq!(resigned.rejected, vec![team]);
        let note = resigned_note(&resigned);
        assert!(note.contains("signed with pk-cli-codesign"), "{note}");
        assert!(
            note.contains("refused the Apple Development identity"),
            "{note}"
        );
    }

    #[test]
    fn the_first_accepted_identity_stops_the_tries() {
        let mut tries = 0;
        let resigned = resign_with(sign_identities(BOTH, None), false, |_| {
            tries += 1;
            true
        });
        assert_eq!(tries, 1);
        assert_eq!(
            resigned.signed_with,
            Some(SignIdentity::AppleDevelopment("3".repeat(40)))
        );
        assert!(resigned.rejected.is_empty());
        let note = resigned_note(&resigned);
        assert!(note.contains("Apple Development"), "{note}");
        assert!(!note.contains(&"3".repeat(40)), "{note}");
        assert!(!note.contains("refused"), "{note}");
    }

    #[test]
    fn a_refused_override_is_named_not_called_missing() {
        let resigned = resign_with(sign_identities(BOTH, Some("Nobody")), false, |_| false);
        assert_eq!(resigned.signed_with, None);
        let note = resigned_note(&resigned);
        assert!(note.contains("left ad hoc signed"), "{note}");
        assert!(note.contains("refused PK_SIGN_IDENTITY (Nobody)"), "{note}");
        assert!(!note.contains("no signing identity"), "{note}");
    }

    #[test]
    fn the_note_tells_a_failed_listing_from_no_identity() {
        let failed = resign_with(sign_identities("", None), true, |_| true);
        assert!(resigned_note(&failed).contains("`security find-identity` failed"));
        let none = resign_with(sign_identities(NONE, None), false, |_| true);
        assert!(resigned_note(&none).contains("no signing identity"));
    }

    #[test]
    fn signed_with_uses_one_vocabulary() {
        let kinds: Vec<&str> = [
            SignIdentity::AppleDevelopment("3".repeat(40)),
            SignIdentity::SelfSigned,
            SignIdentity::Override("x".into()),
        ]
        .iter()
        .map(SignIdentity::kind)
        .collect();
        assert_eq!(kinds, vec!["apple_development", "self_signed", "override"]);
    }

    #[test]
    fn an_install_says_the_version_and_then_any_note() {
        assert_eq!(installed_message("0.2.0", None), "updated to 0.2.0");
        assert_eq!(
            installed_message("0.2.0", Some("restart the server")),
            "updated to 0.2.0\nrestart the server"
        );
    }

    #[test]
    fn a_same_version_signed_build_replaces_this_one_only_when_asked() {
        assert_eq!(plan(true, false, false, false), Plan::Update);
        assert_eq!(plan(true, true, true, true), Plan::Update);
        assert_eq!(plan(false, false, true, true), Plan::UpToDate);
        assert_eq!(plan(false, true, false, false), Plan::OfferSigned);
        assert_eq!(plan(false, true, false, true), Plan::AskSigned);
        assert_eq!(plan(false, true, true, false), Plan::SignedOfCurrent);
        assert_eq!(plan(false, true, true, true), Plan::SignedOfCurrent);
    }

    #[test]
    fn a_failed_fetch_falls_back_and_a_failed_check_is_an_error() {
        let pass = |_: &[u8]| Ok(());
        assert!(matches!(
            signed_outcome(Err("HTTP 502".into()), pass, "1.0.0"),
            Ok(Signed::Unreachable(why)) if why == "HTTP 502"
        ));
        assert!(matches!(
            signed_outcome(Ok(None), pass, "1.0.0"),
            Ok(Signed::None)
        ));
        assert!(matches!(
            signed_outcome(Ok(Some(b"bin".to_vec())), pass, "1.0.0"),
            Ok(Signed::Found(b)) if b == b"bin"
        ));
        let fail = |_: &[u8]| Err("signed ad hoc".to_string());
        let err = signed_outcome(Ok(Some(b"bin".to_vec())), fail, "1.0.0").unwrap_err();
        assert!(err.to_string().contains("nothing was installed"), "{err}");
    }

    #[test]
    fn the_check_dto_carries_a_same_version_signed_build_only_when_known() {
        let mut check = UpdateCheck {
            current: "1.0.0".into(),
            latest: "1.0.0".into(),
            available: false,
            release_url: None,
            release_signed_available: None,
            release_signed_lookup_failed: false,
            release: Value::Null,
        };
        assert!(check.to_json().get("release_signed_available").is_none());
        assert!(check.to_json().get("release_signed_lookup").is_none());
        check.release_signed_available = Some(true);
        assert_eq!(check.to_json()["release_signed_available"], json!(true));
        check.release_signed_available = Some(false);
        assert_eq!(check.to_json()["release_signed_available"], json!(false));
        check.release_signed_available = None;
        check.release_signed_lookup_failed = true;
        assert_eq!(check.to_json()["release_signed_lookup"], json!("failed"));
    }

    #[test]
    fn a_signed_build_is_found_under_its_own_tag() {
        assert_eq!(signed_tag("medrec", "0.9.19"), "signed-medrec-v0.9.19");
        assert_eq!(signed_tag("medrec", "v0.9.19"), "signed-medrec-v0.9.19");
    }

    #[test]
    fn version_compare() {
        assert!(version_gt("0.2.0", "0.1.0"));
        assert!(version_gt("1.0.0", "0.9.9"));
        assert!(version_gt("0.1.1", "0.1.0"));
        assert!(!version_gt("0.1.0", "0.1.0"));
        assert!(!version_gt("0.1.0", "0.2.0"));
    }

    #[test]
    fn check_dto_shape() {
        let check = UpdateCheck {
            current: "0.1.0".into(),
            latest: "0.2.0".into(),
            available: true,
            release_url: Some("https://example.invalid/rel".into()),
            release_signed_available: None,
            release_signed_lookup_failed: false,
            release: Value::Null,
        };
        let v = check.to_json();
        assert_eq!(v["schema"], "self-update/v1");
        assert_eq!(v["update_available"], true);
        assert_eq!(v["current"], "0.1.0");
    }

    // -- token discovery ---------------------------------------------------
    // Exercised through `github_token_from`'s injected lookup so these never
    // read or write the real process environment (no flakiness from a dev
    // shell or CI runner that happens to already export GITHUB_TOKEN).

    #[test]
    fn token_discovery_prefers_github_token_over_gh_token() {
        let lookup = |key: &str| match key {
            "GITHUB_TOKEN" => Some("primary".to_string()),
            "GH_TOKEN" => Some("fallback".to_string()),
            _ => None,
        };
        assert_eq!(github_token_from(lookup).as_deref(), Some("primary"));
    }

    #[test]
    fn token_discovery_falls_back_to_gh_token() {
        let lookup = |key: &str| match key {
            "GH_TOKEN" => Some("fallback".to_string()),
            _ => None,
        };
        assert_eq!(github_token_from(lookup).as_deref(), Some("fallback"));
    }

    #[test]
    fn token_discovery_ignores_empty_values() {
        // Empty GITHUB_TOKEN is skipped in favor of a non-empty GH_TOKEN.
        let lookup = |key: &str| match key {
            "GITHUB_TOKEN" => Some(String::new()),
            "GH_TOKEN" => Some("fallback".to_string()),
            _ => None,
        };
        assert_eq!(github_token_from(lookup).as_deref(), Some("fallback"));

        // All-empty-or-unset yields no token, not `Some("")`.
        let all_empty = |key: &str| match key {
            "GITHUB_TOKEN" => Some(String::new()),
            "GH_TOKEN" => Some(String::new()),
            _ => None,
        };
        assert_eq!(github_token_from(all_empty), None);
    }

    #[test]
    fn token_discovery_none_when_unset() {
        assert_eq!(github_token_from(|_| None), None);
    }

    // -- asset endpoint + error messaging -----------------------------------

    #[test]
    fn asset_api_url_construction() {
        assert_eq!(
            asset_api_url("piekstra/schwab-options-cli", 123456789),
            "https://api.github.com/repos/piekstra/schwab-options-cli/releases/assets/123456789"
        );
    }

    #[test]
    fn no_releases_message_mentions_private_repo_only_without_token() {
        let without_token = no_releases_message("piekstra/schwab-options-cli", false);
        assert!(without_token.contains("no published releases"));
        assert!(without_token.contains("private"));
        assert!(without_token.contains("GITHUB_TOKEN"));

        let with_token = no_releases_message("piekstra/schwab-options-cli", true);
        assert!(with_token.contains("no published releases"));
        assert!(!with_token.contains("private"));
        assert!(!with_token.contains("GITHUB_TOKEN"));
    }

    // -- asset resolution ----------------------------------------------------

    fn sample_release() -> Value {
        json!({
            "tag_name": "v0.1.0",
            "html_url": "https://github.com/piekstra/schwab-options-cli/releases/tag/v0.1.0",
            "assets": [
                {
                    "id": 111,
                    "name": "schwopts-aarch64-apple-darwin.tar.gz",
                    "browser_download_url": "https://github.com/piekstra/schwab-options-cli/releases/download/v0.1.0/schwopts-aarch64-apple-darwin.tar.gz"
                },
                {
                    "id": 222,
                    "name": "schwopts-x86_64-apple-darwin.tar.gz",
                    "browser_download_url": "https://github.com/piekstra/schwab-options-cli/releases/download/v0.1.0/schwopts-x86_64-apple-darwin.tar.gz"
                }
            ]
        })
    }

    fn sample_updater(target: &str) -> Updater {
        Updater {
            repo: "piekstra/schwab-options-cli".into(),
            binary: "schwopts".into(),
            target: target.into(),
            current: "0.1.0".into(),
        }
    }

    #[test]
    fn asset_target_uses_browser_url_without_token() {
        let updater = sample_updater("aarch64-apple-darwin");
        let release = sample_release();
        let asset = updater.find_asset(&release).expect("asset found");
        let url = updater.asset_target(asset, None).expect("url");
        assert_eq!(
            url,
            "https://github.com/piekstra/schwab-options-cli/releases/download/v0.1.0/schwopts-aarch64-apple-darwin.tar.gz"
        );
    }

    #[test]
    fn asset_target_uses_api_endpoint_with_token() {
        let updater = sample_updater("x86_64-apple-darwin");
        let release = sample_release();
        let asset = updater.find_asset(&release).expect("asset found");
        let url = updater
            .asset_target(asset, Some("secret-token"))
            .expect("url");
        assert_eq!(
            url,
            "https://api.github.com/repos/piekstra/schwab-options-cli/releases/assets/222"
        );
    }

    fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        for (name, body) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, name, *body).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn extracts_the_binary_as_a_unix_or_a_windows_release_packs_it() {
        let updater = sample_updater("x86_64-pc-windows-msvc");
        let unix = archive(&[("README", b"no"), ("schwopts", b"unix")]);
        assert_eq!(updater.extract_binary(&unix).unwrap(), b"unix");
        let windows = archive(&[("schwopts.exe", b"windows")]);
        assert_eq!(updater.extract_binary(&windows).unwrap(), b"windows");
    }

    #[test]
    fn an_archive_without_the_binary_is_not_found() {
        let updater = sample_updater("x86_64-pc-windows-msvc");
        let other = archive(&[("schwopts-helper.exe", b"no"), ("other", b"no")]);
        let err = updater.extract_binary(&other).unwrap_err();
        assert!(matches!(err, CliError::NotFound(_)), "{err}");
    }

    #[test]
    fn find_asset_none_when_no_match() {
        let updater = sample_updater("windows-x86_64");
        let release = sample_release();
        assert!(updater.find_asset(&release).is_none());
    }
}
