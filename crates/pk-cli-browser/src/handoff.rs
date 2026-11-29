//! The first sign-in made in a Chrome without a debug port
//! ([`Launch::sign_in_without_port`](crate::Launch::sign_in_without_port)).
//!
//! Some bot managers refuse a sign-in made in a window that has a DevTools
//! debug port, and accept the same person in a plain window. This runs the
//! sign-in in a plain Chrome in the kept profile, notices it from the
//! profile's cookie database, quits that Chrome so the session is saved,
//! and hands back to [`Launch::spawn`](crate::Launch::spawn), whose port
//! launch then restores the signed-in session.
//!
//! The session survives the restart only when the profile restores its last
//! session (`session.restore_on_startup = 1`). That preference lives in
//! `Default/Secure Preferences`, which Chrome signs, so writing it into the
//! profile's files is undone on the next start. It is set once per profile
//! through Chrome's own settings page instead ([`ensure_restore`]).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::cdp::{Cdp, CdpError, WsTransport};
use crate::chrome::parse_active_port;
use crate::error::BrowserError;
use crate::interrupt;
use crate::profile::ProfileDir;

/// How often the cookie database is read while the owner signs in.
const POLL: Duration = Duration::from_secs(2);
/// How long Chrome gets to quit after SIGINT. A normal quit writes the
/// session and the cookies, which takes a few seconds on a slow disk.
const QUIT_GRACE: Duration = Duration::from_secs(30);
/// How long Chrome gets to exit after `Browser.close`, before SIGINT.
const CLOSE_WAIT: Duration = Duration::from_secs(10);
/// How long one `sqlite3` read may take before it is killed.
const READ_BOUND: Duration = Duration::from_secs(5);
/// How long Chrome gets to write `DevToolsActivePort` for the settings
/// launch.
const PORT_DEADLINE: Duration = Duration::from_secs(20);
/// One CDP call while setting the preference; the page script below waits
/// up to 10 seconds for the settings page to render.
const SETUP_CALL: Duration = Duration::from_secs(15);
/// After the sign-in cookie is on disk, before the quit: the page that set
/// it is often still redirecting and setting the rest of the session.
const SETTLE: Duration = Duration::from_secs(2);

/// The value of `session.restore_on_startup` that restores the last session
/// ("Continue where you left off").
const RESTORE_LAST_SESSION: i64 = 1;

/// Runs in `chrome://settings/onStartup`: find the "Continue where you left
/// off" choice inside the page's shadow roots and click it, then wait until
/// the settings API reports the preference set. The radio is found by its
/// value, which does not depend on the browser's language, and by its
/// English label as a second try. A label match must be exact: a sibling
/// choice reads "Continue where you left off and open a specific set of
/// pages".
const SET_RESTORE_JS: &str = r#"(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const walk = (root, out) => {
    for (const el of root.querySelectorAll('*')) {
      out.push(el);
      if (el.shadowRoot) walk(el.shadowRoot, out);
    }
    return out;
  };
  const pick = () => {
    const radios = walk(document, []).filter((el) => el.tagName === 'CONTROLLED-RADIO-BUTTON');
    const onStartup = (el) => {
      const host = el.getRootNode().host;
      return !!host && host.tagName === 'SETTINGS-ON-STARTUP-PAGE';
    };
    return radios.find((el) => onStartup(el) && el.getAttribute('name') === '1')
      || radios.find((el) => /^\s*Continue where you left off\s*$/i.test(el.getAttribute('label') || ''));
  };
  const value = async () => {
    try {
      const pref = await chrome.settingsPrivate.getPref('session.restore_on_startup');
      return pref && pref.value;
    } catch (e) {
      return undefined;
    }
  };
  for (let i = 0; i < 50; i++) {
    const el = pick();
    if (el) {
      el.click();
      for (let j = 0; j < 25; j++) {
        if ((await value()) === 1) return 'set';
        await sleep(200);
      }
      return 'clicked';
    }
    await sleep(200);
  }
  return 'missing';
})()"#;

/// What tells the crate the owner has signed in, in a window with no debug
/// port to read it from: the sign-in cookie, by its name and the site's
/// domain, appearing in the profile's cookie database newer than before the
/// window opened. For
/// [`Launch::sign_in_without_port`](crate::Launch::sign_in_without_port).
///
/// The crate reads the cookie's creation time only, never its value (Chrome
/// encrypts values at rest), with the `sqlite3` command on `PATH`
/// (`sqlite3 -readonly` on the database opened `immutable`, so Chrome's own
/// writes are never blocked). Without `sqlite3`, or when the database cannot
/// be read before the window opens, it waits for the owner to quit Chrome
/// instead, and says so on stderr.
#[derive(Debug, Clone)]
pub struct SignInWait {
    pub(crate) domain: String,
    pub(crate) cookie: String,
    pub(crate) within: Option<Duration>,
    pub(crate) sqlite: OsString,
}

