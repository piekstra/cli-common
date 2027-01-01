//! The Google backend against the fake Drive server: sign-in, the store's
//! operations, retries and token renewal. Offline; no keychain (the vault's
//! key is in memory).

#![cfg(feature = "fake-google")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pk_cli_auth::key::KeyArgs;
use pk_cli_auth::refresh_lock::RefreshLock;
use pk_cli_auth::vault::{KeyStore, MemoryKeys, Vault};
use pk_cli_config::profile::ProfileName;
use pk_cli_core::{CliError, Reason};
use pk_cli_drive::google::fake::{DownloadFault, FakeDrive, When, ACCOUNT, MY_DRIVE, ROOT_ID};
use pk_cli_drive::google::{
    client_entry, token_entry, ByteRange, ClientCommand, Drive, DriveCli, DriveCommand,
    DriveProfile, DriveSpec, Duplicate, Existing, ExportFormat, FolderCommand, ItemKind, Listing,
    LoginArgs, LogoutArgs, Mark, OtherCli, Permission, ProfileStore, ProfilesCommand, Retry, Scope,
    Sharing, StatusArgs, MAX_TRANSFERS,
};
use pk_cli_drive::{reason, Backend, CachePolicy, CachedRemote, Reads, RemoteRead, RemoteStore};

const PROFILE: &str = "adult1";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/google")
        .join(name)
}

struct Harness {
    fake: FakeDrive,
    tmp: tempfile::TempDir,
    keys: Arc<MemoryKeys>,
}

impl Harness {
    fn new() -> Harness {
        Harness {
            fake: FakeDrive::start(),
            tmp: tempfile::tempdir().unwrap(),
            keys: Arc::new(MemoryKeys::default()),
        }
    }

    fn cli(&self) -> DriveCli {
        DriveCli::new("drivetest", "0.0.0", "drivetest drive")
            .unwrap()
            .with_vault(Vault::new(
                Arc::clone(&self.keys),
                self.tmp.path().join("vault"),
            ))
            .with_profiles(ProfileStore::at(self.tmp.path().join("drive.json")))
            .with_lock(self.tmp.path().join("refresh.lock"))
            .with_endpoints(self.fake.endpoints())
            .with_retry(Retry::IMMEDIATE)
            .default_scopes(&[Scope::File])
            // The "browser" follows the fake's approval to the loopback
            // listener, from another thread: login waits on that listener.
            .with_browser(|url| {
                let url = url.to_string();
                std::thread::spawn(move || {
                    let _ = reqwest::blocking::get(url);
                });
                true
            })
    }

    fn login(&self, args: LoginArgs) -> Result<(), CliError> {
        self.cli()
            .run(&DriveCommand::Login(args), Some(PROFILE), true, false)
    }

    fn signed_in(&self) {
        self.login(LoginArgs {
            client_file: Some(fixture("desktop-client.json")),
            wait: 1,
            ..LoginArgs::default()
        })
        .expect("sign-in against the fake");
    }

    fn drive(&self) -> Drive {
        let spec = DriveSpec::new(ProfileName::parse(PROFILE).unwrap(), ROOT_ID).unwrap();
        self.cli().drive(&spec).unwrap().without_backoff()
    }

    fn drive_at(&self, spec: &DriveSpec) -> Drive {
        self.cli().drive(spec).unwrap().without_backoff()
    }

    fn profiles(&self) -> ProfileStore {
        ProfileStore::at(self.tmp.path().join("drive.json"))
    }

    fn sign_in(&self, profile: &str) {
        self.cli()
            .run(
                &DriveCommand::Login(LoginArgs {
                    client_file: Some(fixture("desktop-client.json")),
                    wait: 1,
                    ..LoginArgs::default()
                }),
                Some(profile),
                true,
                false,
            )
            .expect("sign-in against the fake");
    }

    /// Whether the keychain still holds the vault's key.
    fn has_key(&self) -> bool {
        self.keys.get("vault-key").unwrap().is_some()
    }

    fn vault(&self) -> Vault {
        Vault::new(Arc::clone(&self.keys), self.tmp.path().join("vault"))
    }
}

fn reason(e: &CliError) -> Option<Reason> {
    e.reason()
}

#[test]
fn login_verifies_the_account_and_records_the_profile() {
    let h = Harness::new();
    h.signed_in();
    let name = ProfileName::parse(PROFILE).unwrap();
    let record = h.profiles().get(&name).unwrap().expect("recorded");
    assert_eq!(record.account.as_deref(), Some(ACCOUNT));
    assert_eq!(record.scopes, vec![Scope::File.url().to_string()]);
    assert!(record
        .client_id
        .unwrap()
        .ends_with(".apps.googleusercontent.com"));
    assert!(h.vault().contains(&token_entry(&name)).unwrap());
    let log = h.fake.requests();
    assert!(log.iter().any(|l| l.starts_with("GET /o/oauth2/v2/auth")
        && l.contains("access_type=offline")
        && l.contains("prompt=consent")
        && l.contains("code_challenge_method=S256")));
    let abouts = |log: &[String]| {
        log.iter()
            .filter(|l| l.starts_with("GET /drive/v3/about"))
            .count()
    };
    assert_eq!(abouts(&log), 1, "the sign-in reads the account once");
    // Status reads the stored sign-in and asks Drive once; --local not at all.
    h.fake.clear_requests();
    h.cli()
        .run(
            &DriveCommand::Status(StatusArgs::default()),
            Some(PROFILE),
            true,
            false,
        )
        .unwrap();
    assert_eq!(abouts(&h.fake.requests()), 1);
    h.fake.clear_requests();
    h.cli()
        .run(
            &DriveCommand::Status(StatusArgs { local: true }),
            Some(PROFILE),
            true,
            false,
        )
        .unwrap();
    assert!(h.fake.requests().is_empty());
}

#[test]
fn a_sign_in_to_another_account_is_refused_and_nothing_is_stored() {
    let h = Harness::new();
    h.fake.sign_in_as("someone-else@example.test");
    let err = h
        .login(LoginArgs {
            client_file: Some(fixture("desktop-client.json")),
            account: Some(ACCOUNT.into()),
            wait: 1,
            ..LoginArgs::default()
        })
        .unwrap_err();
    assert_eq!(err.exit_code(), 3, "{err}");
    assert!(
        err.to_string().contains("someone-else@example.test"),
        "{err}"
    );
    let name = ProfileName::parse(PROFILE).unwrap();
    assert!(!h.vault().contains(&token_entry(&name)).unwrap());
    assert_eq!(h.profiles().get(&name).unwrap(), None);
}

#[test]
fn a_grant_without_the_scope_asked_for_is_refused() {
    let h = Harness::new();
    h.fake.grant_scope("openid");
    let err = h
        .login(LoginArgs {
            client_file: Some(fixture("desktop-client.json")),
            wait: 1,
            ..LoginArgs::default()
        })
        .unwrap_err();
    assert_eq!(err.exit_code(), 3, "{err}");
    assert!(err.to_string().contains("drive.file"), "{err}");
    let name = ProfileName::parse(PROFILE).unwrap();
    assert!(!h.vault().contains(&token_entry(&name)).unwrap());
}

#[test]
fn a_profile_with_no_client_names_the_import() {
    let h = Harness::new();
    let err = h
        .login(LoginArgs {
            wait: 1,
            ..LoginArgs::default()
        })
        .unwrap_err();
    assert_eq!(err.exit_code(), 2, "{err}");
    let remedy = err.remedy().unwrap_or_default().to_string();
    assert!(remedy.contains("drivetest drive client import"), "{remedy}");
}

#[test]
fn a_store_on_an_unconfigured_profile_names_the_sign_in() {
    let h = Harness::new();
    let spec = DriveSpec::new(ProfileName::parse("nobody").unwrap(), ROOT_ID).unwrap();
    let Err(err) = h.cli().drive(&spec) else {
        panic!("an unconfigured profile opened a store");
    };
    assert_eq!(err.exit_code(), 2);
    assert!(err
        .remedy()
        .unwrap_or_default()
        .contains("drivetest drive login --profile nobody"));
    let Err(err) = h.cli().profile_flag("--drive-profile").drive(&spec) else {
        panic!("an unconfigured profile opened a store");
    };
    assert!(err
        .remedy()
        .unwrap_or_default()
        .contains("drivetest drive login --drive-profile nobody"));
}

#[test]
fn writes_replace_in_place_and_reads_and_listings_carry_md5() {
    let h = Harness::new();
    h.signed_in();
    let d = h.drive();
    assert_eq!(d.cat("state/index.json").unwrap(), None);
    d.write("state/index.json", "{\"v\":1}").unwrap();
    let first = h.fake.find("state/index.json").expect("made");
    d.write("state/index.json", "{\"v\":2}").unwrap();
    assert_eq!(
        h.fake.find("state/index.json").as_deref(),
        Some(first.as_str())
    );
    assert_eq!(h.fake.count("state", "index.json"), 1);
    assert_eq!(
        d.cat("state/index.json").unwrap().as_deref(),
        Some("{\"v\":2}")
    );
    // A fresh store (a new command) sees the same.
    let entries = h.drive().list_entries("").unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].rel, "state/index.json");
    assert_eq!(entries[0].size, Some(7));
    assert_eq!(entries[0].md5, Some(md5_hex(b"{\"v\":2}")));
    assert!(entries[0].modified.is_some());
}

fn md5_hex(bytes: &[u8]) -> String {
    use md5::{Digest, Md5};
    Md5::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn a_large_file_goes_up_in_a_resumable_session_and_comes_back_whole() {
    let h = Harness::new();
    h.signed_in();
    let d = h.drive();
    let local = h.tmp.path().join("big.bin");
    let body: Vec<u8> = (0..(9 * 1024 * 1024 + 17))
        .map(|i| (i % 251) as u8)
        .collect();
    std::fs::write(&local, &body).unwrap();
    d.copy_in(&local, "docs/big.bin").unwrap();
    let log = h.fake.requests();
    assert!(
        log.iter().any(|l| l.contains("uploadType=resumable")),
        "{log:?}"
    );
    assert_eq!(
        log.iter().filter(|l| l.contains("upload_id=")).count(),
        2,
        "two 8 MiB pieces"
    );
    assert_eq!(h.fake.content("docs/big.bin").unwrap(), body);
    let back = h.tmp.path().join("back.bin");
    d.copy_out("docs/big.bin", &back).unwrap();
    assert_eq!(std::fs::read(&back).unwrap(), body);
}

#[test]
fn a_download_above_the_piece_size_is_read_in_ranges() {
    let h = Harness::new();
    h.signed_in();
    let body: Vec<u8> = (0..(17 * 1024 * 1024)).map(|i| (i % 253) as u8).collect();
    h.fake.add_file(ROOT_ID, "scan.pdf", &body);
    let back = h.tmp.path().join("scan.pdf");
    h.drive().copy_out("scan.pdf", &back).unwrap();
    assert_eq!(std::fs::read(&back).unwrap(), body);
    let ranged = h
        .fake
        .requests()
        .iter()
        .filter(|l| l.contains("alt=media"))
        .count();
    assert_eq!(ranged, 2);
}

#[test]
fn two_files_of_one_name_are_an_error_never_a_guess() {
    let h = Harness::new();
    h.signed_in();
    h.fake.add_file(ROOT_ID, "index.json", b"one");
    h.fake.add_file(ROOT_ID, "index.json", b"two");
    let d = h.drive();
    for err in [
        d.cat("index.json").unwrap_err(),
        d.list_entries("").unwrap_err(),
        d.write("index.json", "three").unwrap_err(),
    ] {
        assert_eq!(
            reason(&err),
            Some(Reason::Provider("duplicate_name")),
            "{err}"
        );
        assert!(
            err.to_string().contains("2 items named `index.json`"),
            "{err}"
        );
    }
    assert_eq!(h.fake.count("", "index.json"), 2, "nothing was changed");
}

#[test]
fn moves_deletes_folders_and_existence() {
    let h = Harness::new();
    h.signed_in();
    let d = h.drive();
    d.write("inbox/a.txt", "a").unwrap();
    d.write("inbox/b.txt", "b").unwrap();
    d.move_to("inbox/a.txt", "filed/2026/a.txt").unwrap();
    assert!(!d.exists("inbox/a.txt").unwrap());
    assert!(d.exists("filed/2026/a.txt").unwrap());
    assert!(d.exists("filed/2026").unwrap());
    let err = d
        .move_no_clobber("inbox/b.txt", "filed/2026/a.txt")
        .unwrap_err();
    assert_eq!(err.exit_code(), 2, "{err}");
    assert_eq!(reason(&err), Some(reason::OCCUPIED));
    assert!(err.to_string().contains("filed/2026/a.txt"), "{err}");
    assert!(d.exists("inbox/b.txt").unwrap());
    assert_eq!(h.fake.content("filed/2026/a.txt").unwrap(), b"a");
    let b_id = h.fake.find("inbox/b.txt").unwrap();
    assert!(d.delete_file("inbox/b.txt").unwrap());
    assert!(h.fake.is_trashed(&b_id), "deletes go to the trash");
    assert!(!d.delete_file("inbox/b.txt").unwrap());
    d.mkdir("empty/one").unwrap();
    let mut dirs = d.list_dirs("").unwrap();
    dirs.sort();
    assert_eq!(dirs, vec!["empty", "filed", "inbox"]);
    // A clobbering move replaces the destination, and the old one is in
    // the trash rather than a second file of the name.
    d.write("x.txt", "new").unwrap();
    d.write("y.txt", "old").unwrap();
    d.move_to("x.txt", "y.txt").unwrap();
    assert_eq!(h.fake.count("", "y.txt"), 1);
    assert_eq!(h.fake.content("y.txt").unwrap(), b"new");
}

#[test]
fn a_tree_copy_skips_what_matches_and_keep_refuses_other_bytes() {
    let h = Harness::new();
    h.signed_in();
    let local = h.tmp.path().join("tree");
    std::fs::create_dir_all(local.join("sub")).unwrap();
    std::fs::write(local.join("a.json"), "a").unwrap();
    std::fs::write(local.join("sub/b.json"), "b").unwrap();
    std::fs::write(local.join("sub/c.json"), "c").unwrap();
    let d = h.drive();
    let first = d.put_tree(&local, "copy", Existing::Keep).unwrap();
    assert_eq!((first.uploaded, first.replaced, first.unchanged), (3, 0, 0));
    let again = h.drive().put_tree(&local, "copy", Existing::Keep).unwrap();
    assert_eq!((again.uploaded, again.replaced, again.unchanged), (0, 0, 3));
    std::fs::write(local.join("sub/c.json"), "changed").unwrap();
    let err = h
        .drive()
        .put_tree(&local, "copy", Existing::Keep)
        .unwrap_err();
    assert!(err.to_string().contains("sub/c.json"), "{err}");
    assert_eq!(reason(&err), Some(reason::EXISTING_DIFFERS));
    assert_eq!(h.fake.content("copy/sub/c.json").unwrap(), b"c");
    let replaced = h
        .drive()
        .put_tree(&local, "copy", Existing::Replace)
        .unwrap();
    assert_eq!(
        (replaced.uploaded, replaced.replaced, replaced.unchanged),
        (0, 1, 2)
    );
    assert_eq!(h.fake.count("copy/sub", "c.json"), 1);
    let hashes = h.drive().hashes("copy").unwrap();
    assert_eq!(hashes.len(), 3);
    let back = h.tmp.path().join("back");
    assert_eq!(h.drive().fetch_tree("copy", &back).unwrap(), 3);
    assert_eq!(
        std::fs::read_to_string(back.join("sub/c.json")).unwrap(),
        "changed"
    );
    assert_eq!(
        h.drive().fetch_tree("copy", &back).unwrap(),
        0,
        "matching md5 skipped"
    );
}

#[test]
fn rate_limits_and_server_errors_are_retried() {
    let h = Harness::new();
    h.signed_in();
    let d = h.drive();
    d.write("a.txt", "a").unwrap();
    h.fake.throttle_next("GET /drive/v3/files", 1, 2);
    h.fake.fail_next(
        "GET /drive/v3/files",
        403,
        "userRateLimitExceeded",
        1,
        When::Before,
    );
    h.fake
        .fail_next("GET /drive/v3/files", 503, "backendError", 1, When::Before);
    assert_eq!(h.drive().cat("a.txt").unwrap().as_deref(), Some("a"));
    // A 403 that is not a rate limit is not retried.
    h.fake.fail_next(
        "GET /drive/v3/files",
        403,
        "insufficientPermissions",
        1,
        When::Before,
    );
    let err = h.drive().cat("a.txt").unwrap_err();
    assert_eq!(err.exit_code(), 3, "{err}");
}

#[test]
fn a_create_whose_answer_was_lost_is_not_made_twice() {
    let h = Harness::new();
    h.signed_in();
    let d = h.drive();
    d.mkdir("docs").unwrap();
    // The upload takes effect, then the answer is a 503.
    h.fake.fail_next(
        "POST /upload/drive/v3/files",
        503,
        "backendError",
        1,
        When::After,
    );
    d.write("docs/new.json", "{}").unwrap();
    assert_eq!(h.fake.count("docs", "new.json"), 1);
    // Same for a folder.
    h.fake
        .fail_next("POST /drive/v3/files", 503, "backendError", 1, When::After);
    d.mkdir("made").unwrap();
    assert_eq!(h.fake.count("", "made"), 1);
}

#[test]
fn a_marked_folder_is_found_by_its_mark_wherever_it_is() {
    let h = Harness::new();
    h.signed_in();
    let cli = h.cli();
    let profile = ProfileName::parse(PROFILE).unwrap();
    let mark = Mark::new("exampleWorkspace", "root").unwrap();
    assert!(cli.marked_folders(&profile, &mark).unwrap().is_empty());

    let made = cli
        .make_marked_folder(&profile, "Example data", &mark)
        .unwrap();
    assert_eq!(made.name, "Example data");
    assert_eq!(made.parents, vec![MY_DRIVE.to_string()]);
    assert_eq!(
        h.fake
            .properties(&made.id)
            .get("exampleWorkspace")
            .map(String::as_str),
        Some("root")
    );

    // An unmarked folder of the same name, one with another value, and a
    // marked file are not it.
    h.fake.add_folder(MY_DRIVE, "Example data");
    let other = h.fake.add_folder(MY_DRIVE, "Other");
    h.fake.set_property(&other, "exampleWorkspace", "inbox");
    let file = h.fake.add_file(MY_DRIVE, "marked.json", b"{}");
    h.fake.set_property(&file, "exampleWorkspace", "root");
    let found = cli.marked_folders(&profile, &mark).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, made.id);

    // Moved and renamed by the owner, it is still found, by the same id.
    let below = h.fake.add_folder(ROOT_ID, "Below");
    h.fake.place(&made.id, &below, "Renamed");
    let found = cli.marked_folders(&profile, &mark).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, made.id);
    assert_eq!(found[0].name, "Renamed");
    assert_eq!(found[0].parents, vec![below.clone()]);
    assert_eq!(
        h.fake.placed(&made.id),
        Some(("Renamed".to_string(), vec![below]))
    );
    // A second marked folder is listed beside it; trashed, it is not.
    let second = h.fake.add_folder(ROOT_ID, "Elsewhere");
    h.fake.set_property(&second, "exampleWorkspace", "root");
    assert_eq!(cli.marked_folders(&profile, &mark).unwrap().len(), 2);
    h.fake.trash(&second);
    assert_eq!(cli.marked_folders(&profile, &mark).unwrap().len(), 1);
}

#[test]
fn a_marked_folder_whose_answer_was_lost_is_not_made_twice() {
    let h = Harness::new();
    h.signed_in();
    let cli = h.cli();
    let profile = ProfileName::parse(PROFILE).unwrap();
    let mark = Mark::new("exampleWorkspace", "root").unwrap();
    h.fake
        .fail_next("POST /drive/v3/files", 503, "backendError", 1, When::After);
    let made = cli
        .make_marked_folder(&profile, "Example data", &mark)
        .unwrap();
    let found = cli.marked_folders(&profile, &mark).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, made.id);
}

#[test]
fn a_marked_folder_create_that_failed_before_it_took_effect_is_tried_again() {
    let h = Harness::new();
    h.signed_in();
    let cli = h.cli();
    let profile = ProfileName::parse(PROFILE).unwrap();
    let mark = Mark::new("exampleWorkspace", "root").unwrap();
    // A marked folder of the same name elsewhere is not taken for the one made.
    let elsewhere = h.fake.add_folder(ROOT_ID, "Example data");
    h.fake.set_property(&elsewhere, "exampleWorkspace", "root");
    h.fake
        .fail_next("POST /drive/v3/files", 503, "backendError", 1, When::Before);
    let made = cli
        .make_marked_folder(&profile, "Example data", &mark)
        .unwrap();
    assert_ne!(made.id, elsewhere);
    assert_eq!(made.parents, vec![MY_DRIVE.to_string()]);
    assert_eq!(cli.marked_folders(&profile, &mark).unwrap().len(), 2);
}

#[test]
fn a_marked_folder_create_that_keeps_failing_gives_up_after_three_tries() {
    let h = Harness::new();
    h.signed_in();
    let cli = h.cli();
    let profile = ProfileName::parse(PROFILE).unwrap();
    let mark = Mark::new("exampleWorkspace", "root").unwrap();
    h.fake
        .fail_next("POST /drive/v3/files", 503, "backendError", 3, When::Before);
    let err = cli
        .make_marked_folder(&profile, "Example data", &mark)
        .unwrap_err();
    assert_eq!(err.exit_code(), 5, "{err}");
    assert!(cli.marked_folders(&profile, &mark).unwrap().is_empty());
}

#[test]
fn marked_folders_need_a_configured_profile_and_a_plain_name() {
    let h = Harness::new();
    let cli = h.cli();
    let mark = Mark::new("exampleWorkspace", "root").unwrap();
    let nobody = ProfileName::parse("nobody").unwrap();
    assert_eq!(
        cli.marked_folders(&nobody, &mark).unwrap_err().exit_code(),
        2
    );
    h.signed_in();
    let profile = ProfileName::parse(PROFILE).unwrap();
    for bad in ["", "  ", "a/b"] {
        let err = h
            .cli()
            .make_marked_folder(&profile, bad, &mark)
            .unwrap_err();
        assert_eq!(err.exit_code(), 2, "{bad:?}");
    }
}

