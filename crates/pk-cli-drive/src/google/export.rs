//! Google's own documents (Docs, Sheets, Slides) as a file: `files.export`.
//!
//! Such a document holds no bytes of its own and no md5, so it is converted
//! on the way out. Drive keeps no checksum of the converted bytes, so an
//! export is not checked the way a download is. Drive refuses to export
//! more than 10 MB (`exportSizeLimitExceeded`).

use std::collections::BTreeMap;

use pk_cli_core::CliError;
use serde::Deserialize;

use super::api::Api;
use super::error::GoogleError;

/// A format a Google document can be exported as. Which ones a document
/// offers depends on its type: Drive lists them in `exportLinks`, and
/// [`super::Drive::export`] refuses one it does not offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ExportFormat {
    /// Plain text (Docs, Slides).
    Txt,
    /// Markdown (Docs).
    Md,
    /// HTML (Docs).
    Html,
    /// PDF (Docs, Sheets, Slides, Drawings).
    Pdf,
    /// Word (Docs).
    Docx,
    /// Excel (Sheets).
    Xlsx,
    /// The first sheet as comma-separated values (Sheets).
    Csv,
    /// PowerPoint (Slides).
    Pptx,
}

impl ExportFormat {
    /// Every format, in the order help and refusals list them.
    pub const ALL: [ExportFormat; 8] = [
        ExportFormat::Txt,
        ExportFormat::Md,
        ExportFormat::Html,
        ExportFormat::Pdf,
        ExportFormat::Docx,
        ExportFormat::Xlsx,
        ExportFormat::Csv,
        ExportFormat::Pptx,
    ];

    /// Its name, which is also the file extension an export gets: `md`.
    pub fn name(self) -> &'static str {
        match self {
            ExportFormat::Txt => "txt",
            ExportFormat::Md => "md",
            ExportFormat::Html => "html",
            ExportFormat::Pdf => "pdf",
            ExportFormat::Docx => "docx",
            ExportFormat::Xlsx => "xlsx",
            ExportFormat::Csv => "csv",
            ExportFormat::Pptx => "pptx",
        }
    }

    /// The MIME type `files.export` is asked for.
    pub fn mime(self) -> &'static str {
        match self {
            ExportFormat::Txt => "text/plain",
            ExportFormat::Md => "text/markdown",
            ExportFormat::Html => "text/html",
            ExportFormat::Pdf => "application/pdf",
            ExportFormat::Docx => {
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            }
            ExportFormat::Xlsx => {
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
            }
            ExportFormat::Csv => "text/csv",
            ExportFormat::Pptx => {
                "application/vnd.openxmlformats-officedocument.presentationml.presentation"
            }
        }
    }

    /// The format a name (`md`, `MD`, `.md`) means; `None` for any other.
    pub fn parse(name: &str) -> Option<ExportFormat> {
        let name = name.trim().trim_start_matches('.').to_ascii_lowercase();
        ExportFormat::ALL.into_iter().find(|f| f.name() == name)
    }

    /// Every name, comma-separated: `txt, md, html, …`.
    pub fn names() -> String {
        ExportFormat::ALL
            .iter()
            .map(|f| f.name())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl std::fmt::Display for ExportFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// One Google document, converted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Exported {
    pub id: String,
    /// The document's name in Drive, without the format's extension.
    pub name: String,
    /// The Google type: `document`, `spreadsheet`, `presentation`, …
    pub kind: String,
    pub format: ExportFormat,
    /// The converted bytes. Drive keeps no md5 of them.
    pub bytes: Vec<u8>,
}

/// What Drive says of an item before an export.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExportInfo {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    #[serde(default)]
    pub export_links: BTreeMap<String, String>,
    /// A trashed document is not exported: it is as gone as a 404.
    #[serde(default)]
    pub trashed: bool,
}

impl ExportInfo {
    /// The Google type, without its `application/vnd.google-apps.` prefix;
    /// `None` for a file with bytes of its own.
    pub fn google_kind(&self) -> Option<&str> {
        self.mime_type.strip_prefix("application/vnd.google-apps.")
    }

    /// The formats this document offers, of those gdrv knows.
    pub fn offered(&self) -> Vec<ExportFormat> {
        ExportFormat::ALL
            .into_iter()
            .filter(|f| self.export_links.contains_key(f.mime()))
            .collect()
    }
}

impl Api {
    /// What an export needs to know of `id`; `None` when Drive does not
    /// know it (or this sign-in may not see it).
    pub(crate) fn export_info(&self, what: &str, id: &str) -> Result<Option<ExportInfo>, CliError> {
        let url = format!("{}/files/{}", self.endpoints.api, id);
        let answer = self.call(what, true, &[404], &|http| {
            http.get(&url)
                .query(&[("fields", "id,name,mimeType,exportLinks,trashed")])
        })?;
        if answer.status == 404 {
            return Ok(None);
        }
        answer.json(what).map(Some)
    }

    /// The document `id` converted to `format`. Drive's 10 MB limit is
    /// reason `export_too_large`.
    pub(crate) fn export(
        &self,
        what: &str,
        id: &str,
        format: ExportFormat,
    ) -> Result<Vec<u8>, CliError> {
        let url = format!("{}/files/{}/export", self.endpoints.api, id);
        let answer = self.call(what, true, &[403], &|http| {
            http.get(&url).query(&[("mimeType", format.mime())])
        })?;
        if answer.status == 403 {
            let refusal = GoogleError::parse(403, &answer.body);
            if refusal.has_reason("exportSizeLimitExceeded") {
                return Err(CliError::Other(format!(
                    "{what}: Google Drive exports at most 10 MB, and this document is larger \
                     as {format}"
                ))
                .because(crate::reason::EXPORT_TOO_LARGE)
                .with_remedy(
                    "download it from Google Drive's web page (File → Download), or export it \
                     in a smaller format",
                ));
            }
            return Err(refusal.into_cli(what, &self.relogin()));
        }
        Ok(answer.body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_read_their_names_and_nothing_else() {
        assert_eq!(ExportFormat::parse("md"), Some(ExportFormat::Md));
        assert_eq!(ExportFormat::parse(".DOCX"), Some(ExportFormat::Docx));
        assert_eq!(ExportFormat::parse("markdown"), None);
        assert_eq!(ExportFormat::parse(""), None);
        for f in ExportFormat::ALL {
            assert_eq!(ExportFormat::parse(f.name()), Some(f));
            assert!(f.mime().contains('/'));
        }
        assert!(ExportFormat::names().starts_with("txt, md, html"));
    }

    #[test]
    fn a_document_offers_what_its_links_name() {
        let info: ExportInfo = serde_json::from_str(
            r#"{"id": "1Synthetic_doc", "name": "Notes",
                "mimeType": "application/vnd.google-apps.document",
                "exportLinks": {"text/plain": "https://example.test/a",
                                "text/markdown": "https://example.test/b",
                                "application/rtf": "https://example.test/c"}}"#,
        )
        .unwrap();
        assert_eq!(info.google_kind(), Some("document"));
        assert_eq!(info.offered(), vec![ExportFormat::Txt, ExportFormat::Md]);
        let blob: ExportInfo = serde_json::from_str(
            r#"{"id": "1Synthetic_file", "name": "a.pdf", "mimeType": "application/pdf"}"#,
        )
        .unwrap();
        assert_eq!(blob.google_kind(), None);
        assert!(blob.offered().is_empty());
    }
}
