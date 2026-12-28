//! The causes this crate's errors name ([`CliError::reason`]). A caller
//! compares with these rather than with a slug's spelling or the message:
//! `err.reason() == Some(reason::OCCUPIED)`. Each slug is also what `--json`
//! prints as `error.reason`.
//!
//! [`CliError::reason`]: pk_cli_core::CliError::reason

use pk_cli_core::Reason;

/// A move that may not replace found its destination taken (every backend's
/// `move_no_clobber`). Exit 2; both files untouched.
pub const OCCUPIED: Reason = Reason::Provider("occupied");

/// `Drive::put_tree` with `Existing::Keep` found a file there holding other
/// bytes. Exit 2; nothing was uploaded.
pub const EXISTING_DIFFERS: Reason = Reason::Provider("existing_differs");

/// A copy would land on one of Google's own documents (Docs, Sheets), which
/// hold no bytes of their own. Exit 2; nothing was uploaded.
pub const GOOGLE_DOCUMENT: Reason = Reason::Provider("google_document");

/// `Drive::fetch_tree` found an item whose name would land outside the local
/// folder, or two items landing on one local path. Exit 1; nothing was
/// written.
pub const UNSAFE_NAME: Reason = Reason::Provider("unsafe_name");

/// Two items of one name in one folder, where a path must name one.
/// `Drive::duplicates` lists every such name.
pub const DUPLICATE_NAME: Reason = Reason::Provider("duplicate_name");

/// A write, move or delete onto or through a Google Drive shortcut. Exit 2.
pub const SHORTCUT: Reason = Reason::Provider("shortcut");

/// `Drive::trash_empty_folder` found the folder holding something outside
/// the trash, and trashed nothing. Exit 2.
pub const NOT_EMPTY: Reason = Reason::Provider("not_empty");

/// A whole listing met a shortcut whose target is gone or out of the
/// sign-in's sight.
pub const SHORTCUT_TARGET_MISSING: Reason = Reason::Provider("shortcut_target_missing");

/// A whole listing met a shortcut to a folder that holds it.
pub const SHORTCUT_LOOP: Reason = Reason::Provider("shortcut_loop");

/// The account's Drive storage is full. Exit 5.
pub const DRIVE_STORAGE_FULL: Reason = Reason::Provider("drive_storage_full");

/// A Drive profile has no OAuth client imported. Exit 2.
pub const NO_CLIENT: Reason = Reason::Provider("no_client");

/// A sign-in landed on an account that cannot see a folder the CLI is
/// configured with for that profile (`DriveCli::require_folder`). Exit 3;
/// nothing was stored.
pub const FOLDER_NOT_VISIBLE: Reason = Reason::Provider("folder_not_visible");

/// Drive would not list who may open an item. Exit 3.
pub const PERMISSIONS_HIDDEN: Reason = Reason::Provider("permissions_hidden");

/// An export named an item with nothing to export: a folder, a shortcut
/// named by its own id, a Google type Drive exports in no format (a Form),
/// or a file with bytes of its own, which is read as it is. Exit 2.
pub const NOT_EXPORTABLE: Reason = Reason::Provider("not_exportable");

/// The document does not offer the export format asked for (a Sheet as
/// Markdown); the error lists the formats it does offer. Exit 2.
pub const EXPORT_FORMAT: Reason = Reason::Provider("export_format");

/// Google Drive exports at most 10 MB of a document. Exit 1.
pub const EXPORT_TOO_LARGE: Reason = Reason::Provider("export_too_large");

/// `Drive::read_file` or `Drive::trash_file` named a folder or a shortcut,
/// not a file. Exit 2.
pub const NOT_A_FILE: Reason = Reason::Provider("not_a_file");

/// `Drive::ranges` was asked for a byte past the file's end. Exit 2; nothing
/// was fetched.
pub const RANGE_BEYOND_END: Reason = Reason::Provider("range_beyond_end");

/// The file's content changed in Drive while its ranges were read. Exit 5;
/// bytes already written may be of two versions, so they are discarded.
pub const FILE_CHANGED: Reason = Reason::Provider("file_changed");