#[test]
fn an_expired_access_token_is_renewed_and_a_revoked_sign_in_names_the_login() {
    let h = Harness::new();
    h.signed_in();
    h.fake.expire_access_token();
    h.fake.clear_requests();
    h.drive().write("a.txt", "a").unwrap();
    assert!(h.fake.requests().iter().any(|l| l == "POST /token"));
    h.fake.expire_access_token();
    h.fake.revoke_refresh_token();
    let err = h.drive().cat("a.txt").unwrap_err();
    assert_eq!(err.exit_code(), 3, "{err}");
    assert!(err
        .remedy()
        .unwrap_or_default()
        .contains("drivetest drive login --profile adult1"));
}

#[test]
fn a_wrong_folder_id_is_not_found_rather_than_an_empty_store() {
    let h = Harness::new();
    h.signed_in();
    let spec = DriveSpec::new(ProfileName::parse(PROFILE).unwrap(), "0BnoSuchFolderAtAll").unwrap();
    let d = h.cli().drive(&spec).unwrap().without_backoff();
    let err = d.list_entries("").unwrap_err();
    assert_eq!(err.exit_code(), 4, "{err}");
    let file = h.fake.add_file(ROOT_ID, "plain.txt", b"x");
    let spec = DriveSpec::new(ProfileName::parse(PROFILE).unwrap(), file).unwrap();
    let err = h.cli().drive(&spec).unwrap().list_entries("").unwrap_err();
    assert!(err.to_string().contains("not a folder"), "{err}");
}

#[test]
fn googles_own_documents_are_left_out_of_listings_and_refused_as_downloads() {
    let h = Harness::new();
    h.signed_in();
    h.fake.add_google_doc(ROOT_ID, "notes");
    h.fake.add_file(ROOT_ID, "real.txt", b"r");
    let d = h.drive();
    let names: Vec<String> = d
        .list_entries("")
        .unwrap()
        .into_iter()
        .map(|e| e.rel)
        .collect();
    assert_eq!(names, vec!["real.txt"]);
    let err = d
        .copy_out("notes", &h.tmp.path().join("notes"))
        .unwrap_err();
    assert_eq!(err.exit_code(), 2, "{err}");
    assert!(err.to_string().contains("export it from Drive"), "{err}");
}

#[test]
fn the_cache_and_the_backend_work_over_drive() {
    let h = Harness::new();
    h.signed_in();
    let cached = CachedRemote::new(
        h.drive(),
        h.tmp.path().join("cache"),
        CachePolicy::default(),
    );
    let b = Backend::CachedDrive(cached);
    b.write_file("state/x.json", "1").unwrap();
    assert_eq!(b.read_file("state/x.json").unwrap().as_deref(), Some("1"));
    assert!(b.ensure_dir("inbox").unwrap());
    assert!(!b.ensure_dir("inbox").unwrap());
    let copy = b.local_copy("state/x.json").unwrap();
    assert_eq!(std::fs::read_to_string(&copy.path).unwrap(), "1");
    assert!(b.display_path("state/x.json").starts_with("gdrive:adult1/"));
    // The read was the cache's and the download Drive's.
    let reads = b.reads().unwrap();
    assert_eq!((reads.cache, reads.remote), (1, 1));
    let direct = Backend::Drive(h.drive());
    assert_eq!(direct.reads(), None);
    assert_eq!(
        direct.list_files_recursive("").unwrap(),
        vec!["state/x.json"]
    );
}

/// The backend a CLI holds answers for the cache behind it: a download
/// counts as Drive's, a failed one counts nothing, and the check before a
/// folder is made is the write's, whichever answers it (Drive, or a fresh
/// copy of a file of that name).
#[test]
fn a_cached_backend_says_what_its_cache_answered() {
    let h = Harness::new();
    h.signed_in();
    let b = Backend::CachedDrive(CachedRemote::new(
        h.drive(),
        h.tmp.path().join("cache"),
        CachePolicy::default(),
    ));
    b.write_file("notes.md", "one").unwrap();
    assert_eq!(b.reads(), Some(Reads::default()), "a write is no read");
    b.read_file("notes.md").unwrap();
    b.local_copy("notes.md").unwrap();
    b.list_files_recursive("").unwrap();
    b.list_entries("").unwrap();
    let reads = b.reads().unwrap();
    assert_eq!((reads.cache, reads.remote), (2, 2));
    assert_eq!(b.local_copy("none.pdf").err().unwrap().exit_code(), 4);
    assert_eq!(b.reads().unwrap(), reads, "a failed download");

    assert!(b.ensure_dir("inbox").unwrap());
    assert!(!b.ensure_dir("inbox").unwrap());
    h.fake.clear_requests();
    assert!(!b.ensure_dir("notes.md").unwrap());
    assert_eq!(
        h.fake.requests(),
        Vec::<String>::new(),
        "a fresh copy proves existence"
    );
    assert_eq!(b.reads().unwrap(), reads);
    assert_eq!(Backend::Mount(h.tmp.path().into()).reads(), None);
}

/// A delete answers the same way through `Backend` as on the store: `true`,
/// then `false` once no file is there, and a `rel` naming no file is
/// refused with exit 2.
#[test]
fn a_delete_goes_through_the_backend() {
    let h = Harness::new();
    h.signed_in();
    let b = Backend::Drive(h.drive());
    b.write_file("inbox/a.pdf", "1").unwrap();
    assert!(b.delete_file("inbox/a.pdf").unwrap());
    assert!(!b.delete_file("inbox/a.pdf").unwrap());
    assert_eq!(b.delete_file("").unwrap_err().exit_code(), 2);
}

#[test]
fn logout_revokes_only_when_asked_and_forget_removes_the_profile() {
    let h = Harness::new();
    h.signed_in();
    let name = ProfileName::parse(PROFILE).unwrap();
    h.cli()
        .run(
            &DriveCommand::Logout(LogoutArgs::default()),
            Some(PROFILE),
            true,
            false,
        )
        .unwrap();
    assert!(h.fake.revoked().is_empty());
    assert!(!h.vault().contains(&token_entry(&name)).unwrap());
    assert!(
        h.profiles().get(&name).unwrap().is_some(),
        "the profile stays"
    );
    h.cli()
        .run(
            &DriveCommand::Login(LoginArgs {
                wait: 1,
                ..LoginArgs::default()
            }),
            Some(PROFILE),
            true,
            false,
        )
        .expect("the stored client signs in again");
    h.cli()
        .run(
            &DriveCommand::Logout(LogoutArgs {
                revoke: true,
                forget: true,
            }),
            Some(PROFILE),
            true,
            false,
        )
        .unwrap();
    assert_eq!(h.fake.revoked().len(), 1);
    assert_eq!(h.profiles().get(&name).unwrap(), None);
    assert!(!h.has_key(), "nothing is left that needs the key");
}

#[test]
fn removing_a_profile_needs_force_when_nobody_can_answer() {
    let h = Harness::new();
    h.signed_in();
    let remove = |force| {
        h.cli().run(
            &DriveCommand::Profiles(ProfilesCommand::Remove { name: None, force }),
            Some(PROFILE),
            true,
            false,
        )
    };
    assert_eq!(remove(false).unwrap_err().exit_code(), 6);
    remove(true).unwrap();
    let name = ProfileName::parse(PROFILE).unwrap();
    assert_eq!(h.profiles().get(&name).unwrap(), None);
    assert!(!h.vault().contains(&token_entry(&name)).unwrap());
}

/// Make the test profile's record in `drive.json` one that does not deserialize.
fn damage_record(h: &Harness) {
    fn record<'a>(v: &'a mut serde_json::Value, name: &str) -> Option<&'a mut serde_json::Value> {
        let map = v.as_object_mut()?;
        if map.contains_key(name) {
            return map.get_mut(name);
        }
        map.values_mut().find_map(|v| record(v, name))
    }
    let file = h.tmp.path().join("drive.json");
    let mut doc: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    record(&mut doc, PROFILE).unwrap()["scopes"] = serde_json::json!(7);
    std::fs::write(&file, doc.to_string()).unwrap();
    let name = ProfileName::parse(PROFILE).unwrap();
    assert!(h.profiles().get(&name).is_err(), "the record is damaged");
}

#[test]
fn a_profile_whose_record_cannot_be_read_can_still_be_removed() {
    let h = Harness::new();
    h.signed_in();
    damage_record(&h);
    run(
        &h,
        DriveCommand::Profiles(ProfilesCommand::Remove {
            name: None,
            force: true,
        }),
        PROFILE,
    )
    .unwrap();
    let name = ProfileName::parse(PROFILE).unwrap();
    assert_eq!(h.profiles().get(&name).unwrap(), None);
    assert!(!h.vault().contains(&token_entry(&name)).unwrap());
    assert!(!h.has_key());
}

#[test]
fn a_profile_whose_record_cannot_be_read_can_still_be_signed_out() {
    let name = ProfileName::parse(PROFILE).unwrap();
    for (revoke, forget) in [(false, false), (true, false), (false, true), (true, true)] {
        let h = Harness::new();
        h.signed_in();
        damage_record(&h);
        run(
            &h,
            DriveCommand::Logout(LogoutArgs { revoke, forget }),
            PROFILE,
        )
        .unwrap_or_else(|e| panic!("revoke {revoke}, forget {forget}: {e}"));
        assert!(!h.vault().contains(&token_entry(&name)).unwrap());
        assert_eq!(h.profiles().load().unwrap().contains(&name), !forget);
    }
}

#[test]
fn importing_another_client_needs_overwrite_and_drops_the_sign_in() {
    let h = Harness::new();
    h.signed_in();
    let other = h.tmp.path().join("other.json");
    let text = std::fs::read_to_string(fixture("desktop-client.json"))
        .unwrap()
        .replace(
            "exampleexampleexampleexample0abc",
            "exampleexampleexampleexample0def",
        );
    std::fs::write(&other, text).unwrap();
    let import = |overwrite| {
        h.cli().run(
            &DriveCommand::Client(ClientCommand::Import {
                file: Some(other.clone()),
                stdin: false,
                from_profile: None,
                from_cli: None,
                cli_profile: None,
                overwrite,
            }),
            Some(PROFILE),
            true,
            false,
        )
    };
    assert_eq!(import(false).unwrap_err().exit_code(), 2);
    import(true).unwrap();
    let name = ProfileName::parse(PROFILE).unwrap();
    assert!(!h.vault().contains(&token_entry(&name)).unwrap());
    let record = h.profiles().get(&name).unwrap().unwrap();
    assert!(record.client_id.unwrap().contains("0def"));
}

#[test]
fn a_client_is_copied_from_another_profile_without_its_sign_in() {
    let h = Harness::new();
    h.signed_in();
    let import = |into: &str, from: &str| {
        h.cli().run(
            &DriveCommand::Client(ClientCommand::Import {
                file: None,
                stdin: false,
                from_profile: Some(from.into()),
                from_cli: None,
                cli_profile: None,
                overwrite: false,
            }),
            Some(into),
            true,
            false,
        )
    };
    import("synthetic", PROFILE).unwrap();
    let from = ProfileName::parse(PROFILE).unwrap();
    let into = ProfileName::parse("synthetic").unwrap();
    let copied = h.profiles().get(&into).unwrap().unwrap();
    let source = h.profiles().get(&from).unwrap().unwrap();
    assert_eq!(copied.client_id, source.client_id);
    assert!(copied.scopes.is_empty());
    assert_eq!(copied.signed_in_at, None);
    assert!(h.vault().contains(&client_entry(&into)).unwrap());
    assert!(!h.vault().contains(&token_entry(&into)).unwrap());
    assert!(
        h.vault().contains(&token_entry(&from)).unwrap(),
        "the source keeps its sign-in"
    );

    let nothing_written = |name: &str| {
        let name = ProfileName::parse(name).unwrap();
        assert_eq!(h.profiles().get(&name).unwrap(), None, "{name}: no record");
        assert!(
            !h.vault().contains(&client_entry(&name)).unwrap(),
            "{name}: no client"
        );
        assert!(
            !h.vault().contains(&token_entry(&name)).unwrap(),
            "{name}: no token"
        );
    };

    assert_eq!(import("second", "nobody").unwrap_err().exit_code(), 2);
    nothing_written("second");

    // A configured profile whose vault holds no client.
    let bare = ProfileName::parse("bare").unwrap();
    h.profiles().put(&bare, &DriveProfile::default()).unwrap();
    let err = import("third", "bare").unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(reason(&err), Some(reason::NO_CLIENT));
    nothing_written("third");

    let before = h.profiles().get(&from).unwrap();
    assert_eq!(import(PROFILE, PROFILE).unwrap_err().exit_code(), 2);
    assert_eq!(
        h.profiles().get(&from).unwrap(),
        before,
        "a self-copy changes nothing"
    );
    assert!(h.vault().contains(&client_entry(&from)).unwrap());
    assert!(h.vault().contains(&token_entry(&from)).unwrap());
}

#[test]
fn from_profile_excludes_a_file_and_stdin() {
    use clap::Parser;
    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        client: ClientCommand,
    }
    let parse = |args: &[&str]| Cli::try_parse_from(args).map(|c| c.client);
    assert!(matches!(
        parse(&["c", "import", "--from-profile", "home"]),
        Ok(ClientCommand::Import {
            from_profile: Some(_),
            file: None,
            stdin: false,
            ..
        })
    ));
    assert!(parse(&["c", "import", "--from-profile", "home", "--file", "x.json"]).is_err());
    assert!(parse(&["c", "import", "--from-profile", "home", "--stdin"]).is_err());
    assert!(parse(&["c", "import"]).is_err());
    assert!(matches!(
        parse(&["c", "import", "--from-cli", "gdrv"]),
        Ok(ClientCommand::Import {
            from_cli: Some(_),
            from_profile: None,
            file: None,
            stdin: false,
            ..
        })
    ));
    assert!(matches!(
        parse(&["c", "import", "--from-cli", "gdrv", "--cli-profile", "home"]),
        Ok(ClientCommand::Import {
            from_cli: Some(_),
            cli_profile: Some(_),
            from_profile: None,
            ..
        })
    ));
    // One flag, one meaning: this CLI's profile, or the other CLI's.
    assert!(parse(&[
        "c",
        "import",
        "--from-cli",
        "gdrv",
        "--from-profile",
        "home"
    ])
    .is_err());
    assert!(parse(&[
        "c",
        "import",
        "--from-profile",
        "home",
        "--cli-profile",
        "x"
    ])
    .is_err());
    assert!(parse(&["c", "import", "--from-cli", "gdrv", "--file", "x.json"]).is_err());
    assert!(parse(&["c", "import", "--from-cli", "gdrv", "--stdin"]).is_err());
}

fn run(h: &Harness, command: DriveCommand, profile: &str) -> Result<(), CliError> {
    h.cli().run(&command, Some(profile), true, false)
}

fn import_from_cli(
    cli: DriveCli,
    into: &str,
    bin: &str,
    from: Option<&str>,
) -> Result<(), CliError> {
    cli.run(
        &DriveCommand::Client(ClientCommand::Import {
            file: None,
            stdin: false,
            from_profile: None,
            from_cli: Some(bin.into()),
            cli_profile: from.map(str::to_string),
            overwrite: false,
        }),
        Some(into),
        true,
        false,
    )
}

/// The key gone from a keychain this process reaches: the error names each
/// command that recovers, in this CLI's words, and following them works.
#[test]
fn a_lost_key_names_the_logouts_and_the_sign_in_that_recover_it() {
    let h = Harness::new();
    h.signed_in();
    h.keys.forget();
    let err = run(&h, DriveCommand::About, PROFILE).unwrap_err();
    assert_eq!(err.exit_code(), 1, "{err}");
    assert_eq!(reason(&err), Some(pk_cli_auth::vault::KEY_UNUSABLE));
    let remedy = err.remedy().unwrap_or_default().to_string();
    for step in [
        "`drivetest drive logout --profile adult1 --forget`",
        "`drivetest drive login --profile adult1 --client-file <PATH>`",
        "`drivetest drive client import --profile adult1 --from-cli <CLI>`",
    ] {
        assert!(remedy.contains(step), "{step} missing: {remedy}");
    }
    run(
        &h,
        DriveCommand::Logout(LogoutArgs {
            revoke: false,
            forget: true,
        }),
        PROFILE,
    )
    .expect("the logout needs no key");
    h.signed_in();
    run(&h, DriveCommand::About, PROFILE).expect("a new key and a new sign-in");
}

/// `auth key` on a lost or a damaged key gives the advice `about` gives.
#[test]
fn auth_key_on_a_lost_key_names_the_commands_about_names() {
    for damaged in [false, true] {
        let h = Harness::new();
        h.signed_in();
        h.sign_in("adult2");
        if damaged {
            let junk = pk_cli_secrets::Secret::new("not a key");
            h.keys.set("vault-key", &junk).unwrap();
        } else {
            h.keys.forget();
        }
        let about = run(&h, DriveCommand::About, PROFILE).unwrap_err();
        let name = ProfileName::parse(PROFILE).unwrap();
        let check = h
            .vault()
            .check_key(&KeyArgs::default())
            .unwrap()
            .map_failure(|e| h.cli().account(&name).in_commands(e));
        let failure = check.failure().expect("the key is unusable");
        assert!(
            failure.remedy().unwrap().contains("logout --profile"),
            "{failure}"
        );
        assert_eq!(check.to_json()["error"], about.to_json()["error"]);
        assert_eq!(failure.exit_code(), about.exit_code());
    }
    // A key that reads is left as it is.
    let h = Harness::new();
    h.signed_in();
    let check = h.vault().check_key(&KeyArgs::default()).unwrap();
    assert!(check.map_failure(|_| unreachable!()).failure().is_none());
}

/// In a vault that also holds a CLI's own profile stored as `drive`, removing
/// that profile leaves the Drive sign-ins working.
#[test]
fn a_cli_s_profile_stored_as_drive_is_removed_without_the_drive_sign_ins() {
    let h = Harness::new();
    h.signed_in();
    let own = pk_cli_secrets::Secret::new("the CLI's");
    h.vault().put("drive/session", &own).unwrap();
    let storage = pk_cli_core::StorageName::parse("drive").unwrap();
    assert_eq!(h.vault().remove_profile(&storage).unwrap().removed, 1);
    assert!(!h.vault().contains("drive/session").unwrap());
    run(&h, DriveCommand::About, PROFILE).expect("still signed in");
}

/// A keychain this process cannot reach (a macOS process left behind by a
/// login session that ended): nothing reads, nothing is removed, and no
/// error advises a logout. Once it answers again, the sign-in is intact.
#[test]
fn an_unreachable_keychain_removes_nothing_and_advises_no_logout() {
    let h = Harness::new();
    h.signed_in();
    let name = ProfileName::parse(PROFILE).unwrap();
    h.keys.cut_off();
    let refused = [
        run(&h, DriveCommand::About, PROFILE),
        run(&h, DriveCommand::Status(StatusArgs::default()), PROFILE),
        run(&h, DriveCommand::Logout(LogoutArgs::default()), PROFILE),
        run(
            &h,
            DriveCommand::Logout(LogoutArgs {
                revoke: false,
                forget: true,
            }),
            PROFILE,
        ),
        run(
            &h,
            DriveCommand::Profiles(ProfilesCommand::Remove {
                name: None,
                force: true,
            }),
            PROFILE,
        ),
    ];
    for err in refused.into_iter().map(Result::unwrap_err) {
        assert_eq!(err.exit_code(), 5, "{err}");
        assert_eq!(reason(&err), Some(Reason::KeychainUnreachable), "{err}");
        let text = err.to_string();
        assert!(!text.contains("logout"), "{text}");
        assert!(!text.contains("vault-key"), "{text}");
    }
    assert!(h.vault().contains(&token_entry(&name)).unwrap());
    assert!(h.vault().contains(&client_entry(&name)).unwrap());
    assert!(
        h.profiles().get(&name).unwrap().is_some(),
        "the record stays"
    );
    h.keys.reconnect();
    run(&h, DriveCommand::About, PROFILE).expect("the sign-in reads again");
}

#[test]
fn a_profile_kept_for_one_account_names_how_to_move_it_to_another() {
    let h = Harness::new();
    h.signed_in();
    run(&h, DriveCommand::Logout(LogoutArgs::default()), PROFILE).unwrap();
    h.fake.sign_in_as("someone-else@example.test");
    let again = |account: Option<&str>| {
        h.login(LoginArgs {
            account: account.map(str::to_string),
            wait: 1,
            ..LoginArgs::default()
        })
    };
    let err = again(None).unwrap_err();
    assert_eq!(err.exit_code(), 3, "{err}");
    let remedy = err.remedy().unwrap_or_default().to_string();
    assert!(
        remedy.contains(
            "`drivetest drive login --profile adult1 --account someone-else@example.test`"
        ),
        "{remedy}"
    );
    let name = ProfileName::parse(PROFILE).unwrap();
    assert!(!h.vault().contains(&token_entry(&name)).unwrap());
    again(Some("someone-else@example.test")).expect("--account moves the profile");
    let record = h.profiles().get(&name).unwrap().unwrap();
    assert_eq!(record.account.as_deref(), Some("someone-else@example.test"));
}