impl SignInWait {
    /// Wait for the cookie `cookie` (a name, such as the one the sign-in
    /// response sets) on `domain` or any subdomain of it (`example.com`
    /// matches `example.com`, `.example.com` and `www.example.com`).
    ///
    /// `domain` is lowercase letters, digits, `-` and `.`; `cookie` is an
    /// RFC 6265 token. Anything else fails
    /// [`Launch::spawn`](crate::Launch::spawn) as [`BrowserError::Invalid`]
    /// before Chrome starts.
    ///
    /// Pick a cookie the site sets only when a sign-in succeeds. A cookie a
    /// visitor also gets, or one the site refreshes on every visit while an
    /// earlier session is alive, reads as a sign-in. Chrome keeps a cookie's
    /// creation time when it is overwritten with the same value, so a
    /// cookie whose value a sign-in does not change never reads as one.
    pub fn new(domain: impl Into<String>, cookie: impl Into<String>) -> Self {
        SignInWait {
            domain: domain.into(),
            cookie: cookie.into(),
            within: None,
            sqlite: OsString::from("sqlite3"),
        }
    }

    /// How long the owner gets to sign in. Default: the timeout passed to
    /// [`capture`](crate::capture), or
    /// [`DEFAULT_TIMEOUT`](crate::DEFAULT_TIMEOUT) through
    /// [`Launch::spawn`](crate::Launch::spawn).
    pub fn within(mut self, limit: Duration) -> Self {
        self.within = Some(limit);
        self
    }

    /// Read the cookie database with this program instead of `sqlite3` from
    /// `PATH`. For the crate's tests.
    #[cfg(test)]
    pub(crate) fn sqlite(mut self, program: impl Into<OsString>) -> Self {
        self.sqlite = program.into();
        self
    }

    pub(crate) fn validate(&self) -> Result<(), BrowserError> {
        if !domain_ok(&self.domain) {
            return Err(BrowserError::Invalid(format!(
                "sign-in domain `{}` is not a lowercase host name",
                self.domain
            )));
        }
        if !crate::capture::cookie_name_ok(&self.cookie) {
            return Err(BrowserError::Invalid(format!(
                "sign-in cookie `{}` is not a cookie name",
                self.cookie
            )));
        }
        Ok(())
    }
}

/// A host name the crate can put in its SQL as is: lowercase letters,
/// digits, `-` and `.`, no empty label, at most 253 characters.
pub(crate) fn domain_ok(domain: &str) -> bool {
    !domain.is_empty()
        && domain.len() <= 253
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// The arguments of the plain sign-in window: the profile, first-run
/// suppression, the start pages. No `--remote-debugging-port` and no
/// automation flag.
pub(crate) fn plain_args(profile: &Path, urls: &[String]) -> Vec<OsString> {
    let mut user_data_dir = OsString::from("--user-data-dir=");
    user_data_dir.push(profile.as_os_str());
    let mut args = vec![
        user_data_dir,
        OsString::from("--no-first-run"),
        OsString::from("--no-default-browser-check"),
    ];
    args.extend(urls.iter().map(OsString::from));
    args
}

/// The newest creation time of the sign-in cookie, as `sqlite3` prints it.
pub(crate) fn cookie_query(domain: &str, cookie: &str) -> String {
    // `domain` is checked to hold no quote; a cookie token may, so it is
    // escaped. The match is exact or a whole-label suffix, so `example.com`
    // never matches `badexample.com`.
    let cookie = cookie.replace('\'', "''");
    let dotted = format!(".{domain}");
    format!(
        "select coalesce(max(creation_utc), 0) from cookies where name = '{cookie}' and \
         (host_key = '{domain}' or host_key = '{dotted}' or substr(host_key, -{len}) = '{dotted}')",
        len = dotted.len()
    )
}

/// The `file:` URI `sqlite3` opens the database with: read-only and
/// `immutable`, so it takes no lock Chrome would wait on. The path is
/// percent-encoded (`Application Support` has a space).
pub(crate) fn cookie_db_uri(db: &Path) -> String {
    let mut uri = String::from("file:");
    for b in db.as_os_str().as_encoded_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~') {
            uri.push(char::from(*b));
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri.push_str("?immutable=1");
    uri
}

/// Where the profile keeps its cookies: `Default/Network/Cookies` in a
/// Chrome that moved them there, else `Default/Cookies`.
pub(crate) fn cookie_db(profile: &Path) -> PathBuf {
    let network = profile.join("Default").join("Network").join("Cookies");
    if network.is_file() {
        network
    } else {
        profile.join("Default").join("Cookies")
    }
}

/// One read of the cookie database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Newest {
    /// The newest creation time of the sign-in cookie; 0 when there is none,
    /// or no database yet.
    At(i64),
    /// No `sqlite3` to read with.
    NoTool,
    /// This read failed (Chrome was writing, say); the next may not.
    Unreadable,
}

