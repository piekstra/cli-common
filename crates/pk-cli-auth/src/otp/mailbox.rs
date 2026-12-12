//! Reading the code out of the mailbox it was sent to, so a login with an
//! email second factor can finish unattended.
//!
//! The family reads Gmail through `gro` (the read-only Google CLI) and a
//! Zoho Mail mailbox through `zmail` (zoho-mail-cli); [`GroMailbox`] and
//! [`ZmailMailbox`] drive each as a subprocess. Both take the same
//! [`MailQuery`]: zmail translates Gmail's `from:`, `subject:` and `after:`
//! into Zoho's search. Agents reach the same mailbox
//! through the `gmail_search` MCP tool, which a compiled CLI cannot call, so
//! the MCP route stays with the agent: it reads the code and passes it to
//! `auth login --code -`.
//!
//! # Rails
//!
//! - **Nothing secret goes on `gro`'s argv.** The argv carries the search
//!   query (a sender and subject the CLI hard-codes, plus a timestamp) and a
//!   message id. The code comes back on `gro`'s stdout.
//! - **Only mail newer than the request counts.** The query is narrowed with
//!   `after:<unix seconds>` taken *before* the code was requested, so an
//!   older code email can never be redeemed against the new session.
//! - **One failure stops the reading.** `gro` reads its OAuth token from the
//!   keychain, and a keychain read can raise a macOS approval dialog. A `gro`
//!   that fails or hangs is not called again in the same login: retrying
//!   would raise one dialog per attempt. See the polling loop in the parent
//!   module.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use pk_cli_core::CliError;

use super::code::{extract_code, CodeShape, OtpCode};

/// Which emails carry the provider's code, in Gmail search syntax (which
/// zmail also takes for a Zoho mailbox).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailQuery {
    query: String,
    shape: CodeShape,
}

impl MailQuery {
    /// `query` is Gmail search syntax naming the provider's code email, e.g.
    /// `from:no-reply@example.com subject:"verification code"`. Control
    /// characters are refused: the query is one argv element and one line.
    pub fn new(query: impl Into<String>) -> Result<Self, CliError> {
        let query = query.into();
        if query.trim().is_empty() {
            return Err(CliError::Usage("the mailbox query is empty".into()));
        }
        if query.chars().any(char::is_control) {
            return Err(CliError::Usage(
                "the mailbox query contains a control character".into(),
            ));
        }
        Ok(MailQuery {
            query,
            shape: CodeShape::default(),
        })
    }

    /// What the provider's codes look like (default: six digits).
    pub fn code_shape(mut self, shape: CodeShape) -> Self {
        self.shape = shape;
        self
    }

    pub fn shape(&self) -> CodeShape {
        self.shape
    }

    /// The query narrowed to mail received after `since_unix`.
    pub fn after(&self, since_unix: u64) -> String {
        format!("{} after:{since_unix}", self.query.trim())
    }
}

/// A mailbox the code can be read from.
///
/// One call is one look: `Ok(None)` means no matching email has arrived yet,
/// and the caller decides whether to look again. An `Err` means the mailbox
/// could not be read at all, and the caller stops looking.
pub trait Mailbox {
    fn find_code(&self, query: &MailQuery, since_unix: u64) -> Result<Option<OtpCode>, CliError>;

    /// Whether the mailbox can be read at all, checked before the code is
    /// requested, so a mailbox that is not set up fails the login before
    /// the provider sends anything. Reads nothing.
    fn preflight(&self) -> Result<(), CliError> {
        Ok(())
    }
}

/// How [`GroMailbox`] runs a program. A seam so the parsing and the argv can
/// be tested offline without a `gro` on the machine.
trait Runner {
    /// Run `program` with `args`, adding `env` to the child's environment
    /// (the parent's environment is left alone).
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
        timeout: Duration,
    ) -> Result<String, CliError>;
}

struct ProcessRunner;

