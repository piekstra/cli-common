//! A fake Google Drive on 127.0.0.1, for tests (feature `fake-google`).
//!
//! It serves the slice of the Drive API v3 and Google's OAuth endpoints the
//! Google backend uses, over real HTTP, holding synthetic files in memory:
//! `files.list` (the query forms the backend sends: `name`, `in parents`,
//! `trashed`, `mimeType`, `properties has { key and value }`, `'me' in
//! owners`, with `and`,
//! `or` and parentheses; paged), metadata,
//! `alt=media` with `Range`, folder and metadata creates, `PATCH` (rename,
//! move, trash), multipart, media and resumable uploads, `permissions.list`
//! (grants reach what a folder holds), `about`, the token
//! endpoint (authorization code with PKCE S256, and refresh), revoke, and
//! an authorization endpoint that approves at once.
//!
//! Every Drive request needs the current access token. Faults can be queued
//! ([`FakeDrive::fail_next`]): a status for the next matching requests,
//! answered before or after the request takes effect, which is how the
//! retry and reconcile paths are tested. A download can break off, ignore its
//! range or meet another writer ([`FakeDrive::next_download`]).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use md5::{Digest, Md5};
use pk_cli_auth::oauth::s256_challenge;
use serde_json::{json, Value};

use super::endpoints::Endpoints;
use super::files::{hex, FOLDER_MIME};

/// The id of the fake's store root folder.
pub const ROOT_ID: &str = "fakeRootFolder";
/// The id of the account's My Drive (`root` in a request).
pub const MY_DRIVE: &str = "fakeMyDrive";
/// The account the fake signs in.
pub const ACCOUNT: &str = "person@example.test";
/// The client secret the fake's token endpoint accepts: the one in the
/// crate's `tests/fixtures/google/desktop-client.json`.
pub const CLIENT_SECRET: &str = "GOCSPX-EXAMPLE-not-a-real-secret";
/// The synthetic Desktop client JSON the fake accepts.
pub const CLIENT_JSON: &str = include_str!("../../tests/fixtures/google/desktop-client.json");

#[derive(Debug, Clone)]
struct FakeFile {
    id: String,
    name: String,
    mime: String,
    parents: Vec<String>,
    content: Vec<u8>,
    modified: i64,
    trashed: bool,
    /// A shortcut's target: its id and mime type.
    shortcut: Option<(String, String)>,
    /// Public custom properties (`properties` in the API).
    properties: BTreeMap<String, String>,
}

impl FakeFile {
    fn is_blob(&self) -> bool {
        !self.mime.starts_with("application/vnd.google-apps.")
    }

    fn to_json(&self) -> Value {
        let mut v = json!({
            "id": self.id,
            "name": self.name,
            "mimeType": self.mime,
            "parents": self.parents,
            "modifiedTime": pk_cli_core::dates::fmt_rfc3339(self.modified).replace('Z', ".000Z"),
        });
        v["trashed"] = json!(self.trashed);
        // No revisions are kept beyond the head, so the file's bytes are
        // what it takes of the account's storage.
        v["quotaBytesUsed"] = json!(if self.is_blob() {
            self.content.len()
        } else {
            0
        }
        .to_string());
        if self.is_blob() {
            v["size"] = json!(self.content.len().to_string());
            let md5 = hex(&Md5::digest(&self.content));
            // New content is a new revision; a rename or a move is not.
            v["headRevisionId"] = json!(format!("fakeRevision{}", &md5[..12]));
            v["md5Checksum"] = json!(md5);
        }
        if let Some((id, mime)) = &self.shortcut {
            v["shortcutDetails"] = json!({"targetId": id, "targetMimeType": mime});
        }
        if !self.properties.is_empty() {
            v["properties"] = json!(self.properties);
        }
        v
    }
}

/// A grant on one item, as a test adds it ([`FakeDrive::share`]).
#[derive(Debug, Clone)]
struct FakeGrant {
    id: String,
    kind: String,
    role: String,
    /// The email (`user`, `group`) or the domain (`domain`).
    who: Option<String>,
    discoverable: Option<bool>,
    view: Option<String>,
}

/// One grant as it reaches an item.
struct Reached {
    grant: FakeGrant,
    direct: bool,
    from: Option<String>,
}

fn role_rank(role: &str) -> u8 {
    match role {
        "owner" => 6,
        "organizer" => 5,
        "fileOrganizer" => 4,
        "writer" => 3,
        "commenter" => 2,
        _ => 1,
    }
}

/// When a queued fault answers: before the request does anything, or after
/// it took effect (a timeout or a 5xx that hides a success).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Before,
    After,
}

/// How one download of a file goes wrong ([`FakeDrive::next_download`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadFault {
    /// The connection drops after this many bytes of the body.
    CutAfter(usize),
    /// `Range` is ignored: 200 and the whole file.
    WholeFile,
    /// The right headers, but for `Content-Length`, and one byte too many.
    OneByteMore,
    /// The right bytes under this `Content-Range`.
    ContentRange(String),
    /// Another writer replaces the file's content just before the answer.
    ReplacedBy(Vec<u8>),
}

#[derive(Debug, Clone)]
struct Fault {
    matcher: String,
    status: u16,
    reason: String,
    left: usize,
    when: When,
    retry_after: Option<u64>,
    /// A file another writer adds as the fault answers: (parent, name, bytes).
    adds: Option<(String, String, Vec<u8>)>,
}

struct Session {
    target: Option<String>,
    meta: Value,
    total: u64,
    data: Vec<u8>,
}

struct Pending {
    challenge: String,
    redirect: String,
    scope: String,
}

struct State {
    files: BTreeMap<String, FakeFile>,
    next: u64,
    clock: i64,
    access: String,
    refresh: String,
    granted: Option<String>,
    email: String,
    limit: Option<u64>,
    faults: VecDeque<Fault>,
    log: Vec<String>,
    sessions: HashMap<String, Session>,
    codes: HashMap<String, Pending>,
    page_size: usize,
    revoked: Vec<String>,
    foreign_sessions: bool,
    corrupt_md5: usize,
    /// Files whose next download comes with one byte changed.
    damaged: std::collections::HashSet<String>,
    /// How the next downloads of a file go, one entry each; `None` is a
    /// download that goes well.
    downloads: HashMap<String, VecDeque<Option<DownloadFault>>>,
    /// The `Range` header of each download, in the order they came.
    ranges: Vec<String>,
    /// Grants on items, by item id; the account's own ownership is implied.
    grants: HashMap<String, Vec<FakeGrant>>,
    /// Items that list no inherited grants (`inheritedPermissionsDisabled`).
    limited: std::collections::HashSet<String>,
    /// Items this sign-in may not share.
    no_share: std::collections::HashSet<String>,
    /// Items owned by another account.
    others: std::collections::HashSet<String>,
    /// Items whose metadata names no parent.
    hidden_parents: std::collections::HashSet<String>,
    /// Items whose grants Drive refuses to list.
    unlistable: std::collections::HashSet<String>,
    /// Google items over Drive's export size limit.
    too_large: std::collections::HashSet<String>,
    /// Whether a grant carries `permissionDetails`.
    grant_details: bool,
    /// How long each Drive request waits before it is answered.
    latency: std::time::Duration,
    in_flight: usize,
    peak_in_flight: usize,
}

impl State {
    fn id(&mut self, prefix: &str) -> String {
        self.next += 1;
        format!("{prefix}{:06}", self.next)
    }

    fn tick(&mut self) -> i64 {
        self.clock += 1;
        self.clock
    }
}

