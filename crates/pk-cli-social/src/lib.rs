//! The social-platform profile (`social/v1`, SPEC v1.1 §1.8).
//!
//! CLIs that publish to a social platform and answer the people who comment
//! there (`pixoo community` for the Divoom gallery, `meta-cli` for Instagram,
//! a Facebook Page and Threads, `tiktok-cli`, `youtube-cli`) share one domain:
//! an account with followers, posts with their counts, and comments that wait
//! for an answer. This crate owns the shared shapes, so a consumer (a portal,
//! a watcher) reads every platform with one parser.
//!
//! Rules (see DESIGN.md §1.8 for the command spellings):
//! - Every document carries its schema tag (`post/v1`, `post-list/v1`, …), and
//!   a consumer refuses a tag it does not know: [`read`] checks it.
//! - Ids are strings, times RFC 3339, optional fields omitted, never null.
//! - **Counts are the exception**: a post's `views`, `likes`, `comments`,
//!   `shares`, `saves`, an account's `followers`, `following`, `posts` and a
//!   comment's `likes` are always emitted, an integer or `null` when the
//!   platform does not report that count. Never 0 for "not reported". A
//!   consumer reads an absent count as `null`.
//! - Nothing specific to one library or brand: what a post is *about* is the
//!   consumer's join, not a profile field. `labels` is opaque.
//! - "Answered" has one meaning everywhere: a comment by someone else is
//!   answered when a reply of ours comes after it in its thread
//!   ([`mark_answered`], [`unanswered`]).
//!
//! A CLI advertises the profile via `info`:
//! `CliInfo::new(...).with_profiles(&[pk_cli_social::PROFILE])`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The list envelope and range flags every profile `list` command uses.
pub use pk_cli_core::{ListWarning, Paged, RangeArgs};

/// Profile identifier for `cli-info/v1` `profiles`.
pub const PROFILE: &str = "social/v1";

/// The profile's schema tags. A list's tag is its record's with `-list`
/// (`Paged::new("post", items)` tags `post-list/v1`).
pub mod schema {
    pub const ACCOUNT: &str = "account/v1";
    pub const ACCOUNT_LIST: &str = "account-list/v1";
    pub const POST: &str = "post/v1";
    pub const POST_LIST: &str = "post-list/v1";
    pub const POST_CREATE: &str = "post-create/v1";
    pub const COMMENT: &str = "comment/v1";
    pub const COMMENT_LIST: &str = "comment-list/v1";
    pub const COMMENT_UNANSWERED: &str = "comment-unanswered/v1";
    pub const COMMENT_REPLY: &str = "comment-reply/v1";
    pub const COUNTS_SNAPSHOT: &str = "counts-snapshot/v1";
    pub const COUNTS_SNAPSHOT_LIST: &str = "counts-snapshot-list/v1";
    pub const ACCOUNT_SNAPSHOT: &str = "account-snapshot/v1";
    pub const ACCOUNT_SNAPSHOT_LIST: &str = "account-snapshot-list/v1";
}

/// The platform names the family's CLIs emit. An open set: a consumer shows
/// an unknown one as it is.
pub mod platform {
    pub const DIVOOM: &str = "divoom";
    pub const INSTAGRAM: &str = "instagram";
    pub const FACEBOOK: &str = "facebook";
    pub const THREADS: &str = "threads";
    pub const TIKTOK: &str = "tiktok";
    pub const YOUTUBE: &str = "youtube";
}

/// A post's `kind`. An open set.
pub mod kind {
    pub const REEL: &str = "reel";
    pub const VIDEO: &str = "video";
    pub const SHORT: &str = "short";
    pub const TEXT: &str = "text";
    pub const IMAGE: &str = "image";
    pub const CAROUSEL: &str = "carousel";
    pub const ANIMATION: &str = "animation";
}

/// A `post-create/v1` `status`. An open set.
pub mod status {
    pub const PUBLISHED: &str = "published";
    pub const SCHEDULED: &str = "scheduled";
    pub const PROCESSING: &str = "processing";
    pub const PRIVATE: &str = "private";
    pub const DRAFT: &str = "draft";
    pub const DRY_RUN: &str = "dry_run";
}

