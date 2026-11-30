//! The helper's contract, on synthetic items in a temporary keychain.
//!
//! Every `security` and `codesign` call here names the temporary keychain,
//! which is created with a password this test knows and is never added to
//! the search list, so nothing reads or writes the login keychain and no
//! dialog can open. The helper is a `test-keychain` build, which reads only
//! the keychain file its environment names. Its callers are copies of
//! `examples/caller.rs` signed with throwaway certificates made here.

#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::process::Command;

const PASSWORD: &str = "pk-keyread-test";

struct Fixture {
    dir: PathBuf,
    keychain: PathBuf,
    /// The helper, signed as a release would be: by the good leaf, with
    /// the hardened runtime.
    helper: PathBuf,
    leaf: String,
    other_leaf: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = Command::new("security")
            .arg("delete-keychain")
            .arg(&self.keychain)
            .status();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn run(cmd: &mut Command) -> String {
    let out = cmd.output().expect("spawn");
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn helper() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_pk-keyread"))
}

fn search_list() -> String {
    run(Command::new("security").args(["list-keychains", "-d", "user"]))
}

impl Fixture {
    fn new() -> Fixture {
        let dir = std::env::temp_dir().join(format!("pk-keyread-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let keychain = dir.join("test.keychain-db");
        let before = search_list();
        run(Command::new("security")
            .args(["create-keychain", "-p", PASSWORD])
            .arg(&keychain));
        assert_eq!(
            search_list(),
            before,
            "the test keychain must stay off the search list"
        );
        let mut fixture = Fixture {
            helper: dir.join("pk-keyread"),
            dir,
            keychain,
            leaf: String::new(),
            other_leaf: String::new(),
        };
        let kc = fixture.keychain.clone();
        run(Command::new("security")
            .args(["unlock-keychain", "-p", PASSWORD])
            .arg(&kc));
        run(Command::new("security")
            .arg("set-keychain-settings")
            .arg(&kc));
        fixture.leaf = fixture.certificate("pk-keyread-test-good");
        fixture.other_leaf = fixture.certificate("pk-keyread-test-other");
        run(Command::new("security")
            .args([
                "set-key-partition-list",
                "-S",
                "apple-tool:,apple:",
                "-k",
                PASSWORD,
            ])
            .arg(&kc));
        std::fs::copy(helper(), &fixture.helper).unwrap();
        run(Command::new("codesign")
            .args(["--force", "--keychain"])
            .arg(&kc)
            .args(["-s", &fixture.leaf, "-i", "pk-keyread", "-o", "runtime"])
            .arg(&fixture.helper));
        fixture
    }

    /// A self-signed code-signing identity in the test keychain; its SHA-1.
    fn certificate(&self, name: &str) -> String {
        let (key, cert, p12) = (
            self.dir.join(format!("{name}.key")),
            self.dir.join(format!("{name}.pem")),
            self.dir.join(format!("{name}.p12")),
        );
        run(Command::new("/usr/bin/openssl")
            .args([
                "req", "-x509", "-newkey", "rsa:2048", "-days", "1", "-nodes",
            ])
            .args(["-subj", &format!("/CN={name}")])
            .args(["-addext", "keyUsage=critical,digitalSignature"])
            .args(["-addext", "extendedKeyUsage=critical,codeSigning"])
            .args(["-addext", "basicConstraints=critical,CA:false"])
            .arg("-keyout")
            .arg(&key)
            .arg("-out")
            .arg(&cert));
        run(Command::new("/usr/bin/openssl")
            .args(["pkcs12", "-export", "-passout", "pass:x", "-name", name])
            .arg("-inkey")
            .arg(&key)
            .arg("-in")
            .arg(&cert)
            .arg("-out")
            .arg(&p12));
        run(Command::new("security")
            .arg("import")
            .arg(&p12)
            .arg("-k")
            .arg(&self.keychain)
            .args(["-P", "x", "-T", "/usr/bin/codesign"]));
        let fp = run(Command::new("/usr/bin/openssl")
            .args(["x509", "-noout", "-fingerprint", "-sha1", "-in"])
            .arg(&cert));
        fp.trim()
            .rsplit('=')
            .next()
            .unwrap()
            .replace(':', "")
            .to_ascii_lowercase()
    }

    /// A synthetic vault-key item for `cli`. `grant_helper` puts the
    /// helper in both of its lists, as an Always Allow would.
    fn item(&self, cli: &str, value: &str, grant_helper: bool) {
        let mut add = Command::new("security");
        add.args(["add-generic-password", "-s", &format!("piekstra.{cli}")])
            .args(["-a", "vault-key", "-w", value]);
        if grant_helper {
            add.arg("-T").arg(&self.helper);
        }
        run(add.arg(&self.keychain));
        if grant_helper {
            let cdhash = cdhash(&self.helper);
            run(Command::new("security")
                .args(["set-generic-password-partition-list"])
                .args(["-S", &format!("apple-tool:,apple:,cdhash:{cdhash}")])
                .args(["-s", &format!("piekstra.{cli}"), "-a", "vault-key"])
                .args(["-k", PASSWORD])
                .arg(&self.keychain));
        }
    }

    /// A copy of the test caller, signed as `identifier` by `leaf`, with
    /// the hardened runtime when `runtime`. `None` for `leaf` leaves it as
    /// the linker signed it, ad hoc.
    fn caller(&self, name: &str, identifier: &str, leaf: Option<&str>, runtime: bool) -> PathBuf {
        let path = self.dir.join(name);
        std::fs::copy(example_caller(), &path).unwrap();
        if let Some(leaf) = leaf {
            let mut sign = Command::new("codesign");
            sign.args(["--force", "--keychain"])
                .arg(&self.keychain)
                .args(["-s", leaf, "-i", identifier]);
            if runtime {
                sign.args(["-o", "runtime"]);
            }
            run(sign.arg(&path));
        }
        path
    }

    fn ask(&self, caller: &Path, mode: &str, extra: &[&str]) -> String {
        self.ask_with(&self.helper, caller, mode, extra)
    }

    fn ask_with(&self, helper: &Path, caller: &Path, mode: &str, extra: &[&str]) -> String {
        run(Command::new(caller)
            .arg(helper)
            .arg(mode)
            .args(extra)
            .env_clear()
            .env("PK_KEYREAD_TEST_KEYCHAIN", &self.keychain)
            .env("PK_KEYREAD_TEST_LEAF", &self.leaf))
        .trim()
        .to_string()
    }
}

fn example_caller() -> PathBuf {
    helper().parent().unwrap().join("examples").join("caller")
}

fn cdhash(path: &Path) -> String {
    let out = Command::new("codesign")
        .args(["-dvvv"])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .find_map(|l| l.strip_prefix("CDHash="))
        .expect("a cdhash")
        .to_string()
}

#[test]
fn the_helper_answers_only_a_signed_parent_and_only_with_its_own_item() {
    let f = Fixture::new();
    f.item("testcli", "synthetic-testcli-key", true);
    f.item("othercli", "synthetic-othercli-key", true);
    f.item("ungranted", "synthetic-ungranted-key", false);

    let good = f.caller("good", "testcli", Some(&f.leaf), true);
    assert_eq!(
        f.ask(&good, "quiet", &[]),
        "exit=0 out=synthetic-testcli-key"
    );
    assert_eq!(
        f.ask(&good, "read", &[]),
        "exit=0 out=synthetic-testcli-key"
    );

    let other = f.caller("other", "othercli", Some(&f.leaf), true);
    assert_eq!(
        f.ask(&other, "quiet", &[]),
        "exit=0 out=synthetic-othercli-key",
        "each identifier reads its own item"
    );

    let absent = f.caller("absent", "nocli", Some(&f.leaf), true);
    assert_eq!(f.ask(&absent, "quiet", &[]), "exit=10 out=");

    let ungranted = f.caller("ungranted", "ungranted", Some(&f.leaf), true);
    assert_eq!(
        f.ask(&ungranted, "quiet", &[]),
        "exit=11 out=",
        "an item the helper is not granted needs a person, and quiet raises no dialog"
    );

    for (name, caller) in [
        ("ad hoc", f.caller("adhoc", "testcli", None, true)),
        (
            "another certificate",
            f.caller("forged", "testcli", Some(&f.other_leaf), true),
        ),
        (
            "no hardened runtime",
            f.caller("noruntime", "testcli", Some(&f.leaf), false),
        ),
        (
            "the helper's identifier",
            f.caller("helperid", "pk-keyread", Some(&f.leaf), true),
        ),
        (
            "an identifier that is not a CLI's",
            f.caller("dotted", "piekstra.testcli", Some(&f.leaf), true),
        ),
    ] {
        assert_eq!(f.ask(&caller, "quiet", &[]), "exit=12 out=", "{name}");
        assert_eq!(f.ask(&caller, "read", &[]), "exit=12 out=", "{name}");
    }

    // Self-update's check of a file before it installs it.
    assert_eq!(
        pk_keyread::code::check_file(&f.helper, "pk-keyread", &f.leaf),
        Ok(())
    );
    assert!(pk_keyread::code::check_file(&f.helper, "pk-keyread", &f.other_leaf).is_err());
    assert!(pk_keyread::code::check_file(&f.helper, "testcli", &f.leaf).is_err());
    assert_eq!(
        pk_keyread::code::check_file(&helper(), "pk-keyread", &f.leaf),
        Err(pk_keyread::code::Refusal::AdHoc)
    );
    let noruntime = f.caller("noruntime-file", "testcli", Some(&f.leaf), false);
    assert_eq!(
        pk_keyread::code::check_file(&noruntime, "testcli", &f.leaf),
        Err(pk_keyread::code::Refusal::NoRuntime)
    );

    // A CLI checks the helper before letting it go.
    assert_eq!(
        f.ask(&good, "quiet", &["--verify", &f.leaf]),
        "exit=0 out=synthetic-testcli-key"
    );
    assert_eq!(
        f.ask(&good, "quiet", &["--verify", &f.other_leaf]),
        "exit=unverified",
        "a helper signed by another certificate"
    );
    assert_eq!(
        f.ask_with(&helper(), &good, "quiet", &["--verify", &f.leaf]),
        "exit=unverified",
        "an ad hoc helper"
    );

    // The test process itself is ad hoc signed.
    let out = Command::new(&f.helper)
        .arg("quiet")
        .env("PK_KEYREAD_TEST_KEYCHAIN", &f.keychain)
        .env("PK_KEYREAD_TEST_LEAF", &f.leaf)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(12));
    assert!(out.stdout.is_empty());

    let file = f.dir.join("stdout-file");
    assert_eq!(
        f.ask(&good, "quiet", &["--stdout-file", file.to_str().unwrap()]),
        "exit=12"
    );
    assert_eq!(
        std::fs::read(&file).unwrap(),
        b"",
        "no key is written to a file"
    );

    let stderr = f.dir.join("orphan-stderr");
    f.ask(&good, "quiet", &["--orphan", stderr.to_str().unwrap()]);
    let mut said = String::new();
    for _ in 0..100 {
        said = std::fs::read_to_string(&stderr).unwrap_or_default();
        if !said.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(said.contains("parent process exited"), "{said:?}");
}

#[test]
fn a_test_build_says_so_and_needs_its_keychain() {
    let out = Command::new(helper()).arg("--version").output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("test-keychain build"));
    let out = Command::new(helper())
        .arg("quiet")
        .env_clear()
        .stdout(std::process::Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let out = Command::new(helper())
        .arg("quiet")
        .env_clear()
        .env("PK_KEYREAD_TEST_KEYCHAIN", "/nonexistent/test.keychain-db")
        .env("PK_KEYREAD_TEST_LEAF", "00")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "a missing file never falls through to the login keychain"
    );
}

#[test]
fn usage_is_refused_before_anything_is_read() {
    for args in [&[][..], &["write"][..], &["read", "medrec"][..]] {
        let out = Command::new(helper())
            .args(args)
            .env_clear()
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}