/// The fake server. Stops when dropped.
pub struct FakeDrive {
    addr: SocketAddr,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FakeDrive {
    /// A fake with an empty root folder ([`ROOT_ID`]) in [`ACCOUNT`]'s Drive.
    pub fn start() -> FakeDrive {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binding the fake Drive");
        let addr = listener.local_addr().expect("the fake's address");
        let mut files = BTreeMap::new();
        files.insert(
            ROOT_ID.to_string(),
            FakeFile {
                id: ROOT_ID.into(),
                name: "Store".into(),
                mime: FOLDER_MIME.into(),
                parents: vec![MY_DRIVE.into()],
                content: Vec::new(),
                modified: 1_767_225_600,
                trashed: false,
                shortcut: None,
                properties: BTreeMap::new(),
            },
        );
        let state = Arc::new(Mutex::new(State {
            files,
            next: 0,
            clock: 1_767_225_600,
            access: "fake-access-0".into(),
            refresh: "fake-refresh-0".into(),
            granted: None,
            email: ACCOUNT.into(),
            limit: Some(15 * 1024 * 1024 * 1024),
            faults: VecDeque::new(),
            log: Vec::new(),
            sessions: HashMap::new(),
            codes: HashMap::new(),
            page_size: 1000,
            revoked: Vec::new(),
            foreign_sessions: false,
            corrupt_md5: 0,
            damaged: std::collections::HashSet::new(),
            downloads: HashMap::new(),
            ranges: Vec::new(),
            grants: HashMap::new(),
            limited: Default::default(),
            no_share: Default::default(),
            others: Default::default(),
            hidden_parents: Default::default(),
            unlistable: Default::default(),
            too_large: Default::default(),
            grant_details: false,
            latency: std::time::Duration::ZERO,
            in_flight: 0,
            peak_in_flight: 0,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (state, stop) = (state.clone(), stop.clone());
            std::thread::spawn(move || {
                for conn in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(conn) = conn else { continue };
                    let state = state.clone();
                    std::thread::spawn(move || serve(conn, addr, &state));
                }
            })
        };
        FakeDrive {
            addr,
            state,
            stop,
            thread: Some(thread),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `http://127.0.0.1:<port>`.
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn endpoints(&self) -> Endpoints {
        Endpoints::local(&self.base_url()).expect("a loopback base")
    }

    /// The access token the fake accepts now.
    pub fn access_token(&self) -> String {
        self.state().access.clone()
    }

    /// Make the current access token stale: Drive answers it with 401
    /// until a refresh grant issues a new one.
    pub fn expire_access_token(&self) {
        let mut s = self.state();
        let n = s.next + 1;
        s.next = n;
        s.access = format!("fake-access-stale-{n}");
    }

    /// Refuse the refresh token from now on (`invalid_grant`).
    pub fn revoke_refresh_token(&self) {
        self.state().refresh = "fake-refresh-revoked".into();
    }

    /// Grant this scope string at sign-in instead of what was asked.
    pub fn grant_scope(&self, scope: &str) {
        self.state().granted = Some(scope.into());
    }

    /// Sign in this account instead of [`ACCOUNT`].
    pub fn sign_in_as(&self, email: &str) {
        self.state().email = email.into();
    }

    /// Name upload sessions on another host (`localhost` for `127.0.0.1`),
    /// as a forged answer would.
    pub fn foreign_upload_sessions(&self) {
        self.state().foreign_sessions = true;
    }

    /// Answer listings at most `n` files a page.
    pub fn page_size(&self, n: usize) {
        self.state().page_size = n.max(1);
    }

    /// Answer the next `times` requests whose `METHOD /path?query` contains
    /// `matcher` with `status` (and `reason` in Google's error body).
    pub fn fail_next(&self, matcher: &str, status: u16, reason: &str, times: usize, when: When) {
        self.state().faults.push_back(Fault {
            matcher: matcher.into(),
            status,
            reason: reason.into(),
            left: times,
            when,
            retry_after: None,
            adds: None,
        });
    }

    /// A 429 with `Retry-After: secs` for the next `times` matching requests.
    pub fn throttle_next(&self, matcher: &str, secs: u64, times: usize) {
        self.state().faults.push_back(Fault {
            matcher: matcher.into(),
            status: 429,
            reason: "rateLimitExceeded".into(),
            left: times,
            when: When::Before,
            retry_after: Some(secs),
            adds: None,
        });
    }

    /// [`fail_next`](Self::fail_next) once, before the request takes effect,
    /// while another writer adds `name` under `parent`.
    pub fn fail_next_while_another_adds(
        &self,
        matcher: &str,
        status: u16,
        parent: &str,
        name: &str,
        content: &[u8],
    ) {
        self.state().faults.push_back(Fault {
            matcher: matcher.into(),
            status,
            reason: "backendError".into(),
            left: 1,
            when: When::Before,
            retry_after: None,
            adds: Some((parent.into(), name.into(), content.to_vec())),
        });
    }

    /// Report a wrong md5 in the next `times` answers that carry files (an
    /// upload's answer, a listing), as a damaged transfer would show.
    pub fn corrupt_md5_next(&self, times: usize) {
        self.state().corrupt_md5 += times;
    }

    /// Change one byte of the next download of the file `id` (a whole read,
    /// or its first piece), as a transfer damaged on the way would arrive.
    /// Its md5 in a listing stays right, so the reader's check catches it.
    pub fn damage_next_download(&self, id: &str) {
        self.state().damaged.insert(id.to_string());
    }

    /// Let `fine` downloads of the file `id` go well after those already
    /// planned, and the one after them go wrong as `fault` says.
    pub fn next_download(&self, id: &str, fine: usize, fault: DownloadFault) {
        let mut s = self.state();
        let planned = s.downloads.entry(id.to_string()).or_default();
        planned.extend(std::iter::repeat_n(None, fine));
        planned.push_back(Some(fault));
    }

    /// The `Range` header of each download so far (`bytes=0-9`; empty where a
    /// download had none), in the order they came.
    pub fn ranges_asked(&self) -> Vec<String> {
        self.state().ranges.clone()
    }

    /// Hold every request this long before answering it, so requests a
    /// client sends side by side overlap here.
    pub fn latency(&self, each: std::time::Duration) {
        self.state().latency = each;
    }

    /// The most requests the fake was answering at once since it started or
    /// since [`FakeDrive::clear_requests`].
    pub fn peak_in_flight(&self) -> usize {
        self.state().peak_in_flight
    }

    /// Every request so far, as `METHOD /path?query` (no headers or body).
    pub fn requests(&self) -> Vec<String> {
        self.state().log.clone()
    }

    /// Forget the requests and ranges logged so far, and the peak of those in flight.
    pub fn clear_requests(&self) {
        let mut s = self.state();
        s.log.clear();
        s.ranges.clear();
        s.peak_in_flight = s.in_flight;
    }

    /// The tokens revoked through the revoke endpoint.
    pub fn revoked(&self) -> Vec<String> {
        self.state().revoked.clone()
    }

    /// Add a folder under `parent`; its id.
    pub fn add_folder(&self, parent: &str, name: &str) -> String {
        self.add(parent, name, FOLDER_MIME, Vec::new())
    }

    /// Set the public property `key` to `value` on the item `id`, as
    /// another client of the project might have.
    pub fn set_property(&self, id: &str, key: &str, value: &str) {
        if let Some(f) = self.state().files.get_mut(id) {
            f.properties.insert(key.into(), value.into());
        }
    }

    /// The public properties of the item `id`.
    pub fn properties(&self, id: &str) -> BTreeMap<String, String> {
        self.state()
            .files
            .get(id)
            .map(|f| f.properties.clone())
            .unwrap_or_default()
    }

    /// Rename the item `id` and move it into `parent`, as the owner might
    /// in Drive's own pages.
    pub fn place(&self, id: &str, parent: &str, name: &str) {
        let mut s = self.state();
        let modified = s.tick();
        if let Some(f) = s.files.get_mut(id) {
            f.name = name.into();
            f.parents = vec![parent.into()];
            f.modified = modified;
        }
    }

    /// The name and parents of the item `id`, trashed or not.
    pub fn placed(&self, id: &str) -> Option<(String, Vec<String>)> {
        self.state()
            .files
            .get(id)
            .map(|f| (f.name.clone(), f.parents.clone()))
    }

    /// Add a file under `parent`; its id. Another of the same name may
    /// already be there: Drive allows it.
    pub fn add_file(&self, parent: &str, name: &str, content: &[u8]) -> String {
        self.add(parent, name, "application/octet-stream", content.to_vec())
    }

    /// Add one of Google's own documents (no bytes, no md5).
    pub fn add_google_doc(&self, parent: &str, name: &str) -> String {
        self.add(
            parent,
            name,
            "application/vnd.google-apps.document",
            Vec::new(),
        )
    }

    /// Add one of Google's own items of `kind` (`document`, `spreadsheet`,
    /// `presentation`, …) holding `text`. It lists no bytes and no md5, as
    /// Drive's do; an export answers with the text, marked with the format
    /// asked for, so a test can tell what came back.
    pub fn add_google(&self, parent: &str, name: &str, kind: &str, text: &str) -> String {
        self.add(
            parent,
            name,
            &format!("application/vnd.google-apps.{kind}"),
            text.as_bytes().to_vec(),
        )
    }

    /// Add a shortcut under `parent` to the item `target`; its id. The
    /// target's mime type is taken now, as Drive records it.
    pub fn add_shortcut(&self, parent: &str, name: &str, target: &str) -> String {
        let mime = self
            .state()
            .files
            .get(target)
            .map(|f| f.mime.clone())
            .unwrap_or_else(|| "application/octet-stream".into());
        let id = self.add(
            parent,
            name,
            "application/vnd.google-apps.shortcut",
            Vec::new(),
        );
        if let Some(f) = self.state().files.get_mut(&id) {
            f.shortcut = Some((target.to_string(), mime));
        }
        id
    }

    /// Give the item `id` another parent, as a file made before Drive's
    /// 2020 single-parent change can have.
    pub fn add_parent(&self, id: &str, parent: &str) {
        if let Some(f) = self.state().files.get_mut(id) {
            f.parents.push(parent.into());
        }
    }

    /// Give a grant on the item `id`; its id. `kind` is `user`, `group`,
    /// `domain` or `anyone`, `who` the email or domain (ignored for `anyone`).
    /// Grants on a folder reach everything in it. A grant's id depends only
    /// on `kind` and `who`, as Drive's does.
    pub fn share(&self, id: &str, kind: &str, role: &str, who: &str) -> String {
        let grant = FakeGrant {
            id: grant_id(kind, who),
            kind: kind.into(),
            role: role.into(),
            who: (kind != "anyone").then(|| who.to_string()),
            discoverable: matches!(kind, "domain" | "anyone").then_some(false),
            view: None,
        };
        let gid = grant.id.clone();
        self.state()
            .grants
            .entry(id.to_string())
            .or_default()
            .push(grant);
        gid
    }

    /// Let a grant on the item `id`, given by [`share`](Self::share) with the
    /// same `kind` and `who`, show up in search.
    pub fn discoverable(&self, id: &str, kind: &str, who: &str) {
        let gid = grant_id(kind, who);
        if let Some(list) = self.state().grants.get_mut(id) {
            for g in list.iter_mut().filter(|g| g.id == gid) {
                g.discoverable = Some(true);
            }
        }
    }

    /// Make a grant on a limited folder a `metadata` view entry, as Drive
    /// does for the people the folder above is shared with.
    pub fn view_only(&self, id: &str, email: &str) {
        let gid = grant_id("user", email);
        self.state()
            .grants
            .entry(id.to_string())
            .or_default()
            .push(FakeGrant {
                id: gid,
                kind: "user".into(),
                role: "reader".into(),
                who: Some(email.into()),
                discoverable: None,
                view: Some("metadata".into()),
            });
    }

    /// Turn off inherited grants on the item `id` (limited access).
    pub fn limit_access(&self, id: &str) {
        self.state().limited.insert(id.to_string());
    }

    /// This sign-in may not share the item `id`.
    pub fn may_not_share(&self, id: &str) {
        self.state().no_share.insert(id.to_string());
    }

    /// Another account owns the item `id`.
    pub fn owned_by_another(&self, id: &str) {
        self.state().others.insert(id.to_string());
    }

    /// Drive names no parent for the item `id` (an item shared with the
    /// account, or one whose folder this sign-in cannot see).
    pub fn hide_parent(&self, id: &str) {
        self.state().hidden_parents.insert(id.to_string());
    }

    /// Refuse to list who may open the item `id` (403).
    pub fn unlistable(&self, id: &str) {
        self.state().unlistable.insert(id.to_string());
    }

    /// Refuse to export the item, as Drive does one over 10 MB.
    pub fn too_large_to_export(&self, id: &str) {
        self.state().too_large.insert(id.to_string());
    }

    /// Answer `permissions.list` with `permissionDetails`.
    pub fn grant_details(&self) {
        self.state().grant_details = true;
    }

    /// Move the item `id` to the trash, as another app might.
    pub fn trash(&self, id: &str) {
        if let Some(f) = self.state().files.get_mut(id) {
            f.trashed = true;
        }
    }

    fn add(&self, parent: &str, name: &str, mime: &str, content: Vec<u8>) -> String {
        let mut s = self.state();
        let id = s.id("fake");
        let modified = s.tick();
        s.files.insert(
            id.clone(),
            FakeFile {
                id: id.clone(),
                name: name.into(),
                mime: mime.into(),
                parents: vec![parent.into()],
                content,
                modified,
                trashed: false,
                shortcut: None,
                properties: BTreeMap::new(),
            },
        );
        id
    }

    /// The id at `path` under the root (`a/b/c.json`), not trashed; `None`
    /// when missing or when a part names two items.
    pub fn find(&self, path: &str) -> Option<String> {
        let s = self.state();
        let mut id = ROOT_ID.to_string();
        for part in path.split('/').filter(|p| !p.is_empty()) {
            let found: Vec<&FakeFile> = s
                .files
                .values()
                .filter(|f| !f.trashed && f.name == part && f.parents.contains(&id))
                .collect();
            if found.len() != 1 {
                return None;
            }
            id = found[0].id.clone();
        }
        Some(id)
    }

    /// The bytes of the file at `path` under the root.
    pub fn content(&self, path: &str) -> Option<Vec<u8>> {
        let id = self.find(path)?;
        self.state().files.get(&id).map(|f| f.content.clone())
    }

    /// How many untrashed items named `name` are directly in the folder at
    /// `dir` (`""` for the root).
    pub fn count(&self, dir: &str, name: &str) -> usize {
        let Some(parent) = self.find(dir) else {
            return 0;
        };
        self.state()
            .files
            .values()
            .filter(|f| !f.trashed && f.name == name && f.parents.contains(&parent))
            .count()
    }

    /// The ids of the untrashed items named `name` directly in the folder
    /// with id `parent` ([`MY_DRIVE`] for the top of My Drive).
    pub fn children(&self, parent: &str, name: &str) -> Vec<String> {
        self.state()
            .files
            .values()
            .filter(|f| !f.trashed && f.name == name && f.parents.iter().any(|p| p == parent))
            .map(|f| f.id.clone())
            .collect()
    }

    /// Whether the item with `id` is in the trash.
    pub fn is_trashed(&self, id: &str) -> bool {
        self.state().files.get(id).is_some_and(|f| f.trashed)
    }
}

fn grant_id(kind: &str, who: &str) -> String {
    let digest = hex(&Md5::digest(format!("{kind}:{who}").as_bytes()));
    format!("perm{}", &digest[..12])
}

/// The grants that reach the item `id`: its own, its owner's, and those of
/// the folders above it unless it has limited access.
fn reached(s: &State, id: &str) -> Vec<Reached> {
    let mut out: Vec<Reached> = Vec::new();
    let owner = if s.others.contains(id) {
        "owner@example.test".to_string()
    } else {
        s.email.clone()
    };
    out.push(Reached {
        grant: FakeGrant {
            id: grant_id("user", &owner),
            kind: "user".into(),
            role: "owner".into(),
            who: Some(owner),
            discoverable: None,
            view: None,
        },
        direct: true,
        from: None,
    });
    for g in s.grants.get(id).into_iter().flatten() {
        out.push(Reached {
            grant: g.clone(),
            direct: true,
            from: None,
        });
    }
    let parent = s.files.get(id).and_then(|f| f.parents.first()).cloned();
    let above = parent.filter(|_| !s.limited.contains(id));
    if let Some(parent) = above {
        for r in reached(s, &parent) {
            if r.grant.role == "owner" || r.grant.view.is_some() {
                continue;
            }
            match out.iter_mut().find(|o| o.grant.id == r.grant.id) {
                Some(mine) => {
                    if role_rank(&r.grant.role) > role_rank(&mine.grant.role) {
                        mine.grant.role = r.grant.role;
                    }
                    if mine.from.is_none() {
                        mine.from = Some(parent.clone());
                    }
                }
                None => out.push(Reached {
                    grant: r.grant,
                    direct: false,
                    from: Some(parent.clone()),
                }),
            }
        }
    }
    out
}

impl Drop for FakeDrive {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

// ── HTTP ────────────────────────────────────────────────────────────────

struct Request {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn param(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// Send only this much of the body, then drop the connection.
    cut: Option<usize>,
}

impl Response {
    fn json(status: u16, v: Value) -> Response {
        Response {
            status,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: v.to_string().into_bytes(),
            cut: None,
        }
    }

    fn error(status: u16, reason: &str, message: &str) -> Response {
        Response::json(
            status,
            json!({"error": {"code": status, "message": message,
                "errors": [{"message": message, "domain": "global", "reason": reason}]}}),
        )
    }

    fn empty(status: u16) -> Response {
        Response {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            cut: None,
        }
    }

    fn header(mut self, name: &str, value: impl Into<String>) -> Response {
        self.headers.push((name.into(), value.into()));
        self
    }
}

fn serve(conn: TcpStream, addr: SocketAddr, state: &Mutex<State>) {
    let Ok(read_half) = conn.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_half);
    let mut writer = conn;
    while let Some(req) = read_request(&mut reader) {
        let latency = {
            let mut s = state.lock().unwrap_or_else(|p| p.into_inner());
            s.in_flight += 1;
            s.peak_in_flight = s.peak_in_flight.max(s.in_flight);
            s.latency
        };
        if !latency.is_zero() {
            std::thread::sleep(latency);
        }
        let resp = handle(&req, addr, state);
        state.lock().unwrap_or_else(|p| p.into_inner()).in_flight -= 1;
        let reason = match resp.status {
            200 => "OK",
            204 => "No Content",
            206 => "Partial Content",
            302 => "Found",
            308 => "Resume Incomplete",
            _ => "Status",
        };
        let mut head = format!(
            "HTTP/1.1 {} {reason}\r\nContent-Length: {}\r\n",
            resp.status,
            resp.body.len()
        );
        for (n, v) in &resp.headers {
            head.push_str(&format!("{n}: {v}\r\n"));
        }
        head.push_str("\r\n");
        let sent = resp.cut.map_or(resp.body.len(), |n| n.min(resp.body.len()));
        if writer.write_all(head.as_bytes()).is_err()
            || writer.write_all(&resp.body[..sent]).is_err()
        {
            return;
        }
        let _ = writer.flush();
        if resp.cut.is_some() {
            let _ = writer.shutdown(std::net::Shutdown::Both);
            return;
        }
    }
}

fn read_request(reader: &mut BufReader<TcpStream>) -> Option<Request> {
    let mut line = String::new();
    if reader.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let mut headers: Vec<(String, String)> = Vec::new();
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).ok()? == 0 {
            return None;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((n, v)) = h.split_once(':') {
            headers.push((n.trim().to_string(), v.trim().to_string()));
        }
    }
    let get = |name: &str| {
        headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    };
    let mut body = Vec::new();
    if get("transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        loop {
            let mut size = String::new();
            reader.read_line(&mut size).ok()?;
            let n = usize::from_str_radix(size.trim(), 16).ok()?;
            let mut chunk = vec![0; n + 2];
            reader.read_exact(&mut chunk).ok()?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
    } else if let Some(len) = get("content-length").and_then(|v| v.parse::<usize>().ok()) {
        body = vec![0; len];
        reader.read_exact(&mut body).ok()?;
    }
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), parse_query(q)),
        None => (target, Vec::new()),
    };
    Some(Request {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode(k), decode(v))
        })
        .collect()
}

fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let byte = std::str::from_utf8(&bytes[i + 1..i + 3])
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok());
                match byte {
                    Some(b) => {
                        out.push(b);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn handle(req: &Request, addr: SocketAddr, state: &Mutex<State>) -> Response {
    let line = {
        let q: Vec<String> = req.query.iter().map(|(k, v)| format!("{k}={v}")).collect();
        if q.is_empty() {
            format!("{} {}", req.method, req.path)
        } else {
            format!("{} {}?{}", req.method, req.path, q.join("&"))
        }
    };
    let mut s = state.lock().unwrap_or_else(|p| p.into_inner());
    s.log.push(line.clone());
    let fault = s
        .faults
        .iter_mut()
        .find(|f| f.left > 0 && line.contains(&f.matcher))
        .map(|f| {
            f.left -= 1;
            f.clone()
        });
    let failed = |f: &Fault| {
        let mut r = Response::error(f.status, &f.reason, "injected by the fake");
        if let Some(secs) = f.retry_after {
            r = r.header("Retry-After", secs.to_string());
        }
        r
    };
    if let Some((parent, name, content)) = fault.as_ref().and_then(|f| f.adds.clone()) {
        let id = s.id("fake");
        let modified = s.tick();
        s.files.insert(
            id.clone(),
            FakeFile {
                id,
                name,
                mime: "application/octet-stream".into(),
                parents: vec![parent],
                content,
                modified,
                trashed: false,
                shortcut: None,
                properties: BTreeMap::new(),
            },
        );
    }
    if let Some(f) = fault.as_ref().filter(|f| f.when == When::Before) {
        return failed(f);
    }
    let mut resp = route(req, addr, &mut s);
    if s.corrupt_md5 > 0 && corrupt(&mut resp) {
        s.corrupt_md5 -= 1;
    }
    if req.method == "GET" && req.query.iter().any(|(k, v)| k == "alt" && v == "media") {
        let id = req.path.rsplit('/').next().unwrap_or_default().to_string();
        if !resp.body.is_empty() && s.damaged.remove(&id) {
            resp.body[0] ^= 0xff;
        }
    }
    match fault {
        Some(f) => failed(&f),
        None => resp,
    }
}

/// Flip the md5 in an answer's file (or its listing's files); whether there
/// was one.
fn corrupt(resp: &mut Response) -> bool {
    let Ok(mut v) = serde_json::from_slice::<Value>(&resp.body) else {
        return false;
    };
    let mut done = false;
    let mut flip = |f: &mut Value| {
        if let Some(m) = f.get_mut("md5Checksum") {
            *m = json!("00000000000000000000000000000000");
            done = true;
        }
    };
    if let Some(files) = v.get_mut("files").and_then(Value::as_array_mut) {
        files.iter_mut().for_each(&mut flip);
    } else {
        flip(&mut v);
    }
    if done {
        resp.body = v.to_string().into_bytes();
    }
    done
}

fn route(req: &Request, addr: SocketAddr, s: &mut State) -> Response {
    let path = req.path.as_str();
    match (req.method.as_str(), path) {
        ("GET", "/o/oauth2/v2/auth") => return authorize(req, s),
        ("POST", "/token") => return token(req, s),
        ("POST", "/revoke") => {
            let form = parse_query(&String::from_utf8_lossy(&req.body));
            let token = form
                .iter()
                .find(|(k, _)| k == "token")
                .map(|(_, v)| v.clone());
            return match token {
                Some(t) if t == s.refresh || t == s.access => {
                    s.revoked.push(t);
                    s.refresh = "fake-refresh-revoked".into();
                    Response::json(200, json!({}))
                }
                _ => Response::json(400, json!({"error": "invalid_token"})),
            };
        }
        _ => {}
    }
    let bearer = req
        .header("authorization")
        .and_then(|a| a.strip_prefix("Bearer "))
        .unwrap_or("");
    if bearer != s.access {
        return Response::error(401, "authError", "Invalid Credentials");
    }
    if let Some(rest) = path.strip_prefix("/upload/drive/v3/files") {
        return upload(req, rest.trim_start_matches('/'), addr, s);
    }
    if path == "/drive/v3/about" {
        let usage: u64 = s.files.values().map(|f| f.content.len() as u64).sum();
        let mut quota = json!({"usage": usage.to_string(), "usageInDrive": usage.to_string(), "usageInDriveTrash": "0"});
        if let Some(limit) = s.limit {
            quota["limit"] = json!(limit.to_string());
        }
        return Response::json(
            200,
            json!({"user": {"emailAddress": s.email, "displayName": "Example Person"}, "storageQuota": quota}),
        );
    }
    if path == "/drive/v3/files" {
        return match req.method.as_str() {
            "GET" => list(req, s),
            "POST" => {
                let meta: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
                create(s, &meta, Vec::new())
            }
            _ => Response::error(405, "badMethod", "method"),
        };
    }
    if let Some(id) = path
        .strip_prefix("/drive/v3/files/")
        .and_then(|rest| rest.strip_suffix("/permissions"))
    {
        return match req.method.as_str() {
            "GET" => permissions(req, s, id),
            _ => Response::error(405, "badMethod", "method"),
        };
    }
    if let Some(id) = path
        .strip_prefix("/drive/v3/files/")
        .and_then(|rest| rest.strip_suffix("/export"))
    {
        let Some(file) = s.files.get(id).filter(|f| !f.trashed).cloned() else {
            return Response::error(404, "notFound", &format!("File not found: {id}."));
        };
        return match req.method.as_str() {
            "GET" => export(req, s, &file),
            _ => Response::error(405, "badMethod", "method"),
        };
    }
    if let Some(id) = path.strip_prefix("/drive/v3/files/") {
        // `root` is My Drive's alias wherever a file id goes. Drive answers
        // it with My Drive's own id, which is also what its children name
        // in `parents`.
        if id == "root" || id == MY_DRIVE {
            return match req.method.as_str() {
                "GET" if req.param("alt") == Some("media") => {
                    Response::error(403, "fileNotDownloadable", "My Drive is a folder")
                }
                "GET" => Response::json(
                    200,
                    json!({"id": MY_DRIVE, "name": "My Drive", "mimeType": FOLDER_MIME,
                        "trashed": false, "ownedByMe": true, "shared": false,
                        "capabilities": {"canShare": false}}),
                ),
                _ => Response::error(403, "insufficientFilePermissions", "My Drive"),
            };
        }
        // Drive answers a trashed item's metadata, `trashed: true`; its
        // content is not served.
        let metadata = req.method == "GET" && req.param("alt") != Some("media");
        let Some(file) = s
            .files
            .get(id)
            .filter(|f| !f.trashed || req.method == "PATCH" || metadata)
            .cloned()
        else {
            return Response::error(404, "notFound", &format!("File not found: {id}."));
        };
        return match req.method.as_str() {
            "GET" if req.param("alt") == Some("media") => download(req, id, s),
            "GET" => Response::json(200, details(s, &file)),
            "PATCH" => {
                let meta: Value = serde_json::from_slice(&req.body).unwrap_or(json!({}));
                let tick = s.tick();
                let f = s.files.get_mut(id).expect("present");
                if let Some(name) = meta.get("name").and_then(Value::as_str) {
                    f.name = name.into();
                }
                if meta.get("trashed").and_then(Value::as_bool) == Some(true) {
                    f.trashed = true;
                }
                if let (Some(add), Some(remove)) =
                    (req.param("addParents"), req.param("removeParents"))
                {
                    let my_drive = |p: &str| {
                        if p == "root" {
                            MY_DRIVE.to_string()
                        } else {
                            p.to_string()
                        }
                    };
                    let remove = my_drive(remove);
                    f.parents.retain(|p| *p != remove);
                    f.parents.push(my_drive(add));
                }
                f.modified = tick;
                Response::json(200, f.to_json())
            }
            "DELETE" => {
                s.files.remove(id);
                Response::empty(204)
            }
            _ => Response::error(405, "badMethod", "method"),
        };
    }
    Response::error(404, "notFound", "no such endpoint")
}

/// The MIME types Drive exports a Google item of `mime` as, as its
/// `exportLinks` list them (a subset: the ones the family uses, and one it
/// does not, RTF).
fn export_mimes(mime: &str) -> Vec<&'static str> {
    const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
    const XLSX: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
    const PPTX: &str = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
    match mime.strip_prefix("application/vnd.google-apps.") {
        Some("document") => vec![
            "text/plain",
            "text/markdown",
            "text/html",
            "application/pdf",
            DOCX,
            "application/rtf",
        ],
        Some("spreadsheet") => vec![XLSX, "text/csv", "application/pdf"],
        Some("presentation") => vec![PPTX, "application/pdf", "text/plain"],
        _ => Vec::new(),
    }
}

/// `files.export`: the item's text after a line naming the format, or
/// Drive's refusals (a file with bytes, a format it does not offer, an
/// item over the size limit).
fn export(req: &Request, s: &State, f: &FakeFile) -> Response {
    let mime = req.param("mimeType").unwrap_or("");
    if f.is_blob() || f.mime == FOLDER_MIME {
        return Response::error(
            403,
            "fileNotExportable",
            "Export only supports Docs Editors files.",
        );
    }
    if !export_mimes(&f.mime).contains(&mime) {
        return Response::error(
            400,
            "badRequest",
            "The requested conversion is not supported.",
        );
    }
    if s.too_large.contains(&f.id) {
        return Response::error(
            403,
            "exportSizeLimitExceeded",
            "This file is too large to be exported.",
        );
    }
    let mut body = format!("exported as {mime}\n").into_bytes();
    body.extend_from_slice(&f.content);
    Response {
        status: 200,
        headers: vec![("Content-Type".into(), mime.to_string())],
        body,
        cut: None,
    }
}

/// A file's metadata, with the fields a metadata read adds to a listing's.
fn details(s: &State, f: &FakeFile) -> Value {
    let mut v = f.to_json();
    let offers = export_mimes(&f.mime);
    if !offers.is_empty() {
        let links: serde_json::Map<String, Value> = offers
            .iter()
            .map(|m| {
                (
                    m.to_string(),
                    json!(format!("https://docs.example.test/export?id={}", f.id)),
                )
            })
            .collect();
        v["exportLinks"] = Value::Object(links);
    }
    let shared = reached(s, &f.id).len() > 1;
    let mine = !s.others.contains(&f.id);
    v["trashed"] = json!(f.trashed);
    v["ownedByMe"] = json!(mine);
    v["shared"] = json!(shared);
    v["capabilities"] = json!({"canShare": mine && !s.no_share.contains(&f.id)});
    if s.limited.contains(&f.id) {
        v["inheritedPermissionsDisabled"] = json!(true);
    }
    if s.hidden_parents.contains(&f.id) {
        if let Some(o) = v.as_object_mut() {
            o.remove("parents");
        }
    }
    v
}

/// Who may open the item `id`: one grant per grantee, with details when
/// asked of the fake.
fn permissions(req: &Request, s: &State, id: &str) -> Response {
    let id = if id == "root" { MY_DRIVE } else { id };
    if id != MY_DRIVE && !s.files.get(id).is_some_and(|f| !f.trashed) {
        return Response::error(404, "notFound", &format!("File not found: {id}."));
    }
    if s.unlistable.contains(id) {
        return Response::error(
            403,
            "insufficientFilePermissions",
            "The user does not have sufficient permissions for this file.",
        );
    }
    let all: Vec<Value> = if id == MY_DRIVE {
        vec![grant_json(
            s,
            &Reached {
                grant: FakeGrant {
                    id: grant_id("user", &s.email),
                    kind: "user".into(),
                    role: "owner".into(),
                    who: Some(s.email.clone()),
                    discoverable: None,
                    view: None,
                },
                direct: true,
                from: None,
            },
        )]
    } else {
        reached(s, id).iter().map(|r| grant_json(s, r)).collect()
    };
    let size = req
        .param("pageSize")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(100)
        .min(s.page_size);
    let start = req
        .param("pageToken")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut answer = json!({"permissions": all.iter().skip(start).take(size).collect::<Vec<_>>()});
    if start + size < all.len() {
        answer["nextPageToken"] = json!((start + size).to_string());
    }
    Response::json(200, answer)
}

fn grant_json(s: &State, r: &Reached) -> Value {
    let g = &r.grant;
    let mut v = json!({"id": g.id, "type": g.kind, "role": g.role, "kind": "drive#permission"});
    match (g.kind.as_str(), &g.who) {
        ("domain", Some(d)) => v["domain"] = json!(d),
        ("user" | "group", Some(e)) => v["emailAddress"] = json!(e),
        _ => {}
    }
    if let Some(d) = g.discoverable {
        v["allowFileDiscovery"] = json!(d);
    }
    if let Some(view) = &g.view {
        v["view"] = json!(view);
    }
    if s.grant_details {
        let mut details = Vec::new();
        if r.direct {
            details.push(json!({"permissionType": "file", "role": g.role, "inherited": false}));
        }
        if let Some(from) = &r.from {
            details.push(json!({"permissionType": "file", "role": g.role,
                "inherited": true, "inheritedFrom": from}));
        }
        v["permissionDetails"] = json!(details);
    }
    v
}

/// `alt=media`, with the fault planned for this download of the file.
fn download(req: &Request, id: &str, s: &mut State) -> Response {
    s.ranges
        .push(req.header("range").unwrap_or_default().to_string());
    let fault = s
        .downloads
        .get_mut(id)
        .and_then(VecDeque::pop_front)
        .flatten();
    if let Some(DownloadFault::ReplacedBy(content)) = &fault {
        let modified = s.tick();
        let f = s.files.get_mut(id).expect("present");
        f.content = content.clone();
        f.modified = modified;
    }
    let f = &s.files[id];
    let whole = fault == Some(DownloadFault::WholeFile);
    let mut resp = media(f, req.header("range").filter(|_| !whole));
    match fault {
        Some(DownloadFault::CutAfter(n)) => resp.cut = Some(n),
        Some(DownloadFault::OneByteMore) => resp.body.push(b'!'),
        Some(DownloadFault::ContentRange(text)) => {
            resp.headers.retain(|(n, _)| n != "Content-Range");
            resp = resp.header("Content-Range", text);
        }
        _ => {}
    }
    resp
}

fn media(f: &FakeFile, range: Option<&str>) -> Response {
    if !f.is_blob() {
        return Response::error(
            403,
            "fileNotDownloadable",
            "Only files with binary content can be downloaded.",
        );
    }
    let size = f.content.len();
    if let Some(range) = range.and_then(|r| r.strip_prefix("bytes=")) {
        let (a, b) = range.split_once('-').unwrap_or((range, ""));
        let (a, b) = match a.parse::<usize>() {
            Ok(a) => (a, b.parse().map_or(size, |b: usize| (b + 1).min(size))),
            // `-N`: the last N bytes, or all of a shorter file.
            Err(_) => (size.saturating_sub(b.parse().unwrap_or(0)), size),
        };
        if a >= b {
            return Response::error(
                416,
                "requestedRangeNotSatisfiable",
                "Request range not satisfiable",
            )
            .header("Content-Range", format!("bytes */{size}"));
        }
        return Response {
            status: 206,
            headers: vec![(
                "Content-Range".into(),
                format!("bytes {a}-{}/{size}", b - 1),
            )],
            body: f.content[a..b].to_vec(),
            cut: None,
        };
    }
    Response {
        status: 200,
        headers: vec![("Content-Type".into(), "application/octet-stream".into())],
        body: f.content.clone(),
        cut: None,
    }
}

fn create(s: &mut State, meta: &Value, content: Vec<u8>) -> Response {
    let name = meta
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Untitled")
        .to_string();
    let mime = meta
        .get("mimeType")
        .and_then(Value::as_str)
        .unwrap_or("application/octet-stream")
        .to_string();
    let parents: Vec<String> = meta
        .get("parents")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_else(|| vec![MY_DRIVE.into()])
        .into_iter()
        .map(|p| if p == "root" { MY_DRIVE.into() } else { p })
        .collect();
    if let Some(p) = parents.first() {
        let is_folder = s
            .files
            .get(p)
            .is_some_and(|f| f.mime == FOLDER_MIME && !f.trashed);
        if p != MY_DRIVE && !is_folder {
            return Response::error(404, "notFound", &format!("File not found: {p}."));
        }
    }
    let properties: BTreeMap<String, String> = meta
        .get("properties")
        .and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string())))
                .collect()
        })
        .unwrap_or_default();
    let id = s.id("fake");
    let modified = s.tick();
    let f = FakeFile {
        id: id.clone(),
        name,
        mime,
        parents,
        content,
        modified,
        trashed: false,
        shortcut: None,
        properties,
    };
    let v = f.to_json();
    s.files.insert(id, f);
    Response::json(200, v)
}

