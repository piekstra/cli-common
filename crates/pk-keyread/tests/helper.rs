//! The helper's contract and the client's, on synthetic items in a
//! temporary keychain.
//!
//! Every `security` and `codesign` call here names the temporary keychain,
//! made with a password this test knows, so nothing reads or writes the
//! login keychain and no dialog can open. On a developer's Mac it stays off
//! the search list. On a CI runner (`GITHUB_ACTIONS`), whose codesign finds
//! an identity only on the search list, it is added for the run and the list
//! is put back. The helper is a `test-keychain` build, which reads only the
//! keychain file its environment names. Its callers are copies of
//! `examples/caller.rs`, which asks through the production client, signed
//! with throwaway certificates made here.

#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::process::Command;

use pk_keyread::code::{check_file, Refusal};

const PASSWORD: &str = "pk-keyread-test";

struct Fixture {
    dir: PathBuf,
    keychain: PathBuf,
    /// The helper, signed as a release is: by the good leaf, with the
    /// hardened runtime.
    helper: PathBuf,
    leaf: String,
    other_leaf: String,
    /// The search list to put back, on a CI runner.
    restore: Option<Vec<String>>,
    /// Held for the fixture's life, released after its `Drop` has put the
    /// search list back: fixtures read and change the one per-user list, so
    /// they run one at a time.
    _serial: std::sync::MutexGuard<'static, ()>,
}

static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(list) = &self.restore {
            let _ = Command::new("security")
                .args(["list-keychains", "-d", "user", "-s"])
                .args(list)
                .status();
        }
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

fn built_helper() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_pk-keyread"))
}

fn example_caller() -> PathBuf {
    built_helper()
        .parent()
        .unwrap()
        .join("examples")
        .join("caller")
}

fn search_list() -> Vec<String> {
    run(Command::new("security").args(["list-keychains", "-d", "user"]))
        .lines()
        .map(|l| l.trim().trim_matches('"').to_string())
        .filter(|l| !l.is_empty())
        .collect()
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

impl Fixture {
    fn new() -> Fixture {
        let serial = SERIAL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("pk-keyread-test-{}-{n}", std::process::id()));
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
            "creating the test keychain must leave the search list alone"
        );
        let mut f = Fixture {
            helper: dir.join("pk-keyread"),
            dir,
            keychain,
            leaf: String::new(),
            other_leaf: String::new(),
            restore: None,
            _serial: serial,
        };
        if std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true") {
            let mut list = before.clone();
            list.push(f.keychain.to_string_lossy().into_owned());
            run(Command::new("security")
                .args(["list-keychains", "-d", "user", "-s"])
                .args(&list));
            f.restore = Some(before);
        }
        let kc = f.keychain.clone();
        run(Command::new("security")
            .args(["unlock-keychain", "-p", PASSWORD])
            .arg(&kc));
        run(Command::new("security")
            .arg("set-keychain-settings")
            .arg(&kc));
        f.leaf = f.certificate("pk-keyread-test-good");
        f.other_leaf = f.certificate("pk-keyread-test-other");
        run(Command::new("security")
            .args([
                "set-key-partition-list",
                "-S",
                "apple-tool:,apple:",
                "-k",
                PASSWORD,
            ])
            .arg(&kc));
        std::fs::copy(built_helper(), &f.helper).unwrap();
        f.sign(&f.helper, "pk-keyread", &f.leaf.clone(), true);
        f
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

    fn sign(&self, path: &Path, identifier: &str, leaf: &str, runtime: bool) {
        let mut sign = Command::new("codesign");
        sign.args(["--force", "--keychain"])
            .arg(&self.keychain)
            .args(["-s", leaf, "-i", identifier]);
        if runtime {
            sign.args(["-o", "runtime"]);
        }
        let out = sign.arg(path).output().unwrap();
        if !out.status.success() {
            // What codesign could see, for a runner whose keychains differ.
            let identities = Command::new("security")
                .args(["find-identity", "-p", "codesigning"])
                .arg(&self.keychain)
                .output()
                .unwrap();
            panic!(
                "{sign:?}: {}\nidentities in the test keychain:\n{}\nsearch list: {:?}",
                String::from_utf8_lossy(&out.stderr),
                String::from_utf8_lossy(&identities.stdout),
                search_list()
            );
        }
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
            run(Command::new("security")
                .args(["set-generic-password-partition-list"])
                .args([
                    "-S",
                    &format!("apple-tool:,apple:,cdhash:{}", cdhash(&self.helper)),
                ])
                .args(["-s", &format!("piekstra.{cli}"), "-a", "vault-key"])
                .args(["-k", PASSWORD])
                .arg(&self.keychain));
        }
    }

    /// A copy of the test caller, signed as `identifier` by `leaf` (ad hoc,
    /// as the linker left it, for `None`), with the hardened runtime when
    /// `runtime`.
    fn caller(&self, name: &str, identifier: &str, leaf: Option<&str>, runtime: bool) -> PathBuf {
        let path = self.dir.join(name);
        std::fs::copy(example_caller(), &path).unwrap();
        if let Some(leaf) = leaf {
            self.sign(&path, identifier, leaf, runtime);
        }
        path
    }

    fn caller_cmd(&self, caller: &Path) -> Command {
        let mut cmd = Command::new(caller);
        cmd.env_clear()
            .env("PK_KEYREAD_TEST_KEYCHAIN", &self.keychain)
            .env("PK_KEYREAD_TEST_LEAF", &self.leaf);
        cmd
    }

    /// What `caller` got asking `helper` through the production client.
    fn ask_with(&self, helper: &Path, caller: &Path, mode: &str) -> String {
        let out = self
            .caller_cmd(caller)
            .arg("ask")
            .arg(helper)
            .arg(mode)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        eprint!("{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn ask(&self, caller: &Path, mode: &str) -> String {
        self.ask_with(&self.helper, caller, mode)
    }
}

