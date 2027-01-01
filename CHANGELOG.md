# Changelog

## v0.62.0 — 2026-12-31

Every item an account owns, wherever it is. Nothing breaks to compile, and nothing a CLI stores
changes.

- pk-cli-drive: `Drive::owned()` lists every item the account owns (`'me' in owners`), in the trash
  or not, with the id of My Drive, as `Owned { my_drive, items }`. A folder listing cannot find what sits outside My Drive: the
  folders of an old Backup and Sync computer, items in no folder, items in a folder another account
  owns, and the trash. All of it counts against the account's storage.
- pk-cli-drive: `OwnedFile` is one such item: its `DriveFile` (with `trashed`) and
  `quota_bytes()`, the bytes Drive counts against the storage, kept revisions included.
- pk-cli-drive: the fake Drive answers `'me' in owners` and carries `trashed` and `quotaBytesUsed`
  in its file answers.

## v0.61.0 — 2026-12-31

A new brand's profile can start with an existing profile's developer app. Nothing a CLI stores
changes. One thing breaks to compile: `ProfilesCommand::Add` and `ProfilesWithoutAdopt::Add` have a
second field, so a struct literal `ProfilesCommand::Add { name }` needs `app_from: None`, or use
`ProfilesCommand::add(name)`. A match on `Add { name }` needs `..`.

- pk-cli-config: `profiles add <NAME> --app-from <FROM>` copies the developer app `<FROM>` signs in
  through (its ids and its secrets, never a sign-in) into the new profile, through the new
  `ProfileHost::copy_app(from, add)`. The default refuses with exit 2 and adds nothing, so every CLI
  that does not implement it answers the flag the same way. Both names are checked before the host
  reads anything; a copy that fails after the profile was added is undone through `remove_data`.
  `profile-change/v1` carries `app_from` and `copied` (`{settings, secrets}`, names only) on such an
  add. DESIGN.md §2.5, "Copying an app".
- pk-cli-config: `ProfilesCommand::add(name)`, `AddEntry`, `AppCopied`.

## v0.60.0 — 2026-12-30

`self-update` re-signs as `scripts/dev-sign.sh` does. Nothing breaks to compile, and nothing a CLI
stores changes.

- pk-cli-selfupdate: on macOS, when no release-signed build exists or it cannot be fetched, the
  repository's own build is re-signed with `PK_SIGN_IDENTITY` when set, else the first valid Apple
  Development identity (by SHA-1), else `pk-cli-codesign`, trying the next when `codesign` fails. It
  was always `pk-cli-codesign`, which put a CLI signed with Apple Development back on the self-signed
  certificate at every update, and so back to one dialog per keychain item per update. An Apple
  Development build reads an item with no dialog once its team was allowed. The release-signed build
  is still installed as it is, never re-signed.
- pk-cli-selfupdate: the re-signed build's code identifier is `<bin>`. It was taken from the
  temporary file's name (`.<bin>-update`), so its designated requirement matched no local build's.
- pk-cli-selfupdate: the note after such an install names the identity and whether macOS will ask,
  and any identity `codesign` refused; `self-update --json`'s result carries `signed_with`
  (`"apple_development"`, `"self_signed"`, `"override"` or `null`) on macOS for the repository's
  build.

## v0.59.0 — 2026-12-30

Folders found by a mark. Nothing breaks to compile, and nothing a CLI stores changes.

- pk-cli-drive: `DriveCli::make_marked_folder(profile, name, &Mark)` makes a folder at the top of My
  Drive with a public custom property, and `DriveCli::marked_folders(profile, &Mark)` finds every
  folder this sign-in can see that carries it, in any place and under any name. A CLI and a web app
  of one Cloud project agree on a folder this way under `drive.file`, and the owner may rename or
  move it. `Mark::new` takes letters, digits, `.`, `-` and `_`, within Drive's 124 bytes (exit 2
  otherwise). A create whose answer was lost is looked for by its mark and name before it is tried
  again.
- pk-cli-drive, for tests: the fake keeps public properties on create, answers
  `properties has { key='k' and value='v' }` in a query, and has `set_property`, `properties`, `place` and
  `placed`.

## v0.58.0 — 2026-12-27

Parts of a Drive file, JSON usage errors, and the date and wording changes since v0.57.0. Nothing
breaks to compile, and nothing a CLI stores changes.

- pk-cli-drive: `Drive::ranges(rel, &[ByteRange])` reads byte ranges of one file, many in one call:
  a zip's central directory, then the members it names, without the rest of the archive.
  `RangeRead::write_to` writes them one after another in the order given, up to 8 requests at once on
  one HTTP client and at most 64 MiB held, and a dropped connection goes on from the byte it reached.
  Drive's md5 covers a whole file, so a part is not checked against it. The status, the
  `Content-Range`, the count of bytes and the file's head revision before and after are. New reasons:
  `range_beyond_end` (exit 2, before anything is fetched) and `file_changed` (exit 5: discard what was
  written).
- pk-cli-drive, for tests: `FakeDrive::next_download` with `DownloadFault` (a download that breaks
  off, ignores its range, names another, sends a byte too many or meets another writer) and
  `ranges_asked`. The fake answers a range past the end with 416, and names a head revision.
- DESIGN.md §1.4 and `conformance.md`: a command that runs long enough for someone to switch away
  should report its progress as a status feed, through the `status-feed` crate. Documentation only;
  no crate changes.
- `pk_cli_core::args::parse::<Cli>()`, in place of `Cli::parse()`: with `--json` among the
  arguments, a usage error from clap (an unknown value, a missing argument) is the one JSON error
  document on stdout with exit 2, where clap printed only its text. `--help` and `--version` print
  as before. `json_usage_error` is the conversion, for a CLI with its own parse loop. example-cli
  uses it. A CLI adopts it by changing the one line in `main`.
- `pk_cli_core::dates`: `days_from_civil`, `add_days` and `days_between` are new, and
  `civil_from_days` is public, so a CLI that walks a range in windows (awin-cli's 31-day calls)
  needs no copy of Hinnant's algorithms.

- PROFILES.md, "Brokerage rows for corporate actions": the brokerage CLIs post a split, its cash in
  lieu and an option's expiry, assignment or exercise as `RECEIVE_AND_DELIVER` rows with an
  `activity_type`, and mark an assignment's or exercise's share leg with `option_event`. Documentation
  only; no crate changes.
- The texts of `profiles add` and `profiles adopt`, and the remedy of a missing profile, speak of
  "a sign-in or data", for a CLI that keeps only an account's data (lnc, chse) as well as one that
  keeps a sign-in. `profiles add` says the new profile has "no sign-in or data yet" in place of
  "signed out". A CLI test that matches the old words needs the new ones.
- Keychain remedies no longer say "at the screen". `auth key` without a grant now says "run
  `<bin> auth key` without --no-dialog and choose Always Allow"; a read that ran out says "the
  keychain's dialog was not answered within N s" and "run this again and choose Always Allow when
  the keychain's dialog appears"; a refused read says "run this again in the Mac's logged-in session
  (not over SSH)"; the vault's, `wait::unanswered`'s, `vault_leftovers`' and pk-cli-drive's remedies
  drop the phrase too. Doc comments speak of a terminal, or of a dialog left unanswered, in place of
  whether anybody is there. Behaviour is unchanged. A CLI test that matches the old words needs the
  new ones.

## v0.57.0 — 2026-12-13

For the CLIs with one account each, before they take profiles: key reads that do not wait for ever
where nobody is, typed profile errors, one `auth reset`, and a way back to the release before.

**Breaking in behaviour**

- **The pattern `CliError::Usage(_)` silently stops matching a missing, unknown or malformed profile**,
  though it still compiles: those errors now have a reason (`profile_required`, `profile_unknown`,
  `profile_invalid`), which makes them `CliError::Detailed`. Match on `e.base()`, or ask
  `CliError::profile_not_usable`. `grep -rnE 'CliError::Usage\((_|[a-z]+)\)' src` finds the places:
  the ones in a `match` or a `matches!` that can see such an error need the change. Exit codes are as
  before.
- **A key read without a terminal ends after 60 s**, exit 3, reason `key_not_read`, where it waited for
  ever. "Without a terminal" is none on standard input, output and error. `<PREFIX>_KEYCHAIN_WAIT` sets
  another wait in seconds, `0` for none; anything else there is exit 2. It holds for `Vault::for_binary`,
  `keychain_for` and `CredentialStore::for_binary`, and for `auth key` and `profiles leftovers` without
  `--wait`. At a terminal nothing changes. `Vault::unbound_key_reads` takes the limit away.
- **The error of an unanswered dialog tells a caller not to run the command again at once**, since each
  run raises another dialog. While one is unanswered, every later bounded read of the process fails at
  once, in any vault or item. Bounded reads go one at a time, and what a late answer gave is not kept.
- **The first storage name written to a config leaves a copy of the file** beside it,
  `<file>.before-storage-names`. `profiles add`, `adopt` and `rename` name it once on stderr. Add it to
  SECURITY.md, and to a check that lists the config directory.
- `ConfigStore::clear` removes that copy too.

**New**

- `pk_cli_auth::reset::{Reset, ResetArgs}`: `auth reset` (DESIGN.md §2.5). A CLI that has one already
  keeps the name of its count with `count_as`.
- `pk_cli_auth::password_guard`: what came of sending a stored password is kept beside it, and one
  that was refused, or that the provider answered with a lock or a code, is not sent again before a
  person decides (DESIGN.md §2.5). `PasswordBlock::status` is `password_block` of `auth status`, and
  `RetryArgs` and `RetryDone` (`auth-retry/v1`) are for `auth retry`. For each CLI that signs in with a stored
  password by itself. An MCP tool says for each of its reasons what the user checks first, in place of
  "sign in and call again".
  **A CLI that has a copy of this module of its own** deletes it and takes the one
  here, and drops its own "not sent again before <time>" from the message: `send_password` adds it, so
  the time would be said twice.
- `pk_cli_auth::reauth::RunRenewal`: the first renewal of a run that fails is its last. `with_reauth`
  alone renews once for each request, with a stored password each time.
- `pk_cli_auth::profile::store_signin_or_end` and `browser_signin_or_end`: a session that could not be
  stored is ended at the provider, and the error says whether that was confirmed.
- `pk_cli_config::profile::Pinned`: the profile an MCP server was started with, through a rename.
  `pk_cli_mcp::Server::with_profiles` and `Toolset::profile` (`None` by default) put `--profile` into
  the commands the model is told. A profile error tells the model to ask for the server's own
  `--profile` and a restart, and not to try other arguments.
- `ConfigStore::storage_names_copy` and `forget_in_copy`. `update_in` calls the second for each profile
  a change removes.
- `Vault::entry_count`, which reads no key. `pk_cli_secrets::wait`: `key_wait`, `unanswered`, `OneRead`.
  `KeyStore::read_wait`: a CLI's own store around a `CredentialStore` forwards it. One that does not, and
  names its `keychain_service`, has that CLI's wait.
- pk-cli-drive: `status` writes the Google account into a sign-in stored before v0.56.0, which names
  none, once Google has confirmed that it is the profile's.

**For a CLI's own CHANGELOG**, where it applies:

> - **A command that nobody watches no longer waits for ever for the keychain.** Without a terminal it
>   ends after 60 seconds with exit 3 (`key_not_read`). Do not run it again at once, since each run
>   raises another dialog: answer the dialog, or run `<bin> auth key` at the screen and choose Always
>   Allow. `<PREFIX>_KEYCHAIN_WAIT` sets another wait in seconds, `0` for none.
> - **A missing, unknown or malformed `--profile` has a reason in the JSON error**: `profile_required`,
>   `profile_unknown`, `profile_invalid`. Exit 2, as before.
> - **Going back**: the first `profiles add`, `adopt` or `rename` of this release keeps the config as it
>   was, in `config.json.before-storage-names`. To return to the release before, install it and put that
>   file in the place of `config.json`. Profiles added since are not in it.
> - `profiles add` of a name that exists is exit 2 and changes nothing. `profiles add`, `adopt`,
>   `rename` and `remove` print `profile-change/v1`: `action` (`added`, `adopted`, `unchanged`,
>   `renamed`, `removed`), `name`, and `from` for a rename.

## v0.56.0 — 2026-12-12

What each CLI wrote for itself to tell a lost sign-in from a keychain that did not answer, to end a
sign-in at its provider, and to keep to one account, once in the library.

**Breaking in behaviour**

- **`error.reason` of a key the keychain did not give is `key_not_read`**, which was
  `credential_unreadable` for a refusal, an unanswered dialog and `auth key --no-dialog`, and nothing
  for a denied dialog. Exit codes are as before: 1 for denied, 3 for refused and not answered. A
  keychain out of reach is still exit 5, `keychain_unreachable`. `credential_unreadable` now means a
  damaged credential alone, and an entry or item that does not decrypt or parse has it (it had no
  reason). Code that matched `Reason::CredentialUnreadable` for "nobody answered" matches
  `Reason::KeyNotRead`, or asks `CliError::key_not_given`. It still compiles and silently stops
  matching, in an MCP server that answers "a dialog is open" for one: `grep -rn CredentialUnreadable`.
- **The pattern `CliError::Keychain(_)` silently stops matching** a failed keychain read and an item that
  does not parse, though it still compiles: those errors now have a reason, which makes them
  `CliError::Detailed`. Match on `e.base()`. `grep -rn 'CliError::Keychain(' src` finds the places: the
  ones in a `match` or a `matches!` need the change, and the ones that build an error do not.
- **pk-cli-drive: `logout --revoke` revokes while the sign-in is still stored**, and a key that is not
  given stops it with nothing changed. It deleted first and then could not revoke. A revocation that
  fails still deletes the sign-in, exit 1. `login` and `client import` check that the result can be
  stored before anyone signs in. A store or command that was started for one Google account sends
  nothing once the profile is signed in to another (exit 3, `account_mismatch`). The token's vault
  entry now names its account, so a sign-in whose record in `drive.json` was not written is refused
  too: until now its tokens were used under the other account's name. Earlier releases read the entry
  and keep the name in it. `status` returns the keychain's error when the key was not given. It
  reported the sign-in as lapsed, exit 0, and advised a new one.
- **`reauth::with_reauth` does not log in for a key that was not given or for another account's
  sign-in** (`account_mismatch`). It returns that error. A login needs the same key, or would replace
  the other account's sign-in.
- **A damaged keychain item is `credential_unreadable`**: one that is no text, or that Windows keeps in
  parts of which one is missing. It had no reason. For the vault's key it is `vault_key_unusable`, as a
  key that does not parse is. `Slot::held_json` answers `Held::Lost` for it, so a logout can clear it.

**Breaking to compile**

| Code | Change to |
|---|---|
| `lock.renew(read, due, grant)` | `lock.renew(renewing, read, due, grant)`: `Renewing::For(&\|s\| …)` answers whether a stored session is for the account the command started for, and `Renewing::KeyNamesTheAccount` says that the entry's own key names the account, so it can be no other's |
| `remove_with_browser(&lock, gone, forget_browser, delete, drop_entry)` | one more argument after `gone`, `check`: `\|\| vault.read_key().map(drop)` where `delete` lists entries (`remove_owned`), `\|\| vault.reachable()` where it deletes by name. With the keychain out of reach it used to delete the browser profile and then fail |

**New**

- `Vault::held`, `held_json` and `Slot::held_json` answer `Held::{Nothing, Is, Lost}`. Lost is a key that
  is gone or an entry that does not decrypt or parse; a key that was not given is the error. `parse` can
  also return an error of its own, for an entry a newer release wrote.
- `Vault::read_key` (`KeyState`), `Vault::reachable`, and `Vault::before_signin`: whether a sign-in could
  be stored, asked before it starts. It also reads a key that a logout left with no entry, since storing
  would need it, and never makes one.
- `pk_cli_auth::sign_out::SignOut`: `logout` and `remove` for a CLI that ends the sign-in at its provider,
  in an order that can be cut off at any point and run again (DESIGN.md §2.5, Ending a sign-in).
- `RefreshLock::forget_settling` (`Forgotten`) tells "deleted, and the lock was not had" from "not
  deleted". `forget`, `forget_then` and `forget_for_binary` answer as before, with the reason
  `deleted_lock_held` (`DELETED_UNSETTLED`) on the first.
- `Reason::KeyNotRead`, `Reason::AccountMismatch` (`account_mismatch`) and `CliError::key_not_given`. An MCP
  tool error for either tells the model not to ask for a new sign-in.
- `otp::VaultSlot`: a parked login in the vault, under an entry name the CLI gives. A damaged one is
  nothing parked; a key that is lost or was not given is an error.
- `ProfileHost::ends_signins`: the question of `profiles leftovers --remove` then says that another
  `--config` with a profile there is signed out too. `ProfileHost::leftovers_failure`: the CLI's own
  remedy for a lost key. Both have defaults.
- For tests: `MemoryKeys::refuse` and `refuse_next` with `Refusal::{Denied, Refused, Unanswered}`, beside
  `cut_off`, and `RefreshLock::for_test`, a lock file of the test's own.

## v0.55.0 — 2026-12-12

**Breaking in behaviour: a prefix given to `vault_leftovers` must also be in the new
`ProfileHost::reserved_names`.** One that is not panics in a debug build, tests included, on every
`profiles leftovers`; a release build works as before. `drive` needs no mention. The new trait
methods have defaults.

**Breaking: `pk_cli_auth::profile::Slot::Vault` holds a `SlotEntry`**, not a `String`, so that
`Slot` neither reads, writes nor deletes the sign-in another profile adopted.

| Code | Now |
|---|---|
| `Slot::Vault("work/session".into())`, `Slot::Vault(entry) => vault.get(entry)`, `format!("{entry}")` | unchanged |
| `Slot::Vault(format!("…"))` | `Slot::Vault(format!("…").into())` |
| `Slot::Vault(entry) => entry` where a `String` is wanted | `entry.to_string()` |
| `Slot::Vault(entry) \| Slot::Keychain(entry) => …` | two arms |

**Two patterns compile and are not protected.** A CLI that matches on `Slot` and calls the vault
itself can still use another profile's sign-in:

| Code | Change to |
|---|---|
| `Slot::Vault(entry) => vault.delete(entry)`, or `take` | `Slot::delete`, or check `entry.spared()` first |
| `Slot::Vault(entry) => vault.get(entry)`, or `put`, `get_json`, `put_json` | `Slot::get_json` and `set_json`, or `vault.get(entry.own()?)` |

**`profiles adopt` refuses a sign-in kept under another profile** (exit 2, nothing changed): a vault
entry `work/…` while a profile is stored as `work`. `Profiles::adopt_legacy` checks it, so a CLI's
own command that calls it does too. A profile being removed is listed until what it keeps is
deleted, so nothing is adopted from under a removal. In a config that has such a pair from an
earlier release, the profile that did not adopt the entry gets exit 1 from `Slot::get_json` and
`Slot::set_json`, never "signed out": the error names both profiles and the way out, which is
`<bin> profiles remove <NAME>`, then `<bin> profiles add <NEW_NAME>`. Where that removal is refused,
its own remedy comes first. The one that adopted it works as before. Both errors have a reason a CLI
can match to name its own commands: `profile::KEPT_UNDER_ANOTHER_PROFILE` in `pk-cli-config`
(`kept_under_another_profile`) and `profile::ADOPTED_BY_ANOTHER_PROFILE` in `pk-cli-auth`
(`adopted_by_another_profile`).

- **Fixed: `profiles remove` could delete sign-ins that were not the profile's.** A profile from
  before v0.53.0 is stored under its own name. Named `drive`, its removal deleted every
  `drive/<Drive profile>/client` and `…/token` that `pk-cli-drive` keeps in the same vault, also
  after a rename. `Vault::remove_profile` now leaves those, and the sign-in another profile adopted
  when that is kept under the same name; the answer then says it stays (`kept_for` in
  `profile-change/v1`).
- **A CLI that keeps other entries with a `/` in its vault should name them** in `reserved_names`,
  none by default (`&["client", "upload"]` for `client/secret` and `upload/…`). Until it does,
  removing an old profile of that name still deletes them. With it, `profiles remove` of a profile
  stored there is refused (exit 1) with nothing deleted, and the error names the way by hand and
  what that leaves. A CLI that can tell the entries apart implements
  `ProfileHost::remove_beside_reserved` with the new `Vault::remove_profile_except`.
- **Check `auth logout --forget`**: with reserved names it must not call `Vault::remove_profile`,
  which would delete them for a profile stored there. The new `Vault::remove_entries(storage,
  &["session", …])` deletes the entries named and needs no key.
- **`remove_data` calls the new `Vault::remove_owned(gone)`**, which deletes everything the profile
  owns in the vault. In parts: entries under `gone.storage()` go through `Vault::remove_profile` or
  `Vault::remove_entries`, which leave a sign-in another profile adopted. The profile's own adopted
  sign-in (`gone.legacy_credential()`), when it is kept outside `gone.storage()`, is still deleted
  by its full name (`Vault::delete` for a vault entry).
- `profiles add`, `adopt` and `rename` refuse `drive` and the names in `reserved_names` for a
  profile (exit 2), and their help says so. A profile that has one keeps working and can be renamed
  away. DESIGN.md §2.5 has the steps to put such a name back for an older release. A CLI's own
  command that makes a profile (`profiles migrate`) calls the new
  `profile::command::check_new_name`, the same check and error.
- `vault_leftovers`: pass `&[]` once the prefixes are in `reserved_names`. What an earlier profile
  stored as `drive` left is now listed and removed, without `pk-cli-drive`'s entries.
- New `KeyCheck::map_failure`: `auth key` on a lost or damaged key gives the remedy the CLI's other
  commands give. With `pk-cli-drive`:
  `.map_failure(|e| drive.account(&name).in_commands(e))`.
- New `pk_cli_config::profile::is_library_entry`, `StorageName::sparing`, `StorageName::spared` and
  `StoredProfile::adopter_of`.

## v0.54.0 — 2026-12-12

- **`profiles leftovers`** lists what is kept on this machine under storage names no profile of
  this config has (`profile-leftovers/v1`: vault entries, browser profiles and files), and
  `--remove <STORAGE_NAME>` removes one after asking (`profile-leftover-removed/v1`; `--force`;
  exit 6 when it cannot ask). It warns that another `--config` may have a profile stored there.
  Listing reads the vault's key under `auth key`'s rules: `--no-dialog`, `--wait`. `profiles add`
  names it.
  It refuses a storage name a profile uses and an adopted sign-in's vault prefix, and refuses
  altogether (exit 1) while a profile's `storage_name` or `legacy_credential` does not read. A
  keychain item cannot be listed, so it does not find one an adopted profile left.
- **Breaking: `ProfileHost` has two more required methods**, so no CLI reports nothing left without
  looking (DESIGN.md §2.5):
  - `leftovers(&self, args, found)` calls `pk_cli_auth::profile::vault_leftovers(&vault, args,
    &["upload"], found)`, whose list is the first part of the CLI's own vault entries that belong
    to no profile; `found.browser_profile(…)` for each of `pk_cli_browser::named_profiles(BIN)`;
    and `found.file(…)` for each file or index the CLI names for a storage name.
  - `remove_leftover(&self, left: &Leftover)` deletes what `left` says is there: the browser
    profile first, then the vault's entries with `pk_cli_auth::profile::remove_vault_leftover`
    inside `RefreshLock::forget`, then the files. Not `Vault::remove_profile`: an earlier profile's
    browser profile may have a name the vault uses for something else, such as `drive`.
- New `pk_cli_browser::named_profiles` (and `named_profiles_in`, for tests).

## v0.53.0 — 2026-12-12

- **A profile's data is keyed by a storage name that never changes, so `profiles rename` is one
  config write and moves nothing** (DESIGN.md §2.5). `add` and `adopt` draw a new storage name
  (`<name>.<16 hex digits>`, OS random source): a new profile starts signed out and never finds
  what an earlier profile of that name, another `--config` or an interrupted removal left. A
  profile from before this release records none and stays stored under its name; nothing is
  rewritten on upgrade.
- **A config made anew no longer finds the sign-ins of the one it replaces.** Each profile signs
  in again.
- **An older release refuses a config once a profile was added, adopted or renamed on this one**
  (exit 1, the file unchanged), because it would take the name for the storage name and could open
  another account. Its error says the file was written by a newer version and to update that copy. A
  config that was only upgraded stays readable. To go back, put back the copy made before the first
  such change, or finish on the new release; a profile added since needs a new sign-in on the older
  one. Removing an adopted profile deletes the sign-in from before profiles, so do not remove it to
  go back when there is a copy. A release from before profiles still reads the file. DESIGN.md §2.5
  has both.
- **Breaking: `ProfileHost`.** `rename_data` is gone: delete it, with the tests that call it.
  `remove_data(&self, gone: &StoredProfile, drop_entry: DropEntry<'_>)` replaces
  `remove_data(&self, name, legacy)`: delete what is kept under `gone.storage()` and
  `gone.legacy_credential()`, then run `drop_entry`, which removes the config entry. With a refresh
  lock that is one `lock.forget_then(|| …, drop_entry)`; do not also call `lock.forget` inside it.
  `gone.name()` is for messages. New and required: `type Help`, the `FlagHelp` the
  CLI's flag is declared with (`DefaultHelp` for a `ProfileArg`); `profiles add` names its `SIGN_IN`.
- **Breaking: what takes a profile takes its `StorageName`**, not a string: `Vault::remove_profile`,
  `Launch::profile_name`, `forget_named_profile`, `named_profile_exists` and their `_in` forms.
  Pass `config.profiles.stored(&name)?.storage()`. `Vault::rename_profile` and
  `rename_named_profile` are gone.
- **Breaking: `Vault::remove_profile` returns `ProfileRemoval { removed, unreadable }`**, which was
  `ProfileMove { moved, unreadable }`.
- **Breaking: `Slot::of` returns a `Result`**; add `?`. A damaged or duplicated storage name is an
  error, not "signed out", and a profile that is gone has no slot to write to.
- **A key a CLI formats itself still compiles, and is wrong after a rename.** Search for every
  `format!` and `as_str()` of a profile's name and use `stored.storage()`:

  | Kind of key | Examples | Change |
  |---|---|---|
  | The credential, through `Slot::of` | kin, lofty, meta, tiktok, pixoo | `Slot::of(…)?`: it looks up the storage name |
  | Another vault entry | youtube's `<name>/upload/…`, meta's `Store::for_profile(prefix)`, buffer's `<name>/<key>` | `stored.storage().entry("…")`, or the storage name as the prefix |
  | An entry deleted by name before `remove_profile` | kin's `<name>/<entry>` | `gone.storage().entry(…)` in `remove_data` |
  | A file or directory named for the profile | pixoo's `profiles-in-use/<name>.lock` | name it for the storage name |
  | A row that says whose it is | pixoo's publish queue, buffer's history, a session index | record the storage name; read a row without one as the profile stored under that name; stop renaming rows |
  | A browser profile | the CLIs with `auth login --browser` | does not compile until it is a `StorageName` |

  Tests that add a profile and then look for `adult1/<entry>` fail now; take the key from `stored`.
- **These compile too, and need the same change.** A CLI with no refresh lock yet (kin) makes
  one with `RefreshLock::for_binary(BIN)`, since `store_signin` and `remove_data` need it. A check
  after the sign-in that its profile is still there by name (`profiles.contains`) becomes
  `store_signin`. A `profiles remove` that deletes and edits the config itself, outside
  `ProfileHost`, does both in `forget_then` or `remove_with_browser`.
- **`pk_cli_auth::profile::store_signin`** stores a sign-in under the refresh lock only if its
  profile is still there, so one removed meanwhile stores nothing even if the name was added again.
  **`store_renewal`** is the same check for a renewal's write-back, inside `RefreshLock::renew`,
  which holds the lock already; `store_signin` there would wait on its own holder and lose the
  renewed session. `Profiles::holder` is the check alone. `RefreshLock::forget_then` is `forget` for
  a removal: it deletes at once, again when the lock frees, and then drops the config entry.
- `profiles remove` finishes when the profile was renamed or a setting stored meanwhile, where it
  refused before; a profile removed and added again meanwhile is left alone.
- `auth logout` must not remove the config file (`ConfigStore::clear`): it holds where every other
  profile's sign-in is kept. `example-cli` did, and no longer does. The `--forget` help says so.
- **`pk_cli_auth::profile::browser_signin` and `remove_with_browser`**, for a CLI with
  `auth login --browser`: a `profiles remove` that runs during the sign-in leaves no browser
  profile behind. The sign-in checks its profile after the wait for the lock and before Chrome
  opens, and forgets the browser profile when it fails and the profile is gone; the removal forgets
  it first, and again under the lock just before the config entry goes. Both take closures, so
  `pk-cli-auth` does not depend on `pk-cli-browser`. Use them in place of `before_signin`, the
  capture and `store_signin`, and of `forget_then` in `remove_data`.
- New `CliError::with_note` adds a second failure to an error's message and keeps its kind, reason
  and remedy.
- `example-cli auth status` shows the username, never the key it is stored under.
- New for a CLI that had profiles from its first release: `ProfilesWithoutAdopt`,
  `run_without_adopt` and `require_without_adopt`. No message names `profiles adopt`.
- New `ProfileFlag<H>` and `FlagHelp`: a CLI corrects `--profile`'s help and, in one place, the
  sign-in command that help and `profiles add` name. `ProfileArg` is `ProfileFlag` with the default
  help, which now names `auth login --profile <NAME>`; its struct literal becomes
  `ProfileArg::new(…)`.
- `pk-cli-drive` behaves as before: its entries stay `drive/<name>/…`, it has no rename, and
  `drive.json` stays readable by older releases. It adds with the new `Profiles::add_keyed_by_name`.
- Unchanged and still compiling: `Profiles::{add, remove, rename, adopt_legacy, settings,
  set_settings, list}`, `require`, `ProfileArg::require`, `ProfilesCommand`, `run`, `update_in`.

## v0.52.0 — 2026-12-12

pk-cli-drive:

- `login` stores nothing when another command removed its profile, or changed its record (account,
  scopes, client or sign-in time), while the browser was open. It used to overwrite what the other
  command stored. `client import` checks the same. A plain `logout` does not count: a `login` that
  finishes after it signs the profile in again.
- `logout --revoke` deletes the sign-in on this machine first and then revokes the grant. It used to
  keep the sign-in when the revocation failed. Now that is exit 1, since a retry has nothing left to
  revoke, and the error names the Google account and the page where the app's access is removed. With
  no sign-in stored to revoke it is exit 0 as before, and stderr names that page.
- `logout --forget` and `profiles remove` delete the vault's key item once the vault holds no entry
  (`Vault::clear_if_empty`). It used to stay in the keychain. With any entry left, the key stays.
- Every refusal over a profile lists the configured names: a missing, malformed or unknown
  `--profile`, the no longer read `<PREFIX>_DRIVE_PROFILE`, a store on a profile that is not
  configured, and `profiles remove` with no name. The remedy is to pass the flag; `login` is named
  only for an unknown profile or when none is configured.
- `client import --from-cli` waits for the other CLI's keychain dialog no longer than this CLI's
  vault waits for its own (`Vault::bound_key_reads`), and its error names that CLI and says to
  answer Allow. It used to wait without limit. A CLI that bounds only its first read, with
  `load_key`, sets `bound_key_reads` too to be covered.
- `client import` stores the client under the token-refresh lock, so it cannot interleave with a
  renewal or a sign-in.
- New `DriveCli::require_configured` (the check `DriveCli::drive` makes, for a CLI that confirms
  before it opens a store) and `DriveCli::configured_names`.

pk-cli-auth:

- New `KeyCheck::in_command` and `QuietLoad::failure_in`: the remedy for a keychain dialog names the
  CLI's own command, such as `gdrv auth key --profile home`. A CLI whose `auth key` requires
  `--profile` should use them, since the remedy's bare `auth key` is refused there. The default text
  is unchanged.
- New `Vault::key_read_bound`.
- New `Vault::take` and `Vault::open_taken`: delete an entry and open it afterwards, for a logout
  that also revokes the credential.

## v0.51.0 — 2026-12-12

- New `Vault::clear_if_empty`: deletes the vault's key item only when no entry is left, deciding and
  deleting under the key lock, with no keychain read. `auth logout --forget` in a CLI with profiles
  deletes the profile's own entries and then calls it. Asking only whether a configured profile keeps
  a key misses an entry nothing names (a rename that moved it and did not commit), and `clear` then
  deletes it.
  A CLI adopting it changes its message for `ProfileMove::unreadable`: `auth logout --forget` no
  longer removes a file that does not decrypt, so name the vault's directory (`Vault::dir`) instead.
- `Vault::clear` fails, removing nothing, when it cannot look at the vault's directory. It used to
  read that as an empty vault and delete the key, leaving the entries unreadable. A logout or reset
  that reported success there now reports the error.
- With no profile configured, the errors for a missing or unknown `--profile`, and `profiles list`,
  name `profiles adopt <NAME>` beside `profiles add <NAME>`. After an upgrade they named only `add`,
  which leaves the sign-in from before profiles, and any history kept with it, unused.

## v0.50.0 — 2026-12-12

- **Breaking: `ProfileHost::update` is a required method.** Every host must implement it; a
  host that does not no longer compiles, so none can keep the lost-update race unnoticed. A host
  whose profiles are in a `ConfigStore` file (every family CLI) writes one line:
  `fn update(&self, change: Change<'_>) -> Result<(), CliError> { update_in(self.store, |cfg: &mut Config| &mut cfg.profiles, change) }`.
  An in-memory test double opts out with `update_unlocked(self, change)`. New in
  `profile::command`: `Change`, `update_in`, `update_unlocked`.
- **`pk_cli_config::ConfigStore::update`**: a locked read-modify-write.
  `update(|cfg: &mut T| … -> Result<R, CliError>)` takes an exclusive OS advisory lock, loads
  the config under it, applies the closure, saves atomically as `save` does when the closure
  returns `Ok` and changed it, and releases the lock. Two writers at once both land; before, one
  of two load-then-save writers was lost, which could drop a profile or the adopted-credential
  marker. A contender retries every 25 ms for 10 s (`LOCK_WAIT`, `with_lock_wait`), then fails
  with `CliError::Upstream` (exit 5, retry) naming the lock file, with an `lsof <that path>`
  remedy, having written nothing. `save` is unchanged and takes no lock.
- **Protection starts once every copy sharing the config is on v0.50.0 or later.** An older copy
  (a server not yet restarted, a bundled binary) takes no lock, so it can still undo, or be undone
  by, a locked update.
- The config lock lives in the app's own config directory, `~/.config/<bin>/` (from `HOME`, as
  `token-refresh.lock` does), so a config file linked into a dotfiles checkout leaves no lock file
  there. With no home directory, or where the lock cannot be created in it, it is in the config
  file's own directory. It is `config.json.lock` for a config in the lock's directory and
  `config.json.<hash>.lock` for one elsewhere, keyed to the canonical path (links in any component
  followed, a dangling one included, `..` resolved), so every path to one file gets one lock,
  before and after its directory exists (`ConfigStore::lock_path`). Owner-only, never removed.
  Where neither place can hold it, an update that changes nothing succeeds read-only; one that
  changes something fails (exit 1) and writes nothing. A lock that exists there and will not open,
  or may exist in a directory that cannot be searched, fails the same way. `with_lock_dir` names one directory, with
  no fallback.