fn upload(req: &Request, rest: &str, addr: SocketAddr, s: &mut State) -> Response {
    if let Some(sid) = req.param("upload_id") {
        return resumable_put(req, sid, s);
    }
    let kind = req.param("uploadType").unwrap_or("");
    let target = (!rest.is_empty()).then(|| rest.to_string());
    if let Some(t) = &target {
        if !s.files.get(t).is_some_and(|f| !f.trashed) {
            return Response::error(404, "notFound", &format!("File not found: {t}."));
        }
    }
    match kind {
        "media" => {
            let Some(id) = target else {
                return Response::error(400, "badRequest", "media upload needs a file id here");
            };
            let tick = s.tick();
            let f = s.files.get_mut(&id).expect("checked");
            f.content = req.body.clone();
            f.modified = tick;
            Response::json(200, f.to_json())
        }
        "multipart" => {
            let ct = req.header("content-type").unwrap_or("");
            let Some(boundary) = ct.split("boundary=").nth(1) else {
                return Response::error(400, "badRequest", "no boundary");
            };
            let Some((meta, content)) = split_multipart(&req.body, boundary.trim()) else {
                return Response::error(400, "badRequest", "bad multipart body");
            };
            match target {
                Some(id) => {
                    let tick = s.tick();
                    let f = s.files.get_mut(&id).expect("checked");
                    f.content = content;
                    f.modified = tick;
                    Response::json(200, f.to_json())
                }
                None => create(s, &meta, content),
            }
        }
        "resumable" => {
            let total: u64 = req
                .header("x-upload-content-length")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let meta: Value = serde_json::from_slice(&req.body).unwrap_or(json!({}));
            let sid = s.id("session");
            s.sessions.insert(
                sid.clone(),
                Session {
                    target,
                    meta,
                    total,
                    data: Vec::new(),
                },
            );
            let host = if s.foreign_sessions {
                format!("localhost:{}", addr.port())
            } else {
                addr.to_string()
            };
            Response::json(200, json!({})).header(
                "Location",
                format!("http://{host}/upload/drive/v3/files?uploadType=resumable&upload_id={sid}"),
            )
        }
        _ => Response::error(400, "badRequest", "unknown uploadType"),
    }
}