/// Whether a read shows a sign-in since `baseline`.
pub(crate) fn signed_in_since(baseline: i64, now: Newest) -> bool {
    matches!(now, Newest::At(t) if t > baseline)
}

pub(crate) fn parse_newest(stdout: &str) -> Option<i64> {
    stdout.trim().parse::<i64>().ok().filter(|t| *t >= 0)
}

fn read_newest(wait: &SignInWait, profile: &Path) -> Newest {
    let db = cookie_db(profile);
    if !db.is_file() {
        return Newest::At(0);
    }
    let child = Command::new(&wait.sqlite)
        .arg("-readonly")
        .arg(cookie_db_uri(&db))
        .arg(cookie_query(&wait.domain, &wait.cookie))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Newest::NoTool,
        Err(_) => return Newest::Unreadable,
    };
    let deadline = Instant::now() + READ_BOUND;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return Newest::Unreadable;
                }
                let mut out = String::new();
                if let Some(mut stdout) = child.stdout.take() {
                    use std::io::Read;
                    let _ = stdout.read_to_string(&mut out);
                }
                return parse_newest(&out).map_or(Newest::Unreadable, Newest::At);
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Newest::Unreadable;
            }
        }
    }
}

/// Whether `sqlite3` (or the program set for a test) runs at all.
fn sqlite_present(wait: &SignInWait) -> bool {
    !matches!(
        Command::new(&wait.sqlite)
            .arg("-version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound
    )
}

/// `session.restore_on_startup` from `Default/Secure Preferences`, where
/// Chrome keeps it. `None` when the file, or the value, is not there.
pub(crate) fn restore_on_startup(profile: &Path) -> Option<i64> {
    let text = std::fs::read_to_string(profile.join("Default").join("Secure Preferences")).ok()?;
    restore_value(&text)
}

pub(crate) fn restore_value(secure_preferences: &str) -> Option<i64> {
    serde_json::from_str::<Value>(secure_preferences)
        .ok()?
        .pointer("/session/restore_on_startup")?
        .as_i64()
}

/// How the profile's last Chrome exited (`Normal`, `Crashed`), from
/// `Default/Preferences`. Chrome writes `Crashed` while it runs, so this is
/// read only once it is gone.
pub(crate) fn exit_type(profile: &Path) -> Option<String> {
    let text = std::fs::read_to_string(profile.join("Default").join("Preferences")).ok()?;
    exit_type_value(&text)
}

pub(crate) fn exit_type_value(preferences: &str) -> Option<String> {
    serde_json::from_str::<Value>(preferences)
        .ok()?
        .pointer("/profile/exit_type")?
        .as_str()
        .map(str::to_string)
}

/// A Chrome this module launched, registered for the Ctrl-C handler. Dropped
/// while still running, it is asked to quit with SIGINT; a Chrome with a
/// debug port that does not quit is killed, since a port left open is worse
/// than a lost window. A plain one is left for the owner to quit.
struct Running {
    child: Child,
    live: u64,
    gone: bool,
    // Set once SIGINT was sent, so a drop does not wait out the grace again.
    asked: bool,
    has_port: bool,
}

impl Running {
    fn start(chrome: &Path, args: Vec<OsString>, has_port: bool) -> Result<Self, BrowserError> {
        let child = Command::new(chrome)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| BrowserError::Launch(format!("launching {}: {e}", chrome.display())))?;
        let live = interrupt::register(child.id(), None);
        Ok(Running {
            child,
            live,
            gone: false,
            asked: false,
            has_port,
        })
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn gone(&mut self) -> bool {
        if !self.gone {
            let child = &mut self.child;
            self.gone =
                interrupt::reap_with(self.live, || child.try_wait().ok().flatten()).is_some();
        }
        self.gone
    }

    fn wait_gone(&mut self, bound: Duration) -> bool {
        let deadline = Instant::now() + bound;
        while Instant::now() < deadline {
            if self.gone() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.gone()
    }

    /// SIGINT, Chrome's normal quit, which writes the session; then wait,
    /// bounded. SIGTERM would record a crash and lose the session.
    fn quit(&mut self) -> bool {
        if self.gone() {
            return true;
        }
        self.asked = true;
        send_sigint(self.pid());
        self.wait_gone(QUIT_GRACE)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let gone = self.gone() || (!self.asked && self.quit());
        if !gone && self.has_port {
            let _ = self.child.kill();
            self.wait_gone(Duration::from_secs(3));
        }
        interrupt::unregister(self.live);
    }
}

#[cfg(unix)]
fn send_sigint(pid: u32) {
    if let Ok(pid) = libc::pid_t::try_from(pid) {
        // SAFETY: kill(2) on our own child, not yet reaped (the caller just
        // checked), so the pid is still ours.
        unsafe {
            libc::kill(pid, libc::SIGINT);
        }
    }
}

#[cfg(not(unix))]
fn send_sigint(_pid: u32) {}

fn note(quiet: bool, line: &str) {
    if !quiet {
        eprintln!("{line}");
    }
}

/// Make the kept profile restore its last session on start, once: nothing
/// happens when `Secure Preferences` already says so. Otherwise Chrome is
/// launched with a debug port on `about:blank`, its startup settings page is
/// opened and "Continue where you left off" chosen, Chrome is closed over
/// the port and waited for, and the file read again.
pub(crate) fn ensure_restore(
    profile: &mut ProfileDir,
    bin: &str,
    chrome: &Path,
    quiet: bool,
) -> Result<(), BrowserError> {
    if restore_on_startup(profile.path()) == Some(RESTORE_LAST_SESSION) {
        return Ok(());
    }
    note(
        quiet,
        "Setting the browser profile to continue where it left off (once per profile)…",
    );
    let by_hand = format!(
        "to set it by hand, open chrome://settings/onStartup in Chrome started with \
         --user-data-dir=\"{}\", choose \"Continue where you left off\", quit with Cmd+Q, then \
         run this again",
        profile.path().display()
    );
    let mut args = vec![OsString::from("--remote-debugging-port=0")];
    args.extend(plain_args(profile.path(), &["about:blank".to_string()]));
    let mut running = Running::start(chrome, args, true)?;
    let clicked = set_restore_over_port(profile.path(), &mut running);
    // Closed over the port when it is up (a clean exit writes the
    // preference), then SIGINT, then killed by the drop.
    if !running.gone() {
        running.quit();
    }
    let exited = running.gone();
    // Read before the drop: the last Chrome out clears the cancel flag.
    let canceled = interrupt::canceled();
    drop(running);
    if canceled {
        return Err(BrowserError::Canceled);
    }
    if !exited {
        return Err(BrowserError::Launch(
            "Chrome did not quit after setting the profile's startup preference".into(),
        ));
    }
    profile.after_chrome_exit(bin)?;
    forget_setup_tabs(profile.path());
    let outcome = clicked.map_err(|e| match e {
        BrowserError::Launch(m) => BrowserError::Launch(format!("{m}; {by_hand}")),
        other => other,
    })?;
    match restore_on_startup(profile.path()) {
        Some(RESTORE_LAST_SESSION) => Ok(()),
        _ => Err(BrowserError::Profile(format!(
            "the browser profile still does not restore its last session (the settings page \
             answered `{outcome}`); {by_hand}"
        ))),
    }
}

/// Remove the tabs the settings launch saved (`Default/Sessions`), so the
/// sign-in window, which now restores the last session, does not open the
/// settings page beside the sign-in. Nothing of a site is in them: that
/// launch loads none. Best effort; a link there is removed as a link, and
/// its target is never touched.
pub(crate) fn forget_setup_tabs(profile: &Path) {
    let sessions = profile.join("Default").join("Sessions");
    match std::fs::symlink_metadata(&sessions) {
        Ok(meta) if meta.is_dir() => {
            let _ = std::fs::remove_dir_all(&sessions);
        }
        Ok(_) => {
            let _ = std::fs::remove_file(&sessions);
        }
        Err(_) => {}
    }
}

/// Open the startup settings and choose "Continue where you left off", then
/// ask Chrome to close. `Ok` carries what the page script answered, for the
/// error if the preference did not stick.
fn set_restore_over_port(profile: &Path, running: &mut Running) -> Result<String, BrowserError> {
    let file = profile.join("DevToolsActivePort");
    let deadline = Instant::now() + PORT_DEADLINE;
    let (port, path) = loop {
        if let Some(found) = std::fs::read_to_string(&file)
            .ok()
            .as_deref()
            .and_then(parse_active_port)
        {
            break found;
        }
        if running.gone() {
            return Err(BrowserError::Launch(
                "Chrome exited before opening its debug port".into(),
            ));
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
    };
    let transport = WsTransport::connect(port, &path)
        .map_err(|e| BrowserError::Launch(format!("connecting to Chrome's debug port: {e}")))?;
    let mut cdp = Cdp::new(transport, SETUP_CALL, interrupt::canceled);
    let cdp_err = |e: CdpError| match e {
        CdpError::Canceled => BrowserError::Canceled,
        other => BrowserError::Launch(format!("setting the startup preference: {other}")),
    };
    let outcome = (|| {
        let target = cdp
            .call(
                "Target.createTarget",
                json!({"url": "chrome://settings/onStartup"}),
                None,
            )
            .map_err(cdp_err)?;
        let target_id = target["targetId"].as_str().unwrap_or_default().to_string();
        let attached = cdp
            .call(
                "Target.attachToTarget",
                json!({"targetId": target_id, "flatten": true}),
                None,
            )
            .map_err(cdp_err)?;
        let session = attached["sessionId"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let answer = cdp
            .call(
                "Runtime.evaluate",
                json!({"expression": SET_RESTORE_JS, "awaitPromise": true, "returnByValue": true}),
                Some(&session),
            )
            .map_err(cdp_err)?;
        Ok(answer["result"]["value"]
            .as_str()
            .unwrap_or("no answer")
            .to_string())
    })();
    // Chrome can close the socket before it answers.
    let _ = cdp.call("Browser.close", Value::Null, None);
    running.wait_gone(CLOSE_WAIT);
    outcome
}

/// What the plain window ended with, for [`sign_in`]'s caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ended {
    /// The sign-in cookie appeared, and Chrome was quit.
    SignedIn,
    /// The run could not see the sign-in; the owner quit Chrome, and
    /// whether they signed in is for the capture to find out.
    QuitUnchecked,
}

/// Why a run cannot see the sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Blind {
    /// No `sqlite3` on `PATH`.
    NoTool,
    /// `sqlite3` is there, but the cookie database could not be read before
    /// the window opened.
    Unreadable,
}

impl Blind {
    fn why(self) -> &'static str {
        match self {
            Blind::NoTool => "there is no sqlite3 on PATH to read the profile's cookies with",
            Blind::Unreadable => "the profile's cookie database could not be read",
        }
    }
}

/// How the wait in the plain window ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Cookie,
    Quit,
    TimedOut,
    Canceled,
}