#[test]
fn the_helper_answers_only_a_signed_caller_and_only_with_its_own_item() {
    let f = Fixture::new();
    f.item("testcli", "synthetic-testcli-key", true);
    f.item("othercli", "synthetic-othercli-key", true);
    f.item("ungranted", "synthetic-ungranted-key", false);

    let good = f.caller("good", "testcli", Some(&f.leaf), true);
    assert_eq!(f.ask(&good, "quiet"), "key=synthetic-testcli-key");
    assert_eq!(f.ask(&good, "read"), "key=synthetic-testcli-key");

    let other = f.caller("other", "othercli", Some(&f.leaf), true);
    assert_eq!(
        f.ask(&other, "quiet"),
        "key=synthetic-othercli-key",
        "each identifier reads its own item"
    );

    let absent = f.caller("absent", "nocli", Some(&f.leaf), true);
    assert_eq!(f.ask(&absent, "quiet"), "answer=10");

    f.item("emptycli", "", true);
    let empty = f.caller("empty", "emptycli", Some(&f.leaf), true);
    assert_eq!(
        f.ask(&empty, "quiet"),
        "answer=14",
        "an empty item is no key"
    );

    let ungranted = f.caller("ungranted", "ungranted", Some(&f.leaf), true);
    assert_eq!(
        f.ask(&ungranted, "quiet"),
        "answer=11",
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
        assert_eq!(f.ask(&caller, "quiet"), "answer=12", "{name}");
        assert_eq!(f.ask(&caller, "read"), "answer=12", "{name}");
    }
}

#[test]
fn neither_side_can_be_swapped_by_exec() {
    let f = Fixture::new();
    f.item("testcli", "synthetic-testcli-key", true);
    let good = f.caller("good", "testcli", Some(&f.leaf), true);
    let attacker = f.caller("attacker", "testcli", None, true);

    // An ad hoc program spawns the helper and sends it a request, then execs
    // a correctly signed CLI: the helper checks the token the request was
    // sent with, which names the ad hoc image or, after the exec, no code.
    let out = run(f
        .caller_cmd(&attacker)
        .arg("request-then-exec")
        .arg(&f.helper)
        .arg(&good));
    assert_eq!(out.trim(), "exit=12", "refused");

    // A program at the helper's path is checked while suspended, and killed
    // before it runs.
    let impostor = f.dir.join("impostor");
    std::fs::copy(&attacker, &impostor).unwrap();
    assert_eq!(f.ask_with(&impostor, &good, "quiet"), "unavailable");
    assert!(
        !f.dir.join("impostor.ran").exists(),
        "the impostor never ran"
    );
    let signed_impostor = f.caller("signed-impostor", "testcli", Some(&f.leaf), true);
    assert_eq!(f.ask_with(&signed_impostor, &good, "quiet"), "unavailable");
    assert!(!f.dir.join("signed-impostor.ran").exists());

    // Helpers the client refuses.
    let other_leaf = f.dir.join("pk-keyread-other");
    std::fs::copy(built_helper(), &other_leaf).unwrap();
    f.sign(&other_leaf, "pk-keyread", &f.other_leaf, true);
    assert_eq!(f.ask_with(&other_leaf, &good, "quiet"), "unavailable");
    assert_eq!(f.ask_with(&built_helper(), &good, "quiet"), "unavailable");
}

#[test]
fn self_update_installs_only_a_build_signed_as_itself() {
    let f = Fixture::new();
    assert_eq!(check_file(&f.helper, "pk-keyread", &f.leaf), Ok(()));
    assert!(check_file(&f.helper, "pk-keyread", &f.other_leaf).is_err());
    assert!(check_file(&f.helper, "testcli", &f.leaf).is_err());
    assert_eq!(
        check_file(&built_helper(), "pk-keyread", &f.leaf),
        Err(Refusal::AdHoc)
    );
    let cli = f.caller("cli", "testcli", Some(&f.leaf), true);
    assert_eq!(check_file(&cli, "testcli", &f.leaf), Ok(()));
    let noruntime = f.caller("noruntime", "testcli", Some(&f.leaf), false);
    assert_eq!(
        check_file(&noruntime, "testcli", &f.leaf),
        Err(Refusal::NoRuntime)
    );
}

#[test]
fn a_test_build_says_so_and_needs_its_keychain() {
    let out = Command::new(built_helper())
        .arg("--version")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("test-keychain build"));
    for env in [
        vec![],
        vec![
            ("PK_KEYREAD_TEST_KEYCHAIN", "/nonexistent/test.keychain-db"),
            ("PK_KEYREAD_TEST_LEAF", "00"),
        ],
    ] {
        let out = Command::new(built_helper())
            .arg("quiet")
            .env_clear()
            .envs(env.clone())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "{env:?}: a missing file never falls through to the login keychain"
        );
    }
}

#[test]
fn usage_is_refused_before_anything_is_read() {
    // A test environment that would let the helper start, so the refusal can
    // only be the arguments'.
    let dir = std::env::temp_dir().join(format!("pk-keyread-usage-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let keychain = dir.join("present.keychain-db");
    std::fs::write(&keychain, b"").unwrap();
    for args in [
        &[][..],
        &["write"][..],
        &["read", "extra"][..],
        &["quiet", "--version"][..],
        &["READ"][..],
    ] {
        let out = Command::new(built_helper())
            .args(args)
            .env_clear()
            .env("PK_KEYREAD_TEST_KEYCHAIN", &keychain)
            .env("PK_KEYREAD_TEST_LEAF", "0".repeat(40))
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).starts_with("usage:"),
            "{args:?}: refused by the argument check"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
