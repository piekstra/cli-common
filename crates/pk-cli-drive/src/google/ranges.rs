//! Byte ranges of one Drive file, many in one call: a zip's central
//! directory, then the members it names, without the rest of the archive.
//!
//! Ranges are cut into pieces of at most [`PIECE`], fetched several at a time
//! on one HTTP client and written in the order asked, so neither a long range
//! nor thousands of short ones are held whole. Drive's md5 covers a whole
//! file and cannot check a part of one. What is checked instead: each
//! answer's status and `Content-Range`, the count of bytes, and that the file
//! is the same version after the last byte as before the first.

use std::io::{Read, Write};
use std::ops::Range;

use pk_cli_core::CliError;
use reqwest::blocking::Response;
use serde::Deserialize;

use super::api::{Api, Opened, Tries};
use super::drive::Drive;
use super::files::{DriveFile, FIELDS};
use super::pool;
use crate::reason;

/// The most bytes one request asks for.
const PIECE: u64 = 8 * 1024 * 1024;
/// The most bytes held at once, on their way or waiting for an earlier
/// piece: every worker with a full piece.
const HELD: u64 = 64 * 1024 * 1024;
/// A dropped answer that brought at least this much starts the count of
/// attempts again: a slow or flaky line that moves forward is not given up.
const PROGRESS: usize = 64 * 1024;

/// A range of a file's bytes, written as in an HTTP `Range` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ByteRange {
    /// `START-END`: from byte `start` to byte `end`, both included, counted
    /// from 0.
    Between { start: u64, end: u64 },
    /// `START-`: from byte `start` to the end of the file.
    From { start: u64 },
    /// `-N`: the last `len` bytes.
    Last { len: u64 },
}

impl ByteRange {
    /// `START-END`, `START-` or `-N`. Exit 2 for anything else, an end before
    /// its start and `-0`.
    pub fn parse(text: &str) -> Result<Self, CliError> {
        let bad = |why: &str| {
            CliError::Usage(format!(
                "`{}` is not a byte range: {why}; write START-END (both included, from 0), \
                 START- (to the end) or -N (the last N bytes)",
                text.escape_debug()
            ))
        };
        let number = |s: &str| -> Result<u64, CliError> {
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad("it takes whole numbers"));
            }
            s.parse().map_err(|_| bad("the number is too large"))
        };
        match text.trim().split_once('-') {
            None => Err(bad("it has no `-`")),
            Some(("", len)) => match number(len)? {
                0 => Err(bad("the last 0 bytes are none")),
                len => Ok(ByteRange::Last { len }),
            },
            Some((start, "")) => Ok(ByteRange::From {
                start: number(start)?,
            }),
            Some((start, end)) => {
                let (start, end) = (number(start)?, number(end)?);
                if end < start {
                    return Err(bad("it ends before it starts"));
                }
                Ok(ByteRange::Between { start, end })
            }
        }
    }

    /// The bytes this names in a file of `size` bytes, or `None` when it
    /// names one the file does not have. A range is never cut to fit, so a
    /// caller always gets the count it asked for.
    pub fn within(&self, size: u64) -> Option<Range<u64>> {
        match *self {
            ByteRange::Between { start, end } => {
                (start <= end && end < size).then(|| start..end + 1)
            }
            ByteRange::From { start } => (start < size).then_some(start..size),
            ByteRange::Last { len } => (len > 0 && len <= size).then(|| size - len..size),
        }
    }
}

impl std::fmt::Display for ByteRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ByteRange::Between { start, end } => write!(f, "{start}-{end}"),
            ByteRange::From { start } => write!(f, "{start}-"),
            ByteRange::Last { len } => write!(f, "-{len}"),
        }
    }
}

impl std::str::FromStr for ByteRange {
    type Err = CliError;
    fn from_str(s: &str) -> Result<Self, CliError> {
        ByteRange::parse(s)
    }
}