#[test]
fn a_sign_in_that_cannot_see_a_required_folder_stores_nothing() {
    let h = Harness::new();
    let name = ProfileName::parse(PROFILE).unwrap();
    let file = h.fake.add_file(ROOT_ID, "notes.txt", b"x");
    let trashed = h.fake.add_folder(ROOT_ID, "Old");
    h.fake.trash(&trashed);
    for (id, said) in [
        ("1NoSuchFolderAnyoneCanSee000", "cannot see the data root"),
        (trashed.as_str(), "in the trash"),
        (file.as_str(), "a file, not the data root"),
    ] {
        let err = h
            .cli()
            .require_folder(Some(name.clone()), id, "the data root")
            .run(
                &DriveCommand::Login(LoginArgs {
                    client_file: Some(fixture("desktop-client.json")),
                    wait: 1,
                    ..LoginArgs::default()
                }),
                Some(PROFILE),
                true,
                false,
            )
            .unwrap_err();
        assert_eq!(err.exit_code(), 3, "{err}");
        assert_eq!(reason(&err), Some(reason::FOLDER_NOT_VISIBLE), "{err}");
        assert!(err.to_string().contains(said), "{said}: {err}");
        assert!(err.to_string().contains(ACCOUNT), "{err}");
        assert!(
            err.remedy()
                .unwrap_or_default()
                .contains("--account <EMAIL>"),
            "{err}"
        );
        assert!(!h.vault().contains(&token_entry(&name)).unwrap());
        assert_eq!(h.profiles().get(&name).unwrap(), None);
    }
    // A folder required of another profile is not this one's to see.
    let other = ProfileName::parse("other").unwrap();
    h.cli()
        .require_folder(Some(other), "1NoSuchFolderAnyoneCanSee000", "its store")
        .require_folder(None, ROOT_ID, "the data root")
        .run(
            &DriveCommand::Login(LoginArgs {
                client_file: Some(fixture("desktop-client.json")),
                wait: 1,
                ..LoginArgs::default()
            }),
            Some(PROFILE),
            true,
            false,
        )
        .expect("the folder it can see");
    assert!(h.vault().contains(&token_entry(&name)).unwrap());
}

#[test]
fn a_new_profile_without_a_client_names_the_one_another_profile_holds() {
    let h = Harness::new();
    h.signed_in();
    let err = h
        .cli()
        .run(
            &DriveCommand::Login(LoginArgs {
                wait: 1,
                ..LoginArgs::default()
            }),
            Some("second"),
            true,
            false,
        )
        .unwrap_err();
    assert_eq!(err.exit_code(), 2, "{err}");
    assert_eq!(reason(&err), Some(reason::NO_CLIENT));
    let remedy = err.remedy().unwrap_or_default().to_string();
    assert!(
        remedy.contains("`drivetest drive client import --profile second --from-profile adult1`"),
        "{remedy}"
    );
    assert!(remedy.contains("--file <PATH>"), "{remedy}");
    // With no other profile holding one, the import alone is named.
    let lone = Harness::new();
    let err = lone
        .login(LoginArgs {
            wait: 1,
            ..LoginArgs::default()
        })
        .unwrap_err();
    assert!(!err.remedy().unwrap_or_default().contains("--from-profile"));
}

/// At a terminal, a profile with no client is offered the one other
/// profile's, by name: yes signs it in with that client, no stops with the
/// commands that copy it.
#[test]
fn a_person_at_the_terminal_is_offered_the_only_other_client() {
    let h = Harness::new();
    h.signed_in();
    let asked = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let login = |take: bool| {
        let asked = Arc::clone(&asked);
        h.cli()
            .with_answer(move |question| {
                asked.lock().unwrap().push(question.to_string());
                Ok(take)
            })
            .run(
                &DriveCommand::Login(LoginArgs {
                    wait: 1,
                    ..LoginArgs::default()
                }),
                Some("second"),
                true,
                true,
            )
    };
    let second = ProfileName::parse("second").unwrap();

    let err = login(false).unwrap_err();
    assert_eq!(reason(&err), Some(reason::NO_CLIENT), "{err}");
    assert!(
        err.remedy()
            .unwrap_or_default()
            .contains("--from-profile adult1"),
        "{err}"
    );
    assert!(!h.vault().contains(&client_entry(&second)).unwrap());

    login(true).expect("signed in with the other profile's client");
    assert!(h.vault().contains(&client_entry(&second)).unwrap());
    assert!(h.vault().contains(&token_entry(&second)).unwrap());
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(
        asked[0].contains("`second`") && asked[0].contains("`adult1`"),
        "{asked:?}"
    );
}

/// Another family CLI's sign-ins, in a vault and `drive.json` of their own.
struct Elsewhere {
    keys: Arc<MemoryKeys>,
    dir: PathBuf,
}

impl Elsewhere {
    /// `profiles` signed in through the other CLI, against `h`'s fake.
    fn signed_in(h: &Harness, profiles: &[&str]) -> Elsewhere {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = h.tmp.path().join(format!("othercli-{n}"));
        let keys = Arc::new(MemoryKeys::default());
        for profile in profiles {
            DriveCli::new("othercli", "0.0.0", "othercli drive")
                .unwrap()
                .with_vault(Vault::new(Arc::clone(&keys), dir.join("vault")))
                .with_profiles(ProfileStore::at(dir.join("drive.json")))
                .with_lock(dir.join("refresh.lock"))
                .with_endpoints(h.fake.endpoints())
                .with_retry(Retry::IMMEDIATE)
                .default_scopes(&[Scope::File])
                .with_browser(|url| {
                    let url = url.to_string();
                    std::thread::spawn(move || {
                        let _ = reqwest::blocking::get(url);
                    });
                    true
                })
                .run(
                    &DriveCommand::Login(LoginArgs {
                        client_file: Some(fixture("desktop-client.json")),
                        wait: 1,
                        ..LoginArgs::default()
                    }),
                    Some(profile),
                    true,
                    false,
                )
                .expect("the other CLI's sign-in");
        }
        Elsewhere { keys, dir }
    }

    fn cli_on(&self, h: &Harness) -> DriveCli {
        let (keys, dir) = (Arc::clone(&self.keys), self.dir.clone());
        h.cli().with_other_cli(move |bin| {
            assert_eq!(bin, "othercli", "only the CLI named is opened");
            Ok(OtherCli::new(
                Vault::new(Arc::clone(&keys), dir.join("vault")),
                ProfileStore::at(dir.join("drive.json")),
            ))
        })
    }
}

#[test]
fn a_client_is_copied_from_another_family_cli_and_sealed_here() {
    let h = Harness::new();
    let other = Elsewhere::signed_in(&h, &["personal"]);
    let err = import_from_cli(other.cli_on(&h), PROFILE, "othercli", None).unwrap_err();
    assert_eq!(err.exit_code(), 2, "a lone profile is never picked: {err}");
    assert!(err.to_string().contains("--cli-profile <NAME>"), "{err}");
    assert!(err.to_string().contains("personal"), "{err}");
    import_from_cli(other.cli_on(&h), PROFILE, "othercli", Some("personal")).expect("named");
    let name = ProfileName::parse(PROFILE).unwrap();
    assert!(h.vault().contains(&client_entry(&name)).unwrap());
    assert!(
        !h.vault().contains(&token_entry(&name)).unwrap(),
        "no sign-in copied"
    );
    let copied = h.profiles().get(&name).unwrap().unwrap();
    let theirs = ProfileStore::at(other.dir.join("drive.json"))
        .get(&ProfileName::parse("personal").unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(copied.client_id, theirs.client_id);
    h.login(LoginArgs {
        wait: 1,
        ..LoginArgs::default()
    })
    .expect("the copied client signs in");
}

#[test]
fn a_copy_from_another_cli_names_what_it_cannot_choose() {
    let h = Harness::new();
    let name = ProfileName::parse(PROFILE).unwrap();
    let nothing_written = || {
        assert_eq!(h.profiles().get(&name).unwrap(), None);
        assert!(!h.vault().contains(&client_entry(&name)).unwrap());
    };
    let empty = Elsewhere {
        keys: Arc::new(MemoryKeys::default()),
        dir: h.tmp.path().join("nothing-here"),
    };
    let err = import_from_cli(empty.cli_on(&h), PROFILE, "othercli", None).unwrap_err();
    assert_eq!(reason(&err), Some(reason::NO_CLIENT), "{err}");
    nothing_written();

    let two = Elsewhere::signed_in(&h, &["personal", "work"]);
    let err = import_from_cli(two.cli_on(&h), PROFILE, "othercli", None).unwrap_err();
    assert_eq!(err.exit_code(), 2, "{err}");
    assert!(err.to_string().contains("personal, work"), "{err}");
    assert!(err.to_string().contains("--cli-profile <NAME>"), "{err}");
    let err = import_from_cli(two.cli_on(&h), PROFILE, "othercli", Some("nobody")).unwrap_err();
    assert_eq!(reason(&err), Some(reason::NO_CLIENT), "{err}");
    nothing_written();
    import_from_cli(two.cli_on(&h), PROFILE, "othercli", Some("work")).expect("named");

    for bin in ["drivetest", "Other CLI", "", "../x"] {
        let err = import_from_cli(h.cli(), "third", bin, None).unwrap_err();
        assert_eq!(err.exit_code(), 2, "{bin}: {err}");
    }

    // A key the other CLI lost is that CLI's to recover: its error, no copy.
    let lost = Elsewhere::signed_in(&h, &["personal"]);
    lost.keys.forget();
    let err = import_from_cli(lost.cli_on(&h), "fourth", "othercli", Some("personal")).unwrap_err();
    assert_eq!(
        reason(&err),
        Some(pk_cli_auth::vault::KEY_UNUSABLE),
        "{err}"
    );
}

#[test]
fn a_store_folder_is_made_once_and_listed() {
    let h = Harness::new();
    h.signed_in();
    let create = || {
        h.cli().run(
            &DriveCommand::Folder(FolderCommand::Create {
                name: "Records".into(),
            }),
            Some(PROFILE),
            true,
            false,
        )
    };
    create().unwrap();
    create().unwrap();
    let posts = h
        .fake
        .requests()
        .iter()
        .filter(|l| l.starts_with("POST /drive/v3/files"))
        .count();
    assert_eq!(posts, 1, "the second create reuses the first folder");
    h.cli()
        .run(
            &DriveCommand::Folder(FolderCommand::List),
            Some(PROFILE),
            true,
            false,
        )
        .unwrap();
    let bad = h.cli().run(
        &DriveCommand::Folder(FolderCommand::Create { name: "a/b".into() }),
        Some(PROFILE),
        true,
        false,
    );
    assert_eq!(bad.unwrap_err().exit_code(), 2);
}

#[test]
fn an_upload_session_on_another_host_gets_no_bytes_and_no_token() {
    let h = Harness::new();
    h.signed_in();
    h.fake.foreign_upload_sessions();
    let local = h.tmp.path().join("big.bin");
    std::fs::write(&local, vec![7u8; 6 * 1024 * 1024]).unwrap();
    let err = h.drive().copy_in(&local, "big.bin").unwrap_err();
    assert!(err.to_string().contains("another host"), "{err}");
    assert!(!h.fake.requests().iter().any(|l| l.contains("upload_id=")));
}

#[test]
fn a_damaged_upload_or_download_is_an_error_and_a_local_copy_survives_it() {
    let h = Harness::new();
    h.signed_in();
    let d = h.drive();
    h.fake.corrupt_md5_next(1);
    let err = d.write("a.txt", "a").unwrap_err();
    assert!(err.to_string().contains("after the upload"), "{err}");
    d.write("b.txt", "fresh").unwrap();
    let local = h.tmp.path().join("b.txt");
    std::fs::write(&local, "an earlier copy").unwrap();
    // The listing the download checks against reports another md5.
    h.fake.corrupt_md5_next(1);
    let err = h.drive().copy_out("b.txt", &local).unwrap_err();
    assert!(err.to_string().contains("md5"), "{err}");
    assert_eq!(std::fs::read_to_string(&local).unwrap(), "an earlier copy");
    h.drive().copy_out("b.txt", &local).unwrap();
    assert_eq!(std::fs::read_to_string(&local).unwrap(), "fresh");
}

#[test]
fn an_update_in_place_whose_answer_was_lost_is_retried_safely() {
    let h = Harness::new();
    h.signed_in();
    let d = h.drive();
    d.write("a.txt", "one").unwrap();
    h.fake.fail_next(
        "PATCH /upload/drive/v3/files/",
        503,
        "backendError",
        1,
        When::After,
    );
    d.write("a.txt", "two").unwrap();
    assert_eq!(h.fake.content("a.txt").unwrap(), b"two");
    assert_eq!(h.fake.count("", "a.txt"), 1);
}

#[test]
fn a_resumable_piece_that_fails_resumes_and_a_refusal_stops_at_once() {
    let h = Harness::new();
    h.signed_in();
    let local = h.tmp.path().join("big.bin");
    let body: Vec<u8> = (0..(9 * 1024 * 1024)).map(|i| (i % 249) as u8).collect();
    std::fs::write(&local, &body).unwrap();
    // Every retry of the first piece fails: the session is asked what it
    // holds, and the upload goes on from there.
    h.fake
        .fail_next("upload_id=", 503, "backendError", 7, When::Before);
    h.drive().copy_in(&local, "big.bin").unwrap();
    assert_eq!(h.fake.content("big.bin").unwrap(), body);
    // A full Drive is a refusal: no status probe, no further piece.
    h.fake.clear_requests();
    h.fake
        .fail_next("upload_id=", 403, "storageQuotaExceeded", 1, When::Before);
    let err = h.drive().copy_in(&local, "big2.bin").unwrap_err();
    assert_eq!(
        err.reason(),
        Some(Reason::Provider("drive_storage_full")),
        "{err}"
    );
    let puts = h
        .fake
        .requests()
        .iter()
        .filter(|l| l.contains("upload_id="))
        .count();
    assert_eq!(puts, 1);
}

#[test]
fn a_clobbering_move_that_fails_leaves_the_destination() {
    let h = Harness::new();
    h.signed_in();
    let d = h.drive();
    d.write("a.txt", "new").unwrap();
    d.write("b.txt", "old").unwrap();
    // The rename of a.txt fails; the trash of the old b.txt, by its own id,
    // must not have happened first.
    let a = h.fake.find("a.txt").unwrap();
    h.fake.fail_next(
        &format!("PATCH /drive/v3/files/{a}"),
        403,
        "insufficientPermissions",
        1,
        When::Before,
    );
    d.move_to("a.txt", "b.txt").unwrap_err();
    assert_eq!(h.fake.content("b.txt").unwrap(), b"old");
    assert_eq!(h.fake.content("a.txt").unwrap(), b"new");
}

#[test]
fn a_lost_create_never_replaces_another_writers_file() {
    let h = Harness::new();
    h.signed_in();
    let d = h.drive();
    d.mkdir("docs").unwrap();
    let docs = h.fake.find("docs").unwrap();
    h.fake.fail_next_while_another_adds(
        "POST /upload/drive/v3/files",
        503,
        &docs,
        "new.json",
        b"theirs",
    );
    let err = d.write("docs/new.json", "ours").unwrap_err();
    assert_eq!(
        err.reason(),
        Some(Reason::Provider("duplicate_name")),
        "{err}"
    );
    assert_eq!(h.fake.count("docs", "new.json"), 1);
    assert_eq!(h.fake.content("docs/new.json").unwrap(), b"theirs");
}

#[test]
fn a_tree_copy_refuses_to_land_on_a_google_document() {
    let h = Harness::new();
    h.signed_in();
    let local = h.tmp.path().join("tree");
    std::fs::create_dir_all(&local).unwrap();
    std::fs::write(local.join("notes"), "n").unwrap();
    std::fs::write(local.join("a.json"), "a").unwrap();
    h.fake.add_google_doc(ROOT_ID, "notes");
    let err = h
        .drive()
        .put_tree(&local, "", Existing::Replace)
        .unwrap_err();
    assert_eq!(err.exit_code(), 2, "{err}");
    assert_eq!(reason(&err), Some(reason::GOOGLE_DOCUMENT));
    assert_eq!(h.fake.count("", "a.json"), 0, "nothing was uploaded");
}

#[test]
fn a_spec_with_a_path_is_a_store_under_that_folder() {
    let h = Harness::new();
    h.signed_in();
    let base = DriveSpec::new(ProfileName::parse(PROFILE).unwrap(), ROOT_ID).unwrap();
    let inbox = DriveSpec::parse(&format!("{base}/inbox")).unwrap();
    assert_eq!(inbox, base.join("inbox").unwrap());
    // The path must be there: reading and writing are exit 4 naming it,
    // never an empty store or a second folder of the name.
    h.fake.add_folder(ROOT_ID, "Inbox");
    let d = h.cli().drive(&inbox).unwrap().without_backoff();
    let err = d.list_entries("").unwrap_err();
    assert_eq!(err.exit_code(), 4, "{err}");
    assert!(err.to_string().contains("`inbox`"), "{err}");
    let d = h.cli().drive(&inbox).unwrap().without_backoff();
    assert_eq!(d.write("scan.pdf", "s").unwrap_err().exit_code(), 4);
    assert_eq!(h.fake.count("", "inbox"), 0);
    // exists answers false, as for any missing path, so the backend's
    // ensure_dir makes it, below the path too.
    let d = h.cli().drive(&inbox).unwrap().without_backoff();
    assert!(!d.exists("").unwrap());
    assert!(!d.exists("sub").unwrap());
    let backend = Backend::Drive(h.cli().drive(&inbox).unwrap().without_backoff());
    assert!(backend.ensure_dir("sub").unwrap());
    assert!(h.fake.find("inbox/sub").is_some());
    assert!(!backend.ensure_dir("").unwrap());
    let fresh = DriveSpec::parse(&format!("{base}/new")).unwrap();
    let backend = Backend::Drive(h.cli().drive(&fresh).unwrap().without_backoff());
    assert!(backend.ensure_dir("").unwrap());
    assert!(h.fake.find("new").is_some());
    let d = h.cli().drive(&inbox).unwrap().without_backoff();
    assert!(d.exists("").unwrap());
    d.write("scan.pdf", "s").unwrap();
    assert_eq!(h.fake.content("inbox/scan.pdf").unwrap(), b"s");
    assert_eq!(d.list_entries("").unwrap()[0].rel, "scan.pdf");
    assert_eq!(d.hashes("").unwrap()[0].rel, "scan.pdf");
    assert_eq!(d.target("scan.pdf"), format!("{base}/inbox/scan.pdf"));
    d.move_to("scan.pdf", "done/scan.pdf").unwrap();
    assert!(h.fake.find("inbox/done/scan.pdf").is_some());
}

/// A store holding a file, a Google document, a shortcut to a file and two
/// shortcuts to one folder, the targets outside the store (as a file shared
/// from another account is).
fn store_with_shortcuts(h: &Harness) {
    h.fake.add_file(ROOT_ID, "real.txt", b"r");
    h.fake.add_google_doc(ROOT_ID, "notes");
    let year = h.fake.add_folder(ROOT_ID, "reports");
    let shared = h.fake.add_file(MY_DRIVE, "report.pdf", b"shared bytes");
    h.fake.add_shortcut(&year, "shared.pdf", &shared);
    let folder = h.fake.add_folder(MY_DRIVE, "Shared folder");
    h.fake.add_file(&folder, "inside.txt", b"inside");
    h.fake.add_shortcut(ROOT_ID, "shared with me", &folder);
    h.fake.add_shortcut(&year, "again", &folder);
}

fn rels(entries: Vec<pk_cli_drive::FileEntry>) -> Vec<String> {
    entries.into_iter().map(|e| e.rel).collect()
}

#[test]
fn a_whole_listing_shows_documents_and_follows_shortcuts() {
    let h = Harness::new();
    h.signed_in();
    store_with_shortcuts(&h);
    assert_eq!(rels(h.drive().list_entries("").unwrap()), vec!["real.txt"]);

    let d = h.drive().listing(Listing::Whole);
    let entries = d.list_entries("").unwrap();
    assert_eq!(
        rels(entries.clone()),
        vec![
            "notes",
            "real.txt",
            "reports/again/inside.txt",
            "reports/shared.pdf",
            "shared with me/inside.txt"
        ]
    );
    let at = |rel: &str| entries.iter().find(|e| e.rel == rel).unwrap().clone();
    let shared = at("reports/shared.pdf");
    assert_eq!(
        shared.md5.as_deref(),
        Some(md5_hex(b"shared bytes").as_str())
    );
    assert_eq!(shared.size, Some(12));
    assert!(shared.modified.is_some());
    let notes = at("notes");
    assert_eq!((notes.md5, notes.size), (None, None));
    assert!(notes.modified.is_some());

    // What is listed can be read, in this value or a fresh one.
    let fresh = h.drive().listing(Listing::Whole);
    for d in [&d, &fresh] {
        assert_eq!(
            d.cat("reports/shared.pdf").unwrap().as_deref(),
            Some("shared bytes")
        );
        assert_eq!(
            d.cat("shared with me/inside.txt").unwrap().as_deref(),
            Some("inside")
        );
        assert!(d.exists("reports/shared.pdf").unwrap());
        assert!(d.exists("shared with me").unwrap());
    }
    assert_eq!(
        fresh.md5("reports/again/inside.txt").unwrap(),
        Some(md5_hex(b"inside"))
    );
    let out = h.tmp.path().join("shared.pdf");
    fresh.copy_out("reports/shared.pdf", &out).unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), b"shared bytes");
    assert_eq!(
        rels(fresh.list_here("reports").unwrap()),
        vec!["shared.pdf"]
    );
    assert_eq!(
        rels(fresh.list_here("").unwrap()),
        vec!["notes", "real.txt"]
    );
    assert_eq!(fresh.list_dirs("reports").unwrap(), vec!["again"]);
    assert_eq!(
        fresh.list_dirs("").unwrap(),
        vec!["reports", "shared with me"]
    );
    let hashed: Vec<String> = fresh
        .hashes("")
        .unwrap()
        .into_iter()
        .map(|h| h.rel)
        .collect();
    assert_eq!(
        hashed,
        vec![
            "real.txt",
            "reports/again/inside.txt",
            "reports/shared.pdf",
            "shared with me/inside.txt"
        ]
    );
    let err = fresh
        .copy_out("notes", &h.tmp.path().join("notes"))
        .unwrap_err();
    assert_eq!(err.exit_code(), 2, "{err}");
    assert!(err.to_string().contains("export it from Drive"), "{err}");
}