impl Runner for ProcessRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
        timeout: Duration,
    ) -> Result<String, CliError> {
        let mut child = Command::new(program)
            .args(args)
            .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => {
                    CliError::Upstream(format!("`{program}` is not installed or not on PATH"))
                }
                _ => CliError::Upstream(format!("starting `{program}`: {e}")),
            })?;
        // Drain both pipes on threads so a chatty child can't block on a full
        // pipe while we wait for it to exit.
        let mut out = child.stdout.take().expect("stdout is piped");
        let mut err = child.stderr.take().expect("stderr is piped");
        let out_reader = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = out.read_to_string(&mut s);
            s
        });
        let err_reader = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = err.read_to_string(&mut s);
            s
        });
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(CliError::Upstream(format!(
                        "`{program}` did not answer within {}s — it may be waiting on a \
                         keychain approval",
                        timeout.as_secs()
                    )));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => return Err(CliError::Upstream(format!("waiting on `{program}`: {e}"))),
            }
        };
        let stdout = out_reader.join().unwrap_or_default();
        let stderr = err_reader.join().unwrap_or_default();
        if !status.success() {
            let first = stderr.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
            let first: String = first.chars().take(200).collect();
            return Err(CliError::Upstream(format!(
                "`{program}` failed ({status}){}",
                if first.is_empty() {
                    String::new()
                } else {
                    format!(": {first}")
                }
            )));
        }
        Ok(stdout)
    }
}

/// The family's Gmail reader, `gro`, as a [`Mailbox`].
///
/// One look is `gro --profile <name> mail search --max 5 -- "<query> after:<t>"`;
/// the code is read from the subject and snippet of the newest hit that
/// carries one. Only when no hit's snippet does is the newest message itself
/// read (`gro --profile <name> mail read -- <id>`), once. Needs gro 2.x. A
/// mailbox with no profile fails its [`Mailbox::preflight`] with exit 2, so
/// the login stops before a code is requested.
pub struct GroMailbox {
    program: String,
    profile: Option<String>,
    timeout: Duration,
    runner: Box<dyn Runner>,
}

/// Search hits fetched per look. A code email is the newest match; a few more
/// cover a provider that sends a "new sign-in" notice alongside it.
const MAX_HITS: u32 = 5;

impl GroMailbox {
    /// `gro` from `PATH`, a 30-second limit per call. Name the account with
    /// [`profile`](Self::profile): gro has no default profile, and a mailbox
    /// without one is refused before gro runs.
    // No `Default`: a mailbox with no profile can never be read, so one is
    // never built implicitly.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        GroMailbox {
            program: "gro".into(),
            profile: None,
            timeout: Duration::from_secs(30),
            runner: Box::new(ProcessRunner),
        }
    }

    /// Run a different binary (a full path, or a renamed install).
    pub fn program(mut self, program: impl Into<String>) -> Self {
        self.program = program.into();
        self
    }

    /// Read the mailbox of gro profile `name` (`gro profiles list`): the
    /// account the provider mails. It reaches gro as `--profile <name>`
    /// before the subcommand, as gro 2.x takes it.
    pub fn profile(mut self, name: impl Into<String>) -> Result<Self, CliError> {
        let name = name.into();
        if !profile_name_ok(&name) {
            return Err(CliError::Usage(format!(
                "`{name}` is not a gro profile name"
            )));
        }
        self.profile = Some(name);
        Ok(self)
    }

    /// A gro credential ref (`google-readonly/<profile>`), read as its
    /// profile segment: the same as [`profile`](Self::profile)`("work")` for
    /// `google-readonly/work`. Only gro's own service is taken; any other is
    /// refused rather than dropped.
    #[deprecated(since = "0.49.0", note = "use `profile(<name>)`")]
    pub fn credential_ref(self, credential_ref: impl Into<String>) -> Result<Self, CliError> {
        let r = credential_ref.into();
        let bad = || {
            CliError::Usage(format!(
                "`{r}` is not a gro credential ref (expected <service>/<profile>)"
            ))
        };
        let (service, profile) = r.split_once('/').ok_or_else(bad)?;
        let service_ok = service
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
            && service
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !service_ok || !profile_name_ok(profile) {
            return Err(bad());
        }
        if service != "google-readonly" {
            return Err(CliError::Usage(format!(
                "`{r}` is not gro's: gro's credential refs are google-readonly/<profile>"
            )));
        }
        self.profile(profile)
    }

    /// The limit on each `gro` call. A call that runs past it is killed and
    /// the mailbox is not read again in this login.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[cfg(test)]
    fn with_runner(mut self, runner: impl Runner + 'static) -> Self {
        self.runner = Box::new(runner);
        self
    }

    /// `--profile <name>`, then `rest`. No profile is a usage error: gro
    /// has no default, and none is guessed here.
    fn args(&self, rest: &[&str]) -> Result<Vec<String>, CliError> {
        let Some(profile) = &self.profile else {
            return Err(CliError::Usage(
                "reading the code through gro needs a gro profile; gro has no default profile"
                    .into(),
            )
            .with_remedy("name the mailbox's gro profile (`gro profiles list` shows them)"));
        };
        let mut args = vec!["--profile".to_string(), profile.clone()];
        args.extend(rest.iter().map(|s| s.to_string()));
        Ok(args)
    }
}

