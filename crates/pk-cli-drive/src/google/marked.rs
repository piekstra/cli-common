//! Folders found by a mark instead of a path.
//!
//! A CLI that makes one folder for its data, and a web app of the same Cloud
//! project that must find it, agree on a mark: a public custom property
//! (`properties` in the Drive API) set when the folder is made. The folder
//! can then be renamed or moved, and both still find it with one query.
//!
//! The property is public, not an `appProperties` pair. Google documents
//! `appProperties` as private to "the requesting app" without saying whether
//! that is the OAuth client or the Cloud project, so a Desktop client's mark
//! might not be visible to the project's Web client. A public property is
//! visible to every app; the `drive.file` scope still shows each client only
//! the files its own project made or was given.

use pk_cli_config::profile::ProfileName;
use pk_cli_core::CliError;
use serde_json::json;

use super::api::is_ambiguous;
use super::commands::DriveCli;
use super::files::{parse_rfc3339, quote, DriveFile, FIELDS, FOLDER_MIME};

/// Drive's limit on one property: the key and the value together, in bytes
/// of UTF-8.
const PROPERTY_BYTES: usize = 124;

/// A public property `key` = `value` that marks a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    key: String,
    value: String,
}

impl Mark {
    /// A mark of letters, digits, `.`, `-` and `_` only, so it needs no
    /// escaping in a query, with key and value within Drive's 124 bytes.
    /// Anything else is exit 2.
    pub fn new(key: &str, value: &str) -> Result<Self, CliError> {
        let plain = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        };
        if !plain(key) || !plain(value) {
            return Err(CliError::Usage(format!(
                "a folder mark is letters, digits, `.`, `-` and `_` only: `{key}` = `{value}`"
            )));
        }
        if key.len() + value.len() > PROPERTY_BYTES {
            return Err(CliError::Usage(format!(
                "a folder mark's key and value are at most {PROPERTY_BYTES} bytes together"
            )));
        }
        Ok(Mark {
            key: key.into(),
            value: value.into(),
        })
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    /// The query for folders carrying this mark, not in the trash.
    pub fn query(&self) -> String {
        format!(
            "properties has {{ key={} and value={} }} and mimeType = {} and trashed = false",
            quote(&self.key),
            quote(&self.value),
            quote(FOLDER_MIME)
        )
    }
}

/// A marked folder as Drive answered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkedFolder {
    pub id: String,
    pub name: String,
    /// The folders it is in, by id (My Drive by its own id, never `root`).
    pub parents: Vec<String>,
    /// Unix seconds.
    pub modified: Option<i64>,
}

impl From<DriveFile> for MarkedFolder {
    fn from(f: DriveFile) -> Self {
        MarkedFolder {
            modified: f.modified_time.as_deref().and_then(parse_rfc3339),
            id: f.id,
            name: f.name,
            parents: f.parents,
        }
    }
}

impl DriveCli {
    /// Every folder this profile's sign-in can see that carries `mark`, in
    /// any place, sorted by id. Under `drive.file` that is the folders the
    /// project's clients made. The caller decides what none, or more than
    /// one, means.
    pub fn marked_folders(
        &self,
        profile: &ProfileName,
        mark: &Mark,
    ) -> Result<Vec<MarkedFolder>, CliError> {
        self.require_configured(profile)?;
        let what = format!(
            "looking for folders marked `{}={}` in Drive profile `{profile}`",
            mark.key, mark.value
        );
        let api = self.api(profile)?;
        let mut found: Vec<MarkedFolder> = api
            .list(&what, &mark.query())?
            .into_iter()
            .filter(|f| f.mime_type == FOLDER_MIME)
            .map(MarkedFolder::from)
            .collect();
        found.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(found)
    }

    /// Make a folder `name` at the top of My Drive carrying `mark`. It
    /// makes one every time it is called: look with
    /// [`DriveCli::marked_folders`] first. A create whose answer was lost
    /// (a timeout, a 5xx) is looked for by its mark and name at the top of
    /// My Drive before it is tried again, so it never leaves two. One found
    /// there is taken as the one this call made: a caller that looked first
    /// and found none can tell only a folder made since then.
    pub fn make_marked_folder(
        &self,
        profile: &ProfileName,
        name: &str,
        mark: &Mark,
    ) -> Result<MarkedFolder, CliError> {
        let name = name.trim();
        if name.is_empty() || name.contains('/') {
            return Err(CliError::Usage(
                "a folder name is needed, with no `/` in it".into(),
            ));
        }
        self.require_configured(profile)?;
        let what = format!("making the folder `{name}` in Drive profile `{profile}`");
        let api = self.api(profile)?;
        let url = format!("{}/files", api.endpoints.api);
        let body = json!({
            "name": name,
            "mimeType": FOLDER_MIME,
            "parents": ["root"],
            "properties": { mark.key.as_str(): mark.value.as_str() },
        });
        for attempt in 0..3 {
            match api.call(&what, false, &[], &|http| {
                http.post(&url).query(&[("fields", FIELDS)]).json(&body)
            }) {
                Ok(answer) => return answer.json::<DriveFile>(&what).map(MarkedFolder::from),
                Err(e) if is_ambiguous(&e) && attempt < 2 => {
                    // Only where this call makes it: the top of My Drive.
                    let here = format!("{} and 'root' in parents", mark.query());
                    let made = api.list(&what, &here)?.into_iter().find(|f| f.name == name);
                    if let Some(made) = made {
                        return Ok(made.into());
                    }
                }
                Err(e) => return Err(e),
            }
        }
        unreachable!("the loop returns on its last attempt")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_is_plain_text_within_drives_limit() {
        assert!(Mark::new("taxWorkspace", "root").is_ok());
        assert!(Mark::new("a.b-c_d", "1").is_ok());
        for (k, v) in [
            ("", "x"),
            ("x", ""),
            ("it's", "x"),
            ("x", "a b"),
            ("x", "}"),
        ] {
            assert_eq!(Mark::new(k, v).unwrap_err().exit_code(), 2, "{k:?}={v:?}");
        }
        let long = "x".repeat(PROPERTY_BYTES);
        assert_eq!(Mark::new(&long, "y").unwrap_err().exit_code(), 2);
    }

    #[test]
    fn the_query_names_the_property_the_kind_and_not_the_trash() {
        let q = Mark::new("taxWorkspace", "root").unwrap().query();
        assert_eq!(
            q,
            "properties has { key='taxWorkspace' and value='root' } and \
             mimeType = 'application/vnd.google-apps.folder' and trashed = false"
        );
    }
}