#[test]
fn writes_moves_and_deletes_do_not_go_through_shortcuts() {
    let h = Harness::new();
    h.signed_in();
    store_with_shortcuts(&h);
    let d = h.drive().listing(Listing::Whole);
    let refused = |r: Result<(), CliError>| {
        let err = r.unwrap_err();
        assert_eq!(err.exit_code(), 2, "{err}");
        assert_eq!(reason(&err), Some(Reason::Provider("shortcut")), "{err}");
    };
    refused(d.write("reports/shared.pdf", "x"));
    refused(d.write("shared with me/new.txt", "x"));
    refused(d.write("reports/again/inside.txt", "x"));
    refused(d.move_to("reports/shared.pdf", "moved.pdf"));
    refused(d.move_to("real.txt", "reports/shared.pdf"));
    refused(d.move_no_clobber("real.txt", "shared with me/real.txt"));
    refused(d.delete_file("reports/shared.pdf").map(|_| ()));
    refused(d.mkdir("shared with me/sub"));
    let local = h.tmp.path().join("tree");
    std::fs::create_dir_all(local.join("shared with me")).unwrap();
    std::fs::write(local.join("shared with me/new.txt"), "n").unwrap();
    std::fs::write(local.join("a.txt"), "a").unwrap();
    refused(d.put_tree(&local, "", Existing::Replace).map(|_| ()));
    assert_eq!(h.fake.count("", "a.txt"), 0, "nothing was uploaded");

    // Nothing reached a target, and the store's own files still take writes.
    assert_eq!(
        d.cat("reports/shared.pdf").unwrap().as_deref(),
        Some("shared bytes")
    );
    assert_eq!(
        d.cat("shared with me/inside.txt").unwrap().as_deref(),
        Some("inside")
    );
    assert_eq!(h.fake.count("reports", "shared.pdf"), 1);
    d.write("real.txt", "new").unwrap();
    d.write("reports/own.txt", "own").unwrap();
    assert_eq!(h.fake.content("reports/own.txt").unwrap(), b"own");
}

#[test]
fn a_shortcut_whose_target_is_gone_stops_a_whole_listing() {
    let h = Harness::new();
    h.signed_in();
    h.fake.add_file(ROOT_ID, "real.txt", b"r");
    let target = h.fake.add_file(MY_DRIVE, "gone.pdf", b"g");
    let shortcut = h.fake.add_shortcut(ROOT_ID, "gone.pdf", &target);
    h.fake.trash(&target);
    let err = h
        .drive()
        .listing(Listing::Whole)
        .list_entries("")
        .unwrap_err();
    assert_eq!(
        reason(&err),
        Some(Reason::Provider("shortcut_target_missing")),
        "{err}"
    );
    assert!(
        err.to_string().contains(&shortcut),
        "names the shortcut: {err}"
    );
    // The default listing does not look at shortcuts.
    assert_eq!(rels(h.drive().list_entries("").unwrap()), vec!["real.txt"]);
}

#[test]
fn a_shortcut_to_a_folder_above_it_is_an_error_not_an_endless_listing() {
    let h = Harness::new();
    h.signed_in();
    let sub = h.fake.add_folder(ROOT_ID, "sub");
    h.fake.add_file(&sub, "x.txt", b"x");
    h.fake.add_shortcut(&sub, "back to the top", ROOT_ID);
    let err = h
        .drive()
        .listing(Listing::Whole)
        .list_entries("")
        .unwrap_err();
    assert_eq!(
        reason(&err),
        Some(Reason::Provider("shortcut_loop")),
        "{err}"
    );
    assert_eq!(rels(h.drive().list_entries("").unwrap()), vec!["sub/x.txt"]);
}

#[test]
fn a_shortcut_named_like_a_file_beside_it_is_two_items_of_one_name() {
    let h = Harness::new();
    h.signed_in();
    h.fake.add_file(ROOT_ID, "a.pdf", b"mine");
    let other = h.fake.add_file(MY_DRIVE, "a.pdf", b"theirs");
    h.fake.add_shortcut(ROOT_ID, "a.pdf", &other);
    let d = h.drive().listing(Listing::Whole);
    for err in [
        d.list_entries("").unwrap_err(),
        d.cat("a.pdf").unwrap_err(),
        d.write("a.pdf", "x").unwrap_err(),
    ] {
        assert_eq!(
            reason(&err),
            Some(Reason::Provider("duplicate_name")),
            "{err}"
        );
    }
    assert_eq!(h.drive().cat("a.pdf").unwrap().as_deref(), Some("mine"));
}

#[test]
fn drive_clis_sharing_one_vault_read_its_key_once() {
    let h = Harness::new();
    h.signed_in();
    h.fake.add_file(ROOT_ID, "a.txt", b"a");
    let keys = Arc::new(MemoryKeys::default());
    let dir = h.tmp.path().join("shared-vault");
    // The sign-in's entries, sealed under a key in `keys` by another run.
    let writer = Vault::new(Arc::clone(&keys), &dir);
    for name in [
        token_entry(&ProfileName::parse(PROFILE).unwrap()),
        pk_cli_drive::google::client_entry(&ProfileName::parse(PROFILE).unwrap()),
    ] {
        let secret = h.vault().get(&name).unwrap().expect("signed in");
        writer.put(&name, &secret).unwrap();
    }
    let spec = DriveSpec::new(ProfileName::parse(PROFILE).unwrap(), ROOT_ID).unwrap();
    let shared = Arc::new(Vault::new(Arc::clone(&keys), &dir));
    let before = keys.reads();
    for _ in 0..3 {
        let cli = h.cli().with_vault(Arc::clone(&shared));
        let d = cli.drive(&spec).unwrap().without_backoff();
        assert_eq!(d.cat("a.txt").unwrap().as_deref(), Some("a"));
    }
    assert_eq!(keys.reads() - before, 1, "one key read for three sign-ins");
    // A vault per DriveCli reads it every time.
    let fresh_reads = keys.reads();
    for _ in 0..2 {
        let cli = h.cli().with_vault(Vault::new(Arc::clone(&keys), &dir));
        cli.drive(&spec)
            .unwrap()
            .without_backoff()
            .cat("a.txt")
            .unwrap();
    }
    assert_eq!(keys.reads() - fresh_reads, 2);
}

#[test]
fn duplicates_lists_every_shared_name_with_its_ids_and_walks_past_each() {
    let h = Harness::new();
    h.signed_in();
    let a1 = h.fake.add_file(ROOT_ID, "index.json", b"one");
    let a2 = h.fake.add_file(ROOT_ID, "index.json", b"two");
    // Two folders of one name; each is walked, and a clash inside the
    // second is found too.
    let y1 = h.fake.add_folder(ROOT_ID, "2024");
    let y2 = h.fake.add_folder(ROOT_ID, "2024");
    h.fake.add_file(&y1, "w2.pdf", b"a");
    let b1 = h.fake.add_file(&y2, "w2.pdf", b"b");
    let b2 = h.fake.add_file(&y2, "w2.pdf", b"c");
    // A file and a folder of one name read as two items, not a clash.
    h.fake.add_folder(ROOT_ID, "notes");
    h.fake.add_file(ROOT_ID, "notes", b"x");
    // A file in two folders is in each: it clashes in the first only.
    let shared = h.fake.add_file(&y1, "1099.pdf", b"s");
    h.fake.add_parent(&shared, &y2);
    let y1_own = h.fake.add_file(&y1, "1099.pdf", b"t");
    let d = h.drive();
    let found = d.duplicates("").unwrap();
    let sorted = |mut v: Vec<String>| {
        v.sort();
        v
    };
    let want = vec![
        Duplicate {
            dir: "".into(),
            dir_id: ROOT_ID.into(),
            name: "2024".into(),
            folders: true,
            ids: sorted(vec![y1.clone(), y2.clone()]),
        },
        Duplicate {
            dir: "".into(),
            dir_id: ROOT_ID.into(),
            name: "index.json".into(),
            folders: false,
            ids: sorted(vec![a1, a2]),
        },
        Duplicate {
            dir: "2024".into(),
            dir_id: y1.clone(),
            name: "1099.pdf".into(),
            folders: false,
            ids: sorted(vec![shared.clone(), y1_own]),
        },
        Duplicate {
            dir: "2024".into(),
            dir_id: y2.clone(),
            name: "w2.pdf".into(),
            folders: false,
            ids: sorted(vec![b1, b2]),
        },
    ];
    assert_eq!(found, want);
    assert!(d.duplicates("missing").unwrap().is_empty());
    // The listing still stops at the first, as before.
    assert_eq!(
        reason(&d.list_entries("").unwrap_err()),
        Some(Reason::Provider("duplicate_name"))
    );
}

#[test]
fn a_whole_listings_duplicates_count_shortcuts_and_walk_their_folders_once() {
    let h = Harness::new();
    h.signed_in();
    let elsewhere = h.fake.add_folder(MY_DRIVE, "shared");
    h.fake.add_file(&elsewhere, "k1.pdf", b"one");
    h.fake.add_file(&elsewhere, "k1.pdf", b"two");
    h.fake.add_shortcut(ROOT_ID, "shared", &elsewhere);
    h.fake.add_shortcut(ROOT_ID, "again", &elsewhere);
    let mine = h.fake.add_file(ROOT_ID, "a.pdf", b"mine");
    let theirs = h.fake.add_file(MY_DRIVE, "a.pdf", b"theirs");
    let cut = h.fake.add_shortcut(ROOT_ID, "a.pdf", &theirs);
    // The default listing skips shortcuts: nothing clashes.
    assert!(h.drive().duplicates("").unwrap().is_empty());
    let found = h.drive().listing(Listing::Whole).duplicates("").unwrap();
    let names: Vec<(String, String, usize)> = found
        .iter()
        .map(|d| (d.dir.clone(), d.name.clone(), d.ids.len()))
        .collect();
    // The shared folder is walked once, under the first path that reaches it.
    assert_eq!(names.len(), 2, "{found:?}");
    assert_eq!(names[0], ("".into(), "a.pdf".into(), 2));
    assert_eq!(names[1].1, "k1.pdf");
    let mut ids = vec![mine, cut];
    ids.sort();
    assert_eq!(found[0].ids, ids);
}

#[test]
fn login_args_default_is_login_with_no_flags() {
    use clap::Parser;
    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        login: LoginArgs,
    }
    let parsed = Cli::parse_from(["login"]).login;
    let default = LoginArgs::default();
    assert_eq!(default.wait, parsed.wait);
    assert_eq!(default.wait, 5);
    assert_eq!(default.no_browser, parsed.no_browser);
    assert_eq!(default.client_stdin, parsed.client_stdin);
    assert_eq!(default.client_file, parsed.client_file);
    assert_eq!(default.account, parsed.account);
    assert_eq!(default.scopes, parsed.scopes);
}

/// The ids of the untrashed items named `name` at the top of My Drive.
fn in_my_drive(h: &Harness, name: &str) -> Vec<String> {
    h.fake.children(MY_DRIVE, name)
}

#[test]
fn root_names_my_drive_for_every_operation() {
    let h = Harness::new();
    h.signed_in();
    h.fake.add_file(MY_DRIVE, "top.txt", b"top");
    let spec = DriveSpec::parse(&format!("gdrive:{PROFILE}/root")).unwrap();
    assert_eq!(spec.folder(), "root");
    assert_eq!(spec.to_string(), format!("gdrive:{PROFILE}/root"));
    let d = h.cli().drive(&spec).unwrap().without_backoff();
    assert!(d.exists("").unwrap());
    assert!(d.exists("top.txt").unwrap());
    // The fake's store folder is a folder at the top of My Drive.
    assert!(d.exists("Store").unwrap());
    d.write("scratch/a.txt", "a").unwrap();
    assert_eq!(in_my_drive(&h, "scratch").len(), 1, "made in My Drive");
    assert_eq!(
        rels(d.list_entries("").unwrap()),
        vec!["scratch/a.txt", "top.txt"]
    );
    assert_eq!(d.list_dirs("").unwrap(), vec!["Store", "scratch"]);
    assert_eq!(rels(d.list_here("").unwrap()), vec!["top.txt"]);
    assert_eq!(d.cat("top.txt").unwrap().as_deref(), Some("top"));
    assert_eq!(d.md5("top.txt").unwrap(), Some(md5_hex(b"top")));
    let hashed: Vec<String> = d.hashes("").unwrap().into_iter().map(|h| h.rel).collect();
    assert_eq!(hashed, vec!["scratch/a.txt", "top.txt"]);
    // A move into and out of My Drive's top level, then a delete there.
    d.move_no_clobber("scratch/a.txt", "a.txt").unwrap();
    assert_eq!(in_my_drive(&h, "a.txt").len(), 1);
    d.move_no_clobber("a.txt", "scratch/a.txt").unwrap();
    assert!(in_my_drive(&h, "a.txt").is_empty());
    // Trees both ways.
    let local = h.tmp.path().join("up");
    std::fs::create_dir_all(local.join("deep")).unwrap();
    std::fs::write(local.join("deep/b.txt"), b"b").unwrap();
    let copied = d.put_tree(&local, "scratch", Existing::Keep).unwrap();
    assert_eq!(copied.uploaded, 1);
    let again = h
        .drive_at(&spec)
        .put_tree(&local, "scratch", Existing::Keep)
        .unwrap();
    assert_eq!((again.uploaded, again.unchanged), (0, 1));
    let down = h.tmp.path().join("down");
    assert_eq!(d.fetch_tree("scratch", &down).unwrap(), 2);
    assert_eq!(std::fs::read(down.join("deep/b.txt")).unwrap(), b"b");
    // Duplicates at the top of My Drive name My Drive's own id.
    let second = h.fake.add_file(MY_DRIVE, "top.txt", b"other");
    let found = h.drive_at(&spec).duplicates("").unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].dir, "");
    assert_eq!(found[0].dir_id, MY_DRIVE);
    assert!(found[0].ids.contains(&second));
    assert!(h.drive_at(&spec).delete_file("scratch/a.txt").unwrap());
    // A store at a path under My Drive.
    let sub = DriveSpec::parse(&format!("gdrive:{PROFILE}/root/scratch")).unwrap();
    assert_eq!(
        rels(h.drive_at(&sub).list_entries("").unwrap()),
        vec!["deep/b.txt"]
    );
    let store = DriveSpec::parse(&format!("gdrive:{PROFILE}/root/Store")).unwrap();
    h.drive_at(&store).write("x.txt", "x").unwrap();
    assert_eq!(h.fake.content("x.txt").unwrap(), b"x");
}

#[test]
fn a_tree_download_refuses_names_that_leave_the_folder_or_land_twice() {
    let h = Harness::new();
    h.signed_in();
    let shared = h.fake.add_folder(ROOT_ID, "shared");
    h.fake.add_file(&shared, "fine.txt", b"fine");
    let down = h.tmp.path().join("down");
    for name in ["..", "/escaped.txt"] {
        let id = h.fake.add_file(&shared, name, b"theirs");
        let err = h.drive().fetch_tree("shared", &down).unwrap_err();
        assert_eq!(reason(&err), Some(reason::UNSAFE_NAME), "{name}: {err}");
        assert!(!down.exists(), "{name}: nothing was written");
        h.fake.trash(&id);
    }
    // A name holding `/` that spells a path another item already takes,
    // and two names that differ only in case.
    let sub = h.fake.add_folder(&shared, "a");
    h.fake.add_file(&sub, "b.txt", b"one");
    let slash = h.fake.add_file(&shared, "a/b.txt", b"two");
    let err = h.drive().fetch_tree("shared", &down).unwrap_err();
    assert_eq!(reason(&err), Some(reason::UNSAFE_NAME), "{err}");
    h.fake.trash(&slash);
    let upper = h.fake.add_file(&shared, "FINE.txt", b"other");
    let err = h.drive().fetch_tree("shared", &down).unwrap_err();
    assert_eq!(reason(&err), Some(reason::UNSAFE_NAME), "{err}");
    assert!(!down.exists());
    h.fake.trash(&upper);
    // A file named like the folder another file lands in.
    let file_a = h.fake.add_file(&shared, "A", b"in the way");
    let err = h.drive().fetch_tree("shared", &down).unwrap_err();
    assert_eq!(reason(&err), Some(reason::UNSAFE_NAME), "{err}");
    assert!(!down.exists());
    h.fake.trash(&file_a);
    // Google's own documents are never written, so their names do not
    // refuse the copy.
    h.fake.add_google_doc(&shared, "..");
    h.fake.add_google_doc(&shared, "Fine.TXT");
    assert_eq!(h.drive().fetch_tree("shared", &down).unwrap(), 2);
    assert_eq!(std::fs::read(down.join("a/b.txt")).unwrap(), b"one");
}

#[test]
fn only_an_empty_folder_is_trashed_and_never_through_a_shortcut() {
    let h = Harness::new();
    h.signed_in();
    let d = h.drive();
    let empty = h.fake.add_folder(ROOT_ID, "empty");
    let full = h.fake.add_folder(ROOT_ID, "full");
    let kept = h.fake.add_file(&full, "kept.txt", b"kept");
    let leftover = h.fake.add_folder(ROOT_ID, "leftover");
    let old = h.fake.add_file(&leftover, "old.txt", b"old");
    h.fake.trash(&old);
    let theirs = h.fake.add_folder(MY_DRIVE, "Theirs");
    let inner = h.fake.add_folder(&theirs, "inner");
    h.fake.add_shortcut(ROOT_ID, "linked", &theirs);
    h.fake.add_file(ROOT_ID, "plain.txt", b"p");

    assert!(d.trash_empty_folder("empty").unwrap());
    assert!(h.fake.is_trashed(&empty));
    assert!(!d.exists("empty").unwrap());
    // What is already in the trash does not count.
    assert!(d.trash_empty_folder("leftover").unwrap());
    assert!(h.fake.is_trashed(&leftover));

    let e = d.trash_empty_folder("full").unwrap_err();
    assert_eq!((e.exit_code(), reason(&e)), (2, Some(reason::NOT_EMPTY)));
    assert!(!h.fake.is_trashed(&full) && !h.fake.is_trashed(&kept));

    // A shortcut is refused under either listing. Under the whole listing
    // a path through one is refused too; under the bytes listing it is not
    // there at all.
    let whole = h.drive().listing(Listing::Whole);
    for through in ["linked", "linked/inner"] {
        let e = whole.trash_empty_folder(through).unwrap_err();
        assert_eq!(
            (e.exit_code(), reason(&e)),
            (2, Some(reason::SHORTCUT)),
            "{through}"
        );
    }
    let e = d.trash_empty_folder("linked").unwrap_err();
    assert_eq!(reason(&e), Some(reason::SHORTCUT));
    assert!(!d.trash_empty_folder("linked/inner").unwrap());
    assert!(!h.fake.is_trashed(&theirs) && !h.fake.is_trashed(&inner));

    assert!(!d.trash_empty_folder("missing").unwrap());
    assert!(
        !d.trash_empty_folder("plain.txt").unwrap(),
        "a file is no folder"
    );
    assert_eq!(d.trash_empty_folder("").unwrap_err().exit_code(), 2);

    let top = h.fake.add_folder(MY_DRIVE, "top-empty");
    let at_root = h.drive_at(&DriveSpec::parse(&format!("gdrive:{PROFILE}/root")).unwrap());
    assert!(at_root.trash_empty_folder("top-empty").unwrap());
    assert!(h.fake.is_trashed(&top));
}

#[test]
fn a_listing_shows_every_item_with_its_id_even_one_that_shares_a_name() {
    use ItemKind::{Document, File, Folder};
    let h = Harness::new();
    h.signed_in();
    let f = &h.fake;
    let one = f.add_file(ROOT_ID, "same.pdf", b"one");
    let two = f.add_file(ROOT_ID, "same.pdf", b"two");
    let dir1 = f.add_folder(ROOT_ID, "dir");
    let dir2 = f.add_folder(ROOT_ID, "dir");
    let x1 = f.add_file(&dir1, "x.txt", b"x1");
    let x2 = f.add_file(&dir2, "x.txt", b"x2");
    let doc = f.add_google_doc(ROOT_ID, "notes");
    let target = f.add_file(MY_DRIVE, "elsewhere.pdf", b"%PDF");
    f.add_shortcut(ROOT_ID, "link.pdf", &target);
    // A shortcut back up to the listed folder: listed, not walked again.
    f.add_shortcut(&dir1, "up", ROOT_ID);
    let old = f.add_file(&dir2, "old.txt", b"old");
    f.trash(&old);

    let whole = h.drive().listing(Listing::Whole);
    // The strict reads refuse the shared name; the listing shows both.
    let e = whole.list_here("").unwrap_err();
    assert_eq!(reason(&e), Some(reason::DUPLICATE_NAME));

    // The listing's own order: by path, then id.
    let sorted = |mut v: Vec<(String, String, ItemKind)>| {
        v.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        v
    };
    let rows = |items: &[pk_cli_drive::google::ListedItem]| {
        items
            .iter()
            .map(|i| (i.rel.clone(), i.id.clone(), i.kind))
            .collect::<Vec<_>>()
    };
    let row = |rel: &str, id: &str, kind| (rel.to_string(), id.to_string(), kind);

    let here = whole.list_items("", false).unwrap();
    assert_eq!(
        rows(&here),
        sorted(vec![
            row("dir", &dir1, Folder),
            row("dir", &dir2, Folder),
            row("link.pdf", &target, File),
            row("notes", &doc, Document),
            row("same.pdf", &one, File),
            row("same.pdf", &two, File),
        ])
    );
    let link = here.iter().find(|i| i.rel == "link.pdf").unwrap();
    assert!(link.via_shortcut);
    assert_eq!(link.size, Some(4));
    let first = here.iter().find(|i| i.id == one).unwrap();
    assert_eq!(
        first.md5.as_deref(),
        Some("f97c5d29941bfb1b2fdab0874906ab82")
    );
    assert!(here.iter().find(|i| i.id == doc).unwrap().md5.is_none());

    let deep = whole.list_items("", true).unwrap();
    assert_eq!(
        rows(&deep),
        sorted(vec![
            row("dir", &dir1, Folder),
            row("dir", &dir2, Folder),
            row("dir/up", ROOT_ID, Folder),
            row("dir/x.txt", &x1, File),
            row("dir/x.txt", &x2, File),
            row("link.pdf", &target, File),
            row("notes", &doc, Document),
            row("same.pdf", &one, File),
            row("same.pdf", &two, File),
        ])
    );

    // The bytes listing: no documents, no shortcuts.
    let bytes = h.drive().list_items("", true).unwrap();
    assert_eq!(
        rows(&bytes),
        sorted(vec![
            row("dir", &dir1, Folder),
            row("dir", &dir2, Folder),
            row("dir/x.txt", &x1, File),
            row("dir/x.txt", &x2, File),
            row("same.pdf", &one, File),
            row("same.pdf", &two, File),
        ])
    );
    assert!(whole.list_items("nothing", true).unwrap().is_empty());
}