/// A record emitted on its own (`posts get`): the schema tag
/// first, then the record's fields. In a list the records carry no tag; the
/// envelope does.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Document<T> {
    pub schema: String,
    #[serde(flatten)]
    pub body: T,
}

impl<T> Document<T> {
    pub fn new(schema: &str, body: T) -> Self {
        Document {
            schema: schema.to_string(),
            body,
        }
    }
}

/// Why a document was not read: a tag other than the one expected, or a body
/// that does not match the profile's shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// The document carries another tag (`post/v2`, `comment/v1`), or none.
    Schema {
        expected: String,
        found: Option<String>,
    },
    /// The tag matched and the body did not.
    Shape(String),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Schema {
                expected,
                found: Some(found),
            } => {
                write!(f, "expected {expected}, got {found}")
            }
            ReadError::Schema {
                expected,
                found: None,
            } => {
                write!(
                    f,
                    "expected {expected}, got a document without a schema tag"
                )
            }
            ReadError::Shape(e) => write!(f, "does not match the profile: {e}"),
        }
    }
}

impl std::error::Error for ReadError {}

/// Read a document only when it carries `schema` (one of [`schema`]'s tags):
/// the consumer's side of "refuse a tag you do not know". The types alone
/// accept any tag, since their `schema` is a plain string.
pub fn read<T: serde::de::DeserializeOwned>(doc: &Value, schema: &str) -> Result<T, ReadError> {
    let found = doc.get("schema").and_then(Value::as_str);
    if found != Some(schema) {
        return Err(ReadError::Schema {
            expected: schema.to_string(),
            found: found.map(str::to_string),
        });
    }
    serde_json::from_value(doc.clone()).map_err(|e| ReadError::Shape(e.to_string()))
}

/// A post's counts, each `None` (emitted as `null`) when the platform does
/// not report it. A zero is a zero the platform reported.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostCounts {
    #[serde(default)]
    pub views: Option<u64>,
    #[serde(default)]
    pub likes: Option<u64>,
    #[serde(default)]
    pub comments: Option<u64>,
    #[serde(default)]
    pub shares: Option<u64>,
    #[serde(default)]
    pub saves: Option<u64>,
}

/// One of our posts (`post/v1`; items of `post-list/v1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Post {
    /// [`platform`]: `divoom`, `instagram`, `facebook`, `threads`, `tiktok`, `youtube`.
    pub platform: String,
    /// The platform's id for the post, as a string even when it is a number.
    pub id: String,
    /// The post's public address. Absent when the platform gives none (a
    /// private TikTok post from an unaudited app).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// RFC 3339. Absent while the post is scheduled or not yet out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
    /// RFC 3339, while the post waits for its publish time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_at: Option<String>,
    /// [`kind`]: `reel`, `video`, `short`, `text`, `image`, `carousel`, `animation`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The post's own title, where the platform has one apart from the caption.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    /// `public`, `private`, `unlisted`, `followers`, `draft`. An open set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<String>,
    /// Opaque labels the platform stores with the post (a video's tags).
    /// A consumer may show them; it never reads meaning into them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(flatten)]
    pub counts: PostCounts,
    /// The platform's own fields beyond the profile, passed through.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Post {
    pub fn new(platform: &str, id: impl Into<String>) -> Self {
        Post {
            platform: platform.to_string(),
            id: id.into(),
            url: None,
            published_at: None,
            scheduled_at: None,
            kind: None,
            title: None,
            caption: None,
            visibility: None,
            labels: Vec::new(),
            counts: PostCounts::default(),
            extra: Map::new(),
        }
    }
}

/// An account we post as (`account/v1`; items of `account-list/v1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub platform: String,
    pub id: String,
    /// The display name.
    pub name: String,
    /// The `@handle`, where the platform has one apart from the name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    /// The profile's public address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default)]
    pub followers: Option<u64>,
    #[serde(default)]
    pub following: Option<u64>,
    #[serde(default)]
    pub posts: Option<u64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Account {
    pub fn new(platform: &str, id: impl Into<String>, name: impl Into<String>) -> Self {
        Account {
            platform: platform.to_string(),
            id: id.into(),
            name: name.into(),
            handle: None,
            url: None,
            followers: None,
            following: None,
            posts: None,
            extra: Map::new(),
        }
    }
}

