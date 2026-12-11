//! State in the owner's Drive, for the piekstra CLI family.
//!
//! A CLI that keeps its own small state files (a registry, notes, settings
//! it shares across machines) in a cloud-drive folder the owner already
//! has gets two ways at that folder behind one interface, [`Backend`]:
//!
//! - [`Backend::Mount`]: a local filesystem path — a Drive-for-desktop
//!   mount, or any directory. Fast, but a mount can go stale without saying
//!   so: a plain local directory left where a mount used to be accepts
//!   writes and syncs nothing, and a lazily-materialized mount can answer
//!   "no such file" for a folder the remote has. Certify a mount (write a
//!   marker through it, confirm it through the Drive API) before trusting it.
//! - [`Backend::Drive`] / [`Backend::CachedDrive`] (feature `google`): one
//!   Google account's Drive through the Drive API itself ([`google`]), signed
//!   in through a Drive profile whose OAuth client and tokens are vault
//!   entries. Slower per call but authoritative: it talks to Drive directly
//!   and is immune to mount health. Normally fronted by the read cache
//!   ([`CachedRemote`]), which serves reads locally and keeps Drive the
//!   single source of truth (see [`cache`] for its invariants). The crate's
//!   `docs/google-drive.md` has the client registration, the commands and
//!   the scope evidence.
//!
//! The usual policy: when a Drive folder is configured, use it for every
//! state operation; keep the mount for human browsing and bulk filing.
//!
//! ```no_run
//! # #[cfg(feature = "google")]
//! # mod example {
//! use pk_cli_core::CliError;
//! use pk_cli_drive::google::{DriveCli, DriveSpec};
//! use pk_cli_drive::{cache, Backend, CachedRemote};
//!
//! const BIN: &str = "example-cli";
//!
//! fn backend(spec: Option<&str>, mount: &str, no_cache: bool) -> Result<Backend, CliError> {
//!     let Some(spec) = spec else {
//!         return Ok(Backend::Mount(mount.into()));
//!     };
//!     // One constructor for the parent and the refresh child alike.
//!     let drive = DriveCli::new(BIN, "0.1.0", "drive")?.drive(&DriveSpec::parse(spec)?)?;
//!     let Some(dir) = cache::cache_dir_for(BIN, spec) else {
//!         return Ok(Backend::Drive(drive));
//!     };
//!     let mut policy = cache::CachePolicy::from_env(BIN);
//!     policy.bypass_reads |= no_cache;
//!     let mut cached = CachedRemote::new(drive, dir, policy);
//!     // `example-cli state sync --revalidate-file=<rel> --remote-spec=<spec>`
//!     if let Some(r) = cache::background_revalidator(&policy, &["state", "sync"], spec) {
//!         cached = cached.with_revalidator(r);
//!     }
//!     Ok(Backend::CachedDrive(cached))
//! }
//! # }
//! ```
//!
//! A CLI using the cache takes on two obligations. Its refresh command
//! accepts the hidden revalidate arguments ([`cache::REVALIDATE_FILE_ARG`],
//! [`cache::REVALIDATE_LISTING_ARG`], [`cache::REMOTE_SPEC_ARG`]) and calls
//! [`cache::run_revalidation`] with a remote, cache dir and policy built
//! the way the parent built them. And it documents one more exit-1 case: a
//! write refused because a copy the command was served stale has since
//! changed on the remote ([`cache::is_stale_write_refusal`]; nothing written,
//! the cache now current, rerunning at once is safe).
//!
//! `rel` paths are store-relative and come from the CLI itself (its layout,
//! a listing it just read). The mount backend joins them onto the root as
//! given, so a CLI that builds one from outside text (a user-typed name, a
//! provider's filename) sanitizes it first. [`Backend::delete_file`] is the
//! one call that checks: it refuses a `rel` naming no file under the root
//! (empty, absolute, a trailing `/`, `.` or `..`) with exit 2, and never
//! removes a folder.
//!
//! The crate needs Rust 1.89 (`File::lock`), above the workspace's 1.75
//! floor; adopting it raises the CLI's own minimum to match.

pub mod backend;
pub mod cache;
#[cfg(feature = "google")]
pub mod google;
pub mod private_file;
pub mod reason;
pub mod remote;

pub use backend::{private_temp_dir, Backend, FileEntry, LocalCopy, TempDir};
pub use cache::{CachePolicy, CachedRemote, Kind, Outcome, Reads, Revalidator};
pub use remote::{RemoteRead, RemoteStore, DEFAULT_TEMP_PREFIX};

#[cfg(test)]
pub(crate) mod dir_remote;