#[test]
fn a_drive_can_be_shared_between_threads() {
    fn shared<T: Send + Sync>() {}
    shared::<Drive>();
}

/// The requests that list files (`files.list`), as against reading one.
fn listings(log: &[String]) -> usize {
    log.iter()
        .filter(|l| l.starts_with("GET /drive/v3/files?"))
        .count()
}

fn downloads(log: &[String]) -> usize {
    log.iter().filter(|l| l.contains("alt=media")).count()
}

#[test]
fn many_files_are_found_in_one_listing_and_read_side_by_side_each_with_its_own_answer() {
    let h = Harness::new();
    h.signed_in();
    let f = &h.fake;
    let caps = f.add_folder(ROOT_ID, "caps");
    let mut want: Vec<(String, Vec<u8>)> = Vec::new();
    for i in 0..300 {
        let name = format!("c{i:03}.json");
        let bytes = format!("{{\"capture\": {i}}}").into_bytes();
        f.add_file(&caps, &name, &bytes);
        want.push((format!("caps/{name}"), bytes));
    }
    f.add_file(ROOT_ID, "a.txt", b"alpha");
    f.add_file(ROOT_ID, "twin.txt", b"one");
    f.add_file(ROOT_ID, "twin.txt", b"two");
    f.add_file(ROOT_ID, "torn.json", b"caf\xe9");
    let bad = f.add_file(&caps, "bad.bin", b"damaged on the way");
    f.add_google_doc(&caps, "plan");
    f.damage_next_download(&bad);

    let mut rels: Vec<String> = want.iter().map(|(r, _)| r.clone()).collect();
    rels.extend(
        [
            "a.txt",
            "caps/nope.txt",
            "nofolder/x.txt",
            "twin.txt",
            "torn.json",
            "caps/bad.bin",
            "caps/plan",
            "a.txt",
            "../escape.txt",
        ]
        .map(String::from),
    );
    f.latency(std::time::Duration::from_millis(5));
    f.clear_requests();
    let got = h.drive().cat_many(&rels);
    let log = f.requests();

    assert_eq!(got.len(), rels.len());
    for ((rel, _), asked) in got.iter().zip(&rels) {
        assert_eq!(rel, asked, "answers come in the order asked");
    }
    for (i, (rel, bytes)) in want.iter().enumerate() {
        assert_eq!(&got[i].0, rel);
        assert_eq!(
            got[i].1.as_ref().unwrap().as_deref(),
            Some(&bytes[..]),
            "{rel}"
        );
    }
    let tail = |name: &str| {
        got[300..]
            .iter()
            .find(|(r, _)| r == name)
            .map(|(_, a)| a.clone())
            .unwrap()
    };
    assert_eq!(tail("a.txt").unwrap().as_deref(), Some(&b"alpha"[..]));
    assert_eq!(got[300].1, got[307].1, "a path asked twice has one answer");
    assert_eq!(tail("caps/nope.txt").unwrap(), None);
    assert_eq!(tail("nofolder/x.txt").unwrap(), None);
    let twin = tail("twin.txt").unwrap_err();
    assert_eq!(reason(&twin), Some(reason::DUPLICATE_NAME), "{twin}");
    assert_eq!(
        tail("torn.json").unwrap().as_deref(),
        Some(&b"caf\xe9"[..]),
        "bytes that are not UTF-8 come back as they are"
    );
    let damaged = tail("caps/bad.bin").unwrap_err();
    assert!(damaged.to_string().contains("md5"), "{damaged}");
    assert_eq!(tail("caps/plan").unwrap_err().exit_code(), 2);
    assert_eq!(tail("../escape.txt").unwrap_err().exit_code(), 2);

    // Looking the paths up took a handful of listings, not one per file:
    // the store's folder, `caps` and `nofolder` by name, then one query for
    // the files of the two folders that are there.
    assert!(listings(&log) <= 4, "{} listings", listings(&log));
    // 300 captures, a.txt once, torn.json, bad.bin.
    assert_eq!(downloads(&log), 303);
    let peak = f.peak_in_flight();
    assert!((2..=MAX_TRANSFERS).contains(&peak), "peak {peak}");

    // The damaged file reads fine once the damage is gone.
    let again = h.drive().cat_many(&["caps/bad.bin"]);
    assert_eq!(
        again[0].1.as_ref().unwrap().as_deref(),
        Some(&b"damaged on the way"[..])
    );
}

#[test]
fn transfers_one_reads_one_file_at_a_time() {
    let h = Harness::new();
    h.signed_in();
    let rels: Vec<String> = (0..12)
        .map(|i| {
            let name = format!("f{i}.txt");
            h.fake.add_file(ROOT_ID, &name, name.as_bytes());
            name
        })
        .collect();
    h.fake.latency(std::time::Duration::from_millis(5));
    h.fake.clear_requests();
    let got = h.drive().transfers(1).cat_many(&rels);
    assert!(got
        .iter()
        .all(|(r, a)| a.as_ref().unwrap().as_deref() == Some(r.as_bytes())));
    assert_eq!(h.fake.peak_in_flight(), 1);
}

#[test]
fn a_batch_follows_a_shortcut_to_a_file_only_under_the_whole_listing() {
    let h = Harness::new();
    h.signed_in();
    let elsewhere = h.fake.add_folder(MY_DRIVE, "elsewhere");
    let target = h.fake.add_file(&elsewhere, "real.txt", b"through the link");
    h.fake.add_shortcut(ROOT_ID, "link.txt", &target);
    h.fake.add_file(ROOT_ID, "plain.txt", b"plain");
    let rels = ["link.txt", "plain.txt"];
    let bytes = h.drive().cat_many(&rels);
    assert_eq!(
        bytes[0].1.as_ref().unwrap(),
        &None,
        "bytes listing: no shortcuts"
    );
    assert_eq!(bytes[1].1.as_ref().unwrap().as_deref(), Some(&b"plain"[..]));
    let whole = h.drive().listing(Listing::Whole).cat_many(&rels);
    assert_eq!(
        whole[0].1.as_ref().unwrap().as_deref(),
        Some(&b"through the link"[..])
    );

    // Two shortcuts to one folder: the file reads through each.
    let shared = h.fake.add_folder(MY_DRIVE, "shared");
    h.fake.add_file(&shared, "x.txt", b"one file");
    h.fake.add_shortcut(ROOT_ID, "l1", &shared);
    h.fake.add_shortcut(ROOT_ID, "l2", &shared);
    let both = h
        .drive()
        .listing(Listing::Whole)
        .cat_many(&["l1/x.txt", "l2/x.txt"]);
    for (rel, answer) in &both {
        assert_eq!(
            answer.as_ref().unwrap().as_deref(),
            Some(&b"one file"[..]),
            "{rel}"
        );
    }
}

/// A local tree of `dirs` folders (each with a nested one) holding `per`
/// files each, by path, with its bytes.
fn local_tree(root: &Path, dirs: usize, per: usize) -> Vec<(String, Vec<u8>)> {
    let mut files = Vec::new();
    for d in 0..dirs {
        for (sub, n) in [("", per), ("/deep", 2)] {
            let dir = format!("d{d:02}{sub}");
            std::fs::create_dir_all(root.join(&dir)).unwrap();
            for i in 0..n {
                let rel = format!("{dir}/f{i:02}.txt");
                let bytes = format!("{rel} bytes").into_bytes();
                std::fs::write(root.join(&rel), &bytes).unwrap();
                files.push((rel, bytes));
            }
        }
    }
    files
}

#[test]
fn a_large_tree_goes_up_and_down_side_by_side_and_makes_each_folder_once() {
    let h = Harness::new();
    h.signed_in();
    let local = h.tmp.path().join("up");
    // 20 folders of 13 files, each with a nested folder of 2: 300 files.
    let files = local_tree(&local, 20, 13);
    assert_eq!(files.len(), 300);
    h.fake.latency(std::time::Duration::from_millis(2));
    h.fake.clear_requests();
    let up = h
        .drive()
        .put_tree(&local, "move/inbox", Existing::Keep)
        .unwrap();
    assert_eq!((up.uploaded, up.replaced, up.unchanged), (300, 0, 0));
    assert_eq!(
        up.bytes,
        files.iter().map(|(_, b)| b.len() as u64).sum::<u64>()
    );
    let log = h.fake.requests();
    let folder_creates = log
        .iter()
        .filter(|l| l.starts_with("POST /drive/v3/files?"))
        .count();
    // move, move/inbox, 20 folders and 20 nested ones: each made once.
    assert_eq!(folder_creates, 42);
    assert_eq!(h.fake.count("", "move"), 1);
    assert_eq!(h.fake.count("move", "inbox"), 1);
    for d in 0..20 {
        let dir = format!("d{d:02}");
        assert_eq!(h.fake.count("move/inbox", &dir), 1, "{dir}");
        assert_eq!(
            h.fake.count(&format!("move/inbox/{dir}"), "deep"),
            1,
            "{dir}/deep"
        );
    }
    for (rel, bytes) in &files {
        assert_eq!(
            h.fake.content(&format!("move/inbox/{rel}")).as_deref(),
            Some(&bytes[..]),
            "{rel}"
        );
    }
    let peak = h.fake.peak_in_flight();
    assert!((2..=4).contains(&peak), "uploads at once: {peak}");

    let again = h
        .drive()
        .put_tree(&local, "move/inbox", Existing::Keep)
        .unwrap();
    assert_eq!(
        (again.uploaded, again.replaced, again.unchanged),
        (0, 0, 300)
    );
    for (rel, _) in files.iter().take(5) {
        std::fs::write(local.join(rel), b"changed").unwrap();
    }
    let replaced = h
        .drive()
        .put_tree(&local, "move/inbox", Existing::Replace)
        .unwrap();
    assert_eq!(
        (replaced.uploaded, replaced.replaced, replaced.unchanged),
        (0, 5, 295)
    );

    let down = h.tmp.path().join("down");
    h.fake.clear_requests();
    assert_eq!(h.drive().fetch_tree("move/inbox", &down).unwrap(), 300);
    for (rel, _) in &files {
        assert_eq!(
            std::fs::read(down.join(rel)).unwrap(),
            std::fs::read(local.join(rel)).unwrap(),
            "{rel}"
        );
    }
    let peak = h.fake.peak_in_flight();
    assert!(
        (2..=MAX_TRANSFERS).contains(&peak),
        "downloads at once: {peak}"
    );
    assert_eq!(
        h.drive().fetch_tree("move/inbox", &down).unwrap(),
        0,
        "every md5 matches"
    );
}

#[test]
fn an_upload_that_fails_stops_the_tree_and_a_rerun_finishes_it_without_doubles() {
    let h = Harness::new();
    h.signed_in();
    let local = h.tmp.path().join("up");
    // 8 folders of 10 files, each with a nested folder of 2: 96 files.
    let files = local_tree(&local, 8, 10);
    h.fake.latency(std::time::Duration::from_millis(5));
    h.fake.clear_requests();
    h.fake.fail_next(
        "uploadType=multipart",
        403,
        "insufficientFilePermissions",
        1,
        When::Before,
    );
    let err = h
        .drive()
        .put_tree(&local, "inbox", Existing::Keep)
        .unwrap_err();
    assert!(err.to_string().contains("uploading"), "{err}");
    // The failure stopped the tree: only the uploads already under way
    // when it came were sent, not the rest of the 96.
    let sent = h
        .fake
        .requests()
        .iter()
        .filter(|l| l.contains("uploadType=multipart"))
        .count();
    // Without the stop all 96 are sent; with it, the few in flight when the
    // failure came. Half is a bound a loaded machine stays well inside.
    assert!(sent < files.len() / 2, "{sent} of 96 uploads sent");
    let up = h.drive().put_tree(&local, "inbox", Existing::Keep).unwrap();
    assert_eq!(up.uploaded + up.unchanged, files.len());
    assert!(up.uploaded >= files.len() - sent, "{up:?}");
    for (rel, bytes) in &files {
        let (dir, name) = rel.rsplit_once('/').unwrap();
        assert_eq!(h.fake.count(&format!("inbox/{dir}"), name), 1, "{rel}");
        assert_eq!(
            h.fake.content(&format!("inbox/{rel}")).as_deref(),
            Some(&bytes[..])
        );
    }
}

#[test]
fn a_download_that_fails_stops_the_tree_and_keeps_no_partial_file() {
    let h = Harness::new();
    h.signed_in();
    let local = h.tmp.path().join("up");
    let files = local_tree(&local, 8, 10);
    h.drive().put_tree(&local, "inbox", Existing::Keep).unwrap();
    // The first file in the tree's order.
    let damaged = h.fake.find("inbox/d00/deep/f00.txt").unwrap();
    h.fake.damage_next_download(&damaged);
    h.fake.latency(std::time::Duration::from_millis(5));
    h.fake.clear_requests();
    let down = h.tmp.path().join("down");
    let err = h.drive().fetch_tree("inbox", &down).unwrap_err();
    assert!(err.to_string().contains("md5"), "{err}");
    assert!(!down.join("d00/deep/f00.txt").exists());
    let read = downloads(&h.fake.requests());
    assert!(read < files.len() / 2, "{read} of 96 downloads sent");
    let parts: Vec<_> = walk_names(&down)
        .into_iter()
        .filter(|n| n.ends_with(".part"))
        .collect();
    assert!(parts.is_empty(), "{parts:?}");
    let fetched = h.drive().fetch_tree("inbox", &down).unwrap();
    assert!(fetched >= 1);
    for (rel, bytes) in &files {
        assert_eq!(&std::fs::read(down.join(rel)).unwrap(), bytes, "{rel}");
    }
}

fn walk_names(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(read) = std::fs::read_dir(dir) {
        for e in read.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk_names(&p));
            } else {
                out.push(p.file_name().unwrap().to_string_lossy().into_owned());
            }
        }
    }
    out
}

/// 10 folders of 6 files, each with a nested folder of 6: 120 files, none
/// of them valid UTF-8.
fn many_files() -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for d in 0..10u8 {
        for i in 0..6u8 {
            out.push((format!("views/p{d}/f{i}.bin"), vec![0xff, 0xfe, d, i]));
            out.push((format!("views/p{d}/deep/g{i}.bin"), vec![0x80, d, i, 0x00]));
        }
    }
    out
}

fn as_batch(files: &[(String, Vec<u8>)]) -> Vec<(&str, &[u8])> {
    files
        .iter()
        .map(|(r, b)| (r.as_str(), b.as_slice()))
        .collect()
}

#[test]
fn write_many_goes_side_by_side_replaces_in_place_and_makes_each_folder_once() {
    let h = Harness::new();
    h.signed_in();
    let files = many_files();
    h.fake.latency(std::time::Duration::from_millis(2));
    h.fake.clear_requests();
    let b = Backend::Drive(h.drive());
    assert_eq!(b.write_many(&as_batch(&files)).unwrap(), 120);
    let folder_creates = h
        .fake
        .requests()
        .iter()
        .filter(|l| l.starts_with("POST /drive/v3/files?"))
        .count();
    // views, 10 folders and 10 nested ones: each made once.
    assert_eq!(folder_creates, 21);
    for (rel, bytes) in &files {
        let (dir, name) = rel.rsplit_once('/').unwrap();
        assert_eq!(h.fake.count(dir, name), 1, "{rel}");
        assert_eq!(h.fake.content(rel).as_deref(), Some(&bytes[..]), "{rel}");
    }
    let peak = h.fake.peak_in_flight();
    assert!((2..=4).contains(&peak), "uploads at once: {peak}");

    h.fake.clear_requests();
    assert_eq!(
        b.write_many(&as_batch(&files)).unwrap(),
        0,
        "every md5 matches"
    );
    assert!(!h.fake.requests().iter().any(|l| l.contains("/upload/")));

    let ids: Vec<_> = files.iter().take(3).map(|(r, _)| h.fake.find(r)).collect();
    let mut changed = files.clone();
    for (_, bytes) in changed.iter_mut().take(3) {
        bytes.push(1);
    }
    assert_eq!(b.write_many(&as_batch(&changed)).unwrap(), 3);
    for ((rel, bytes), id) in changed.iter().take(3).zip(ids) {
        let (dir, name) = rel.rsplit_once('/').unwrap();
        assert_eq!(h.fake.count(dir, name), 1, "{rel}: replaced, not doubled");
        assert_eq!(h.fake.find(rel), id, "{rel}: the same file");
        assert_eq!(h.fake.content(rel).as_deref(), Some(&bytes[..]));
    }

    let one = Backend::Drive(h.drive().transfers(1));
    let more: Vec<(String, Vec<u8>)> = (0..12u8)
        .map(|i| (format!("views/one/{i}.bin"), vec![i, 0xff]))
        .collect();
    h.fake.clear_requests();
    assert_eq!(one.write_many(&as_batch(&more)).unwrap(), 12);
    assert_eq!(
        h.fake.peak_in_flight(),
        1,
        "transfers(1) writes one at a time"
    );
}

#[test]
fn write_many_stops_at_the_first_failure_and_a_rerun_finishes_without_doubles() {
    let h = Harness::new();
    h.signed_in();
    let files = many_files();
    h.fake.latency(std::time::Duration::from_millis(5));
    h.fake.clear_requests();
    h.fake.fail_next(
        "uploadType=multipart",
        403,
        "insufficientFilePermissions",
        1,
        When::Before,
    );
    let b = Backend::Drive(h.drive());
    let err = b.write_many(&as_batch(&files)).unwrap_err();
    assert!(err.to_string().contains("writing"), "{err}");
    let sent = h
        .fake
        .requests()
        .iter()
        .filter(|l| l.contains("uploadType=multipart"))
        .count();
    assert!(sent < files.len() / 2, "{sent} of 120 uploads sent");
    let rest = b.write_many(&as_batch(&files)).unwrap();
    assert!(rest >= files.len() - sent, "{rest} sent on the rerun");
    for (rel, bytes) in &files {
        let (dir, name) = rel.rsplit_once('/').unwrap();
        assert_eq!(h.fake.count(dir, name), 1, "{rel}");
        assert_eq!(h.fake.content(rel).as_deref(), Some(&bytes[..]));
    }
}

#[test]
fn write_many_through_the_cache_drops_each_cached_copy() {
    let h = Harness::new();
    h.signed_in();
    let cached = CachedRemote::new(
        h.drive(),
        h.tmp.path().join("cache"),
        CachePolicy::default(),
    );
    let b = Backend::CachedDrive(cached);
    b.write_file("state/a.json", "1").unwrap();
    assert_eq!(b.read_file("state/a.json").unwrap().as_deref(), Some("1"));
    let batch: [(&str, &[u8]); 2] = [("state/a.json", b"2"), ("state/b.bin", &[0xff, 0x00])];
    assert_eq!(b.write_many(&batch).unwrap(), 2);
    assert_eq!(b.read_file("state/a.json").unwrap().as_deref(), Some("2"));
    assert_eq!(
        b.list_files_recursive("state").unwrap(),
        vec!["a.json", "b.bin"]
    );
    let bad: [(&str, &[u8]); 2] = [("state/c.json", b"1"), ("state/c.json", b"2")];
    assert_eq!(b.write_many(&bad).unwrap_err().exit_code(), 2);
    assert_eq!(h.fake.find("state/c.json"), None);
}

#[test]
fn threads_writing_into_one_new_folder_make_it_once() {
    let h = Harness::new();
    h.signed_in();
    h.fake.latency(std::time::Duration::from_millis(5));
    let d = h.drive();
    std::thread::scope(|s| {
        for i in 0..8 {
            let d = &d;
            s.spawn(move || {
                d.write(&format!("new/deep/f{i}.txt"), &format!("file {i}"))
                    .unwrap();
            });
        }
    });
    assert_eq!(h.fake.count("", "new"), 1);
    assert_eq!(h.fake.count("new", "deep"), 1);
    for i in 0..8 {
        assert_eq!(
            h.fake.content(&format!("new/deep/f{i}.txt")).unwrap(),
            format!("file {i}").into_bytes()
        );
    }
}

#[test]
fn threads_writing_one_new_file_make_one_file() {
    let h = Harness::new();
    h.signed_in();
    h.fake.latency(std::time::Duration::from_millis(5));
    let d = h.drive();
    std::thread::scope(|s| {
        for i in 0..6 {
            let d = &d;
            s.spawn(move || d.write("inbox/same.txt", &format!("writer {i}")).unwrap());
        }
    });
    assert_eq!(h.fake.count("inbox", "same.txt"), 1);
    let last = String::from_utf8(h.fake.content("inbox/same.txt").unwrap()).unwrap();
    assert!(last.starts_with("writer "), "{last}");
}

/// The requests that looked an item named `name` up in a folder.
fn lookups_of(log: &[String], name: &str) -> usize {
    let needle = format!("q=name = '{name}' and ");
    log.iter().filter(|l| l.contains(&needle)).count()
}

/// The requests that read the metadata of the item `id`.
fn metadata_reads(log: &[String], id: &str) -> usize {
    let needle = format!("GET /drive/v3/files/{id}?");
    log.iter().filter(|l| l.starts_with(&needle)).count()
}

/// Runs `read` on `threads` threads released at one moment, and gives each
/// thread's answer.
fn at_once<R: Send>(threads: usize, read: impl Fn() -> R + Sync) -> Vec<R> {
    let start = std::sync::Barrier::new(threads);
    std::thread::scope(|s| {
        let running: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    start.wait();
                    read()
                })
            })
            .collect();
        running.into_iter().map(|t| t.join().unwrap()).collect()
    })
}

