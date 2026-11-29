//! Finding and launching Chrome, and tearing it down.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::capture::DEFAULT_TIMEOUT;
use crate::cdp::{Cdp, CdpError, WsTransport};
use crate::error::BrowserError;
use crate::handoff::{self, SignInWait};
use crate::host::parse_url;
use crate::interrupt;
use crate::profile::{
    default_root, invalid_name, profile_choice, profile_name_ok, ProfileChoice, ProfileDir,
    KEPT_SUPPORTED, UNSUPPORTED_NOTE,
};

/// How long Chrome gets to write `DevToolsActivePort` after launch.
const PORT_DEADLINE: Duration = Duration::from_secs(20);
/// How long Chrome gets to shut down on SIGTERM before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(3);
/// How long a kept profile's Chrome gets to quit when asked over its debug
/// port, connecting included, before the signals take over. Its exit ends the
/// wait, so this costs time only when Chrome is stuck. It is about twice the
/// slowest exit measured on an overloaded machine (DESIGN.md §2.2).
const CLOSE_GRACE: Duration = Duration::from_secs(5);

/// Where Chrome (or a Chromium build with the same DevTools protocol) is
/// installed, in search order.
const CANDIDATES: [&str; 9] = [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    "/usr/bin/google-chrome",
    "/usr/bin/google-chrome-stable",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
    "/snap/bin/chromium",
    "/usr/bin/microsoft-edge",
];

/// The same apps installed for one user, under `~/Applications`.
const USER_CANDIDATES: [&str; 2] = [
    "Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "Applications/Chromium.app/Contents/MacOS/Chromium",
];

/// The environment variable that points `bin` at a Chrome binary:
/// `<PREFIX>_CHROME`, the prefix being the binary name uppercased with `-`
/// and `.` as `_` (`sfi` → `SFI_CHROME`, `example-cli` → `EXAMPLE_CLI_CHROME`).
pub(crate) fn chrome_env_var(bin: &str) -> String {
    let prefix: String = bin
        .chars()
        .map(|c| match c {
            '-' | '.' | ' ' => '_',
            c => c.to_ascii_uppercase(),
        })
        .collect();
    format!("{prefix}_CHROME")
}

/// Locate Chrome for `bin`: the path in `<PREFIX>_CHROME` when set (which
/// must exist), else the first standard install location that does.
pub(crate) fn find_chrome(bin: &str) -> Result<PathBuf, BrowserError> {
    let var = chrome_env_var(bin);
    let mut candidates: Vec<PathBuf> = CANDIDATES.iter().map(PathBuf::from).collect();
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        candidates.extend(USER_CANDIDATES.iter().map(|rel| home.join(rel)));
    }
    choose_chrome(&var, std::env::var_os(&var).map(PathBuf::from), &candidates)
}

fn choose_chrome(
    var: &str,
    override_path: Option<PathBuf>,
    candidates: &[PathBuf],
) -> Result<PathBuf, BrowserError> {
    if let Some(path) = override_path {
        if path.is_file() {
            return Ok(path);
        }
        return Err(BrowserError::ChromeNotFound(format!(
            "{var} points at {}, which is not a file",
            path.display()
        )));
    }
    candidates
        .iter()
        .find(|p| p.is_file())
        .cloned()
        .ok_or_else(|| {
            BrowserError::ChromeNotFound(format!(
                "no Chrome found — install Google Chrome, or set {var} to a Chrome binary"
            ))
        })
}

/// Chrome writes `<profile>/DevToolsActivePort` once its debug server
/// listens: the port on line 1, the browser target's websocket path on
/// line 2. `None` until both are there and well-formed (the file can be
/// read half-written).
pub(crate) fn parse_active_port(text: &str) -> Option<(u16, String)> {
    let mut lines = text.lines();
    let port = lines
        .next()?
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|p| *p != 0)?;
    let path = lines.next()?.trim();
    let id = path.strip_prefix("/devtools/browser/")?;
    let id_ok = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    id_ok.then(|| (port, path.to_string()))
}

/// Whether `url` may be handed to Chrome as a start page: `https` with a
/// host, or `http` on the loopback (`127.0.0.1` or `localhost`), for a page
/// the CLI serves itself, such as a sign-in's start page. Anything else,
/// notably a string Chrome would parse as a switch (`--…`), is refused.
pub(crate) fn start_url_ok(url: &str) -> bool {
    if url.starts_with("https://") {
        return parse_url(url).is_some_and(|u| u.scheme == "https");
    }
    url.starts_with("http://")
        && parse_url(url).is_some_and(|u| {
            u.scheme == "http" && matches!(u.host.as_str(), "127.0.0.1" | "localhost")
        })
}

/// The arguments Chrome is launched with: a debug port Chrome picks itself
/// (no fixed port to collide with or to guess), the profile, and first-run
/// suppression, then the start pages. Nothing else on purpose: a
/// launch trimmed further (background networking or services disabled)
/// reads as automation to bot checks such as Cloudflare Turnstile, and none
/// of the flags a WebDriver launch adds are here, so the page sees
/// `navigator.webdriver == false`.
pub(crate) fn chrome_args(profile: &Path, urls: &[String]) -> Vec<OsString> {
    let mut user_data_dir = OsString::from("--user-data-dir=");
    user_data_dir.push(profile.as_os_str());
    let mut args = vec![
        OsString::from("--remote-debugging-port=0"),
        user_data_dir,
        OsString::from("--no-first-run"),
        OsString::from("--no-default-browser-check"),
    ];
    args.extend(urls.iter().map(OsString::from));
    args
}

/// How to launch the sign-in window. Build with [`Launch::new`], add the
/// start page(s), then [`Launch::spawn`].
///
/// Chrome runs in the CLI's kept profile,
/// `<data dir>/piekstra.<bin>/browser-profile` (on macOS
/// `~/Library/Application Support/piekstra.<bin>/browser-profile`, elsewhere
/// under `$XDG_DATA_HOME` or `~/.local/share`), so the provider's cookies
/// (its remembered device, its single-sign-on session, a bot check's
/// clearance) carry over to the next sign-in, which often finishes with no
/// password or code. [`Launch::fresh_profile`] opts out for one run;
/// [`forget_profile`](crate::forget_profile) removes the kept profile;
/// [`Launch::clear_site_storage`] keeps its cookies but never its site
/// storage.
#[derive(Debug, Clone)]
pub struct Launch {
    pub(crate) bin: String,
    urls: Vec<String>,
    chrome: Option<PathBuf>,
    pub(crate) quiet: bool,
    ctrl_c: bool,
    pub(crate) login_hint: Option<String>,
    fresh_profile: bool,
    profile_name: Option<String>,
    clear_site_storage: bool,
    pub(crate) sign_in_without_port: Option<SignInWait>,
    // The data dir the kept profile lives under; `None` is the real one.
    profile_root: Option<PathBuf>,
}

impl Launch {
    /// A launch for the CLI `bin` (its binary name: the `<PREFIX>_CHROME`
    /// override, the profile's directory and the messages use it).
    pub fn new(bin: impl Into<String>) -> Self {
        Launch {
            bin: bin.into(),
            urls: Vec::new(),
            chrome: None,
            quiet: false,
            ctrl_c: true,
            login_hint: None,
            fresh_profile: false,
            profile_name: None,
            clear_site_storage: false,
            sign_in_without_port: None,
            profile_root: None,
        }
    }

    /// Open `url` as a tab: an `https` URL, or an `http` page on
    /// `127.0.0.1` or `localhost` the CLI serves itself. Call once per tab,
    /// in the order the tabs open; at least one is required.
    pub fn url(mut self, url: impl Into<String>) -> Self {
        self.urls.push(url.into());
        self
    }

    /// Use this Chrome binary instead of searching for one.
    pub fn chrome(mut self, path: impl Into<PathBuf>) -> Self {
        self.chrome = Some(path.into());
        self
    }

    /// Suppress the status lines on stderr (the CLI's `-q`).
    pub fn quiet(mut self, quiet: bool) -> Self {
        self.quiet = quiet;
        self
    }

    /// Whether to install the crate's Ctrl-C handler (default on). A CLI
    /// with its own handler turns this off and calls
    /// [`cancel`](crate::cancel) from it.
    pub fn ctrl_c(mut self, install: bool) -> Self {
        self.ctrl_c = install;
        self
    }

    /// The command the timeout and closed-window errors tell the owner to
    /// re-run. Default `<bin> auth login --browser`.
    pub fn login_hint(mut self, hint: impl Into<String>) -> Self {
        self.login_hint = Some(hint.into());
        self
    }

