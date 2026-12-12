//! Core surface for the piekstra CLI family (SPEC v1).
//!
//! Provides the shared error/exit-code contract, the text/JSON output
//! renderer, common global flags, small date/money helpers, the §1.3
//! confirmation gate, reference resolution, owner-only atomic file output
//! ([`private_file`]), and the [`transport`] seam a
//! provider client is written against so it runs natively and in a
//! WebAssembly host alike. See the repository's `DESIGN.md` for the full
//! specification.

pub mod args;
mod block_on;
pub mod buildinfo;
pub mod confirm;
pub mod dates;
pub mod error;
pub mod info;
pub mod list;
#[cfg(feature = "lock")]
pub mod lock_file;
pub mod money;
pub mod output;
pub mod private_file;
pub mod resolve;
pub mod storage_name;
pub mod transport;

pub use args::CommonArgs;
pub use block_on::block_on;
pub use buildinfo::BuildInfo;
pub use error::{CliError, Reason};
pub use list::{ListWarning, Paged, RangeArgs};
pub use money::Money;
pub use storage_name::StorageName;

/// What [`build_info!`] expands to; not for a CLI to call.
#[doc(hidden)]
pub use pk_cli_buildinfo::stamp as __build_stamp;
