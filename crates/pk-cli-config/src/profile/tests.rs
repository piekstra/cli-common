use super::*;

fn name(s: &str) -> ProfileName {
    ProfileName::parse(s).unwrap()
}

fn two() -> Profiles {
    let mut p = Profiles::new();
    p.add(name("adult2"));
    p.add(name("adult1"));
    p
}

#[test]
fn names_are_lowercase_letters_digits_dash_and_underscore() {
    for ok in [
        "adult1",
        "a",
        "1st",
        "kid_one",
        "kid-one",
        &"x".repeat(MAX_LEN),
    ] {
        assert!(ProfileName::parse(ok).is_ok(), "{ok}");
    }
    for bad in [
        "",
        "Adult1",
        "adult 1",
        "a/b",
        "a%2Fb",
        "-a",
        "_a",
        "é",
        &"x".repeat(MAX_LEN + 1),
    ] {
        let err = ProfileName::parse(bad).unwrap_err();
        assert_eq!(err.exit_code(), 2, "{bad}");
    }
}

#[test]
fn a_missing_profile_is_exit_2_and_lists_the_configured_ones() {
    for given in [None, Some("")] {
        let err = require(given, &two(), "ex").unwrap_err();
        assert_eq!(err.exit_code(), 2);
        let text = err.to_string();
        assert!(text.contains("--profile <NAME>"), "{text}");
        assert!(text.contains("no default profile"), "{text}");
        assert!(text.contains("profiles: adult1, adult2"), "{text}");
        assert_eq!(err.remedy(), Some("pass one, e.g. `ex --profile <NAME> …`"));
    }
}

#[test]
fn a_lone_profile_is_never_picked() {
    let mut one = Profiles::new();
    one.add(name("adult1"));
    let err = require(None, &one, "ex").unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(err.to_string().contains("profiles: adult1"), "{err}");
}

#[test]
fn with_none_configured_the_remedy_is_profiles_add() {
    let err = require(None, &Profiles::new(), "ex").unwrap_err();
    assert_eq!(err.exit_code(), 2);
    let remedy = err.remedy().unwrap();
    assert!(remedy.contains("`ex profiles add <NAME>`"), "{remedy}");
    assert!(remedy.contains("`ex profiles adopt <NAME>`"), "{remedy}");
    assert!(
        remedy.contains("kept a sign-in or data before it had profiles"),
        "{remedy}"
    );
    // A named profile on a CLI that has none: the same choice. Once one
    // exists, an unknown name is only added.
    let err = require(Some("owner1"), &Profiles::new(), "ex").unwrap_err();
    let remedy = err.remedy().unwrap();
    assert!(remedy.contains("`ex profiles adopt owner1`"), "{remedy}");
    let mut one = Profiles::new();
    one.add(ProfileName::parse("owner1").unwrap());
    let err = require(Some("owner2"), &one, "ex").unwrap_err();
    assert_eq!(err.remedy(), Some("add it with `ex profiles add owner2`"));
}

#[test]
fn the_flag_must_name_a_configured_profile() {
    let p = two();
    assert_eq!(require(Some("adult1"), &p, "ex").unwrap(), name("adult1"));
    let err = require(Some("adult3"), &p, "ex").unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(
        err.to_string()
            .contains("no profile `adult3`; configured: adult1, adult2"),
        "{err}"
    );
    let err = require(Some("Adult1"), &p, "ex").unwrap_err();
    assert_eq!(err.exit_code(), 2);
}

#[test]
#[allow(deprecated)]
fn the_old_environment_variable_is_refused_by_name_and_never_used() {
    let p = two();
    let err = resolve_from(None, Some("adult2"), "EX_PROFILE", &p, "ex").unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(
        err.to_string().contains("EX_PROFILE is no longer read"),
        "{err}"
    );
    assert_eq!(err.remedy(), Some("pass `--profile adult2` instead"));
    assert_eq!(
        resolve_from(Some("adult1"), Some("adult2"), "EX_PROFILE", &p, "ex").unwrap(),
        name("adult1")
    );
    assert!(resolve_from(None, None, "EX_PROFILE", &p, "ex").is_err());
}

#[test]
fn the_flag_parses_globally_and_has_no_environment_fallback() {
    use clap::Parser;
    #[derive(Parser)]
    struct Probe {
        #[command(flatten)]
        profile: ProfileArg,
        #[command(subcommand)]
        cmd: Sub,
    }
    #[derive(clap::Subcommand)]
    enum Sub {
        Go,
    }
    let probe = Probe::try_parse_from(["ex", "go", "--profile", "adult1"]).unwrap();
    assert!(matches!(probe.cmd, Sub::Go));
    assert_eq!(probe.profile.require(&two(), "ex").unwrap(), name("adult1"));
    let probe = Probe::try_parse_from(["ex", "go"]).unwrap();
    assert!(probe.profile.profile.is_none());
}

