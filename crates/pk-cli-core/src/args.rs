//! The global flags every family CLI carries (SPEC v1 §1.1), as a clap
//! `#[command(flatten)]`-able struct. Identity flags (`--account`,
//! `--username`, …) stay per-CLI since their env vars and semantics differ.

use std::ffi::OsString;

use clap::{Args, Parser};

use crate::CliError;

#[derive(Args, Debug, Default, Clone)]
pub struct CommonArgs {
    /// Emit machine-readable JSON on stdout (diagnostics go to stderr).
    #[arg(long, global = true)]
    pub json: bool,

    /// Extra diagnostics on stderr (never secrets).
    #[arg(short, long, global = true)]
    pub verbose: bool,

    /// Suppress non-error stderr output.
    #[arg(short, long, global = true)]
    pub quiet: bool,

    /// Disable ANSI color. Also honored via $NO_COLOR (any non-empty value).
    #[arg(long, global = true, default_value_t = no_color_env())]
    pub no_color: bool,
}

/// `NO_COLOR` follows <https://no-color.org>: any non-empty value disables
/// color, whatever it says. It is the flag's default rather than clap's
/// `env`, because `env` parses the variable as a boolean, and the
/// conventional `NO_COLOR=1` then fails every command with a usage error.
fn no_color_env() -> bool {
    no_color_from(std::env::var_os("NO_COLOR"))
}

/// Whether a `NO_COLOR` value (absent: `None`) disables color.
fn no_color_from(value: Option<std::ffi::OsString>) -> bool {
    value.is_some_and(|v| !v.is_empty())
}

impl CommonArgs {
    /// True when interactive prompting is acceptable: stdin is a TTY and the
    /// caller hasn't asked for machine-readable output.
    pub fn interactive(&self) -> bool {
        use std::io::IsTerminal;
        !self.json && std::io::stdin().is_terminal()
    }
}

/// Parse the process's arguments into `C`, as `C::parse()` does, except
/// that with `--json` among them a usage error is the family's one JSON error
/// document on stdout (exit 2) instead of clap's text alone. `--help` and
/// `--version` print as clap prints them.
pub fn parse<C: Parser>() -> C {
    parse_from(std::env::args_os())
}

/// [`parse`] over the given arguments, the binary's name first.
pub fn parse_from<C, I, T>(args: I) -> C
where
    C: Parser,
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    match C::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(e) => match json_usage_error(&e, &args) {
            Some(err) => std::process::exit(crate::output::fail(&err, true)),
            None => e.exit(),
        },
    }
}

/// The usage error a clap error becomes under `--json`, or `None` when the
/// arguments carry no `--json` or clap is printing help or the version.
pub fn json_usage_error(e: &clap::Error, args: &[OsString]) -> Option<CliError> {
    // `--json` as the flag: a `--json` after `--` is a positional value.
    let json = args
        .iter()
        .skip(1)
        .take_while(|a| *a != "--")
        .any(|a| a == "--json");
    if !e.use_stderr() || !json {
        return None;
    }
    let rendered = e.render().to_string();
    let line = rendered
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("invalid arguments");
    Some(CliError::Usage(
        line.strip_prefix("error: ").unwrap_or(line).to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser, Debug)]
    struct Probe {
        #[command(flatten)]
        common: CommonArgs,
    }

    #[test]
    fn any_non_empty_no_color_value_disables_color() {
        for v in ["1", "0", "true", "false", "yes", "please"] {
            assert!(no_color_from(Some(v.into())), "NO_COLOR={v:?}");
        }
        assert!(
            !no_color_from(Some("".into())),
            "an empty NO_COLOR is unset"
        );
        assert!(!no_color_from(None));
    }

    #[test]
    fn the_flag_alone_parses_and_defaults_off() {
        // NO_COLOR may be set in the developer's shell; the env path is
        // covered by `example-cli`'s black-box test (`tests/no_color.rs`),
        // which controls the child's environment.
        if std::env::var_os("NO_COLOR").is_none() {
            assert!(!Probe::try_parse_from(["probe"]).unwrap().common.no_color);
        }
        assert!(
            Probe::try_parse_from(["probe", "--no-color"])
                .unwrap()
                .common
                .no_color
        );
    }
}

#[cfg(test)]
mod json_parse_errors {
    use super::*;

    #[derive(Parser, Debug)]
    #[command(name = "probe", version)]
    struct Probe {
        #[command(flatten)]
        common: CommonArgs,
        #[arg(long, value_parser = ["a", "b"])]
        pick: Option<String>,
    }

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn a_usage_error_under_json_is_a_usage_error() {
        let args = os(&["probe", "--pick", "c", "--json"]);
        let e = Probe::try_parse_from(&args).unwrap_err();
        let err = json_usage_error(&e, &args).expect("a usage error");
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("invalid value 'c'"), "{err}");
        assert!(!err.to_string().starts_with("error:"));
    }

    #[test]
    fn json_after_the_terminator_is_data() {
        let args = os(&["probe", "--pick", "c", "--", "--json"]);
        let e = Probe::try_parse_from(&args[..3]).unwrap_err();
        assert!(json_usage_error(&e, &args).is_none());
    }

    #[test]
    fn without_json_or_for_help_clap_prints() {
        let args = os(&["probe", "--pick", "c"]);
        let e = Probe::try_parse_from(&args).unwrap_err();
        assert!(json_usage_error(&e, &args).is_none());
        for flag in ["--help", "--version"] {
            let args = os(&["probe", flag, "--json"]);
            let e = Probe::try_parse_from(&args).unwrap_err();
            assert!(json_usage_error(&e, &args).is_none(), "{flag}");
        }
    }
}