#[test]
fn threads_resolving_one_folder_share_one_lookup() {
    let h = Harness::new();
    h.signed_in();
    let rental = h.fake.add_folder(ROOT_ID, "rental");
    h.fake.add_file(&rental, "a.json", b"{}");
    let n = 8;
    // Each request takes long enough that every thread asks while the
    // first one's lookup is under way.
    h.fake.latency(std::time::Duration::from_millis(100));
    h.fake.clear_requests();
    let d = h.drive();
    for listed in at_once(n, || d.list_here("rental")) {
        assert_eq!(listed.unwrap().len(), 1);
    }
    let log = h.fake.requests();
    assert_eq!(lookups_of(&log, "rental"), 1, "{log:#?}");
    assert_eq!(metadata_reads(&log, ROOT_ID), 1, "{log:#?}");

    // A store whose spec names a path finds that path once too.
    h.fake.clear_requests();
    let spec = DriveSpec::new(ProfileName::parse(PROFILE).unwrap(), ROOT_ID)
        .unwrap()
        .join("rental")
        .unwrap();
    let d = h.drive_at(&spec);
    for read in at_once(n, || d.cat("a.json")) {
        assert_eq!(read.unwrap().as_deref(), Some("{}"));
    }
    let log = h.fake.requests();
    assert_eq!(lookups_of(&log, "rental"), 1, "{log:#?}");
    assert_eq!(metadata_reads(&log, ROOT_ID), 1, "{log:#?}");
}

#[test]
fn threads_resolving_one_folder_share_its_lookups_failure_and_the_next_read_looks_again() {
    let h = Harness::new();
    h.signed_in();
    let rental = h.fake.add_folder(ROOT_ID, "rental");
    h.fake.add_file(&rental, "a.json", b"{}");
    let bad_lookup = || {
        h.fake
            .fail_next("q=name = 'rental'", 400, "badRequest", 1, When::Before)
    };
    let d = h.drive();
    // The store's folder is checked before the threads start, so the
    // folder's lookup is the one request they race to.
    assert!(d.exists("").unwrap());
    h.fake.latency(std::time::Duration::from_millis(100));
    bad_lookup();
    h.fake.clear_requests();
    let n = 8;
    let answers = at_once(n, || d.list_here("rental"));
    let log = h.fake.requests();
    // A thread that asked while the failed lookup was under way got its
    // error. One that asked only after it ended looks again, as nothing
    // was kept, and that second lookup succeeds; with 100 ms a request
    // there is none, but the counts below hold either way.
    let late = answers.iter().filter(|a| a.is_ok()).count();
    assert!(late < n, "the first lookup failed: {log:#?}");
    for err in answers.iter().filter_map(|a| a.as_ref().err()) {
        assert_eq!(err.exit_code(), 5, "{err}");
        assert!(err.to_string().contains("looking up"), "{err}");
    }
    assert_eq!(
        lookups_of(&log, "rental"),
        if late == 0 { 1 } else { 2 },
        "{late} thread(s) late: {log:#?}"
    );

    // The failure is not kept: the next read on the same store looks the
    // folder up again.
    h.fake.latency(std::time::Duration::ZERO);
    let d = h.drive();
    assert!(d.exists("").unwrap());
    bad_lookup();
    h.fake.clear_requests();
    assert_eq!(d.list_here("rental").unwrap_err().exit_code(), 5);
    assert_eq!(d.list_here("rental").unwrap().len(), 1);
    assert_eq!(lookups_of(&h.fake.requests(), "rental"), 2);
}

// ── parents and grants ──────────────────────────────────────────────────

fn sharing(d: &Drive, rel: &str) -> Sharing {
    d.permissions(rel).unwrap().expect("there")
}

fn grant<'a>(s: &'a Sharing, email: &str) -> &'a Permission {
    s.permissions
        .iter()
        .find(|p| p.email.as_deref() == Some(email))
        .unwrap_or_else(|| panic!("no grant for {email}: {:?}", s.permissions))
}

#[test]
fn a_listing_names_each_items_parent() {
    let h = Harness::new();
    h.signed_in();
    let a = h.fake.add_folder(ROOT_ID, "a");
    let b = h.fake.add_folder(&a, "b");
    h.fake.add_file(&b, "f.txt", b"x");
    h.fake.add_file(ROOT_ID, "top.txt", b"y");
    let d = h.drive();
    let top = d.list_items("", false).unwrap();
    assert!(top.iter().all(|i| i.parent == ROOT_ID), "{top:?}");
    let all = d.list_items("", true).unwrap();
    let parent = |rel: &str| all.iter().find(|i| i.rel == rel).unwrap().parent.clone();
    assert_eq!(parent("a"), ROOT_ID);
    assert_eq!(parent("a/b"), a);
    assert_eq!(parent("a/b/f.txt"), b);

    // A shortcut that was followed is listed where the shortcut sits.
    let target = h.fake.add_folder(&b, "target");
    h.fake.add_shortcut(ROOT_ID, "link", &target);
    let whole = h.drive().listing(Listing::Whole);
    let link = whole
        .list_items("", false)
        .unwrap()
        .into_iter()
        .find(|i| i.rel == "link")
        .unwrap();
    assert_eq!((link.id, link.parent.as_str()), (target, ROOT_ID));
}

#[test]
fn details_name_the_parent_of_a_folder_and_of_a_file() {
    let h = Harness::new();
    h.signed_in();
    let a = h.fake.add_folder(ROOT_ID, "a");
    let b = h.fake.add_folder(&a, "b");
    let f = h.fake.add_file(&b, "f.txt", b"hello");
    let d = h.drive();

    let got = d.details("a/b").unwrap().unwrap();
    assert_eq!(
        (got.id.as_str(), got.parent.as_deref()),
        (b.as_str(), Some(a.as_str()))
    );
    assert_eq!(got.kind, ItemKind::Folder);
    assert_eq!(got.name, "b");
    assert!(got.can_share && got.owned_by_me == Some(true) && got.shared == Some(false));
    let got = d.details("a/b/f.txt").unwrap().unwrap();
    assert_eq!(
        (got.id.as_str(), got.parent.as_deref()),
        (f.as_str(), Some(b.as_str()))
    );
    assert_eq!(
        (got.kind, got.size, got.trashed),
        (ItemKind::File, Some(5), false)
    );

    // The spec's own id names any item: a file here, with no folder needed.
    let by_id = DriveSpec::new(ProfileName::parse(PROFILE).unwrap(), &f).unwrap();
    let got = h.drive_at(&by_id).details("").unwrap().unwrap();
    assert_eq!((got.id, got.parent), (f, Some(b)));
    // My Drive has no parent.
    let mine = DriveSpec::new(ProfileName::parse(PROFILE).unwrap(), "root").unwrap();
    let got = h.drive_at(&mine).details("").unwrap().unwrap();
    assert_eq!((got.id.as_str(), got.parent), (MY_DRIVE, None));

    assert!(d.details("a/none").unwrap().is_none());
    assert!(d.details("none/none").unwrap().is_none());
    // An id Drive does not know is exit 4 with a remedy, as everywhere else.
    let missing = DriveSpec::new(ProfileName::parse(PROFILE).unwrap(), "1Nothing_here").unwrap();
    for e in [
        h.drive_at(&missing).details("").unwrap_err(),
        h.drive_at(&missing).permissions("").unwrap_err(),
    ] {
        assert_eq!(e.exit_code(), 4, "{e}");
        assert!(e.remedy().unwrap().contains("check the id"), "{e}");
    }

    // Where Drive names no parent, none is made up.
    h.fake.hide_parent(&f2(&h));
    let d = h.drive();
    assert_eq!(d.details("hidden.txt").unwrap().unwrap().parent, None);
}

fn f2(h: &Harness) -> String {
    h.fake.add_file(ROOT_ID, "hidden.txt", b"z")
}

#[test]
fn details_follow_a_path_like_any_other_and_refuse_a_shared_name() {
    let h = Harness::new();
    h.signed_in();
    h.fake.add_file(ROOT_ID, "x", b"1");
    h.fake.add_folder(ROOT_ID, "x");
    let d = h.drive();
    let e = d.details("x").unwrap_err();
    assert_eq!(e.reason(), Some(reason::DUPLICATE_NAME));
    let e = d.permissions("x").unwrap_err();
    assert_eq!(e.reason(), Some(reason::DUPLICATE_NAME));

    let target = h.fake.add_folder(ROOT_ID, "target");
    h.fake.add_shortcut(ROOT_ID, "link", &target);
    let got = h
        .drive()
        .listing(Listing::Whole)
        .details("link")
        .unwrap()
        .unwrap();
    assert_eq!((got.id, got.via_shortcut), (target, true));
    // The default listing does not go through a shortcut.
    assert!(h.drive().details("link").unwrap().is_none());

    let gone = h.fake.add_file(ROOT_ID, "gone.txt", b"g");
    h.fake.trash(&gone);
    assert!(h.drive().details("gone.txt").unwrap().is_none());
}

#[test]
fn permissions_list_who_may_open_an_item_and_where_each_grant_comes_from() {
    let h = Harness::new();
    h.signed_in();
    let a = h.fake.add_folder(ROOT_ID, "a");
    let f = h.fake.add_file(&a, "f.txt", b"x");
    h.fake.share(&a, "user", "reader", "above@example.test");
    h.fake.share(&a, "user", "reader", "both@example.test");
    h.fake.share(&f, "user", "writer", "both@example.test");
    h.fake.share(&f, "group", "commenter", "team@example.test");
    h.fake.share(&f, "domain", "reader", "example.test");
    h.fake.discoverable(&f, "domain", "example.test");
    h.fake.share(&f, "anyone", "reader", "");
    let d = h.drive();

    let s = sharing(&d, "a/f.txt");
    assert_eq!(
        (s.item.id.as_str(), s.item.parent.as_deref()),
        (f.as_str(), Some(a.as_str()))
    );
    assert!(s.item.can_share && s.item.shared == Some(true));
    let owner = &s.permissions[0];
    assert_eq!(
        (owner.role.as_str(), owner.email.as_deref()),
        ("owner", Some(ACCOUNT))
    );
    assert_eq!(owner.inherited, Some(false));
    // Reaches the file from the folder above.
    let above = grant(&s, "above@example.test");
    assert_eq!(
        (above.role.as_str(), above.inherited),
        ("reader", Some(true))
    );
    assert_eq!(above.inherited_from.as_deref(), Some(a.as_str()));
    // Given on the file at a higher role than the folder's.
    let both = grant(&s, "both@example.test");
    assert_eq!(
        (both.role.as_str(), both.inherited),
        ("writer", Some(false))
    );
    assert_eq!(both.inherited_from, None);
    let team = grant(&s, "team@example.test");
    assert_eq!((team.kind.as_str(), team.inherited), ("group", Some(false)));
    let links: Vec<&Permission> = s.permissions.iter().filter(|p| p.by_link()).collect();
    assert_eq!(links.len(), 2, "{links:?}");
    let domain = links.iter().find(|p| p.kind == "domain").unwrap();
    assert_eq!(domain.domain.as_deref(), Some("example.test"));
    assert_eq!(domain.discoverable, Some(true));
    let anyone = links.iter().find(|p| p.kind == "anyone").unwrap();
    assert_eq!(
        (anyone.email.as_deref(), anyone.discoverable),
        (None, Some(false))
    );

    // The folder itself: its grants are on it, so none is inherited.
    let s = sharing(&d, "a");
    assert!(
        s.permissions.iter().all(|p| p.inherited == Some(false)),
        "{:?}",
        s.permissions
    );
}

#[test]
fn a_grant_is_read_from_drives_own_details_when_it_gives_them() {
    let h = Harness::new();
    h.signed_in();
    let a = h.fake.add_folder(ROOT_ID, "a");
    let f = h.fake.add_file(&a, "f.txt", b"x");
    h.fake.share(&a, "user", "reader", "above@example.test");
    h.fake.share(&f, "user", "reader", "direct@example.test");
    h.fake.grant_details();
    let d = h.drive();
    h.fake.clear_requests();
    let s = sharing(&d, "a/f.txt");
    let above = grant(&s, "above@example.test");
    assert_eq!(above.inherited, Some(true));
    assert_eq!(above.inherited_from.as_deref(), Some(a.as_str()));
    assert_eq!(grant(&s, "direct@example.test").inherited, Some(false));
    // Drive said where each comes from, so the folder above is not asked.
    let asked: Vec<String> = h
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.contains("/permissions"))
        .collect();
    assert_eq!(asked.len(), 1, "{asked:?}");
}

#[test]
fn where_the_folder_above_is_out_of_sight_the_source_of_a_grant_is_unknown() {
    let h = Harness::new();
    h.signed_in();
    let a = h.fake.add_folder(ROOT_ID, "a");
    let f = h.fake.add_file(&a, "f.txt", b"x");
    h.fake.share(&f, "user", "reader", "direct@example.test");
    // The sign-in cannot list who may open the folder above.
    h.fake.unlistable(&a);
    let d = h.drive();
    let s = sharing(&d, "a/f.txt");
    let direct = grant(&s, "direct@example.test");
    assert_eq!(
        (direct.inherited, direct.inherited_from.as_deref()),
        (None, None)
    );
    // The owner's own grant is never inherited, whatever is unknown.
    assert_eq!(grant(&s, ACCOUNT).inherited, Some(false));

    // No parent named: the same.
    h.fake.hide_parent(&f);
    let s = sharing(&d, "a/f.txt");
    assert_eq!(s.item.parent, None);
    assert_eq!(grant(&s, "direct@example.test").inherited, None);

    // Nor is the sign-in's loss, or a scope it lacks, while asking for the
    // folder above: both are reported with their remedy, not "unknown".
    let h = Harness::new();
    h.signed_in();
    let a = h.fake.add_folder(ROOT_ID, "a");
    let f = h.fake.add_file(&a, "f.txt", b"x");
    h.fake.share(&f, "user", "reader", "direct@example.test");
    let parent = format!("/files/{a}/permissions");
    h.fake
        .fail_next(&parent, 403, "insufficientPermissions", 1, When::Before);
    let e = h.drive().permissions("a/f.txt").unwrap_err();
    assert_eq!(e.exit_code(), 3);
    assert!(e.remedy().unwrap().contains("login"), "{e}");
    h.fake.fail_next(&parent, 401, "authError", 9, When::Before);
    h.fake.revoke_refresh_token();
    let e = h.drive().permissions("a/f.txt").unwrap_err();
    assert_eq!(
        (e.exit_code(), e.reason()),
        (3, Some(Reason::CredentialRefused)),
        "{e}"
    );
    assert!(e.remedy().is_some());

    // A failure that may pass is reported, not taken for "unknown".
    let h = Harness::new();
    h.signed_in();
    let a = h.fake.add_folder(ROOT_ID, "a");
    let f = h.fake.add_file(&a, "f.txt", b"x");
    h.fake.share(&f, "user", "reader", "direct@example.test");
    h.fake.fail_next(
        &format!("/files/{a}/permissions"),
        503,
        "backendError",
        99,
        When::Before,
    );
    let e = h.drive().permissions("a/f.txt").unwrap_err();
    assert_eq!(e.exit_code(), 5);
}

#[test]
fn limited_access_means_a_grant_is_direct_except_the_metadata_view() {
    let h = Harness::new();
    h.signed_in();
    let a = h.fake.add_folder(ROOT_ID, "a");
    h.fake.share(&a, "user", "reader", "above@example.test");
    let locked = h.fake.add_folder(&a, "locked");
    h.fake.limit_access(&locked);
    h.fake
        .share(&locked, "user", "writer", "inside@example.test");
    h.fake.view_only(&locked, "above@example.test");
    let d = h.drive();
    let s = sharing(&d, "a/locked");
    assert!(s.item.limited_access);
    assert_eq!(grant(&s, "inside@example.test").inherited, Some(false));
    let view = grant(&s, "above@example.test");
    assert_eq!(
        (view.view.as_deref(), view.inherited),
        (Some("metadata"), Some(true))
    );

    // A file inside is reached from the limited folder, not from above it,
    // and the metadata view gives nobody its content.
    let f = h.fake.add_file(&locked, "f.txt", b"x");
    let s = sharing(&d, "a/locked/f.txt");
    assert!(s.item.can_share);
    assert_eq!(s.item.id, f);
    let inside = grant(&s, "inside@example.test");
    assert_eq!(
        (inside.inherited, inside.role.as_str()),
        (Some(true), "writer")
    );
    assert!(
        !s.permissions
            .iter()
            .any(|p| p.email.as_deref() == Some("above@example.test")),
        "{:?}",
        s.permissions
    );
}

#[test]
fn a_long_list_of_grants_is_read_to_its_end() {
    let h = Harness::new();
    h.signed_in();
    let f = h.fake.add_file(ROOT_ID, "f.txt", b"x");
    for n in 0..9 {
        h.fake
            .share(&f, "user", "reader", &format!("person{n}@example.test"));
    }
    h.fake.page_size(4);
    let s = sharing(&h.drive(), "f.txt");
    assert_eq!(s.permissions.len(), 10);
}

#[test]
fn an_item_not_shared_by_this_account_may_hide_who_can_open_it() {
    let h = Harness::new();
    h.signed_in();
    let f = h.fake.add_file(ROOT_ID, "f.txt", b"x");
    h.fake.owned_by_another(&f);
    h.fake.unlistable(&f);
    let e = h.drive().permissions("f.txt").unwrap_err();
    assert_eq!(
        (e.exit_code(), e.reason()),
        (3, Some(reason::PERMISSIONS_HIDDEN))
    );
    let remedy = e.remedy().unwrap();
    assert!(remedy.contains("ask its owner"), "{remedy}");
    // And the details still say so.
    let got = h.drive().details("f.txt").unwrap().unwrap();
    assert!(!got.can_share && got.owned_by_me == Some(false));
}

#[test]
fn a_google_document_is_exported_in_a_format_it_offers() {
    let h = Harness::new();
    h.signed_in();
    let docs = h.fake.add_folder(ROOT_ID, "docs");
    let doc = h
        .fake
        .add_google(&docs, "Notes", "document", "synthetic text\n");
    h.fake.add_google(&docs, "Sums", "spreadsheet", "1,2\n");
    h.fake.add_file(&docs, "a.txt", b"bytes");
    let d = h.drive();

    let got = d.export("docs/Notes", ExportFormat::Md).unwrap().unwrap();
    assert_eq!(
        (got.id.as_str(), got.name.as_str(), got.kind.as_str()),
        (doc.as_str(), "Notes", "document")
    );
    assert_eq!(got.format, ExportFormat::Md);
    assert_eq!(got.bytes, b"exported as text/markdown\nsynthetic text\n");
    let got = d.export("docs/Sums", ExportFormat::Csv).unwrap().unwrap();
    assert_eq!(got.bytes, b"exported as text/csv\n1,2\n");
    // The spec's own id names a document, with no folder needed.
    let by_id = DriveSpec::new(ProfileName::parse(PROFILE).unwrap(), &doc).unwrap();
    let got = h
        .drive_at(&by_id)
        .export("", ExportFormat::Docx)
        .unwrap()
        .unwrap();
    assert!(got
        .bytes
        .starts_with(b"exported as application/vnd.openxmlformats"));

    // A format the document does not offer names the ones it does.
    let e = d.export("docs/Sums", ExportFormat::Md).unwrap_err();
    assert_eq!(
        (e.exit_code(), e.reason()),
        (2, Some(reason::EXPORT_FORMAT))
    );
    assert_eq!(e.remedy(), Some("export it as one of: pdf, xlsx, csv"));
    // A file with bytes, or a folder, is read as it is.
    for rel in ["docs/a.txt", "docs"] {
        let e = d.export(rel, ExportFormat::Txt).unwrap_err();
        assert_eq!(
            (e.exit_code(), e.reason()),
            (2, Some(reason::NOT_EXPORTABLE)),
            "{rel}"
        );
    }
    // Nothing there; a wrong id.
    assert!(d.export("docs/none", ExportFormat::Txt).unwrap().is_none());
    let missing = DriveSpec::new(ProfileName::parse(PROFILE).unwrap(), "1Nothing_here").unwrap();
    let e = h
        .drive_at(&missing)
        .export("", ExportFormat::Txt)
        .unwrap_err();
    assert_eq!(e.exit_code(), 4, "{e}");
    // Drive's 10 MB limit.
    h.fake.too_large_to_export(&doc);
    let e = d.export("docs/Notes", ExportFormat::Pdf).unwrap_err();
    assert_eq!(
        (e.exit_code(), e.reason()),
        (1, Some(reason::EXPORT_TOO_LARGE))
    );
    assert!(e.remedy().unwrap().contains("File → Download"), "{e}");
}

#[test]
fn an_export_is_retried_like_any_read() {
    let h = Harness::new();
    h.signed_in();
    h.fake.add_google(ROOT_ID, "Notes", "document", "x");
    let d = h.drive();
    h.fake
        .fail_next("/export", 503, "backendError", 2, When::Before);
    let got = d.export("Notes", ExportFormat::Txt).unwrap().unwrap();
    assert_eq!(got.bytes, b"exported as text/plain\nx");
    // A rate-limit 403 is retried, though the export reads its own 403s.
    h.fake
        .fail_next("/export", 403, "userRateLimitExceeded", 2, When::Before);
    let got = d.export("Notes", ExportFormat::Txt).unwrap().unwrap();
    assert_eq!(got.bytes, b"exported as text/plain\nx");
}