/// A gro profile name as gro takes it: not empty, not an option, no
/// whitespace or control characters.
fn profile_name_ok(name: &str) -> bool {
    !name.trim().is_empty()
        && !name.starts_with('-')
        && !name.chars().any(|c| c.is_control() || c.is_whitespace())
}

impl Mailbox for GroMailbox {
    fn preflight(&self) -> Result<(), CliError> {
        self.args(&[]).map(|_| ())
    }

    fn find_code(&self, query: &MailQuery, since_unix: u64) -> Result<Option<OtpCode>, CliError> {
        let max = MAX_HITS.to_string();
        let q = query.after(since_unix);
        // `--` ends gro's flags, so a query beginning with `-` (Gmail's
        // negation) is a query, never an option.
        let search = self.args(&["mail", "search", "--max", &max, "--", &q])?;
        let out = self.runner.run(&self.program, &search, &[], self.timeout)?;
        let hits = parse_search(&out);
        let Some(newest) = hits.first() else {
            return Ok(None);
        };
        for hit in &hits {
            let text = format!("{}\n{}", hit.subject, hit.snippet);
            if let Some(code) = extract_code(&text, query.shape()) {
                return Ok(Some(code));
            }
        }
        if newest.id.is_empty() {
            return Ok(None);
        }
        let read = self.args(&["mail", "read", "--", &newest.id])?;
        let body = self.runner.run(&self.program, &read, &[], self.timeout)?;
        Ok(extract_code(&message_text(&body), query.shape()))
    }
}

/// A Zoho Mail mailbox, read through `zmail` (zoho-mail-cli) as a
/// [`Mailbox`].
///
/// One look is one call: `zmail code --json --allow-none --max 5 --digits
/// <min>-<max> [--account <id>] -- "<query> after:<t>"`. zmail searches,
/// reads the code from the subject and Zoho's preview of each hit, newest
/// first, and from the newest hit's body when no preview carries one, and
/// answers `mail-code/v1`: `found` and, when found, `code`. The code comes back
/// on zmail's stdout, never on an argv. zmail reads its sign-in from its own
/// Keychain vault, so the same one-failure rule as [`GroMailbox`] holds: an
/// error or a hang stops the reading.
pub struct ZmailMailbox {
    program: String,
    account: Option<String>,
    timeout: Duration,
    runner: Box<dyn Runner>,
}

impl Default for ZmailMailbox {
    fn default() -> Self {
        ZmailMailbox::new()
    }
}

impl ZmailMailbox {
    /// `zmail` from `PATH`, its default account, a 30-second limit per call.
    pub fn new() -> Self {
        ZmailMailbox {
            program: "zmail".into(),
            account: None,
            timeout: Duration::from_secs(30),
            runner: Box::new(ProcessRunner),
        }
    }

    /// Run a different binary (a full path, or a renamed install).
    pub fn program(mut self, program: impl Into<String>) -> Self {
        self.program = program.into();
        self
    }

    /// Read a specific mail account of zmail's sign-in: its Zoho account id
    /// or its address, for the account the provider mails rather than
    /// zmail's default one.
    pub fn account(mut self, account: impl Into<String>) -> Result<Self, CliError> {
        let a = account.into();
        if a.trim().is_empty()
            || a.starts_with('-')
            || a.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(CliError::Usage(format!(
                "`{a}` is not a zmail account (its id or its address)"
            )));
        }
        self.account = Some(a);
        Ok(self)
    }

    /// The limit on each `zmail` call. A call that runs past it is killed and
    /// the mailbox is not read again in this login.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[cfg(test)]
    fn with_runner(mut self, runner: impl Runner + 'static) -> Self {
        self.runner = Box::new(runner);
        self
    }

    fn args(&self, query: &MailQuery, since_unix: u64) -> Vec<String> {
        let (min, max) = query.shape().bounds();
        let mut args: Vec<String> = [
            "code",
            "--json",
            "--allow-none",
            "--max",
            &MAX_HITS.to_string(),
            "--digits",
            &format!("{min}-{max}"),
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        if let Some(a) = &self.account {
            args.push("--account".into());
            args.push(a.clone());
        }
        // `--` ends zmail's flags, so the query is never read as an option.
        args.push("--".into());
        args.push(query.after(since_unix));
        args
    }
}