- The lock excludes only processes with the same home directory. The usual
  `~/.config/<bin>/config.json` keeps its one lock with no home directory too; a linked,
  `--config` or `XDG_CONFIG_HOME` config does not (DESIGN.md §2.5).
- **Rule** (DESIGN.md §2.5, conformance.md): a command that writes config uses
  `ConfigStore::update` and never `load` then `save` across a network or keychain call; every
  `ProfileHost` implements `update` with `update_in`.
- `profiles add|rename|remove|adopt` change the config only through `ProfileHost::update`.
  `rename_data`, `remove_data` and `legacy_credential` (keychain and vault work) run outside the
  lock; `rename` and `remove` then commit in one `update` that re-checks the profile is as they
  read it. If it changed meanwhile (another command stored a setting, adopted or removed it)
  they refuse with exit 1, leaving the other change in place, and a re-run finishes. If the
  change is already made (a concurrent run), that is success. `rename_data` and `remove_data`
  must therefore tolerate a re-run.
- **`pk_cli_core::lock_file`** (feature `lock`): the shared advisory lock file. `acquire(path,
  wait, poll, contended)` opens it owner-only (tightening a wider one), polls `try_lock`, and
  answers `Refused::Held` or `Refused::Broken`, the caller choosing the wait and the error;
  `Held` unlocks on drop. `ConfigStore::update` and `pk_cli_auth::refresh_lock::RefreshLock` use
  it. `RefreshLock` behaves as before (75 s, 100 ms, exit 5, the same messages), except that a
  lock file an earlier run left wider than `0600` is now tightened. `pk-cli-browser`'s run lock
  is not moved: it refuses a symlinked file (`O_NOFOLLOW`), keeps a record in the file, never
  waits, and moving it would raise that crate's floor from 1.85 to 1.89.
- `pk-cli-drive`: `google::ProfileStore::put` and `remove` are locked updates; new
  `ProfileStore::update`. `for_binary`'s lock is in the binary's config directory; `at(path)`'s is
  in that path's directory.
- `example-cli`: its `ProfileHost` implements `update` with `update_in`; `config set|unset` use
  `update`.
- **Rust 1.89**: `pk-cli-config` now declares `rust-version = "1.89"` (`File::lock`), up from the
  workspace's 1.75, and `pk-cli-core`'s new `lock` feature needs 1.89 too. Every crate that turns
  it on (`pk-cli-config`, `pk-cli-auth`) or depends on `pk-cli-config` (`pk-cli-drive`,
  `example-cli`) already required 1.89, so no family CLI's minimum changes; `pk-cli-core`
  without the feature, and the workspace floor, stay 1.75.

## v0.49.0 — 2026-12-11

- `pk-cli-auth::otp::GroMailbox` names gro's account with `--profile`, as gro 2.x takes it
  (DESIGN.md §2.5: no default profile). New `GroMailbox::profile(<name>)`. A mailbox with no profile
  is refused with exit 2 before gro runs, rather than reading gro's active account. Breaking for a CLI
  that used `GroMailbox::new()` alone: it now names the mailbox's profile.
- `GroMailbox::credential_ref` is deprecated. It reads `<service>/<profile>` as `--profile <profile>`.
  Nothing reaches gro through `GOOGLE_READONLY_CREDENTIAL_REF` any more. It takes only gro's service
  (`google-readonly/<profile>`): a ref for any other service is refused instead of having its service
  dropped.
- gro 2.x is required: 1.x spells the flag `--ref` and rejects `--profile`.
- `otp::Mailbox` gains `preflight`, which `OtpLogin` runs before requesting a code. A `GroMailbox`
  with no profile therefore fails the login before the provider sends anything. `GroMailbox` no
  longer implements `Default`.

## v0.48.0 — 2026-12-11

- **Every account is a named profile, and `--profile` is required** (DESIGN.md §1.1, §1.2,
  §2.5, conformance.md). The owner's rule: no default profile, no current profile, no
  environment or config fallback; a command that touches an account without `--profile` fails
  with exit 2 listing the profiles by name and how to pass one.
- `pk-cli-config`: `profile::ProfileArg` (the global flag, no `env`), `profile::require` (the
  flag alone), `Profiles::rename`, `Profiles::adopt_legacy` / `legacy_credential` /
  `legacy_owner` (the pre-profiles sign-in named in place), and `profile::command`:
  `ProfilesCommand` (`list`, `add`, `rename`, `remove`, `adopt`), `ProfileHost`, `run`, results
  as `profile-change/v1`. `pk-cli-config` now depends on clap.
- **Breaking in behaviour:** `profile::resolve` / `resolve_from` are deprecated and no longer
  read `<PREFIX>_PROFILE`; with the variable set and no `--profile` they fail (exit 2) naming the
  variable and the flag to pass. A CLI that set `env = "<PREFIX>_PROFILE"` on its clap flag
  drops it when it upgrades.
- `pk-cli-auth`: `profile::Slot` (a profile's credential in the vault as `<profile>/<entry>`, or
  in the keychain item it adopted), `Vault::rename_profile` (resumable: an entry already moved
  with the same value only has its source removed; a different value under the new name stops it
  before anything is written) and `Vault::remove_profile`, both answering `ProfileMove` with the
  count of vault files that do not decrypt.
- `pk-cli-browser`: `rename_named_profile` (and `rename_named_profile_in` under `test-util`) moves a
  kept browser profile to a new name, refused while a sign-in or Chrome uses it or when the new
  name keeps one already.
- `Profiles::settings` leaves the adopted-credential pointer out of what it hands the CLI, and
  `set_settings` keeps it, so a CLI writing its own settings never drops an adopted sign-in.
- `pk-cli-drive`: `<PREFIX>_DRIVE_PROFILE` is no longer read (a run setting it without
  `--profile` fails naming it), and `client import --from-cli` needs `--cli-profile`: it no
  longer picks the other CLI's lone profile.
- `example-cli`: global `--profile`, required by `auth`, `summary`, `balance`, `bills`,
  `documents`, `devices`; `profiles` subcommand; the pre-profiles username item adoptable in
  place, found with `get_quiet`; `tests/profiles.rs` runs every account command without the flag
  and expects exit 2.