/// What a finished plain window comes to, once Chrome has quit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    SignedIn,
    QuitUnchecked,
    Canceled,
    /// No newer cookie by the limit.
    TimedOut,
    /// The limit passed in a run that could not see the sign-in.
    TimedOutBlind(Blind),
    /// Chrome quit with no newer cookie.
    WindowClosed,
}

/// Decide the plain window's result. `blind` is why the run could not see
/// the sign-in, `None` when it could; `cookie_now` is whether the read after
/// the quit shows a newer cookie; `canceled` is whether Ctrl-C (or
/// [`cancel`](crate::cancel)) came at any point, which wins: the terminal's
/// Ctrl-C also quits Chrome, so the loop may have seen a quit first.
pub(crate) fn decide(
    outcome: Outcome,
    blind: Option<Blind>,
    cookie_now: bool,
    canceled: bool,
) -> Verdict {
    if canceled || outcome == Outcome::Canceled {
        return Verdict::Canceled;
    }
    if cookie_now || outcome == Outcome::Cookie {
        return Verdict::SignedIn;
    }
    match (outcome, blind) {
        (Outcome::Quit, None) => Verdict::WindowClosed,
        (Outcome::Quit, Some(_)) => Verdict::QuitUnchecked,
        (_, None) => Verdict::TimedOut,
        (_, Some(why)) => Verdict::TimedOutBlind(why),
    }
}