fn resumable_put(req: &Request, sid: &str, s: &mut State) -> Response {
    let Some(session) = s.sessions.get_mut(sid) else {
        return Response::error(404, "notFound", "no such upload session");
    };
    let range = req
        .header("content-range")
        .unwrap_or("")
        .trim_start_matches("bytes ")
        .to_string();
    let incomplete = |held: usize| {
        let r = Response::empty(308);
        if held == 0 {
            r
        } else {
            r.header("Range", format!("bytes=0-{}", held - 1))
        }
    };
    if range.starts_with("*/") {
        let held = session.data.len();
        if held as u64 >= session.total {
            return finish(sid, s);
        }
        return incomplete(held);
    }
    let span = range.split('/').next().unwrap_or("");
    let start: usize = span
        .split('-')
        .next()
        .and_then(|a| a.parse().ok())
        .unwrap_or(0);
    if start != session.data.len() {
        return incomplete(session.data.len());
    }
    session.data.extend_from_slice(&req.body);
    if (session.data.len() as u64) < session.total {
        return incomplete(session.data.len());
    }
    finish(sid, s)
}

fn finish(sid: &str, s: &mut State) -> Response {
    let session = s.sessions.remove(sid).expect("present");
    match session.target {
        Some(id) => {
            let tick = s.tick();
            let Some(f) = s.files.get_mut(&id) else {
                return Response::error(404, "notFound", "the file went away");
            };
            f.content = session.data;
            f.modified = tick;
            Response::json(200, f.to_json())
        }
        None => create(s, &session.meta, session.data),
    }
}