    /// Run Chrome in a fresh scratch profile instead of the kept one: an
    /// owner-only directory in the temp dir, removed when the window
    /// closes, so the provider sees an unknown device and nothing of this
    /// sign-in stays on disk. The kept profile is neither read nor changed.
    /// The CLI's `--fresh-profile` ([`BrowserArgs`](crate::BrowserArgs)).
    /// Default off.
    pub fn fresh_profile(mut self, fresh: bool) -> Self {
        self.fresh_profile = fresh;
        self
    }

    /// Keep a separate profile under `name` beside the CLI's default one,
    /// for a CLI that signs in more than one account at the provider
    /// (`rhd --profile <NAME>`): each account gets its own remembered
    /// device and session, and one account's sign-in never opens already
    /// signed in as another. The profile is
    /// `<data dir>/piekstra.<bin>/browser-profile-<name>`, with each
    /// uppercase letter of `name` written as `+` and its lowercase
    /// (`Alice` is `browser-profile-+alice`, `alice` is
    /// `browser-profile-alice`), so names that differ only in case keep
    /// their own profiles where the filesystem folds case (APFS). It is
    /// removed by [`forget_named_profile`](crate::forget_named_profile).
    /// `name` is 1 to 64 ASCII letters, digits, `-` or `_`; the account name
    /// is checked, never rewritten into another name, and anything else
    /// fails [`spawn`](Launch::spawn) as [`BrowserError::Invalid`]. No
    /// effect with [`fresh_profile(true)`](Launch::fresh_profile).
    pub fn profile_name(mut self, name: impl Into<String>) -> Self {
        self.profile_name = Some(name.into());
        self
    }

    /// This CLI's provider keeps tokens in site storage, so keep the profile's
    /// cookies but never its site storage. Turn it on when the provider keeps
    /// tokens there (a rotating refresh token in `localStorage`, say); a
    /// provider whose session lives in cookies has no need of it. Default off.
    ///
    /// A kept profile retains what a site stored. On the next launch the
    /// site's own script can read a stale bundle and present its retired
    /// refresh token, so reuse detection revokes the whole token family, a
    /// capture can read the stale bundle, and the token sits unencrypted on
    /// disk between runs.
    ///
    /// With this on, `Default/Local Storage`, `Session Storage`, `IndexedDB`,
    /// `WebStorage`, `Service Worker`, `File System` and `databases` in the
    /// kept profile are removed twice. [`spawn`](Launch::spawn) removes them
    /// once it holds the run lock and no Chrome is running there, before
    /// Chrome starts, and fails as [`BrowserError::Profile`], naming the
    /// path and starting no Chrome, if it cannot. When the [`Browser`] guard
    /// has stopped Chrome on drop they are removed again, best effort, with a
    /// warning on stderr for what would not go. A crash or a second Ctrl-C
    /// skips that second removal, and so does a Chrome still running in the
    /// profile once the process the guard spawned has ended (a wrapper that
    /// does not `exec` it, a relaunch to update), with a warning; the next
    /// launch's removal covers each, once that window is closed.
    ///
    /// A symlink at one of those paths, or inside them, is removed as a link
    /// and its target never touched; a `Default` that is a symlink, is not a
    /// directory or is another user's refuses the launch. The cookie store and
    /// the rest of the profile stay, so the provider keeps remembering the
    /// device unless it does that in site storage too. Only `Default` is
    /// cleared: a Chrome profile the owner adds in the window keeps its
    /// storage. No effect on a scratch profile
    /// ([`fresh_profile(true)`](Launch::fresh_profile), or a platform with no
    /// kept profile).
    pub fn clear_site_storage(mut self, clear: bool) -> Self {
        self.clear_site_storage = clear;
        self
    }

    /// Have the owner sign in first in a Chrome with no debug port, then
    /// read the session in the usual window with one. For a provider whose
    /// bot check refuses a sign-in made in a window with a debug port
    /// ([why](crate#a-first-sign-in-without-a-debug-port)).
    ///
    /// [`spawn`](Launch::spawn) then runs, in the kept profile and holding
    /// its run lock throughout:
    ///
    /// 1. once per profile, when `Default/Secure Preferences` does not
    ///    already say so, makes the profile continue where it left off
    ///    (`session.restore_on_startup = 1`): Chrome is launched with a debug
    ///    port on `about:blank`, its startup settings page is opened and
    ///    "Continue where you left off" chosen, Chrome is closed over the
    ///    port, and the file is read again. Without it a restart drops the
    ///    session cookies the sign-in set, so a profile it cannot be set on is
    ///    refused as [`BrowserError::Profile`], naming the setting to choose
    ///    by hand. No site is loaded in that window;
    /// 2. notes the newest sign-in cookie already in the profile
    ///    ([`SignInWait`]), so one from an earlier session does not count;
    /// 3. opens a plain Chrome on the start pages: no
    ///    `--remote-debugging-port` and no automation flag;
    /// 4. reads the profile's cookie database every 2 seconds (names and
    ///    creation times, never values) until the cookie is newer, the owner
    ///    quits Chrome, the limit ([`SignInWait::within`]) passes or Ctrl-C
    ///    cancels. Chrome writes cookies to disk in batches, so a sign-in can
    ///    take about 30 seconds to show; quitting Chrome writes it at once;
    /// 5. quits that Chrome with SIGINT, which saves the session as Cmd+Q
    ///    does, and waits up to 30 seconds for it to exit. It is never sent
    ///    SIGTERM, which records a crash and loses the session;
    /// 6. launches Chrome with its debug port in the same profile, as without
    ///    this option. It restores the signed-in session, and opens the start
    ///    pages again, now signed in.
    ///
    /// Outcomes of the plain window: a new cookie goes on to step 6. No new
    /// cookie by the limit is [`BrowserError::TimedOut`], and Chrome quit
    /// with none is [`BrowserError::WindowClosed`] (both exit 3). Ctrl-C is
    /// [`BrowserError::Canceled`], even when the terminal's Ctrl-C has also
    /// quit Chrome. A Chrome that does not exit after SIGINT is
    /// [`BrowserError::Launch`] and is left running, for the owner to quit;
    /// one that exits but records a crash is [`BrowserError::Launch`] too. A
    /// Chrome still running in the profile once the process launched has
    /// exited (a wrapper, a relaunch to update) is
    /// [`BrowserError::ProfileInUse`], and no second Chrome is started there.
    /// Without `sqlite3` on `PATH`, or with a cookie
    /// database it cannot read before the window opens, the crate cannot
    /// see the sign-in: it says so, waits until the owner quits Chrome, and
    /// goes on to step 6, where the capture decides whether the session is
    /// there; the limit still applies.
    ///
    /// Needs the kept profile: with
    /// [`fresh_profile(true)`](Launch::fresh_profile), or off unix, `spawn`
    /// refuses it as [`BrowserError::Invalid`] before Chrome starts, since a
    /// scratch profile is gone before the second launch. A CLI that offers
    /// `--fresh-profile` ([`BrowserArgs`](crate::BrowserArgs)) rejects it as a
    /// usage error with this option, or lets this refusal say to drop it. The
    /// kept profile's own errors then leave out their advice to pass
    /// `--fresh-profile`.
    ///
    /// The restore preference stays set: every later launch of the profile,
    /// with or without this option, continues where it left off, so the
    /// provider's session cookies, which would otherwise end with Chrome, stay
    /// on disk between runs and the last run's tabs reopen. Only
    /// [`forget_profile`](crate::forget_profile) undoes it. With
    /// [`clear_site_storage(true)`](Launch::clear_site_storage) the storage is
    /// removed before the plain window only, so the second launch keeps what
    /// the sign-in stored.
    pub fn sign_in_without_port(mut self, wait: SignInWait) -> Self {
        self.sign_in_without_port = Some(wait);
        self
    }