## v0.47.0 — 2026-12-11

- **`pk-cli-drive`: the rclone backend is removed.** Every family CLI that keeps state in Drive
  reads it through the Drive API (feature `google`), and none called the rclone backend. Gone:
  the `rclone` module and its `Remote` (`pk_cli_drive::Remote`), `Backend::Remote`,
  `Backend::Cached`, and `CachedRemote`'s default type parameter (a bare `CachedRemote` meant
  `CachedRemote<Remote>`; name the remote, as in `CachedRemote<Drive>`). `DEFAULT_TEMP_PREFIX`
  moves to `pk_cli_drive::remote` and is re-exported at the crate root. Without `google`,
  `Backend` has only `Mount`. **Breaking** for a CLI that built a `Remote` or matched
  `Backend::Remote` or `Backend::Cached`; no family CLI does (they use `Backend::Drive`,
  `Backend::CachedDrive`, the mount, or only `private_file`). The docs no longer describe Drive by
  comparison with rclone.
- `example-cli`: `state` keeps its files in a Drive folder through the Drive API (`config set
  drive gdrive:<profile>/<folder id>`, after the new `drive login --profile <profile>`) in place of
  an rclone `remote`, and `state sync` refreshes that folder's read cache. A config that still
  holds `remote` makes `state` exit 2 naming it and the Drive setup, until `config unset remote`
  removes it; `config set remote` is refused the same way.
- Tests: the cache's write-through, delete and stale-write tests run over a directory behind the
  remote interface instead of a stub `rclone` script, and the `Backend` ones over the fake Drive
  server. `make drive-check` also lints and tests pk-cli-drive without `google`.
- **`scripts/dev-sign.sh` prefers an Apple Development identity** when the login keychain has a
  valid one, falling back to `pk-cli-codesign`; `PK_SIGN_IDENTITY` overrides. A team-signed build's
  keychain partition entry is `teamid:`, so a new build reads an item it was granted before with
  no dialog, where a `pk-cli-codesign` build needs one Always Allow per item per build.

## v0.46.0 — 2026-12-09

- **`social/v1` profile, crate `pk-cli-social`** (DESIGN.md §1.8, PROFILES.md, conformance.md).
  The shapes of the CLIs that publish to a social platform and answer comments on our posts:
  `pixoo community` (Divoom), `meta-cli` (Instagram, a Facebook Page, Threads), `tiktok-cli`,
  `youtube-cli`. Commands `accounts list`, `posts list|get|create`, `comments
  list|unanswered|reply`; documents `post/v1`, `account/v1`, `comment/v1` (and their `-list/v1`
  envelopes), `comment-unanswered/v1`, `comment-reply/v1`, `post-create/v1`, and the history a
  consumer keeps, `counts-snapshot/v1` and `account-snapshot/v1`. Built on the contract the
  meta, TikTok and YouTube CLI sessions agreed before shipping, with optional fields added and
  nothing renamed. A count the platform does not report is `null`, never 0, and the counts are
  always emitted (the one exception to omit-if-none); `labels` is opaque, and nothing in the
  profile is specific to one library. `mark_answered` and `unanswered` are the one rule for
  "answered": a reply of ours after the comment in its thread, unknown when the thread is cut
  and none of ours was sent. `Document<T>` emits a record on its own with its tag first.
  `read` refuses a document whose tag is not the one asked for; `CommentReply::new` and
  `PostCreate::new(platform, status)` tag what they build, the latter with `dry_run` following
  from the status. Producers and the consumer (`creator-portal`) import the
  types, so it ships as a crate.

## v0.45.0 — 2026-12-09

- `pk-cli-core`: `HttpRequest::bytes`, a byte body, for content that is not text (a piece of a
  video being uploaded), and `HttpRequest::timeout`, how long one exchange may take in place of the
  transport's own limit (an upload's piece can need more than the family's 60 s). The body is text
  or bytes, never both: `body` and `bytes` each clear the other. `HttpRequest::body_len` gives the
  length of either, and `Debug` shows it and the timeout. `HttpRequest::check_body` refuses a
  request whose fields were set to carry both (exit 1, reason `transport::UNSENDABLE_BODY`), and
  every transport calls it before sending. The `Transport` contract now says a body goes as given
  or not at all, and a request's timeout is applied or knowingly ignored. Additive: `HttpRequest` is
  `#[non_exhaustive]`, so no caller builds it as a literal; a fake `Transport` that reads only
  `body` sees `None` for a byte body.
- `pk-cli-http`: `BlockingTransport` sends a byte body unchanged and applies a request's timeout.
  A 308 still comes back as a response, as every status does, so Google's resumable-upload answer
  (`308 Resume Incomplete` with a `Range` header) reaches the client.
- `pk-cli-mcp`: the Worker's `HostTransport` refuses a request with a byte body before anything is
  fetched (exit 1, reason `unsendable_body`, naming the origin only): the host's `fetch` takes a text body, which would
  change the bytes. An upload runs in the binary. A request's timeout is ignored there, since
  `fetch` has no limit of its own to replace.

## v0.44.0 — 2026-12-08

- `pk-cli-secrets`: `reach`, whether this process can reach the keychain at all. A macOS process
  that outlived its login session finds no keychain item, for items that are there, and
  `SecKeychainCopySearchList` fails in it with `errSecParam`; a process whose `HOME` is not its
  user's has no default keychain (`errSecNoDefaultKeychain`) and finds none of that user's items
  either. `reach::keychain` reads the search list and asks for the default keychain (no item, so
  no dialog). `CredentialStore`'s reads (`get`, `get_quiet`, `get_asking`) and
  `delete` now believe "no such item", a refusal or a failure only while both answer; otherwise they
  fail with `reach::unreachable`: exit 5, reason `keychain_unreachable`, with a remedy that says
  nothing is lost and advises no sign-out. Before, such a process reported a stored credential as
  missing. `reach::login_session` runs `launchctl managername` (bounded to 5 s) and says whether the
  process's session has ended, for a `doctor` row.
- `pk-cli-core`: `Reason::KeychainUnreachable` (`keychain_unreachable`). Additive.
- `pk-cli-auth`: the vault tells a keychain it cannot reach from a lost key. `KeyStore::reach` is
  forwarded by `CredentialStore`, `keyread::ViaHelper` and `Arc`. **Upgrade:** a CLI's own store
  around a `CredentialStore` should forward it too. One that does not answers `Unknown`, and the
  vault then asks the keychain itself when the store's `keychain_service` names one, so it still
  refuses; a store with no keychain service that answers `Unknown` is treated as reachable. While the keychain
  is unreachable, `Vault::delete` and `Vault::clear` remove nothing, `load_key` and
  `load_key_quietly` fail instead of answering `Missing`, and no read calls the key missing: each is
  exit 5, `keychain_unreachable`. A key that is missing from a keychain this process reaches, or is
  not a key, now carries reason `vault_key_unusable` (`vault::KEY_UNUSABLE`) beside `REMEDY_CLEAR`,
  so a CLI can name its own commands. `MemoryKeys::cut_off` and `reconnect` stand in for an
  unreachable keychain in tests.
- `pk-cli-drive`: a lost vault key's error names the exact recovery in the CLI's words: `<cli> drive
  logout --profile <NAME> --forget` for each profile holding entries, then `<cli> drive login
  --profile <NAME> --client-file <PATH>`, or `client import --from-cli <CLI>` first
  (`Account::in_commands`). An unreachable keychain's error never names a logout, and `logout`,
  `profiles remove` and `client import` remove nothing while it lasts.
- `pk-cli-drive`: `client import --from-cli <CLI> [--cli-profile <NAME>]` copies the OAuth client
  another family CLI's Drive profile holds, from that CLI's vault into this one, never printed
  (`from_cli` and `cli_profile` in `drive-client/v1`). Its profile is that CLI's only one holding a
  client unless `--cli-profile` names it; `--from-profile` stays this CLI's own profile and is
  refused beside `--from-cli`. Reading another CLI's vault raises one keychain dialog for its key.
  `DriveCli::with_other_cli` opens that CLI's sign-ins another way (`OtherCli::new(vault,
  profiles)`), for tests and a CLI's test mode. **Breaking:** `ClientCommand::Import` gains the
  fields `from_cli` and `cli_profile`, so a struct literal of it needs both as `None`.
- `pk-cli-drive`: `login` says which account a profile keeps its sign-in for when it was signed in
  before, and names `--account <EMAIL>` to choose another; a refusal of another account names the
  command that moves the profile to it. `DriveCli::require_folder(profile, id, what)` names a folder
  a sign-in must see: `login` asks Drive for it with the new token and refuses an account that
  cannot see it, or sees it in the trash, before anything is stored (exit 3, reason
  `folder_not_visible`). A `login` on a profile with no client names each profile it could copy one
  from (`client import --from-profile`), and when one profile holds a client and someone is at the
  terminal, offers to sign in with it (`DriveCli::with_answer` answers that offer in a test).
- `pk-cli-drive`: the fake Drive answers a trashed item's metadata marked `trashed`, as Drive
  does, rather than as unknown; its content is still not served.
- `pk-cli-mcp`: a tool error with reason `keychain_unreachable` tells the model to have the user
  restart the server from their current session, and not to ask for a sign-out or sign-in.

## v0.43.1 — 2026-12-07

- `pk-cli-drive`: threads resolving one folder of a `Drive` at once share one lookup. The first
  sends the request; the others wait for its answer, a failure included, and a failure is not kept,
  so the next read looks again. Before, each thread that found the folder missing from the path map
  sent its own lookup, so N threads reading one folder made N requests for it. This covers the
  folders under the store, the parts of a spec's own path, and the check of the spec's folder.

## v0.43.0 — 2026-12-03

- `pk-cli-drive`: `Drive::export(rel, format)` converts one of Google's own documents (Docs, Sheets,
  Slides) with `files.export`, by path or by the spec's own id, and returns `Exported` (id, name,
  Google type, format, bytes). `ExportFormat` is `txt`, `md`, `html`, `pdf`, `docx`, `xlsx`, `csv`
  or `pptx`; a format the document's `exportLinks` do not offer is exit 2, reason `export_format`,
  naming the ones it does. A folder, a shortcut by its own id, a type with no export (a Form) or a
  file with bytes is exit 2, reason `not_exportable`; a trashed document is exit 4. Drive
  keeps no md5 of an export, so it is not checked, and Drive's 10 MB export limit is exit 1, reason
  `export_too_large`. The fake serves `files.export` and `exportLinks` (`FakeDrive::add_google`,
  `too_large_to_export`). Additive.
- `pk-cli-drive`: `Drive::read_file(rel, dest)` and `Drive::trash_file(rel)` reach a file by the
  spec's own id as well as by path, so one of two files that share a name can be read or trashed.
  `read_file` downloads owner-only with the md5 checked; `trash_file` reads back that the file is
  gone. A folder or shortcut is exit 2, reason `not_a_file`; a wrong or trashed id exit 4. Additive.
- `pk-cli-drive`: a call that reads a 403 itself (as an export does) still retries one that is a
  rate limit.

## v0.42.0 — 2026-12-02

- `pk-cli-auth`: `otp::ZmailMailbox`, a second `Mailbox`: a Zoho Mail mailbox read through `zmail`
  (piekstra/zoho-mail-cli). One look is one call, `zmail code --json --allow-none --max 5 --digits
  <min>-<max> [--account <id>] -- "<query> after:<t>"`, taking the same Gmail-style `MailQuery` as
  `GroMailbox`; the code comes back on zmail's stdout. `found: false` is no mail yet; any failure or
  an answer that is not `mail-code/v1` stops the reading, as for gro. `CodeShape::bounds` gives a
  shape's lengths. Additive: `GroMailbox` is unchanged.

## v0.41.0 — 2026-12-02

- `pk-keyread` (new, its own version 1.0.0): the one program holding the Keychain grant for every
  family CLI's vault key, so each release of a CLI reads its key with no dialog. A CLI spawns it at
  `~/.local/libexec/pk-keyread` suspended and checks it before it runs; the two then exchange Mach
  messages, each checked on the audit token its sender had when it sent it. The helper answers only
  its parent's request, signed by the `pk-cli-release` leaf certificate with the hardened runtime and a
  family CLI's identifier, with only `piekstra.<identifier>` / `vault-key`, on a reply port only that
  CLI holds. It refuses ad hoc, unsigned, `pk-cli-codesign` and other certificates, no hardened
  runtime, and a request sent by an image that has since exec'd. It is released on its own tag,
  `pk-keyread-v1.0.0`, with a pinned toolchain, never on cli-common's `v*` tags: a new helper build
  costs one dialog per vault, so it is rebuilt and reinstalled only when this file says it changed.
  Install it with `scripts/install-keyread.sh v1.0.0`.
  `docs/keyread.md` has the threat model.
- Release signing: the `pk-cli-release` certificate (`signing/pk-cli-release.pem`), whose key is only a
  secret of the `release-signing` environment, which only `main` may use. `sign.yml` runs hourly and
  on dispatch. It signs the macOS builds of the latest release of each repository in
  `signing/family-clis`, and the helper's, and publishes them as the cli-common release
  `signed-<bin>-v<version>`. It signs only when the tag is annotated and signed by a key in
  `signing/allowed_signers`, its commit is on the default branch, the binary is the one the list
  names and the repository's Cargo manifests declare, and both macOS archives have a `.sha256` and an
  attestation from the repository's own `release.yml` (`actions/attest-build-provenance`). A plain
  release gets no signed build: tag it with `git tag -s`. `keyread-release.yml` builds the helper on
  each `pk-keyread-v*` tag.
- `pk-cli-auth`: `Vault::for_binary` reads the key through `pk-keyread` first (`keyread::ViaHelper`)
  when the store is the CLI's own service and the binary is signed as the CLI. It checks the helper
  before it runs and every message from it. A read asks the helper without a dialog, then this
  build without one, and only then the helper with one (the CLI's one-time migration); a declined
  dialog is final. It falls back to the direct read for anything but a key. A
  `<PREFIX>_KEYCHAIN_SERVICE` override, an ad hoc test build, a local build or a missing helper reads
  as before. Writes and deletes stay direct.
- `pk-cli-selfupdate`: on macOS, installs the release-signed build `signed-<bin>-v<version>` when there
  is one, after checking it against the requirement the helper pins, and never re-signs it. With none,
  or when it cannot be fetched, it installs the repository's own build, re-signed as before, and says
  why and that macOS will ask. An up-to-date build that is not release-signed is told when a
  release-signed build of its version exists (`release_signed_available` in `self-update/v1`, true or
  false; `release_signed_lookup: "failed"` when it could not be looked up). On a terminal
  `self-update` asks before replacing it; `-y` replaces it without asking; otherwise it is only
  offered. `--json` adds `release_signed` to an install's result.
- `sign.yml`: every refusal is a warning annotation and a line in the run's summary.
- `pk-cli-auth`: `auth key` says what `pk-keyread` did with the read: `helper` in `auth-key/v1` from a
  closed set (`answered`, `not_installed`, `refused`, `unavailable`, `not_granted`, `declined`,
  `absent`, `failed`), the reason in `helper_detail` and a `pk-keyread:` line in text.
- CI: every action pinned to a commit, and checkouts without persisted credentials.

## v0.40.0 — 2026-11-29

- `pk-cli-browser`: `Launch::sign_in_without_port(SignInWait)`, for a provider whose bot check refuses a
  sign-in made in a window with a debug port. The owner signs in in a plain Chrome in the kept profile,
  with no `--remote-debugging-port` and no automation flag. The crate notices the sign-in from the
  profile's cookie database (`SignInWait::new(domain, cookie)`, read with `sqlite3`, names and creation
  times only), quits that Chrome with SIGINT so the session is saved, then launches with the debug port
  as before, and the profile restores the signed-in session. Once per profile it first sets the profile
  to continue where it left off, through Chrome's own settings page. Refused with `--fresh-profile`.
  Without `sqlite3` it waits for the owner to quit Chrome. A Chrome that does not quit, or records a
  crash, is `BrowserError::Launch`; no sign-in by the limit is `TimedOut`, and a quit with none is
  `WindowClosed`; a browser still running in the profile after the quit is `ProfileInUse`. A profile
  that has not used the option behaves as before. Once it has, every later launch of it, with or
  without the option, continues where it left off: the provider's session cookies stay on disk
  between runs and the last run's tabs reopen, until `forget_profile` removes the profile.

## v0.39.3 — 2026-11-25

- `pk-cli-drive`: the remedy on `permissions_hidden` for an account that may not share the item
  says what happened (Google Drive would not list who can open it) and no longer says that Drive
  lists grants only to accounts that may share. Google does not document that. The docs separate
  what Google documents, what a real account answered and what has not been observed.

## v0.39.2 — 2026-11-25

- `pk-cli-drive`: `CachedRemote::reads` says where a command's answers came from, for one that
  reports whether its output is the read cache's or the remote's and how old it is. `Reads` counts
  the reads the cache answered (`cache`; of those, `stale` past the TTL and `unreachable` because
  the remote failed) and those the remote answered (`remote`), and gives the age of the oldest copy
  served (`oldest`; `None` when none was, or when a copy's age is unknown). It covers file reads,
  listings, `exists` and `Backend::local_copy` downloads. A refresh, what a write reads for itself
  (its re-reads of stale copies, and the check in `ensure_dir`) and a failed read are not counted.
  `Backend::reads` is the same for the backend a CLI holds, `None` where it has no cache. No read
  behaves differently.

## v0.39.1 — 2026-11-24

- `pk-cli-auth`: `QuietLoad::failure` and `KeyLoad::failure` give the error a CLI that stops on a
  load's answer returns, so every CLI uses one exit code and one message. `NeedsPerson` and
  `Waiting` are exit 3 with reason `credential_unreadable`, `EmptyLocked` is exit 3 with reason
  `no_credential`, `Missing` is exit 1 with the lost key's remedy, and `Unsupported` is exit 1.
  `Loaded` and `Empty` are no failure. A later answer gets its words here, so a CLI that calls it
  needs no arm for one.
- `pk-cli-auth`: `QuietLoad::EmptyLocked` is new: no entries and no key, in a locked keychain. v0.39.0
  answered `NeedsPerson` there, which read as a stored credential that cannot be read.
- `pk-cli-auth`: a vault read or write that fails because the keychain has not answered
  (`bound_key_reads`) now carries the reason `credential_unreadable`. Its exit code, message and
  remedy are unchanged.

## v0.39.0 — 2026-11-24

- `pk-cli-auth`: `auth key` (`auth-key/v1`), the one command sure to read the keychain. A command
  that answers from a cache, or finds nothing stored, exits 0 having read nothing, so it does not
  show whether a newly installed binary may read its key. `Vault::check_key(&KeyArgs)` reads the
  vault's key past the vault's cache and reports whether it was read, the source (`keychain` or
  `none`), the outcome, whether a dialog was needed, what the answer allows (`always` or `once`),
  the elapsed milliseconds and the running binary's signature (`kind`, certificate name,
  identifier, team ID, `cdhash`). A refused read is exit 3. At most one read may raise a dialog,
  and it is never tried again. `--no-dialog` raises none and is exit 3 when one would be needed;
  `--wait <SECONDS>` bounds the wait for an answer. A failure is the same one JSON document with
  the `error` object in it. `key::check_item` does it for a CLI with a keychain item and no vault.
  macOS does not report which button was clicked. It lets the binary read again without asking
  only after Always Allow, so a second read with interaction turned off tells the two apart.
- `pk-cli-auth`: `Vault::load_key_quietly` loads the key without ever raising a dialog and answers
  `QuietLoad::NeedsPerson` when one is needed, for a scheduled or background run. It answers for
  the write after it too: it reads an empty vault's key, and with no key says `NeedsPerson` where
  the keychain is locked, so a write after `Loaded` or `Empty` raises no dialog either.
- `pk-cli-secrets`: `CredentialStore::get_quiet` (a read that may not ask; on macOS through
  `SecKeychainSetUserInteractionAllowed`), `get_asking` (a read that may, with a refusal told from
  a failure) and `signing::running_binary`. On macOS the crate now names `security-framework` 3 and
  `core-foundation` 0.10, both already in the tree through `keyring`.
- `pk_cli_auth::vault::KeyStore` gains `get_quiet`, `get_asking` and `keychain_service` with
  defaults. A CLI's own store around a `CredentialStore` compiles as it is, and forwards the three
  for `auth key` to say whether macOS asked.
- `pk-cli-core`: what a binary was built from. `#[command(version, long_version =
  pk_cli_core::version!())]` makes `--version` print `svc 0.4.0 (0123456789ab, built
  2026-11-24T21:00:00Z)`, with `modified` after the commit for a tree with local changes (`-V` is
  still the version alone), and `CliInfo::with_build(pk_cli_core::build_info!())` adds `build`
  (`commit`, `dirty`, `built_at`) to `cli-info/v1`. The stamp is taken in the CLI's own compile by
  a new proc-macro crate, `pk-cli-buildinfo`, with no dependencies. A commit, a checkout or a pull
  recompiles the crate that holds it, with or without a log of HEAD. Where no git repository tracks
  the crate, the commit is unknown and said so.
- `CliInfo` gains a public `build` field; code that builds the struct by hand adds `build: None`.

## v0.38.1 — 2026-11-24

- `pk-cli-drive`: `Drive::details(rel)` reads one item beyond a listing: its id, name, kind, the
  Drive id of the folder that holds it (`None` where Drive names none this sign-in can see), size,
  modified time, md5, whether it is trashed, owned by the account and shared, and whether the
  account may share it. The empty path is the item the spec's id names, so any file or folder can be read
  by its id. `Drive::permissions(rel)` adds everyone who may open the item: `Permission` has the
  type, the role, the email or domain, whether it shows in search, an expiry, and whether it is
  inherited from a folder above (and which), given on the item, or not known. The answer is Drive's
  `permissionDetails` where it gives them, and otherwise the folder above's grants, one request
  more; `inherited` is `None` where the folder above is out of the sign-in's sight.
  `Sharing` is the item and its grants; `Permission::by_link` tells link sharing (`anyone`,
  `domain`) apart. Both read only. A caller Drive will not list grants for gets exit 3, reason
  `permissions_hidden`.
- `pk-cli-drive`: `ListedItem` gains a `parent` field, the Drive id of the folder the item is
  listed in (for a followed shortcut, the folder holding the shortcut). Code that builds the struct by
  hand adds it; a reader needs no change. It and the new `ItemDetails`, `Permission` and `Sharing` are
  `#[non_exhaustive]`, so a later field adds nothing to fix; no CLI in the family builds `ListedItem`.