#[test]
fn a_shortcut_a_form_or_a_trashed_document_is_not_exported() {
    let h = Harness::new();
    h.signed_in();
    let doc = h.fake.add_google(ROOT_ID, "Notes", "document", "x");
    let link = h.fake.add_shortcut(ROOT_ID, "Link", &doc);
    let form = h.fake.add_google(ROOT_ID, "Survey", "form", "");
    let at =
        |id: &str| h.drive_at(&DriveSpec::new(ProfileName::parse(PROFILE).unwrap(), id).unwrap());
    // Through a path a shortcut is followed to its document; its own id
    // names the shortcut, which holds nothing to export.
    let whole = h.drive().listing(Listing::Whole);
    let got = whole.export("Link", ExportFormat::Txt).unwrap().unwrap();
    assert_eq!(got.id, doc);
    for id in [&link, &form] {
        let e = at(id).export("", ExportFormat::Pdf).unwrap_err();
        assert_eq!(
            (e.exit_code(), e.reason()),
            (2, Some(reason::NOT_EXPORTABLE)),
            "{e}"
        );
        assert!(!e.message().contains("  "), "{e}");
    }
    let e = at(&link)
        .read_file("", &h.tmp.path().join("x"))
        .unwrap_err();
    assert_eq!((e.exit_code(), e.reason()), (2, Some(reason::NOT_A_FILE)));
    h.fake.trash(&doc);
    let e = at(&doc).export("", ExportFormat::Txt).unwrap_err();
    assert_eq!(e.exit_code(), 4, "{e}");
}

#[test]
fn a_file_named_by_its_own_id_is_read_and_trashed_when_its_name_is_shared() {
    let h = Harness::new();
    h.signed_in();
    let one = h.fake.add_file(ROOT_ID, "same.md", b"first");
    let two = h.fake.add_file(ROOT_ID, "same.md", b"second");
    let d = h.drive();
    // The path names two files, so it is refused, never guessed.
    let e = d.read_file("same.md", &h.tmp.path().join("x")).unwrap_err();
    assert_eq!(e.reason(), Some(reason::DUPLICATE_NAME), "{e}");

    let by_id =
        |id: &str| h.drive_at(&DriveSpec::new(ProfileName::parse(PROFILE).unwrap(), id).unwrap());
    let out = h.tmp.path().join("two.md");
    let f = by_id(&two).read_file("", &out).unwrap().unwrap();
    assert_eq!(
        (f.id.as_str(), std::fs::read(&out).unwrap()),
        (two.as_str(), b"second".to_vec())
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&out).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    assert!(by_id(&one).trash_file("").unwrap());
    assert!(h.fake.is_trashed(&one) && !h.fake.is_trashed(&two));
    // One is left, so the path names one file again.
    assert_eq!(d.cat("same.md").unwrap().as_deref(), Some("second"));
    // Trashed already, or never there: exit 4 by id, `false` by path.
    assert_eq!(by_id(&one).trash_file("").unwrap_err().exit_code(), 4);
    assert!(!h.drive().trash_file("none.md").unwrap());

    // A folder is not a file; a Google document is trashed but not read.
    let dir = h.fake.add_folder(ROOT_ID, "dir");
    assert_eq!(by_id(&dir).trash_file("").unwrap_err().exit_code(), 2);
    assert_eq!(by_id(&dir).read_file("", &out).unwrap_err().exit_code(), 2);
    let doc = h.fake.add_google_doc(ROOT_ID, "Notes");
    let e = by_id(&doc).read_file("", &out).unwrap_err();
    assert_eq!(e.reason(), Some(reason::GOOGLE_DOCUMENT));
    assert!(by_id(&doc).trash_file("").unwrap());
}

fn name(profile: &str) -> ProfileName {
    ProfileName::parse(profile).unwrap()
}

fn remove(h: &Harness, positional: Option<&str>, flag: Option<&str>) -> Result<(), CliError> {
    h.cli().run(
        &DriveCommand::Profiles(ProfilesCommand::Remove {
            name: positional.map(str::to_string),
            force: true,
        }),
        flag,
        true,
        false,
    )
}

/// Exit 2, the configured names, and a remedy that does what the person
/// needs next: the flag where a profile is there to name, a sign-in where
/// none is or the one named is unknown.
#[test]
fn every_profile_refusal_lists_the_configured_names() {
    let h = Harness::new();
    let empty = h.cli().profile(None).unwrap_err();
    assert_eq!(empty.exit_code(), 2, "{empty}");
    assert!(
        empty.message().contains("no Drive profile is configured"),
        "{empty}"
    );
    let remedy = empty.remedy().unwrap();
    assert!(
        remedy.contains("drivetest drive login --profile <NAME>"),
        "{remedy}"
    );
    for profile in ["home", "work"] {
        h.profiles()
            .put(&name(profile), &DriveProfile::default())
            .unwrap();
    }

    for given in [None, Some(""), Some("Not A Name")] {
        let err = h.cli().profile(given).unwrap_err();
        assert_eq!(err.exit_code(), 2, "{given:?}: {err}");
        assert!(err.message().contains("configured: home, work"), "{err}");
        assert_eq!(err.remedy(), Some("pass `--profile <NAME>`"), "{given:?}");
    }
    let err = h.cli().profile(Some("nobody")).unwrap_err();
    assert_eq!(err.exit_code(), 2, "{err}");
    assert!(err.message().contains("`nobody`"), "{err}");
    assert!(err.message().contains("configured: home, work"), "{err}");
    let remedy = err.remedy().unwrap();
    assert!(
        remedy.contains("drivetest drive login --profile nobody"),
        "{remedy}"
    );

    // Another flag's CLI reads its own flag in all of them.
    let cli = h.cli().profile_flag("--drive-profile");
    let err = cli.profile(None).unwrap_err();
    assert!(err.message().contains("`--drive-profile <NAME>`"), "{err}");
    assert_eq!(err.remedy(), Some("pass `--drive-profile <NAME>`"));

    let err = remove(&h, None, None).unwrap_err();
    assert_eq!(err.exit_code(), 2, "{err}");
    assert!(err.message().contains("configured: home, work"), "{err}");
    assert_eq!(
        err.remedy(),
        Some("run `drivetest drive profiles remove <NAME>`")
    );
    // Malformed, wherever a command reads a name.
    for err in [
        remove(&h, Some("Not A Name"), None).unwrap_err(),
        run(&h, DriveCommand::Login(LoginArgs::default()), "Not A Name").unwrap_err(),
        run(&h, import(true), "Not A Name").unwrap_err(),
    ] {
        assert_eq!(err.exit_code(), 2, "{err}");
        assert!(err.message().contains("configured: home, work"), "{err}");
    }
    let err = remove(&h, Some("nobody"), None).unwrap_err();
    assert!(err.message().contains("configured: home, work"), "{err}");

    let spec = DriveSpec::new(name("nobody"), ROOT_ID).unwrap();
    let Err(err) = h.cli().drive(&spec) else {
        panic!("an unconfigured profile opened a store");
    };
    assert_eq!(err.reason(), Some(Reason::NoCredential));
    assert!(err.message().contains("configured: home, work"), "{err}");
    h.cli().require_configured(&name("home")).unwrap();
}

/// The variable older builds read: named, with the profiles to choose from.
/// Its value is not offered as one.
#[test]
fn the_old_variable_is_refused_with_the_configured_names() {
    let h = Harness::new();
    h.profiles()
        .put(&name("home"), &DriveProfile::default())
        .unwrap();
    // A binary name of this test's own, so no other test reads the variable.
    let cli = DriveCli::new("drivetest-oldvar", "0.0.0", "drivetest drive")
        .unwrap()
        .with_vault(h.vault())
        .with_profiles(h.profiles())
        .with_lock(h.tmp.path().join("refresh.lock"));
    let variable = cli.profile_env();
    std::env::set_var(&variable, "home");
    let err = cli.profile(None).unwrap_err();
    assert_eq!(err.exit_code(), 2, "{err}");
    assert!(err.message().contains(&variable), "{err}");
    assert!(err.message().contains("configured: home"), "{err}");
    assert_eq!(err.remedy(), Some("pass `--profile <NAME>`"));
    assert_eq!(cli.profile(Some("home")).unwrap(), name("home"));
}

#[test]
fn the_vaults_key_goes_with_the_last_entry_and_not_before() {
    for forget in [true, false] {
        let h = Harness::new();
        h.sign_in("home");
        h.sign_in("work");
        let drop = |profile: &str| {
            if forget {
                run(
                    &h,
                    DriveCommand::Logout(LogoutArgs {
                        revoke: false,
                        forget: true,
                    }),
                    profile,
                )
            } else {
                remove(&h, Some(profile), None)
            }
        };
        drop("home").unwrap();
        assert!(h.has_key(), "`work` still needs it");
        run(&h, DriveCommand::About, "work").expect("the other profile reads");
        // An entry no profile names needs the key as much.
        h.vault()
            .put("other/entry", &pk_cli_secrets::Secret::new("x"))
            .unwrap();
        drop("work").unwrap();
        assert!(h.has_key(), "an entry is left");
        h.vault().delete("other/entry").unwrap();
        h.sign_in("home");
        drop("home").unwrap();
        assert!(!h.has_key(), "forget: {forget}");
        h.sign_in("home");
    }
}

#[test]
fn a_plain_logout_keeps_the_client_and_the_key() {
    let h = Harness::new();
    h.sign_in("home");
    run(&h, DriveCommand::Logout(LogoutArgs::default()), "home").unwrap();
    assert!(h.has_key());
    assert!(h.vault().contains(&client_entry(&name("home"))).unwrap());
}

/// Keys whose reads wait for a dialog that is never answered.
struct Unanswered(Arc<MemoryKeys>);

impl KeyStore for Unanswered {
    fn get(&self, _: &str) -> Result<Option<pk_cli_secrets::Secret>, CliError> {
        std::thread::sleep(std::time::Duration::from_secs(60));
        Ok(None)
    }
    fn set(&self, account: &str, value: &pk_cli_secrets::Secret) -> Result<(), CliError> {
        self.0.set(account, value)
    }
    fn delete(&self, account: &str) -> Result<bool, CliError> {
        self.0.delete(account)
    }
}

/// The other CLI's key is behind its own dialog: the wait this CLI puts on
/// its vault's reads ends that one too.
#[test]
fn the_other_clis_key_is_waited_for_no_longer_than_this_ones() {
    let h = Harness::new();
    let other = Elsewhere::signed_in(&h, &["personal"]);
    let (keys, dir) = (Arc::clone(&other.keys), other.dir.clone());
    let cli = h
        .cli()
        .with_vault(
            h.vault()
                .bound_key_reads(std::time::Duration::from_millis(50)),
        )
        .with_other_cli(move |_| {
            Ok(OtherCli::new(
                Vault::new(Arc::new(Unanswered(Arc::clone(&keys))), dir.join("vault")),
                ProfileStore::at(dir.join("drive.json")),
            ))
        });
    let started = std::time::Instant::now();
    let err = import_from_cli(cli, PROFILE, "othercli", Some("personal")).unwrap_err();
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    assert_eq!(err.exit_code(), 3, "{err}");
    assert_eq!(err.reason(), Some(Reason::KeyNotRead));
    assert!(err.message().contains("othercli's vault key"), "{err}");
    let remedy = err.remedy().unwrap();
    assert!(remedy.contains("Allow (not Always Allow)"), "{remedy}");
    assert!(remedy.contains("othercli"), "{remedy}");
    assert_eq!(h.profiles().get(&name(PROFILE)).unwrap(), None);
}

fn import(overwrite: bool) -> DriveCommand {
    DriveCommand::Client(ClientCommand::Import {
        file: Some(fixture("desktop-client.json")),
        stdin: false,
        from_profile: None,
        from_cli: None,
        cli_profile: None,
        overwrite,
    })
}

fn login() -> DriveCommand {
    DriveCommand::Login(LoginArgs {
        client_file: Some(fixture("desktop-client.json")),
        wait: 1,
        ..LoginArgs::default()
    })
}

fn logout(revoke: bool, forget: bool) -> DriveCommand {
    DriveCommand::Logout(LogoutArgs { revoke, forget })
}

fn removals() -> Vec<DriveCommand> {
    vec![
        logout(false, false),
        logout(true, false),
        logout(false, true),
        logout(true, true),
        DriveCommand::Profiles(ProfilesCommand::Remove {
            name: None,
            force: true,
        }),
    ]
}

/// Run `command` as `home` while a renewal in another process holds the lock.
/// Once the sign-in is gone from the vault, with the lock still held,
/// `meanwhile` runs, then the lock is released.
fn while_a_renewal_holds_the_lock(
    h: &Harness,
    command: &DriveCommand,
    meanwhile: impl FnOnce() + Send + 'static,
) -> Result<(), CliError> {
    let lock = RefreshLock::at(h.tmp.path().join("refresh.lock"));
    let vault = h.vault();
    let (held, is_held) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        lock.hold(|| {
            held.send(()).unwrap();
            let token = token_entry(&name("home"));
            let started = std::time::Instant::now();
            while vault.contains(&token).unwrap() {
                // Well short of the full wait for the lock.
                assert!(started.elapsed() < std::time::Duration::from_secs(20));
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            meanwhile();
            Ok(())
        })
        .unwrap();
    });
    is_held.recv().unwrap();
    let result = run(h, command.clone(), "home");
    holder
        .join()
        .expect("the sign-in was deleted while the lock was held");
    result
}

#[test]
fn a_held_lock_does_not_keep_the_sign_in_on_the_machine() {
    std::thread::scope(|all| {
        for command in removals() {
            all.spawn(move || {
                let h = Harness::new();
                h.sign_in("home");
                let token = h.vault().get(&token_entry(&name("home"))).unwrap().unwrap();
                let vault = h.vault();
                while_a_renewal_holds_the_lock(&h, &command, move || {
                    // The renewal in flight stores the sign-in again.
                    vault.put(&token_entry(&name("home")), &token).unwrap();
                })
                .unwrap();
                assert!(!h.vault().contains(&token_entry(&name("home"))).unwrap());
                let revokes = matches!(
                    command,
                    DriveCommand::Logout(LogoutArgs { revoke: true, .. })
                );
                assert_eq!(h.fake.revoked().len(), usize::from(revokes), "{command:?}");
            });
        }
    });
}

/// The sign-in is deleted whether or not Google could be told. That failure is not one to retry,
/// and the second run, which has nothing to revoke, does what it can.
#[test]
fn a_revocation_that_fails_leaves_no_sign_in_here() {
    for forget in [false, true] {
        let h = Harness::new();
        h.sign_in("home");
        h.fake
            .fail_next("POST /revoke", 503, "backendError", 10, When::Before);
        let err = run(&h, logout(true, forget), "home").unwrap_err();
        assert_eq!(err.exit_code(), 1, "{err}");
        assert!(err.message().contains("was not revoked"), "{err}");
        // Read before `--forget` removed the record that has it.
        assert!(err.message().contains(ACCOUNT), "{err}");
        assert!(err.remedy().unwrap().contains("myaccount.google.com"));
        assert!(!h.vault().contains(&token_entry(&name("home"))).unwrap());
        assert_eq!(h.profiles().get(&name("home")).unwrap().is_none(), forget);
        assert_eq!(h.has_key(), !forget);

        h.fake.clear_requests();
        let again = run(&h, logout(true, forget), "home");
        if forget {
            assert_eq!(again.unwrap_err().exit_code(), 2, "no such profile now");
        } else {
            again.expect("signed out is signed out");
        }
        assert!(h.fake.requests().is_empty());
    }
    // Nor does a lost key keep it: not exit 3, since no sign-in mends this.
    let h = Harness::new();
    h.sign_in("home");
    h.keys.forget();
    let err = run(&h, logout(true, true), "home").unwrap_err();
    assert_eq!(err.exit_code(), 1, "{err}");
    assert!(err.message().contains("was not revoked"), "{err}");
    assert_eq!(h.profiles().get(&name("home")).unwrap(), None);
    assert!(h.fake.revoked().is_empty());
}

/// A key that is not given stops a revocation and a new sign-in with nothing
/// changed: denied, refused, not answered or out of reach. Without `--revoke` a
/// logout reads no key, and only a keychain out of reach stops it.
#[test]
fn a_key_that_is_not_given_changes_nothing() {
    use pk_cli_auth::vault::Refusal;
    for how in Refusal::ALL.map(Some).into_iter().chain([None]) {
        let h = Harness::new();
        h.sign_in("home");
        let stored = || h.vault().contains(&token_entry(&name("home"))).unwrap();
        let record = h.profiles().get(&name("home")).unwrap();
        match how {
            Some(how) => h.keys.refuse(how),
            None => h.keys.cut_off(),
        }
        h.fake.clear_requests();
        for forget in [false, true] {
            let e = run(&h, logout(true, forget), "home").unwrap_err();
            assert!(e.key_not_given(), "{how:?}: {e}");
        }
        let e = h
            .cli()
            .with_browser(|_| panic!("the browser was opened"))
            .run(
                &DriveCommand::Login(LoginArgs {
                    client_file: Some(fixture("desktop-client.json")),
                    wait: 1,
                    ..LoginArgs::default()
                }),
                Some("other"),
                true,
                false,
            )
            .unwrap_err();
        assert!(e.key_not_given(), "{how:?}: {e}");
        // Also a client import, for a new profile and over one that is there. It
        // asks before it reads the client: this file is not there to be read.
        for (profile, overwrite) in [("other", false), ("home", true)] {
            let import = ClientCommand::Import {
                file: Some(h.tmp.path().join("no-such-client.json")),
                stdin: false,
                from_profile: None,
                from_cli: None,
                cli_profile: None,
                overwrite,
            };
            let e = run(&h, DriveCommand::Client(import), profile).unwrap_err();
            assert!(e.key_not_given(), "{how:?}: {e}");
        }
        // `status` did not check the sign-in, so it calls it neither valid nor
        // lapsed, and names no new one.
        let e = run(&h, DriveCommand::Status(StatusArgs::default()), "home").unwrap_err();
        let code = match how {
            Some(Refusal::Denied) => 1,
            Some(_) => 3,
            None => 5,
        };
        assert!(e.key_not_given() && e.exit_code() == code, "{how:?}: {e}");
        assert!(!e.to_string().contains("drive login"), "{e}");
        assert!(!h.vault().contains(&client_entry(&name("other"))).unwrap());
        assert!(h.fake.requests().is_empty() && stored());
        assert_eq!(h.profiles().get(&name("home")).unwrap(), record);
        assert!(h.profiles().get(&name("other")).unwrap().is_none());

        assert_eq!(run(&h, logout(false, false), "home").is_ok(), how.is_some());
        assert_eq!(stored(), how.is_none());
    }
}

const ANOTHER: &str = "another@example.test";

/// Sign `PROFILE` in to [`ANOTHER`].
fn sign_in_to_another(h: &Harness) -> Result<(), CliError> {
    h.fake.sign_in_as(ANOTHER);
    h.login(LoginArgs {
        account: Some(ANOTHER.into()),
        wait: 1,
        ..LoginArgs::default()
    })
}

/// The stored token entry of `PROFILE`.
fn token_json(h: &Harness) -> serde_json::Value {
    let entry = token_entry(&name(PROFILE));
    h.vault().get_json(&entry).unwrap().unwrap()
}

fn refused_for_the_account(h: &Harness, drive: &Drive) -> CliError {
    h.fake.clear_requests();
    let e = drive.about().unwrap_err();
    assert_eq!(
        (e.exit_code(), e.reason()),
        (3, Some(Reason::AccountMismatch))
    );
    assert!(h.fake.requests().is_empty());
    e
}

/// A run that was started for one Google account sends nothing once its profile
/// is signed in to another, and a new run is that account's.
#[test]
fn a_store_goes_on_for_no_other_account() {
    let h = Harness::new();
    h.signed_in();
    let drive = h.drive();
    drive.about().unwrap();
    sign_in_to_another(&h).unwrap();
    refused_for_the_account(&h, &drive);
    h.drive().about().unwrap();
}

/// A sign-in to another account whose record was not written: the profile says one
/// account and the tokens are the other's, for a run that had started and for a
/// new one. The run that had started reads the two the same way between the two
/// writes of a sign-in that goes well.
#[test]
fn tokens_of_an_account_the_record_does_not_name_are_not_used() {
    let h = Harness::new();
    h.signed_in();
    let started = h.drive();
    let of_first = h.profiles().get(&name(PROFILE)).unwrap().unwrap();
    sign_in_to_another(&h).unwrap();
    let of_another = h.profiles().get(&name(PROFILE)).unwrap().unwrap();
    h.profiles().put(&name(PROFILE), &of_first).unwrap();
    for drive in [&started, &h.drive()] {
        let e = refused_for_the_account(&h, drive);
        assert!(e.message().contains(ANOTHER));
        assert!(e.remedy().unwrap().contains("login"));
    }
    // The second write lands: a new run goes on, and the first still does not.
    h.profiles().put(&name(PROFILE), &of_another).unwrap();
    h.drive().about().unwrap();
    refused_for_the_account(&h, &started);

    // Cut off, it is mended by signing in again.
    h.profiles().put(&name(PROFILE), &of_first).unwrap();
    h.fake.sign_in_as(ACCOUNT);
    h.login(LoginArgs {
        wait: 1,
        ..LoginArgs::default()
    })
    .unwrap();
    h.drive().about().unwrap();
}

/// The same, with the write of the record really failing.
#[cfg(unix)]
#[test]
fn a_record_that_is_not_written_leaves_tokens_no_run_uses() {
    use std::os::unix::fs::PermissionsExt;
    let h = Harness::new();
    h.signed_in();
    let started = h.drive();
    // The record's directory takes no new file, so its replacement fails. The
    // vault's own directory under it still does.
    let mode = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(h.tmp.path(), mode).unwrap();
    };
    mode(0o500);
    let failed = sign_in_to_another(&h);
    mode(0o700);
    failed.unwrap_err();
    assert_eq!(token_json(&h)["extra"]["google_account"], ANOTHER);
    let record = h.profiles().get(&name(PROFILE)).unwrap().unwrap();
    assert_eq!(record.account.as_deref(), Some(ACCOUNT));
    for drive in [&started, &h.drive()] {
        refused_for_the_account(&h, drive);
    }
}