fn split_multipart(body: &[u8], boundary: &str) -> Option<(Value, Vec<u8>)> {
    let delim = format!("--{boundary}");
    let find = |needle: &[u8], from: usize| {
        body.get(from..)?
            .windows(needle.len())
            .position(|w| w == needle)
            .map(|p| p + from)
    };
    let first = find(delim.as_bytes(), 0)?;
    let meta_start = find(b"\r\n\r\n", first)? + 4;
    let second = find(delim.as_bytes(), meta_start)?;
    let meta: Value = serde_json::from_slice(body.get(meta_start..second.checked_sub(2)?)?).ok()?;
    let content_start = find(b"\r\n\r\n", second)? + 4;
    let end = find(format!("\r\n--{boundary}--").as_bytes(), content_start)?;
    Some((meta, body[content_start..end].to_vec()))
}

fn list(req: &Request, s: &State) -> Response {
    let q = req.param("q").unwrap_or("");
    let Some(expr) = Parser::new(q).parse() else {
        return Response::error(400, "invalid", &format!("Invalid Value: q ({q})"));
    };
    let matching: Vec<&FakeFile> = s
        .files
        .values()
        .filter(|f| expr.eval(f, &s.others))
        .collect();
    let page_size = req
        .param("pageSize")
        .and_then(|p| p.parse::<usize>().ok())
        .unwrap_or(100)
        .min(s.page_size);
    let offset: usize = req
        .param("pageToken")
        .and_then(|t| t.parse().ok())
        .unwrap_or(0);
    let page: Vec<Value> = matching
        .iter()
        .skip(offset)
        .take(page_size)
        .map(|f| f.to_json())
        .collect();
    let mut v = json!({"files": page});
    if offset + page_size < matching.len() {
        v["nextPageToken"] = json!((offset + page_size).to_string());
    }
    Response::json(200, v)
}

