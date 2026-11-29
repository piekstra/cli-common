use super::*;
use crate::profile::{unpredictable, ProfileDir};
use crate::Launch;

const FAKE_PLAIN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/fake-plain-chrome.sh"
);
const SECURE_PREFERENCES: &str = include_str!("fixtures/secure-preferences.json");
const SECURE_PREFERENCES_DEFAULT: &str = include_str!("fixtures/secure-preferences-default.json");
const PREFERENCES_NORMAL: &str = include_str!("fixtures/preferences-normal.json");
const PREFERENCES_CRASHED: &str = include_str!("fixtures/preferences-crashed.json");

/// A temp directory removed on drop. Its name has a space in it, as
/// `Application Support` does.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("pk-cli-browser handoff-{tag}-{}", unpredictable()));
        std::fs::create_dir(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn sqlite_here() -> bool {
    let here = Command::new("sqlite3")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !here {
        eprintln!("skipped: no sqlite3 on PATH");
    }
    here
}

fn sqlite(db: &Path, sql: &str) {
    let status = Command::new("sqlite3").arg(db).arg(sql).status().unwrap();
    assert!(status.success(), "{sql}");
}

/// The kept profile under `root`, opened for a run as `spawn` opens it.
fn kept(root: &Path) -> ProfileDir {
    ProfileDir::open_kept(root, "t", None, Path::new(FAKE_PLAIN)).unwrap()
}

/// A kept profile that already restores its last session, with a cookie
/// database holding `rows` (host, name, creation time).
fn kept_with(root: &Path, rows: &[(&str, &str, i64)]) -> ProfileDir {
    let kept = kept(root);
    fill(kept.path(), rows);
    kept
}

fn profile_with(dir: &Path, rows: &[(&str, &str, i64)]) -> PathBuf {
    let profile = dir.join("browser-profile");
    fill(&profile, rows);
    profile
}

fn fill(profile: &Path, rows: &[(&str, &str, i64)]) {
    std::fs::create_dir_all(profile.join("Default")).unwrap();
    std::fs::write(
        profile.join("Default").join("Secure Preferences"),
        SECURE_PREFERENCES,
    )
    .unwrap();
    let db = profile.join("Default").join("Cookies");
    sqlite(
        &db,
        "create table cookies (host_key text, name text, creation_utc integer, value text)",
    );
    for (host, name, at) in rows {
        sqlite(
            &db,
            &format!("insert into cookies (host_key, name, creation_utc, value) values ('{host}', '{name}', {at}, 'not-read')"),
        );
    }
}

#[test]
fn the_plain_window_has_no_debug_port_and_no_automation_flag() {
    let profile = Path::new("/tmp/p");
    let args = plain_args(profile, &["https://login.example.com/".to_string()]);
    let args: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        args,
        [
            "--user-data-dir=/tmp/p",
            "--no-first-run",
            "--no-default-browser-check",
            "https://login.example.com/",
        ]
    );
    for arg in &args {
        assert!(!arg.contains("remote-debugging"), "{arg}");
        assert!(!arg.contains("enable-automation"), "{arg}");
        assert!(!arg.contains("headless"), "{arg}");
    }
}

#[test]
fn only_plain_host_names_and_cookie_tokens_are_accepted() {
    for good in [
        "example.com",
        "www.example.com",
        "a-b.example",
        "127.0.0.1",
        "localhost",
    ] {
        assert!(domain_ok(good), "{good}");
    }
    for bad in [
        "",
        "Example.com",
        "example.com.",
        ".example.com",
        "exa mple.com",
        "example.com'--",
        "%example.com",
        "ex_ample.com",
        &"a".repeat(254),
    ] {
        assert!(!domain_ok(bad), "{bad:?}");
        let err = SignInWait::new(bad, "sid").validate().unwrap_err();
        assert!(matches!(err, BrowserError::Invalid(_)), "{err:?}");
    }
    assert!(SignInWait::new("example.com", "__Host-sid")
        .validate()
        .is_ok());
    for bad in ["", "a b", "a=b", "a;b"] {
        let err = SignInWait::new("example.com", bad).validate().unwrap_err();
        assert!(err.to_string().contains("cookie"), "{err}");
    }
}

#[test]
fn the_database_is_opened_read_only_by_an_encoded_uri() {
    assert_eq!(
        cookie_db_uri(Path::new(
            "/Users/me/Library/Application Support/p?#%/Default/Cookies"
        )),
        "file:/Users/me/Library/Application%20Support/p%3F%23%25/Default/Cookies?immutable=1"
    );
}

