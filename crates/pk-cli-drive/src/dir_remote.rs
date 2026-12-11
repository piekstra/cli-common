//! A remote for tests: a plain directory behind [`RemoteRead`] and
//! [`RemoteStore`], with a log of the calls made and a switch that fails
//! every call. The cache's write paths and the trait's defaults are tested
//! over it with no network and no child process.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pk_cli_core::CliError;

use crate::backend::{check_deletable, occupied, FileEntry};
use crate::remote::{sealed::Sealed, RemoteRead, RemoteStore, DEFAULT_TEMP_PREFIX};

/// How a [`DirRemote`] names its paths in messages.
const SPEC: &str = "test:State";

/// The directory and the call log a test keeps. [`DirStore::remote`] hands
/// out remotes over them, so the test still sees both once a cache owns
/// the remote.
pub struct DirStore {
    dir: tempfile::TempDir,
    calls: Arc<Mutex<Vec<String>>>,
    failing: bool,
}

impl DirStore {
    /// A store whose files are plain files under its own temp dir.
    pub fn backed() -> DirStore {
        DirStore {
            dir: tempfile::tempdir().unwrap(),
            calls: Arc::default(),
            failing: false,
        }
    }

    /// A store whose every call fails as upstream (exit 5), as a remote
    /// does that is out of quota.
    pub fn failing() -> DirStore {
        DirStore {
            failing: true,
            ..DirStore::backed()
        }
    }

    pub fn remote(&self) -> DirRemote {
        DirRemote {
            root: self.dir.path().join("State"),
            calls: Arc::clone(&self.calls),
            failing: self.failing,
        }
    }

    /// The file the store keeps for `rel`.
    pub fn file(&self, rel: &str) -> PathBuf {
        self.dir.path().join("State").join(rel)
    }

    /// Every call made so far, `<verb> <rel>`, in order.
    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

/// One handle on a [`DirStore`].
pub struct DirRemote {
    root: PathBuf,
    calls: Arc<Mutex<Vec<String>>>,
    failing: bool,
}

impl DirRemote {
    fn call(&self, verb: &str, rel: &str) -> Result<(), CliError> {
        self.calls.lock().unwrap().push(format!("{verb} {rel}"));
        if self.failing {
            return Err(CliError::Upstream(format!(
                "{verb} {}: quota exceeded",
                self.target(rel)
            )));
        }
        Ok(())
    }

    fn path(&self, rel: &str) -> PathBuf {
        if rel.is_empty() {
            self.root.clone()
        } else {
            self.root.join(rel)
        }
    }

    fn parent_of(&self, rel: &str) -> Result<(), CliError> {
        if let Some(parent) = self.path(rel).parent() {
            fs::create_dir_all(parent).map_err(io)?;
        }
        Ok(())
    }
}

fn io(e: std::io::Error) -> CliError {
    CliError::Other(e.to_string())
}

fn walk(base: &Path, dir: &Path, out: &mut Vec<FileEntry>) {
    let Ok(read) = fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(base, &path, out);
        } else if let Ok(rel) = path.strip_prefix(base) {
            out.push(FileEntry {
                rel: rel.to_string_lossy().replace('\\', "/"),
                size: entry.metadata().ok().map(|m| m.len()),
                modified: None,
                md5: None,
            });
        }
    }
}

impl RemoteRead for DirRemote {
    fn target(&self, rel: &str) -> String {
        if rel.is_empty() {
            SPEC.into()
        } else {
            format!("{SPEC}/{rel}")
        }
    }

    fn cat(&self, rel: &str) -> Result<Option<String>, CliError> {
        self.call("cat", rel)?;
        match fs::read_to_string(self.path(rel)) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io(e)),
        }
    }

    /// Every file below `rel`; a missing folder lists empty.
    fn list_entries(&self, rel: &str) -> Result<Vec<FileEntry>, CliError> {
        self.call("list", rel)?;
        let base = self.path(rel);
        let mut out = Vec::new();
        walk(&base, &base, &mut out);
        out.sort_by(|a, b| a.rel.cmp(&b.rel));
        Ok(out)
    }
}

impl Sealed for DirRemote {}

impl RemoteStore for DirRemote {
    fn write(&self, rel: &str, content: &str) -> Result<(), CliError> {
        self.call("write", rel)?;
        self.parent_of(rel)?;
        fs::write(self.path(rel), content).map_err(io)
    }

    fn copy_in(&self, local: &Path, rel: &str) -> Result<(), CliError> {
        self.call("copy_in", rel)?;
        self.parent_of(rel)?;
        fs::copy(local, self.path(rel)).map(|_| ()).map_err(io)
    }

    fn copy_out(&self, rel: &str, local: &Path) -> Result<(), CliError> {
        self.call("copy_out", rel)?;
        if !self.path(rel).is_file() {
            return Err(CliError::NotFound(format!(
                "{}: no such file",
                self.target(rel)
            )));
        }
        fs::copy(self.path(rel), local).map(|_| ()).map_err(io)
    }

    fn move_to(&self, rel_from: &str, rel_to: &str) -> Result<(), CliError> {
        self.call("move_to", rel_from)?;
        self.parent_of(rel_to)?;
        fs::rename(self.path(rel_from), self.path(rel_to)).map_err(io)
    }

    fn move_no_clobber(&self, rel_from: &str, rel_to: &str) -> Result<(), CliError> {
        self.call("move_no_clobber", rel_from)?;
        if self.path(rel_to).exists() {
            return Err(occupied(&self.target(rel_to)));
        }
        self.parent_of(rel_to)?;
        fs::rename(self.path(rel_from), self.path(rel_to)).map_err(io)
    }

    /// A `rel` naming no file is refused before the call; a folder at `rel`
    /// is no file: `false`.
    fn delete_file(&self, rel: &str) -> Result<bool, CliError> {
        check_deletable(rel)?;
        self.call("delete_file", rel)?;
        let path = self.path(rel);
        if !path.is_file() {
            return Ok(false);
        }
        fs::remove_file(path).map_err(io)?;
        Ok(true)
    }

    fn exists(&self, rel: &str) -> Result<bool, CliError> {
        self.call("exists", rel)?;
        Ok(self.path(rel).exists())
    }

    fn mkdir(&self, rel: &str) -> Result<(), CliError> {
        self.call("mkdir", rel)?;
        fs::create_dir_all(self.path(rel)).map_err(io)
    }

    fn list_dirs(&self, rel: &str) -> Result<Vec<String>, CliError> {
        self.call("list_dirs", rel)?;
        let mut dirs: Vec<String> = fs::read_dir(self.path(rel))
            .map(|read| {
                read.flatten()
                    .filter(|e| e.path().is_dir())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        dirs.sort();
        Ok(dirs)
    }

    fn temp_name_prefix(&self) -> &str {
        DEFAULT_TEMP_PREFIX
    }

    fn with_budget(self, _budget: Duration) -> Self {
        self
    }
}