/// The account stays in the entry through a refresh. An entry that does not say
/// it, as an earlier release's sign-in or one that a refresh dropped it from, is
/// the record's account and works.
#[test]
fn an_entry_without_its_account_is_the_records() {
    let h = Harness::new();
    h.signed_in();
    let before = token_json(&h);
    h.fake.expire_access_token();
    h.drive().about().unwrap();
    let after = token_json(&h);
    assert_ne!(before["access_token"], after["access_token"]);
    assert_eq!(after["extra"]["google_account"], ACCOUNT);

    let mut dropped = after;
    dropped.as_object_mut().unwrap().remove("extra");
    let entry = token_entry(&name(PROFILE));
    h.vault().put_json(&entry, &dropped).unwrap();
    let started = h.drive();
    started.about().unwrap();
    h.fake.expire_access_token();
    started.about().unwrap();
    // It is still compared, with what the record says now.
    let mut record = h.profiles().get(&name(PROFILE)).unwrap().unwrap();
    record.account = Some(ANOTHER.into());
    h.profiles().put(&name(PROFILE), &record).unwrap();
    refused_for_the_account(&h, &started);
}

/// What an earlier release (v0.43.0 to v0.55.0 have the same `TokenSet`) reads a
/// token entry as: the same members, the unknown ones in `extra`.
#[test]
fn an_earlier_release_reads_the_entry() {
    #[derive(serde::Deserialize, serde::Serialize)]
    struct Earlier {
        access_token: String,
        token_type: String,
        refresh_token: Option<String>,
        expires_at: Option<u64>,
        scope: Option<String>,
        id_token: Option<String>,
        obtained_at: u64,
        #[serde(default)]
        extra: serde_json::Map<String, serde_json::Value>,
    }
    let h = Harness::new();
    h.signed_in();
    let entry = token_entry(&name(PROFILE));
    let read: Earlier = h.vault().get_json(&entry).unwrap().unwrap();
    assert!(read.refresh_token.is_some());
    // Written back by its refresh, the account is still there.
    h.vault().put_json(&entry, &read).unwrap();
    assert_eq!(token_json(&h)["extra"]["google_account"], ACCOUNT);
    h.drive().about().unwrap();
}

/// The first revocation fails, and the sign-in another command stored meanwhile,
/// to another account, is revoked: the error names the account whose grant is left.
#[test]
fn a_failed_revocation_names_its_own_account() {
    let h = Harness::new();
    h.signed_in();
    let mut theirs = token_json(&h);
    theirs["refresh_token"] = h.fake.access_token().into();
    theirs["extra"]["google_account"] = ANOTHER.into();
    h.fake
        .fail_next("POST /revoke", 503, "backendError", 1, When::Before);

    // Another command has the lock until this one has deleted the first.
    let vault = h.vault();
    let lock = RefreshLock::at(h.tmp.path().join("refresh.lock"));
    let (held, holding) = std::sync::mpsc::channel();
    let other = std::thread::spawn(move || {
        let entry = token_entry(&name(PROFILE));
        lock.hold(|| {
            held.send(()).unwrap();
            while vault.contains(&entry)? {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            vault.put_json(&entry, &theirs)
        })
        .unwrap();
    });
    holding.recv().unwrap();
    let e = run(&h, logout(true, false), PROFILE).unwrap_err();
    other.join().unwrap();
    assert_eq!(h.fake.revoked().len(), 1);
    let said = [e.message(), e.remedy().unwrap()];
    assert!(said.iter().all(|s| s.contains(ACCOUNT)));
    assert!(said.iter().all(|s| !s.contains(ANOTHER)));
    assert!(!h.vault().contains(&token_entry(&name(PROFILE))).unwrap());
}

/// Keys whose item does not delete.
struct Undeletable(Arc<MemoryKeys>);

impl KeyStore for Undeletable {
    fn get(&self, account: &str) -> Result<Option<pk_cli_secrets::Secret>, CliError> {
        self.0.get(account)
    }
    fn set(&self, account: &str, value: &pk_cli_secrets::Secret) -> Result<(), CliError> {
        self.0.set(account, value)
    }
    fn delete(&self, _: &str) -> Result<bool, CliError> {
        Err(CliError::Keychain("the key item does not delete".into()))
    }
}

/// The removal fails once the token is gone: the grant is revoked all the
/// same, the removal's error is returned, and a second run finishes it.
#[test]
fn a_removal_that_fails_does_not_keep_the_grant() {
    let h = Harness::new();
    h.sign_in("home");
    let err = h
        .cli()
        .with_vault(Vault::new(
            Arc::new(Undeletable(Arc::clone(&h.keys))),
            h.tmp.path().join("vault"),
        ))
        .run(&logout(true, true), Some("home"), true, false)
        .unwrap_err();
    assert!(err.message().contains("does not delete"), "{err}");
    assert_eq!(h.fake.revoked().len(), 1);
    assert!(h.profiles().get(&name("home")).unwrap().is_some());
    run(&h, logout(true, true), "home").unwrap();
    assert_eq!(h.profiles().get(&name("home")).unwrap(), None);
    assert!(!h.has_key());
    assert_eq!(h.fake.revoked().len(), 1);
}

/// A lock that cannot be made does not either.
#[test]
fn an_unusable_lock_does_not_keep_the_sign_in_on_the_machine() {
    for command in removals() {
        let h = Harness::new();
        h.sign_in("home");
        let file = h.tmp.path().join("a-file");
        std::fs::write(&file, "").unwrap();
        h.cli()
            .with_lock(file.join("refresh.lock"))
            .run(&command, Some("home"), true, false)
            .unwrap();
        assert!(!h.vault().contains(&token_entry(&name("home"))).unwrap());
    }
}

/// What another terminal does to `home` while a command waits for a person.
#[derive(Debug, Clone, Copy)]
enum Meanwhile {
    Removed,
    SignedInAgain,
    LoggedOut,
}

/// `command` as `home`, with `what` done while its browser is open or the
/// other CLI's vault is being opened.
fn changed_meanwhile(h: &Harness, command: &DriveCommand, what: Meanwhile) -> Result<(), CliError> {
    let other = Elsewhere::signed_in(h, &["personal"]);
    h.sign_in("home");
    let change = |cli: DriveCli, profiles: ProfileStore| {
        move || match what {
            Meanwhile::Removed => cli
                .run(&logout(false, true), Some("home"), true, false)
                .unwrap(),
            Meanwhile::LoggedOut => cli
                .run(&logout(false, false), Some("home"), true, false)
                .unwrap(),
            Meanwhile::SignedInAgain => {
                let mut record = profiles.get(&name("home")).unwrap().unwrap();
                record.signed_in_at = Some("2030-01-02T03:04:05Z".into());
                profiles.put(&name("home"), &record).unwrap();
            }
        }
    };
    let in_browser = change(h.cli(), h.profiles());
    let in_other = change(h.cli(), h.profiles());
    let (keys, dir) = (Arc::clone(&other.keys), other.dir.clone());
    h.cli()
        .with_browser(move |url| {
            in_browser();
            let url = url.to_string();
            std::thread::spawn(move || {
                let _ = reqwest::blocking::get(url);
            });
            true
        })
        .with_other_cli(move |_| {
            in_other();
            Ok(OtherCli::new(
                Vault::new(Arc::clone(&keys), dir.join("vault")),
                ProfileStore::at(dir.join("drive.json")),
            ))
        })
        .run(command, Some("home"), true, false)
}

#[test]
fn a_sign_in_or_import_stores_nothing_over_a_record_that_changed() {
    let import = DriveCommand::Client(ClientCommand::Import {
        file: None,
        stdin: false,
        from_profile: None,
        from_cli: Some("othercli".into()),
        cli_profile: Some("personal".into()),
        overwrite: true,
    });
    for command in [login(), import] {
        let h = Harness::new();
        let err = changed_meanwhile(&h, &command, Meanwhile::Removed).unwrap_err();
        assert_eq!(err.exit_code(), 1, "{command:?}: {err}");
        assert!(err.message().contains("nothing was stored"), "{err}");
        assert_eq!(h.profiles().get(&name("home")).unwrap(), None);
        for entry in [client_entry(&name("home")), token_entry(&name("home"))] {
            assert!(!h.vault().contains(&entry).unwrap(), "{entry} was stored");
        }
        assert!(!h.has_key());

        let h = Harness::new();
        let err = changed_meanwhile(&h, &command, Meanwhile::SignedInAgain).unwrap_err();
        assert_eq!(err.exit_code(), 1, "{command:?}: {err}");
        let record = h.profiles().get(&name("home")).unwrap().unwrap();
        assert_eq!(record.signed_in_at.as_deref(), Some("2030-01-02T03:04:05Z"));

        // A plain logout leaves the record, and so does not count.
        let h = Harness::new();
        changed_meanwhile(&h, &command, Meanwhile::LoggedOut).unwrap();
    }
}

/// An entry from before v0.56.0 names no account. `status` writes it, once Google
/// says that it is the record's, and nothing else.
#[test]
fn status_names_the_account_in_an_entry_that_names_none() {
    let h = Harness::new();
    h.signed_in();
    let name = ProfileName::parse(PROFILE).unwrap();
    let entry = token_entry(&name);
    let unnamed = || {
        let mut tokens = token_json(&h);
        tokens["extra"]
            .as_object_mut()
            .unwrap()
            .remove("google_account");
        h.vault().put_json(&entry, &tokens).unwrap();
        token_json(&h)
    };
    let status = |local: bool| run(&h, DriveCommand::Status(StatusArgs { local }), PROFILE);
    let before = unnamed();
    status(true).unwrap();
    assert_eq!(token_json(&h), before, "not asked of Google");
    status(false).unwrap();
    let after = token_json(&h);
    assert_eq!(after["extra"]["google_account"], ACCOUNT);
    assert_eq!(after["access_token"], before["access_token"]);
    assert_eq!(after["refresh_token"], before["refresh_token"]);
    // Another account's sign-in is not given the record's name.
    let before = unnamed();
    h.fake.sign_in_as("someone-else@example.test");
    status(false).unwrap();
    assert_eq!(token_json(&h), before);
}

// ── byte ranges ─────────────────────────────────────────────────────────

const MIB: usize = 1024 * 1024;

fn ranges(texts: &[&str]) -> Vec<ByteRange> {
    texts.iter().map(|t| ByteRange::parse(t).unwrap()).collect()
}

/// `asked` of the file at `rel`: what was written, and how it ended.
fn read_ranges(d: &Drive, rel: &str, asked: &[ByteRange]) -> (Vec<u8>, Result<(), CliError>) {
    let mut out = Vec::new();
    let end = d
        .ranges(rel, asked)
        .and_then(|r| r.expect("a file is there").write_to(&mut out));
    (out, end)
}

/// Bytes that differ from place to place, so a wrong offset shows.
fn pattern(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i % 251) as u8 ^ (i >> 12) as u8)
        .collect()
}

#[test]
fn ranges_come_back_one_after_another_in_the_order_asked() {
    let h = Harness::new();
    h.signed_in();
    let id = h.fake.add_file(ROOT_ID, "a.zip", b"0123456789");
    let asked = ranges(&["-3", "0-1", "4-4", "8-", "0-1"]);
    let (got, end) = read_ranges(&h.drive(), "a.zip", &asked);
    end.unwrap();
    assert_eq!(got, b"7890148901");

    // By the file's own id, and what is known before a byte is read.
    let d = h.drive_at(&DriveSpec::new(ProfileName::parse(PROFILE).unwrap(), id).unwrap());
    h.fake.clear_requests();
    let r = d.ranges("", &asked).unwrap().unwrap();
    assert_eq!((r.file_size(), r.total()), (10, 10));
    assert_eq!(r.spans()[0], 7..10);
    assert_eq!(r.file().name, "a.zip");
    assert_eq!(downloads(&h.fake.requests()), 0);
    let mut again = Vec::new();
    r.write_to(&mut again).unwrap();
    assert_eq!(again, got);
    // One request a range, and the version looked at before and after.
    let log = h.fake.requests();
    assert_eq!((downloads(&log), log.len()), (5, 7), "{log:?}");
    assert!(h.drive().ranges("none.zip", &asked).unwrap().is_none());
}

#[test]
fn many_small_ranges_run_side_by_side_and_keep_their_order() {
    let h = Harness::new();
    h.signed_in();
    let body = pattern(300_000);
    h.fake.add_file(ROOT_ID, "a.zip", &body);
    let asked: Vec<ByteRange> = (0..200u64)
        .map(|i| (i * 7919) % 299_000)
        .map(|start| ByteRange::Between {
            start,
            end: start + 999,
        })
        .collect();
    let want: Vec<u8> = asked
        .iter()
        .flat_map(|r| {
            let s = r.within(300_000).unwrap();
            body[s.start as usize..s.end as usize].to_vec()
        })
        .collect();
    h.fake.latency(std::time::Duration::from_millis(3));
    h.fake.clear_requests();
    // Some fail first, which must not move a byte.
    h.fake
        .fail_next("alt=media", 503, "backendError", 5, When::Before);
    h.fake
        .fail_next("alt=media", 403, "userRateLimitExceeded", 5, When::Before);
    let (got, end) = read_ranges(&h.drive(), "a.zip", &asked);
    end.unwrap();
    assert!(got == want, "the bytes differ");
    let peak = h.fake.peak_in_flight();
    assert!((2..=MAX_TRANSFERS).contains(&peak), "peak {peak}");

    h.fake.clear_requests();
    let (got, end) = read_ranges(&h.drive().transfers(1), "a.zip", &asked[..20]);
    end.unwrap();
    assert_eq!(got, want[..20_000]);
    assert_eq!(h.fake.peak_in_flight(), 1);
}

#[test]
fn a_long_range_is_read_in_pieces_and_goes_on_from_the_byte_it_reached() {
    let h = Harness::new();
    h.signed_in();
    let body = pattern(20 * MIB);
    let id = h.fake.add_file(ROOT_ID, "a.zip", &body);
    let d = h.drive().transfers(1);
    h.fake.clear_requests();
    h.fake
        .next_download(&id, 1, DownloadFault::CutAfter(3 * MIB));
    let (got, end) = read_ranges(&d, "a.zip", &ranges(&["1000-"]));
    end.unwrap();
    assert!(got == body[1000..], "the bytes differ");
    let asked = h.fake.ranges_asked();
    let first = 1000 + 8 * MIB;
    assert_eq!(asked.len(), 4, "{asked:?}");
    assert_eq!(asked[0], format!("bytes=1000-{}", first - 1));
    assert_eq!(asked[1], format!("bytes={first}-{}", first + 8 * MIB - 1));
    // Some of what was sent before the drop may be lost with the connection,
    // but the next request starts where the bytes in hand end, not over.
    let resumed: usize = asked[2]
        .trim_start_matches("bytes=")
        .split('-')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(resumed > first && resumed <= first + 3 * MIB, "{asked:?}");
}

#[test]
fn a_line_that_keeps_dropping_is_given_up_only_when_it_brings_nothing() {
    let h = Harness::new();
    h.signed_in();
    let body = pattern(4 * MIB);
    let id = h.fake.add_file(ROOT_ID, "a.zip", &body);
    let d = h.drive().transfers(1);
    // More drops than there are attempts, each after some progress.
    for _ in 0..12 {
        h.fake
            .next_download(&id, 0, DownloadFault::CutAfter(300_000));
    }
    let (got, end) = read_ranges(&d, "a.zip", &ranges(&["0-"]));
    end.unwrap();
    assert!(got == body, "the bytes differ");

    for _ in 0..12 {
        h.fake.next_download(&id, 0, DownloadFault::CutAfter(0));
    }
    h.fake.clear_requests();
    let (got, end) = read_ranges(&d, "a.zip", &ranges(&["0-99"]));
    let e = end.unwrap_err();
    assert_eq!((e.exit_code(), got.len()), (5, 0), "{e}");
    assert_eq!(h.fake.ranges_asked().len(), 7);
}

#[test]
fn a_range_past_the_end_fetches_nothing() {
    let h = Harness::new();
    h.signed_in();
    h.fake.add_file(ROOT_ID, "a.zip", b"0123456789");
    h.fake.add_file(ROOT_ID, "empty", b"");
    h.fake.clear_requests();
    for (rel, bad) in [
        ("a.zip", "5-10"),
        ("a.zip", "10-"),
        ("a.zip", "-11"),
        ("empty", "0-"),
    ] {
        let (got, end) = read_ranges(
            &h.drive(),
            rel,
            &ranges(&["0-0", bad][usize::from(rel == "empty")..]),
        );
        let e = end.unwrap_err();
        assert_eq!(e.reason(), Some(reason::RANGE_BEYOND_END), "{bad}: {e}");
        assert_eq!((e.exit_code(), got.len()), (2, 0));
        let size = if rel == "empty" {
            "0 bytes"
        } else {
            "10 bytes"
        };
        assert!(
            e.message().contains(bad) && e.message().contains(size),
            "{e}"
        );
    }
    assert_eq!(downloads(&h.fake.requests()), 0);
}

#[test]
fn an_answer_that_is_not_the_range_asked_for_is_refused() {
    let h = Harness::new();
    h.signed_in();
    let id = h.fake.add_file(ROOT_ID, "a.zip", b"0123456789");
    for (fault, says) in [
        (DownloadFault::WholeFile, "with 200, not 206"),
        (DownloadFault::OneByteMore, "sent more bytes than"),
        (
            DownloadFault::ContentRange("bytes 3-6/10".into()),
            "bytes 3-6/10",
        ),
        (
            DownloadFault::ContentRange("bytes 2-5/*".into()),
            "bytes 2-5/*",
        ),
        (
            DownloadFault::ContentRange(String::new()),
            "Content-Range ``",
        ),
    ] {
        h.fake.next_download(&id, 0, fault.clone());
        let (got, end) = read_ranges(&h.drive(), "a.zip", &ranges(&["2-5"]));
        let e = end.unwrap_err();
        assert_eq!((e.exit_code(), got.len()), (5, 0), "{fault:?}: {e}");
        assert!(e.message().contains(says), "{fault:?}: {e}");
    }
}

#[test]
fn a_file_that_changes_while_it_is_read_is_an_error() {
    let h = Harness::new();
    h.signed_in();
    let d = h.drive().transfers(1);
    let asked = ranges(&["0-1", "2-3", "8-9"]);
    // The same size, longer, and too short for the last range.
    for other in ["abcdefghij", "abcdefghijk", "abcde"] {
        let id = h.fake.add_file(ROOT_ID, other, b"0123456789");
        h.fake
            .next_download(&id, 1, DownloadFault::ReplacedBy(other.into()));
        let (got, end) = read_ranges(&d, other, &asked);
        let e = end.unwrap_err();
        assert_eq!(e.reason(), Some(reason::FILE_CHANGED), "{other}: {e}");
        assert_eq!(e.exit_code(), 5);
        assert!(got.starts_with(b"01"), "{other}");
    }

    // A rename while it is read changes no byte.
    h.fake.add_file(ROOT_ID, "a.zip", b"0123456789");
    let r = d.ranges("a.zip", &asked).unwrap().unwrap();
    h.drive().move_to("a.zip", "b.zip").unwrap();
    let mut got = Vec::new();
    r.write_to(&mut got).unwrap();
    assert_eq!(got, b"012389");
}

#[test]
fn a_token_that_runs_out_between_ranges_is_renewed() {
    let h = Harness::new();
    h.signed_in();
    h.fake.add_file(ROOT_ID, "a.zip", b"0123456789");
    let d = h.drive();
    let r = d
        .ranges("a.zip", &ranges(&["0-4", "5-9"]))
        .unwrap()
        .unwrap();
    h.fake.expire_access_token();
    let mut got = Vec::new();
    r.write_to(&mut got).unwrap();
    assert_eq!(got, b"0123456789");
}

#[test]
fn ranges_of_what_has_no_bytes_are_refused() {
    let h = Harness::new();
    h.signed_in();
    h.fake.add_folder(ROOT_ID, "dir");
    h.fake.add_google_doc(ROOT_ID, "Notes");
    let asked = ranges(&["0-1"]);
    let e = h.drive().ranges("dir", &asked).unwrap_err();
    assert_eq!((e.exit_code(), e.reason()), (2, Some(reason::NOT_A_FILE)));
    let e = h.drive().ranges("Notes", &asked).unwrap_err();
    assert_eq!(
        (e.exit_code(), e.reason()),
        (2, Some(reason::GOOGLE_DOCUMENT))
    );
    let gone = DriveSpec::new(ProfileName::parse(PROFILE).unwrap(), "1NoSuchFile").unwrap();
    assert_eq!(
        h.drive_at(&gone)
            .ranges("", &asked)
            .unwrap_err()
            .exit_code(),
        4
    );
}

/// `owned` lists what the account owns wherever it is: in My Drive, in a
/// folder of another account, in no folder, and in the trash, each with the
/// storage it takes; nothing another account owns.
#[test]
fn owned_lists_every_item_of_the_account_with_its_storage() {
    let h = Harness::new();
    h.signed_in();
    let top = h.fake.add_file(MY_DRIVE, "top.bin", b"12345");
    let theirs = h.fake.add_folder(MY_DRIVE, "theirs");
    h.fake.owned_by_another(&theirs);
    let inside = h.fake.add_file(&theirs, "mine-in-theirs.bin", b"abc");
    let gone = h.fake.add_file(MY_DRIVE, "gone.bin", b"xy");
    h.fake.trash(&gone);
    let doc = h.fake.add_google_doc(MY_DRIVE, "notes");
    // Two items a page, so every page is read.
    h.fake.page_size(2);
    let owned = h.drive().owned().unwrap();
    let (my_drive, items) = (owned.my_drive, owned.items);
    assert_eq!(
        h.fake
            .requests()
            .iter()
            .filter(|r| r.contains("owners"))
            .count(),
        items.len().div_ceil(2)
    );
    assert_eq!(my_drive, MY_DRIVE);
    let of = |id: &str| items.iter().find(|i| i.file.id == id);
    assert_eq!(of(&top).unwrap().quota_bytes(), 5);
    assert_eq!(of(&inside).unwrap().file.parents, vec![theirs.clone()]);
    assert!(of(&gone).unwrap().file.trashed);
    assert_eq!(of(&gone).unwrap().quota_bytes(), 2);
    assert_eq!(of(&doc).unwrap().quota_bytes(), 0);
    assert!(of(&theirs).is_none());
    let q = h
        .fake
        .requests()
        .into_iter()
        .find(|r| r.contains("owners"))
        .expect("an owners query");
    assert!(q.contains("q='me' in owners&"), "{q}");
}