/// The plain-window sign-in in the kept profile `profile`, which the caller
/// holds the run lock on and has checked no Chrome runs in.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sign_in(
    profile: &mut ProfileDir,
    bin: &str,
    chrome: &Path,
    urls: &[String],
    wait: &SignInWait,
    limit: Duration,
    quiet: bool,
    login_hint: &str,
) -> Result<Ended, BrowserError> {
    ensure_restore(profile, bin, chrome, quiet)?;

    let mut sight = Err(Blind::NoTool);
    if sqlite_present(wait) {
        sight = Err(Blind::Unreadable);
        for _ in 0..3 {
            if let Newest::At(t) = read_newest(wait, profile.path()) {
                sight = Ok(t);
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    let blind = sight.err();
    let baseline = sight.unwrap_or(0);

    let mut running = Running::start(chrome, plain_args(profile.path(), urls), false)?;
    match blind {
        None => note(
            quiet,
            &format!(
                "Sign in to {} in the Chrome window that opened. It has no debug port. It \
                 closes by itself once the sign-in is saved, or quit it (Cmd+Q) when you are \
                 done.",
                wait.domain
            ),
        ),
        Some(why) => note(
            quiet,
            &format!(
                "Sign in to {} in the Chrome window that opened. It has no debug port, and \
                 this run cannot see the sign-in ({}), so quit Chrome (Cmd+Q) once you are \
                 signed in.",
                wait.domain,
                why.why()
            ),
        ),
    }

    let deadline = Instant::now().checked_add(limit);
    let outcome = loop {
        if interrupt::canceled() {
            break Outcome::Canceled;
        }
        if running.gone() {
            break Outcome::Quit;
        }
        // A launcher that starts the browser under another program: record
        // that program, so the check after the quit knows it.
        profile.note_running_chrome();
        if blind.is_none() && signed_in_since(baseline, read_newest(wait, profile.path())) {
            break Outcome::Cookie;
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            break Outcome::TimedOut;
        }
        std::thread::sleep(POLL);
    };

    if outcome == Outcome::Cookie {
        std::thread::sleep(SETTLE);
    }
    let pid = running.pid();
    let quit = running.quit();
    // Read before the drop: the last Chrome out clears the cancel flag.
    let canceled = interrupt::canceled();
    drop(running);
    if !quit {
        return Err(BrowserError::Launch(format!(
            "Chrome (pid {pid}) did not quit within {} seconds of being asked to, and is left \
             running; quit it with Cmd+Q, then run `{login_hint}` again",
            QUIT_GRACE.as_secs()
        )));
    }
    if canceled {
        return Err(BrowserError::Canceled);
    }
    profile.after_chrome_exit(bin)?;
    let cookie_now =
        blind.is_none() && signed_in_since(baseline, read_newest(wait, profile.path()));

    let ended = match decide(outcome, blind, cookie_now, canceled) {
        Verdict::Canceled => return Err(BrowserError::Canceled),
        Verdict::TimedOut => {
            return Err(BrowserError::TimedOut(format!(
                "no sign-in to {} within {} (no new `{}` cookie); run `{login_hint}` again",
                wait.domain,
                minutes(limit),
                wait.cookie
            )))
        }
        Verdict::TimedOutBlind(why) => {
            return Err(BrowserError::TimedOut(format!(
                "Chrome was still open after {}, and this run could not see whether you signed \
                 in to {} ({}); run `{login_hint}` again and quit Chrome (Cmd+Q) once signed in",
                minutes(limit),
                wait.domain,
                why.why()
            )))
        }
        Verdict::WindowClosed => {
            return Err(BrowserError::WindowClosed(format!(
                "Chrome was quit before a sign-in to {} was saved (no new `{}` cookie); run \
                 `{login_hint}` again",
                wait.domain, wait.cookie
            )))
        }
        Verdict::SignedIn => Ended::SignedIn,
        Verdict::QuitUnchecked => Ended::QuitUnchecked,
    };
    if exit_type(profile.path()).as_deref() == Some("Crashed") {
        return Err(BrowserError::Launch(format!(
            "Chrome exited but recorded a crash, so the session may not have been saved; quit \
             it with Cmd+Q next time, and run `{login_hint}` again"
        )));
    }
    if ended == Ended::QuitUnchecked {
        note(
            quiet,
            "Chrome quit; reopening the profile to read the session.",
        );
    }
    Ok(ended)
}

fn minutes(d: Duration) -> String {
    let secs = d.as_secs();
    if secs >= 120 && secs % 60 == 0 {
        format!("{} minutes", secs / 60)
    } else {
        format!("{secs} seconds")
    }
}

#[cfg(test)]
mod tests;