    /// Keep the profile under `root` instead of the per-user data dir
    /// (`<root>/piekstra.<bin>/browser-profile`). For a CLI's tests only
    /// (the `test-util` feature), so a test that launches never reads or
    /// changes the owner's real profile; `forget_profile_in` removes it.
    #[cfg(any(test, feature = "test-util"))]
    pub fn profile_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.profile_root = Some(root.into());
        self
    }

    /// Launch Chrome and wait (up to 20 s) for its debug port. The returned
    /// [`Browser`] stops Chrome when dropped, on every path including errors
    /// after this point, and removes a scratch profile; the kept profile
    /// stays for the next sign-in.
    ///
    /// Before Chrome starts, the kept profile is created `0700` if missing,
    /// and refused as [`BrowserError::Profile`] when it is a symlink, is not
    /// the current user's or is not `0700`, and as
    /// [`BrowserError::ProfileInUse`] when another sign-in is using it or a
    /// Chrome is still running in it. What a Chrome that is no longer
    /// running left in it (its lock, the old debug port) is removed, and so
    /// is its site storage with [`clear_site_storage(true)`](Launch::clear_site_storage).
    /// Off unix there is no kept profile: the sign-in uses a scratch one and
    /// says so in a note on stderr (unless quiet).
    pub fn spawn(self) -> Result<Browser, BrowserError> {
        if self.urls.is_empty() {
            return Err(BrowserError::Invalid(
                "a browser sign-in needs at least one start URL".into(),
            ));
        }
        if let Some(bad) = self.urls.iter().find(|u| !start_url_ok(u)) {
            return Err(BrowserError::Invalid(format!(
                "start URL `{bad}` is neither an https URL nor an http page on the loopback"
            )));
        }
        if let Some(name) = self.profile_name.as_deref().filter(|n| !profile_name_ok(n)) {
            return Err(invalid_name(name));
        }
        if let Some(wait) = &self.sign_in_without_port {
            wait.validate()?;
            if profile_choice(self.fresh_profile, KEPT_SUPPORTED) != ProfileChoice::Kept {
                return Err(BrowserError::Invalid(if self.fresh_profile {
                    "this sign-in needs the kept browser profile, so it cannot use \
                     --fresh-profile; run it again without --fresh-profile"
                        .into()
                } else {
                    "this sign-in needs a kept browser profile, which needs macOS or Linux; it \
                     is not supported on this system"
                        .into()
                }));
            }
        }
        let chrome = match &self.chrome {
            Some(path) => path.clone(),
            None => find_chrome(&self.bin)?,
        };
        if self.ctrl_c {
            if let Err(e) = interrupt::install() {
                if !self.quiet {
                    eprintln!(
                        "warning: Ctrl-C cleanup handler not installed ({e}); an interrupt \
                         during the sign-in may leave the Chrome window open"
                    );
                }
            }
        }

        let profile = match profile_choice(self.fresh_profile, KEPT_SUPPORTED) {
            ProfileChoice::Scratch => ProfileDir::create(&self.bin)?,
            ProfileChoice::ScratchUnsupported => {
                if !self.quiet {
                    eprintln!("{UNSUPPORTED_NOTE}");
                }
                ProfileDir::create(&self.bin)?
            }
            ProfileChoice::Kept => {
                let root = match &self.profile_root {
                    Some(root) => root.clone(),
                    None => default_root().map_err(|e| match self.sign_in_without_port {
                        Some(_) => BrowserError::Profile(e.to_string()),
                        None => BrowserError::Profile(format!(
                            "{e}; pass --fresh-profile to sign in without it"
                        )),
                    })?,
                };
                // With a sign-in without a debug port, `--fresh-profile` is
                // no way past a busy or broken kept profile.
                let advise = |e: BrowserError| match self.sign_in_without_port {
                    Some(_) => without_fresh_profile_advice(e),
                    None => e,
                };
                let mut kept =
                    ProfileDir::open_kept(&root, &self.bin, self.profile_name.as_deref(), &chrome)
                        .map_err(advise)?;
                if self.clear_site_storage {
                    kept.clear_site_storage().map_err(advise)?;
                }
                if let Some(wait) = &self.sign_in_without_port {
                    let hint = self
                        .login_hint
                        .clone()
                        .unwrap_or_else(|| format!("{} auth login --browser", self.bin));
                    handoff::sign_in(
                        &mut kept,
                        &self.bin,
                        &chrome,
                        &self.urls,
                        wait,
                        wait.within.unwrap_or(DEFAULT_TIMEOUT),
                        self.quiet,
                        &hint,
                    )?;
                }
                kept
            }
        };
        let child = Command::new(&chrome)
            .args(chrome_args(profile.path(), &self.urls))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| BrowserError::Launch(format!("launching {}: {e}", chrome.display())))?;
        let live = interrupt::register(child.id(), profile.scratch_path());
        let mut browser = Browser {
            child,
            live,
            port: 0,
            ws_path: String::new(),
            launch: self,
            close_grace: CLOSE_GRACE,
            profile,
        };
        let (port, path) = browser.read_active_port()?;
        browser.port = port;
        browser.ws_path = path;
        browser.profile.note_running_chrome();
        Ok(browser)
    }
}

/// The kept profile's errors, without their advice to pass `--fresh-profile`,
/// for a launch that cannot use a scratch profile
/// ([`Launch::sign_in_without_port`]).
pub(crate) fn without_fresh_profile_advice(e: BrowserError) -> BrowserError {
    let strip = |m: String| {
        m.replace(
            "; finish or cancel that one first, or pass --fresh-profile",
            "; finish or cancel that one first",
        )
        .replace(" (or pass --fresh-profile)", "")
        .replace(", or pass --fresh-profile", "")
        .replace("; pass --fresh-profile", "")
    };
    match e {
        BrowserError::Profile(m) => BrowserError::Profile(strip(m)),
        BrowserError::ProfileInUse(m) => BrowserError::ProfileInUse(strip(m)),
        other => other,
    }
}

/// A running sign-in Chrome. Dropping it stops Chrome, then removes a scratch
/// profile or, for the kept profile, removes its site storage if the launch
/// asked ([`Launch::clear_site_storage`]) and releases it for the next sign-in.
/// Chrome in the kept profile is first asked to quit over its debug port, so
/// that it writes a cookie it just received to disk. If that fails or takes too
/// long, and for a scratch profile, it gets SIGTERM, then SIGKILL after a grace
/// period.
pub struct Browser {
    child: Child,
    live: u64,
    pub(crate) port: u16,
    pub(crate) ws_path: String,
    pub(crate) launch: Launch,
    close_grace: Duration,
    // Last: removed or released after the child has been stopped by
    // `Drop::drop`.
    profile: ProfileDir,
}