fn authorize(req: &Request, s: &mut State) -> Response {
    let (Some(redirect), Some(state), Some(challenge)) = (
        req.param("redirect_uri"),
        req.param("state"),
        req.param("code_challenge"),
    ) else {
        return Response::error(400, "invalid_request", "missing parameters");
    };
    if req.param("code_challenge_method") != Some("S256") {
        return Response::error(400, "invalid_request", "PKCE S256 required");
    }
    let code = s.id("code");
    let scope = s
        .granted
        .clone()
        .unwrap_or_else(|| req.param("scope").unwrap_or("").to_string());
    s.codes.insert(
        code.clone(),
        Pending {
            challenge: challenge.into(),
            redirect: redirect.into(),
            scope,
        },
    );
    let sep = if redirect.contains('?') { '&' } else { '?' };
    Response::empty(302).header(
        "Location",
        format!(
            "{redirect}{sep}code={code}&state={}",
            pk_cli_core::transport::percent_encode(state)
        ),
    )
}

fn token(req: &Request, s: &mut State) -> Response {
    let form: HashMap<String, String> = parse_query(&String::from_utf8_lossy(&req.body))
        .into_iter()
        .collect();
    if form.get("client_secret").map(String::as_str) != Some(CLIENT_SECRET) {
        return Response::json(
            401,
            json!({"error": "invalid_client", "error_description": "The OAuth client was not found."}),
        );
    }
    let bad_grant = |why: &str| {
        Response::json(
            400,
            json!({"error": "invalid_grant", "error_description": why}),
        )
    };
    match form.get("grant_type").map(String::as_str) {
        Some("authorization_code") => {
            let code = form.get("code").cloned().unwrap_or_default();
            let Some(p) = s.codes.remove(&code) else {
                return bad_grant("Bad Request");
            };
            let verifier = form.get("code_verifier").cloned().unwrap_or_default();
            if s256_challenge(&verifier) != p.challenge
                || form.get("redirect_uri") != Some(&p.redirect)
            {
                return bad_grant("Bad Request");
            }
            let n = s.next + 1;
            s.next = n;
            s.access = format!("fake-access-{n}");
            s.refresh = format!("fake-refresh-{n}");
            Response::json(
                200,
                json!({"access_token": s.access, "refresh_token": s.refresh,
                    "expires_in": 3599, "scope": p.scope, "token_type": "Bearer"}),
            )
        }
        Some("refresh_token") => {
            if form.get("refresh_token") != Some(&s.refresh) {
                return bad_grant("Token has been expired or revoked.");
            }
            let n = s.next + 1;
            s.next = n;
            s.access = format!("fake-access-{n}");
            Response::json(
                200,
                json!({"access_token": s.access, "expires_in": 3599,
                    "scope": "https://www.googleapis.com/auth/drive.file", "token_type": "Bearer"}),
            )
        }
        _ => Response::json(400, json!({"error": "unsupported_grant_type"})),
    }
}