#[test]
fn a_cookie_name_with_a_quote_is_escaped_in_the_query() {
    let sql = cookie_query("example.com", "a'b");
    assert!(sql.contains("name = 'a''b'"), "{sql}");
    assert!(
        sql.contains("substr(host_key, -12) = '.example.com'"),
        "{sql}"
    );
}

#[test]
fn only_a_cookie_newer_than_the_baseline_is_a_sign_in() {
    assert!(signed_in_since(100, Newest::At(101)));
    assert!(!signed_in_since(100, Newest::At(100)));
    assert!(!signed_in_since(100, Newest::At(0)));
    assert!(!signed_in_since(0, Newest::Unreadable));
    assert!(!signed_in_since(0, Newest::NoTool));
    assert_eq!(
        parse_newest("13400000000000000\n"),
        Some(13_400_000_000_000_000)
    );
    assert_eq!(parse_newest("0"), Some(0));
    for bad in ["", "x", "-1", "1 2"] {
        assert_eq!(parse_newest(bad), None, "{bad:?}");
    }
}

#[test]
fn the_newest_sign_in_cookie_is_read_for_the_domain_and_its_subdomains_only() {
    if !sqlite_here() {
        return;
    }
    let dir = TempDir::new("read");
    let profile = profile_with(
        &dir.0,
        &[
            ("example.com", "sid", 10),
            (".example.com", "sid", 20),
            ("www.example.com", "sid", 30),
            // None of these count.
            ("badexample.com", "sid", 900),
            (".example.com.evil", "sid", 901),
            ("www.example.com", "other", 902),
        ],
    );
    let wait = SignInWait::new("example.com", "sid");
    assert_eq!(read_newest(&wait, &profile), Newest::At(30));
    assert_eq!(
        read_newest(&SignInWait::new("www.example.com", "sid"), &profile),
        Newest::At(30)
    );
    assert_eq!(
        read_newest(&SignInWait::new("example.org", "sid"), &profile),
        Newest::At(0)
    );
    // No database yet is no sign-in, read without running anything.
    let empty = dir.0.join("empty");
    std::fs::create_dir(&empty).unwrap();
    assert_eq!(
        read_newest(&wait.clone().sqlite("/nonexistent/sqlite3"), &empty),
        Newest::At(0)
    );
    // A database with no `sqlite3` to read it.
    assert_eq!(
        read_newest(&wait.clone().sqlite("/nonexistent/sqlite3"), &profile),
        Newest::NoTool
    );
    assert!(!sqlite_present(
        &wait.clone().sqlite("/nonexistent/sqlite3")
    ));
    // A file that is not a database is unreadable, not a sign-in.
    std::fs::write(profile.join("Default").join("Cookies"), "not a database").unwrap();
    assert_eq!(read_newest(&wait, &profile), Newest::Unreadable);
}

#[test]
fn the_restore_preference_and_exit_type_are_read_from_their_files() {
    assert_eq!(restore_value(SECURE_PREFERENCES), Some(1));
    assert_eq!(restore_value(SECURE_PREFERENCES_DEFAULT), None);
    assert_eq!(restore_value("not json"), None);
    assert_eq!(
        exit_type_value(PREFERENCES_NORMAL).as_deref(),
        Some("Normal")
    );
    assert_eq!(
        exit_type_value(PREFERENCES_CRASHED).as_deref(),
        Some("Crashed")
    );

    let dir = TempDir::new("prefs");
    assert_eq!(restore_on_startup(&dir.0), None);
    std::fs::create_dir(dir.0.join("Default")).unwrap();
    std::fs::write(
        dir.0.join("Default").join("Secure Preferences"),
        SECURE_PREFERENCES,
    )
    .unwrap();
    assert_eq!(restore_on_startup(&dir.0), Some(1));
}

#[test]
fn a_profile_that_already_restores_is_not_launched_to_set_it() {
    let dir = TempDir::new("restore-set");
    let mut profile = kept(&dir.0);
    std::fs::create_dir(profile.path().join("Default")).unwrap();
    std::fs::write(
        profile.path().join("Default").join("Secure Preferences"),
        SECURE_PREFERENCES,
    )
    .unwrap();
    // Launching this would fail.
    ensure_restore(&mut profile, "t", Path::new("/nonexistent/chrome"), true).unwrap();
}