impl Mailbox for ZmailMailbox {
    fn find_code(&self, query: &MailQuery, since_unix: u64) -> Result<Option<OtpCode>, CliError> {
        let args = self.args(query, since_unix);
        let out = self.runner.run(&self.program, &args, &[], self.timeout)?;
        parse_zmail_code(&out)
    }
}

/// `zmail code --json --allow-none`'s answer: `{"schema": "mail-code/v1",
/// "found": false}` or `{…, "found": true, "code": "…"}`. Anything else is a
/// changed zmail, an error rather than "no mail yet".
fn parse_zmail_code(out: &str) -> Result<Option<OtpCode>, CliError> {
    let changed =
        || CliError::Upstream("`zmail code` answered something other than mail-code/v1".into());
    let v: serde_json::Value = serde_json::from_str(out).map_err(|_| changed())?;
    if v["schema"] != "mail-code/v1" {
        return Err(changed());
    }
    match (v["found"].as_bool(), v["code"].as_str()) {
        (Some(false), _) => Ok(None),
        (Some(true), Some(code)) => OtpCode::parse(code).map(Some).map_err(|_| changed()),
        _ => Err(changed()),
    }
}

/// One `gro mail search` hit.
#[derive(Debug, Default, PartialEq, Eq)]
struct Hit {
    id: String,
    subject: String,
    snippet: String,
}

/// Parse `gro mail search` text output: `Key: value` blocks separated by
/// `---` lines, newest first. `No messages found.` (or anything without an
/// `ID:` line) is no hits.
fn parse_search(out: &str) -> Vec<Hit> {
    let mut hits = Vec::new();
    let mut cur = Hit::default();
    let mut started = false;
    for line in out.lines() {
        if line.trim() == "---" {
            if started {
                hits.push(std::mem::take(&mut cur));
            }
            started = false;
            continue;
        }
        if let Some(v) = line.strip_prefix("ID: ") {
            cur.id = v.trim().to_string();
            started = true;
        } else if let Some(v) = line.strip_prefix("Subject: ") {
            cur.subject = v.to_string();
        } else if let Some(v) = line.strip_prefix("Snippet: ") {
            cur.snippet = v.to_string();
        }
    }
    if started {
        hits.push(cur);
    }
    hits
}