#[test]
fn rename_keeps_settings_and_refuses_clashes() {
    let mut p = two();
    p.set_settings(&name("adult2"), &serde_json::json!({"org": "o"}))
        .unwrap();
    p.rename(&name("adult2"), &name("parent")).unwrap();
    assert_eq!(
        p.names().map(ProfileName::as_str).collect::<Vec<_>>(),
        ["adult1", "parent"]
    );
    let back: serde_json::Value = p.settings(&name("parent")).unwrap();
    assert_eq!(back, serde_json::json!({"org": "o"}));
    assert_eq!(
        p.rename(&name("adult1"), &name("parent"))
            .unwrap_err()
            .exit_code(),
        2
    );
    assert_eq!(
        p.rename(&name("nobody"), &name("x"))
            .unwrap_err()
            .exit_code(),
        2
    );
}

#[test]
fn the_earlier_sign_in_is_adopted_once_and_found_by_name() {
    let mut p = two();
    assert!(p.adopt_legacy(name("adult1"), "token").is_err());
    assert!(p.adopt_legacy(name("owner1"), "token").unwrap());
    assert!(!p.adopt_legacy(name("owner1"), "token").unwrap());
    assert!(p.adopt_legacy(name("other"), "token").is_err());
    assert_eq!(p.legacy_credential(&name("owner1")), Some("token"));
    assert_eq!(p.legacy_credential(&name("adult1")), None);
    assert_eq!(p.legacy_owner(), Some(&name("owner1")));
    #[derive(Serialize, Deserialize, Default, PartialEq, Debug)]
    #[serde(deny_unknown_fields)]
    struct Strict {
        org: Option<String>,
    }
    p.set_settings(
        &name("owner1"),
        &Strict {
            org: Some("o".into()),
        },
    )
    .unwrap();
    assert_eq!(p.legacy_credential(&name("owner1")), Some("token"));
    assert_eq!(
        p.settings::<Strict>(&name("owner1"))
            .unwrap()
            .org
            .as_deref(),
        Some("o")
    );
    p.set_settings(
        &name("owner1"),
        &serde_json::json!({ LEGACY_KEY: "elsewhere" }),
    )
    .unwrap();
    assert_eq!(p.legacy_credential(&name("owner1")), Some("token"));
    p.rename(&name("owner1"), &name("owner")).unwrap();
    assert_eq!(p.legacy_credential(&name("owner")), Some("token"));
}

#[test]
fn profiles_keep_settings_and_serialise_as_an_object() {
    #[derive(Serialize, Deserialize, Default, PartialEq, Debug)]
    struct Settings {
        org: Option<String>,
    }
    let mut p = two();
    assert!(!p.add(name("adult1")));
    p.set_settings(
        &name("adult2"),
        &Settings {
            org: Some("o-1".into()),
        },
    )
    .unwrap();
    let json = serde_json::to_string(&p).unwrap();
    let storage = |n: &str| p.stored(&name(n)).unwrap().storage().to_string();
    assert_eq!(
        json,
        format!(
            r#"{{"adult1":{{"storage_name":"{}"}},"adult2":{{"org":"o-1","storage_name":"{}"}}}}"#,
            storage("adult1"),
            storage("adult2")
        )
    );
    let back: Profiles = serde_json::from_str(&json).unwrap();
    assert_eq!(
        back.settings::<Settings>(&name("adult2"))
            .unwrap()
            .org
            .as_deref(),
        Some("o-1")
    );
    assert_eq!(
        back.settings::<Settings>(&name("adult1")).unwrap(),
        Settings::default()
    );
    assert!(serde_json::from_str::<Profiles>(r#"{"Bad":{}}"#).is_err());
    assert!(p.remove(&name("adult1")) && !p.remove(&name("adult1")));
    assert!(p
        .set_settings(&name("adult1"), &Settings::default())
        .is_err());
}

#[test]
fn the_list_document_is_fixed() {
    let json = serde_json::to_value(two().list()).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "schema": "profile-list/v1",
            "profiles": [{"name": "adult1"}, {"name": "adult2"}]
        })
    );
    let empty = serde_json::to_value(Profiles::new().list()).unwrap();
    assert_eq!(
        empty,
        serde_json::json!({"schema": "profile-list/v1", "profiles": []})
    );
}

/// What `ConfigStore` writes.
fn file(p: &Profiles) -> Value {
    for_file(|| serde_json::to_value(p)).unwrap()
}