#[cfg(unix)]
#[test]
fn setting_the_preference_fails_with_the_way_to_set_it_by_hand() {
    let dir = TempDir::new("restore-fails");
    // A Chrome that exits before opening its debug port.
    let mut profile = kept(&dir.0);
    std::fs::write(profile.path().join("exit-at-once"), "").unwrap();
    let err = ensure_restore(&mut profile, "t", Path::new(FAKE_PLAIN), true).unwrap_err();
    assert!(matches!(err, BrowserError::Launch(_)), "{err:?}");
    let msg = err.to_string();
    assert!(msg.contains("before opening its debug port"), "{msg}");
    assert!(msg.contains("chrome://settings/onStartup"), "{msg}");
    let args = std::fs::read_to_string(profile.path().join("plain-args")).unwrap();
    assert!(args.contains("--remote-debugging-port=0"), "{args}");
    assert!(args.contains("about:blank"), "{args}");
    drop(profile);

    // A port nothing answers on: the Chrome is quit, and the error says so.
    let dir = TempDir::new("restore-no-answer");
    let mut profile = kept(&dir.0);
    std::fs::write(profile.path().join("dead-port"), "").unwrap();
    let err = ensure_restore(&mut profile, "t", Path::new(FAKE_PLAIN), true).unwrap_err();
    assert!(matches!(err, BrowserError::Launch(_)), "{err:?}");
    assert!(err.to_string().contains("debug port"), "{err}");
    assert!(err.to_string().contains("by hand"), "{err}");
    // It quit by SIGINT, and what it left is gone.
    assert_eq!(exit_type(profile.path()).as_deref(), Some("Normal"));
    assert!(!profile.path().join("DevToolsActivePort").exists());
}