- `pk-cli-drive` (feature `fake-google`): the fake server answers `permissions.list` and gives each
  file's metadata `ownedByMe`, `shared`, `capabilities.canShare` and `inheritedPermissionsDisabled`.
  Grants on a folder reach what it holds. `FakeDrive::share`, `discoverable`, `view_only`,
  `limit_access`, `may_not_share`, `owned_by_another`, `hide_parent`, `unlistable` and
  `grant_details` set up what a test needs.

## v0.38.0 — 2026-11-24

- `pk-cli-aura`, new: a Salesforce Experience Cloud site read the way its own pages read it,
  through Aura actions replayed with a session the owner signed in to. `Site` names the host,
  the path its pages live under (`/s`, or `/<prefix>/s`), and the words its errors use: the
  name, the sign-in command and why a session ends. `Client` runs over core's `Transport`. It
  reads the app context once from the signed-in home page. It posts a batch of `Action`s
  (`apex`, `apex_execute`, `raw`) as the site's form does, with the cookie header and the token
  and a user agent naming the CLI. Each result is read by position with its exit code
  (`Site::take`; `Site::take_apex` unwraps an `ApexActionController` result and reads a JSON
  string as JSON); `Answer::take` keeps the cause (`AuraError`) for a caller that branches on it.
- Answers map to exit codes in one place. A redirect, a 401, the sign-in page under any status,
  `aura:invalidSession`, and a call that ran as the guest user ("You do not have access to the
  Apex class") are exit 3, naming the sign-in command. A 429, a 5xx, or a 403 with another
  HTML page is exit 5 with its `Retry-After`, never a lost session. An action with no result
  (an unknown method answers 200 and an empty list) is exit 5, never "no data".
- A stale framework id (a `COOSE` warning beside the results) keeps the answer and the new id.
  Only the actions without a result are posted once more, and their results take their places,
  so an action that ran is never sent twice. A `Set-Cookie` that changes a cookie the session
  carries is merged (`merge_set_cookies`), and `Client::refreshed` hands back the new header.
  The CLI stores it after every call, a failed one too, under its `RefreshLock`. New cookies,
  removals and the cookies of a lost-session answer (an invalid token, a redirect, or a call
  that ran as the guest user) are not merged. A cookie header with a line break or a control character
  is exit 3 before any request.
- Moved out of the first family CLI that reads an Experience Cloud portal. The crate does not
  build for WebAssembly, because `pk-cli-secrets` does not.

## v0.37.6 — 2026-11-23

- `pk-cli-drive`: `drive client import --from-profile <NAME>` copies the OAuth client another
  Drive profile on the machine holds into the profile being imported into. The client is read from
  the vault and sealed again under the new profile; no file or stdin is needed. The source keeps
  its client and its sign-in. The new profile gets the client only, with no sign-in, so
  `drive login` follows. The output (`drive-client/v1`) adds `from_profile`. A source that is not
  configured, holds no client, or is the profile being imported into is refused (exit 2), and
  nothing is written. `--from-profile` cannot be combined with `--file` or `--stdin`. The
  use case: a second Google account through the same Cloud project's client after the downloaded
  JSON was deleted, as the guide advises. Under `drive.file`, only that project's clients see the
  folders its first sign-in made.
- `pk-cli-drive`: `Backend::write_many(files: &[(&str, &[u8])]) -> Result<usize, CliError>` writes
  a batch of files byte for byte, each replacing whatever file is at its path, with parent folders
  made as needed. On Drive, cached or not, every folder the batch needs is made first, once,
  shallowest first. Then the files go up to 4 at a time, the limit `put_tree` uses, which
  `Drive::transfers(n)` lowers. Each file replaces the one at its path in place (same id), and a
  file whose md5 already matches is not sent. A mount writes one after another and skips a file
  already holding the same bytes. rclone writes one after another, each through an owner-only temp
  file, and sends every file. The first failure in the order given stops the batch and is returned.
  The files written before it stay, and on Drive the few already under way finish. `Ok(n)` counts
  the files sent. A path given twice, or one that does not name a file under the store root (empty,
  `.`, `..`, or a leading, trailing or doubled `/`), refuses the whole batch with exit 2 before
  anything is written. Through the cache, every path given loses its cached copy and every cached
  listing is dropped, even when a failure stopped the batch partway. `RemoteStore` (sealed) gains
  `write_many`, with the one-after-another default.
- `pk-cli-drive`: `ClientCommand::Import` gains a `from_profile` field. Code that builds the
  variant by hand adds `from_profile: None`; a CLI that only parses it with clap needs no change.

## v0.37.5 — 2026-11-23

- `pk-cli-browser`: a watch window (`Capture::responses`, `request_log`, `optional_request`) that
  ends while no page on the capture's hosts is open now hands the capture over, with what was kept
  and what the earlier gates last read. This covers a window that runs out while the owner is on
  another host (a sign-in), the owner closing the window, and the wait's deadline. Before, the
  capture waited for a page back on its hosts, and the deadline or a closed window ended it with
  an error that dropped everything kept: a 25-minute tour came back empty. A capture that never
  became ready still ends with `TimedOut` or `WindowClosed`, as before. A capture handed over
  that way carries the values last read while its tab was on its hosts, goes through the confirm
  hook (asked once more if it could not decide; a hook that does not pass hands over nothing, with
  a status line saying so), and its status line says it was captured from what it read while its
  tab was open.
- `pk-cli-browser`: the window's docs say it starts once, the first time the rest is ready, and
  that leaving the capture's hosts and coming back does not start it again; a capture whose pages
  need a sign-in makes the sign-in part of being ready. Tests pin both.

## v0.37.4 — 2026-11-23

- `pk-cli-drive`: `Drive::cat_many(rels)` reads many files at once. It returns each path with its
  own answer, in the order asked: the file's bytes, `None` when no file is there (as `cat`
  answers), or an error that is that path's alone, such as two items of one name, a Google
  document, or a download whose md5 does not match Drive's. One file's failure never costs another
  its bytes. The paths are found through one listing of the folders that hold them, up to 40
  folders a query, instead of a lookup per file. The downloads run up to 8 at a time. The bytes
  are Drive's own, unchanged, so a file that is not valid UTF-8 still reads as such. A path asked
  for twice is downloaded once.
- `pk-cli-drive`: `Drive::put_tree` uploads up to 4 files at a time and `Drive::fetch_tree`
  downloads up to 8, where both went one file at a time. Drive takes about three writes a second
  per user, so uploads get fewer workers, and the backoff on 429 absorbs a burst. `put_tree` makes
  every missing folder once, shallowest first, before any upload into it, so two uploads never make
  the same folder. Every file is still checked against Drive's md5. The first failure, in the
  tree's order, stops the copy: no further transfer starts, and what was already copied stays, as
  before. `Drive::transfers(n)` lowers both limits, `1` being one at a time;
  `pk_cli_drive::google::MAX_TRANSFERS` is 8.