/// The first reply of ours after a comment, in its thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OurReply {
    pub comment_id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

/// A comment on one of our posts (`comment/v1`; items of `comment-list/v1`),
/// with the replies under it oldest first. A reply has the same shape and no
/// replies of its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub platform: String,
    pub post_id: String,
    pub comment_id: String,
    /// The author's display name or handle: someone else's words, shown as text.
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_id: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default)]
    pub likes: Option<u64>,
    /// Written by the account the CLI is signed in as. Required: a comment
    /// that does not say is refused rather than read as someone else's.
    pub yours: bool,
    /// On a comment not ours: whether a reply of ours comes after it in its
    /// thread. Absent when that cannot be told (the platform sent only some
    /// of the thread's replies and none of ours among them) and on our own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered: Option<bool>,
    /// The first reply of ours after it, when `answered`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub our_reply: Option<OurReply>,
    /// Our account liked it, where the platform reports that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub we_liked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The platform holds it for the owner's review before it shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_for_review: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replies: Vec<Comment>,
    /// The platform counts more replies than it sent.
    #[serde(default, skip_serializing_if = "is_false")]
    pub replies_cut: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Comment {
    pub fn new(
        platform: &str,
        post_id: impl Into<String>,
        comment_id: impl Into<String>,
        author: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Comment {
            platform: platform.to_string(),
            post_id: post_id.into(),
            comment_id: comment_id.into(),
            author: author.into(),
            author_id: None,
            text: text.into(),
            created_at: None,
            likes: None,
            yours: false,
            answered: None,
            our_reply: None,
            we_liked: None,
            url: None,
            held_for_review: None,
            replies: Vec::new(),
            replies_cut: false,
            extra: Map::new(),
        }
    }

    fn as_our_reply(&self) -> OurReply {
        OurReply {
            comment_id: self.comment_id.clone(),
            text: self.text.clone(),
            created_at: self.created_at.clone(),
        }
    }
}

/// Fill `answered` and `our_reply` on every comment in a thread that is not
/// ours: answered when a reply of ours comes after it (the root counts as
/// first, then its replies oldest first). Where none of ours follows and the
/// platform sent only some of the replies (`replies_cut`), `answered` stays
/// absent: ours may be among those not sent.
pub fn mark_answered(thread: &mut Comment) {
    let cut = thread.replies_cut;
    let mut next_ours: Option<OurReply> = None;
    for r in thread.replies.iter_mut().rev() {
        if r.yours {
            next_ours = Some(r.as_our_reply());
            r.answered = None;
            r.our_reply = None;
        } else {
            settle(r, &next_ours, cut);
        }
    }
    if thread.yours {
        thread.answered = None;
        thread.our_reply = None;
    } else {
        let ours = next_ours.clone();
        settle(thread, &ours, cut);
    }
}

fn settle(c: &mut Comment, next_ours: &Option<OurReply>, cut: bool) {
    match next_ours {
        Some(ours) => {
            c.answered = Some(true);
            c.our_reply = Some(ours.clone());
        }
        None => {
            c.answered = if cut { None } else { Some(false) };
            c.our_reply = None;
        }
    }
}

/// What waits for an answer in a thread: the last comment by someone else
/// after our last reply in it, if any. One per thread, since an answer to it
/// sits in the same thread as the comments before it. Replies must be oldest
/// first.
pub fn unanswered(thread: &Comment) -> Option<&Comment> {
    let mut waiting = (!thread.yours).then_some(thread);
    for r in &thread.replies {
        waiting = if r.yours { None } else { Some(r) };
    }
    waiting
}

