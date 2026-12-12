//! Every account command refuses to run without `--profile` (exit 2, the
//! profiles listed) before any keychain or network work, and the commands
//! that touch no account run without it (DESIGN.md §2.5). Black-box, with a
//! config directory of the test's own, so nothing reads the owner's config
//! or keychain: each refusal happens before a credential would be read.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Home(PathBuf);

impl Home {
    fn new(tag: &str) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "example-cli-profiles-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Home(dir)
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_example-cli"))
            .args(args)
            .env("XDG_CONFIG_HOME", self.path())
            .env("HOME", self.path())
            .env_remove("EXAMPLE_CLI_PASSWORD")
            .output()
            .expect("example-cli runs")
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const ACCOUNT_COMMANDS: &[&[&str]] = &[
    &["summary"],
    &["balance"],
    &["bills", "list"],
    &["documents", "list"],
    &["devices", "list"],
    &["auth", "status"],
    &["auth", "key", "--no-dialog"],
    &["auth", "logout"],
];

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn account_commands_need_a_profile_and_name_the_ones_there_are() {
    let home = Home::new("need");
    for args in ACCOUNT_COMMANDS {
        let out = home.run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", stderr(&out));
        assert!(
            stderr(&out).contains("profiles add <NAME>"),
            "{args:?}: {}",
            stderr(&out)
        );
    }
    assert!(home.run(&["profiles", "add", "adult1"]).status.success());
    assert!(home.run(&["profiles", "add", "adult2"]).status.success());
    for args in ACCOUNT_COMMANDS {
        let out = home.run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", stderr(&out));
        let text = stderr(&out);
        assert!(text.contains("--profile <NAME>"), "{args:?}: {text}");
        assert!(
            text.contains("profiles: adult1, adult2"),
            "{args:?}: {text}"
        );
    }
    let out = home.run(&["--profile", "adult3", "bills", "list"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    let out = home.run(&["--profile", "adult1", "bills", "list", "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let out = home.run(&["bills", "list", "--profile", "adult2", "--json"]);
    assert!(out.status.success(), "the flag is global: {}", stderr(&out));
}

#[test]
fn the_old_environment_variable_picks_nothing() {
    let home = Home::new("env");
    assert!(home.run(&["profiles", "add", "adult1"]).status.success());
    let out = Command::new(env!("CARGO_BIN_EXE_example-cli"))
        .args(["bills", "list"])
        .env("XDG_CONFIG_HOME", home.path())
        .env("HOME", home.path())
        .env("EXAMPLE_CLI_PROFILE", "adult1")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
}

/// A client that starts the CLI with no home directory, the config located
/// by `XDG_CONFIG_HOME` alone: a config write works, and its lock is beside
/// the config.
#[test]
fn a_config_write_works_with_no_home_directory() {
    let home = Home::new("nohome");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_example-cli"))
            .args(args)
            .env("XDG_CONFIG_HOME", home.path())
            .env_remove("HOME")
            .env_remove("USERPROFILE")
            .output()
            .unwrap()
    };
    let out = run(&["profiles", "add", "work"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let out = run(&["profiles", "list", "--json"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("work"));
    assert!(home.path().join("example-cli/config.json.lock").exists());
}

#[test]
fn commands_that_touch_no_account_run_without_a_profile() {
    let home = Home::new("free");
    for args in [
        &["info"][..],
        &["--version"],
        &["--help"],
        &["profiles", "list", "--json"],
        &["completions", "zsh"],
    ] {
        let out = home.run(args);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
    }
}

#[test]
fn profiles_are_added_renamed_listed_and_removed() {
    let home = Home::new("manage");
    assert!(home.run(&["profiles", "add", "adult1"]).status.success());
    assert_eq!(
        home.run(&["profiles", "add", "adult1"]).status.code(),
        Some(2)
    );
    assert_eq!(home.run(&["profiles", "add", "Bad"]).status.code(), Some(2));
    // `remove` deletes the profile's keychain item, which this black-box
    // test never touches: the binary's unit tests cover it over an in-memory
    // key store. Here: the change documents, and its refusal before any read.
    let out = home.run(&["profiles", "add", "parent", "--json"]);
    let change: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(change["schema"], "profile-change/v1");
    assert_eq!(change["action"], "added");
    let out = home.run(&["profiles", "list", "--json"]);
    let list: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        list,
        serde_json::json!({"schema": "profile-list/v1", "profiles": [{"name": "adult1"}, {"name": "parent"}]})
    );
    // A rename touches the config alone. The key an older release refuses the
    // file by is in the file and in nothing printed.
    let out = home.run(&["profiles", "rename", "parent", "adult2", "--json"]);
    let change: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(change["action"], "renamed");
    assert_eq!(change["from"], "parent");
    let file = std::fs::read_to_string(home.path().join("example-cli/config.json")).unwrap();
    assert!(file.contains(pk_cli_config::profile::NEWER_KEY), "{file}");
    let out = home.run(&["config", "show", "--json"]);
    let shown: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let names: Vec<_> = shown["profiles"].as_object().unwrap().keys().collect();
    assert_eq!(names, ["adult1", "adult2"]);
    let out = home.run(&["config", "show"]);
    assert!(!String::from_utf8_lossy(&out.stdout).contains("newer version"));
    let out = home.run(&["profiles", "remove", "adult2", "--json"]);
    assert_eq!(out.status.code(), Some(6), "asks first: {}", stderr(&out));
}