impl std::fmt::Debug for Browser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Browser")
            .field("pid", &self.child.id())
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl Browser {
    /// Whether Chrome has exited (the owner quit it, or it crashed).
    pub(crate) fn exited(&mut self) -> bool {
        self.try_reap().is_some()
    }

    fn try_reap(&mut self) -> Option<ExitStatus> {
        let child = &mut self.child;
        interrupt::reap_with(self.live, || child.try_wait().ok().flatten())
    }

    fn read_active_port(&mut self) -> Result<(u16, String), BrowserError> {
        let file = self.profile.path().join("DevToolsActivePort");
        let deadline = Instant::now() + PORT_DEADLINE;
        loop {
            if let Some(found) = std::fs::read_to_string(&file)
                .ok()
                .as_deref()
                .and_then(parse_active_port)
            {
                return Ok(found);
            }
            if let Some(status) = self.try_reap() {
                return Err(BrowserError::Launch(format!(
                    "Chrome exited before opening its debug port ({status})"
                )));
            }
            if interrupt::canceled() {
                return Err(BrowserError::Canceled);
            }
            if Instant::now() >= deadline {
                return Err(BrowserError::Launch(
                    "Chrome did not open its debug port within 20 seconds".into(),
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Ask Chrome to quit over its debug port and wait for it to exit. Chrome
    /// holds a cookie it just received in memory and writes it on a normal
    /// exit, which SIGTERM skips. `false` means it is still running.
    fn close_over_debug_port(&mut self) -> bool {
        // Zero is a launch that ended before the port was read.
        if self.port == 0 {
            return false;
        }
        let deadline = Instant::now() + self.close_grace;
        let Ok(transport) = WsTransport::connect(self.port, &self.ws_path) else {
            return false;
        };
        let answer_within = deadline.saturating_duration_since(Instant::now());
        // Never canceled: a first Ctrl-C is one way to get here, and the
        // cookie is still worth keeping.
        let mut cdp = Cdp::new(transport, answer_within, || false);
        match cdp.call("Browser.close", Value::Null, None) {
            // Chrome can close the socket before it answers.
            Ok(_) | Err(CdpError::Transport(_)) => {}
            Err(_) => return false,
        }
        while Instant::now() < deadline {
            if self.try_reap().is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn stop(&mut self) {
        if self.try_reap().is_some() {
            return;
        }
        // A scratch profile is about to be removed, so its cookies do not matter.
        if self.profile.scratch_path().is_none() && self.close_over_debug_port() {
            return;
        }
        #[cfg(unix)]
        if let Ok(pid) = libc::pid_t::try_from(self.child.id()) {
            // SAFETY: kill(2) on our own child, which has not been reaped
            // (`try_reap` just said so), so the pid is still ours.
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
            let grace = Instant::now() + STOP_GRACE;
            while Instant::now() < grace {
                if self.try_reap().is_some() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        let _ = self.child.kill();
        // SIGKILL is not ignorable, so this ends within milliseconds; the
        // bound keeps a drop from ever hanging the CLI on a process it
        // cannot reap.
        let bound = Instant::now() + STOP_GRACE;
        while self.try_reap().is_none() && Instant::now() < bound {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.stop();
        interrupt::unregister(self.live);
        // `profile` drops after this, with Chrome stopped: a scratch directory
        // is removed; the kept one's site storage is, if asked, and its lock
        // released.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::unpredictable;
    #[cfg(unix)]
    use crate::profile::{CHROME_PROFILE, SITE_STORAGE};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)]
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[cfg(unix)]
    use std::sync::{Arc, Mutex};

    #[test]
    fn the_override_variable_follows_the_family_prefix() {
        assert_eq!(chrome_env_var("sfi"), "SFI_CHROME");
        assert_eq!(chrome_env_var("m1f"), "M1F_CHROME");
        assert_eq!(chrome_env_var("example-cli"), "EXAMPLE_CLI_CHROME");
    }

    #[test]
    fn chrome_is_found_from_the_override_or_the_first_install() {
        let dir = std::env::temp_dir().join(format!("pk-cli-browser-find-{}", unpredictable()));
        std::fs::create_dir(&dir).unwrap();
        let first = dir.join("first");
        let second = dir.join("second");
        std::fs::write(&second, "").unwrap();
        let missing = dir.join("missing");

        // The first candidate that exists wins.
        let found = choose_chrome("X_CHROME", None, &[first.clone(), second.clone()]).unwrap();
        assert_eq!(found, second);
        // The override wins over the candidates when it exists...
        std::fs::write(&first, "").unwrap();
        let found = choose_chrome(
            "X_CHROME",
            Some(second.clone()),
            std::slice::from_ref(&first),
        )
        .unwrap();
        assert_eq!(found, second);
        // ...and is an error, naming the variable, when it does not; a
        // directory is not a binary either.
        for bad in [missing.clone(), dir.clone()] {
            let err =
                choose_chrome("X_CHROME", Some(bad), std::slice::from_ref(&first)).unwrap_err();
            assert!(err.to_string().contains("X_CHROME"), "{err}");
        }
        // Nothing found: the error says how to point at one.
        let err = choose_chrome("X_CHROME", None, &[missing]).unwrap_err();
        assert!(err.to_string().contains("set X_CHROME"), "{err}");
        assert!(matches!(err, BrowserError::ChromeNotFound(_)), "{err:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_active_port_file_is_read_only_when_complete() {
        let cases: &[(&str, Option<(u16, &str)>)] = &[
            (
                "9222\n/devtools/browser/0a1b-2c3d\n",
                Some((9222, "/devtools/browser/0a1b-2c3d")),
            ),
            (
                "51234\r\n/devtools/browser/abc\r\n",
                Some((51234, "/devtools/browser/abc")),
            ),
            (
                "9222\n/devtools/browser/abc",
                Some((9222, "/devtools/browser/abc")),
            ),
            // Half-written, empty, or malformed: keep waiting.
            ("", None),
            ("9222\n", None),
            ("9222", None),
            ("0\n/devtools/browser/abc\n", None),
            ("70000\n/devtools/browser/abc\n", None),
            ("port\n/devtools/browser/abc\n", None),
            ("9222\n/devtools/page/abc\n", None),
            ("9222\n/devtools/browser/\n", None),
            ("9222\n/devtools/browser/a?b\n", None),
            ("9222\n/devtools/browser/a/../b\n", None),
        ];
        for (text, want) in cases {
            let got = parse_active_port(text);
            let got = got.as_ref().map(|(p, s)| (*p, s.as_str()));
            assert_eq!(got, *want, "{text:?}");
        }
    }

    #[test]
    fn only_https_and_loopback_start_urls_are_handed_to_chrome() {
        for ok in [
            "https://example.com",
            "https://app.example.com/login?next=/",
            "http://127.0.0.1:47816/",
            "http://localhost:8080/start?x=1",
        ] {
            assert!(start_url_ok(ok), "{ok:?}");
        }
        for bad in [
            "http://example.com/",
            "http://127.0.0.1.example/",
            "http://localhost.example:80/",
            "http://user@127.0.0.1:80/",
            "http://[::1]:80/",
            "http://10.0.0.1/",
            "ftp://127.0.0.1/",
            "--remote-allow-origins=*",
            "--user-data-dir=/tmp/x",
            "-v",
            "example.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https://",
            "https://user@example.com/",
            "",
        ] {
            assert!(!start_url_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn chrome_gets_a_fresh_port_the_profile_and_the_pages_last() {
        let args = chrome_args(
            Path::new("/tmp/p"),
            &["https://a.example/".into(), "https://b.example/".into()],
        );
        assert_eq!(
            args,
            [
                "--remote-debugging-port=0",
                "--user-data-dir=/tmp/p",
                "--no-first-run",
                "--no-default-browser-check",
                "https://a.example/",
                "https://b.example/",
            ]
        );
        assert!(!args
            .iter()
            .any(|a| a.to_string_lossy().contains("automation")));
    }

    #[test]
    fn the_launch_refuses_bad_start_urls_before_touching_anything() {
        let err = Launch::new("t")
            .chrome("/nonexistent/chrome")
            .ctrl_c(false)
            .spawn()
            .unwrap_err();
        assert!(err.to_string().contains("start URL"), "{err}");
        let err = Launch::new("t")
            .url("--remote-allow-origins=*")
            .chrome("/nonexistent/chrome")
            .ctrl_c(false)
            .spawn()
            .unwrap_err();
        assert!(err.to_string().contains("neither an https URL"), "{err}");
        // A profile name that would need rewriting is refused, not mapped.
        for bad in ["", "a b", "../x", "a.b", &"x".repeat(65)] {
            let err = Launch::new("t")
                .url("https://app.example.com/")
                .chrome("/nonexistent/chrome")
                .ctrl_c(false)
                .profile_name(bad)
                .spawn()
                .unwrap_err();
            assert!(matches!(err, BrowserError::Invalid(_)), "{bad:?}: {err:?}");
            assert!(err.to_string().contains("browser profile name"), "{err}");
        }
    }

    /// A stand-in for Chrome (tests/fixtures/fake-chrome.sh) that writes
    /// `DevToolsActivePort` into the profile and sleeps, or exits early when
    /// its start page asks it to, or plays along with a [`FakeDebugPort`].
    /// Exercises launch, the port read and the teardown without a browser.
    #[cfg(unix)]
    const FAKE_CHROME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake-chrome.sh");

    #[cfg(unix)]
    fn alive(pid: u32) -> bool {
        // SAFETY: signal 0 only checks that the pid exists.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }

    /// A data dir of the test's own, standing in for the per-user one.
    #[cfg(unix)]
    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("pk-cli-browser-{tag}-{}", unpredictable()));
        std::fs::create_dir(&root).unwrap();
        root
    }

    #[cfg(unix)]
    fn fake_launch(bin: &str, root: &Path) -> Launch {
        Launch::new(bin)
            .url("https://app.example.com/login")
            .chrome(FAKE_CHROME)
            .ctrl_c(false)
            .quiet(true)
            .profile_root(root)
    }

    #[cfg(unix)]
    fn launch_args(profile: &Path) -> Vec<String> {
        std::fs::read_to_string(profile.join("args"))
            .unwrap()
            .lines()
            .map(String::from)
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn a_launched_browser_is_stopped_and_its_profile_removed_on_drop() {
        let root = temp_root("fresh");
        let mut browser = fake_launch("pk-cli-browser-test", &root)
            .fresh_profile(true)
            .spawn()
            .unwrap();
        assert_eq!(browser.port, 9222);
        assert_eq!(browser.ws_path, "/devtools/browser/fake-browser-id");
        let profile = browser.profile.path().to_path_buf();
        assert!(
            profile.starts_with(std::env::temp_dir()),
            "a scratch profile"
        );
        assert_eq!(
            launch_args(&profile),
            [
                "--remote-debugging-port=0",
                &format!("--user-data-dir={}", profile.display()),
                "--no-first-run",
                "--no-default-browser-check",
                "https://app.example.com/login",
            ]
        );
        assert!(!browser.exited());
        let pid = browser.child.id();
        assert!(alive(pid));
        drop(browser);
        assert!(!alive(pid), "Chrome is stopped");
        assert!(!profile.exists(), "the profile is removed");
        // A fresh profile never touches the kept one.
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        std::fs::remove_dir(&root).unwrap();
    }

    /// The default: Chrome runs in the kept profile, which outlives it, one
    /// sign-in at a time, and the previous run's debug port is never read.
    #[cfg(unix)]
    #[test]
    fn the_kept_profile_outlives_the_browser_one_sign_in_at_a_time() {
        let root = temp_root("kept");
        let kept = crate::profile::kept_profile_path(&root, "pk-cli-browser-kept", None);
        assert!(!kept.exists());

        let mut browser = fake_launch("pk-cli-browser-kept", &root).spawn().unwrap();
        let pid = browser.child.id();
        assert_eq!(browser.profile.path(), kept);
        assert_eq!(
            launch_args(&kept)[1],
            format!("--user-data-dir={}", kept.display())
        );
        assert!(!browser.exited());
        // What Chrome keeps (its cookie store) is written while it runs.
        std::fs::create_dir(kept.join("Default")).unwrap();
        std::fs::write(kept.join("Default").join("Cookies"), "x").unwrap();

        // A second sign-in is refused while this one holds the profile, and
        // launches nothing.
        let err = fake_launch("pk-cli-browser-kept", &root)
            .spawn()
            .unwrap_err();
        assert!(matches!(err, BrowserError::ProfileInUse(_)), "{err:?}");
        let msg = err.to_string();
        assert!(
            msg.contains("another pk-cli-browser-kept browser sign-in"),
            "{msg}"
        );
        assert!(msg.contains("--fresh-profile"), "{msg}");
        assert!(!browser.exited(), "the first window is untouched");

        drop(browser);
        assert!(!alive(pid), "Chrome is stopped");
        assert!(
            kept.join("Default").join("Cookies").exists(),
            "the profile stays"
        );

        // The next sign-in reuses it. A debug-port file left by the last
        // Chrome is removed before launch, so the new port is the one read.
        std::fs::write(
            kept.join("DevToolsActivePort"),
            "1111\n/devtools/browser/stale\n",
        )
        .unwrap();
        let browser = fake_launch("pk-cli-browser-kept", &root).spawn().unwrap();
        assert_eq!(browser.port, 9222);
        assert_eq!(browser.ws_path, "/devtools/browser/fake-browser-id");
        assert!(kept.join("Default").join("Cookies").exists());
        drop(browser);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn named_profiles_are_kept_apart() {
        let root = temp_root("named");
        let a = fake_launch("pk-cli-browser-named", &root)
            .profile_name("member-a")
            .spawn()
            .unwrap();
        // Another account's sign-in runs alongside, in its own profile.
        let b = fake_launch("pk-cli-browser-named", &root)
            .profile_name("member_b")
            .spawn()
            .unwrap();
        // Names that differ only in case are two accounts, even where the
        // filesystem folds case (APFS): both sign-ins run side by side.
        let upper = fake_launch("pk-cli-browser-named", &root)
            .profile_name("Member-A")
            .spawn()
            .unwrap();
        let dir = root.join("piekstra.pk-cli-browser-named");
        assert_eq!(a.profile.path(), dir.join("browser-profile-member-a"));
        assert_eq!(b.profile.path(), dir.join("browser-profile-member_b"));
        assert_eq!(upper.profile.path(), dir.join("browser-profile-+member-+a"));
        drop((a, b, upper));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_browser_that_dies_on_launch_is_reported_and_cleaned_up() {
        let root = temp_root("early");
        let before = profiles_named("pk-cli-browser-early");
        let err = fake_launch("pk-cli-browser-early", &root)
            .url("https://exit-early.example/")
            .fresh_profile(true)
            .spawn()
            .unwrap_err();
        assert!(err.to_string().contains("exited before"), "{err}");
        assert_eq!(profiles_named("pk-cli-browser-early"), before);

        let err = fake_launch("pk-cli-browser-early", &root)
            .chrome("/nonexistent/chrome")
            .fresh_profile(true)
            .spawn()
            .unwrap_err();
        assert!(err.to_string().contains("launching"), "{err}");
        assert_eq!(profiles_named("pk-cli-browser-early"), before);

        // In the kept profile the failure leaves the profile and frees it
        // for the next sign-in.
        let err = fake_launch("pk-cli-browser-early", &root)
            .url("https://exit-early.example/")
            .spawn()
            .unwrap_err();
        assert!(err.to_string().contains("exited before"), "{err}");
        let kept = crate::profile::kept_profile_path(&root, "pk-cli-browser-early", None);
        assert!(kept.is_dir());
        drop(fake_launch("pk-cli-browser-early", &root).spawn().unwrap());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// What the stand-in debug port does when asked for `Browser.close`.
    #[cfg(unix)]
    #[derive(Clone, Copy)]
    enum OnClose {
        AnswerAndExit,
        /// Closes the socket unanswered, and Chrome exits.
        HangUpAndExit,
        /// Chrome answers and stays up.
        AnswerAndStay,
        NeverAnswer,
        Refuse,
    }

    /// A loopback websocket standing in for Chrome's debug port, for a fake
    /// Chrome started with [`close_url`] in the kept profile `profile`.
    #[cfg(unix)]
    struct FakeDebugPort {
        port: u16,
        connections: Arc<AtomicUsize>,
        methods: Arc<Mutex<Vec<String>>>,
    }

    #[cfg(unix)]
    impl FakeDebugPort {
        fn start(profile: PathBuf, on_close: OnClose) -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let connections = Arc::default();
            let methods = Arc::default();
            let debug_port = FakeDebugPort {
                port,
                connections: Arc::clone(&connections),
                methods: Arc::clone(&methods),
            };
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    connections.fetch_add(1, Ordering::SeqCst);
                    let mut ws = tungstenite::accept(stream.unwrap()).unwrap();
                    let Ok(tungstenite::Message::Text(text)) = ws.read() else {
                        continue;
                    };
                    let request: Value = serde_json::from_str(text.as_str()).unwrap();
                    methods
                        .lock()
                        .unwrap()
                        .push(request["method"].as_str().unwrap().to_owned());
                    std::fs::write(profile.join("close-seen"), "").unwrap();
                    let reply = match on_close {
                        OnClose::AnswerAndExit | OnClose::AnswerAndStay => {
                            serde_json::json!({"id": request["id"], "result": {}})
                        }
                        OnClose::Refuse => serde_json::json!({
                            "id": request["id"],
                            "error": {"code": -32601, "message": "not here"},
                        }),
                        OnClose::HangUpAndExit => {
                            drop(ws);
                            std::fs::write(profile.join("close-now"), "").unwrap();
                            continue;
                        }
                        OnClose::NeverAnswer => {
                            while ws.read().is_ok() {}
                            continue;
                        }
                    };
                    ws.send(tungstenite::Message::text(reply.to_string()))
                        .unwrap();
                    if matches!(on_close, OnClose::AnswerAndExit) {
                        std::fs::write(profile.join("close-now"), "").unwrap();
                    }
                    while ws.read().is_ok() {}
                }
            });
            debug_port
        }

        fn connections(&self) -> usize {
            self.connections.load(Ordering::SeqCst)
        }

        fn methods(&self) -> Vec<String> {
            self.methods.lock().unwrap().clone()
        }
    }

    /// A start page that makes the fake Chrome advertise `port`, wait for
    /// `close-now` in its profile and leave a marker saying how it was stopped.
    #[cfg(unix)]
    fn close_url(port: u16) -> String {
        format!("https://close-port-{port}.example/")
    }

    #[cfg(unix)]
    fn closed_over_the_port(profile: &Path) -> bool {
        profile.join("closed-over-port").exists()
    }

    #[cfg(unix)]
    fn stopped_by_signal(profile: &Path) -> bool {
        profile.join("stopped-by-signal").exists()
    }

    #[cfg(unix)]
    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let bound = Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(Instant::now() < bound, "waited too long for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The default path: Chrome quits when asked, nothing signals it, and the
    /// kept profile is free for the next sign-in.
    #[cfg(unix)]
    #[test]
    fn chrome_in_a_kept_profile_is_closed_over_its_debug_port() {
        let root = temp_root("close");
        let bin = "pk-cli-browser-close";
        let kept = crate::profile::kept_profile_path(&root, bin, None);
        let debug = FakeDebugPort::start(kept.clone(), OnClose::AnswerAndExit);
        let browser = fake_launch(bin, &root)
            .url(close_url(debug.port))
            .spawn()
            .unwrap();
        assert_eq!(browser.port, debug.port);
        let pid = browser.child.id();

        drop(browser);
        assert_eq!(debug.methods(), ["Browser.close"]);
        assert!(closed_over_the_port(&kept));
        assert!(!stopped_by_signal(&kept));
        assert!(!alive(pid), "Chrome is stopped");
        drop(fake_launch(bin, &root).spawn().unwrap());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Chrome can go before its answer does: the socket closing is not a
    /// failure while Chrome is on its way out.
    #[cfg(unix)]
    #[test]
    fn a_socket_closed_before_the_answer_still_waits_for_the_exit() {
        let root = temp_root("close-hangup");
        let bin = "pk-cli-browser-close-hangup";
        let kept = crate::profile::kept_profile_path(&root, bin, None);
        let debug = FakeDebugPort::start(kept.clone(), OnClose::HangUpAndExit);
        let browser = fake_launch(bin, &root)
            .url(close_url(debug.port))
            .spawn()
            .unwrap();

        drop(browser);
        assert_eq!(debug.methods(), ["Browser.close"]);
        assert!(closed_over_the_port(&kept));
        assert!(!stopped_by_signal(&kept));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Nothing on the port: the signals take over at once, without the wait.
    #[cfg(unix)]
    #[test]
    fn a_dead_debug_port_falls_back_to_the_signals_at_once() {
        let root = temp_root("close-dead");
        let bin = "pk-cli-browser-close-dead";
        let kept = crate::profile::kept_profile_path(&root, bin, None);
        let closed_port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let mut browser = fake_launch(bin, &root)
            .url(close_url(closed_port))
            .spawn()
            .unwrap();
        browser.close_grace = Duration::from_secs(30);
        let pid = browser.child.id();

        let started = Instant::now();
        drop(browser);
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(stopped_by_signal(&kept));
        assert!(!closed_over_the_port(&kept));
        assert!(!alive(pid), "Chrome is stopped");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A port that takes the connection and never speaks costs the bound on
    /// the handshake, then the signals take over.
    #[cfg(unix)]
    #[test]
    fn a_port_that_never_finishes_the_handshake_falls_back_to_the_signals() {
        let root = temp_root("close-mute");
        let bin = "pk-cli-browser-close-mute";
        let kept = crate::profile::kept_profile_path(&root, bin, None);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut browser = fake_launch(bin, &root)
            .url(close_url(port))
            .spawn()
            .unwrap();
        browser.close_grace = Duration::from_secs(30);

        let started = Instant::now();
        drop(browser);
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(stopped_by_signal(&kept));
        drop(listener);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Chrome answers, or nothing does, and it does not exit: the wait ends at
    /// the bound, and the signals stop it.
    #[cfg(unix)]
    #[test]
    fn a_chrome_that_does_not_quit_falls_back_to_the_signals_at_the_bound() {
        for (tag, on_close) in [
            ("stay", OnClose::AnswerAndStay),
            ("silent", OnClose::NeverAnswer),
        ] {
            let root = temp_root(&format!("close-{tag}"));
            let bin = format!("pk-cli-browser-close-{tag}");
            let kept = crate::profile::kept_profile_path(&root, &bin, None);
            let debug = FakeDebugPort::start(kept.clone(), on_close);
            let mut browser = fake_launch(&bin, &root)
                .url(close_url(debug.port))
                .spawn()
                .unwrap();
            browser.close_grace = Duration::from_millis(400);
            let pid = browser.child.id();

            let started = Instant::now();
            drop(browser);
            let took = started.elapsed();
            assert!(took >= Duration::from_millis(400), "{tag}: {took:?}");
            assert!(took < CLOSE_GRACE + STOP_GRACE, "{tag}: {took:?}");
            assert_eq!(debug.methods(), ["Browser.close"], "{tag}");
            assert!(stopped_by_signal(&kept), "{tag}");
            assert!(!closed_over_the_port(&kept), "{tag}");
            assert!(!alive(pid), "{tag}: Chrome is stopped");
            std::fs::remove_dir_all(&root).unwrap();
        }
    }

    /// A refusal is an answer: there is no point waiting out the bound.
    #[cfg(unix)]
    #[test]
    fn a_refused_close_falls_back_to_the_signals_at_once() {
        let root = temp_root("close-refused");
        let bin = "pk-cli-browser-close-refused";
        let kept = crate::profile::kept_profile_path(&root, bin, None);
        let debug = FakeDebugPort::start(kept.clone(), OnClose::Refuse);
        let mut browser = fake_launch(bin, &root)
            .url(close_url(debug.port))
            .spawn()
            .unwrap();
        browser.close_grace = Duration::from_secs(30);

        let started = Instant::now();
        drop(browser);
        assert!(started.elapsed() < Duration::from_secs(20));
        assert_eq!(debug.methods(), ["Browser.close"]);
        assert!(stopped_by_signal(&kept));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A scratch profile's cookies go with it, so nothing connects, and a
    /// Chrome that has already exited has nothing left to ask.
    #[cfg(unix)]
    #[test]
    fn only_a_running_chrome_in_a_kept_profile_is_asked_to_close() {
        let root = temp_root("close-not");
        let bin = "pk-cli-browser-close-not";
        let kept = crate::profile::kept_profile_path(&root, bin, None);
        let debug = FakeDebugPort::start(kept.clone(), OnClose::AnswerAndExit);

        let scratch = fake_launch(bin, &root)
            .url(close_url(debug.port))
            .fresh_profile(true)
            .spawn()
            .unwrap();
        let pid = scratch.child.id();
        drop(scratch);
        assert!(!alive(pid), "Chrome is stopped");
        assert_eq!(debug.connections(), 0, "scratch");

        let mut gone = fake_launch(bin, &root)
            .url(close_url(debug.port))
            .spawn()
            .unwrap();
        std::fs::write(kept.join("close-now"), "").unwrap();
        wait_for("the fake Chrome to exit", || gone.exited());
        drop(gone);
        assert_eq!(debug.connections(), 0, "already exited");

        // A launch that ended before the port was read has no port to ask.
        std::fs::remove_file(kept.join("close-now")).unwrap();
        let mut unread = fake_launch(bin, &root)
            .url(close_url(debug.port))
            .spawn()
            .unwrap();
        unread.port = 0;
        drop(unread);
        assert_eq!(debug.connections(), 0, "port not read");
        assert!(stopped_by_signal(&kept));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    const CTRL_C_CHILD_ROOT: &str = "PK_CLI_BROWSER_TEST_CTRL_C_ROOT";

    /// The child half of the Ctrl-C tests, which need a process of their own:
    /// the handler and the cancel flag are process-wide, and a second Ctrl-C
    /// exits the process. A CLI waiting on a Chrome that drops its guard on
    /// the first Ctrl-C and exits 0 once the guard has dropped.
    #[cfg(unix)]
    fn ctrl_c_child(root: &Path, on_close: OnClose) -> ! {
        let bin = "pk-cli-browser-ctrl-c";
        let kept = crate::profile::kept_profile_path(root, bin, None);
        let debug = FakeDebugPort::start(kept, on_close);
        let browser = fake_launch(bin, root)
            .url(close_url(debug.port))
            .ctrl_c(true)
            .spawn()
            .unwrap();
        std::fs::write(root.join("chrome-pid"), browser.child.id().to_string()).unwrap();
        while !interrupt::canceled() {
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(browser);
        std::process::exit(0);
    }

    /// Start this test binary again, running just `test` as the child.
    #[cfg(unix)]
    fn start_ctrl_c_child(test: &str, root: &Path) -> (std::process::Child, u32) {
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--test-threads=1"])
            .env(CTRL_C_CHILD_ROOT, root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut chrome = None;
        wait_for("the child's Chrome", || {
            chrome = std::fs::read_to_string(root.join("chrome-pid"))
                .ok()
                .and_then(|pid| pid.parse().ok());
            chrome.is_some()
        });
        (child, chrome.unwrap())
    }

    #[cfg(unix)]
    fn interrupt_process(child: &std::process::Child) {
        // SAFETY: kill(2) on a child this test spawned and has not reaped.
        unsafe {
            libc::kill(child.id() as libc::pid_t, libc::SIGINT);
        }
    }

    #[cfg(unix)]
    fn exit_code_of(child: &mut std::process::Child) -> Option<i32> {
        let mut status = None;
        wait_for("the child to exit", || {
            status = child.try_wait().unwrap();
            status.is_some()
        });
        status.unwrap().code()
    }

    /// The close runs after a first Ctrl-C, which is what a canceled wait
    /// looks like to the guard.
    #[cfg(unix)]
    #[test]
    fn a_first_ctrl_c_still_closes_over_the_debug_port() {
        if let Ok(root) = std::env::var(CTRL_C_CHILD_ROOT) {
            ctrl_c_child(Path::new(&root), OnClose::AnswerAndExit);
        }
        let root = temp_root("ctrl-c-once");
        let kept = crate::profile::kept_profile_path(&root, "pk-cli-browser-ctrl-c", None);
        let (mut child, _chrome) = start_ctrl_c_child(
            "chrome::tests::a_first_ctrl_c_still_closes_over_the_debug_port",
            &root,
        );

        interrupt_process(&child);
        assert_eq!(exit_code_of(&mut child), Some(0));
        assert!(closed_over_the_port(&kept));
        assert!(!stopped_by_signal(&kept));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A second Ctrl-C does not wait for the close: it kills Chrome and exits
    /// 130, well inside the bound, and the kept profile stays.
    #[cfg(unix)]
    #[test]
    fn a_second_ctrl_c_during_the_close_exits_at_once() {
        if let Ok(root) = std::env::var(CTRL_C_CHILD_ROOT) {
            ctrl_c_child(Path::new(&root), OnClose::NeverAnswer);
        }
        let root = temp_root("ctrl-c-twice");
        let kept = crate::profile::kept_profile_path(&root, "pk-cli-browser-ctrl-c", None);
        let (mut child, chrome) = start_ctrl_c_child(
            "chrome::tests::a_second_ctrl_c_during_the_close_exits_at_once",
            &root,
        );

        interrupt_process(&child);
        wait_for("the close to start", || kept.join("close-seen").exists());
        let started = Instant::now();
        interrupt_process(&child);
        assert_eq!(exit_code_of(&mut child), Some(130));
        assert!(started.elapsed() < CLOSE_GRACE);
        wait_for("Chrome to be gone", || !alive(chrome));
        assert!(!stopped_by_signal(&kept), "killed, not signaled to stop");
        assert!(kept.is_dir());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A kept profile as earlier runs leave it, with its directory created
    /// the way a launch creates it: the cookie store and preferences, and
    /// every kind of site storage, holding dummy values.
    #[cfg(unix)]
    fn kept_profile_with_storage(root: &Path, bin: &str) -> PathBuf {
        let kept = ProfileDir::open_kept(root, bin, None, Path::new(FAKE_CHROME))
            .unwrap()
            .path()
            .to_path_buf();
        plant_cookies(&kept);
        plant_site_storage(&kept);
        kept
    }

    #[cfg(unix)]
    fn plant_cookies(profile: &Path) {
        let default = profile.join(CHROME_PROFILE);
        std::fs::create_dir_all(default.join("Network")).unwrap();
        std::fs::write(default.join("Cookies"), "dummy-cookie").unwrap();
        std::fs::write(default.join("Network").join("Cookies"), "dummy-cookie").unwrap();
        std::fs::write(default.join("Preferences"), "{}").unwrap();
    }

    #[cfg(unix)]
    fn plant_site_storage(profile: &Path) {
        for name in SITE_STORAGE {
            let dir = profile.join(CHROME_PROFILE).join(name).join("leveldb");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("000003.log"), "dummy-refresh-token").unwrap();
        }
    }

    #[cfg(unix)]
    fn assert_cookies_kept(profile: &Path) {
        let default = profile.join(CHROME_PROFILE);
        for file in [
            default.join("Cookies"),
            default.join("Network").join("Cookies"),
        ] {
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "dummy-cookie");
        }
        assert!(default.join("Preferences").exists());
    }

    /// Which of the site storage paths are there, links included.
    #[cfg(unix)]
    fn storage_left(profile: &Path) -> Vec<&'static str> {
        SITE_STORAGE
            .into_iter()
            .filter(|name| {
                std::fs::symlink_metadata(profile.join(CHROME_PROFILE).join(name)).is_ok()
            })
            .collect()
    }

    /// What the fake Chrome found in `Default` as it started.
    #[cfg(unix)]
    fn default_at_launch(profile: &Path) -> Vec<String> {
        std::fs::read_to_string(profile.join("default-at-launch"))
            .unwrap()
            .lines()
            .map(String::from)
            .collect()
    }

    /// The whole run: nothing of the site storage is there when Chrome
    /// starts, and what a Chrome writes while it runs, and as it stops, is
    /// gone once the guard has dropped. The cookies stay throughout. Nothing
    /// listens on this fake's port, so this is the signal path, and
    /// `what_chrome_writes_as_it_closes_over_the_port_is_removed` is the close.
    #[cfg(unix)]
    #[test]
    fn site_storage_goes_before_chrome_starts_and_again_once_it_stops() {
        let root = temp_root("storage");
        let bin = "pk-cli-browser-storage";
        let kept = kept_profile_with_storage(&root, bin);

        let browser = fake_launch(bin, &root)
            .url("https://flush-on-stop.example/")
            .clear_site_storage(true)
            .spawn()
            .unwrap();
        let pid = browser.child.id();
        let found = default_at_launch(&kept);
        for name in SITE_STORAGE {
            assert!(!found.iter().any(|f| f == name), "{name} in {found:?}");
        }
        for name in ["Cookies", "Network", "Preferences"] {
            assert!(found.iter().any(|f| f == name), "{name} in {found:?}");
        }
        assert_cookies_kept(&kept);

        plant_site_storage(&kept);
        drop(browser);
        assert!(!alive(pid), "Chrome is stopped");
        assert!(stopped_by_signal(&kept));
        assert!(
            kept.join("flushed-on-stop").exists(),
            "Chrome wrote to its storage as it stopped"
        );
        assert_eq!(storage_left(&kept), [] as [&str; 0]);
        assert_cookies_kept(&kept);
        assert!(kept.join("pk-cli-browser.lock").exists());

        // The next sign-in goes ahead in the same profile.
        drop(
            fake_launch(bin, &root)
                .clear_site_storage(true)
                .spawn()
                .unwrap(),
        );
        assert_cookies_kept(&kept);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The close waits for Chrome's exit before the storage goes, so the removal
    /// takes what that exit wrote.
    #[cfg(unix)]
    #[test]
    fn what_chrome_writes_as_it_closes_over_the_port_is_removed() {
        let root = temp_root("storage-close");
        let bin = "pk-cli-browser-storage-close";
        let kept = kept_profile_with_storage(&root, bin);
        let debug = FakeDebugPort::start(kept.clone(), OnClose::AnswerAndExit);

        let browser = fake_launch(bin, &root)
            .url(close_url(debug.port))
            .url("https://flush-on-stop.example/")
            .clear_site_storage(true)
            .spawn()
            .unwrap();
        let found = default_at_launch(&kept);
        for name in SITE_STORAGE {
            assert!(!found.iter().any(|f| f == name), "{name} in {found:?}");
        }

        plant_site_storage(&kept);
        drop(browser);
        assert_eq!(debug.methods(), ["Browser.close"]);
        assert!(closed_over_the_port(&kept));
        assert!(!stopped_by_signal(&kept));
        assert!(
            kept.join("flushed-on-stop").exists(),
            "Chrome wrote to its storage as it closed"
        );
        assert_eq!(storage_left(&kept), [] as [&str; 0]);
        assert_cookies_kept(&kept);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The check for a running Chrome comes after the close, not before it: the
    /// process asked to quit exits, the browser holding the profile does not
    /// (a relaunch to update), and its storage is not removed under it.
    #[cfg(unix)]
    #[test]
    fn a_chrome_left_running_after_the_close_keeps_its_storage() {
        let root = temp_root("storage-close-holder");
        let bin = "pk-cli-browser-storage-close-holder";
        let kept = kept_profile_with_storage(&root, bin);
        let debug = FakeDebugPort::start(kept.clone(), OnClose::AnswerAndExit);
        let mut holder = std::process::Command::new("/bin/sleep")
            .arg("60")
            .spawn()
            .unwrap();

        let browser = fake_launch(bin, &root)
            .url(close_url(debug.port))
            .url(format!("https://leave-holder-{}.example/", holder.id()))
            .clear_site_storage(true)
            .spawn()
            .unwrap();
        plant_site_storage(&kept);
        drop(browser);
        assert_eq!(debug.methods(), ["Browser.close"]);
        assert!(closed_over_the_port(&kept));
        assert!(alive(holder.id()));
        assert_eq!(storage_left(&kept), SITE_STORAGE, "not removed under it");
        assert_cookies_kept(&kept);

        holder.kill().unwrap();
        holder.wait().unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The process the guard spawned ends and the browser does not, as with a
    /// wrapper that does not `exec` it: the storage is not removed under it,
    /// and the next launch clears it once that browser is gone.
    #[cfg(unix)]
    #[test]
    fn a_chrome_still_running_after_the_spawned_process_ends_keeps_its_storage() {
        let root = temp_root("storage-holder");
        let bin = "pk-cli-browser-storage-holder";
        let kept = kept_profile_with_storage(&root, bin);
        let mut holder = std::process::Command::new("/bin/sleep")
            .arg("60")
            .spawn()
            .unwrap();

        let mut browser = fake_launch(bin, &root)
            .url(format!("https://leave-holder-{}.example/", holder.id()))
            .clear_site_storage(true)
            .spawn()
            .unwrap();
        let wrapper_gone = Instant::now() + Duration::from_secs(10);
        while !browser.exited() {
            assert!(Instant::now() < wrapper_gone, "the wrapper exits by itself");
            std::thread::sleep(Duration::from_millis(20));
        }
        plant_site_storage(&kept);
        drop(browser);
        assert!(alive(holder.id()));
        assert_eq!(storage_left(&kept), SITE_STORAGE, "not removed under it");
        assert_cookies_kept(&kept);

        // The lock is what the next launch reads too, and it refuses.
        let err = fake_launch(bin, &root)
            .clear_site_storage(true)
            .spawn()
            .unwrap_err();
        assert!(matches!(err, BrowserError::ProfileInUse(_)), "{err:?}");
        assert_eq!(storage_left(&kept), SITE_STORAGE);

        // That window closed: the next launch clears the storage.
        holder.kill().unwrap();
        holder.wait().unwrap();
        let browser = fake_launch(bin, &root)
            .clear_site_storage(true)
            .spawn()
            .unwrap();
        let found = default_at_launch(&kept);
        for name in SITE_STORAGE {
            assert!(!found.iter().any(|f| f == name), "{name} in {found:?}");
        }
        drop(browser);
        assert_eq!(storage_left(&kept), [] as [&str; 0]);
        assert_cookies_kept(&kept);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_named_profile_is_cleared_on_its_own() {
        let root = temp_root("storage-named");
        let bin = "pk-cli-browser-storage-named";
        let kept = kept_profile_with_storage(&root, bin);
        let named = crate::profile::kept_profile_path(&root, bin, Some("member-a"));
        std::fs::create_dir_all(&named).unwrap();
        std::fs::set_permissions(&named, std::fs::Permissions::from_mode(0o700)).unwrap();
        plant_cookies(&named);
        plant_site_storage(&named);

        let browser = fake_launch(bin, &root)
            .profile_name("member-a")
            .clear_site_storage(true)
            .spawn()
            .unwrap();
        assert_eq!(storage_left(&named), [] as [&str; 0]);
        drop(browser);
        assert_cookies_kept(&named);
        assert_eq!(storage_left(&kept), SITE_STORAGE, "the default one is left");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Permissions do not bind for root, so it is skipped there.
    #[cfg(unix)]
    #[test]
    fn a_launch_that_cannot_remove_site_storage_starts_no_chrome() {
        // SAFETY: geteuid(2) takes no arguments and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let root = temp_root("storage-stuck");
        let bin = "pk-cli-browser-storage-stuck";
        let kept = kept_profile_with_storage(&root, bin);
        let default = kept.join(CHROME_PROFILE);

        std::fs::set_permissions(&default, std::fs::Permissions::from_mode(0o500)).unwrap();
        let err = fake_launch(bin, &root)
            .clear_site_storage(true)
            .spawn()
            .unwrap_err();
        std::fs::set_permissions(&default, std::fs::Permissions::from_mode(0o700)).unwrap();

        assert!(matches!(err, BrowserError::Profile(_)), "{err:?}");
        let msg = err.to_string();
        let path = default.join(SITE_STORAGE[0]);
        assert!(msg.contains(&path.display().to_string()), "{msg}");
        assert!(msg.contains("refusing to launch"), "{msg}");
        assert_eq!(err.exit_code(), 1);
        assert!(!kept.join("args").exists(), "no Chrome started");
        assert_cookies_kept(&kept);

        // Repaired, the next sign-in goes ahead: the refusal freed the lock.
        drop(
            fake_launch(bin, &root)
                .clear_site_storage(true)
                .spawn()
                .unwrap(),
        );
        assert!(kept.join("args").exists());
        assert_eq!(storage_left(&kept), [] as [&str; 0]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A link at each path, at launch and again on close, and one inside a
    /// real directory: each goes as a link, and what it points to stays.
    #[cfg(unix)]
    #[test]
    fn a_symlink_in_site_storage_is_removed_and_its_target_left() {
        use std::os::unix::fs::symlink;
        let root = temp_root("storage-link");
        let bin = "pk-cli-browser-storage-link";
        let outside = root.join("outside");
        std::fs::create_dir(&outside).unwrap();
        let keep = outside.join("keep");
        std::fs::write(&keep, "dummy-refresh-token").unwrap();
        let kept = ProfileDir::open_kept(&root, bin, None, Path::new(FAKE_CHROME))
            .unwrap()
            .path()
            .to_path_buf();
        plant_cookies(&kept);
        let default = kept.join(CHROME_PROFILE);
        let plant_links = || {
            symlink(&outside, default.join("Local Storage")).unwrap();
            symlink(&keep, default.join("Session Storage")).unwrap();
            symlink(root.join("gone"), default.join("WebStorage")).unwrap();
            std::fs::create_dir(default.join("IndexedDB")).unwrap();
            symlink(&outside, default.join("IndexedDB").join("link")).unwrap();
        };
        let assert_target_untouched = || {
            assert_eq!(
                std::fs::read_to_string(&keep).unwrap(),
                "dummy-refresh-token"
            );
            assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
        };

        plant_links();
        let browser = fake_launch(bin, &root)
            .clear_site_storage(true)
            .spawn()
            .unwrap();
        assert_eq!(storage_left(&kept), [] as [&str; 0]);
        assert_target_untouched();

        plant_links();
        drop(browser);
        assert_eq!(storage_left(&kept), [] as [&str; 0]);
        assert_target_untouched();
        assert_cookies_kept(&kept);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// `Default` itself a link: every path would go through it, so nothing
    /// is removed and no Chrome starts.
    #[cfg(unix)]
    #[test]
    fn a_symlinked_chrome_profile_refuses_the_launch_and_keeps_its_target() {
        let root = temp_root("storage-default-link");
        let bin = "pk-cli-browser-storage-default-link";
        let outside = root.join("outside");
        plant_site_storage(&outside);
        let kept = ProfileDir::open_kept(&root, bin, None, Path::new(FAKE_CHROME))
            .unwrap()
            .path()
            .to_path_buf();
        let link = kept.join(CHROME_PROFILE);
        std::os::unix::fs::symlink(outside.join(CHROME_PROFILE), &link).unwrap();

        let err = fake_launch(bin, &root)
            .clear_site_storage(true)
            .spawn()
            .unwrap_err();
        assert!(matches!(err, BrowserError::Profile(_)), "{err:?}");
        let msg = err.to_string();
        assert!(msg.contains(&link.display().to_string()), "{msg}");
        assert!(msg.contains("is a symlink; refusing to launch"), "{msg}");
        assert!(!kept.join("args").exists(), "no Chrome started");
        assert_eq!(storage_left(&outside), SITE_STORAGE);
        assert!(std::fs::symlink_metadata(&link).is_ok(), "the link stays");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn with_the_option_off_site_storage_stays() {
        let root = temp_root("storage-off");
        let bin = "pk-cli-browser-storage-off";
        let kept = kept_profile_with_storage(&root, bin);
        for launch in [
            fake_launch(bin, &root),
            fake_launch(bin, &root).clear_site_storage(false),
        ] {
            let browser = launch.spawn().unwrap();
            let found = default_at_launch(&kept);
            for name in SITE_STORAGE {
                assert!(found.iter().any(|f| f == name), "{name} in {found:?}");
            }
            drop(browser);
            assert_eq!(storage_left(&kept), SITE_STORAGE);
            assert_cookies_kept(&kept);
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A scratch profile runs as it would without the option, and the kept
    /// one is neither read nor changed.
    #[cfg(unix)]
    #[test]
    fn a_scratch_profile_ignores_the_option() {
        let root = temp_root("storage-scratch");
        let bin = "pk-cli-browser-storage-scratch";
        let kept = kept_profile_with_storage(&root, bin);

        let browser = fake_launch(bin, &root)
            .fresh_profile(true)
            .clear_site_storage(true)
            .spawn()
            .unwrap();
        let scratch = browser.profile.path().to_path_buf();
        assert!(scratch.starts_with(std::env::temp_dir()));
        assert_ne!(scratch, kept);
        assert_eq!(browser.profile.scratch_path(), Some(scratch.clone()));
        assert_eq!(default_at_launch(&scratch), [] as [&str; 0]);
        plant_site_storage(&scratch);
        drop(browser);

        assert!(!scratch.exists(), "removed whole, as any scratch profile");
        assert_eq!(storage_left(&kept), SITE_STORAGE);
        assert_cookies_kept(&kept);
        assert!(!kept.join("args").exists(), "the kept one is not launched");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    fn profiles_named(prefix: &str) -> usize {
        std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{prefix}-browser-login-{}-", std::process::id()))
            })
            .count()
    }
}