/// One comment waiting for an answer, in `comment-unanswered/v1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    pub platform: String,
    pub post_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_url: Option<String>,
    /// The post's caption or title, cut to a line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post: Option<String>,
    /// The comment to answer: `comments reply <post_id> <comment_id>`.
    pub comment_id: String,
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_id: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    /// The thread has replies the platform did not send: one may be ours.
    #[serde(default)]
    pub replies_cut: bool,
}

impl Waiting {
    /// The row for `comment`, waiting in `thread` on `post`.
    pub fn new(post: &Post, thread: &Comment, comment: &Comment) -> Self {
        Waiting {
            platform: comment.platform.clone(),
            post_id: comment.post_id.clone(),
            post_url: post.url.clone(),
            post: post
                .title
                .clone()
                .or_else(|| post.caption.clone())
                .map(|t| one_line(&t, 80)),
            comment_id: comment.comment_id.clone(),
            author: comment.author.clone(),
            author_id: comment.author_id.clone(),
            text: comment.text.clone(),
            created_at: comment.created_at.clone(),
            replies_cut: thread.replies_cut,
        }
    }
}

/// A post whose comments could not be read, in `comment-unanswered/v1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedPost {
    pub post_id: String,
    pub error: String,
}

/// `comments unanswered` (`comment-unanswered/v1`): every comment waiting for
/// an answer across our posts. A post whose comments cannot be read is named
/// in `failed_posts` and the others are still checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unanswered {
    pub schema: String,
    /// Posts whose comments were read.
    pub posts_checked: u64,
    pub unanswered: Vec<Waiting>,
    /// Some posts or threads were cut short: the list may miss comments.
    pub truncated: bool,
    #[serde(default)]
    pub cut_posts: Vec<String>,
    #[serde(default)]
    pub failed_posts: Vec<FailedPost>,
}

impl Default for Unanswered {
    fn default() -> Self {
        Unanswered {
            schema: schema::COMMENT_UNANSWERED.to_string(),
            posts_checked: 0,
            unanswered: Vec::new(),
            truncated: false,
            cut_posts: Vec::new(),
            failed_posts: Vec::new(),
        }
    }
}

/// `comments reply` (`comment-reply/v1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommentReply {
    pub schema: String,
    pub platform: String,
    pub post_id: String,
    /// The comment answered.
    pub comment_id: String,
    /// The reply's own id; absent on a dry run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_id: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub dry_run: bool,
    /// With `--like`: whether the comment was (or, on a dry run, would be) liked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liked: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl CommentReply {
    /// The document for a reply to `comment_id` on `post_id`, tagged.
    pub fn new(
        platform: &str,
        post_id: impl Into<String>,
        comment_id: impl Into<String>,
        text: impl Into<String>,
        dry_run: bool,
    ) -> Self {
        CommentReply {
            schema: schema::COMMENT_REPLY.to_string(),
            platform: platform.to_string(),
            post_id: post_id.into(),
            comment_id: comment_id.into(),
            reply_id: None,
            text: text.into(),
            url: None,
            dry_run,
            liked: None,
            extra: Map::new(),
        }
    }
}

/// `posts create` (`post-create/v1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PostCreate {
    pub schema: String,
    pub platform: String,
    /// Absent on a dry run, and where the platform gives none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// [`status`]: `published`, `scheduled`, `processing`, `private`, `draft`, `dry_run`.
    /// `dry_run` exactly when `dry_run` is true.
    pub status: String,
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    /// The video file posted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl PostCreate {
    /// The document for a post on `platform` with the `status` the platform
    /// reported ([`status`]), tagged. `dry_run` follows from it: true exactly
    /// when the status is `dry_run`, so the two cannot disagree.
    pub fn new(platform: &str, status: &str) -> Self {
        PostCreate {
            schema: schema::POST_CREATE.to_string(),
            platform: platform.to_string(),
            id: None,
            url: None,
            status: status.to_string(),
            dry_run: status == status::DRY_RUN,
            scheduled_at: None,
            caption: None,
            video: None,
            extra: Map::new(),
        }
    }
}

/// A post's counts at one time (`counts-snapshot/v1`), as a consumer that
/// keeps history records them. The platforms report current counts only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountsSnapshot {
    pub platform: String,
    pub post_id: String,
    /// RFC 3339: when the counts were read.
    pub at: String,
    #[serde(flatten)]
    pub counts: PostCounts,
}