- `pk-cli-drive`: `Drive` is `Send` and `Sync`, so one store can be shared between threads. Threads
  writing into one new folder make it once, and threads writing one file (`write`, `copy_in`, a
  move's destination) take turns, so the later write replaces the earlier one in place rather than
  making a second file of the name. A tree copy plans from one listing and is not guarded against
  another thread writing the same paths during it, and nothing guards against another process or
  machine.
- `pk-cli-drive` fake server: `FakeDrive::latency` holds each request before answering it,
  `FakeDrive::peak_in_flight` reports the most requests answered at once, and
  `FakeDrive::damage_next_download` changes a byte of one file's next download.

## v0.37.3 — 2026-11-23

- `pk-cli-drive`: `Drive::trash_empty_folder` moves an empty folder to Drive's trash, where it is
  recoverable for 30 days, as `rclone rmdir` removes an empty directory. It returns `false` when no
  folder is at the path. It refuses, with nothing trashed, the store's own folder (exit 2), a
  folder holding anything outside the trash (exit 2, reason `not_empty`), and a shortcut or a path
  through one under the whole listing (exit 2, reason `shortcut`), so neither a shortcut nor the
  folder it points at is trashed. `pk_cli_drive::reason::NOT_EMPTY` is the new reason.
- `pk-cli-drive`: `Drive::list_items(rel, recursive)` lists a folder, or everything below it, for
  showing. Every item is a `ListedItem` with its path, Drive id, kind (`ItemKind::Folder`, `File`
  or `Document`), size, modified time, md5 and whether a shortcut led to it. Items that share a
  name are each listed, as `rclone lsjson` lists them. `list_here`, `list_entries` and the other
  listings that paths and copies are built from still stop with `duplicate_name`, and so did every
  listing of a folder holding such a pair, which a real My Drive often does. It follows `Listing`
  as the others do, and walks each folder once, so a shortcut back to a folder already walked is
  listed but not walked again.
- `pk-cli-drive`: `profiles remove`'s help named a `profiles add` command that does not exist. It
  now says the profile is NAME, or else the one the profile flag names.

## v0.37.2 — 2026-11-23

- `pk-cli-drive`: the folder id `root` is My Drive. `gdrive:<profile>/root` is the top of the
  account's My Drive, and `gdrive:<profile>/root/<path>` a folder under it. Drive takes `root`
  wherever a file id goes, but each child names My Drive by its own id in `parents`, so on v0.37.1
  a whole-tree listing of such a store matched no child and read as empty, and `hashes`,
  `put_tree`, `fetch_tree` and `duplicates` with it. The store now reads My Drive's own id from
  its folder check and works on that id. The spec still prints `root`.
- `pk-cli-drive`: `Drive::fetch_tree` refuses, before writing anything, a tree in which an item's
  path would not land under the local folder (an item named `..`, or one whose name starts with
  `/`), or in which two items land on one local path (a name holding `/` that spells another
  item's path, two names that differ only in case, which macOS's file system holds as one, or a
  file named like the folder another file lands in). Only files with bytes are checked, since
  Google's own documents are skipped. The reason is `unsafe_name`. Names in a shared folder, or one reached through a shortcut, are
  another account's to choose, and v0.37.1 joined them onto the local folder as they came.
- `pk-cli-drive`: refusals carry a typed reason: `Drive::put_tree`'s file with other bytes under
  `Existing::Keep` is `existing_differs`, its Google document in the way is `google_document`, and
  every backend's occupied destination for `move_no_clobber` is `occupied`. Exit codes and
  messages are unchanged.
- `pk-cli-drive`: `pk_cli_drive::reason` names every cause the crate's errors give as a `Reason`
  constant (`OCCUPIED`, `EXISTING_DIFFERS`, `GOOGLE_DOCUMENT`, `UNSAFE_NAME`, `DUPLICATE_NAME`,
  `SHORTCUT`, `SHORTCUT_TARGET_MISSING`, `SHORTCUT_LOOP`, `DRIVE_STORAGE_FULL`, `NO_CLIENT`), so a
  caller compares `err.reason() == Some(reason::OCCUPIED)` rather than a slug it spells itself.
  The slugs are unchanged.
- `pk-cli-drive`: the fake Drive server answers `root` as My Drive (`MY_DRIVE`) for a metadata
  read and for `addParents`/`removeParents`, as Drive does, and has `children(parent, name)`.

## v0.37.1 — 2026-11-23

- `pk-cli-drive`: `Drive::duplicates(rel)` returns every name two or more items share in one folder
  under `rel`, as `Duplicate { dir, dir_id, name, folders, ids }`. These are the groups that stop a
  listing or a path with `duplicate_name`. The walk goes on past each group, so one call finds them
  all, without parsing an error's text. Groups are per folder id: two folders of one name are two
  folders. Under `Listing::Whole` a shortcut counts as an item, and a shortcut to a folder is
  walked once.
- `pk-cli-drive`: `LoginArgs::default()` is `login` with no flags: it waits `LOGIN_WAIT_MINUTES`
  (5) for the browser, the constant the flag's default also uses. The derived default waited 0, so
  a sign-in built from it timed out at once.
- `pk-cli-drive`: `FakeDrive::add_parent(id, parent)`, for a file in two folders.

## v0.37.0 — 2026-11-23

- `pk-cli-core`: `confirm::ask(prompt)`, the yes/no read `confirm` is built on, without the
  family's refusal policy: `<prompt> [y/N]` on stderr, true only for `y`/`yes`, false for anything
  else and for EOF. `confirm` now calls it, unchanged in behaviour. A CLI whose data contract makes
  an interactive "no" a successful no-op (tax-cli's) can use it instead of keeping its own copy of
  the read.

## v0.36.1 — 2026-11-23

- `pk-cli-auth`: `Vault::bound_key_reads(wait)` holds every keychain read of the key to `wait`, as
  `Vault::load_key` holds the first. That covers the first read for an entry, the read again after
  another process replaced the key, and a write's. Each runs on a thread of its own. One that does
  not answer in time is exit 3 and is left to answer in the background; until it does, the vault's
  reads and writes that need the key fail at once. Before, a key replaced while a server ran was
  read again holding the vault's key lock with no limit, so an unanswered dialog held every other
  call. Vaults built without it are unchanged.
- `pk-cli-auth`: a bounded read that answers in the background is cached under the vault's key id
  from before it started, and `Vault::clear` drops one still waiting. In v0.36.0 `load_key`'s late
  answer took the id current when it was taken. A vault cleared and rekeyed while that read waited
  could then seal an entry with the deleted key.
- `pk-cli-auth`: a new key's read-back is bounded too, and the vault's new key id is written before
  it, so a process holding an older key reads the keychain again even if the read-back stops.
- `pk-cli-auth`: `Vault::load_key` takes `&self` (it took `self: &Arc<Self>`); calls on an
  `Arc<Vault>` are unchanged.

## v0.36.0 — 2026-11-23

- `pk-cli-drive`: `Drive::listing(Listing::Whole)` lists a Drive store as rclone's default
  listing does, for a CLI whose folder other apps also fill. Google's own documents are listed
  with no size or md5; a shortcut is its target under the shortcut's path, and a shortcut to a
  folder is walked. Reads follow shortcuts. Writes, moves and deletes onto or through one are exit
  2 with reason `shortcut`. A shortcut whose target is gone (`shortcut_target_missing`) or that
  points at a folder above it (`shortcut_loop`) stops the listing, so it is whole or an error. The
  default, `Listing::Bytes`, is unchanged.
- `pk-cli-drive`: `DriveFile::shortcut_details` (a new public field, `ShortcutDetails`) and
  `DriveFile::is_shortcut`. Every file answer now asks Drive for `shortcutDetails`.
- `pk-cli-drive`: the fake Drive server has `add_shortcut` and `trash`.
- `pk-cli-drive`: `DriveCli::with_vault` takes `impl Into<Arc<Vault>>`, so a process can share
  one vault across the `DriveCli` values it builds and read its key from the keychain once.
  `DriveCli::default_vault(bin)` builds the vault `DriveCli::new` would. Callers passing a `Vault`
  are unchanged.
- `pk-cli-auth`: `Vault::load_key(wait)` reads the key into the vault's cache with a bound, on a
  thread of its own that holds none of the vault's locks. A keychain dialog nobody answers is
  `KeyLoad::Waiting`. Until it is answered, the vault's reads and writes that need the key fail at
  once (exit 3) instead of blocking or asking again, and a later `load_key` waits on the same read.
- `pk-cli-auth`: `Vault::for_binary` honours `<PREFIX>_KEYCHAIN_SERVICE` through the new
  `vault::keychain_for(bin)`, as `DriveCli::new` already did, so the two pick one service for one
  binary. DESIGN.md §2.5 and the vault docs say the key is read once per `Vault` value.

## v0.35.1 — 2026-11-23

- `pk-cli-drive`: the `drive.file` scope test is settled and in `docs/google-drive.md`, in Google's
  wording and the test's answers. Clients of one Cloud project share `drive.file` access: a file
  one creates is open to the others, a file another app creates to none. A revoke ends the grant
  for every client of the project. `logout --revoke`'s help says so, and `--scope file`'s help
  says every client of the project sees the files. The docs say where vault entries rest:
  owner-only files under `~/.config/<bin>/vault/`, sealed with the key the CLI's keychain item
  holds.
- `cookie` 0.18.3 for RUSTSEC-2026-0594 (private cookie nonces could repeat in a process that
  forks).

## v0.35.0 — 2026-11-23

- `pk-cli-drive`: a Google Drive API backend and Drive profiles (feature `google`), replacing
  rclone for Google Drive. `google::Drive` is a store in one Google account's Drive behind the
  same interface as rclone's `Remote`, so `CachedRemote<Drive>`, `Backend::Drive` and
  `Backend::CachedDrive` work as the rclone backends do. Paths resolve to ids through a map cached
  for the command; listings carry size, modified time and md5; writes replace an existing file in
  place (`files.update`), never a second file of the name; files above 5 MiB go up in a resumable
  session; `put_tree` skips files whose md5 matches; two items of one name are an error, never a
  guess; requests retry with backoff on 429, rate-limit 403s and 5xx; a create whose answer was
  lost is looked up rather than repeated; deletes go to the trash; `about` gives the account's
  email and quota.
- `pk-cli-drive`: Drive profiles, one Google account each, with no default. The Desktop app
  OAuth client (imported from Google's JSON by file or stdin) and the token set are vault entries;
  the verified email, the scopes granted and the client id are in `drive.json`. `DriveCommand`
  (`login`, `status`, `logout`, `about`, `client import`, `folder create|list`, `profiles list|remove`) mounts in any CLI
  and runs through `DriveCli::run`. `login` uses PKCE with a loopback redirect, opens the browser
  itself, and refuses a sign-in that lands on another account or lacks a scope asked for.
- `pk-cli-drive`: `google::fake::FakeDrive` (feature `fake-google`), a Drive API server on
  127.0.0.1 with synthetic files and fault injection, which a CLI's black-box tests reach through
  `<PREFIX>_DRIVE_TEST_ENDPOINT`. `make drive-check` runs the backend's tests against it.
- `pk-cli-drive`: a store spec may carry a path under its folder, `gdrive:<profile>/<folder-id>/<path>`
  (`DriveSpec::join`), as rclone's `remote:path` does. The path must exist: a missing part is exit 4
  on reads and writes, `exists` answers `false`, and `mkdir` (or `Backend::ensure_dir`) makes it. `DriveSpec`'s fields are private, read through
  `profile()`, `folder()` and `path()`.
- `pk-cli-drive`: `Backend` is `#[non_exhaustive]`, since a variant exists per backend feature; a
  match outside the crate needs a wildcard arm (no family CLI matches on it).
- `pk-cli-drive`: the store interface is two traits, `RemoteRead` (now in `remote`, still
  re-exported from `rclone`) and `RemoteStore` (sealed: implemented by the crate's remotes only); `CachedRemote<R>`'s writes and
  `cache::run_revalidation` are generic over `RemoteStore`, and `CachedRemote::remote` returns
  `&R`. `FileEntry` gains `md5: Option<String>` (absent from JSON when `None`). The rclone
  backend's docs mark it deprecated for Google Drive.
- `pk-cli-drive`: `Remote::write`'s temporary file name carries a per-process counter, so two
  writes in one process within one clock tick no longer collide ("File exists").
- Minor bump: `FileEntry` has a new public field, so a struct literal of it no longer compiles;
  add `md5: None`. Nothing else changes for a CLI on the rclone or mount backends.
- `crates/pk-cli-drive/docs/google-drive.md`: registering the OAuth client, the commands, the
  store's behaviour, and the evidence for the scope a CLI asks for.

## v0.34.0 — 2026-11-22

- `pk-cli-core`: the `Paged` envelope gains `warnings: [{code, message}]` (`ListWarning`,
  re-exported at the crate root), added with `Paged::warn(code, message)`. It is how a list says
  it may be short of what was asked: the provider reported more rows than it served, a per-row
  detail fetch failed, the range runs past the data on hand, the snapshot is older than the day
  asked for. Absent when empty, and an envelope without it still deserializes. `Paged::emit` prints
  each warning on stderr in text mode; `--quiet` never removes one. Minor bump: `Paged` has a new
  public field, so a struct literal of it no longer compiles (no family CLI builds one). Asked for
  by the etrade-cli and fidelity-cli reviews, whose short-read and coverage-gap notes reached
  stderr only.
- `pk-cli-mcp`: `PageInfo` carries the same `warnings` (in the output schema as `ListWarning`), and
  `Page::warn` adds one, so an MCP list tool over the same read reports what the CLI list does.
  `PageInfo` has a new public field too. It adds about 240 characters to each list tool's
  `outputSchema`, which counts toward the 8,000-character definitions budget; a CLI near the
  budget sees `assert_conforms` say so on the bump.
- Rollout: the field is additive under the same `<record>-list/v1` tag, and a consumer on an older
  cli-common drops it without error. Move a consumer to v0.34.0 or later (or have it read
  `warnings` from the JSON) before or with its producers; only then does a list with no warnings
  read as complete. conformance.md has both checks.

## v0.33.5 — 2026-11-21

- `pk-cli-browser`: `Capture::responses(domain, paths, during)` keeps the responses the capture's
  pages load from `domain` on the named paths, bodies and all (page loads, `XMLHttpRequest`s and
  `fetch()`es), and hands them over as `Captured::responses` (`take_responses` moves them out,
  `responses_skipped` counts what did not fit). It is for a provider whose terms allow a person
  but not a bot: the owner signs in and goes through the pages, every request is the page's own,
  and the crate reads each body from the browser's own buffer once its load finishes
  (`Network.getResponseBody`), sending nothing to the site. Bounded to 500 responses, 10 MiB a
  body (a load already larger on the wire is not read) and 200 MiB in all. A load that does not
  fit, whose body the browser no longer holds or does not hand over in time, that is still loading
  at the read, or that a reconnecting watch lost (with a status line) is counted in
  `responses_skipped`. A body is zeroized when dropped (best effort: the websocket message it came
  in is an ordinary buffer), and `Debug` shows its length only.
  `pk_cli_browser::finish()` ends the watch windows held open now, so a CLI can let the owner
  press Enter when done instead of waiting out `during`; it works for `request_log` and
  `optional_request` too. `CapturedResponse::for_test` and the builder's `responses` and
  `responses_skipped` steps come with `test-util`. Additive; asked for by the athena-cli session, for athenahealth's
  billing pages.

## v0.33.4 — 2026-11-20

- `pk-cli-core`: the `--json` error DTO adds `reason` and `remedy` when the error has them
  (`CliError::because`, `with_remedy`). For example, `{"error": {"code": "usage", "message":
  "… — …", "reason": "no_client", "remedy": "…"}}`. A script can now tell one cause of an exit
  code from another, which only code inside the CLI could before. `message` is unchanged, remedy
  and all, and an error with neither prints exactly as before. `Reason::slug` is the spelling:
  `snake_case` for the shared reasons, and a `Provider` reason as given. Asked for by the
  mychart-cli session.

## v0.33.3 — 2026-11-20

- `pk-cli-auth`: `Vault::contains(name)` says whether an entry is stored from its file alone,
  without the keychain, as `delete` and a `get` of a missing entry already work. A CLI's `info`
  or status line can then report whether a secret is configured without a prompt for a newly
  built binary, instead of copying the vault's file naming (kaiser-cli did, for `info`'s `client`
  member). It does not decrypt: an entry sealed with a lost key is still there, and `get`
  reports it.

## v0.33.2 — 2026-11-17

- `pk-cli-auth`: the vault's `.key.lock` is created `0600`, as `RefreshLock`'s file is, and one
  that v0.33.0 or v0.33.1 created at the umask's mode (`0644` as a rule) is narrowed the next
  time the lock is taken. The file is empty and the directory `0700`, so nothing was exposed.
  `Vault::clear` documents what it leaves: `.key.lock` and `.key.id`, neither secret, because
  removing a lock file another run waits on splits the lock, and the renewed id is how a process
  holding the old key learns it was cleared.

## v0.33.1 — 2026-11-17

- `pk-cli-config`: `ConfigStore::save` writes `config.json` owner-only and atomically: a `0600`
  temporary file beside it, synced, renamed over it, the directory synced. It wrote with
  `fs::write` before, so the file took the umask's mode (`0644` as a rule) and a crash mid-write
  could leave it truncated. Under profiles the file holds each login's grants, so another local
  account could read them and a torn write lost every profile. A file left at a wider mode is
  replaced by a `0600` one on its next save. A directory `save` creates is `0700`; an existing one
  keeps its mode. A `config.json` that is a symlink is written through to its final target, which
  is created, with its directory, when the link dangles.
- `pk-cli-core`: `private_file`, the one owner-only writer: `write(path, bytes, Replace)`,
  `create_dir_all` (missing directories `0700`) and `resolve_links`. It is `pk-cli-drive`'s
  `private_file` moved down, with a directory sync after the rename. That sync is best effort: the
  new file is in place once the rename succeeds, so a filesystem that refuses to sync a directory
  no longer fails a completed write. `ConfigStore::save` and the vault write through it.
  `pk_cli_drive::private_file` re-exports it, so `write` and `Replace` keep their paths.
- `pk-cli-auth`: the vault's entries and key id file are written through `private_file`. An I/O
  error now reads `writing <path>: …`, and a refused directory sync after the rename is no longer
  an error.

No API is removed. A CLI gets these by moving every `pk-cli-*` to v0.33.1.

## v0.33.0 — 2026-11-17

- `pk-cli-auth`: `vault::Vault` keeps every secret a CLI holds under one keychain item, so a newly
  built or upgraded binary asks macOS once instead of once per item. The item, `vault-key` in
  `piekstra.<bin>`, is a random 256-bit key. Each secret is a file of its own under
  `~/.config/<bin>/vault/` (`0700`, files `0600`), XChaCha20-Poly1305-sealed with the name inside the
  ciphertext and the file named by its hash, written by temporary file and rename. The key is read
  only when an entry exists or is written, so a logged-out run reads nothing; the first write creates
  it under a lock, and a key missing while entries exist is an error rather than a new key.
  `get`, `put`, `delete`, `names`, `list` (the names, and the files that do not decrypt), `clear`
  (every entry and the key: the reset after a lost key), `get_json`, `put_json`, and
  `migrate_from(&keychain, pairs)`, which moves a CLI's old items in, deleting each only once its
  copy reads back. The key lock is waited for at most 30 seconds, then exit 5. `MemoryKeys` for
  tests. New dependency:
  `chacha20poly1305` 0.10 (RustCrypto, MIT or Apache-2.0). DESIGN.md §2.5.
- `pk-cli-config`: `profile`, for a CLI with one profile per login. `ProfileName` (1 to 32 lowercase
  letters, digits, `-` or `_`), `Profiles` (a field of the CLI's config: name to the CLI's settings),
  `resolve(flag, "<PREFIX>_PROFILE", &profiles, bin)`, which never picks a default or a lone profile:
  missing, malformed or unknown is exit 2 listing the configured names, or naming
  `<bin> profiles add <NAME>` when there are none. `ProfileList` is `profile-list/v1`. SPEC v1 is
  unchanged.
- `pk-cli-browser`: `Launch::url` also takes an `http` page on `127.0.0.1` or `localhost`, for a
  start page the CLI serves itself. Other `http` URLs are still refused.
- `deny.toml`: RUSTSEC-2026-0543 (chrono unmaintained, no fixed release) is ignored with its
  reason: chrono reaches the workspace only through rmcp 3.9 and schemars, and `cargo deny` failed
  on it from the day it was published.

## v0.32.0 — 2026-11-16

- `pk-cli-auth`: `AuthorizationCodeFlow::redirect_uri(uri)` sends a registered `https` page as
  the redirect instead of the listener's `http://127.0.0.1:<port>/callback`, for a provider that
  accepts only `https` redirects in production. Epic, for one, says "An https protocol is required
  for use in a production environment". The page sends the browser on to the listener with the
  query unchanged. The listener checks `state` and `iss` as for a direct redirect, and the
  exchange names `uri` with the PKCE verifier, which never leaves the machine.
  `PendingAuthorization::redirect_uri` is the one the address sent, and `listener_uri` is where
  the answer must arrive. `start` refuses, as exit 2, a `uri` that is not `https`, has no host,
  names a user or carries a fragment (RFC 6749 §3.1.2), and a flow with no port or several: the
  page forwards to one port, and given a list the listener could bind another. A flow without
  `redirect_uri` is unchanged.
- `Cargo.lock`: quinn-udp 0.5.16 (RUSTSEC-2026-0538, which failed `cargo audit`) and rustix 1.1.6
  (RUSTSEC-2026-0486, unsound).

## v0.31.1 — 2026-11-12

- `pk-cli-drive`: `private_file::write` syncs the file to disk (`File::sync_all`, `F_FULLFSYNC` on
  macOS) before it returns or renames. A crash or power loss right after a `Replace::Always` write
  could otherwise leave the rename on disk ahead of the bytes: a zero-length or partial file where
  a complete earlier copy had been. No change to the API.

## v0.31.0 — 2026-11-12

- `pk-cli-mcp`: requires rmcp 3.9, up from 3.8. v0.30.0 moved this repository's lockfile to
  rmcp 3.9.0 (RUSTSEC-2026-0462); with the requirement raised, a CLI's own lockfile moves too
  when it bumps cli-common, so its `cargo deny` stops flagging rmcp 3.8.
- `pk-cli-drive`: `Backend::delete_file(rel)` removes one file and answers whether one was there
  (`false`: none), for a CLI that drains an inbox folder or replaces a stored file. On a remote it
  is `rclone deletefile` (`Remote::delete_file`); behind the cache (`CachedRemote::delete_file`) it
  is a write, so copies served stale are confirmed first and the file's cached copy and every
  cached listing are dropped after. A `rel` naming no file under the root (empty, absolute, a
  trailing `/`, `.` or `..`) is refused with exit 2 before anything runs, and a folder is never
  removed: a mount refuses one with exit 2, and rclone, which answers a folder as no file, gives
  `false`.
- `pk-cli-documents`: `verify_download` checks images by their magic bytes: `png`, `jpg`/`jpeg`,
  `tif`/`tiff` and `heic`/`heif` (an ISO-BMFF `ftyp` box with a HEIF major brand), in any case.
  A real image under one of those types used to fail as binary under a text filetype. A body
  shorter than its magic fails. `sniff(bytes)` names a body's format from its head (`pdf`, `png`,
  `jpeg`, `tiff`, `heic`, or `xml` for UTF-8 text that opens with markup and is not an HTML page),
  for a file with no declared type; `verify_download` accepts every body under the type `sniff`
  gives it.

## v0.30.0 — 2026-11-12

- `pk-cli-auth`: `oauth`, OAuth 2 sign-in for a native CLI (DESIGN.md §2.4), moved from rhap's
  `oauth.rs` and made generic. `AuthorizationCodeFlow` binds `LoopbackListener` on `127.0.0.1`
  (`/callback`, a port the system picks), draws the PKCE S256 verifier and `state`, and builds the
  address; `PendingAuthorization` waits for the code and builds the exchange. The listener answers
  only `GET /callback` with its own `Host`, serves each connection on its own thread so an idle
  speculative connection holds nothing up, and shows a page that holds nothing from the request.
  `code_from_callback` refuses a missing or different `state`, a repeated parameter and, when the
  CLI names one, another issuer's `iss` (RFC 9207). `OAuthClient` posts token and registration
  requests over `Transport`; `ClientAuth` covers a public client, `client_secret_basic`,
  `client_secret_post` and `private_key_jwt`; `TokenRequest` the code, refresh and any extension
  grant. `TokenSet` is the one keychain item, and a renewal keeps what its answer leaves out (an
  unrotated refresh token, the scope, SMART's `patient`). `refusal` maps a spent grant or a
  refused client to exit 3 and a 429, a 5xx or an unavailable server to exit 5. RFC 7591
  registration through `ClientMetadata` and `RegisteredClient`. Every endpoint must be `https` or
  `http` to this machine. New dependencies: `sha2` 0.11 (rmcp's), and `getrandom` and `zeroize` from the
  workspace.
- `Cargo.lock`: rmcp 3.9.0, which bounds its Streamable HTTP clients' response bodies
  (RUSTSEC-2026-0462). The family serves MCP and uses none of those clients; cargo-deny refused the
  lock until now.
- Docs: `auth logout --forget` attempts every step and owes `stop_note` even when another fails;
  an error quotes no URL's query; a call that reads more than once holds one turn; `PositionKey`'s
  sort holds a timestamp only when the tool shows one, and its id is required and stays the same
  while the row exists; fpl's connector port is 8740; nelnet ships Windows; the status rows of
  lofty, xfin, fpl, lrfl and tojfl.

## v0.29.0 — 2026-11-04

- `pk-cli-mcp`: `ReadBudget` and `READ_BUDGET`, one call's time to read a list a page at a time,
  on both clocks. `check` answers `usage` naming the arguments that shorten the read, or `upstream`
  if none can; `is_spent` is for a tool that reports `complete: false` instead. Moved from rpm-fl-cli
  and schwab-cli, which each carried one.
- `pk-cli-mcp`: `RowsSeen`, the rows an offset walk has returned, so a row a later page repeats is
  met once. Moved from rpm-fl-cli. A row is the same when every field is, apart from any named with
  `ignoring`.
- `pk-cli-mcp`: `forget_note(bin, token_removed)`, what `auth logout --forget` owes with or without
  a keychain item, since a server on `$<BIN>_MCP_TOKEN` never had one. With an item it is
  `stop_note`. Moved from the `forget_line` in rpm-fl-cli and campbell-property-management-hoa-cli.

## v0.28.0 — 2026-11-03

- `pk-cli-mcp`: `ResumeRequest`, for a list the provider reads on from a position (an id or a
  cursor of its own), whose rows can arrive or leave between pages. The next cursor holds the
  tool's key for where to read on, which must resume immediately after its row, so a row that
  leaves between pages skips nothing and a deep page costs one page. `PositionRequest` stays for
  a list a tool reads whole on every page.

## v0.27.0 — 2026-11-03

- `pk-cli-mcp`: `hold_within(lock, wait)` is a server's turn lock with a bound on the wait,
  moved from schwab-cli and nelnet-cli, which carried the same one. Native only.
- `pk-cli-mcp`: `stop_note(bin)`, beside `restart_note`, is what `auth logout --forget` owes
  whoever ran it once it has removed the connector token: a running `<bin> mcp --http` keeps
  the token it started with, the environment variable is beyond the command, and a connector
  still in use needs a new token. On macOS it gives the `launchctl bootout` command.
- `pk-cli-secrets`: on Windows, `CredentialStore::set` stores a value over one credential's
  limit across several and `get` puts it back together, so a browser session's tokens no
  longer fail at the end of a sign-in. The limit is 2,560 bytes, which `keyring` fills as
  UTF-16, so 1,280 code units. A value that fits stays one plain item, so what an older
  build stored still reads. A failed write leaves the old value readable, a read that
  cannot put a value together is an error naming the item, and `delete` removes every part.
  macOS and Linux have no such limit, and there each call stays the one keychain operation
  it was. A new workflow runs this on the real Credential Manager, on any change to the crate.

## v0.26.0 — 2026-11-03

- `pk-cli-config`: `~` is `HOME`, then `USERPROFILE`, so a config resolves on Windows, where
  Claude Desktop starts a server with no `HOME`. It failed with "$HOME unset".
  An empty variable counts as unset.
- `pk-cli-selfupdate`: a release archive's binary may be `<binary>.exe`. Every Windows install
  failed with "the release archive did not contain" it.
- `pk-cli-mcp`: a position cursor. `PositionRequest`, beside `PageRequest`, takes every
  matching row paired with its `PositionKey` and an `Order`, sorts them, and returns a cursor
  holding the last row's position instead of a count of rows, so a row that arrives between
  pages cannot repeat one and a row that leaves cannot skip one. A `PositionKey` is a sort value
  and an id; the cursor holds the sort value encoded and a fingerprint of the id. A cursor from
  before a tool moved is honoured as its count, and `PageRequest` refuses a position cursor
  before anything is fetched.
- `pk-cli-utility`: `<prefix>_bills` and `<prefix>_payments` page by position, so every
  `utility/v1` CLI moves on its bump. Rows sharing a date now run in a fixed order of their
  own, the provider's within a day aside. `<prefix>_usage` stays by count of rows: a period's label can be
  a provider's cycle name, which says nothing about where it sorts.
- `pk-cli-core`: `CliError::because(Reason)` types why an error happened and
  `CliError::with_remedy` keeps what to do next apart from what went wrong, on any kind
  of error, so a caller answers by cause without reading the message: `reason()`,
  `remedy()`, `message()`, `base()`, `into_base()` and `is_auth()`. The exit code and slug
  are the wrapped error's. `Display` and `--json` print the remedy after the message,
  joined by an em dash. **A new variant, `CliError::Detailed`:** a `match` on `CliError`
  with no catch-all needs an arm for it, and a pattern such as `CliError::Auth(_)` does
  not see through it, so a CLI that types a cause moves its own patterns to `is_auth()`
  or `base()`. The shared crates' own errors stay plain.
- `pk-cli-mcp`: a remedy kept apart stays out of a tool's text, with nothing searched for
  in the message. An auth message with no remedy kept apart still has its closing remedy
  cut from the text, for messages not yet moved.
- `pk-cli-auth`: `with_reauth` and the one-time-code flow treat any exit-3 error as auth,
  typed or not. `pk-cli-drive`'s `is_stale_write_refusal` and `pk-cli-utility`'s masking
  of account ids look through a typed error too.

## v0.25.0 — 2026-11-03

- `pk-cli-mcp`: `SendDeadline` is DESIGN.md §1.9's "A late write sends nothing" in one
  place. A toolset starts it when a call begins and calls `check()` right before each
  send: at its limit or past it, on the monotonic or the wall clock, the answer is an
  error (exit 1) saying the command was not sent, to check the current state, and to call
  again only if the user still wants the change. `elapsed()` is for a write's later limits,
  such as when a read-back may last start. The clocks sit behind `Clock`, in the core, so
  the type builds for WebAssembly; `SystemClock`, the machine's own, is native only, since
  the real clocks panic on `wasm32-unknown-unknown`. `CALL_LIMIT` is the 120 s `--http`
  gives a call.
- `pk-cli-mcp`: feature `test-util` adds `conformance::ManualClock`, which a test moves by
  hand (`advance`, `sleep`, `set_wall_back`), so a deadline needs no real sleep to test.
- `example-cli`: its write checks a `SendDeadline`, for a CLI copying the shape.

## v0.24.0 — 2026-11-03

- `pk-cli-core`: `transport::require_secure_url` refuses a URL that is not `https`,
  except plain `http` to this machine, naming only the scheme and host. Call it where
  a URL or host comes from outside the binary and a credential goes with the request.
- `pk-cli-http`: `ApiArgs::secure_url` is `ApiArgs::url` with that check, for an `api`
  passthrough that sends a credential.
- `pk-cli-core`: feature `reqwest` adds two redirect policies. `transport::secure_redirects`
  keeps reqwest's limit of ten and errors on a redirect that leaves `https`.
  `transport::same_host_redirects` also errors on a redirect to another host or port,
  for a client that sends a provider's own auth header, which reqwest keeps on every hop.
- `pk-cli-core`: a `reqwest` failure's message names the origin, not the whole URL, since
  a path or query can carry an account id or a token. A redirect policy's reason is now
  in the message.
- `conformance.md`: the rules for these, and every workflow file sets `permissions:` at
  the top level.

## v0.23.0 — 2026-11-03

- `pk-cli-arcgis`: read-only queries against an ArcGIS REST layer, for CLIs over the
  public GIS services many US counties publish parcel data from. Written over `Transport`,
  so it also runs in a Worker. `Layer::rows` pages by the rows received, asks past a full
  page even without `exceededTransferLimit`, and requires a sort. An error in an HTTP 200
  body keeps its exit code on the first request, and is upstream on a later page. A body
  without `features`, a feature without `attributes` or a flag that is not a boolean
  fails instead of reading as no rows. `quote` makes a SQL string literal.

## v0.22.0 — 2026-11-03

- `pk-cli-mcp`: feature `http` exports `HTTP_TOKEN_ACCOUNT`, the keychain item
  `--new-token` writes, so a CLI's `auth logout --forget` can remove it by the writer's
  own name.
- `pk-cli-mcp`: a `CliError::Keychain` reads "the OS keychain could not be used". It said
  "could not be read", which was wrong for a tool that failed writing a renewed session.

## v0.21.0 — 2026-11-03

- `pk-cli-utility`: feature `mcp`, the `utility/v1` MCP tools written once.
  `UtilityTools` serves `<prefix>_balance`, `<prefix>_bills`, `<prefix>_payments`
  and `<prefix>_usage` over a `UtilitySource` a CLI writes from its existing reads.
  The tools are read-only, take `account` by number or address (only the number when
  the login lists no addresses), filter by `since`/`until`, page with cursors, and
  answer concisely by default. A provider without payments, usage or several accounts
  drops the tool or argument with `without_payments`, `without_usage` or
  `single_account`. Concise results name an account by address, or by the last four
  characters of its number when it has none, and send full numbers only under
  `detailed`. The exception is a listed account whose name does not single it out,
  which can only be asked for by number. The feature uses
  `pk-cli-mcp`'s core only, and `make wasm-check` holds it to
  `wasm32-unknown-unknown`.
- `pk-cli-mcp`: `Server::sign_in_command` names a sign-in other than `<bin> auth login`
  for the instructions and every auth error; `Server::hosted` replaces it. A
  `CliError::Auth` converted to a `ToolError` loses the remedy its message closes on
  for a terminal, so one error names one command.

## v0.20.0 — 2026-11-03

- `pk-cli-browser`: `Confirm::Undecided { reason, retry_after }` and
  `Confirm::undecided(reason)`, for a confirm hook's read that could not decide (a
  429, a 5xx, no answer, an edge block's page). The crate keeps the tab and the jar
  and asks again after a backoff of 6 s, doubling to 60 s, or longer if the
  provider's `Retry-After` asks, up to five minutes, with one last ask at the
  deadline. The first
  such answer prints one status line. A wait that runs out with every pending
  capture undecided is `BrowserError::Undecided`, exit 5, rather than `TimedOut`,
  exit 3, because signing in again fixes nothing.
- `pk-cli-auth`: `RefreshLock` unlocks when released rather than relying on the
  close. A process being spawned on another thread holds a copy of the descriptor
  until it execs, so the next holder could find the lock taken. This also failed
  about 1 test run in 25.
- `pk-cli-core`: `HttpResponse::inconclusive(now)` names an answer that says nothing
  about the session (a 429, a 5xx, a 403 with an HTML page), and
  `parse_retry_after(value, now)` reads `Retry-After` in seconds or as an IMF-fixdate.
  `pk-cli-http`: `inconclusive(&response)` and `retry_after(&headers)` do the same for
  a `reqwest` response.
- `pk-cli-auth`: `AuthLogin`, the `auth-login/v1` result, and an optional
  `AuthStatus::verified` for a login that answers with `auth-status/v1`.
- `DESIGN.md` §2.2 and `conformance.md` state what a window capture does when its
  verifying read cannot decide. A refusal stores nothing. A value that can only be
  this sign-in's stores with a warning and exit 0. A value that could predate the
  sign-in answers `Confirm::Undecided`. A 2xx alone is not acceptance. §1.4 defines
  `auth-login/v1` for a CLI with `auth login --browser`, which always carries
  `verified`.

## v0.19.0 — 2026-11-03

- `pk-cli-browser`: `Launch::clear_site_storage(bool)`, default off, for a CLI
  whose provider keeps tokens in site storage. A kept profile retains that
  storage, so on the next launch the site's own script can present a retired
  refresh token, which reuse detection answers by revoking the whole token
  family, a capture can read a stale bundle, and the token sits unencrypted on
  disk between runs. With the option on, a kept profile keeps its cookies and
  never `Default/Local Storage`, `Session Storage`, `IndexedDB`, `WebStorage`,
  `Service Worker`, `File System` or `databases`. They are removed once the run
  lock is held and no Chrome is running there, before Chrome starts (a failure
  is `BrowserError::Profile` naming the path, and no Chrome starts), and again,
  best effort, once the `Browser` guard has stopped Chrome. A crash or a second
  Ctrl-C skips the second removal, as does a Chrome still running in the profile
  once the spawned process has ended, with a warning; the next launch's removal
  covers each. A symlink is
  removed as a link and its target never touched; a `Default` that is a symlink
  refuses the launch. No effect on a scratch profile.
- `pk-cli-browser`: `profile_exists(bin)` and `named_profile_exists(bin, name)`
  say whether a kept profile exists, for `auth status`. They answer and refuse
  as `forget_profile` and `forget_named_profile` do, take no lock and create
  nothing. `test-util` adds `profile_exists_in` and `named_profile_exists_in`.
- `pk-cli-browser`: `BrowserArgs` refuses `--fresh-profile` without `--browser`
  (exit 2) when the CLI marks `browser` as conflicting with another argument.
  Clap counts a `requires` as satisfied when the required argument conflicts with
  one given, so `--fresh-profile --stdin` parsed and the flag was ignored. A CLI
  needs no change beyond the new tag; `BrowserArgs` is the same flags, argument
  ids and group, and implements `clap::Args` and `FromArgMatches` by hand.
- `pk-cli-browser`: a kept profile that belongs to another user is refused with
  a message that says so, without printing uid numbers.
- `pk-cli-browser`: dropping a kept profile unlocks its run lock explicitly. On
  a close alone, the lock lasted as long as a copy of the descriptor in a process
  another thread was spawning, which refused the next sign-in as `ProfileInUse`.
- `pk-cli-browser`: dropping the `Browser` guard on a kept profile asks Chrome to
  quit over its debug port (`Browser.close`) and waits up to 5 s for it to exit,
  so a persistent cookie the provider set just before the close is on disk for
  the next launch. SIGTERM lost it in most runs. A dead connection or a refusal
  goes straight to SIGTERM, and a Chrome still running at 5 s gets it then, so a
  stuck Chrome holds a CLI for up to 11 s, up from 6 s. A normal drop takes about
  80 ms, up from about 55 ms. A second Ctrl-C stays immediate, and a scratch
  profile is stopped as before. Measured in headless Chrome 156 only: a visible
  window is unverified (DESIGN.md §2.2).
- `pk-cli-auth`: `AuthStatus` gains an optional `browser_profile`, left off the
  wire when unset, within `auth-status/v1`. `AuthStatus` is `#[non_exhaustive]`,
  so it must be built with `AuthStatus::new` or `not_required`: a struct literal,
  or a pattern without `..`, no longer compiles. The JSON shape does not change.
- `example-cli`: `auth status` reports the kept profile through a seam its tests
  fill with `profile_exists_in`, and `auth login --browser` turns on
  `clear_site_storage`, since its demo portal keeps tokens in `localStorage`.
- `DESIGN.md` §1.4, §1.7, §2.2, `conformance.md`, `README.md`: these calls, and
  when a CLI turns the option on.

## v0.18.0 — 2026-11-03

- `pk-cli-auth`: `RefreshLock` covers a person around a login's and a logout's
  keychain write. `before_signin` checks the lock before the browser opens or a
  secret is read, so a stuck or unusable lock fails while nothing is lost.
  `store_signin` is the write: it waits four times as long as a renewal, and its
  error says the sign-in worked and the session was not stored.
  `forget_for_binary` and `forget` are a logout's delete, which runs with or
  without the lock. If another process holds it, the delete runs at once and again
  when the lock frees; past the wait, or with no home directory to find the lock
  in, it exits 5 saying to run it again. Past an unusable lock it warns on stderr.
  `try_hold` runs its closure only if the lock is free right now, for a caller
  that does something different when it is not first. `hold` is unchanged in
  behaviour, and its contention text is the same.
- `pk-cli-mcp`: `restart_note` also says a Claude Desktop extension runs its own
  copy, so the new release's `.mcpb` has to be installed.
- `DESIGN.md` §1.7 and `conformance.md`: these calls, and the lock only excluding
  copies that take it, so `SECURITY.md` says which copies must be on a release
  with it.

## v0.17.0 — 2026-11-03

- `pk-cli-auth`: `refresh_lock::RefreshLock`, for a provider that rotates
  refresh tokens. All of a CLI's processes share one keychain item, so an
  in-process mutex does not stop `<bin> mcp --http` and a terminal command
  presenting the same token, and a provider may revoke the session for it.
  `renew` reads the stored session under an exclusive advisory lock, asks the
  caller's `due` whether it still needs renewing, and only then posts the
  grant; `hold` wraps a login's or logout's keychain write. The lock is an
  empty file, `~/.config/<bin>/token-refresh.lock`, whatever `--config` or
  `XDG_CONFIG_HOME` say. The wait is bounded (75 s, then exit 5 naming the
  lock). The crate now needs Rust 1.89 (`File::try_lock`).
- `pk-cli-selfupdate`: `Updater::run_noting` prints a note after an install.
  `run` is unchanged.
- `pk-cli-mcp`: `<bin> mcp --http`'s start line names the version, and
  `restart_note(bin)` is the note for `run_noting`: a running server keeps the
  old code after `self-update`, with the `launchctl kickstart -k` line on macOS.
  `example-cli` uses both; the connector's README has the step.
- `conformance.md`: renewals under the lock; for a home module, the restart
  note and what its `SECURITY.md` must say about the token, the Worker's copy,
  what crosses Cloudflare, and revoking.
- `DESIGN.md`: the `--no-color` row says how `NO_COLOR` is read.

## v0.16.0 — 2026-11-03

Behaviour change in `pk-cli-browser`: a sign-in now runs in a profile each
CLI keeps, where it used to run in a scratch profile deleted after every
sign-in. Additive API; no shape or exit code changes.

- **`pk-cli-browser`: a kept, owner-only Chrome profile per CLI**
  (DESIGN.md §1.7, §2.2). `Launch::spawn` runs Chrome in
  `<data dir>/piekstra.<bin>/browser-profile`
  (`~/Library/Application Support/piekstra.<bin>/browser-profile` on macOS,
  `$XDG_DATA_HOME` or `~/.local/share` elsewhere) and leaves it in place
  when the window closes; Chrome is still stopped on drop. The provider's
  own cookies (its remembered device, its single-sign-on session, a bot
  check's clearance) carry over, so a CLI's second and later
  `auth login --browser` often finish with no password, code or bot check:
  the window opens, the app loads signed in, the capture is read and the
  window closes. The trade, stated in the docs: a profile kept on disk for
  far fewer sign-ins. Chrome encrypts its cookies at rest (on macOS with
  the "Chrome Safe Storage" keychain key) but not a site's `localStorage`.
  - **macOS and Linux.** Elsewhere every sign-in uses a scratch profile,
    with a one-line note on stderr.
  - **Owner-only.** Created `0700` with any missing parents; a launch is
    refused when the profile is a symlink, is not the current user's or is
    not `0700`.
  - **One sign-in at a time.** A sign-in holds an advisory lock on
    `pk-cli-browser.lock` in the profile (released by the kernel if the
    process dies), so a second is refused before anything launches; a
    Chrome still running in the profile (its `SingletonLock` naming a live
    pid whose program is a Chrome) refuses the launch too, and the message
    names the lock to remove by hand if no Chrome is open there. A program
    is a Chrome when the profile's record names it or its name is in the
    Chromium family: each sign-in records in `pk-cli-browser.lock` the
    program it spawns and, once Chrome is up, the program Chrome runs as,
    so a browser picked with `Launch::chrome` or `<PREFIX>_CHROME` (or
    started by a wrapper script) is known to a later launch or logout. A lock
    whose pid is gone, or now runs another program (a pid reused after a
    reboot), is stale: it, the other singleton links and the old
    `DevToolsActivePort` are removed before Chrome starts.
  - **`Launch::fresh_profile(bool)`** opts back into the scratch profile
    for one run (created `0700` in the temp dir, removed on drop), leaving
    the kept one alone. **`BrowserArgs` gains `--fresh-profile`**
    (`fresh_profile`), which requires `--browser`.
  - **`forget_profile(bin) -> Result<bool, BrowserError>`** removes the
    kept profile (`true` when there was one), for `auth logout`. It removes
    the profile directory only and refuses while a sign-in or a Chrome is
    using it, or when the path is a symlink or another user's.
  - **Several accounts:** `Launch::profile_name(name)` keeps a separate
    `browser-profile-<name>` per account at the provider, and
    `forget_named_profile(bin, name)` removes it, so one account's sign-in
    never opens signed in as another. Names are 1 to 64 ASCII letters,
    digits, `-` or `_`, checked and never rewritten; uppercase is written as
    `+` and its lowercase in the directory name, so names that differ only
    in case keep their own profiles on a case-folding filesystem.
  - **`BrowserError::Profile`** (exit 1): the kept profile needs repair (not
    a private directory of the user's, or it cannot be located, created or
    removed). **`BrowserError::ProfileInUse`** (exit 1): another sign-in or
    a running Chrome has it. The enum is `#[non_exhaustive]`, so both are
    additive.
  - **`test-util`** gains `Launch::profile_root(root)`,
    `forget_profile_in(root, bin)` and `forget_named_profile_in(root, bin,
    name)`, so a CLI's logout tests run against a temp dir and never remove
    the owner's real profile.
  - A second Ctrl-C still kills Chrome and exits 130; it removes a scratch
    profile, never the kept one.
- `example-cli`: `auth login --browser --fresh-profile` is passed to
  `Launch::fresh_profile`, and `auth logout` calls `forget_profile` through
  a seam its test fills with `forget_profile_in`.
- `connector/` 0.2.0: every module is optional. A module is on when any of
  its secrets is set (not empty, not `none`); the Deploy form offers each
  module's secrets pre-filled with `none`, and a deployer who fills in only
  Coinbase's gets only Coinbase's tools. With nothing set up, the
  instructions say so.
- `connector/`: alpaca-cli's `alpaca_portfolio` and `alpaca_activities`, from
  its v0.3.0 module (`ALP_API_KEY_ID`, `ALP_API_SECRET_KEY`, optional
  `ALP_ENV`), with a localhost Alpaca mock that checks the key headers and
  pages the activity feed.
- `connector/`: home modules. A portal CLI running `<bin> mcp --http` on the
  owner's computer is reached through a Workers VPC service binding
  (`HOME_<NAME>`) to the owner's Cloudflare Tunnel, or a tunnel hostname
  behind an Access service token (`HOME_<NAME>_URL`), with the bearer token
  in `HOME_<NAME>_TOKEN`; it serves the tools named `<name>_…`. The tool
  list is kept in memory and KV, so the tools stay listed while the computer
  sleeps, and a call pings first, so a sleeping computer answers `offline:`
  at once. README: the owner's steps (tunnel, VPC service, launchd agent,
  token) and the home path's threat model.
- `make connector-check` builds example-cli and runs the e2e with it as a
  home module behind a local stand-in for the VPC binding, stops it to check
  the offline answer, and restarts the Worker with each module turned off.

## v0.15.1 — 2026-11-02

- `pk-cli-core`: `NO_COLOR` follows no-color.org — any non-empty value
  disables color. `CommonArgs` read it through clap's `env`, which parses a
  boolean, so the conventional `NO_COLOR=1` failed every command with a
  usage error (exit 2). It is now the `--no-color` flag's default.
  `example-cli`'s `tests/no_color.rs` runs the binary under each value.
- `pk-cli-auth`: `GroMailbox::credential_ref` passes the ref to `gro` as
  `<SERVICE>_CREDENTIAL_REF` in the child's environment
  (`GOOGLE_READONLY_CREDENTIAL_REF` for `google-readonly/<profile>`), which
  gro 1.x and 2.x both read. It passed `--ref`, which gro 2.x rejects, so a
  named mailbox profile failed every look. The ref must now be
  `<service>/<profile>`.
- `pk-cli-auth`: the code extractor treats "one-time" as introducing a code,
  so an email reading "your one-time password is: 123456" yields its code
  even when it carries other code-length numbers.

## v0.15.0 — 2026-11-02

- **`pk-cli-mcp` feature `http`** (includes `stdio`): `<bin> mcp --http
  --port <PORT>` serves the CLI's tools over stateless Streamable HTTP
  (rmcp's service on a hyper HTTP/1.1 listener, JSON answers, no sessions)
  for the connector's "home" modules, which reach a portal CLI on the
  user's own computer through their Cloudflare Tunnel. It binds 127.0.0.1
  only; refuses to start without a bearer token (32 or more visible ASCII
  characters, from `<BIN>_MCP_TOKEN` or the keychain item `mcp-http-token`
  under `piekstra.<bin>`); checks the token in constant time, `Host`
  (127.0.0.1 or localhost, its own port if one is named) and refuses any
  request with an `Origin`; answers only `POST /mcp`, with no CORS headers;
  serves only read-only tools unless `--allow-writes`; and answers a call
  still running after 120 s with an error (a read may be retried; a
  write's outcome is reported as unknown, to be checked before any retry).
  `<bin> mcp --new-token` saves 256 random bits as the token, reads them
  back, and prints them once for the Worker's secret; it will not replace
  a saved token without `--overwrite`. A CLI turns the feature on;
  `McpArgs` and `run` carry the rest. `example-cli` serves it, and
  `tests/mcp_http.rs` drives the binary over HTTP through every refusal.
- `pk-cli-secrets`: `SecretSpec::remedy` names how to store a secret again,
  for the error when its keychain item is empty (default `auth login
  --overwrite`, right for a sign-in credential; `mcp --http`'s token names
  `mcp --new-token --overwrite`).
- `pk-cli-mcp`: `McpArgs` is `#[non_exhaustive]`, so its shape no longer
  depends on a feature: build it with clap or `McpArgs::default()`, not a
  struct literal. (Breaking for a struct literal; no family CLI uses one.)
- `connector/`: the deploy-your-own Cloudflare Worker that serves
  official-API CLIs' MCP tools to Claude on the web and mobile, replacing
  the spike in #36. Each user deploys it into their own Cloudflare account
  with the Deploy to Cloudflare button; their provider keys are the Worker's
  secrets. It pins each CLI's released module by URL and SHA-256
  (`modules.json`) and its build fetches and verifies them; no binary is
  committed. Only the owner's passphrase (20 characters or more; ten wrong
  tries an hour lock the page) connects a client, over OAuth with dynamic
  registration and PKCE, and authorization codes go only to Claude's
  callback, loopback, or `EXTRA_REDIRECT_URIS`. Each grant records which
  passphrase approved it, so changing the passphrase ends every connection;
  `/revoke` disconnects every client without changing it. Serves coinbase-cli's two tools from its v0.3.0 module. README:
  walkthrough and threat model.
- `make connector-check` and CI's `connector` job: the host copy matches
  `js/pk-host.ts`, typecheck, unit tests, and the OAuth and MCP flow end to
  end under `wrangler dev --local` against a JWT-checking mock, including a
  passphrase change.

## v0.14.0 — 2026-11-02

Additive: new modules, a new feature and a new example crate. One move:
`block_on` now lives in `pk-cli-core` (`pk_cli_core::block_on`);
`pk_cli_mcp::block_on` (feature `test-util`) re-exports it, so existing
callers are unchanged.

- **`pk-cli-core::transport`** — the seam a provider client is written
  against so the same client runs in the terminal binary and in the
  deploy-your-own Worker: `HttpRequest` (builder; `query` percent-encodes
  everything but RFC 3986's unreserved characters; `user_agent(bin,
  version)` for the family's `User-Agent`; `origin()`, without userinfo),
  `HttpResponse` (status, headers shaped as `fetch` gives them, and body
  text; `new`, `header_value`),
  both `#[non_exhaustive]` with a `Debug` that shows no header value, query
  or body; the async `Transport` trait with no `Send` bound and one contract
  for every implementation: no redirects followed (a 3xx comes back with its
  `Location`), no state or default headers between sends, and a request
  with no HTTP answer is
  `CliError::Upstream` naming the origin only; and `PlatformSigner`
  (`sign_es256`: ECDSA P-256 / SHA-256 by the platform's own crypto, `None`
  where it has none), a separate trait so a wrapper around a transport
  cannot drop it unnoticed. Both implemented for `&T`. Builds for
  `wasm32-unknown-unknown`. `pk_cli_core::block_on` drives a blocking
  transport's futures, which finish on their first poll.
- **`pk-cli-http::BlockingTransport`** — the family's blocking `reqwest`
  client behind `Transport` and `PlatformSigner` (always `None`). `new()`
  keeps the transport contract (no redirects, cookie store or default
  headers; a 60 s timeout); `with_client` takes a client that must do the
  same. Repeated response headers are joined as `fetch` joins them.
- **`pk-cli-mcp` feature `wasm`** (no dependencies) — a `Toolset` as a
  self-contained WebAssembly module for the deploy-your-own Worker
  (DESIGN.md §1.9 path B, §2.3):
  - `export_wasm!(factory)` exports ABI version 1, documented in
    `src/wasm/mod.rs`. A module imports only five `pk_host` functions
    (`now_ms`, `random`, `fetch`, `sign_es256`, `log`) and exports
    `pk_describe` (serverInfo, instructions, tools) and
    `pk_call`/`pk_poll`/`pk_complete`/`pk_drop`, which run a `tools/call` as
    a task the host polls while it settles the operations the task started,
    with several calls in flight at once. No `wasm-bindgen`: a module is one
    `.wasm` with no JavaScript glue, so a release ships one file pinned by
    its SHA-256, and one host serves every module.
  - The factory builds the toolset from the host's per-call config JSON;
    every instruction and auth remedy the module sends has the Worker's
    wording (`Server::hosted`: the credentials are Worker secrets).
  - `HostTransport`: the host's `fetch` (redirects never followed; the
    response headers come back framed ahead of the body) behind
    `Transport`, and its WebCrypto ES256 behind `PlatformSigner`, `None`
    where the host has no WebCrypto ECDSA. `fill_random` and `now_ms` replace
    `getrandom` and `SystemTime`, which do not work on
    `wasm32-unknown-unknown` without `wasm-bindgen`. `log` writes to the
    Worker's logs; a panic is logged before the module traps.
  - `js/pk-host.ts`, the reference host: checks a module's imports, exports
    and ABI version, runs calls concurrently, caches imported keys per
    isolate, and replaces an instance that traps with a fresh one. Plain
    TypeScript that Node 22.18+ runs and wrangler bundles as is.
  - With `test-util`, `wasm::testing::{call, describe}` run a Worker
    toolset natively through the same ABI functions, the test answering
    each `fetch` and signature.
- `pk-cli-core`: `CliError` is `Clone`, `PartialEq` and `Eq`, so a
  provider client that failed to build can hand every call the same error.
- `pk-cli-mcp`: `impl Toolset for &T`.
- **`pk-cli-mcp-wasm-demo`** (new, not published): a toolset exported as a
  module. `make wasm-host-check` builds it for wasm32 the way a CLI's
  release does and runs `js/pk-host.test.ts` over it in Node: fetch,
  WebCrypto signatures verified against the public key, concurrent
  operations and calls, the clock and random source, a panic survived, and
  the error kinds.
- `make wasm-check` also lints `pk-cli-core` and `pk-cli-mcp --features
  wasm` for wasm32; `make mcp-check` lints the `wasm` feature natively; CI
  sets up Node 24 and runs `make wasm-host-check`.

## v0.12.0 — 2026-11-02

Additive: a new crate and an `example-cli mcp` subcommand; no existing
crate's API or behaviour changes.

- **`pk-cli-mcp`** (new crate; DESIGN.md §1.9 "MCP profile", §2.3) — MCP
  tools over a CLI's own commands, so anyone can connect Claude to their own
  account through the open-source CLI with no shared hosted service.
  - **Core, default features, builds for `wasm32-unknown-unknown`** (no
    Tokio, keyring, processes or blocking I/O), so the same toolset runs in a
    deploy-your-own Cloudflare Worker. `ToolDef` (`read`/`write`
    constructors that set `title` and every annotation explicitly; `write`
    adds `_meta` `anthropic/requiresUserInteraction: true`; input and
    output JSON Schemas from `schemars` derives, compacted: subschemas
    inlined, `$schema`, Rust integer formats and `null` alternatives
    dropped, descriptions flattened, output schemas without descriptions);
    `ToolOutput`/`CallToolResult` (structured JSON plus the same JSON as
    compact text; errors as `isError` text with no `structuredContent`);
    the `Toolset` trait (`async fn call` with no `Send` bound, tools in a
    stable order); `shape`: `ListArgs` (`limit` 25 by default and at most
    200, opaque `cursor`, `response_format` concise/detailed), `PageRequest`
    (cursors bound to the query's filters; a page that would pass the
    32,000-character budget stops early with `truncated` and a `hint` naming the
    cursor and the tool's narrowing arguments) and the `Page` envelope;
    `ToolError` (the family exit codes as actionable text: an auth error
    names `<bin> auth login` to run in a terminal; `From<CliError>`);
    `instructions` (the standard server instructions, including that
    third-party free text is data, never instructions); dispatch that
    refuses a misspelled argument, maps an unknown tool to JSON-RPC
    `-32602` and replaces a result over 64,000 characters with an error.
    Sizes count characters, as the hosts' caps do. Output schemas follow
    serde's serialize contract (a plain `Option` is required and nullable,
    a `skip_serializing_if` field optional); input schemas must be flat
    objects. The `Toolset` docs state what a `call` future may depend on
    (no Tokio reactor natively) and the per-target provider seam a toolset
    meant for a Worker awaits. `Server::hosted(note,
    sign_in_remedy)` lets a non-local host replace the instructions'
    and auth errors' local wording (credentials on the user's machine,
    `<bin> auth login` in a terminal).
  - **The WASM boundary is MCP-shaped JSON**: `tools_list_json`,
    `call_tool_json`, `Server::server_info_json` and `instructions` give a
    host the `tools/list` result, the `CallToolResult` object and the
    server identity to pass through; the crate docs hold the contract.
  - **`stdio` feature**: `McpArgs` (with `--list-tools`) and `run`, the
    `<bin> mcp` subcommand on rmcp 3.8 over stdin/stdout, each call on
    Tokio's blocking pool outside any Tokio context, so blocking provider
    code runs unchanged.
  - **`test-util` feature**: `conformance::assert_conforms` and
    `conformance::assert_fits`, the checks every CLI's tests run (names,
    titles, all four hints, writes needing user interaction, three-sentence
    descriptions, a flat input object with described arguments, output
    schemas, definitions under
    8,000 characters, stable order, results under the budget and matching
    their output schema with no undeclared field), plus `call` and
    `block_on`.
  - Needs Rust 1.88.
- `example-cli mcp`: `example_devices` (a paged, filterable read) and
  `example_device_rename` (a write), conformance-checked, and driven over
  stdio by `tests/mcp_stdio.rs`.
- `make mcp-check` (the crate feature by feature) and `make wasm-check` (the
  core for `wasm32-unknown-unknown`) join `make verify` and CI; the
  `security` job runs `cargo deny check` against a new `deny.toml` (the
  family's license and source lists).

## v0.11.0 — 2026-10-30

Additive: without the new feature nothing changes, in the API or in
behaviour.

- **`pk-cli-browser`: a `test-util` feature, so a CLI's unit tests can
  build what a capture hands over** (DESIGN.md §2.2). Only the crate could
  construct `Captured`, `JarCookie`, `CapturedRequest` and `LoggedRequest`,
  so a CLI could not run its confirm hook, or its mapping of a capture onto
  its session, on real values. With the feature on, for a CLI's
  `[dev-dependencies]` only (`pk-cli-browser = { …, features =
  ["test-util"] }`, the same tag as the dependency):
  - `Captured::for_test(label, host)` starts a `CapturedBuilder` whose steps
    `value`, `cookie`, `jar`, `request`, `request_log` and `user_agent` set
    what each getter answers (a later step replaces an earlier one; `cookie`
    adds one by name), ended by `build()`. `cookie_header()` is built from
    the jar as for a read one.
  - `JarCookie::for_test(name, value, domain, host_only, path)`,
    `CapturedRequest::for_test(method, url, headers)` and
    `LoggedRequest::for_test(method, host, path, kind, status, mime)` build
    the parts.
  - Values go in as plain strings and come back as `Secret`s, normalized as
    read ones are: the method uppercased, hosts and a cookie domain
    lowercased (its leading dot dropped), header names lowercased and
    sorted, the query and fragment cut. An input no capture could hand over
    (a host that is not a host name, a watched request off `https` or off
    the default port, a logged path without its leading `/`) panics.
- `example-cli`'s confirm hook is a named function, and its unit tests run
  it on a built `Captured` through the feature as a dev-dependency.
- `make test-util-check` (in `make verify` and CI) lints and tests
  `pk-cli-browser` with the feature off and on, on the crate alone, since
  the workspace runs build it with the feature on for example-cli's tests.

## v0.10.0 — 2026-10-30

Additive: every v0.9.0 call compiles and behaves as before; a capture that
asks for none of the new reads makes the same DevTools calls it did.

- **`pk-cli-browser`: the reads `wfr`, `sfi` and `carta` need to drop their
  embedded Chrome capture** (DESIGN.md §2.2).
  - **The whole jar.** `Capture::cookie_jar(domain)` reads every cookie the
    browser would send to `domain` or a host under it (host-only and domain
    cookies on those hosts, a domain cookie on a parent, partitioned cookies
    only in their own first-party site), `HttpOnly` included and at every
    path, matched label for label so `notexample.com` and
    `example.com.evil.example` never count. The domain must be one the
    capture's hosts are on; it may be wider than them, so the login host's
    cookies are read without its page being touched. The capture waits for
    a non-empty jar. `Captured::jar()` hands over each `JarCookie` (name,
    `Secret` value, domain, host-only, path) and `Captured::cookie_header()`
    one `Cookie` header value, longer paths first. A timeout names the
    jar's cookie names, never their values.
  - **The CLI's check before the tab closes.** `Capture::confirm(hook)`
    runs the CLI's own provider read on each poll once everything else is
    ready, before any tab is closed, and acts on its `Confirm`: `NotYet(reason)`
    leaves the tab open and asks again next poll (the timeout names the last
    reason), `Ready` closes the tab and hands the capture over, `Fail(err)`
    ends the wait as `BrowserError::Handler(err)`, after any capture already
    read in that poll is handed over. It works in `wait`, `wait_each` and
    `capture`. The crate only calls the hook; it sends no request itself.
  - **Watching requests.** `Capture::request(url)` waits for the first
    request the capture's pages make to an `https` URL on its hosts (that
    path or one under it, any query) and hands over its method, its URL
    without the query and the headers the page set, values as `Secret`s
    (`Captured::request()`, `CapturedRequest`).
    `Capture::optional_request(url, within)` holds the tab open at most
    `within` for it once the rest is ready, then goes on without it.
    `Capture::request_log(domain, during)` logs each page load, XHR and
    fetch to `domain` once per method, host and path, with the first
    response's status and content type and no header, body or query
    (`Captured::request_log()`, `LoggedRequest`, `RequestKind`), holding the
    tab open `during` once the rest is ready. Watching enables `Network` in
    the capture's own pages only, never a login host's, from a separate
    connection that stays open between polls, detaches from a page that
    leaves those hosts and asks for no request bodies; only requests a
    document on the capture's hosts made count. A window and the confirm
    hook come before the read, so the session handed over is the one read
    in the poll that closes the tab; a capture still in its window at the
    timeout is read once more rather than lost.
  - **The user agent.** `Capture::with_user_agent()` reads the browser's
    `User-Agent` (`Browser.getVersion`, browser-level) into
    `Captured::user_agent()`, for a session bound to the browser that
    earned it.
  - Status lines name a hold (`Example: keeping the tab open up to 25
    seconds for the page to request www.example.com/bff/graphql before
    capturing the session.`); durations under a second read in
    milliseconds. `example-cli`'s browser capture shows a confirm hook.

## v0.9.0 — 2026-10-29

Additive: no existing function, default or `/v1` shape changes.

- **`pk-cli-browser`** (new crate; DESIGN.md §2.2) — `auth login --browser`
  for portals a CLI cannot sign in to by itself, the mechanism `sfi`, `wfr`
  and `carta` each embed and `m1f`, `rhd` and `nlnt` ask the owner to do by
  hand in DevTools. `Launch` starts Chrome
  (`<PREFIX>_CHROME`, else the standard macOS and Linux paths) with only a
  self-chosen debug port, a scratch profile and first-run suppression, and
  waits for `DevToolsActivePort`; the profile is `0700`, created exclusively
  under an unpredictable name, and the returned `Browser` guard stops Chrome
  (SIGTERM, then SIGKILL) and deletes the profile when dropped. A `Capture`
  names the hosts it may be read from (`HostRule::exact`, `HostRule::domain`:
  parsed `https` hosts on the default port, label for label, so confusable
  hosts, credentials in the URL and `http` pages never match) and what to
  read: an expression evaluated in those pages only (it must also report an
  allowed `location.hostname`), and/or cookies read from the browser's jar,
  `HttpOnly` included, chosen as the browser would send them.
  `Browser::wait` (one capture) and `Browser::wait_each` (several providers
  in one window, each handed over as it is read) close every page on a
  capture's hosts the moment it is read, so the web app cannot rotate the
  token it handed over. Values come back as `Secret`s; nothing is logged,
  put on argv or written to disk by the crate. A timeout (10 minutes by
  default) or a closed window is exit 3 naming what was seen; Ctrl-C (a
  process-wide handler, opt-out with `Launch::ctrl_c(false)` plus
  `pk_cli_browser::cancel()`) cancels with cleanup, and a second Ctrl-C
  force-quits. Every call returns a `#[non_exhaustive]` `BrowserError`
  (`Invalid`, `ChromeNotFound`, `Launch`, `Canceled`, `TimedOut`,
  `WindowClosed`, `Handler`), so a CLI can branch on the cause (fall back to
  its `--stdin` path when no Chrome is installed); `?` converts it into
  `CliError` with exit 3 for a timeout or a closed window and 1 otherwise.
  `Launch::spawn` and `Browser::wait_each` are public for the multi-provider
  window (one Chrome signing in to several providers, as a prototype capture
  for `m1f` and `rhd` does); no raw DevTools handle is exported.
  `BrowserArgs` is the flattenable `--browser` flag. The CDP client is
  blocking (tungstenite, no async runtime); tests run offline against an
  in-memory fake browser and a stand-in Chrome script. Needs Rust 1.85.
  `example-cli auth login --browser` shows the flag check and the capture;
  verifying the session and reporting `browser-session` are the real CLI's
  part (DESIGN.md §2.2).
- **`Money::grouped()`**: text display with thousands separators and the
  sign ahead of the symbol, `$1,234.56`, `-$1,234.56`, `1,234.56 EUR`.
  `Display` keeps its ungrouped `$1234.56` (and its `$-5.00` for
  negatives), so existing output and snapshots are unchanged; JSON is
  untouched (the wire amount stays a plain decimal string, SPEC §1.4).
  **`money::group_thousands(&str)`** groups a bare decimal string for
  amounts that are not a `Money`; anything that is not a plain decimal
  (`n/a`, `1e6`, an already-grouped `1,234`) comes back unchanged.
- **Local-date helpers in `pk-cli-core::dates`.** `today()` is UTC, so a
  CLI that stamps a record with it writes tomorrow's date every evening
  west of Greenwich. `today_local()` and `yesterday_local()` give the wall
  calendar's date; `civil_from_unix_local(secs)` converts a timestamp;
  `local_utc_offset(secs)` is the zone's offset at that instant (DST-aware,
  read through `localtime_r`, so it honors `TZ` and the system zone);
  `civil_from_unix_at_offset(secs, offset)` is the pure form for an offset
  that comes from data. Non-Unix targets have no offset source and fall
  back to UTC. `today()` is unchanged and now documents when to use which.
  Adds `libc` (Unix only; bindings, already in the workspace lockfile).
- **`pk-cli-auth::otp`** — the park-and-resume one-time-code login
  every code-login CLI carries its own copy of (a payroll CLI by email; `rpmfl`,
  `pmac`, `sfi`, `rhd`, `m1f` by text message), as one flow.
  `OtpLogin::login` requests a code through the CLI's `OtpTransport`, parks
  the in-flight session in a `ParkingSlot` *before* waiting on anything
  (`KeychainSlot` is one JSON item; a one-item-bundle CLI implements the
  trait over its bundle and checks it with `check_slot_contract`), then reads the code from the mailbox, prompts on a
  TTY, or ends with exit 3 naming `<bin> auth login --code <CODE>`. The resume
  redeems against the parked session, never a new one; a parked login older
  than 20 minutes is exit 3 blaming the wait, not the code. A refused code
  keeps the login parked for a retype, up to 3 refusals, then discards it; a
  provider outage neither counts nor discards. `CodeArgs` (`--code <CODE>`,
  `--code -` for stdin) validates before any keychain read (exit 2).
  `GroMailbox` reads the code through `gro` with nothing secret on its argv,
  only mail received after the request (`after:<unix>`), a bounded poll
  (9 looks, 10 s apart), a 30 s limit per call, and no second call after a
  failure, since `gro`'s keychain read can raise a macOS dialog per call. The
  stored `ParkedLogin` keeps the earlier field names (`rejected` is new and
  defaulted), so adopting it reads the item a CLI already parks. Adopting
  CLIs that exit 0 on "code sent" today change to exit 3.
- **1Password as a credential source in `pk-cli-secrets`** (DESIGN.md
  §1.7). `OpRef` is a validated `op://vault/item/[section/]field[?query]`
  reference that parses from a flag and (de)serializes as a config string.
  `OnePassword::read` resolves one with `op read --no-newline
  [--account <A>] <REF>`: the value comes back over a pipe into a `Secret`,
  never on argv, in logs or on disk; `op`'s stdin is closed; each read is one
  call killed at a timeout (60 s default) and never retried. Not signed in,
  an expired session, a dismissed approval or a timeout is exit 3 naming
  `op signin`; a missing vault, item or field (or an empty value) is exit 4
  naming the reference; another `op` failure is exit 5; no `op` is exit 1.
  `OpArgs` is a flattenable `--op <REF>` flag, read beside
  `SecretSourceArgs` with the new `SecretSourceArgs::read_with_op` (exactly
  one of `--stdin`, `--from-env`, `--op`); a value that is not a
  reference is rejected without being echoed, since it may be the secret
  itself. It is a separate struct, not a
  new `SecretSourceArgs`/`LoginArgs` field, so CLIs that build those by hand
  keep compiling. `SecretResolver` resolves a `SecretSpec` (keychain
  account, optional env var, optional reference) across env, keychain and
  1Password in a `SourceOrder`: default `env,keychain,op`, configurable from
  a `secret_sources` string; a missing source falls through, a failing one
  stops the walk, and an empty value from any source is an error (an empty
  keychain item is exit 3 naming it). The keychain side is the public
  `KeychainRead` trait (implemented for `CredentialStore`), so a CLI's tests
  can run its resolver over an in-memory store. `SourceKind`, `Resolved` and
  `OpArgs` are `#[non_exhaustive]`; build `OpArgs` with
  `OpArgs::reference`. `read_from_env` now reports a non-UTF-8 variable as
  such instead of "not set". `example-cli` shows `auth login --op`, `config set op_ref`
  / `secret_sources`, and a resolver read in `summary`. Tests use a fake
  `op` script; nothing calls a real `op`.
- **`pk-cli-drive`** (new crate; DESIGN.md §2.1) — state in the owner's
  Drive, extracted from tax-cli. `Backend` is one interface over a mounted
  folder (`Mount`), rclone straight through (`Remote`) or rclone behind the
  read cache (`Cached`): read/write small UTF-8 files, copy binary files in
  and out, move (with a no-clobber variant that refuses an occupied
  destination, exit 2), list recursively with sizes and modification times.
  `Remote` maps rclone's exit codes 3/4 to "missing" and everything else to
  exit 5, falls back to a sizes-only listing on an rclone older than 1.63,
  stages uploads in an exclusive owner-only temp file, and can be bounded
  (`with_budget`), pointed at another program (`program`, which `version()`
  uses too) and given the CLI's temp-name prefix (`temp_prefix`).
  `CachedRemote` is the stale-while-revalidate read cache: write-through,
  fresh/stale/expired tiers (900 s / 24 h defaults), a generation counter so
  a refresh never undoes a write, a refusal (exit 1,
  `is_stale_write_refusal`) when a write would derive from a stale copy that
  has since changed, fail-open on cache or remote errors, and a bounded
  detached background refresh (`SpawnRevalidator`, `background_revalidator`,
  `run_revalidation`) deduplicated by a per-entry marker. One `CachePolicy`
  carries every knob to the cache, the spawner and the child;
  `CachePolicy::from_env` reads `<BIN>_NO_CACHE` and
  `<BIN>_CACHE_{TTL,MAX_STALE,REVALIDATE_TIMEOUT,NO_REVALIDATE}`. The cache
  lives under `$XDG_CACHE_HOME/<bin>/`. `private_file::write` is the
  owner-only (0600) writer, exclusive or atomic-replace. The crate needs Rust
  1.89 (`File::lock`). Tests use an in-memory remote and a stub `rclone`
  script; nothing calls a real rclone. `example-cli` gains `state
  get|put|list|sync` and the `data_root` / `remote` config keys, and with
  them a 1.89 floor.
- **`make verify`**: the format check, clippy and tests as one local
  command. CI's `check` job now runs the same `Makefile` targets, so the gate
  has one definition.
- `Display for Money` and `output::scalar`'s money rendering now share one
  private renderer with `grouped()`. Output is byte-identical.
- **`scripts/self-view.sh`**: lets a builder see and drive the desktop app
  it is building, and nothing else. `launch` starts the app and records its
  PID and start time in a pidfile. `shot`, `bounds` and `drive` act only on
  a window owned by that process or a descendant, never one matched by name.
  They refuse when the pidfile is missing, the PID was recycled, the process
  exited, no window is tied to it, or the screen is locked. `drive` also
  refuses when another app's window covers the target point, and reports
  success only once the pointer reads back at the target. `web` renders a
  loopback dev server in a headless browser with a throwaway profile, and
  only when the port's listeners belong to the launched tree. `stop` ends
  the tree. Refusals use the family exit codes (3 permission, 4 nothing to
  act on, 5 environment; a safety refusal is the generic 1). The macOS effects are small Swift
  helpers in `scripts/lib/`, each behind a `SELF_VIEW_*` test seam, so the
  tests run on Linux; `make scripts-check` runs them with shellcheck, as
  part of `make verify` and CI, and the macOS CI job type-checks the
  helpers and holds the window lister to the line format the tests stub.

## v0.8.0 — 2026-09-10

Mechanisms proven this week in `google-home-cli` (and re-implemented by hand
in `govee-cli`, `tplink-cloud-cli` and `lofty-cli` before being lifted here),
plus the first documented-only domain profile. Additive: no existing API or
`/v1` shape changes.

- **`pk-cli-core::confirm`** — SPEC §1.3's mutation gate as functions.
  `require_confirmable(force, interactive, what)` is exit 6 when a mutation
  can neither prompt nor was forced; `confirm(force, prompt)` is the stderr
  `[y/N]` (a refusal is the same `ConfirmationRequired`); `gate(&CommonArgs,
  force, prompt)` is both in one call. The split exists for an ordering rule
  the module documents: decide *whether a prompt is possible* **before** any
  keychain or network work, and prompt with the resolved names after the
  cheap reads that produce them — so a driver that forgot `--force` gets its
  exit 6 without a macOS keychain prompt, a session mint, or a request.
- **`pk-cli-core::resolve::pick`** — the one reference ladder for
  `get <REF>` / `move <REF>`: exact name, exact id (case-insensitive),
  case-insensitive name, unique partial name, in that order. More than one
  hit at any tier — ids included — is `NotFound` naming the candidates; a
  silent first pick never happens (the copies this replaces disagreed
  exactly there, one of them the argument of a write). An empty query is a
  usage error rather than a substring that matches everything.
- **`pk-cli-core::output::{emit_list, emit_one, tagged}`** — `emit_list`
  emits the same `<record>-list/v1` envelope `Paged` does, for the many
  lists that are *not* a profile's and carry no paging (`devices list`,
  `rooms list`); text mode is a `columns`-projected pipe table with a stderr
  `(no <record>s)` when empty. `emit_one` is the single-resource counterpart
  (key/value block in text). `tagged(schema, payload)` is the value `emit`
  prints, exposed so the envelope is a value a CLI can write elsewhere.