/// A file with the revision its bytes are at.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Versioned {
    #[serde(flatten)]
    pub file: DriveFile,
    #[serde(default)]
    head_revision_id: Option<String>,
}

impl Versioned {
    /// Whether `later` holds the same bytes. Drive makes a new head revision
    /// for new content and keeps it through a rename or a move. Where it
    /// names none, the md5, size and modified time decide.
    fn same_bytes(&self, later: &Versioned) -> bool {
        match (&self.head_revision_id, &later.head_revision_id) {
            (Some(a), Some(b)) => a == b,
            _ => {
                self.file.md5() == later.file.md5()
                    && self.file.size == later.file.size
                    && self.file.modified_time == later.file.modified_time
            }
        }
    }
}

fn changed(what: &str) -> CliError {
    CliError::Upstream(format!(
        "{what}: the file changed in Google Drive while its ranges were read, so the bytes \
         already given may be of two versions; discard them"
    ))
    .because(reason::FILE_CHANGED)
    .with_remedy("read the file's size and offsets again, then its ranges")
}

/// The ranges of one file, checked against its size and ready to read: what
/// [`Drive::ranges`] gives. Nothing is fetched before [`RangeRead::write_to`].
pub struct RangeRead<'a> {
    drive: &'a Drive,
    what: String,
    start: Versioned,
    size: u64,
    spans: Vec<Range<u64>>,
}

impl std::fmt::Debug for RangeRead<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RangeRead")
            .field("file", &self.start.file)
            .field("spans", &self.spans)
            .finish_non_exhaustive()
    }
}

impl RangeRead<'_> {
    /// The file's metadata, as it was before the first byte.
    pub fn file(&self) -> &DriveFile {
        &self.start.file
    }

    /// The whole file's size in bytes.
    pub fn file_size(&self) -> u64 {
        self.size
    }

    /// Where each range is in the file, in the order asked.
    pub fn spans(&self) -> &[Range<u64>] {
        &self.spans
    }

    /// How many bytes [`RangeRead::write_to`] writes in all.
    pub fn total(&self) -> u64 {
        self.spans
            .iter()
            .fold(0, |n, s| n.saturating_add(s.end - s.start))
    }

    /// Fetch the ranges and write their bytes to `out`, one after another in
    /// the order asked, nothing between them.
    ///
    /// Up to [`Drive::transfers`] requests run at once and at most 64 MiB is
    /// held. A dropped connection goes on from the byte it reached. The bytes
    /// are not checked against an md5, which Drive has only for a whole file.
    ///
    /// `out` may hold bytes already when this fails: they count only once it
    /// returns `Ok`. A file whose content changed meanwhile is exit 5, reason
    /// `file_changed`, found by one more metadata read after the last byte.
    pub fn write_to(&self, out: &mut dyn Write) -> Result<(), CliError> {
        let pieces = self.spans.iter().flat_map(|s| {
            let end = s.end;
            (s.start..end)
                .step_by(PIECE as usize)
                .map(move |at| at..end.min(at.saturating_add(PIECE)))
        });
        let (api, id) = (self.drive.api(), &self.start.file.id);
        pool::in_order(
            pieces,
            self.drive.workers(),
            HELD,
            |p| p.end - p.start,
            |p| api.piece(&self.what, id, p, self.size),
            |bytes| {
                out.write_all(&bytes)
                    .map_err(|e| CliError::Other(format!("{}: writing the bytes: {e}", self.what)))
            },
        )?;
        out.flush()
            .map_err(|e| CliError::Other(format!("{}: writing the bytes: {e}", self.what)))?;
        match api.versioned(&self.what, id)? {
            Some(now) if self.start.same_bytes(&now) => Ok(()),
            _ => Err(changed(&self.what)),
        }
    }
}