/// An account's counts at one time (`account-snapshot/v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSnapshot {
    pub platform: String,
    pub account_id: String,
    pub at: String,
    #[serde(default)]
    pub followers: Option<u64>,
    #[serde(default)]
    pub following: Option<u64>,
    #[serde(default)]
    pub posts: Option<u64>,
}

/// `s` on one line, at most `max` characters, ending in `…` when cut.
pub fn one_line(s: &str, max: usize) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if max == 0 {
        return String::new();
    }
    if flat.chars().count() <= max {
        return flat;
    }
    let mut cut: String = flat.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn by(author: &str, id: &str, yours: bool) -> Comment {
        let mut c = Comment::new(platform::DIVOOM, "900001", id, author, format!("text {id}"));
        c.yours = yours;
        c
    }

    #[test]
    fn counts_a_platform_does_not_report_are_null_never_zero() {
        let mut p = Post::new(platform::TIKTOK, "7");
        p.counts.views = Some(0);
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["views"], json!(0));
        for k in ["likes", "comments", "shares", "saves"] {
            assert!(
                v.get(k).is_some_and(Value::is_null),
                "{k} must be emitted as null"
            );
        }
        assert!(v.get("url").is_none(), "other optional fields are omitted");
        assert!(v.get("labels").is_none());
    }

    #[test]
    fn an_absent_count_reads_as_not_reported() {
        let p: Post =
            serde_json::from_value(json!({"platform": "youtube", "id": "a", "views": 3})).unwrap();
        assert_eq!(p.counts.views, Some(3));
        assert_eq!(p.counts.saves, None);
    }

    #[test]
    fn extras_pass_through_without_taking_the_counts() {
        let p: Post = serde_json::from_value(json!({
            "platform": "youtube", "id": "a", "views": 3, "likes": null,
            "privacy": "private", "duration_seconds": 30
        }))
        .unwrap();
        assert_eq!(p.counts.views, Some(3));
        assert_eq!(
            p.extra.keys().collect::<Vec<_>>(),
            vec!["privacy", "duration_seconds"]
        );
        let back = serde_json::to_value(&p).unwrap();
        assert_eq!(back["privacy"], json!("private"));
    }

    #[test]
    fn a_record_on_its_own_carries_its_tag_first() {
        let doc = Document::new(schema::POST, Post::new(platform::DIVOOM, "900001"));
        let v = serde_json::to_value(&doc).unwrap();
        assert_eq!(v.as_object().unwrap().keys().next().unwrap(), "schema");
        assert_eq!(v["schema"], json!("post/v1"));
        let back: Document<Post> = serde_json::from_value(v).unwrap();
        assert_eq!(back, doc);
        assert!(
            back.body.extra.is_empty(),
            "the tag is the document's, not an extra"
        );
    }

    #[test]
    fn lists_are_tagged_by_record() {
        let l = Paged::new("post", vec![Post::new(platform::DIVOOM, "1")]);
        assert_eq!(l.schema, schema::POST_LIST);
        assert_eq!(
            Paged::<Comment>::new("comment", vec![]).schema,
            schema::COMMENT_LIST
        );
        assert_eq!(
            Paged::<Account>::new("account", vec![]).schema,
            schema::ACCOUNT_LIST
        );
        assert_eq!(
            Paged::<CountsSnapshot>::new("counts-snapshot", vec![]).schema,
            schema::COUNTS_SNAPSHOT_LIST
        );
    }

    #[test]
    fn a_comment_is_answered_by_a_reply_of_ours_after_it() {
        let mut t = by("Ana", "1", false);
        t.replies = vec![by("Us", "2", true), by("Ana", "3", false)];
        mark_answered(&mut t);
        assert_eq!(t.answered, Some(true));
        assert_eq!(t.our_reply.as_ref().unwrap().comment_id, "2");
        assert_eq!(
            t.replies[0].answered, None,
            "ours is neither answered nor not"
        );
        assert_eq!(
            t.replies[1].answered,
            Some(false),
            "nothing of ours after it"
        );
        assert_eq!(unanswered(&t).unwrap().comment_id, "3");
    }

    #[test]
    fn the_first_reply_of_ours_after_it_is_the_one_named() {
        let mut t = by("Ana", "1", false);
        t.replies = vec![
            by("Bo", "2", false),
            by("Us", "3", true),
            by("Us", "4", true),
        ];
        mark_answered(&mut t);
        assert_eq!(t.our_reply.as_ref().unwrap().comment_id, "3");
        assert_eq!(t.replies[0].our_reply.as_ref().unwrap().comment_id, "3");
        assert!(unanswered(&t).is_none());
    }

    #[test]
    fn a_cut_thread_without_our_reply_cannot_be_called_unanswered() {
        let mut t = by("Ana", "1", false);
        t.replies_cut = true;
        mark_answered(&mut t);
        assert_eq!(t.answered, None);
        assert_eq!(
            unanswered(&t).unwrap().comment_id,
            "1",
            "still listed, with replies_cut"
        );
    }

    #[test]
    fn our_own_comment_waits_for_nothing() {
        let mut t = by("Us", "1", true);
        mark_answered(&mut t);
        assert_eq!(t.answered, None);
        assert!(unanswered(&t).is_none());
        t.replies = vec![by("Ana", "2", false)];
        assert_eq!(unanswered(&t).unwrap().comment_id, "2");
    }

    #[test]
    fn a_waiting_row_names_its_post_on_one_line() {
        let mut p = Post::new(platform::INSTAGRAM, "17");
        p.caption = Some("Snow over the\nharbour #pixelart".into());
        p.url = Some("https://example.invalid/p/17".into());
        let mut t = by("Ana", "1", false);
        t.post_id = "17".into();
        let w = Waiting::new(&p, &t, &t);
        assert_eq!(w.post.as_deref(), Some("Snow over the harbour #pixelart"));
        assert_eq!(w.post_url, p.url);
        assert_eq!(one_line("abcdef", 4), "abc…");
        assert_eq!(one_line("abcdef", 0), "");
        assert_eq!(one_line("abcdef", 1), "…");
        assert_eq!(one_line("abcd", 4), "abcd");
        assert_eq!(one_line("  \n ", 3), "");
        assert_eq!(one_line("über straße", 5), "über…");
    }

    #[test]
    fn a_reader_refuses_a_tag_it_did_not_ask_for() {
        let doc =
            serde_json::to_value(Document::new(schema::COMMENT, by("Ana", "1", false))).unwrap();
        let err = read::<Document<Post>>(&doc, schema::POST).unwrap_err();
        assert_eq!(err.to_string(), "expected post/v1, got comment/v1");
        assert!(read::<Document<Comment>>(&doc, schema::COMMENT).is_ok());
        let untagged = json!({"platform": "divoom", "id": "1"});
        assert!(matches!(
            read::<Post>(&untagged, schema::POST),
            Err(ReadError::Schema { found: None, .. })
        ));
        let wrong_shape = json!({"schema": "post/v1", "id": "1"});
        assert!(matches!(
            read::<Document<Post>>(&wrong_shape, schema::POST),
            Err(ReadError::Shape(_))
        ));
    }

    #[test]
    fn a_comment_that_does_not_say_whose_it_is_is_refused() {
        let v = json!({"platform": "youtube", "post_id": "a", "comment_id": "c", "author": "x", "text": "t"});
        assert!(serde_json::from_value::<Comment>(v).is_err());
    }

    #[test]
    fn write_documents_are_tagged_by_their_constructors() {
        assert_eq!(
            CommentReply::new("youtube", "a", "c", "Thanks", true).schema,
            schema::COMMENT_REPLY
        );
        let dry = PostCreate::new("tiktok", status::DRY_RUN);
        assert_eq!(
            (dry.schema.as_str(), dry.dry_run),
            (schema::POST_CREATE, true)
        );
        let real = PostCreate::new("tiktok", status::SCHEDULED);
        assert_eq!((real.status.as_str(), real.dry_run), ("scheduled", false));
    }
}