/// Profiles as an earlier release wrote them.
fn earlier() -> Profiles {
    serde_json::from_str(r#"{"adult1":{"org":"o-1"},"adult2":{}}"#).unwrap()
}

#[test]
fn a_profile_with_nothing_recorded_is_stored_under_its_name() {
    let p = earlier();
    let stored = p.stored(&name("adult1")).unwrap();
    assert_eq!(stored.storage().as_str(), "adult1");
    assert_eq!(p.stored(&name("adult3")).unwrap_err().exit_code(), 2);
}

#[test]
fn an_added_profile_is_stored_under_a_name_no_other_one_gets() {
    let mut p = Profiles::new();
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..50 {
        p.add(name("adult1"));
        let storage = p.stored(&name("adult1")).unwrap().storage().to_string();
        let (front, random) = storage.split_once('.').unwrap();
        assert_eq!(front, "adult1");
        assert_eq!(random.len(), 16);
        assert!(ProfileName::parse(&storage).is_err());
        assert!(seen.insert(storage));
        p.remove(&name("adult1"));
    }
    // The longest name still makes a storage name.
    let long = name(&"x".repeat(MAX_LEN));
    p.add(long.clone());
    p.stored(&long).unwrap();
}

#[test]
fn a_rename_keeps_the_storage_name_and_back_again_records_none() {
    let mut p = earlier();
    p.rename(&name("adult1"), &name("adult3")).unwrap();
    let storage = |p: &Profiles, n: &str| p.stored(&name(n)).unwrap().storage().to_string();
    assert_eq!(storage(&p, "adult3"), "adult1");
    // The freed name, taken by another profile and by a new one.
    p.rename(&name("adult2"), &name("adult1")).unwrap();
    assert_eq!(storage(&p, "adult1"), "adult2");
    p.add(name("adult2"));
    assert!(storage(&p, "adult2").starts_with("adult2."));
    p.remove(&name("adult2"));

    p.rename(&name("adult1"), &name("adult2")).unwrap();
    p.rename(&name("adult3"), &name("adult1")).unwrap();
    assert_eq!(p, earlier());
    assert_eq!(file(&p), serde_json::to_value(earlier()).unwrap());
}

#[test]
fn settings_neither_show_nor_change_the_storage_name() {
    let mut p = two();
    let before = p.stored(&name("adult1")).unwrap();
    p.set_settings(
        &name("adult1"),
        &serde_json::json!({"org": "o", STORAGE_KEY: "adult2"}),
    )
    .unwrap();
    assert_eq!(p.stored(&name("adult1")).unwrap(), before);
    let shown: Value = p.settings(&name("adult1")).unwrap();
    assert_eq!(shown, serde_json::json!({"org": "o"}));
}

#[test]
fn a_profile_is_found_again_by_its_storage_name_only() {
    let mut p = two();
    let started = p.stored(&name("adult1")).unwrap();
    assert_eq!(p.holder(&started).unwrap(), name("adult1"));
    p.rename(&name("adult1"), &name("adult3")).unwrap();
    assert_eq!(p.holder(&started).unwrap(), name("adult3"));
    p.remove(&name("adult3"));
    p.add(name("adult1"));
    let err = p.holder(&started).unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("`adult1` was removed"), "{err}");
}

/// A file edited by hand: no command runs as a profile whose storage is in
/// doubt, and the others still work.
#[test]
fn a_storage_name_in_doubt_is_refused() {
    let p: Profiles = serde_json::from_str(
        r#"{"a":{"storage_name":"b"},"b":{},"c":{"storage_name":"../x"},"d":{"storage_name":1},"e":{}}"#,
    )
    .unwrap();
    for bad in ["a", "b", "c", "d"] {
        let err = require(Some(bad), &p, "ex").unwrap_err();
        assert_eq!(err.exit_code(), 1, "{bad}: {err}");
        assert!(err.remedy().is_some());
    }
    assert!(require(Some("e"), &p, "ex").is_ok());
}