// ── the query language, as much of it as the backend sends ─────────────

enum Expr {
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Name(String),
    InParents(String),
    Trashed(bool),
    Mime(bool, String),
    /// `properties has { key='k' and value='v' }`.
    Property(String, String),
    /// `'me' in owners`.
    MineOwned,
}

impl Expr {
    fn eval(&self, f: &FakeFile, others: &std::collections::HashSet<String>) -> bool {
        match self {
            Expr::And(a, b) => a.eval(f, others) && b.eval(f, others),
            Expr::Or(a, b) => a.eval(f, others) || b.eval(f, others),
            Expr::MineOwned => !others.contains(&f.id),
            Expr::Name(n) => &f.name == n,
            Expr::InParents(p) if p == "root" => f.parents.iter().any(|x| x == MY_DRIVE),
            Expr::InParents(p) => f.parents.contains(p),
            Expr::Trashed(t) => f.trashed == *t,
            Expr::Mime(eq, m) => (&f.mime == m) == *eq,
            Expr::Property(k, v) => f.properties.get(k) == Some(v),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Lit(String),
    Word(String),
    Op(&'static str),
    Open,
    Close,
    OpenBrace,
    CloseBrace,
}

struct Parser {
    toks: Vec<Tok>,
    at: usize,
}

impl Parser {
    fn new(q: &str) -> Parser {
        let mut toks = Vec::new();
        let mut chars = q.chars().peekable();
        while let Some(&c) = chars.peek() {
            match c {
                '(' => {
                    chars.next();
                    toks.push(Tok::Open);
                }
                ')' => {
                    chars.next();
                    toks.push(Tok::Close);
                }
                '{' => {
                    chars.next();
                    toks.push(Tok::OpenBrace);
                }
                '}' => {
                    chars.next();
                    toks.push(Tok::CloseBrace);
                }
                '\'' => {
                    chars.next();
                    let mut lit = String::new();
                    while let Some(c) = chars.next() {
                        match c {
                            '\\' => lit.extend(chars.next()),
                            '\'' => break,
                            c => lit.push(c),
                        }
                    }
                    toks.push(Tok::Lit(lit));
                }
                '=' => {
                    chars.next();
                    toks.push(Tok::Op("="));
                }
                '!' => {
                    chars.next();
                    chars.next();
                    toks.push(Tok::Op("!="));
                }
                c if c.is_alphanumeric() => {
                    let mut w = String::new();
                    while let Some(&c) = chars.peek().filter(|c| c.is_alphanumeric()) {
                        w.push(c);
                        chars.next();
                    }
                    toks.push(Tok::Word(w));
                }
                _ => {
                    chars.next();
                }
            }
        }
        Parser { toks, at: 0 }
    }

    fn parse(mut self) -> Option<Expr> {
        if self.toks.is_empty() {
            return Some(Expr::Trashed(false));
        }
        let e = self.or()?;
        (self.at == self.toks.len()).then_some(e)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.at).cloned();
        self.at += 1;
        t
    }

    fn peek_word(&self, w: &str) -> bool {
        matches!(self.toks.get(self.at), Some(Tok::Word(x)) if x == w)
    }

    fn or(&mut self) -> Option<Expr> {
        let mut e = self.and()?;
        while self.peek_word("or") {
            self.at += 1;
            e = Expr::Or(Box::new(e), Box::new(self.and()?));
        }
        Some(e)
    }

    fn and(&mut self) -> Option<Expr> {
        let mut e = self.term()?;
        while self.peek_word("and") {
            self.at += 1;
            e = Expr::And(Box::new(e), Box::new(self.term()?));
        }
        Some(e)
    }

    fn term(&mut self) -> Option<Expr> {
        match self.next()? {
            Tok::Open => {
                let e = self.or()?;
                (self.next()? == Tok::Close).then_some(e)
            }
            Tok::Lit(id) => {
                if self.next()? != Tok::Word("in".into()) {
                    return None;
                }
                match self.next()? {
                    Tok::Word(w) if w == "parents" => Some(Expr::InParents(id)),
                    Tok::Word(w) if w == "owners" && id == "me" => Some(Expr::MineOwned),
                    _ => None,
                }
            }
            Tok::Word(field) if field == "properties" => {
                let word = |t: Option<Tok>, w: &str| t == Some(Tok::Word(w.into()));
                let eq = |t: Option<Tok>| t == Some(Tok::Op("="));
                if !word(self.next(), "has") || self.next()? != Tok::OpenBrace {
                    return None;
                }
                if !word(self.next(), "key") || !eq(self.next()) {
                    return None;
                }
                let Tok::Lit(key) = self.next()? else {
                    return None;
                };
                if !word(self.next(), "and") || !word(self.next(), "value") || !eq(self.next()) {
                    return None;
                }
                let Tok::Lit(value) = self.next()? else {
                    return None;
                };
                (self.next()? == Tok::CloseBrace).then_some(Expr::Property(key, value))
            }
            Tok::Word(field) => {
                let Tok::Op(op) = self.next()? else {
                    return None;
                };
                match (field.as_str(), self.next()?) {
                    ("name", Tok::Lit(n)) if op == "=" => Some(Expr::Name(n)),
                    ("trashed", Tok::Word(b)) if op == "=" => Some(Expr::Trashed(b == "true")),
                    ("mimeType", Tok::Lit(m)) => Some(Expr::Mime(op == "=", m)),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_subset_parses_and_matches() {
        let f = FakeFile {
            id: "x".into(),
            name: "it's.pdf".into(),
            mime: "application/pdf".into(),
            parents: vec!["p1".into()],
            content: Vec::new(),
            modified: 0,
            trashed: false,
            shortcut: None,
            properties: BTreeMap::new(),
        };
        let q = super::super::files::quote;
        let yes = [
            format!(
                "name = {} and {} in parents and trashed = false and mimeType != {}",
                q("it's.pdf"),
                q("p1"),
                q(FOLDER_MIME)
            ),
            format!(
                "({} in parents or {} in parents) and trashed = false",
                q("p0"),
                q("p1")
            ),
        ];
        for text in &yes {
            assert!(
                Parser::new(text)
                    .parse()
                    .expect(text)
                    .eval(&f, &Default::default()),
                "{text}"
            );
        }
        let no = format!("{} in parents and mimeType = {}", q("p1"), q(FOLDER_MIME));
        assert!(!Parser::new(&no)
            .parse()
            .unwrap()
            .eval(&f, &Default::default()));
        let others: std::collections::HashSet<String> = ["x".to_string()].into();
        let mine = Parser::new("'me' in owners").parse().unwrap();
        assert!(mine.eval(&f, &Default::default()));
        assert!(!mine.eval(&f, &others));
        assert!(Parser::new("'someone' in owners").parse().is_none());
        assert!(Parser::new("name contains 'x'").parse().is_none());
        assert_eq!(decode("a%27b+c%2F"), "a'b c/");
    }
}