impl Drive {
    /// The `ranges` of the file at `rel`, or by the spec's own id of any
    /// file, resolved against its size and ready to read. `None` when nothing
    /// is at a path; a wrong or trashed id is exit 4.
    ///
    /// A range that names a byte the file does not have is exit 2, reason
    /// `range_beyond_end`, before anything is fetched. A folder or a shortcut
    /// is exit 2, reason `not_a_file`; one of Google's own documents is exit
    /// 2, reason `google_document`.
    pub fn ranges(
        &self,
        rel: &str,
        ranges: &[ByteRange],
    ) -> Result<Option<RangeRead<'_>>, CliError> {
        let Some(start) = self.versioned_at(rel)? else {
            return Ok(None);
        };
        let what = self.reading(rel);
        if !start.file.is_blob() {
            return Err(self.no_bytes(rel));
        }
        let size = start.file.size().ok_or_else(|| {
            CliError::Upstream(format!("{what}: Google Drive gave no size for the file"))
        })?;
        let spans = ranges
            .iter()
            .map(|r| {
                r.within(size).ok_or_else(|| {
                    CliError::Usage(format!(
                        "{what}: the range {r} is beyond the file's end: it holds {size} bytes"
                    ))
                    .because(reason::RANGE_BEYOND_END)
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(RangeRead {
            drive: self,
            what,
            start,
            size,
            spans,
        }))
    }
}

impl Api {
    /// A file's metadata with its head revision; `None` when Drive does not
    /// know it.
    pub(crate) fn versioned(&self, what: &str, id: &str) -> Result<Option<Versioned>, CliError> {
        let url = format!("{}/files/{}", self.endpoints.api, id);
        let answer = self.call(what, true, &[404], &|http| {
            http.get(&url)
                .query(&[("fields", &format!("{FIELDS},trashed,headRevisionId"))])
        })?;
        if answer.status == 404 {
            return Ok(None);
        }
        answer.json(what).map(Some)
    }

    /// The bytes `span` of the file `id`, which holds `size`: exactly those,
    /// or an error. An answer that breaks off is asked for again from the
    /// byte it reached.
    fn piece(
        &self,
        what: &str,
        id: &str,
        span: Range<u64>,
        size: u64,
    ) -> Result<Vec<u8>, CliError> {
        let url = format!("{}/files/{}", self.endpoints.api, id);
        let want = (span.end - span.start) as usize;
        let mut got: Vec<u8> = Vec::with_capacity(want);
        let mut tries = Tries::default();
        loop {
            let asked = span.start + got.len() as u64..span.end;
            let opened = self.open(what, true, &[416], &mut tries, &|http| {
                http.get(&url)
                    .query(&[("alt", "media")])
                    .header("Range", format!("bytes={}-{}", asked.start, asked.end - 1))
            })?;
            let resp = match opened {
                Opened::Success(resp) => resp,
                // The range was inside the file when it was measured.
                Opened::Accepted(_) => return Err(changed(what)),
            };
            check_range(what, &resp, &asked, size)?;
            let before = got.len();
            // One byte more than asked shows an answer that is too long.
            let read = resp.take((want - before) as u64 + 1).read_to_end(&mut got);
            if got.len() > want {
                return Err(CliError::Upstream(format!(
                    "{what}: Google Drive sent more bytes than the range asked for"
                )));
            }
            if got.len() == want {
                return Ok(got);
            }
            if got.len() - before >= PROGRESS {
                tries.progressed();
            }
            let timed_out = read.is_err_and(|e| {
                e.get_ref()
                    .and_then(|e| e.downcast_ref::<reqwest::Error>())
                    .is_some_and(reqwest::Error::is_timeout)
            });
            let err = CliError::Upstream(format!(
                "{what}: Google Drive's answer {} at byte {}, before the end of the range",
                if timed_out { "timed out" } else { "broke off" },
                span.start + got.len() as u64
            ));
            self.wait(what, &mut tries, None, err)?;
        }
    }
}

/// The answer must be a 206 for exactly the bytes `asked` of a file of `size`
/// bytes. Its body is not read before this.
fn check_range(what: &str, resp: &Response, asked: &Range<u64>, size: u64) -> Result<(), CliError> {
    let status = resp.status().as_u16();
    if status != 206 {
        return Err(CliError::Upstream(format!(
            "{what}: Google Drive answered a ranged read with {status}, not 206"
        )));
    }
    let given = resp
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    match content_range(given) {
        Some((span, total)) if span == *asked && total == size => Ok(()),
        Some((_, total)) if total != size => Err(changed(what)),
        _ => Err(CliError::Upstream(format!(
            "{what}: Google Drive answered bytes {}-{} with the Content-Range `{}`",
            asked.start,
            asked.end - 1,
            given.escape_debug()
        ))),
    }
}

/// `bytes <first>-<last>/<size>`.
fn content_range(text: &str) -> Option<(Range<u64>, u64)> {
    let (span, size) = text.trim().strip_prefix("bytes ")?.split_once('/')?;
    let (first, last) = span.split_once('-')?;
    let last: u64 = last.parse().ok()?;
    Some((
        first.parse().ok()?..last.checked_add(1)?,
        size.parse().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_read_as_http_writes_them() {
        let ok = |s: &str| ByteRange::parse(s).unwrap();
        assert_eq!(ok("0-99"), ByteRange::Between { start: 0, end: 99 });
        assert_eq!(ok(" 7-7 "), ByteRange::Between { start: 7, end: 7 });
        assert_eq!(ok("100-"), ByteRange::From { start: 100 });
        assert_eq!(ok("-22"), ByteRange::Last { len: 22 });
        for r in ["0-99", "100-", "-22"] {
            assert_eq!(ok(r).to_string(), r);
        }
        for bad in [
            "",
            "-",
            "5",
            "9-3",
            "-0",
            "a-b",
            "1-2-3",
            "+1-2",
            "1 - 2",
            "0x1-2",
            "bytes=0-1",
            "99999999999999999999-",
        ] {
            let e = ByteRange::parse(bad).unwrap_err();
            assert_eq!(e.exit_code(), 2, "{bad}: {e}");
        }
    }

    #[test]
    fn a_range_is_inside_the_file_or_nothing() {
        let within = |s: &str, size| ByteRange::parse(s).unwrap().within(size);
        assert_eq!(within("0-9", 10), Some(0..10));
        assert_eq!(within("0-10", 10), None);
        assert_eq!(within("9-", 10), Some(9..10));
        assert_eq!(within("10-", 10), None);
        assert_eq!(within("-10", 10), Some(0..10));
        assert_eq!(within("-11", 10), None);
        assert_eq!(within("0-", 0), None);
        assert_eq!(within("0-18446744073709551615", 10), None);
    }

    #[test]
    fn a_content_range_reads_or_is_nothing() {
        assert_eq!(content_range("bytes 5-9/20"), Some((5..10, 20)));
        for bad in ["", "bytes */20", "bytes 5-9/*", "5-9/20", "bytes 5/20"] {
            assert_eq!(content_range(bad), None, "{bad}");
        }
    }

    fn version(revision: Option<&str>, md5: &str, name: &str) -> Versioned {
        let mut v = serde_json::json!({
            "id": "1ExampleFileId", "name": name, "mimeType": "application/zip",
            "size": "10", "md5Checksum": md5,
        });
        if let Some(r) = revision {
            v["headRevisionId"] = r.into();
        }
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn a_new_revision_is_other_bytes_and_a_rename_is_not() {
        let a = version(Some("r1"), "aa", "a.zip");
        assert!(a.same_bytes(&version(Some("r1"), "aa", "b.zip")));
        assert!(!a.same_bytes(&version(Some("r2"), "aa", "a.zip")));
        assert!(a.same_bytes(&version(None, "aa", "a.zip")));
        assert!(!a.same_bytes(&version(None, "bb", "a.zip")));
    }
}
