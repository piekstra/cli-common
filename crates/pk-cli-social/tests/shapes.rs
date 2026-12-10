//! Every `social/v1` document reads into its type and writes back unchanged,
//! extras and `null` counts included.

use pk_cli_social::{
    mark_answered, schema, unanswered, Account, Comment, CommentReply, CountsSnapshot, Document,
    Paged, Post, PostCreate, Unanswered,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
}

fn round_trip<T: Serialize + DeserializeOwned>(name: &str) -> T {
    let v = fixture(name);
    let typed: T = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&typed).unwrap(),
        v,
        "{name} must write back unchanged"
    );
    typed
}

#[test]
fn every_document_writes_back_unchanged() {
    let posts: Paged<Post> = round_trip("post-list.json");
    assert_eq!(posts.schema, schema::POST_LIST);
    assert_eq!(posts.warnings[0].code, "public-only");
    let post: Document<Post> = round_trip("post.json");
    assert_eq!(post.schema, schema::POST);
    let accounts: Paged<Account> = round_trip("account-list.json");
    assert_eq!(accounts.schema, schema::ACCOUNT_LIST);
    let comments: Paged<Comment> = round_trip("comment-list.json");
    assert_eq!(comments.schema, schema::COMMENT_LIST);
    let waiting: Unanswered = round_trip("comment-unanswered.json");
    assert_eq!(waiting.schema, schema::COMMENT_UNANSWERED);
    let reply: CommentReply = round_trip("comment-reply.json");
    assert_eq!(reply.schema, schema::COMMENT_REPLY);
    let created: PostCreate = round_trip("post-create.json");
    assert_eq!(created.schema, schema::POST_CREATE);
    let history: Paged<CountsSnapshot> = round_trip("counts-snapshot-list.json");
    assert_eq!(history.schema, schema::COUNTS_SNAPSHOT_LIST);
}

#[test]
fn every_post_and_account_emits_all_its_counts() {
    for item in fixture("post-list.json")["items"].as_array().unwrap() {
        for k in ["views", "likes", "comments", "shares", "saves"] {
            assert!(item.get(k).is_some(), "{} lacks {k}", item["id"]);
        }
    }
    for item in fixture("account-list.json")["items"].as_array().unwrap() {
        for k in ["followers", "following", "posts"] {
            assert!(item.get(k).is_some(), "{} lacks {k}", item["id"]);
        }
    }
}

#[test]
fn not_reported_and_zero_stay_apart() {
    let posts: Paged<Post> = serde_json::from_value(fixture("post-list.json")).unwrap();
    let yt = &posts.items[1].counts;
    assert_eq!((yt.views, yt.shares), (Some(0), None));
    assert!(
        posts.items[2].counts.views.is_none(),
        "a scheduled post has no counts yet"
    );
    assert_eq!(posts.items[1].extra["duration_seconds"], 15);
}

#[test]
fn answered_is_derived_the_same_way_the_fixture_says() {
    let mut comments: Paged<Comment> =
        serde_json::from_value(fixture("comment-list.json")).unwrap();
    let want = comments.items.clone();
    for t in &mut comments.items {
        t.answered = None;
        t.our_reply = None;
        for r in &mut t.replies {
            r.answered = None;
            r.our_reply = None;
        }
        mark_answered(t);
    }
    assert_eq!(comments.items, want);
    let waiting: Vec<String> = comments
        .items
        .iter()
        .filter_map(|t| unanswered(t).map(|c| c.comment_id.clone()))
        .collect();
    let report: Unanswered = serde_json::from_value(fixture("comment-unanswered.json")).unwrap();
    let listed: Vec<String> = report
        .unanswered
        .iter()
        .map(|w| w.comment_id.clone())
        .collect();
    assert_eq!(waiting, listed);
}