/// The subject and body of `gro mail read` output, without the `From:`/`To:`
/// headers (an address's digits are never the code).
fn message_text(out: &str) -> String {
    let subject = out
        .lines()
        .find_map(|l| l.strip_prefix("Subject: "))
        .unwrap_or("");
    let body = out.split_once("--- Body ---").map(|(_, b)| b).unwrap_or("");
    format!("{subject}\n{body}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    const SEARCH: &str = include_str!("../../tests/fixtures/gro/search-code.txt");
    const SEARCH_NO_CODE: &str = include_str!("../../tests/fixtures/gro/search-no-code.txt");
    const READ: &str = include_str!("../../tests/fixtures/gro/read-code.txt");
    const NONE: &str = include_str!("../../tests/fixtures/gro/search-empty.txt");

    /// One child's extra environment, as the runner received it.
    type Env = Vec<(String, String)>;

    /// Answers each call with the next canned output and records the argv.
    #[derive(Clone)]
    struct Canned {
        outputs: Rc<RefCell<Vec<Result<String, CliError>>>>,
        calls: Rc<RefCell<Vec<Vec<String>>>>,
        envs: Rc<RefCell<Vec<Env>>>,
    }

    impl Canned {
        fn new(outputs: Vec<Result<&str, CliError>>) -> Self {
            Canned {
                outputs: Rc::new(RefCell::new(
                    outputs.into_iter().map(|o| o.map(str::to_string)).collect(),
                )),
                calls: Rc::new(RefCell::new(Vec::new())),
                envs: Rc::new(RefCell::new(Vec::new())),
            }
        }
    }

    impl Runner for Canned {
        fn run(
            &self,
            program: &str,
            args: &[String],
            env: &[(String, String)],
            _t: Duration,
        ) -> Result<String, CliError> {
            assert!(matches!(program, "gro" | "zmail"));
            self.calls.borrow_mut().push(args.to_vec());
            self.envs.borrow_mut().push(env.to_vec());
            self.outputs.borrow_mut().remove(0)
        }
    }

    fn work() -> GroMailbox {
        GroMailbox::new().profile("work").unwrap()
    }

    fn query() -> MailQuery {
        MailQuery::new(r#"from:no-reply@example.com subject:"verification code""#).unwrap()
    }

    #[test]
    fn the_code_comes_from_the_newest_hits_snippet_in_one_call() {
        let runner = Canned::new(vec![Ok(SEARCH)]);
        let mb = work().with_runner(runner.clone());
        let code = mb.find_code(&query(), 1_800_000_000).unwrap().unwrap();
        assert_eq!(code.expose(), "482917");
        let calls = runner.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0],
            vec![
                "--profile",
                "work",
                "mail",
                "search",
                "--max",
                "5",
                "--",
                r#"from:no-reply@example.com subject:"verification code" after:1800000000"#,
            ]
        );
    }

    #[test]
    fn a_snippet_without_a_code_reads_the_newest_message_once() {
        let runner = Canned::new(vec![Ok(SEARCH_NO_CODE), Ok(READ)]);
        let mb = work().with_runner(runner.clone());
        let code = mb.find_code(&query(), 1).unwrap().unwrap();
        assert_eq!(code.expose(), "305116");
        let calls = runner.calls.borrow();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[1],
            vec![
                "--profile",
                "work",
                "mail",
                "read",
                "--",
                "19a0c0ffee000002"
            ]
        );
    }

    #[test]
    fn no_mail_yet_is_none_not_an_error() {
        let runner = Canned::new(vec![Ok(NONE)]);
        let mb = work().with_runner(runner);
        assert_eq!(mb.find_code(&query(), 1).unwrap(), None);
    }

    #[test]
    fn a_gro_failure_is_an_error_for_the_caller_to_stop_on() {
        let runner = Canned::new(vec![Err(CliError::Upstream("`gro` failed".into()))]);
        let mb = work().with_runner(runner);
        assert_eq!(mb.find_code(&query(), 1).unwrap_err().exit_code(), 5);
    }

    #[test]
    fn the_profile_reaches_gro_as_a_flag_and_nothing_through_the_env() {
        let runner = Canned::new(vec![Ok(SEARCH_NO_CODE), Ok(READ)]);
        let mb = work().with_runner(runner.clone());
        mb.find_code(&query(), 1).unwrap();
        for call in runner.calls.borrow().iter() {
            assert_eq!(call[..2], ["--profile", "work"], "{call:?}");
            assert!(!call.iter().any(|a| a == "--ref"), "{call:?}");
        }
        assert_eq!(*runner.envs.borrow(), vec![Env::new(), Env::new()]);
    }

    #[test]
    fn without_a_profile_gro_is_never_run() {
        let runner = Canned::new(vec![Ok(NONE)]);
        let mb = GroMailbox::new().with_runner(runner.clone());
        assert_eq!(mb.preflight().unwrap_err().exit_code(), 2);
        assert!(work().preflight().is_ok());
        let err = mb.find_code(&query(), 1).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("no default profile"), "{err}");
        assert!(runner.calls.borrow().is_empty());
    }

    #[test]
    #[allow(deprecated)]
    fn a_credential_ref_is_read_as_its_profile_and_validated() {
        let runner = Canned::new(vec![Ok(NONE)]);
        let mb = GroMailbox::new()
            .credential_ref("google-readonly/work")
            .unwrap()
            .with_runner(runner.clone());
        mb.find_code(&query(), 1).unwrap();
        assert_eq!(runner.calls.borrow()[0][..2], ["--profile", "work"]);
        for bad in [
            "",
            "work",
            "/work",
            "google-readonly/",
            "--max/work",
            "google readonly/work",
            "google-readonly/--ref",
            "google-readonly/a b",
            "a\nb/work",
            "other-service/work",
        ] {
            assert!(GroMailbox::new().credential_ref(bad).is_err(), "{bad:?}");
        }
        for bad in ["", "-x", "a b", "a\tb"] {
            assert!(GroMailbox::new().profile(bad).is_err(), "{bad:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_process_runner_adds_env_to_the_child() {
        let out = ProcessRunner
            .run(
                "sh",
                &["-c".into(), "printf %s \"$PK_CLI_AUTH_TEST_VAR\"".into()],
                &[("PK_CLI_AUTH_TEST_VAR".into(), "set-for-child".into())],
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(out, "set-for-child");
        assert!(std::env::var("PK_CLI_AUTH_TEST_VAR").is_err());
    }

    #[test]
    fn a_query_is_validated_and_narrowed_by_time() {
        assert!(MailQuery::new("  ").is_err());
        assert!(MailQuery::new("from:a@example.com\nlabel:x").is_err());
        assert_eq!(
            MailQuery::new("from:a@example.com ").unwrap().after(42),
            "from:a@example.com after:42"
        );
    }

    #[test]
    fn search_output_parses_into_hits_newest_first() {
        let hits = parse_search(SEARCH);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].id, "19a0c0ffee000001");
        assert!(hits[0].snippet.contains("482917"));
        assert!(parse_search(NONE).is_empty());
        assert!(parse_search("").is_empty());
    }

    #[test]
    fn a_missing_program_is_an_upstream_error() {
        let err = ProcessRunner
            .run(
                "pk-cli-auth-no-such-program",
                &[],
                &[],
                Duration::from_secs(1),
            )
            .unwrap_err();
        assert_eq!(err.exit_code(), 5);
        assert!(err.to_string().contains("not installed"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_program_is_killed_at_the_timeout() {
        let started = Instant::now();
        let err = ProcessRunner
            .run("sleep", &["5".into()], &[], Duration::from_millis(200))
            .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(4));
        assert!(err.to_string().contains("did not answer"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_program_reports_its_first_stderr_line() {
        let err = ProcessRunner
            .run(
                "sh",
                &["-c".into(), "echo 'token expired' >&2; exit 1".into()],
                &[],
                Duration::from_secs(5),
            )
            .unwrap_err();
        assert!(err.to_string().contains("token expired"), "{err}");
    }

    const ZMAIL_FOUND: &str = include_str!("../../tests/fixtures/zmail/code-found.json");
    const ZMAIL_NONE: &str = include_str!("../../tests/fixtures/zmail/code-none.json");

    #[test]
    fn zmail_reads_the_code_in_one_call_with_the_query_after_its_flags() {
        let runner = Canned::new(vec![Ok(ZMAIL_FOUND)]);
        let mb = ZmailMailbox::new().with_runner(runner.clone());
        let q = query().code_shape(CodeShape::digits(6, 8));
        let code = mb.find_code(&q, 1_800_000_000).unwrap().unwrap();
        assert_eq!(code.expose(), "482917");
        let calls = runner.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0],
            vec![
                "code",
                "--json",
                "--allow-none",
                "--max",
                "5",
                "--digits",
                "6-8",
                "--",
                r#"from:no-reply@example.com subject:"verification code" after:1800000000"#,
            ]
        );
        assert_eq!(*runner.envs.borrow(), vec![Env::new()]);
    }

    #[test]
    fn zmail_with_no_match_yet_is_none() {
        let runner = Canned::new(vec![Ok(ZMAIL_NONE)]);
        let mb = ZmailMailbox::new().with_runner(runner);
        assert_eq!(mb.find_code(&query(), 1).unwrap(), None);
    }

    #[test]
    fn zmail_names_the_account_before_the_query() {
        let runner = Canned::new(vec![Ok(ZMAIL_NONE)]);
        let mb = ZmailMailbox::new()
            .account("pat@example.com")
            .unwrap()
            .with_runner(runner.clone());
        mb.find_code(&query(), 1).unwrap();
        let call = runner.calls.borrow()[0].clone();
        let at = call.iter().position(|a| a == "--account").unwrap();
        assert_eq!(call[at + 1], "pat@example.com");
        assert!(at < call.iter().position(|a| a == "--").unwrap());
        for bad in ["", "-x", "a b", "a\nb"] {
            assert!(ZmailMailbox::new().account(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_zmail_failure_or_a_changed_answer_is_an_error() {
        let runner = Canned::new(vec![Err(CliError::Upstream("`zmail` failed".into()))]);
        let mb = ZmailMailbox::new().with_runner(runner);
        assert_eq!(mb.find_code(&query(), 1).unwrap_err().exit_code(), 5);
        for changed in [
            "",
            "not json",
            r#"{"schema": "mail-code/v2", "found": false}"#,
            r#"{"schema": "mail-code/v1"}"#,
            r#"{"schema": "mail-code/v1", "found": true}"#,
            r#"{"schema": "mail-code/v1", "found": true, "code": "12"}"#,
        ] {
            assert_eq!(
                parse_zmail_code(changed).unwrap_err().exit_code(),
                5,
                "{changed}"
            );
        }
    }
}