#[test]
fn the_key_older_releases_refuse_is_in_the_file_only_and_only_while_needed() {
    let mut p = earlier();
    assert!(file(&p).get(NEWER_KEY).is_none());
    p.add(name("adult3"));
    let written = for_file(|| serde_json::to_string(&p)).unwrap();
    // First, so it is what an older release's error is about.
    assert!(
        written.starts_with(&format!("{{\"{NEWER_KEY}\":{{}}")),
        "{written}"
    );

    let back: Profiles = serde_json::from_str(&written).unwrap();
    assert_eq!(back, p);
    assert_eq!(back.names().count(), 3);
    assert_eq!(back.list().profiles.len(), 3);
    let err = require(None, &back, "ex").unwrap_err();
    let text = err.to_string();
    assert!(text.contains("profiles: adult1, adult2, adult3 "), "{text}");
    assert!(!text.contains("newer"), "{text}");
    let shown = serde_json::to_value(&back).unwrap();
    assert_eq!(shown.as_object().unwrap().len(), 3);
    assert!(shown.get(NEWER_KEY).is_none());

    p.remove(&name("adult3"));
    assert!(file(&p).get(NEWER_KEY).is_none());
    // Nothing but the key is no profile.
    let none: Profiles = serde_json::from_value(serde_json::json!({ NEWER_KEY: {} })).unwrap();
    assert!(none.is_empty());
    assert_eq!(none, Profiles::new());
    assert_eq!(file(&none), serde_json::json!({}));
    let err = require(None, &none, "ex").unwrap_err();
    assert!(err.to_string().contains("no profile is configured"));
    // Any other key that is no name is still an error.
    assert!(serde_json::from_str::<Profiles>(r#"{"a newer key":{}}"#).is_err());
}

#[test]
fn a_cli_with_profiles_from_the_start_is_never_told_to_adopt() {
    for given in [None, Some("adult1")] {
        let err = require_without_adopt(given, &Profiles::new(), "ex").unwrap_err();
        let remedy = err.remedy().unwrap();
        assert!(remedy.contains("`ex profiles add "), "{remedy}");
        assert!(!remedy.contains("adopt"), "{remedy}");
    }
    assert!(require_without_adopt(Some("adult1"), &two(), "ex").is_ok());
}

#[test]
fn a_cli_says_what_the_flag_needs_and_how_to_sign_in() {
    struct Files;
    impl FlagHelp for Files {
        const ABOUT: &'static str = "The login. A command that reads takes this or --files.";
        const SIGN_IN: &'static str = "auth login --browser --profile <NAME>";
    }
    fn help<H: FlagHelp>() -> String {
        let cmd = <ProfileFlag<H> as clap::Args>::augment_args(clap::Command::new("ex"));
        let arg = cmd.get_arguments().next().unwrap();
        arg.get_help().unwrap().to_string()
    }
    assert_eq!(
        help::<Files>(),
        "The login. A command that reads takes this or --files. `profiles list` names them; \
         `auth login --browser --profile <NAME>` signs one in."
    );
    assert_eq!(
        Files::sign_in(&name("adult1")),
        "auth login --browser --profile adult1"
    );
    let default = help::<DefaultHelp>();
    assert!(default.contains("there is no default"), "{default}");
    assert!(
        default.contains("`auth login --profile <NAME>`"),
        "{default}"
    );
}

#[test]
fn a_sign_in_kept_under_another_profile_is_not_adopted() {
    // By storage name, which a rename leaves.
    let mut p: Profiles =
        serde_json::from_str(r#"{"home":{"storage_name":"work"},"upload":{}}"#).unwrap();
    let before = p.clone();
    let err = p.adopt_legacy(name("owner1"), "work/signin").unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(err.to_string().contains("under profile `home`"), "{err}");
    let remedy = err.remedy().unwrap();
    assert!(remedy.contains("add profile `owner1`"), "{remedy}");
    assert_eq!(err.reason(), Some(KEPT_UNDER_ANOTHER_PROFILE));
    assert_eq!(p, before);
    // Neither is under a profile: no prefix, and only the same letters.
    for free in [
        "work",
        "session",
        "workshop/signin",
        "elsewhere/work/signin",
    ] {
        assert!(
            p.clone().adopt_legacy(name("owner1"), free).unwrap(),
            "{free}"
        );
    }
    // One whose storage name does not read could be the one.
    let mut damaged: Profiles = serde_json::from_str(r#"{"home":{"storage_name":7}}"#).unwrap();
    let err = damaged.adopt_legacy(name("owner1"), "work/signin");
    assert_eq!(err.unwrap_err().exit_code(), 1);
    assert!(damaged.adopt_legacy(name("owner1"), "session").unwrap());

    // A pair an earlier release made stays, and each knows its part.
    let mut pair: Profiles =
        serde_json::from_str(r#"{"work":{},"owner1":{"legacy_credential":"work/signin"}}"#)
            .unwrap();
    assert!(!pair.adopt_legacy(name("owner1"), "work/signin").unwrap());
    let work = pair.stored(&name("work")).unwrap();
    assert_eq!(work.adopter_of("work/signin"), Some(&name("owner1")));
    assert_eq!(work.adopter_of("work/other"), None);
    let owner1 = pair.stored(&name("owner1")).unwrap();
    assert_eq!(owner1.adopter_of("work/signin"), None);
}
