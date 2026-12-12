use super::*;
use serde_json::json;

fn storage(s: &str) -> StorageName {
    StorageName::parse(s).unwrap()
}

/// `old` has one of each; a vault uses `drive` for something else.
fn found() -> Leftovers {
    let mut found = Leftovers::new("ex", &Profiles::new()).unwrap();
    found.entry(storage("old"));
    found.browser_profile(storage("old"));
    found.file(storage("old"));
    found.file(storage("old"));
    found.entry(storage("drive"));
    found.reserve("drive");
    found.unreadable(1);
    found
}

/// The documents other programs read.
#[test]
fn the_json_documents_keep_their_shape() {
    assert_eq!(
        serde_json::to_string(&found().list()).unwrap(),
        concat!(
            r#"{"schema":"profile-leftovers/v1","leftovers":[{"storage_name":"old","#,
            r#""entries":1,"browser_profile":true,"files":2}],"unreadable":1}"#
        )
    );
    assert_eq!(
        serde_json::to_string(&LeftoverRemoved::new(storage("old"))).unwrap(),
        r#"{"schema":"profile-leftover-removed/v1","storage_name":"old"}"#
    );
}

#[test]
fn the_table_has_the_document_s_fields() {
    let list = found().list();
    assert_eq!(
        rows(&list).unwrap(),
        [json!({"storage_name": "old", "entries": 1, "browser_profile": true, "files": 2})]
    );
    let item = value(&list.leftovers[0]).unwrap();
    assert_eq!(
        item.as_object().unwrap().keys().collect::<Vec<_>>(),
        Leftover::COLUMNS
    );
}

#[test]
fn the_question_says_what_goes() {
    assert_eq!(
        found().list().leftovers[0].what(),
        "1 vault entry, a browser profile, 2 files"
    );
}

/// Whichever comes first, the entries or the reservation.
#[test]
fn a_reserved_name_has_its_browser_profile_and_files_listed_and_no_entries() {
    let mut found = found();
    found.browser_profile(storage("drive"));
    found.entry(storage("drive"));
    let drive = &found.list().leftovers[0];
    assert_eq!(drive.storage_name, storage("drive"));
    assert_eq!((drive.entries, drive.browser_profile), (0, true));
}

/// Where the CLI ends sign-ins at the provider, another config's goes too.
#[test]
fn the_question_says_when_another_config_is_signed_out() {
    let left = found().list().leftovers.remove(0);
    let (quiet, ends) = (question(&left, false), question(&left, true));
    assert!(quiet.contains(left.storage_name.as_str()) && quiet.contains("another --config"));
    assert!(!quiet.contains("signed out"));
    assert!(ends.ends_with("which would be signed out too."), "{ends}");
}