- **`pk-cli-secrets`: one keychain item per credential set.**
  `CredentialStore::get_json<T>` / `set_json<T>` read and write a typed JSON
  item; an item that is present but unparseable is an **error naming the
  account**, never silently "absent" — one blob now carries the whole
  session, so a swallowed parse failure would read as an unexplained logout
  and the next `auth login` would overwrite whatever it held.
  `CredentialStore::migrate_from(&legacy, &[(old, new)])` moves items
  between services for the family-wide `piekstra.<bin>` rename: per pair,
  read old → write new → delete old (a failure midway leaves the legacy item
  for the next run), an existing destination wins and the legacy copy is
  still retired so the migration converges and is safe to call on every
  start; returns how many were copied. The hygiene fact behind the rule: on
  macOS every keychain item a freshly built binary reads is a permission
  prompt, so an eight-item session is eight prompts per rebuild. The item
  logic is written against a private seam and tested in memory; no test
  reads the OS keychain.
- **`smart-home/v1` profile, documented — `device-rooms/v1`** (DESIGN.md
  §1.8, PROFILES.md, conformance.md). The vendor CLIs' "every device with
  the room our app files it under" shape — `id`, `name`, `room`, `source`,
  optional `cloud` (false = the vendor cannot expose the device to an
  assistant) and `connectivity` — produced by `govee rooms devices` and
  `tplc groups devices`, consumed by `ghome audit --expect -` joining on `id`
  (punctuation/case-insensitive) then `name`. Meets the PROFILES.md bar
  (two producers, a real consumer, stable shape) but ships **without a
  crate**: the DTO only crosses a process boundary as JSON, so a Rust type
  would have no `use` sites — the "DTOs nobody consumes" failure. PROFILES.md
  gains a "Documented-only profiles" rule for exactly this case.