#[cfg(unix)]
#[test]
fn the_setup_tabs_are_removed_and_a_link_is_never_followed() {
    let dir = TempDir::new("tabs");
    let profile = dir.0.join("p");
    let sessions = profile.join("Default").join("Sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(sessions.join("Session_1"), "tabs").unwrap();
    forget_setup_tabs(&profile);
    assert!(!sessions.exists());
    assert!(profile.join("Default").exists());
    // A link in its place goes; what it points at stays.
    let outside = dir.0.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep"), "x").unwrap();
    std::os::unix::fs::symlink(&outside, &sessions).unwrap();
    forget_setup_tabs(&profile);
    assert!(std::fs::symlink_metadata(&sessions).is_err());
    assert!(outside.join("keep").exists());
    // Nothing there is nothing to do.
    forget_setup_tabs(&profile);
}

#[test]
fn the_mode_is_refused_with_a_scratch_profile_or_a_bad_wait() {
    let err = Launch::new("t")
        .url("https://login.example.com/")
        .chrome("/nonexistent/chrome")
        .ctrl_c(false)
        .fresh_profile(true)
        .sign_in_without_port(SignInWait::new("example.com", "sid"))
        .spawn()
        .unwrap_err();
    assert!(matches!(err, BrowserError::Invalid(_)), "{err:?}");
    assert!(
        err.to_string()
            .contains("run it again without --fresh-profile"),
        "{err}"
    );
    let err = Launch::new("t")
        .url("https://login.example.com/")
        .chrome("/nonexistent/chrome")
        .ctrl_c(false)
        .sign_in_without_port(SignInWait::new("Example.com", "sid"))
        .spawn()
        .unwrap_err();
    assert!(err.to_string().contains("sign-in domain"), "{err}");
}

#[cfg(unix)]
#[test]
fn the_kept_profile_errors_drop_their_fresh_profile_advice() {
    // The real error: another sign-in holds the kept profile.
    let dir = TempDir::new("busy");
    let held = kept(&dir.0);
    let launch = || {
        Launch::new("t")
            .url("https://login.example.com/")
            .chrome(FAKE_PLAIN)
            .ctrl_c(false)
            .quiet(true)
            .profile_root(&dir.0)
    };
    let plain = launch().spawn().unwrap_err();
    assert!(matches!(plain, BrowserError::ProfileInUse(_)), "{plain:?}");
    assert!(plain.to_string().contains("--fresh-profile"), "{plain}");
    let err = launch()
        .sign_in_without_port(SignInWait::new("example.com", "sid"))
        .spawn()
        .unwrap_err();
    assert!(matches!(err, BrowserError::ProfileInUse(_)), "{err:?}");
    assert!(!err.to_string().contains("fresh-profile"), "{err}");
    assert!(
        err.to_string().contains("finish or cancel that one first"),
        "{err}"
    );
    drop(held);

    // Each piece of advice the profile code ends a message with.
    use crate::profile::{without_fresh_profile_advice, OR_FRESH, OR_FRESH_ASIDE, PASS_FRESH};
    for advice in [OR_FRESH, OR_FRESH_ASIDE, PASS_FRESH] {
        for e in [
            BrowserError::Profile(format!("x{advice}. y")),
            BrowserError::ProfileInUse(format!("x{advice}")),
        ] {
            let kind = std::mem::discriminant(&e);
            let out = without_fresh_profile_advice(e);
            assert_eq!(std::mem::discriminant(&out), kind);
            assert!(!out.to_string().contains("fresh-profile"), "{out}");
            assert!(out.to_string().starts_with('x'), "{out}");
        }
    }
}

#[test]
fn a_cancel_wins_over_a_quit_and_a_saved_cookie() {
    use Outcome::*;
    let cases = [
        // The terminal's Ctrl-C quits Chrome too.
        (Quit, None, false, true, Verdict::Canceled),
        (Quit, None, true, true, Verdict::Canceled),
        (Cookie, None, true, true, Verdict::Canceled),
        (Quit, Some(Blind::NoTool), false, true, Verdict::Canceled),
        (Canceled, None, false, false, Verdict::Canceled),
        (Cookie, None, true, false, Verdict::SignedIn),
        // A read after the quit saw the cookie the loop missed.
        (Quit, None, true, false, Verdict::SignedIn),
        (TimedOut, None, true, false, Verdict::SignedIn),
        (Quit, None, false, false, Verdict::WindowClosed),
        (TimedOut, None, false, false, Verdict::TimedOut),
        (
            Quit,
            Some(Blind::NoTool),
            false,
            false,
            Verdict::QuitUnchecked,
        ),
        (
            Quit,
            Some(Blind::Unreadable),
            false,
            false,
            Verdict::QuitUnchecked,
        ),
        (
            TimedOut,
            Some(Blind::Unreadable),
            false,
            false,
            Verdict::TimedOutBlind(Blind::Unreadable),
        ),
    ];
    for (outcome, blind, cookie_now, canceled, want) in cases {
        assert_eq!(
            decide(outcome, blind, cookie_now, canceled),
            want,
            "{outcome:?} {blind:?} cookie {cookie_now} canceled {canceled}"
        );
    }
}

fn run(
    profile: &mut ProfileDir,
    page: &str,
    wait: &SignInWait,
    limit: Duration,
) -> Result<Ended, BrowserError> {
    sign_in(
        profile,
        "t",
        Path::new(FAKE_PLAIN),
        &[format!("https://login.example.com/{page}")],
        wait,
        limit,
        true,
        "t auth login --browser",
    )
}

#[cfg(unix)]
#[test]
fn a_new_sign_in_cookie_quits_the_plain_window_cleanly() {
    if !sqlite_here() {
        return;
    }
    let dir = TempDir::new("signed-in");
    // An earlier session's cookie, older than the one the window sets.
    let mut profile = kept_with(&dir.0, &[(".example.com", "sid", 100)]);
    let wait = SignInWait::new("example.com", "sid");
    let started = Instant::now();
    assert_eq!(
        run(&mut profile, "sign-in", &wait, Duration::from_secs(60)).unwrap(),
        Ended::SignedIn
    );
    assert!(started.elapsed() < Duration::from_secs(20));
    let args = std::fs::read_to_string(profile.path().join("plain-args")).unwrap();
    assert!(!args.contains("remote-debugging"), "{args}");
    // Quit by SIGINT, which recorded a normal exit.
    assert_eq!(exit_type(profile.path()).as_deref(), Some("Normal"));
}

#[cfg(unix)]
#[test]
fn an_old_cookie_alone_is_not_a_sign_in() {
    if !sqlite_here() {
        return;
    }
    let dir = TempDir::new("old-cookie");
    // Newer than what the window would add, so nothing it does counts.
    let mut profile = kept_with(&dir.0, &[(".example.com", "sid", 500)]);
    let wait = SignInWait::new("example.com", "sid");
    let err = run(&mut profile, "sign-in", &wait, Duration::from_secs(4)).unwrap_err();
    assert!(matches!(err, BrowserError::TimedOut(_)), "{err:?}");
    assert_eq!(err.exit_code(), 3);
    assert!(err.to_string().contains("no new `sid` cookie"), "{err}");
    assert!(err.to_string().contains("t auth login --browser"), "{err}");
}

#[cfg(unix)]
#[test]
fn quitting_without_a_sign_in_is_a_closed_window() {
    if !sqlite_here() {
        return;
    }
    let dir = TempDir::new("quit");
    let mut profile = kept_with(&dir.0, &[]);
    let wait = SignInWait::new("example.com", "sid");
    let err = run(&mut profile, "quit-at-once", &wait, Duration::from_secs(60)).unwrap_err();
    assert!(matches!(err, BrowserError::WindowClosed(_)), "{err:?}");
    assert_eq!(err.exit_code(), 3);
    // Signing in, then quitting before a read saw it, is a sign-in.
    assert_eq!(
        run(
            &mut profile,
            "sign-in/quit-at-once",
            &wait,
            Duration::from_secs(60)
        )
        .unwrap(),
        Ended::SignedIn
    );
}

#[cfg(unix)]
#[test]
fn a_crash_on_quit_is_reported() {
    if !sqlite_here() {
        return;
    }
    let dir = TempDir::new("crash");
    let mut profile = kept_with(&dir.0, &[]);
    let wait = SignInWait::new("example.com", "sid");
    let err = run(
        &mut profile,
        "sign-in/crash-on-quit",
        &wait,
        Duration::from_secs(60),
    )
    .unwrap_err();
    assert!(matches!(err, BrowserError::Launch(_)), "{err:?}");
    assert!(
        err.to_string().contains("exited but recorded a crash"),
        "{err}"
    );
}

#[cfg(unix)]
#[test]
fn a_browser_still_running_after_the_quit_stops_the_second_launch() {
    if !sqlite_here() {
        return;
    }
    let dir = TempDir::new("wrapper");
    let mut profile = kept_with(&dir.0, &[]);
    let wait = SignInWait::new("example.com", "sid");
    let err = run(
        &mut profile,
        "sign-in/leave-browser",
        &wait,
        Duration::from_secs(60),
    )
    .unwrap_err();
    let lock = std::fs::read_link(profile.path().join("SingletonLock")).unwrap();
    let pid = lock
        .to_string_lossy()
        .rsplit('-')
        .next()
        .unwrap()
        .to_string();
    let _ = Command::new("kill").arg(&pid).status();
    assert!(matches!(err, BrowserError::ProfileInUse(_)), "{err:?}");
    assert!(err.to_string().contains("still running"), "{err}");
}

#[cfg(unix)]
#[test]
fn without_sqlite3_the_owner_quitting_ends_the_wait() {
    let dir = TempDir::new("no-sqlite");
    let mut profile = kept(&dir.0);
    std::fs::create_dir_all(profile.path().join("Default")).unwrap();
    std::fs::write(
        profile.path().join("Default").join("Secure Preferences"),
        SECURE_PREFERENCES,
    )
    .unwrap();
    let wait = SignInWait::new("example.com", "sid").sqlite("/nonexistent/sqlite3");
    assert_eq!(
        run(&mut profile, "quit-at-once", &wait, Duration::from_secs(60)).unwrap(),
        Ended::QuitUnchecked
    );
    // Still bounded: a window left open runs out the limit, and the error
    // says the run could not see the sign-in, and why.
    let err = run(&mut profile, "wait", &wait, Duration::from_secs(3)).unwrap_err();
    assert!(matches!(err, BrowserError::TimedOut(_)), "{err:?}");
    let msg = err.to_string();
    assert!(msg.contains("could not see whether you signed in"), "{msg}");
    assert!(msg.contains("no sqlite3 on PATH"), "{msg}");
    assert!(!msg.contains("no new"), "{msg}");
}

#[cfg(unix)]
#[test]
fn an_unreadable_cookie_database_is_named_as_the_reason() {
    if !sqlite_here() {
        return;
    }
    let dir = TempDir::new("unreadable");
    let mut profile = kept_with(&dir.0, &[]);
    std::fs::write(
        profile.path().join("Default").join("Cookies"),
        "not a database",
    )
    .unwrap();
    let wait = SignInWait::new("example.com", "sid");
    let err = run(&mut profile, "wait", &wait, Duration::from_secs(3)).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("cookie database could not be read"), "{msg}");
    assert!(!msg.contains("sqlite3 on PATH"), "{msg}");
}