- **Spec and checklist additions** — SPEC §1.3: the confirmation decision
  comes before any keychain/network work, and a mutation's success comes
  from a **read-back**, never the write's status code (provider write
  responses are routinely empty or ahead of their read side). SPEC §1.7:
  one keychain item per credential set. Both are conformance.md checklist
  lines and AGENTS.md rules. conformance.md also gains `ghome` (conforms,
  v0.4.x / cli-common v0.7.0), moves govee-cli and tplink-cloud-cli to
  "migrating — spec-v1 PR open", and documents the family CI gate
  (ubuntu-latest fmt/clippy/test/smoke + targeted macOS smoke + a
  cargo-audit/gitleaks security job, matching google-home-cli).
- **`example-cli`** — a plain `devices` noun (`list`, `get <REF>`,
  `rename <REF> <NAME> [--force]`) demonstrating `emit_list`/`emit_one`,
  `resolve::pick`, and the two-step `confirm` gate in the order the spec
  requires.

## v0.7.0 — 2026-08-18

Partial-failure reporting for `documents download --all`. Additive on the wire:
`DownloadBatch::new` callers and JSON consumers are unchanged. (Rust-API caveat:
`DownloadBatch` gains a field, so any code that built it by struct literal must
add `skipped` or move to the constructor — none in-tree does.)

- **`pk_cli_documents::DownloadBatch` now carries `skipped`** — a
  `Vec<SkippedDocument>` of listed documents that a `--all` run couldn't produce
  a file for (e.g. the provider's archive has no PDF on record).
  `document-download-batch/v1` previously had **no** place to report this, so a
  partial batch reported only `count`/`bytes_total` and an adopter could
  silently under-report — "3 of 5 downloaded" was indistinguishable from
  "3 exist". Surfaced while adopting the profile in `loxahatchee-cli`, whose
  sibling `bills download --all` already reported skips; the profile now lets
  every adopter (including `tojfl`, which had the same gap) do the same.
  - New **`SkippedDocument`** — `id`, a human `reason`, and an optional
    machine-branchable **`code`** slug (`no_file` / `verify_failed` / `upstream`,
    omitted when unclassified) so a consumer can distinguish a benign permanent
    skip from a retryable one without matching on prose (mirrors
    `CliError`'s `code()`/message split, SPEC §1.4). `SkippedDocument::new(id,
    reason)` + a `with_code(code)` builder step.
  - **`DownloadBatch::new(dir, items).with_skipped(skips)`** — `with_skipped` is
    a consuming builder step (house `with_*` idiom), so `new` is unchanged and
    the next optional field won't force another constructor.
  - Both new fields are `#[serde(default, skip_serializing_if = …)]`, so a
    fully-successful batch serializes to the exact same shape as before and
    older payloads still deserialize. This additive-within-`/v1` change is now
    codified as a carve-out in `AGENTS.md`.

## v0.6.0 — 2026-08-13

Download verification and filename hygiene move to their correct home.
Additive: no existing API changes.

- **`pk_cli_documents::verify`** — mechanism extracted from `robinhood-cli`,
  where both pieces were paid for with live findings:
  - `verify_download(bytes, filetype)` / `verify_pdf(bytes)` — a download is
    not a document until it matches its **declared filetype**. `%PDF` magic
    for PDFs; for text types (`csv`, `html`, …), rejection of the failure
    shapes an expired pre-signed link actually serves (HTML login page, S3
    XML error, any JSON error object) plus a UTF-8 head check that tolerates a
    multi-byte character cut by the inspection window. Genesis: a brokerage's
    consolidated-1099 season ships a PDF *and* a CSV export, and an
    unconditional `%PDF` rule refused the CSV — correctly, which is what
    surfaced the provider's `filetype` field.
  - `fs_safe(s)` — reduce any provider-controlled string that reaches a
    filename (type, filetype, date, id) to path-inert characters. Three
    separate unsanitized sinks were found in one file during review; the rule
    is now "every component, one function".

## v0.5.0 — 2026-08-12

The `documents/v1` domain profile (SPEC §1.8), and the list primitives it
shares with `utility/v1` move to their correct home. Additive: existing
`pk_cli_utility::{Paged, RangeArgs}` imports keep compiling unchanged.

- **`pk-cli-documents`** (new crate) — the `documents/v1` profile: one spelling
  and one shape for "list the files a portal published, and download them",
  which every portal grew its own name for (`pmac documents list|download`,
  `fpl bills download -o`, `tojfl bills get -o`, `lrfl bill --save`, `wabhoa
  statements list` with no download at all). DTOs: `Document`
  (`document/v1` — `id`/`name` + optional `date`/`category`/`file`, and
  deliberately **no** financial fields; a statement's amount is `utility/v1`'s
  concern), `SavedDocument` (`document-download/v1`), `DownloadBatch`
  (`document-download-batch/v1`), `OpenedDocument` (`document-open/v1`), over
  `Paged<T>`. The shapes are promoted verbatim from what `pmac` already ships,
  so it is a rename-to-canonical, not a new invention. Commands are all reads
  (§1.3 confirmation does not apply). Consumer: the `organize-scans` archiver's
  per-CLI download-command table is designed to collapse to `<cli> documents
  list --json` + `<cli> documents download <id> -o <path>` once each CLI adopts
  the profile. That adoption is a **release-window migration, not part of this
  change** — the CLIs pin `cli-common` by tag, so they adopt after v0.5.0 tags;
  `example-cli` demonstrates the profile in-repo here. Sequencing and status
  tracked in issue #8 (PROFILES.md step 7 / bar condition 2).
- **`pk-cli-core::list`: `Paged<T>`, `RangeArgs`** — moved here from
  `pk-cli-utility`. They are profile-*agnostic* (a list is a list whatever the
  records), so a second profile would otherwise have duplicated them, and a
  non-utility CLI like `pmac` was already depending on `pk-cli-utility` purely
  to page a list — the smell PROFILES.md names ("a DTO generic to all CLIs
  belongs in `pk-cli-core`, not a profile"). `pk-cli-utility` re-exports both,
  so nothing downstream changes; new adopters use `pk_cli_core::{Paged,
  RangeArgs}` (or a profile crate's re-export).
- **`example-cli`** — demonstrates both profiles now: `documents list` emits
  `document-list/v1`, and `info` advertises `["utility/v1", "documents/v1"]`.

## v0.4.0 — 2026-08-10

Scraped-portal support. `wabhoa` (`piekstra/westernalliancebank-hoa-cli`, a
Western Alliance Bank HOA assessment portal) is the first family CLI whose
provider answers mostly in rendered HTML rather than JSON. Each addition was
written once privately and is generic enough that the next scraped portal
shouldn't rewrite it.

- **`pk-cli-scrape`** (new crate) — read values out of server-rendered pages
  without a DOM parser: `elements`, `attr`, `block_by_id`, `input_value`,
  `table_rows`, `blocks_with_class`, `cells`, `cells_with_class`,
  `strip_tags`, `decode_entities`. **No dependencies.** Every function is
  total — malformed markup yields `None` or an empty list, never a panic — so
  a provider redesign surfaces as an empty table rather than a crash. It is
  not a general-purpose parser and does not try to be: no selector engine, no
  document tree. *Which* IDs and class names to look for stays with the CLI
  that owns the provider; this crate only knows how to look.
- **`pk-cli-auth::reauth::with_reauth`** — recover from a lapsed session
  without making the user re-run the command: run an operation, and on
  `CliError::Auth` re-authenticate once through a caller-supplied closure and
  retry once. The rails are the point, and they are identical for every CLI:
  only `Auth` triggers recovery (upstream/not-found/usage errors are returned
  untouched), recovery runs **at most once** so a broken provider can't become
  a login storm, a failed login reports *its own* error rather than the stale
  "session expired", and a second failure surfaces as itself. A CLI that can't
  log in unattended — an interactive second factor, say — returns an error
  from the closure and keeps plain exit-3 behaviour. The operation may run
  twice, so this is for reads; the doc says so explicitly.
- **`pk-cli-core::dates`: `parse_dotnet`, `DOTNET_MIN`, `is_dotnet_min`,
  `parse_mm_slash_dd_yyyy`** — ASP.NET / ServiceStack `/Date(millis±hhmm)/`
  timestamps, and the inverse of `fmt_mm_slash_dd_yyyy` for reading dates back
  off a rendered page. The trailing offset is deliberately ignored: it
  re-expresses an instant the milliseconds already carry in UTC, so honouring
  it shifts evening timestamps back a day. `DateTime.MinValue` **parses**
  rather than vanishing — classifying it as "absent" is left to the caller,
  because providers layer their own placeholder dates (1900-01-01 is common)
  that only the caller knows about.
- **`pk-cli-core::output`: `emit`, `table_view`, `rows_of`** — §1.4's output
  contract as functions. These had been copy-pasted verbatim into each portal
  CLI. `emit` tags a DTO with `schema` and flattens an object payload
  *alongside* the tag (so consumers read `.payments`, not `.data.payments`),
  `table_view` projects columns with omit-don't-null, and `rows_of` reads an
  array field back out for the text renderer.

**Behaviour change:** `serde_json`'s `preserve_order` feature is now enabled in
this workspace, so JSON object keys and table columns follow **insertion
order** instead of being alphabetized. `table_view` exists to choose and order
columns, and `kv` renders DTO fields in the order the code builds them —
neither contract was real while ordering depended on whether each downstream
CLI happened to set the flag. Cargo features are additive, so this reaches
every consumer. Values, field names, and schema tags are unchanged; only
ordering is, which affects rendered text and JSON key order (JSON objects are
unordered by definition, so conforming consumers are unaffected).

## v0.3.0 — 2026-08-10

Bearer-token support. `cpmfl`
(`piekstra/campbell-property-management-hoa-cli`, a Vantaca HOA portal) is the
first family CLI whose session is a JWT rather than a cookie, and both
additions below came out of building it — each was written once privately and
is generic enough that the next token-auth CLI shouldn't rewrite it.

- **`pk-cli-auth::token`** — read the claims of a cached bearer token so a CLI
  can answer "is this session still usable?" without spending a request:
  `claims`, `numeric_claim`, `expiry`, `expires_at` (RFC 3339, ready for
  `auth-status/v1`'s existing but until-now unpopulated `expires_at` field),
  and `is_expired(token, now, skew)`. Verifies **nothing** — no signature,
  issuer, or audience check; a CLI is the bearer, not the validator, and the
  server stays the only authority. Accordingly, a token whose claims can't be
  read is reported as *not* expired, so an unfamiliar shape still reaches the
  server rather than locking a user out of a good session. The clock skew is a
  caller argument rather than a house rule; `DEFAULT_SKEW_SECS` (60) is offered
  as a starting point.
- **`pk-cli-core`: `Money::from_cents`** — build `Money` from minor units with
  integer arithmetic (no float touches the value). Providers that report an
  integer number of cents are common, and some mix scales across endpoints —
  the same transaction arriving as `25000` from one and `250.00` from another —
  where an open-coded `/100` is a silent 100× error waiting to happen.
- **`pk-cli-core::dates`: `fmt_rfc3339` and `civil_from_unix`** — a Unix
  timestamp as RFC 3339 UTC, reusing the existing Hinnant conversion so the
  family still needs no calendar crate. Correct for pre-epoch timestamps.

## v0.2.1 — 2026-07-30

- `pk-cli-selfupdate`: private-repo support. When `GITHUB_TOKEN` (then
  `GH_TOKEN`; first non-empty wins, no other source) is exported, the
  `releases/latest` lookup is sent with `Authorization: Bearer <token>` and
  assets are downloaded through the GitHub API asset endpoint
  (`/repos/{repo}/releases/assets/{id}` with `Accept:
  application/octet-stream`) instead of `browser_download_url`, which does
  not accept a bare token. With no token, behavior is unchanged (public
  repos unaffected). A 404 on `releases/latest` without a token now
  mentions that the repo may be private, in addition to "no releases yet".
  schwopts (`piekstra/schwab-options-cli`) is the first private family CLI
  to need this.

## v0.2.0 — 2026-07-19

Domain profiles (SPEC v1.1 §1.8): an optional second layer over the surface
spec — canonical spellings + shared DTOs per domain, declared via `info`.
`PROFILES.md` documents when a domain boundary earns a profile crate and how
to add one.

- **New crate `pk-cli-utility`** — the `utility/v1` profile for account-portal
  CLIs (fpl, tojfl, lrfl, xfin): `UtilitySummary` (`utility-summary/v1`,
  emitted by both `summary` and `balance`), `Statement`, `Payment`,
  `UsagePeriod`, `Transaction`, the `Paged<T>` list envelope
  (`<record>-list/v1`, records under `items`), and `RangeArgs`
  (`--limit`/`--since`/`--until` with ISO validation). Replaces the per-driver
  domain glue (utiman's `balance-fields`/`scale`/`items-path` manifest keys).
- `pk-cli-core`: `cli-info/v1` gains an optional `profiles` field
  (`CliInfo::with_profiles`) — additive; omitted when empty, so existing
  consumers are unaffected.
- `pk-cli-core`: the text renderer now displays `Money` objects as `$12.34`
  (or `12.34 EUR`) in key/value blocks and table cells instead of raw JSON.
- `example-cli`: demonstrates the profile (`summary`, `balance`,
  `bills list [--limit/--since/--until]`, profile declaration in `info`).
- `conformance.md`: family table updated from the 2026-07-19 audit (adds
  lofty + discord, drift notes for the utility four, pre-spec adoption notes);
  new profile-tracking table.

## v0.1.3 — 2026-07-11

- `pk-cli-selfupdate`: on macOS, re-sign the downloaded binary with the stable
  `pk-cli-codesign` identity before installing it, so a prior keychain "Always
  Allow" grant keeps applying across self-updates (no re-prompt on a new
  version). Best-effort — a silent no-op when the identity isn't present.

## v0.1.0 — 2026-07-11

Initial release: SPEC v1 (`DESIGN.md`) and the first extraction of shared
code from `fpl`/`xfin`.

- `pk-cli-core`: `CliError` with stable exit codes 0–6 and `--json` error
  envelope; text/JSON output renderer; `CommonArgs` global flags; date
  helpers (ISO + provider formats); `Money` (string-decimal + currency);
  `cli-info/v1` DTO.
- `pk-cli-secrets`: redacting/zeroizing `Secret`, keychain `CredentialStore`
  with the `piekstra.<bin>` service convention, `--stdin`/`--from-env`
  ingestion via `SecretSourceArgs`.
- `pk-cli-config`: XDG-located JSON `ConfigStore` with typed load/save,
  `--config` override, `clear` for `logout --forget`.
- `pk-cli-selfupdate`: parameterized GitHub-release `Updater` with `--check`,
  atomic in-place replace, `self-update/v1` DTO.
- `pk-cli-auth`: `auth-status/v1` DTO + standard `LoginArgs`,
  `SetCredentialArgs`, `LogoutArgs`.
- `pk-cli-http`: family-default blocking client builder, `ApiArgs`
  passthrough, response→exit-code mapping.
- `example-cli`: runnable template exercising the full surface.

## v0.1.1 — 2026-07-11

- pk-cli-core: optional `reqwest` feature adding `From<reqwest::Error> for CliError` (→ Upstream, exit 5).

## v0.1.2 — 2026-07-11

- pk-cli-selfupdate: `Updater` fields are owned `String`s; added `os_arch()` for `<os>-<arch>` release-asset naming.
