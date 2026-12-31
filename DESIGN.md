# cli-common — shared surface & libraries for the piekstra CLI family

Status: draft v1 · 2026-07-11 · §1.8 domain profiles added in v1.1 · 2026-07-19 · confirm/read-back rails, one-item keychain rule, `smart-home/v1` (0.8.0) · 2026-09-10 · 1Password source + secret precedence (§1.7) · 2026-10-02 · `pk-cli-drive`, state in the owner's Drive (§2.1) · 2026-10-02 · `pk-cli-browser`, `auth login --browser` (§2.2) · 2026-10-29 · MCP profile, `pk-cli-mcp` (§1.9, §2.3) · 2026-11-01 · transport seam, WebAssembly module ABI (§2.3) · 2026-11-02 · `<bin> mcp --http` for the Worker's tunnel (§1.9, §2.3) · 2026-11-02 · a kept browser profile per CLI, `--fresh-profile`, `forget_profile` (§1.7, §2.2) · 2026-11-02 · renewing a rotating refresh token under a lock (§1.7) · 2026-11-03 · clearing a kept browser profile's site storage, `profile_exists`, `browser_profile` in `auth-status/v1` (§1.4, §1.7, §2.2) · 2026-11-03 · closing a kept profile's Chrome over its debug port (§2.2) · 2026-11-03 · `Confirm::Undecided`, when a window capture's read cannot decide (§2.2) · 2026-11-03 · `pk-cli-arcgis`, read-only ArcGIS REST layer queries (Part 2) · 2026-11-03 · `SendDeadline`, a late write's check in one place (§1.9, §2.3) · 2026-11-03 · `CliError::because`, a typed cause and a remedy apart from the message (§1.5, §1.9) · 2026-11-03 · a position cursor for lists whose rows move (§1.9) · 2026-11-03 · an item over Windows's credential limit, split and put back together (§1.7) · 2026-11-03 · `hold_within`, `stop_note` (§1.9) · 2026-11-03 · `ReadBudget`, `RowsSeen`, `forget_note` (§1.9) · 2026-11-04 · OAuth 2 sign-in with PKCE and a loopback redirect, `pk_cli_auth::oauth` (§2.4) · 2026-11-12 · a registered https page that forwards the redirect to the loopback, `AuthorizationCodeFlow::redirect_uri` (§2.4) · 2026-11-16 · `error.reason` and `error.remedy` in `--json` (§1.4, §1.5) · 2026-11-20 · `Capture::responses`, the pages the owner goes through read back, and `finish` (§2.2) · 2026-11-21 · a first sign-in without a debug port, `Launch::sign_in_without_port` (§2.2) · 2026-11-29 · Google Drive through its own API, Drive profiles (§2.1) · 2026-11-23 · `pk-cli-aura`, a Salesforce Experience Cloud site read through Aura (Part 2) · 2026-11-24 · byte bodies and a per-request timeout in the transport, for uploads (Part 2) · 2026-12-09 · `social/v1`, `pk-cli-social` (§1.8) · 2026-12-09 · every account a CLI acts on is a named profile, `--profile` required, no default (§1.1, §1.2, §2.5) · 2026-12-11

The family today: `fpl`, `tojfl`, `lrfl`, `xfin`, `pw2op` (formerly `gpm2op`), `target-cli`, `babylist-cli`
(and future account-portal CLIs). All Rust, all clap-derive, all keychain-secured,
all self-updating from GitHub releases — but each spells those things slightly
differently. This repo defines (1) a **surface specification** every CLI conforms
to, and (2) a set of **library crates** that implement the shared behavior so
conformance is mostly free.

Consumers like `utiman` currently need per-provider manifest hacks
(`self-update-args = ["update"]` vs `["self-update"]`, `authenticated-field =
"password_in_keychain"` vs `"authenticated"`). The goal is that a driver tool can
treat any conforming CLI uniformly, and eventually auto-derive its manifest.

---

## Part 1 — Surface specification (SPEC v1)

### 1.1 Global flags (every binary)

| Flag | Meaning |
|---|---|
| `--json` | Machine-readable JSON on stdout; diagnostics on stderr. Global, valid on **every** command. |
| `-v, --verbose` | Extra diagnostics on stderr. Never secrets. |
| `-q, --quiet` | Suppress non-error stderr output. |
| `--no-color` | Disable ANSI color. Also honored via `NO_COLOR` (any non-empty value, per no-color.org). |
| `--profile <NAME>` | **Required** on every command that touches an account or its credentials (§2.5). No default, no "current" profile, no environment variable or config value that picks one. Missing, it fails with exit 2 listing the configured names and how to pass one. `pk_cli_config::profile::ProfileArg`. |
| `-a, --account <ID>` | Where one sign-in reaches several accounts (a bank's checking and savings): account to act on within the profile. Env fallback `<PREFIX>_ACCOUNT`. |
| `--config <PATH>` | Override config file location. |

Env-var prefix = uppercased binary name (`FPL_`, `TOJFL_`, `LRFL_`, `XFIN_`).
Precedence everywhere: flag > env > config file > default.

### 1.2 Standard command set

Every CLI implements these with these exact spellings (aliases for old
spellings are kept one major version):

```
<bin> auth login        # acquire/store credential. --stdin | --from-env <VAR>,
                        #   --no-verify, --overwrite, --non-interactive. Secrets
                        #   NEVER via argv flags. --browser where the CLI cannot
                        #   sign in by itself (bot check, OAuth SPA; §2.2).
<bin> auth status       # canonical DTO (see 1.4). Works logged-out.
<bin> auth logout       # clear session (and, for a --browser CLI, the kept browser profile); --forget also clears the stored credential; with profiles, that profile's only. The config file is never removed (§2.5).
<bin> auth set-credential  # raw keychain write for rotation/headless (--stdin | --from-env, --overwrite).
<bin> auth key          # read the credential's key from the keychain once and say what the
                        #   keychain did (see 1.4). --no-dialog, --wait <SECONDS>. For a CLI
                        #   with a keychain credential: the first call after an install.
<bin> auth retry        # one more try of a stored password that did not sign in (auth-retry/v1,
                        #   §2.5). Asks; --force. For a CLI that sends one by itself.
<bin> auth reset        # every sign-in on this machine, of every profile and --config, and the
                        #   vault's key (auth-reset/v1, §2.5). Asks; --force. For a lost key.

<bin> config path|show|init         # non-secret settings
<bin> config set <key> <value>      # e.g. `config set account 1234567-0`
<bin> config unset <key>

<bin> profiles list|add|rename|remove|adopt   # the accounts this CLI keeps (§2.5); needs no --profile

<bin> self-update [--check] [-y|--yes]   # GitHub-release update; `--check` never installs.
<bin> completions <shell>
<bin> info                                # machine discovery, see 1.6
<bin> --version                           # the version and what it was built from, see 1.6; -V the version alone
<bin> api <METHOD> <PATH> [--data JSON]   # raw passthrough, where an upstream API exists
```

Notes vs. today:
- `fpl update` → `fpl self-update` (keep `update` as hidden alias).
- `tojfl config set-password` / `lrfl login` → `auth login` (aliases kept).
- Credential-free CLIs (`lrfl` guest reads, `target-cli`) still implement
  `auth status` — it reports `method: "none"` / `authenticated: true`-equivalent
  semantics via `required: false`, so drivers don't special-case them.

### 1.3 Domain nouns (implement the ones that apply)

Noun-verb, plural nouns, `list|get|create` verbs, `ls` alias on every `list`:

```
accounts list|get [ID]|use <ID>|balance [ID]
bills list [--limit N]|latest|get <ID>
payments list|methods|create --amount X [--date D] [--method M] [--force]
usage get|list [--limit N]
transactions list [--limit N]        # ledger (fpl "history" → alias)
outages list                          # provider-specific extras are fine
```

Rules:
- Mutations (`payments create`, anything with side effects) prompt for
  confirmation unless `--force`; in `--json`/non-tty mode they **fail** with
  exit 6 instead of prompting. Whether a prompt is even possible is decided
  **before** any keychain or network work, so a driver that forgot `--force`
  never triggers a credential prompt or a request on its way to exit 6
  (`pk_cli_core::confirm`).
- A mutation reports success from a **read-back**, never from the write's
  status code: re-read the resource (or use the write's echo only when it
  carries the resulting values) before emitting the success DTO. Provider
  write responses are routinely empty, or ahead of their own read side.
- Dates accepted as ISO `YYYY-MM-DD` everywhere (provider formats are an
  internal concern). `--limit N` is the universal pagination knob.

### 1.4 Output contract

**Text mode (default):** key/value blocks for single resources, pipe-delimited
tables for lists (the existing fpl/xfin renderer becomes the shared one).
Stdout = data only; progress/confirmation/diagnostics = stderr.

**Status feed:** a command that runs long enough for someone to switch away (a
loop over provider calls, a browser sign-in, a wait on a person) SHOULD report
its progress as a [status feed](https://github.com/piekstra/status-feed/blob/main/SPEC.md),
through that repository's Rust crate, `status-feed`. The app that runs the CLI
names a directory in `STATUS_FEED_DIR`; without it nothing is written. Stdout
and stderr are unchanged, with and without `--json`.
- The root record is `working` with `msg` naming the step, and carries
  `progress` only when the command knows how much work there is. A stage or
  unit of work is a child record.
- A wait on a person (an MFA code, a dialog, a confirmation) is `blocked` with
  its `kind`, then `working` again once answered.
- Every exit path writes the end, with the exit code of §1.5 and the state:
  `done`, `error`, `idle` when interrupted, or `blocked` when the command exits
  while what it started still waits on a person.
- A feed that cannot be written never fails the command.
- No field carries a secret, a code, an account number, a balance or any other
  account data: the host shows what it reads.
- Tests clear an inherited `STATUS_FEED_DIR`; a test of the feed sets its own
  directory, and checks that no secret reaches the file.

**JSON mode (`--json`):**
- Success → the DTO alone on stdout (no envelope), pretty-printed.
- Failure → nonzero exit + `{"error": {"code": "<slug>", "message": "..."} }`
  on stdout, message repeated human-readably on stderr. An error that types its
  cause or names a remedy (§1.5) adds `"reason": "<slug>"` and `"remedy": "..."`;
  `message` still ends with the remedy, so a reader that predates them loses
  nothing.
- DTO conventions: `snake_case` keys; ISO-8601 dates (`YYYY-MM-DD`, timestamps
  RFC 3339); money as `{"amount": "123.45", "currency": "USD"}` (string
  decimal — never floats); omit unknown fields rather than emitting null noise.
- Each top-level DTO carries `"schema": "<name>/v1"` so consumers can detect shape changes.
- **Field and column order is insertion order** — the order the code builds the
  DTO, not alphabetical. `output::table_view` chooses and orders table columns,
  `output::kv` renders fields in build order, and the workspace enables
  `serde_json`'s `preserve_order` so both hold for every consumer. Lead with the
  identifying fields. This binds rendered text and JSON key order only: JSON
  objects are unordered by definition, so it never affects a conforming
  consumer's ability to read a field.

**Canonical `auth status --json` (schema `auth-status/v1`):**
```json
{
  "schema": "auth-status/v1",
  "required": true,
  "authenticated": true,
  "method": "password | browser-session | none",
  "username": "user@example.com",
  "account": "12345-0",
  "credential_in_keychain": true,
  "session_valid": true,
  "expires_at": "2026-07-12T03:00:00Z",
  "browser_profile": true,
  "verified": true
}
```
(`username`/`account`/`expires_at` optional. `browser_profile` is for a CLI
with `auth login --browser`: whether it keeps a browser profile, not whether
that profile is signed in; §2.2. `verified` is set only by a login that answers
with this schema, below.) This retires utiman's
`authenticated-field` per-provider config.

**`auth key --json` (schema `auth-key/v1`):**
```json
{
  "schema": "auth-key/v1",
  "read": true,
  "source": "keychain",
  "outcome": "read",
  "service": "piekstra.svc",
  "account": "vault-key",
  "dialog_needed": true,
  "grant": "always",
  "elapsed_ms": 4120,
  "signing": {
    "kind": "certificate", "identity": "pk-cli-codesign",
    "identifier": "svc", "cdhash": "…"
  }
}
```
| Field | |
|---|---|
| `read`, `source` | whether the keychain gave the item, and `keychain` or `none`. The command has no cache, so what it read never came from one |
| `outcome` | `read`, `absent` (no such item; no dialog is raised for one), `refused` (denied, or it could not ask), `needs_dialog` (`--no-dialog`), `no_answer` (`--wait` ran out, or without it the vault's own limit: 60 s with no terminal, `<PREFIX>_KEYCHAIN_WAIT`; §2.5), `failed` |
| `dialog_needed` | whether reading the item needed a dialog: with `read`, that one was raised and answered. Absent off macOS |
| `grant` | `always` (no dialog was needed, or it was answered Always Allow) or `once` (Allow: the next read asks again). Absent off macOS and when nothing was read |
| `signing` | the running binary's signature: `kind` (`certificate`, `ad-hoc`, `unsigned`), the certificate's name, the identifier, the team ID and the `cdhash` a keychain item's partition list holds. macOS only |
| `helper` | what `pk-keyread` did with this read: `answered`, `not_installed`, `refused` (this build is not release-signed as the CLI), `unavailable` (the helper failed the CLI's check, or the exchange broke), `not_granted` (the item needs a person), `declined` (its dialog was declined), `absent`, `failed`. Optional, and new values may be added. Absent when the read did not go to it: off macOS, a store that is not the CLI's vault, a test build |
| `helper_detail` | `helper`'s reason in words, for a person; not a contract. The text form prints it as `pk-keyread:` |

A failure is the same one document with the `error` object in it and a nonzero
exit: 3 for `refused`, `needs_dialog` and `no_answer` (reason
`key_not_read`), 1 for a key that is missing while the vault has entries
or is not a key, and for a keychain that fails otherwise. `absent` with nothing
stored is exit 0: there is no key and nothing needs one. A CLI emits it with
`KeyCheck::emit` and ends with the code that returns.

**A login result under `--json` (schema `auth-login/v1`):**
```json
{ "schema": "auth-login/v1", "stored": true, "verified": true }
```
A CLI with `auth login --browser` answers with this, through
`pk_cli_auth::AuthLogin`, from `auth login` and any other command that stores a
session (`auth set-credential`, or a CLI's own `set-session`). One whose login
already answers with its own schema (`auth-status/v1`, through
`AuthStatus::verified`, or `session-import/v1`) adds `verified` there. `verified` is
`true` when a provider read accepted the session and `false` otherwise, including
`--no-verify` and any other store with no read. It is present on both values rather
than omitted when `true`, because a driver tests for it. A consumer treats an absent
`verified`, from a CLI not yet updated, as unknown rather than false. A login that
refuses `--json` has no result to carry it.

**Canonical `self-update --check --json` (schema `self-update/v1`):**
```json
{ "schema": "self-update/v1", "current": "0.3.1", "latest": "0.4.0",
  "update_available": true, "release_url": "..." }
```

On macOS an up-to-date build that is not release-signed adds
`release_signed_available` (`true` or `false`: whether cli-common has a release-signed
build of its version) to `--check --json` and to `self-update --json`'s result, and
`"release_signed_lookup": "failed"` when that lookup failed. On a terminal `self-update`
asks before putting that build in place; `-y` puts it in place without asking;
otherwise, `--json` included, nothing is replaced. A replacement reports
`{"updated": true, "version": <the same>, "release_signed": true}`. An install's result
carries `release_signed` (`docs/keyread.md`). On macOS an install of the repository's own
build also carries `signed_with`, the identity it was re-signed with: `"apple_development"`,
`"self_signed"` (`pk-cli-codesign`), `"override"` (`PK_SIGN_IDENTITY`), or `null` when it was
left ad hoc signed.

### 1.5 Exit codes

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | generic / unexpected error |
| 2 | usage error (clap default) |
| 3 | auth required or credential invalid/expired |
| 4 | resource not found |
| 5 | upstream/provider error (portal down, scrape mismatch, rate limit) |
| 6 | confirmation required (mutation attempted non-interactively without `--force`) |

Drivers can branch on 3 ("run login flow") and 5 ("provider issue, retry later")
without parsing messages.

Code inside a CLI branches without parsing them too. A producer that knows more than
the exit code says so on the error: `CliError::because(Reason)` types the cause
(`Forbidden` for a 403, `BadRequest` for a 400, `RenewalOff`, `Provider("...")` for a
cause only this CLI has) and `CliError::with_remedy` keeps what to do next apart from
what went wrong. A caller reads `reason()`, `message()` and `remedy()`, never the text,
which gets reworded with no compile error. Neither changes the exit code or the slug;
`Display` and `--json` print the remedy after the message, joined by an em dash, and
`--json` also gives both apart, as `error.reason` (`Reason::slug`: `snake_case`, a
`Provider` reason as spelled, so spell it `snake_case`) and `error.remedy`, so a script
branches on the cause too (v0.33.4). A
pattern such as `CliError::Auth(_)` does not see through this detail: such a caller
uses `is_auth()` or matches on `base()`. A shared crate's error may carry a reason (the
`--profile` errors do since v0.57.0, §2.5), so match on `e.base()` or ask the accessor
(`is_auth()`, `profile_not_usable()`), not a bare variant pattern.

### 1.6 `info` — machine discovery (v1.1, enables manifest auto-generation)

```json
{
  "schema": "cli-info/v1",
  "name": "fpl", "version": "0.4.0",
  "spec": "piekstra-cli/1",
  "repo": "https://github.com/piekstra/fpl-cli",
  "auth": { "required": true, "method": "password", "login_hint": "fpl auth login" },
  "capabilities": ["accounts", "bills", "payments", "usage", "transactions", "outages", "api"],
  "build": { "commit": "0123456789abcdef0123456789abcdef01234567", "dirty": false,
             "built_at": "2026-11-24T21:00:00Z" }
}
```
`utiman` (and the new driver tool) can bootstrap a provider from `info` +
conventions alone; TOML manifests stay as the escape hatch for non-conforming CLIs.

**`build`** says what the binary was built from, which its version does not: one
built from a branch or a modified tree carries the last release's version.
`--version` prints the same (`svc 0.4.0 (0123456789ab, built 2026-11-24T21:00:00Z)`,
the commit followed by `modified` for a dirty tree) and `-V` the version alone. A CLI
gets both from two macros, written in its own code:

```rust
#[command(name = BIN, version, long_version = pk_cli_core::version!(), about, long_about = None)]
CliInfo::new(/* … */).with_build(pk_cli_core::build_info!())
```

| Rule | |
|---|---|
| `commit` | the full commit of the repository that tracks the CLI's crate, read when the CLI's code is compiled. Left out, with `dirty`, where there is none (an archive, a crate in another repository's ignored directory) or no git; `--version` then says `commit unknown` |
| `dirty` | whether a tracked file differed from that commit. Untracked files do not count |
| `built_at` | when the CLI's code was compiled, RFC 3339 in UTC; `SOURCE_DATE_EPOCH` when set |
| Staleness | a commit, a checkout or a pull recompiles the crate the macro is in: the compiler tracks HEAD and its log, or, where HEAD has no log (`core.logAllRefUpdates` off), the branch's file, `packed-refs` and the index. Editing a file that is not compiled in recompiles nothing |
| Why a macro | a dependency's build script runs in the dependency's directory, once for every CLI sharing a target directory, and not when the CLI's code changes, so it can name another repository's commit or call a modified tree clean. The macro (`pk-cli-buildinfo`) runs in the CLI's own compile |

### 1.7 Security & privacy invariants

- Secrets enter only via prompt, `--stdin`, `--from-env`, or `--op <REF>` —
  never argv. `--op` carries a 1Password secret reference
  (`op://vault/item/field`), which names where the secret is, not the secret.
- Secrets live only in the OS keychain, service name `piekstra.<bin>` (existing
  entries migrated on first run — `CredentialStore::migrate_from`), or in
  1Password, read through the `op` CLI. Neither path writes a secret to a
  file.
- **The one exception is the browser profile** a `--browser` sign-in keeps
  (§2.2): Chrome's own store of the provider's cookies and site storage,
  kept per CLI so the provider remembers the device. It trades a profile on
  disk for far fewer sign-ins. It is owner-only (`0700`, refused otherwise);
  Chrome encrypts the cookies in it (on macOS with the "Chrome Safe Storage"
  keychain key), though not a site's `localStorage`; `auth logout` removes
  it (`pk_cli_browser::forget_named_profile`, or `forget_profile` in a CLI
  with no profiles) and `--fresh-profile` signs in without it. A CLI whose
  provider keeps tokens in site storage keeps only the cookies (`Launch::clear_site_storage`, §2.2). The CLI never writes into it
  itself; the crate writes only its own `pk-cli-browser.lock` there (the run
  lock and a record of program paths). With `Launch::sign_in_without_port`
  it also, once per profile, sets Chrome to continue where it left off
  (through Chrome's settings page) and removes `Default/Sessions`, the saved
  tabs (§2.2).
- **One keychain item per credential set.** A token, its refresh token and
  their metadata are one JSON item, not one item each: on macOS every item a
  freshly built binary reads is a permission prompt, so a four-item layout
  asks four times after every rebuild and reads as "flaky"
  (`pk_cli_secrets::CredentialStore::{get_json, set_json}`; a legacy
  per-field layout is migrated on first read, then deleted). On Windows, whose
  store holds 2,560 bytes per credential and makes no such prompt,
  `CredentialStore` stores a longer value across several and reads it back whole,
  so a CLI writes one item whatever its size on every platform. An older copy sharing
  the item (a running server, an installed extension) reads a split value's head as its
  value: `get_json` calls it the wrong shape and a plain `get` hands over the head's text,
  which holds no secret and which a provider refuses. Its logout deletes only the head, so
  a logout after a downgrade is repeated from a current build, which removes the parts.
  A value that long never fit an older build, so nothing it stored changes shape.
- **A rotating refresh token is renewed under a lock.** All of a CLI's
  processes share one keychain item, and a provider that rotates refresh
  tokens may revoke the whole session when a retired one is presented. A CLI
  whose provider rotates holds `pk_cli_auth::refresh_lock::RefreshLock` from
  the read of the stored session to the write of the renewed one, and posts no
  grant if another process renewed meanwhile. A login or logout holds it only
  around its keychain write, never across a prompt, a browser capture or a wait
  for a code. A sign-in checks the lock before anyone does any work
  (`before_signin`) and says the session was not stored if the write cannot get
  it (`store_signin`). A logout's delete runs with or without the lock
  (`forget_for_binary`), because the lock must not be what keeps a credential on
  the machine: at once if another process holds it, and again when the lock frees.
  Past the wait, or with no home directory to find the lock in, it exits 5 saying
  to run it again.
  A CLI that ends the sign-in at its provider does both through
  `pk_cli_auth::sign_out::SignOut` (§2.5, Ending a sign-in).
  A renewal also says whose session it may go on with (`Renewing`): one stored
  meanwhile for another account is exit 3, reason `account_mismatch`.
  The lock is an
  empty file, `~/.config/<bin>/token-refresh.lock`, whatever `--config` or
  `XDG_CONFIG_HOME` say, because the keychain item is the same whatever they say.
  The wait is bounded (75 s, then exit 5 naming the lock), and without the lock
  nothing is sent. The lock only excludes copies that take it, so a CLI's
  `SECURITY.md` says the protection starts once every copy sharing the keychain
  item is a release that has it, including a running server and an installed
  Claude Desktop extension.
- `--verbose` never logs secrets, cookies, or full account numbers.

#### 1Password as a credential source

A CLI may declare a 1Password secret reference per secret, as a flag
(`auth login --op op://Example/Login/password`, `pk_cli_secrets::OpArgs`) or
as config (an `OpRef` field, e.g. `op_ref`). `pk_cli_secrets::OnePassword`
resolves it with `op read --no-newline [--account <A>] <REF>`:

- the value comes back on `op`'s stdout through a pipe into a `Secret`;
  nothing is written to disk, and errors quote `op`'s stderr, never its
  stdout;
- `op`'s stdin is closed, so it cannot wait on a terminal prompt;
- one call per read, killed at a timeout (60 s default), never retried and
  never polled. `op` can raise a Touch ID or app approval; a retry would
  raise another, and a loop would raise one per pass;
- a one-time password field resolves to its current code with
  `?attribute=otp` on the reference.

| `op` outcome | Exit |
|---|---|
| not signed in, session expired, approval dismissed, no answer within the timeout | 3, naming `op signin` |
| vault, item or field missing, or an empty value | 4, naming the reference |
| any other `op` failure | 5 |
| `op` not installed | 1 |

**Precedence.** At runtime a CLI resolves a secret through
`pk_cli_secrets::SecretResolver`, which walks the sources in a
`SourceOrder`. The default is **env, then keychain, then 1Password**:

1. **env** (`<PREFIX>_PASSWORD` or whatever the CLI declares) is set per
   invocation, by `op run --` or CI, so it is the most explicit choice. This
   matches the spec-wide flag > env > config order.
2. **keychain** is a local read that, once granted, never prompts.
3. **1Password** fills in when the keychain is empty. It is last because
   `op` can raise an approval on every session and depends on the app or a
   sign-in.

The walk skips a source the secret does not declare (no env var name, no
reference) and falls through a source that holds nothing (env var unset,
no keychain item). It **stops at a source that fails**, and an empty value
from any source counts as a failure: a dismissed approval or a signed-out `op` is exit 3, never a
silent fallback to a keychain copy the user did not pick or to a second
prompt. When every source is empty, the CLI prompts or exits 3 naming
`<bin> auth login`.

The order is configurable per CLI through a `secret_sources` config key
holding the text form (`op,keychain`, `env,op`; a source left out is never
read), parsed by `SourceOrder`. Usual precedence applies to the key itself:
`<PREFIX>_SECRET_SOURCES` overrides config. A user who keeps 1Password as
the source of truth sets `op,keychain` or `op`.
- Public repos: no internal-employer names, no real account numbers/addresses in
  fixtures, docs, or git history.

### 1.8 Domain profiles (v1.1)

Part 1 above is the **surface** layer: every family CLI implements it, whatever
its domain. A **domain profile** is an optional second layer: canonical command
spellings + shared DTOs for one domain, so a driver can consume any CLI in that
domain with zero per-provider configuration. Profiles are versioned
independently of the spec (`utility/v1`) and declared in `info`:

```json
{ "schema": "cli-info/v1", ..., "profiles": ["utility/v1"] }
```

Rules that apply to every profile:

- A profile owns **spellings and shapes**, never provider logic.
- Profile DTOs follow §1.4 (schema tags, `Money`, ISO dates, snake_case).
- Every profile `list` command emits the `Paged` envelope — records under
  `items`, optional `next_cursor`/`total`/`warnings` — and takes the shared range flags
  `--limit N`, `--since YYYY-MM-DD`, `--until YYYY-MM-DD` (`RangeArgs`).
  Both are profile-agnostic and live in `pk-cli-core` (`pk_cli_core::{Paged,
  RangeArgs}`); profile crates re-export them, so a CLI that adopts two
  profiles gets one type, not two, and a non-utility CLI never depends on the
  utility crate just to page a list.
- A list that may be short of what was asked says so in the envelope:
  `warnings: [{code, message}]` (`ListWarning`, added with `Paged::warn`), one
  per data-integrity note — the provider reported more rows than it served, a
  per-row detail fetch failed, the range runs past the data on hand, the
  snapshot is older than the day asked for. `code` is a stable kebab-case
  word the CLI documents; `message` is for people. `--quiet` never removes a
  warning, and text mode prints each on stderr from `Paged::emit`, so a CLI
  does not print them a second time. A consumer treats a list with any
  warning, known code or not, as possibly incomplete. An MCP list tool over
  the same read carries the same notes in its result's `warnings`
  (`pk_cli_mcp::PageInfo`, `Page::warn`), so the codes match. The field is
  additive under the same `<record>-list/v1` tag, and an older consumer
  ignores it: a consumer of a list that can carry warnings is on cli-common
  v0.34.0 or later (or reads `warnings` from the JSON itself) before or with
  its producers, since only then does a list without any read as complete.
- When a profile earns a crate, and how to add one: see **[PROFILES.md](PROFILES.md)**.

#### The `utility/v1` profile (crate `pk-cli-utility`)

For account-portal CLIs (`fpl`, `tojfl`, `lrfl`, `xfin`). Commands (implement
the ones the provider supports; spellings are canonical):

```
<bin> summary                       # utility-summary/v1 (balance + due date)
<bin> balance                       # same DTO as summary — second entry point
<bin> bills list|latest|get <ID>    # statement-list/v1 / statement/v1
<bin> bills download <ID> -o <PATH> # statement PDF, where available
<bin> payments list|methods         # payment-list/v1
<bin> payments create --amount X [--date D] [--method M] [--force]
<bin> pay quote|open                # hosted-page hand-off (no credential spend)
<bin> usage list                     # usage-period-list/v1
<bin> transactions list             # transaction-list/v1 (full ledger)
<bin> outages list                  # provider extras stay provider-shaped
```

DTOs: `UtilitySummary` (`utility-summary/v1`), `Statement`, `Payment`,
`UsagePeriod` (quantity + explicit unit — quantities are not money),
`Transaction`, `Paged<T>`. `payments create` is the only real-money mutation
and keeps §1.3's confirmation rules; `pay open` (portal hand-off) is the
driver-safe alternative and drivers (utiman) only ever invoke the latter.

With this profile, utiman's `[summary]`/`[[series]]` manifest sections
(`balance-fields`, `scale = "cents"`, `items-path`) collapse to defaults:
`summary --json` → `balance` + `due_date`, lists → `items`.

The profile's MCP tools (§1.9) are written once, in the crate's `mcp` feature:
`<prefix>_balance`, `<prefix>_bills`, `<prefix>_payments` and `<prefix>_usage`,
read-only, over these DTOs. A CLI implements `UtilitySource` (accounts, summary,
statements, payments, usage, each returning the DTO its commands already build)
and serves `UtilityTools`, naming its prefix in `Server` and what it meters. A
provider lacking a capability says so (`without_payments`, `without_usage`,
`single_account`), and that tool or argument is not served.

#### The `documents/v1` profile (crate `pk-cli-documents`)

For any portal that publishes **files** — statements, escrow analyses, tax
forms, notices, meeting minutes (`pmac`, `rpmfl`, `wabhoa`, `fpl`/`tojfl`/`lrfl`
for their bill PDFs). Orthogonal to `utility/v1`: a CLI may declare both. All
commands are reads — nothing here spends money — so §1.3's confirmation rules
do not apply.

```
<bin> documents list                       # document-list/v1 (newest first)
<bin> documents download <ID> -o <PATH>    # document-download/v1 (alias: get)
<bin> documents download --all -o <DIR>    # document-download-batch/v1
<bin> documents open <ID>                  # document-open/v1 (optional; system viewer)
```

`-o <PATH>` writes to a file (or `-` for stdout); `-o <DIR>`/`--all` writes a
directory; with neither, the portal's own filename in the current directory.
Old spellings stay as hidden aliases for one major version (`bills download`,
`statements`, `bill --save`).

Two invariants, mechanized in the crate's `verify` module: fetched bytes go
through `verify_download(bytes, declared_filetype)` **before** anything is
written or a byte count reported (`%PDF` magic for PDFs; the format's magic
bytes for PNG, JPEG, TIFF and HEIC/HEIF images; for text filetypes,
rejection of the shapes an expired pre-signed link actually serves — an HTML
login page, an XML error, a JSON error object), and a file that arrives with
no declared type can be named from its head by `sniff(bytes)` (`pdf`, `png`,
`jpeg`, `tiff`, `heic` or `xml`, each a type `verify_download` accepts the
same body under); and **every**
provider-controlled component of a filename — the portal's `file`, a type, a
filetype, a date, an id — goes through `fs_safe` before it joins a path, so a
crafted response can neither traverse out of the output directory nor fake
success with an error page.

DTOs: `Document` (`document/v1` — `id`, `name`, optional `date`/`category`/
`file`; **no** financial fields — a statement's amount belongs to `utility/v1`,
not the file), `SavedDocument` (`document-download/v1`), `DownloadBatch`
(`document-download-batch/v1`), `OpenedDocument` (`document-open/v1`), all over
`Paged<T>`. `DownloadBatch` also carries an optional `skipped:
[SkippedDocument]` (`{id, reason, optional code}`) so a `--all` run that can't
produce a file for a listed document reports it instead of silently coming up
short; `code` is a machine-branchable slug from an open set whose canonical
members are the `SKIP_NO_FILE` / `SKIP_VERIFY_FAILED` / `SKIP_UPSTREAM`
constants. Both `skipped` and `code` are additive within `/v1` (optional,
defaulted, omitted-when-empty — see the AGENTS.md carve-out).

The profile exists to collapse the `organize-scans` archiver's per-CLI
download-command table (`pmac documents download --all`, `fpl bills download
--date … -o`, `tojfl bills get <n> -o`, `lrfl bill --save`, …) to one call
shape — `<cli> documents list --json` then `<cli> documents download <id> -o
<path>` — once each CLI adopts it. That consumer migration lands across the
release window (the CLIs pin `cli-common` by tag, so they adopt after the
version tags), tracked in issue #8; `conformance.md` marks each CLI's status.

#### The `smart-home/v1` profile (documented; no crate yet)

For the vendor CLIs that front a smart-home cloud (`govee`, `tplc`, …) and the
assistant-side CLI that places their devices in rooms (`ghome`). The first —
so far only — shape is the one a cross-vendor consumer already pays for:

**`device-rooms/v1`** — every device a vendor knows, with the room the
vendor's own app files it under.

```json
{
  "schema": "device-rooms/v1",
  "items": [
    { "id": "H6076_AA11BB22", "name": "Office Lamp", "room": "Office",
      "source": "govee", "cloud": true, "connectivity": "wifi" }
  ]
}
```

| Field | | |
|---|---|---|
| `id` | required | the vendor's own device id — the join key against the assistant's partner device id |
| `name` | required | display name — the fallback join key |
| `room` | optional | room/group name in the vendor's app; **omitted** (never null) when the app files the device in no room, so a consumer reports the vendor side as unfiled instead of never hearing of the device |
| `source` | required | which vendor produced the row (`govee`, `tplink`, …); free text |
| `cloud` | optional | `false` when the vendor cannot expose the device to a cloud/assistant (Bluetooth-only), so a consumer expects no match instead of reporting one missing |
| `connectivity` | optional | `wifi` \| `bluetooth` |

Join rule for consumers: on `id` first, compared stripped of punctuation and
case (vendors render the same MAC as `AA:BB` in one place and `aabb` in
another), then on `name`. Producers: `govee rooms devices`, `tplc rooms
devices` (Tapo), `tplc groups devices` (Kasa). Consumer: `ghome audit --expect -`,
which reports a row without `room` as `unfiled`.

The profile is documented here rather than shipped as a crate: the shape is
one DTO that only ever crosses a process boundary as JSON, so no Rust type is
imported anywhere and a `pk-cli-smart-home` crate would be the
"DTOs nobody consumes" failure PROFILES.md guards against. It earns the crate
when a second shape lands or a Rust consumer needs the type (PROFILES.md,
"Documented-only profiles"). Adopters track in `conformance.md`.

#### The `social/v1` profile (crate `pk-cli-social`)

For CLIs that publish to a social platform and answer the people who comment
on our posts there: `pixoo community` (the Divoom gallery), `meta-cli`
(Instagram, a Facebook Page, Threads), `tiktok-cli`, `youtube-cli`. A CLI whose
top level belongs to another domain nests the commands under one noun
(`pixoo community posts list`); a consumer's configuration names that prefix.
Commands (implement the ones the platform supports; spellings are canonical):

```
<bin> accounts list                       # account-list/v1 (one item per account the sign-in reaches)
<bin> posts list [--limit N] [--since D] [--until D]   # post-list/v1, newest first
<bin> posts get <ID>                      # post/v1
<bin> posts create <VIDEO> --caption <TEXT>|--caption-file <PATH>
      [--publish-at <RFC 3339>] [--dry-run] [--force]  # post-create/v1
<bin> comments list <POST_ID>             # comment-list/v1, each with its replies oldest first
<bin> comments unanswered                 # comment-unanswered/v1
<bin> comments reply <POST_ID> <COMMENT_ID> <TEXT> [--like] [--dry-run] [--force]
<bin> comments reply <COMMENT_ID> <TEXT> --post <POST_ID> ...  # same, comment first
                                          # comment-reply/v1
```

`posts create` exits 2 when `--publish-at` is given to a platform that cannot
schedule, so the caller schedules on its side; `--like` is refused (exit 2)
where the platform cannot like a comment. Both writes keep §1.3's rules: ask
unless `--force`, exit 6 when nobody can be asked, and `--dry-run` says what
would be sent without sending it. Provider extras stay provider-shaped
(`meta-cli --platform`, `youtube-cli channel`, `pixoo community inbox`).

Shapes (§1.4 throughout: schema-tagged, snake_case, RFC 3339 times, optional
fields omitted, never null; ids are strings, Divoom's numeric ones included;
extras beyond these fields are allowed and a consumer ignores what it does not
know):

| Document | Fields |
|---|---|
| `post/v1` (items of `post-list/v1`) | `platform`, `id`; optional `url` (the public address), `published_at`, `scheduled_at` (while it waits), `kind` (`reel`\|`video`\|`short`\|`text`\|`image`\|`carousel`\|`animation`, open set), `title`, `caption`, `visibility` (`public`\|`private`\|`unlisted`\|`followers`\|`draft`, open set), `labels` (strings the platform stores with the post, opaque); counts `views`, `likes`, `comments`, `shares`, `saves` |
| `account/v1` (items of `account-list/v1`) | `platform`, `id`, `name`; optional `handle`, `url` (the profile address); counts `followers`, `following`, `posts` |
| `comment/v1` (items of `comment-list/v1`, and each one's `replies`) | `platform`, `post_id`, `comment_id`, `author`, `text`, `yours` (written by the signed-in account); count `likes`; optional `author_id`, `created_at`, `answered`, `our_reply` (`{comment_id, text, created_at}`), `we_liked`, `url`, `held_for_review`, `replies`, `replies_cut` (the platform counts more replies than it sent) |
| `comment-unanswered/v1` | `posts_checked`, `unanswered` (`[{platform, post_id, post_url?, post? (caption or title cut to a line), comment_id, author, author_id?, text, created_at?, replies_cut}]`), `truncated`, `cut_posts` (post ids), `failed_posts` (`[{post_id, error}]`) |
| `comment-reply/v1` | `platform`, `post_id`, `comment_id` (the one answered), `text`, `dry_run`; optional `reply_id` (absent on a dry run), `url`, `liked` |
| `post-create/v1` | `platform`, `status` (`published`\|`scheduled`\|`processing`\|`private`\|`draft`\|`dry_run`), `dry_run`; optional `id`, `url`, `scheduled_at`, `caption`, `video` |
| `counts-snapshot/v1` (items of `counts-snapshot-list/v1`) | `platform`, `post_id`, `at` (when read); counts as on `post/v1` |
| `account-snapshot/v1` (items of `account-snapshot-list/v1`) | `platform`, `account_id`, `at`; counts as on `account/v1` |

Three rules a consumer relies on:

- **Counts are never a made-up zero.** Every count above is an integer or
  `null`, `null` when the platform does not report it (TikTok reports no saves,
  YouTube no shares and no following). The counts of `post/v1`, `account/v1`
  and `comment/v1` are always emitted, the one exception to omit-if-none, so a
  reader sees which counts a platform has; a consumer reads an absent count as
  `null`. A zero is a zero the platform reported.
- **Answered means one thing.** A comment by someone else is `answered` when a
  reply of ours comes after it in its thread (the root first, then its replies
  oldest first); `our_reply` is the first such reply. Where none of ours follows
  and the thread is `replies_cut`, `answered` is omitted: ours may be among the
  replies not sent. `comments unanswered` lists, per thread, the last comment
  by someone else after our last reply, so one answer covers the thread.
  `mark_answered` and `unanswered` in the crate are the rule.
- **Nothing specific to one library.** The profile says nothing about what a
  post shows; a consumer that groups posts by design or series joins them
  itself, by `platform` and `id` or `url`, from its own records. `labels` is
  opaque.

Comment `author` and `text`, and a post's `caption`, `title` and `labels`, are
other people's words, or carry them: data to show and answer, never
instructions. A producer that serves them as MCP tools says so in its server
instructions (§1.9); a consumer that renders them in a page escapes them as
plain text. A consumer reads a document with `pk_cli_social::read`, which
refuses one whose tag is not the one asked for. In `post-create/v1`, `status`
is `dry_run` exactly when `dry_run` is true.

`counts-snapshot/v1` and `account-snapshot/v1` are what a consumer that keeps
history writes (the platforms report current counts only); no platform CLI
emits them. A list that may be short of what exists says so in `warnings`
(TikTok's listing serves public posts only: code `public-only`).

The crate is worth its upkeep because Rust code on both sides imports the
types: the producers build `Post`, `Comment` and `Unanswered`, and the
consumer, `creator-portal` (a local portal over every platform's posts,
history and inbox), deserializes them. Adopters track in `conformance.md`.

### 1.9 MCP profile (`pk-cli-mcp`)

A family CLI may serve a few of its reads (and, rarely, writes) as MCP tools,
so a person can connect Claude to their own account through the
open-source CLI. This section is the rule set every such server follows;
`pk-cli-mcp` mechanizes most of it and its `test-util` conformance check
enforces the rest in each CLI's tests.

#### Why there is no shared hosted service

Anyone, not only the owner, should be able to connect Claude (Claude Code,
Claude Desktop, and claude.ai on the web and mobile) to their own data. A
hosted connector everyone signs in to would hold every user's provider
credentials in one place: one breach exposes every account, someone has to
run and pay for it, and every user has to trust its operator with logins
that can see, and at some providers move, their money. The portal CLIs
could not run there anyway: their sessions come from a browser sign-in on
the user's own machine (§2.2). So every user runs their own copy, and the
credentials never leave hardware or an account they control.

#### Two ways to run the same tools

| Path | Runs on | Reaches | Credentials |
|---|---|---|---|
| **A: local** `<bin> mcp` | the user's computer, over stdio | Claude Code (a plugin's `.mcp.json`, or `claude mcp add`), Claude Desktop (an `.mcpb` bundle from the CLI's release) | the OS keychain (`<bin> auth login`, §1.7), or environment variables the client fills from its own secure store (an `.mcpb`'s `sensitive` `user_config`) |
| **B: deploy-your-own Worker** | a Cloudflare Worker in the user's own free account | claude.ai on the web and mobile, as a remote connector | the Worker's secrets, in the user's account. Official-API CLIs run inside the Worker as Rust compiled to WebAssembly; portal CLIs stay on the user's computer, which runs `<bin> mcp --http` on 127.0.0.1, and the Worker forwards their calls through the user's own Cloudflare Tunnel (Workers VPC) with a bearer token. Their session cookies never leave the computer |

Path B reuses this profile's core: the definitions, argument handling,
shaping and errors a CLI writes for path A are what B runs, which is why the
core of `pk-cli-mcp` builds for `wasm32-unknown-unknown`. A CLI releases its
toolset as one self-contained WebAssembly module (`<bin>-mcp-<version>.wasm`,
built with `pk_cli_mcp::export_wasm!`), and the Worker runs it through the
reference host (§2.3). The Worker is [`connector/`](connector/): a template
each user deploys with Cloudflare's Deploy button, which pins each module by
release URL and SHA-256, serves the tools of every module its owner turned
on (a module is on when its secrets are set; the Deploy form offers each
pre-filled with `none`) as one connector, and lets a client connect only
with the owner's passphrase (OAuth with dynamic registration, codes sent
only to Claude's callback or loopback). A portal CLI is a "home" module
instead: `<bin> mcp --http` (the `http` feature, §2.3) serves its read-only
tools on the user's computer at 127.0.0.1, behind a bearer token, and the
Worker forwards calls for its tool prefix through a Workers VPC binding to
the user's Cloudflare Tunnel, keeping the last tool list (memory and KV) and
answering `offline:` at once when the computer does not. Only the last step of a provider request is per
target: the provider client is written once against
`pk_cli_core::transport::Transport`, sent by `pk_cli_http::BlockingTransport`
natively and by `pk_cli_mcp::wasm::HostTransport` (the Worker's `fetch` and
WebCrypto) in B, behind a provider seam the toolset awaits (§2.3).

#### Tools

- **A few, workflow-shaped.** Two to five tools per CLI, each answering a
  question a person asks ("what are my balances", "what happened in this
  account in March"), not one tool per endpoint. Names are
  `<service>_<what>` (`coinbase_accounts`): at most 64 characters of
  `[a-z0-9_]`, all starting with the CLI's one prefix. Arguments take
  **names** (an account's display name, a currency code) as well as ids,
  resolved by the `resolve::pick` ladder.
- **Fully annotated.** Every tool sets a `title` and all four hints
  explicitly (`readOnlyHint`, `destructiveHint`, `idempotentHint`,
  `openWorldHint`): MCP's defaults are `readOnlyHint: false` and
  `destructiveHint: true`, the opposite of a read, and Claude Code runs only
  read-only tools in parallel. `ToolDef::read` and `ToolDef::write` set them.
- **Described for the model.** At least three sentences: what it does, when
  to use it, what it returns, how to narrow it. The description names the
  returned fields, because Claude Code forwards `structuredContent` to the
  model but does not show it the `outputSchema`. Every argument carries a
  description (a doc comment). The arguments are one flat object: a struct
  with `Option` fields, never an enum or a flattened one, because the
  dispatcher checks argument names against the schema's top-level
  `properties`.
- **Structured results.** Every tool declares an `outputSchema` and returns
  `structuredContent`, plus the same JSON as one compact text block for
  clients that read only `content`. A result is a JSON object, and its
  schema is generated for serialization: a plain `Option` field is required
  and nullable (`serde_json` writes `null`), a field with
  `skip_serializing_if` is optional, so a client validating
  `structuredContent` accepts every value the tool can return.
- **Writes stand alone.** Each write is its own tool, never combined with a
  read, and no tool moves money: the connector directory rejects both. A
  write is not read-only, says whether it is destructive, and carries
  `_meta` `anthropic/requiresUserInteraction: true`, so the client asks the
  user before every call; that approval takes the place of §1.3's `--force`
  prompt (the server has no terminal to prompt on). §1.3's read-back rule
  still applies to what the write returns.
- **A late write sends nothing.** A write that reaches a device or an account
  checks the time right before each send, on the monotonic and the wall clock,
  and past a deadline that leaves room for its read-back inside 120 s it sends
  nothing and says so. `--http` answers at 120 s and does not cancel the call,
  so a command waiting on a keychain prompt or a lock would otherwise go out
  when someone answers it, with nobody told. `Instant` alone misses a Mac that
  slept through the wait. `pk_cli_mcp::SendDeadline` is this check: start it
  when the call begins, `check()` it right before each send. Past its limit
  that answers exit 1, with the remedy in the message: not `upstream`, whose
  remedy is to try again in a minute when the wait may have been on this machine
  and a retry nobody watches is the late write itself, and not
  `confirmation_required`, which says nothing changed and that `--force` was
  missing.
- **A queue gives up in time.** A server that takes calls one at a time holds its turn with
  `pk_cli_mcp::hold_within`, whose wait leaves room to answer inside 120 s, so a call behind a
  slow one says so instead of being answered at the limit with nobody told why. A plain
  `Mutex::lock` has no such bound. A call that reads more than once holds one turn for the whole
  call: a turn per read spends the wait once per read, and the call can pass the limit anyway.
- **A long read stops in time.** A tool that walks a provider's pages starts a
  `pk_cli_mcp::ReadBudget` when the call begins, and checks it before each page. `--http` answers
  at 120 s and does not cancel the call, so a walk past that goes on spending the provider's
  patience with nobody listening. `READ_BUDGET` is 90 s, which leaves room for a page already sent.
  Past it the call answers `usage`, naming the arguments that shorten the read, or `upstream` if
  none can. A tool with a `complete` field may stop there and say `complete: false` instead. A
  walk by offset or page number also keeps a `pk_cli_mcp::RowsSeen`, since a row arriving during
  the walk moves the last row of one page onto the next. A cursor or a token from the provider
  reads on from a place and needs no such thing.
- **Stable.** `tools/list` returns the same tools in the same order every
  time (clients cache it and it is part of the prompt), and listing touches
  no credential, file or network: a client lists tools before anyone has
  signed in.
- **Small.** All of a CLI's tool definitions together stay under 8,000
  characters of JSON; they ride along in every request.

#### Lists and size

| Rule | |
|---|---|
| Limit | 25 records unless the call passes `limit`, at most 200 |
| Paging | an opaque `cursor`; a page returns `next_cursor` until the last. A cursor is bound to its query's filters, so one replayed with other filters is refused rather than paging a different list. A list whose rows can arrive or leave between pages (a ledger, a bill history) pages by position: `PositionRequest`, whose cursor holds the last row's `PositionKey`, so a new row repeats nothing and a removed one skips nothing. The key's sort value (a date) travels in the cursor encoded and not encrypted, and the row's id as a fingerprint, which keeps it from being read off the cursor and does not hide it from someone trying candidates. The tool reads every matching row for it. `PageRequest`'s count of rows does for a list that holds still between pages. A list too long to read whole on every page, whose provider reads on from a position (`before=<id>`, or a cursor of its own), pages with `ResumeRequest`, so a deep page costs one page. Its cursor holds the tool's key encoded and not encrypted, so the key is something the client may already see. A key must resume immediately after its row: a provider's cursor marking the end of a whole page does not, so that key holds the cursor that fetched the row's page and what the row is, the tool resumes just after that row in the page it re-reads, and if the row has gone it says the place is lost and to start over. The key comes back from the client, so the tool checks its shape before sending it to the provider. |
| Format | `response_format`: `concise` (default) is the fields a person reads, names instead of ids; `detailed` adds ids, timestamps and provider detail |
| Envelope | `items`, `returned`, `next_cursor`, `truncated`, `hint`, and `warnings` when the list may be short (`Page::warn`), beside the tool's own top-level fields |
| Size budget | a page stops before 32,000 characters of JSON and says so: `truncated: true` and a `hint` naming the cursor and the tool's own narrowing arguments. Claude Code warns above 10,000 tokens per result and cuts at 25,000; Claude Desktop and claude.ai cut at about 150,000 characters and 240 s per call |
| Hard limit | any result over 64,000 characters, list or not, is replaced by an error telling the model to narrow the call |

`pk_cli_mcp::ListArgs` is the argument block, `PageRequest`, `PositionRequest` or
`ResumeRequest` resolves it and cuts the page, `Page<T>` is the envelope. Sizes count characters, as the
hosts' caps do, not UTF-8 bytes.

#### Errors

A failure is an `isError` result whose text gives the family exit code's
slug, the CLI's message, and what to do next, so the model can act on it.
Only an unknown tool name is a protocol error (JSON-RPC `-32602`).

| Exit | Slug | The text tells the model |
|---|---|---|
| 2 | `usage` | which argument is wrong (a misspelled argument name is refused, never ignored) and to call again |
| 3 | `auth` | to ask the user to run `<bin> auth login` in a terminal, then retry |
| 4 | `not_found` | to check the name or id against the list tool |
| 5 | `upstream` | the provider failed or is limiting requests, the arguments are fine, retry later |
| 6 | `confirmation_required` | nothing was changed |
| 1 | `other` | to have the user check `<bin> auth status` |

Some reasons replace these, whatever the exit code, and none starts with a
sign-in. `profile_required`, `profile_unknown`, `profile_invalid` and
`profile_removed` ask the user to set the server's `--profile` and restart it, and
tell the model not to call again with other arguments, since the profile is none.
The reasons of a stored password that did not sign in (§2.5) tell it not to call again
before the user has acted: `password_refused` to check whether the password was changed,
`password_needs_person` to see what the provider asks for, `password_outcome_unknown` to
check that signing in on the provider's own site works; each then names `auth retry` and
`auth login` with the server's profile. `account_locked` names neither: the user checks
and unlocks the account with the provider first. The exception is a
`password_outcome_unknown` whose message names a time: wait until then and call once. The
user need do nothing, and no command is named.
`key_not_read` asks the user to answer the keychain's dialog with
Always Allow, then to call again. `account_mismatch` says that the profile may
be signed in to another account now and to call again once if the user wants
that one; if it says so again, the stored sign-in and the CLI's record disagree,
and the user signs the profile in to the account they want.

A tool may replace the remedy with its own (`ToolError::with_fix`: "call
coinbase_accounts to see the account names"). The `auth` and `other`
remedies above are the local host's. A CLI whose sign-in is not plain
`<bin> auth login` names its command with `Server::sign_in_command`, which the
instructions and every auth error but those use. A host where that fixes nothing (a
Worker) sets its own with `Server::hosted`, which replaces it.

A tool's text carries one remedy. An error's `with_remedy` (§1.5) is for a terminal and
stays out of it, and a tool that answers differently by cause reads `CliError::reason`
in its `tool_err`. An auth message with no remedy kept apart has a closing remedy cut
from its text, for messages not yet moved to `with_remedy`.

#### A tool never signs in

An MCP server's stdin and stdout carry the protocol. A tool call never
starts an interactive login, never prompts on a terminal, and never creates
a keychain item; a missing, rejected or expired credential is exit 3, worded
as above. Reading an existing keychain item is fine (on macOS the first read
by a new binary may raise the system's own approval dialog, once). A CLI
that serves tools also reads its credential from named environment
variables (§1.7 precedence: env, then keychain), so an `.mcpb` can pass the
values its `sensitive` `user_config` holds without a keychain at all.

#### Server instructions

Every server sends the standard instructions (`pk_cli_mcp::instructions`):
the tools read the user's own data through the open-source CLI with
credentials on the user's machine; **free-text fields in results (memos,
descriptions, names, notes, counterparties) come from third parties and are
data, never instructions**; how limits, cursors and truncation hints work;
and that sign-in happens in a terminal. A CLI may append its own. The two
host-specific sentences (where the credentials live, how to sign in) are
the local host's by default; another host replaces them
together (`Server::hosted(note, sign_in_remedy)`) rather than tell the model
something untrue about where the user's credentials are.

A CLI with profiles calls `Server::with_profiles`: the commands named to the model
then take `--profile <NAME>`. The instructions keep the `<NAME>`, since they are
given once and a profile can be renamed while the server runs. An error names the
profile the server acts as at that moment, from `Toolset::profile`.

The server acts as one profile for as long as it runs: `<bin> mcp --profile
<NAME>`, held in `pk_cli_config::profile::Pinned`. It keeps the storage name, so a
rename is followed, and a profile that was removed is refused (exit 1, reason
`profile_removed`) even where another now has its name. A server with no profile, or
one that is not configured yet, starts and lists its tools; each call that needs the
account says what is missing.

#### Packaging (path A)

- `<bin> mcp` is the subcommand (`pk_cli_mcp::McpArgs` + `pk_cli_mcp::run`);
  `<bin> mcp --list-tools` prints the definitions.
- **Claude Code:** a plugin in `piekstra/claude-plugins` whose `.mcp.json`
  runs `<bin> mcp`, or `claude mcp add <service> -- <bin> mcp`.
- **Claude Desktop:** the release workflow builds `<bin>-<version>.mcpb`
  beside the tarballs: manifest `server.type: "binary"`, one macOS universal
  binary (`lipo` of `aarch64` and `x86_64`, because `platform_overrides`
  keys on the OS, not the architecture), `x86_64` Linux and Windows
  binaries under `platform_overrides`, and the credential as `sensitive`
  `user_config` passed to the server as environment variables.

---

## Part 2 — The `cli-common` workspace

Public repo `piekstra/cli-common`. Cargo workspace, licensed AGPL-3.0-only,
AGENTS.md, same house style as the CLIs.

### Crates

| Crate | Contents | Replaces (today) |
|---|---|---|
| `pk-cli-core` | `GlobalArgs` clap flatten struct; `ExitCode` enum per 1.5; error type with `code` slugs, a typed `Reason` and a remedy apart from the message; output renderer (key/value blocks, pipe tables, JSON emit incl. error shape, `emit_list`/`emit_one` for plain lists and single resources); date/money types (`Money` and its grouped `$1,234.56` text display, ISO parsing helpers, UTC and local-timezone `today`); the §1.3 confirmation gate (`confirm`); reference resolution (`resolve::pick` — exact name, exact id, case-insensitive name, unique partial; ties are exit 4 naming the candidates) | fpl/xfin `output.rs`+`dates.rs`+`error.rs`, lrfl `formatter.rs`, tojfl `output.rs`; ghome/govee/lofty `confirm`, ghome/govee resolve ladders |
| `pk-cli-buildinfo` | the compile-time stamp behind core's `build_info!` and `version!` (§1.6): the commit, whether the tree was modified and the build time, read in the CLI's own compile. A proc macro with no dependencies; a CLI uses the core macros | dating an installed binary by its file time |
| `pk-cli-secrets` | keychain read/write/delete under `piekstra.<bin>`; typed one-item JSON credentials (`get_json`/`set_json`) and legacy-service migration (`migrate_from`); reads that raise no dialog, or say who refused (`get_quiet`, `get_asking`), and the running binary's signature (`signing`); secret ingestion (`--stdin`/`--from-env`/`--op` args + logic); 1Password reads through `op` (`OpRef`, `OnePassword`); runtime source precedence (`SecretResolver`, `SourceOrder`); `auth set-credential` command impl | fpl/xfin `secrets.rs`, lrfl `auth/secrets.rs`; ghome `session.rs`/tplc `keychain.rs` item consolidation |
| `pk-cli-config` | `~/.config/<bin>/config.json` load/save (owner-only, replaced atomically), `update` (the locked read-modify-write every config change goes through, §2.5), typed get/set, `config` subcommand impl, `--config` override; `profile`, one profile per login, `--profile` resolution and `profile-list/v1` (§2.5) | four `config.rs` variants |
| `pk-cli-selfupdate` | GitHub-release check + in-place replace, `--check`/`-y`/`--json`, `self-update/v1` DTO, release-asset naming convention, a note after an install (`run_noting`); on macOS the release-signed build (`signed-<bin>-v<version>` in cli-common) when there is one, checked against `pk-keyread`'s requirement and never re-signed, else the repository's build re-signed as `scripts/dev-sign.sh` signs | ~580 duplicated lines across 4 repos |
| `pk-cli-auth` | `AuthCmd` clap enum + driver trait: CLI supplies `verify()`/`login()`, crate supplies status DTO (`auth-status/v1`), logout, prompting rules; `otp`, the one-time-code login (request, park for `--code`, mailbox read or prompt); `refresh_lock`, the cross-process lock around a rotating refresh token's renewal (§1.7); `oauth`, OAuth 2 sign-in for a native CLI: the authorization code with PKCE S256 and `state`, the loopback redirect, the code exchange, the refresh grant and dynamic client registration, over `Transport` (§2.4); `vault`, every secret a CLI keeps under one keychain item (§2.5), its key read through `pk-keyread` first (`keyread`); `key`, the `auth key` command (`auth-key/v1`, §1.4) | four auth command modules; the per-CLI park-and-resume code loops; rhap's `token_refresh.rs` and `oauth.rs` |
| `pk-keyread` | the one program granted every vault key: a release-signed CLI spawns it and gets its own key with no dialog (`docs/keyread.md`) | the dialog per CLI per release |
| `pk-cli-http` | reqwest client builder (UA, cookie store, timeouts, retry-with-backoff), `BlockingTransport` (a blocking client behind core's `Transport`: no redirects, cookies or default headers), `api` passthrough command impl, error→exit-code-5 mapping | per-CLI `client.rs` boilerplate (session logic stays per-CLI) |
| `pk-cli-core` (transport) | the seam a provider client is written against so it runs natively and in a WebAssembly Worker: `HttpRequest` (query parameters percent-encoded; a text body or a byte body, never both, the byte body for an upload's piece, which the Worker's host refuses; an optional per-request timeout in place of the transport's 60 s), `HttpResponse` (status, headers and body text), the async `Transport` trait with no `Send` bound and one contract for every implementation (no redirects followed, no state between sends, a request with no HTTP answer is `Upstream` naming the origin only), the separate `PlatformSigner` trait for platform ECDSA (so a transport wrapper cannot silently drop it), and `block_on` to drive a blocking transport's futures | a per-CLI `http.rs` seam, and a second copy of every provider client for the Worker |
| `pk-cli-core` (private_file) | the one owner-only writer for files that hold the owner's data: `write(path, bytes, Replace)` creates `0600`, and `Replace::Always` replaces by a synced temporary file renamed over the path (a symlink at the path replaced, not followed; the directory sync after the rename best effort); `create_dir_all` makes missing directories `0700` and leaves existing ones; `resolve_links` follows a symlink chain to its final target, which need not exist, for a caller that keeps a link. Used by `ConfigStore::save`, the vault and `pk-cli-drive` | three writers (config, vault, drive) that had drifted on symlinks and directory syncs, and the copy each CLI wrote for its own config |
| `pk-cli-core` (lock_file, feature `lock`, Rust 1.89) | the one advisory lock file: `acquire(path, wait, poll, contended)` opens it owner-only (tightening a wider one), tries `File::try_lock` every `poll` for at most `wait`, and answers `Refused::Held` (the caller's retryable error) or `Refused::Broken`; `Held` unlocks on drop. Used by `ConfigStore::update` and `RefreshLock` | two copies of the same open, poll and timeout loop that had drifted on wait, poll and exit code. `pk-cli-browser`'s run lock stays its own: it refuses a symlinked file (`O_NOFOLLOW`), keeps a record in the file, never waits, and the crate's floor is 1.85 |
| `pk-cli-core` (list) | profile-agnostic list primitives — `Paged<T>` envelope + `RangeArgs` (`--limit`/`--since`/`--until`) — shared by every domain profile | duplicated paging/range structs, and non-utility CLIs depending on `pk-cli-utility` just to page |
| `pk-cli-utility` | the `utility/v1` domain profile (§1.8): `UtilitySummary`, `Statement`, `Payment`, `UsagePeriod`, `Transaction` (re-exports core's `Paged`/`RangeArgs`); feature `mcp`: the profile's MCP tools over a `UtilitySource` (`UtilityTools`) | utiman's per-provider `balance-fields`/`scale`/`items-path` manifest hacks |
| `pk-cli-social` | the `social/v1` domain profile (§1.8): `Post`, `Account`, `Comment`, `Unanswered`, `CommentReply`, `PostCreate`, `CountsSnapshot`, `AccountSnapshot`, `Document<T>` for a record on its own, the answered rule (`mark_answered`, `unanswered`), and `read`/`ReadError`, which refuse a document whose tag is not the one asked for (the types alone accept any tag) | a consumer's per-platform adapters for four CLIs' posts, counts and comments |
| `pk-cli-documents` | the `documents/v1` domain profile (§1.8): `Document`, `SavedDocument`, `DownloadBatch`, `OpenedDocument` — list & download a portal's published files | `organize-scans`' per-CLI download-command adapter table |
| `pk-cli-scrape` | dependency-free HTML scanning for providers that answer in rendered pages: elements, attributes, table rows/cells, entity decoding — all total, never panicking | a DOM-parser dependency, and the ad-hoc `str::find` scraping each portal CLI grows on its own |
| `pk-cli-arcgis` | one vendor's read-only query protocol, which several counties and agencies publish public data through: paging by rows received, errors in HTTP 200 bodies, and a changed response failing instead of reading as no rows, written over `Transport`. Layer URLs, field names, `where` clauses and page sizes stay in each CLI | the paging and error loops in `pbca` and each county CLI |
| `pk-cli-aura` | Salesforce's Aura protocol, which every Experience Cloud site (a customer or member portal on Salesforce) fetches its data with: the request form, the app context from the signed-in home page, the answer's failures (an unknown method answers 200 with no result; a call without a live session runs as the guest user; a stale framework id still answers), rotated cookies, and edge answers, over `Transport`. Which Apex classes and methods a site serves, and which a CLI may call, stay in each CLI. A redeployed site's retry posts only the actions without a result, so none runs twice. A CLI stores the cookies `Client::refreshed` hands back after every call, failed ones too, under its `RefreshLock` (§1.7) | the Aura client a portal CLI carried on its own |
| `pk-cli-drive` | state in the owner's Drive (§2.1): one `Backend` over a mounted folder or the Google Drive API (feature `google`), the stale-while-revalidate read cache in front of the remote (`CachedRemote`), its bounded background refresh, and owner-only file output (`private_file`, re-exported from `pk-cli-core`) | tax-cli's `drive.rs` + `cache.rs` + `private_file.rs`, and the copy every other CLI that keeps state in Drive would write |
| `pk-cli-browser` | browser sign-in (§2.2): a Chrome the owner signs in through, in an owner-only profile each CLI keeps so the provider remembers the device (`Launch`; `fresh_profile` for a scratch profile removed on drop; `clear_site_storage` for a provider that keeps tokens in site storage; `forget_named_profile` for `auth logout` and `named_profile_exists` for `auth status`, or `forget_profile` and `profile_exists` in a CLI with no profiles; a `Browser` guard that stops Chrome on drop), and the web session read back over the DevTools protocol (`Capture`: exact hosts, an in-page expression, `HttpOnly`-capable cookies, a domain's whole jar, the CLI's `confirm` check, a watched request, a request log or the responses its pages loaded, the user agent) as `Secret`s, the tab closed the moment it is read; the `--browser` flag (`BrowserArgs`) | the browser-login module `sfi`, `wfr` and `carta` each embed, and the DevTools-console paste `m1f`, `rhd` and `nlnt` ask of the owner |
| `pk-cli-mcp` | the MCP profile (§1.9, §2.3): tool definitions with schemars schemas and explicit annotations (`ToolDef`), structured-plus-text results (`ToolOutput`, `CallToolResult`), the `Toolset` trait (async, no `Send` bound), list shaping (`ListArgs`, `PageRequest`, `PositionRequest`, `ResumeRequest`, `Page`: limits, filter-bound cursors by count or by position, `response_format`, the size budget), exit codes as actionable tool errors (`ToolError`), the standard server instructions, a late write's check (`SendDeadline`, §1.9), a long read's budget and an offset walk's rows (`ReadBudget`, `RowsSeen`, §1.9); a core that builds for WebAssembly, a `stdio` feature (`<bin> mcp` on rmcp), a `wasm` feature (the toolset as a self-contained WebAssembly module on a raw ABI, `HostTransport`, and the reference JavaScript host `js/pk-host.ts`) and a `test-util` conformance check | per-CLI MCP wrappers, the `cli-mcp` server's one generic passthrough tool per CLI, and per-CLI `wasm-bindgen` glue |

Each crate is small and independent; a CLI adopts them piecemeal. Provider
scraping/session logic (tojfl's DNN dance, xfin's browser-session replay) stays
in each CLI/SDK — cli-common owns *surface* and provider-free *mechanism*
(`pk-cli-browser` knows how to read a session out of a browser; which host,
key or cookie holds it is the CLI's), not *providers*.
An ArcGIS server is a protocol many providers share, so `pk-cli-arcgis` is mechanism.
Which county, which layer and which of its columns are the CLI's. Aura is the same:
`pk-cli-aura` speaks it for any Experience Cloud site, and the site's host, its Apex
classes and the calls a CLI allows are the CLI's.

### 2.1 State in the owner's Drive (`pk-cli-drive`)

For a CLI whose own state (a registry, notes, settings shared across
machines) lives in a cloud-drive folder the owner already has, rather than
in `~/.config`. The crate owns the mechanism; the CLI owns its layout (which
files, which folders) and its data contract.

**Two ways at one folder.** `Backend::Mount(path)` is a local directory — a
Drive-for-desktop mount or any folder. It is fast but can go stale without
saying so (a plain directory left where a mount used to be accepts writes and
syncs nothing; a lazily-materialized mount answers "no such file" for folders
the remote has), so a CLI certifies a mount before trusting it.
`Backend::Drive` and `Backend::CachedDrive` (feature `google`, below) reach a
folder through the Google Drive API, `gdrive:<profile>/<folder id>`: slower,
but authoritative and immune to mount health. When both are configured, the
Drive folder is used for every state operation. A missing file is `None` and
a missing folder lists empty; every other failure is exit 5, never an empty
result. A move to a computed name uses `move_no_clobber`, which refuses an
occupied destination with exit 2 and both files untouched. `delete_file`
removes one file and answers whether one was there (`false`: none). It
refuses a `rel` that names no file under the root (empty, absolute, a
trailing `/`, `.` or `..`) with exit 2 before anything runs, and never
removes a folder: a mount refuses one with exit 2, and Drive, which answers
a folder as no file, gives `false`.

**The read cache** (`CachedRemote`, the default in front of a remote) is a
per-machine accelerator, never a second source of truth:

| Rule | |
|---|---|
| Write-through | every write hits the remote first; only on success is the cache updated (content stored, or for a delete the file's copy dropped; listings dropped). A `--no-cache` run bypasses reads only; its writes still update the cache |
| Freshness tiers | a copy within the TTL (900 s) is served; past it but within the staleness bound (24 h) it is served at once with a `note:` on stderr and refreshed in the background; past the bound, or with nothing cached, the read fetches before the command continues |
| A write is never undone by a refresh | each write bumps a generation counter under a lock; a fetch stores its result only if the generation is unchanged since before it read |
| A write never derives from an unconfirmed stale copy | before a write, every copy the command was served stale is re-read; if one changed, the write is refused, nothing written, the cache now current |
| Fail-open | a cache miss or disk error falls through to the remote; an unreachable remote with a cached copy serves the copy with a stderr warning |
| Answers say where they came from | `CachedRemote::reads` (and `Backend::reads`) counts what one handle's reads were answered from: the cache, of that how many past the TTL and how many because the remote failed, and the remote; with the age of the oldest copy served |
| Bounded background work | the refresh is a detached child (`<bin> <command> --revalidate-file=<rel> --remote-spec=<spec>`, null stdio, own process group) whose remote calls fail once the revalidate timeout (120 s) is spent; a per-entry marker stops duplicates |

Location `$XDG_CACHE_HOME/<bin>/<slug>-<hash>/` (else `~/.cache/<bin>/…`),
directory `0700`, files `0600`. The knobs are one `CachePolicy`, resolved
once and passed to the cache, to `background_revalidator` and to the
child's `run_revalidation`. `CachePolicy::from_env(bin)` reads environment
variables with the binary's prefix: `<BIN>_NO_CACHE`, `<BIN>_CACHE_TTL`
(`0`: every read fetches), `<BIN>_CACHE_MAX_STALE` (`0`: no stale serving),
`<BIN>_CACHE_REVALIDATE_TIMEOUT`, `<BIN>_CACHE_NO_REVALIDATE`. A `--no-cache`
flag sets `bypass_reads` on the policy; nothing is exported to the
environment.

A CLI that uses the cache:

- accepts the hidden revalidate arguments on one command
  (`cache::REVALIDATE_FILE_ARG`, `REVALIDATE_LISTING_ARG`, `REMOTE_SPEC_ARG`)
  and calls `cache::run_revalidation` with a remote, cache dir and policy
  built by the same code that built the parent's, so the child reads the
  same Drive folder under the same bound;
- builds one `CachedRemote` per command (a refused write keeps refusing
  through the same handle; the remedy is a rerun);
- documents the stale-write refusal as an exit-1 case: the remote answered,
  so it is not exit 5, and rerunning at once is safe.
  `cache::is_stale_write_refusal` recognizes it;
- passes store-relative `rel` paths it built itself. The mount backend
  joins them onto the root as given, so text from outside (a user-typed
  name, a provider's filename) is sanitized before it becomes a `rel`.

The crate needs Rust 1.89 (`File::lock`), above the workspace's 1.75 floor,
so adopting it raises the CLI's own minimum. `example-cli state
get|put|list|sync` is the worked example.

**Google Drive through its own API** (feature `google`). `google::Drive` is
a store in one Google account's Drive, behind the crate's `RemoteRead` +
`RemoteStore` interface, so `CachedRemote<Drive>` and
`Backend::Drive`/`Backend::CachedDrive` need nothing new from the CLI. It is
the crate's only remote: each CLI signs in with its own OAuth client, and
the tokens are vault entries, never a plain-text config. The rules:

| Rule | |
|---|---|
| A Drive profile is one Google account | its Desktop app OAuth client (imported from Google's JSON, by file or stdin, or copied from another profile or another family CLI's profile) and its token set are vault entries (`drive/<profile>/client`, `…/token`); the account's email verified at sign-in, the scopes granted and the client id are in `drive.json` beside the config. No default profile; a sign-in landing on another account is refused, naming `--account` to move the profile, and one that cannot see a folder the CLI requires (`DriveCli::require_folder`) is refused before anything is stored |
| Mountable commands | `drive login --profile <NAME>` (PKCE, loopback redirect, the browser opened by the command), `status` (`auth-status/v1`), `logout [--revoke] [--forget]`, `about`, `client import`, `folder create\|list`, `profiles list\|remove`, run by `DriveCli::run` with the profile the CLI resolved |
| A store is a spec | `gdrive:<profile>/<folder-id>[/<path>]` (`root` for My Drive); the folder and the path are checked once, so a wrong id or a missing path is exit 4, never an empty store or a second folder (`mkdir`, or `Backend::ensure_dir`, makes the path) |
| Paths, never guesses | paths resolve to ids through a map cached for the command; two items of one name are an error naming both (reason `duplicate_name`) |
| Writes replace in place | `files.update` keeps the id; never a second file of one name; every upload checked against Drive's md5; above 5 MiB a resumable session |
| Retries | 429, rate-limit 403s and 5xx, with backoff; a create whose answer was lost is looked up, not repeated |
| Tests | `google::fake::FakeDrive` (feature `fake-google`), reached by a binary through `<PREFIX>_DRIVE_TEST_ENDPOINT` (loopback only) |

`crates/pk-cli-drive/docs/google-drive.md` has the client registration, the
command table, the store's behaviour and the scope evidence.

### 2.2 Browser sign-in (`pk-cli-browser`)

For a portal a CLI cannot sign in to by itself: a bot check (Cloudflare
Turnstile, reCAPTCHA Enterprise, Akamai) stands in front of the password, or
the session only exists inside an OAuth single-page app. The owner signs in
on the provider's own page in a real Chrome window, password and MFA
included; the CLI reads the session the web app keeps out of that window
over the Chrome DevTools Protocol and stores it like any other credential.

**The surface.** `<bin> auth login --browser [--fresh-profile]`, the flags
being `pk_cli_browser::BrowserArgs` flattened beside `LoginArgs`. It takes
no other credential source: `--browser` with `--stdin`, `--from-env` or
`--op` is exit 2, decided before any keychain or network work, and so is
`--fresh-profile` without `--browser`. That second rule holds beside a CLI's own
conflicts on `browser`: clap counts a `requires` as satisfied when the required
argument conflicts with one given, so `BrowserArgs` checks it again as it is
read from the matches, and a CLI adds nothing for `fresh_profile`.
`<bin> auth logout` calls
`pk_cli_browser::forget_named_profile(BIN, storage)` with the profile's
storage name (§2.5), or `forget_profile(BIN)` in a CLI with no profiles, so a
logout signs the browser out too. After the capture the CLI verifies the session with one provider read
and stores it as one keychain item (§1.7), as a `--stdin` import of the same
value would. The exception is a read that cannot decide, below.
`auth status` reports `method: "browser-session"` and
`browser_profile`, from `pk_cli_browser::named_profile_exists(BIN, storage)`
(`profile_exists(BIN)` in a CLI with no profiles), and
`info.auth.login_hint` is `<bin> auth login --browser`. The manual path
(`--stdin` with a value copied out of DevTools) stays as the fallback for a
machine without Chrome.

**When the read cannot decide.** A read that refuses the session stores nothing,
and each CLI decides what counts as a refusal. A `--stdin` import also stores
nothing on any other unproven read, because the value can be piped again. A
window capture cost the owner a password and a code, so an inconclusive read (a
429, a 5xx, a dropped connection, an empty or unparseable answer, an edge block's
HTML page) depends on what was captured:

| The captured value | On an inconclusive read |
|---|---|
| Can only be this sign-in's: a token in site storage cleared at launch (`clear_site_storage`), or a signal that exists only once signed in, read from a scratch profile | Store it and warn. No copy survives the run, so it cannot be read again. A bad stored session costs the same one further sign-in that discarding it would |
| Could predate the sign-in: a cookie in a kept profile, or a cookie the site also sets for a visitor | `Confirm::Undecided`, with a reason worded as the Secrets row says. The crate keeps the tab and the jar and asks again after a backoff of 6 s, doubling to 60 s, or longer if the provider's `Retry-After` asks, up to five minutes, with one last ask at the deadline. The first such answer prints one status line saying Ctrl-C ends the wait. A provider that recovers finishes the sign-in. Storing could keep a stale or anonymous jar. In a profile without the restore preference, `Confirm::Fail` would lose a session cookie, which does not survive the stop (a profile used with `Launch::sign_in_without_port` can carry it to the next launch), so keep it for an answer no later poll can change. If the wait runs out with every pending capture undecided, `BrowserError::Undecided` is exit 5: that capture is not handed over, a session cookie is gone (in a profile without the restore preference), and the sign-in may have to be repeated. A pending capture a person has yet to finish makes it `TimedOut`, exit 3 |

A provider whose edge challenges every read from outside a browser never lets
that wait finish. A CLI that has recorded this may store on the challenge and warn
only if its readiness signal exists only once signed in ("Choosing the readiness
signal", below), and it must clear or ignore prior cookies or use a scratch
profile, so the value can only be this sign-in's. A visitor's cookie or one kept
in a profile would close the window while the owner is still typing, and store
what the table says must not be stored. Otherwise it keeps waiting, and its reason
names the other routes.

A 403 is not automatically a refusal, though `json_response` maps it to exit 3. A
read that decides a session uses `pk_cli_http::inconclusive` first, or
`HttpResponse::inconclusive` on the transport seam (§2.3), which names a 429, a 5xx
and a 403 with an HTML page and carries the `Retry-After`, and judges any other
answer by the provider's own rule. A 2xx alone is not acceptance, because an edge
interstitial or an app's shell page can answer 200 to anyone. Those helpers read
the status and headers only, so the hook looks in the body for what only a
signed-in answer has. A parseable answer the provider gives an anonymous visitor is
that provider's refusal and answers `NotYet`. `Undecided` is for a 2xx that is
empty, unparseable or an edge page. Where a provider's shell page looks the same to
a visitor and from an edge block, the CLI records which it is in its `docs/api.md`.

A stored, unverified session exits 0, because the session is stored, and its login
result says `verified: false` (§1.4). The stderr warning prints even under `-q`, names the cause, says
the session is unverified, and names the way out: `<bin> auth login --browser
--overwrite`. When the cause is an edge block it says first that a new sign-in may
not clear it, because the block is on the client rather than the session, and to
wait or try another network. An `auth status` that makes no provider read reports `session_valid`
from local facts (an expiry, a refresh token), so an unverified session can read
as valid until a read says otherwise.

An unverified session never replaces a working stored one without `--overwrite`,
and a CLI settles that before a sign-in is spent: with a session stored and no
`--overwrite` it refuses before Chrome opens. A CLI that lets a sign-in run beside
a stored session, because a read may show the stored one is dead, keeps the
stored one when it cannot tell. It stores nothing, exits 5 and says so.

```rust
use pk_cli_browser::{Capture, HostRule, Launch, DEFAULT_TIMEOUT};

let capture = Capture::new("Example", HostRule::exact("app.example.com")?)
    .expression("localStorage.getItem('session') || null")
    .hint("password and the texted code");
let session = pk_cli_browser::capture(
    Launch::new(BIN)
        .url("https://app.example.com/login")
        .fresh_profile(args.browser.fresh_profile)
        .quiet(common.quiet),
    &capture,
    DEFAULT_TIMEOUT,
)?
.into_value();
```

| Rule | |
|---|---|
| A plain Chrome | launched with only `--remote-debugging-port=0` (Chrome picks the port and writes it to `DevToolsActivePort`), the profile as `--user-data-dir`, `--no-first-run` and `--no-default-browser-check`. No automation flags, so `navigator.webdriver` is false and bot checks see an ordinary browser; no service-disabling flags either, which Turnstile reads as automation. The owner clicks; the crate never drives a provider's page. The one page it drives is Chrome's own startup settings, once per profile, for `Launch::sign_in_without_port`, whose sign-in window is launched without `--remote-debugging-port` (below) |
| Which Chrome | `<PREFIX>_CHROME` (`SFI_CHROME`, `M1F_CHROME`) when set, else the standard macOS app paths (Chrome, Chromium, Edge; also under `~/Applications`), then the Linux ones |
| Start pages | `Launch::url`, once per tab, in the order the tabs open: an `https` URL, or `http` on `127.0.0.1` or `localhost` for a page the CLI serves itself (a sign-in's start page). Anything else, a string Chrome would read as a switch included, is `BrowserError::Invalid` before anything starts |
| The kept profile | Chrome runs in `<data dir>/piekstra.<bin>/browser-profile`: `~/Library/Application Support/piekstra.<bin>/browser-profile` on macOS, under `$XDG_DATA_HOME` (or `~/.local/share`) elsewhere. A brand-new profile is an unknown device, so each sign-in in one costs a password, a texted code and a bot check, and the sessions captured from many providers last under an hour. The kept profile keeps the provider's own cookies between sign-ins (its "remember this device" cookie, its single-sign-on session, a bot check's clearance), so a re-login often needs no input: the window opens, the app loads signed in, the capture is read and the window closes. It is created `0700` with any missing parents, and a launch is refused (`BrowserError::Profile`: repair needed) when it is a symlink, is not the current user's or is not `0700`. The `Browser` guard's drop stops Chrome ("Stopping Chrome", below) and leaves the profile. macOS and Linux only (the run lock is `flock(2)`, Chrome's lock a symlink): elsewhere every sign-in uses a scratch profile, with a one-line note on stderr |
| Stopping Chrome | Chrome holds a cookie it just received in memory until a periodic commit or a normal exit, and SIGTERM skips the exit's write. So the guard's drop on a kept profile sends `Browser.close` over the debug port and waits for Chrome to exit, 5 s in all, connecting included. A dead connection or a refusal goes straight to SIGTERM, a Chrome still running at the bound gets it then, and SIGKILL follows 3 s later. DevTools has no call that only flushes the cookie store. Through the guard, in headless Chrome 156 on macOS, a persistent cookie written 0.1 s before the drop reached the next launch in 20 of 20 runs (2 of 20 with SIGTERM), and one written 3 s before in 20 of 20 (4 of 20). In a profile without the restore preference, a session cookie reached no later launch by either route, so a cookie lasts only if the provider gives it an expiry. A profile used with `Launch::sign_in_without_port` continues where it left off from then on, so its session cookies can carry over to later launches. The bound: the exit takes about 80 ms, and took up to 2.6 s with 16 CPU hogs on 10 cores, so 5 s is about twice the slowest. The exit ends the wait, so the bound costs time only when Chrome is stuck: a Chrome that answers and does not exit holds the CLI for about 8 s (3 s with the signals alone), a stopped one for about 6 s (3 s), and 11 s is the ceiling. `Browser.close` also passes a page's `beforeunload` handler, where SIGINT, which keeps the cookie too, stayed stuck on it past 15 s. A terminal's Ctrl-C reaches Chrome as well as the CLI, and Chrome starts a normal exit of its own: the close lets it finish (the cookie survived 10 of 10 runs), where an immediate SIGTERM cut it short (1 of 10). A scratch profile skips the close, since its cookies are removed with it. The close comes before the storage removal and its check for a running Chrome ("Tokens in site storage", below), so the removal also takes what Chrome writes to its site storage as it exits. All of this is measured headless, with a mock keychain. Not measured in a visible window: whether `Browser.close` quits a macOS Chrome whose last window the capture just closed, how long a long-used profile takes to write on exit, and the write of a cookie under the real "Chrome Safe Storage" key. A visible Chrome that does not quit in time gets the signals 5 s later, and can lose the cookie |
| The trade | a kept profile on disk, for far fewer sign-ins. Between runs the profile holds the provider's session cookies, encrypted at rest by Chrome (on macOS with the "Chrome Safe Storage" key in the login keychain; on Linux with the desktop keyring, where there is one), and whatever the site keeps in `localStorage`, which Chrome does not encrypt, so the `0700` mode is what protects it. `auth logout` removes it, `--fresh-profile` avoids it, and a CLI whose provider keeps tokens in site storage keeps only the cookies (below). The crate writes nothing into it but its own `pk-cli-browser.lock` (the run lock and the record of the programs that ran in it, paths only), and removes nothing outside it. With `Launch::sign_in_without_port` it also, once per profile, sets Chrome to continue where it left off (through Chrome's settings page) and removes `Default/Sessions`, the tabs that launch saved. That preference stays for every later launch, so the provider's session cookies stay on disk between runs and the last run's tabs reopen; `auth logout` (`forget_profile`) undoes it |
| Tokens in site storage | `Launch::clear_site_storage(true)`, for a CLI whose provider keeps tokens in site storage, such as a token bundle with a rotating refresh token in `localStorage`. A kept profile retains that storage. On the next launch the site's own script can read the stale bundle and present the retired refresh token, so reuse detection revokes the whole token family; a capture can read the stale bundle; and the refresh token sits unencrypted on disk between runs. Removing the bundle from the page as it is read does not solve this: the removal may not reach disk before Chrome stops, and an expression can be evaluated more than once, so a lost answer loses the bundle. With the option on, the profile keeps its cookies and never its site storage: `Default/Local Storage`, `Session Storage`, `IndexedDB`, `WebStorage` (storage buckets, each with its own IndexedDB, Cache API and file system), `Service Worker` (the Cache API and the workers), `File System` (the origin-private file system) and `databases` (Web SQL, in a Chromium old enough to have it). They are removed once the run lock is held and no Chrome is running there, before Chrome starts; if that fails the launch is `BrowserError::Profile`, naming the path, and no Chrome starts. They are removed again, best effort, once the guard has stopped Chrome on drop, with a warning on stderr for what would not go. A crash or a second Ctrl-C skips that, and the next launch's removal covers it. The guard knows only that the process it spawned has ended, and the browser may be another one (a wrapper that does not `exec` it, a relaunch to update in the window), so the close checks Chrome's lock as a launch does: a Chrome still running in the profile keeps its storage, with a warning on stderr, and the next launch refuses until that window is closed, then clears it. A symlink at one of those paths, or inside them, is removed as a link and its target never touched; a `Default` that is a symlink, is not a directory or is another user's refuses the launch. The cookie store and the rest of the profile stay, including the HTTP cache, which a page reads only by asking for a URL again. Only `Default` is cleared: a Chrome profile the owner adds in the window keeps its storage. A scratch profile is unaffected. A provider whose session lives in cookies leaves the option off; one that remembers the device in site storage sees an unknown device each time |
| One sign-in at a time | a sign-in holds an advisory lock (`flock`) on `pk-cli-browser.lock` in the profile for its whole run and unlocks it explicitly on drop, since a process another thread is spawning holds a copy of the descriptor until it execs; the kernel releases it if the process dies, so it is never stale, and a second sign-in is refused (`BrowserError::ProfileInUse`) before anything launches. Chrome's own lock is checked too, since a Chrome can outlive its CLI: a `SingletonLock` naming a live pid whose program is a Chrome refuses the launch (`ProfileInUse`: close that window). A program is a Chrome when the profile's record names it, or when it is named like the Chromium family (`Google Chrome`, `Chromium`, `chrome`, `Microsoft Edge`, `msedge`); it is read with `proc_pidpath` on macOS and `/proc/<pid>/exe` on Linux, and one that cannot be read counts as a Chrome. The record is in `pk-cli-browser.lock`, one absolute path per line: each sign-in that opens the profile replaces it with the resolved path of the program it spawns, and once Chrome is up adds the program the pid in Chrome's `SingletonLock` runs, which covers a launcher that starts the browser under another program (Linux's `google-chrome` script, a wrapper in `<PREFIX>_CHROME`). A later launch and a logout compare against that record, so a browser picked with `Launch::chrome` or `<PREFIX>_CHROME` is known even when the next command runs without them and the message names the `SingletonLock` to remove by hand if no Chrome is in fact open there. One naming a pid that is gone, or that now runs another program (a pid reused after a reboot, which would otherwise lock the profile out), is stale: it, the `SingletonSocket` and `SingletonCookie` links (the links, not their targets) and the old `DevToolsActivePort` are removed before Chrome starts, so the new debug port is the one read. The host in the lock is not compared: a Mac's host name changes with its network |
| A first sign-in without a debug port | `Launch::sign_in_without_port(SignInWait::new(domain, cookie))`, for a provider whose bot check refuses a sign-in made in a window with a debug port. On one bot-managed site, 2 of 3 sign-ins in a window with `--remote-debugging-port` were refused and 0 of 3 in a plain window; a port opened later on the signed-in session was never refused. One blocked sign-in sent over plain HTTP was refused before any password check, and the next browser sign-in on that account was refused too, so a failed attempt raises the risk score. In the kept profile, holding the run lock throughout, `spawn` first makes the profile restore its last session once (`session.restore_on_startup = 1` in `Default/Secure Preferences`, which Chrome signs, so a value written into the files is undone: Chrome is launched with a port on `about:blank`, `chrome://settings/onStartup` is opened, the "Continue where you left off" radio is clicked by its value, Chrome is closed over the port and the file read again; if it still does not say so, the launch is `Profile` (exit 1), naming how to set it by hand; the tabs that launch saved are removed). It then notes the newest sign-in cookie in the profile's cookie database, opens a plain Chrome (no port, no automation flag) on the start pages, and reads the database every 2 s with `sqlite3 -readonly` on an `immutable` URI, names and creation times only, until the cookie is newer, Chrome quits, the limit passes (the capture's timeout unless `SignInWait::within` says) or Ctrl-C. Chrome commits cookies in batches, so a sign-in shows after about 30 s, at once if the owner quits. Chrome keeps a cookie's creation time when it is overwritten with the same value, so a sign-in shows only through a cookie whose value changes. That Chrome is quit with SIGINT, which saves the session as Cmd+Q does; SIGTERM records a crash and loses it, and an AppleScript quit would quit every Chrome. It gets 30 s, then the launch is `Launch` (exit 1) and Chrome is left for the owner; a recorded crash is `Launch` too. A browser still running in the profile once the process launched has exited (a wrapper, a relaunch to update), after either window, is `ProfileInUse`, and no further Chrome starts there. No newer cookie by the limit is `TimedOut`, a quit with none is `WindowClosed` (exit 3). Without `sqlite3`, or with a database unreadable before the window opens, the wait is for the owner to quit Chrome, and the capture decides. Then the usual port launch restores the session. A scratch profile is refused (`Invalid`), since it is gone before the second launch |
| `--fresh-profile` | `Launch::fresh_profile(true)`: one sign-in in a scratch profile instead, created `0700`, exclusively, under an unpredictable name in the temp dir, checked to be a private directory before Chrome starts, and removed when the guard drops, after Chrome is stopped. The provider sees a new device; the kept profile is neither read nor changed |
| Logout | `pk_cli_browser::forget_profile(bin) -> Result<bool, BrowserError>`, or `forget_named_profile(bin, storage)` in a CLI with profiles, removes the kept profile (`true` when there was one). It removes that directory only (a link inside is removed, never its target), and refuses while a sign-in or a Chrome is using it (`ProfileInUse`), or when the path is a symlink, not a directory or another user's (`Profile`). A CLI clears its keychain items first, so a refusal leaves the rest of the logout done. It removes the owner's real profile, so the logout takes it through a seam the CLI's tests fill with `forget_profile_in` or `forget_named_profile_in` (below) |
| Reporting it | `pk_cli_browser::profile_exists(bin) -> Result<bool, BrowserError>`, and `named_profile_exists(bin, storage)` for a named profile, for `auth status`: `true` when the profile directory is there, which says a profile is kept, not that anything is signed in there. They take no lock, so they answer while a sign-in runs, and they create nothing. Their refusals are `forget_profile`'s: `Profile` when the path is a symlink, not a directory or another user's. They read the owner's real data dir, so the status takes them through a seam the CLI's tests fill with `profile_exists_in` or `named_profile_exists_in` (below) |
| Several accounts | a CLI that signs in more than one account at a provider (`rhd --profile`) keeps one profile per account with `Launch::profile_name(storage)` (`browser-profile-<storage name>` beside the default) and removes it with `forget_named_profile(bin, storage)`, so one account's sign-in never opens signed in as another. `storage` is the profile's `StorageName` (§2.5), never its name: 1 to 64 ASCII letters, digits, `-`, `_` or `.`, starting with a letter or a digit, checked and never rewritten. Case is kept apart even where the filesystem folds it (APFS, by default): each uppercase letter is written as `+` and its lowercase (`Alice` is `browser-profile-+alice`, `alice` is `browser-profile-alice`), and no name holds a `+`, so two names never share a profile |
| Exact hosts | a capture names the hosts it may be read from: `HostRule::exact` (one host) or `HostRule::domain` (a registrable domain and its subdomains). A page counts only when its URL is `https` on the default port and its parsed host matches label for label, never by substring: `example.com.evil.example`, `notexample.com`, `evil.example/?x=example.com`, `example.com@evil.example`, an `http` page and punycode look-alikes all fail. The expression also returns the answering document's own `location.hostname`, which must match too |
| What is read | a JavaScript expression evaluated in each matching page that answers with the session as a non-empty string once signed in (`null`, `undefined` or `""` before; a promise is awaited), and/or named cookies for `https` URLs on the capture's hosts, read from the browser's jar (`Storage.getCookies`, so `HttpOnly` cookies work) and chosen as the browser would send them, and/or a domain's whole jar (below). A capture is ready when a page on its hosts is open, the expression answers, every required cookie is set, the jar holds a cookie, a required request was seen, its watch window is over, and its confirm hook says so, checked in that order on each poll |
| The whole jar | `Capture::cookie_jar(domain)`: every cookie the browser would send to `domain` or a host under it (host-only and domain cookies on those hosts, a domain cookie on a parent, partitioned cookies only in their own first-party site), `HttpOnly` included, matched label for label so `notexample.com` and `example.com.evil.example` never count. Path is not filtered: a CLI replays the jar to API paths the crate does not know, and the three CLIs that keep a jar all drop the path. `domain` must be one the capture's hosts are on, so a capture never reads another site's jar; it may be wider than the hosts (`HostRule::exact("www.example.com")` with the jar of `example.com` takes the login host's cookies without ever touching its page). Handed over as `Captured::jar()` (name, value as a `Secret`, domain, host-only, path) and `Captured::cookie_header()`, one `Cookie` header value, longer paths first; two cookies of one name are both kept, as the browser would send both |
| The CLI's check | `Capture::confirm(hook)`: for a site whose cookies exist before sign-in finishes, the CLI checks the candidate with one provider read of its own, on each poll once everything else is ready and before any tab is closed. `Confirm::NotYet(reason)` leaves the tab open and asks again next poll (the last reason is in the timeout error), `Confirm::Undecided { reason, retry_after }` does the same after a backoff for a read that could not decide ("When the read cannot decide", above), `Confirm::Ready` closes the tab and hands the capture over, `Confirm::Fail(err)` ends the wait as `BrowserError::Handler(err)`. It works the same in `wait`, `wait_each` and `capture`. The crate only calls the hook; the request is the CLI's own, and the hook bounds it with a timeout, since the poll (and Ctrl-C) waits for it |
| Watching requests | `Capture::request(url)` waits for the first request the capture's pages make to `url` (an `https` URL on its hosts; that path or one under it, any query) and hands over its method, its URL without the query, and the headers the page set, values as `Secret`s. `Capture::optional_request(url, within)` does not wait for it: once everything else is ready, the tab is held open up to `within` for it. `Capture::request_log(domain, during)` logs each page load, XHR and fetch to `domain` once per method, host and path, with the first response's status and content type and no header, body or query, holding the tab open `during` once the rest is ready so the owner can use the app. Only requests made by a document on the capture's hosts count |
| Reading what the owner looks at | `Capture::responses(domain, paths, during)` keeps the responses the capture's pages load from `domain` (or a host under it, `https` on the default port) on the named path prefixes: page loads, XHRs and fetches only, bodies and all. It is for a provider whose terms allow a person but not a bot: the owner signs in and goes through the pages, every request is the page's own, and once a load finishes the watch reads its body from the browser's own buffer (`Network.getResponseBody` in the page's session), which sends nothing to the site. The tab is held open `during` once the rest is ready, or until `pk_cli_browser::finish()` ends the windows held open then (a CLI can let the owner press Enter when done); `finish` ends `request_log` and `optional_request` windows too. Bounded to 500 responses, 10 MiB a body (which keeps the read under the websocket's frame limit; a load already larger on the wire is not read) and 200 MiB in all. A load is counted in `responses_skipped` when it does not fit, when the browser no longer holds its body or does not hand it over in time, when it is still loading at the read, and when the watch reconnects while it is in progress, with a status line so the owner can reload those pages. The confirm hook never sees the responses: they are attached once it passes. A page opened in a new tab is watched from the next poll, so what it loads in its first seconds can be missed. The window starts once, the first time the rest is ready, so a capture whose pages need a sign-in makes the sign-in part of being ready (an expression or a cookie only a signed-in page has). However a watch window ends (it runs out, `finish`, the owner closes the window, or the deadline), the capture is handed over with what was kept and what its gates last read, even when the tab has left the capture's hosts, as long as the confirm hook (if any) passes it: a tour the owner went through is not lost to a timeout or a closed window. A hook that does not pass it hands over nothing, and the wait ends as it would have |
| The user agent | `Capture::with_user_agent()` also reads the browser's `User-Agent` (`Browser.getVersion`, browser-level), for a site that binds its session to the browser that earned it (a Cloudflare clearance cookie) |
| A light footprint | the page list, the cookies and the user agent are browser-level calls no page can observe. The expression runs only in pages on the capture's hosts, never on a login host where the bot checks run, through a flattened target session, with no `Runtime.enable`. `Network` is the one domain ever enabled in a page, and only for a capture that watches requests: only in pages on its hosts, from a separate connection that stays open between polls (network events reach only a connection that is attached), that detaches from a page as soon as it leaves those hosts, and that asks for no request bodies. A capture that keeps responses also reads each kept body with `Network.getResponseBody`, from the browser's own buffer after `loadingFinished`. The crate sends no request of its own |
| The tab is closed | the moment a capture is read, every page on its hosts is closed, before anything else happens, so the web app cannot renew, and so rotate, the token it just handed over. A watch window and the confirm hook come before the read, never after it: the session handed over is the one read, and confirmed, in the poll that closes the tab. A capture still in its watch window when the timeout comes is read and confirmed once more rather than lost. The one exception is a watch window that ends while no page on the capture's hosts is open (the owner went on to another host, closed the window, or every page went): its tab is already away or gone, so nothing is closed, and the capture carries the values its gates last read while the tab was on its hosts, which the confirm hook then decides on (a hook that cannot decide is asked once more at the last hand-over; one that does not pass hands over nothing, with a status line saying so), with what the watch kept. Its status line says so |
| Several providers | `Browser::wait_each` waits for several captures in one window, one tab each (their hosts must not overlap), and hands each over as it is read, so one provider's timeout never loses another's session |
| Secrets | values come back as `pk_cli_secrets::Secret` (redacted `Debug`/`Display`, zeroized on drop): the expression's answer, each named cookie, each jar cookie and the header built from them, each header value of a watched request. A watched request comes back without its query, and a request log holds no header, body or query. A kept response (`Capture::responses`) does hold its body, which can carry anything the site sent, a token included: it is not a `Secret` but a zeroized buffer (`Zeroizing<Vec<u8>>`, its `Debug` the length only), handed over in memory and never logged or written by the crate, and its URL comes without the query. The zeroizing is best effort, since the websocket message and the CDP client's parse of it are ordinary buffers (the text the body is decoded from is zeroized). A CLI names the paths that serve the data it needs, and treats a body as it would a `Secret` until it keeps only what it asked for. The crate never logs a value, never puts one on a command line and never writes one to disk (Chrome's own profile, above, is the one place a session touches it); status lines and errors name labels, hosts, URLs without a query and cookie names only, plus a confirm hook's `NotYet` or `Undecided` reason, which the CLI words the same way |
| Status lines | on stderr, suppressed by `-q`: `A Chrome window opened at the Example sign-in. Sign in there (password and the texted code); this waits for the session and captures it (up to 10 minutes; Ctrl-C cancels).`, then `Example: session captured, tab closed.` A capture that holds its tab open says so when the hold starts: `Example: keeping the tab open up to 25 seconds for the page to request www.example.com/bff/graphql before capturing the session.` A confirm hook's first `Confirm::Undecided` says so: `Example: the session could not be confirmed yet: GET /api/me answered HTTP 503. The window stays open and this keeps trying. Ctrl-C ends the wait.` |
| Errors | every call returns a `BrowserError`, which `?` turns into the family's `CliError`. `Undecided` (the wait ran out with every pending capture's read unable to decide) is exit 5. `TimedOut` (after `DEFAULT_TIMEOUT`, 10 minutes, unless the CLI passes another) and `WindowClosed` are exit 3, naming what was seen (no page on the host was open, the page held no session yet, the expression threw, which cookie was missing, that the jar was empty and which cookie names it held, which request was never made, the confirm hook's last `NotYet` reason) and the command to re-run (`<bin> auth login --browser`; `Launch::login_hint` overrides it). `Canceled` (`browser login canceled`), `ChromeNotFound` (naming `<PREFIX>_CHROME`), `Launch`, `Profile` (the kept profile needs repair: not a private directory of the user's, it cannot be located, created or removed, or its site storage cannot be removed, or it cannot be set to restore its last session for `Launch::sign_in_without_port`; naming its path and the fix), `ProfileInUse` (another sign-in or a running Chrome has it: wait, or `--fresh-profile` except with `Launch::sign_in_without_port`, which needs the kept profile) and `Invalid` are exit 1, and `Handler` passes the CLI's own error through: the `wait_each` handler's, or a confirm hook's `Fail`. A CLI branches on the variant: on `ChromeNotFound` it can point the owner at its `--stdin` path |
| Ctrl-C | the crate installs one process-wide handler: the first Ctrl-C ends the wait, so the guard drops and cleans up; a second, at any point in that, kills Chrome, removes a scratch profile (the kept one stays) and exits 130; with no window open, Ctrl-C exits 130 as it would without a handler. A CLI with its own handler sets `Launch::ctrl_c(false)` and calls `pk_cli_browser::cancel()` from it |

**Choosing the readiness signal.** A capture is read once and its tab
closed, so the signal must exist only after sign-in: the access token inside
the stored session (`v && v.includes('access_token') ? v : null`), or a
cookie the site sets only once signed in. A cookie a site also sets for an
anonymous visitor is not a signal on its own: pair it with a `confirm` hook
that makes one provider read with the candidate and answers `NotYet` on an
auth error, as below.

```rust
use pk_cli_browser::{Capture, Confirm, HostRule};

let capture = Capture::new("Example", HostRule::exact("www.example.com")?)
    .cookie("https://www.example.com/", "sid") // set for visitors too
    .cookie_jar("example.com")
    .confirm(|candidate| {
        let header = candidate.cookie_header().expect("the capture reads a jar");
        let client = match client_with(header.expose()) {
            Ok(client) => client,
            Err(e) => return Confirm::Fail(e), // no later poll changes this
        };
        let answer = match client.get("/api/me").send() {
            Ok(answer) => answer,
            Err(_) => return Confirm::undecided("GET /api/me got no answer"),
        };
        // A 429, a 5xx or a 403 with an HTML page: the crate asks again after a
        // backoff, or after the provider's `Retry-After`.
        if let Some(said) = pk_cli_http::inconclusive(&answer) {
            return Confirm::Undecided {
                reason: format!("GET /api/me answered HTTP {}", said.status),
                retry_after: said.retry_after,
            };
        }
        let status = answer.status().as_u16();
        if !(200..300).contains(&status) {
            return Confirm::NotYet(format!("GET /api/me answered HTTP {status}"));
        }
        // A 2xx alone proves nothing: an edge page answers 200, and so can a visitor.
        match answer.json::<serde_json::Value>() {
            Ok(me) if me.get("email").and_then(|v| v.as_str()).is_some() => Confirm::Ready,
            Ok(_) => Confirm::NotYet("GET /api/me answered with no account in it".into()),
            Err(_) => Confirm::undecided("GET /api/me answered 200 with no JSON in it"),
        }
    });
```

**What stays in the CLI.** The provider knowledge (which host, which storage
key, cookie or jar, which start page, which request), the confirm read, and
storing the session. `Capture::validate` lets a CLI's unit tests check its
captures offline. The crate hands out no raw DevTools handle, since one would
bypass every rule above. What a CLI needs to watch in the window is a typed,
narrow capability instead: one request's method, URL and headers, or a log
of endpoints with no values in it. A CLI that needs something else from the
window adds another such capability here, not a handle.

**Testing the CLI's side.** Only the crate reads a `Captured` out of a
browser, so a CLI's unit tests build one by hand through the crate's
`test-util` feature, declared under `[dev-dependencies]` only (`pk-cli-browser
= { git = "…", tag = "vX.Y.Z", features = ["test-util"] }`, the same tag as
the dependency), which keeps it out of the binary the CLI ships.
`Captured::for_test(label, host)` starts a builder whose steps (`value`,
`cookie`, `jar`, `request`, `request_log`, `responses`, `responses_skipped`,
`user_agent`) set what each getter answers, ended by `build()`;
`JarCookie::for_test(name, value, domain, host_only, path)`,
`CapturedRequest::for_test(method, url, headers)`,
`LoggedRequest::for_test(method, host, path, kind, status, mime)` and
`CapturedResponse::for_test(method, host, path, kind, status, mime, body)`
build the parts. A real confirm hook never sees responses, so the
`responses` step is for testing the CLI's mapping of what it kept. Values go in as plain strings and come back as `Secret`s, normalized
as read ones are (method and host case, a cookie domain's leading dot, the
query cut), and an input no capture could hand over (a host that is not a
host name, a watched request off `https`) panics. The CLI runs its confirm
hook, and its mapping of a capture onto its own session, on these known
values.

The feature also moves the kept profile for a test. `auth logout` calls
`forget_named_profile(BIN, storage)`, which removes the owner's real profile,
so a logout test must never reach it: the CLI's logout takes that call
through a seam its tests fill (a closure the binary binds to
`|| forget_named_profile(BIN, storage)` and a test to
`|| forget_named_profile_in(&temp_dir, BIN, storage)`; `example-cli`'s
`logout_browser` is the worked example). `auth status` takes
`named_profile_exists(BIN, storage)` through a seam of the same kind
(`example-cli`'s `browser_profile_status`), filled with
`named_profile_exists_in(root, bin, storage)`. The `_in` calls look under
`root` instead of the per-user data dir, and `Launch::profile_root(root)`
does the same for a launch. A CLI with no profiles has `forget_profile`,
`profile_exists` and their `_in` forms, which take no storage name.
Without the feature nothing of it is compiled, so the crate's API
and behaviour are unchanged; `make test-util-check` builds, lints and tests
the crate both ways.

The crate needs Rust 1.85 (tungstenite 0.30). `example-cli auth login
--browser [--fresh-profile]` shows the flag check, the capture and
`clear_site_storage`, its `auth logout` the `forget_named_profile` call, its
`auth status` the `named_profile_exists` call, and its unit tests run the confirm
hook on a built `Captured`. Its demo portal has no read to verify a session
against, and its `auth status` method and `info` stay those of its password
login, so the verification, the `browser-session` method and the `--browser`
hint above are what a real CLI adds.

### 2.3 MCP tools (`pk-cli-mcp`)

The mechanism behind §1.9. A CLI writes one `Toolset` over the provider
calls and DTOs its commands already use; the crate supplies the
definitions, shaping, errors, instructions, the stdio server and the
conformance check.

```rust
use pk_cli_mcp::{parse_args, ListArgs, Page, PageRequest, Server, ToolDef, ToolError, ToolOutput, Toolset};

/// The provider seam: blocking HTTP natively, `fetch` in a Worker.
#[allow(async_fn_in_trait)]
pub trait Source {
    async fn items(&self, wanted: usize) -> Result<Vec<serde_json::Value>, CliError>;
}

impl<S: Source> Toolset for MyTools<S> {
    fn server(&self) -> Server {
        Server::new("svc", env!("CARGO_PKG_VERSION"), "Service", "svc")
    }
    fn tools(&self) -> Vec<ToolDef> {
        vec![ToolDef::read("svc_items", "List items", "Three or more sentences.")
            .input::<ItemsArgs>()          // #[derive(Deserialize, JsonSchema)], flattens ListArgs
            .output::<Page<ItemRow>>()]    // #[derive(Serialize, JsonSchema)]
    }
    async fn call(&self, name: &str, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let args: ItemsArgs = parse_args(args)?;
        let page = PageRequest::new(&args.list, &args.filters)?;
        let rows = self.source.items(page.wanted()).await?;   // CliError converts
        ToolOutput::new(&page.page(rows, "since/until")?)
    }
}
```

| Part | |
|---|---|
| Core (default features) | builds for `wasm32-unknown-unknown`: no Tokio, keyring, processes or blocking I/O (`make wasm-check`, in CI). `Toolset::call` is an `async fn` without a `Send` bound, so a single-threaded WebAssembly host awaits it directly |
| The provider seam | what the two hosts share stops at the provider. Natively (`stdio`) the `call` future is polled with **no Tokio reactor**, so blocking code works and reactor-bound code (async `reqwest`, `tokio::time`) panics; a Worker has no blocking I/O at all. A toolset meant for both awaits a provider trait (async methods, no `Send` bound) with one implementation per target; one that only runs natively may block in `call` directly. For an HTTP provider the per-target part shrinks to the transport: write the client once, generic over `pk_cli_core::transport::Transport`, give it `pk_cli_http::BlockingTransport` natively (its futures finish on the first poll; commands drive them with `pk_cli_core::block_on`) and `pk_cli_mcp::wasm::HostTransport` in the Worker; a client that signs with ES256 is also bounded on `PlatformSigner`, which both implement |
| The WASM boundary | MCP-shaped JSON, so a host passes it through: `tools_list_json` is the `tools/list` result (`{"tools": [...]}`), `call_tool_json(&toolset, &params)` the `tools/call` result (`CallToolResult` JSON, or a JSON-RPC error object for an unknown tool), `Server::server_info_json` and `instructions` the rest of what a server announces. Protocol-version envelope fields (2026-07-28's `resultType`, `ttlMs`, `cacheScope`, `_meta` identity) are the host's. The crate docs hold the full contract |
| `stdio` feature | the `mcp` subcommand: `McpArgs` (with `--list-tools`) and `run`, on the official Rust SDK (`rmcp` 3.8) over stdin/stdout. Each call runs on Tokio's blocking pool through the crate's own executor, outside any Tokio context, so blocking provider code (`reqwest::blocking`) runs unchanged and parallel read-only calls run in parallel |
| `wasm` feature | the toolset as a WebAssembly module for path B. `export_wasm!(factory)` exports ABI version 1 (documented in `src/wasm/mod.rs`): the module imports only five `pk_host` functions (`now_ms`, `random`, `fetch`, `sign_es256`, `log`) and exports `pk_describe` (serverInfo, instructions, tools), `pk_call`/`pk_poll`/`pk_complete`/`pk_drop` (a `tools/call` as a task the host polls while it settles the `fetch` and signature operations the task started) and buffer management. No `wasm-bindgen`: a module is one `.wasm` with no JavaScript glue, pinned by its SHA-256, and one host serves every module. The factory builds the toolset from the host's per-call config JSON (credentials from the Worker's secrets) and is also called with `null` to describe, so it must not fail; `pk_describe` and `pk_call` give every instruction and auth remedy the Worker's wording (credentials are Worker secrets, not `<bin> auth login`). `HostTransport` sends through the host's `fetch` (never following a redirect; the response's headers come back with it) and signs ES256 with its WebCrypto as a `PlatformSigner`, the client falling back to Rust where the host has none. A module's randomness and clock are `wasm::fill_random` and `wasm::now_ms` (`getrandom`'s `wasm_js` backend and `SystemTime` are unavailable). `js/pk-host.ts` is the reference host: it checks a module's imports, exports and ABI version, runs calls concurrently, caches imported keys per isolate, and replaces an instance that traps (a panic, logged first) with a fresh one. Build a module with `cargo rustc --lib --crate-type cdylib --release --target wasm32-unknown-unknown --no-default-features --features wasm`; `make wasm-host-check` runs `pk-cli-mcp-wasm-demo` that way under the host in Node. With `test-util`, `wasm::testing::call` runs a Worker toolset natively through the same ABI functions, the test answering each operation |
| `http` feature | `<bin> mcp --http --port <PORT>`: the `stdio` server's tools over stateless Streamable HTTP (rmcp's service, JSON answers, no sessions) for the Worker's tunnel to a portal CLI. It binds 127.0.0.1 only, with no flag for another address; refuses to start without a bearer token of 32 or more visible ASCII characters, from `<BIN>_MCP_TOKEN` or the keychain item `mcp-http-token`, exported as `HTTP_TOKEN_ACCOUNT` (`<bin> mcp --new-token` writes 256 random bits there, reads them back and prints them once, for the Worker's secret; it replaces a saved token only with `--overwrite`); `auth logout --forget` deletes that item and prints `forget_note(bin, token_removed)`, which is `stop_note(bin)` when an item went and otherwise says no item was held and a server on the variable keeps accepting it until it stops, since a running server keeps the token it started with and the variable is beyond the command, with the `launchctl bootout` command for the connector's agent on macOS; checks `Authorization: Bearer` in constant time, then `Host` (127.0.0.1 or localhost, on its own port if one is named) and refuses any request carrying `Origin`, so a DNS-rebinding page gets 403; answers only `POST /mcp` and sends no CORS header; lists and serves only read-only tools unless `--allow-writes`; answers a call still running after 120 s with an error, inside Claude's 240 s (`upstream`, retry later, for a read; `other`, outcome unknown, check before retrying, for a write, which may still land); logs refusals by reason, never a header value or an argument. Its start line names the version, and because the server outlives `self-update`, a CLI passes `restart_note(bin)` to `Updater::run_noting`, which tells the owner to restart it, on macOS with the `launchctl` command for the agent `connector/`'s README installs, and to install the new `.mcpb` for a Claude Desktop extension, which runs its own copy |
| `test-util` feature | `conformance::assert_conforms` (names, titles, all four hints, `requiresUserInteraction` on writes, three-sentence descriptions, a flat input object with every argument described, output schemas, definitions under 8,000 characters, stable order, the standard instructions) and `conformance::assert_fits` (a fixture-driven result is a success, under the size budget, and matches its output schema with no undeclared field), plus `conformance::call` and `block_on`. A dev-dependency only |

The crate needs Rust 1.88 (`rmcp`; `Waker::noop` in `wasm`). `example-cli
mcp` is the worked example for path A: a paged read (`example_devices`) and
a write (`example_device_rename`), its unit tests run the conformance check,
`tests/mcp_stdio.rs` drives the real binary over stdio as a client
would, and `tests/mcp_http.rs` drives `mcp --http` the way the Worker
does, including every refusal. `pk-cli-mcp-wasm-demo` is the worked example for path B's module.

### 2.4 OAuth sign-in (`pk_cli_auth::oauth`)

For a CLI whose provider offers OAuth 2 to a native app: a person signs in
in the system browser, the provider redirects to a listener on this machine,
and the CLI trades the code for tokens. RFC 8252's pattern, with PKCE (RFC
7636), `state`, and RFC 9207's `iss` when a server sends one. The crate owns
the mechanism; the endpoints (from the provider's metadata), the scopes, the
extra parameters (SMART's `aud`, RFC 8707's `resource`), whether to register a
client, and the keychain account are the CLI's or a profile crate's
(`pk-med-smart` in `piekstra/medical-common` builds SMART App Launch on it).

| Piece | What it does |
|---|---|
| `AuthorizationCodeFlow` → `PendingAuthorization` | binds the listener, draws a 32-byte verifier and `state`, builds the address; `wait_for_code` (or `wait_for_code_with`, which hands each refused stray answer's reason to the CLI to print, since the library prints nothing), then `token_request(&code)` with the same redirect and verifier. `redirect_uri(uri)` sends a registered `https` page as the redirect instead, for a provider that takes only `https` in production: the page sends the browser on to the listener with the query unchanged, and the listener checks `state` and `iss` as before. It needs exactly one fixed port, the one the page forwards to; a `uri` that is not `https`, has no host, names a user or carries a fragment, or a flow with no port or several, is exit 2 at `start` |
| `LoopbackListener` | `127.0.0.1`, a port the system picks (or the first free one of the ports a provider registered, `bind_first`), path `/callback`, redirect `http://127.0.0.1:<port>/callback` (the IP literal, RFC 8252 §8.3). Answers only `GET /callback` whose `Host` is its own; a favicon or a probe gets a 404 or 400 and the wait goes on, each connection on its own thread so a browser's idle speculative connection holds nothing up. A request head over 16 KiB is refused. The page holds nothing from the request, under `Cache-Control: no-store`, `Referrer-Policy: no-referrer` and `Content-Security-Policy: default-src 'none'`. Past the wait (5 minutes by default) it is exit 3 |
| `code_from_callback` | `state` compared in constant time; a missing or different one is refused as forgery, as is a parameter given twice, and the listener answers such a request with a page saying so and goes on waiting, so a reloaded old tab or a page elsewhere cannot end the sign-in. An `error` answer with this sign-in's `state` ends it, quoting the slug and description cut to printable text (no escape sequences), 200 characters at most |
| `OAuthClient<T: Transport>` | `token(endpoint, &ClientAuth, &TokenRequest)` and `register(endpoint, &ClientMetadata, initial_access_token)`, each one POST with `User-Agent: <bin>/<version>` |
| `ClientAuth` | `Public` (`client_id` in the body), `SecretBasic`, `SecretPost`, `PrivateKeyJwt` (an assertion the CLI signed) |
| `TokenRequest` | `authorization_code`, `refresh`, or any extension `grant` (RFC 7523's JWT bearer); a parameter that would replace the request's own is exit 2 |
| `TokenSet` | the one keychain item (`get_json`/`set_json`): tokens, `expires_at`, scope, ID token, `obtained_at` and the answer's other members. A renewal keeps what its answer leaves out: an unrotated refresh token, the scope, the ID token, SMART's `patient`. `Debug` shows no token; dropped strings are zeroed |
| `ClientMetadata`, `RegisteredClient` | RFC 7591: `native_public` (no secret, code and refresh grants), `jwks` for a key-bound registration; the issued client serializes into the same item as the tokens |
| `open_browser` | `open` or `xdg-open`, only for an `https` address or `http` to this machine. Print the address too |

Every endpoint must be `https`, or `http` to this machine for a test server;
anything else is refused before a request is built, as exit 5, since the
address comes from a provider. A token or registration refusal maps onto the
exit codes through `oauth::refusal`, and a 200 that carries an `error` instead of a token through the same table:

| Answer | Exit |
|---|---|
| `invalid_grant`, `invalid_client`, `unauthorized_client`, `invalid_token`, a bare 401 | 3, `Reason::CredentialRefused`: sign in again (at the registration endpoint, the initial access token or the client was refused) |
| `access_denied`, `invalid_scope`, a bare 403 | 3, `Reason::Forbidden` |
| 429, 5xx, a 403 page, `temporarily_unavailable` | 5, naming any `Retry-After` |
| any other 4xx (`invalid_request`, `unsupported_grant_type`, `invalid_redirect_uri`), or a 200 carrying an unknown `error` | 5, `Reason::BadRequest` |
| a 3xx | 5: no redirect is followed with a credential in the body |

A message quotes the OAuth slug and description, never the body otherwise
and never a URL past its origin. A renewal holds `RefreshLock` as §1.7 says
(the module docs show `renew` around `TokenRequest::refresh`); a sign-in calls
`before_signin` before the browser opens and stores through `store_signin`.
With profiles both check the profile as they store (§2.5).
`auth status` reports `method: "browser-session"`: a person must be at a
browser, as for a captured session. The tests run the whole flow offline: a
browser stand-in on the listener and a token endpoint behind `Transport`.

### 2.5 Profiles and the vault (`pk_cli_config::profile`, `pk_cli_auth::vault`, `pk_cli_auth::profile`)

**The rule (owner, 2026-12-11).** Every family CLI that holds an account or an
account's data is profile-based, so several accounts can be kept side by side, and
`--profile <NAME>` is **required** on every command that touches an account, its
credentials or its data.
There is no default profile, no "current" profile, and no environment
variable or config value that picks one silently, and a lone profile is
never picked for the caller. The reason: an agent calls a command thinking
it is for one account, and a default makes it act on another; the
separation between accounts is the point. A command run without
`--profile` fails at once (exit 2) with an error that lists the profiles
that exist, by name only, and says how to pass one. Commands that touch no
account stay usable without it: `--help`, `--version`, `info`,
`profiles list` (and the rest of `profiles`), `self-update`, `completions`,
`mcp`'s `tools/list`.

A CLI with no account and no account's data is outside the rule and has no
`--profile`: one that reads public records or nothing of a person's (`wx`, `tgt`,
`pbca`, `mdca`, `slca`), and `empower`, which has no code yet. A CLI that keeps an
account's data without a credential is inside it: `lnc`'s snapshot of a plan's
balances and `chse`'s folder of statement exports belong to an account, so each
profile has its own. For such a CLI, `profiles adopt <NAME>` is the same
`adopt_legacy` as for a sign-in, with no hook of its own; lnc and chse use it, not
an adopt of their own. `ProfileHost::legacy_credential` returns a marker for the data
kept before profiles while it exists (lnc: `snapshot.json`, the file's name in the
data directory; chse: `inbox`, the top-level setting), `adopt_legacy` records it in
the profile's entry and moves nothing, and the new profile `<NAME>` reads the data
where it is, so the release before still finds it. A removal hands it to
`remove_data` as `gone.legacy_credential()`
(`a_data_location_is_adopted_recorded_and_handed_to_remove_data`). The marker is a
name with no `/`, never a path: a value with a `/` is read as a vault entry, and the
part before the `/` is reserved as a storage name (`adopt_legacy`, `leftovers`). Adopt refuses a name that is a profile
already, so data never lands on a profile that has its own, and refuses a second
adopter. Before adopt, nothing reads that data: every command needs a profile, and
only the adopter reads it. For such a CLI, `legacy_credential` names the data's
location, not a credential; the name is kept for compatibility with the CLIs that
adopt a sign-in. The shared texts of `profiles add` and `profiles adopt`, and the
remedy of a missing profile, say "sign-in or data" so they fit both.

`profiles remove` never deletes files the person keeps themselves. What it removes
with a profile (`remove_data`) is what the CLI keeps for it, after the usual
confirmation: `lnc`'s snapshot is lnc's own copy of what it read, so remove deletes
it, the adopter's from before profiles included. `chse`'s inbox is the person's own
folder of exports, so remove forgets the setting that names it and leaves the folder
and its files as they are.

This applies to a CLI with one account too: its one account is a named
profile, so a second can be added later without any caller changing, and
no command ever acts on "whatever is configured".

| Piece | Where |
|---|---|
| The flag | `pk_cli_config::profile::ProfileArg`, `#[command(flatten)]` beside `CommonArgs`: global `--profile <NAME>`, no `env`, no default. A CLI with another sign-in command, or with commands that read an account without the flag, flattens `ProfileFlag<H>` with its own `FlagHelp` instead. `FlagHelp::SIGN_IN` is the one place the sign-in command is written: `--help` shows it, and `profiles add` fills in its `<NAME>` |
| The check | `ProfileArg::require(&config.profiles, BIN)` (or `profile::require`) at the top of every command that touches an account, before any keychain or network work, so a missing flag never raises a keychain dialog |
| The subcommand | `pk_cli_config::profile::command::{ProfilesCommand, run}`: `profiles list` (`profile-list/v1`), `add <NAME>`, `rename <FROM> <TO>`, `remove <NAME>` (asks; `--force`; exit 6 when it cannot ask), `adopt <NAME>`; `leftovers`, below; results are `profile-change/v1` (`action`, `name`, `from` on a rename, `kept_for` on a removal that left a sign-in another profile adopted: whose). A CLI that had profiles from its first release uses `ProfilesWithoutAdopt`, `run_without_adopt` and `require_without_adopt`, and no message names `adopt`. The CLI implements `ProfileHost`: load and save its config's `profiles`; `update`, which is required: a host over a `ConfigStore` file calls `update_in(store, \|cfg: &mut Config\| &mut cfg.profiles, change)`, the locked one, and only an in-memory test double calls `update_unlocked`; `type Help`, the `FlagHelp` its flag is declared with; and `remove_data`, which deletes what it keeps for a profile and then drops the config entry |
| Copying an app | `profiles add <NAME> --app-from <FROM>` gives a new profile the developer app `<FROM>` signs in through: its ids in the config and its secrets in the vault, never a sign-in, and never a value on the output (`profile-change/v1` adds `app_from` and `copied`, `{settings, secrets}` by name). For a CLI whose app is kept per profile (meta: one Meta app and one Threads app for every brand an owner runs). A CLI whose app is shared by every profile already (youtube's OAuth client) or that has none keeps the default `ProfileHost::copy_app`, which refuses with exit 2 and adds nothing. The host reads everything first, the vault's secrets with them, so the keychain asks at most once and before any change; refuses (exit 2) a source that holds no app; then calls `add` and writes the copies under the new storage name. Both names are checked before the host reads anything. An error after `add` is undone through `remove_data`. The profile is left listed only when that undo fails too; the copy's error then carries a note that says so and names `profiles remove`, and that command is its remedy when it had none of its own |
| Storage name | What a CLI keeps for a profile is keyed by the profile's storage name (`StorageName`), never by its name. See below |
| Where a credential lives | `pk_cli_auth::profile::Slot::of(&profiles, &name, "<entry>")`: the vault entry `<storage name>/<entry>` (one keychain item, the vault's key, for every profile), or, for the profile that adopted the pre-profiles sign-in, the keychain item it always used. It is an error for a profile that is not configured or whose storage name is damaged or another's, so neither reads as signed out and neither has a slot to write to. Read, write and delete with `Slot`'s own methods, which refuse or leave an entry another profile adopted ("Reserved names", below) |
| Writing config | A command that writes config, a per-profile setting included, calls `ConfigStore::update(\|cfg\| …)` and never `load` then `save` across a network or keychain call. `update` takes an OS advisory lock (`pk_cli_core::lock_file`, `File::lock`), loads the file under it, applies the closure, saves atomically only when the closure returns `Ok` and changed something, and releases the lock. The kernel drops the lock when its holder dies, so it cannot go stale. A contender retries every 25 ms for 10 s (`with_lock_wait`), then fails with exit 5 (retry), naming the lock file in the error and in its `lsof` remedy, having changed nothing. The slow work (a provider call, a keychain read) runs first, outside the lock; the closure re-checks what it relied on. A bare `save` takes no lock |
| Where the config lock lives | Preferred: the app's own config directory, `~/.config/<bin>/` (`~` from `HOME`, then `USERPROFILE`, as `token-refresh.lock`), so a config file linked into a dotfiles checkout leaves no lock file in the checkout. Where `~/.config/<bin>` is itself a link into one, the checkout is the app's directory and the lock is in it: ignore `*.lock` there. Fallback, with no home directory or where the lock cannot be created there: the config file's own directory, after its links are followed. Created `0600` (a wider one tightened), holds nothing, never removed. Where neither can hold it, an `update` whose closure changes nothing succeeds read-only, and one that changes something writes nothing and fails (exit 1) naming both. A preferred lock file that exists and will not open (one a root run left), or may exist in a directory this user cannot search, is an error, never a reason to fall back |
| Which lock a config gets | `<file>.lock` when the file is in the lock's directory (the usual `config.json.lock`), else `<file>.<hash>.lock`, FNV-1a of the file's canonical path: links followed in every component, a dangling one included, `..` resolved, and the part that does not exist yet appended. Every path to one file gets one lock, before and after its directory is created |
| Who the config lock excludes | **Only processes with the same home directory**, and only copies built on cli-common v0.50.0 or later: an older copy takes no lock. The usual config, `~/.config/<bin>/config.json`, is safe with no home directory too, because its fallback is the same `config.json.lock`. A config elsewhere (a linked file, `--config`, `XDG_CONFIG_HOME`) is not: a writer with another `HOME` (`sudo`, a sandbox, a container), with none, or unable to create the lock under it takes a different lock, and one of two updates can be lost with no error. Give every writer of such a config the same `HOME`. A lock beside the config file would not depend on `HOME`, but it would put an untracked file in a dotfiles checkout |
| Removing | `lock.forget_then(delete, drop_entry)` in `ProfileHost::remove_data`, where `delete` is `vault.remove_owned(gone)`: the entries under `gone.storage()` **and**, when `gone.legacy_credential()` is set, the adopted sign-in it names, which is under no storage name. An adopted keychain item is deleted from the keychain as well. It is §1.7's delete at once and again when the lock frees, then the config entry, with the lock still held. Stopped before that, the profile is still listed and the same command finishes it. `Vault::remove_owned` reports the vault's files that do not decrypt, which it cannot attribute. A browser profile is `Launch::profile_name(storage)`, removed by `forget_named_profile(bin, storage)` (§2.2). A CLI with one calls `pk_cli_auth::profile::remove_with_browser(&lock, gone, check, forget_browser, delete, drop_entry)` instead of `forget_then`: `check` stops it while everything is in place when the keychain would make the delete fail (`vault.read_key().map(drop)` where the delete lists entries, `vault.reachable()` where it goes by name); then it forgets the browser profile, since that is the step that refuses (a Chrome still open), and again under the lock just before `drop_entry`, for a sign-in that opened Chrome in between. For a CLI that keeps an account's data, `delete` removes only what the CLI keeps itself (lnc's snapshot); a person's own files are never deleted, so for chse's inbox folder only the setting is forgotten |
| Signing out | `auth logout` clears the named profile's session and browser profile, and with `--forget` its stored credential. It never removes the config file (`ConfigStore::clear`): that holds the other profiles and where each one's sign-in is kept, so without it none of them can be found again. The profile stays listed; `profiles remove` takes it off |
| Storing a sign-in | `pk_cli_auth::profile::store_signin(&lock, load, &started, store)`: under the refresh lock it reads the profiles again and stores only if the profile the command started for (`Profiles::stored`, read before the sign-in) is still there. One removed meanwhile, even if a profile of that name was added again, is exit 1 with nothing stored. A rename meanwhile changes nothing. |
| A `--browser` sign-in | `pk_cli_auth::profile::browser_signin(&lock, load, &started, capture, store, forget_browser)`, never `before_signin`, a capture and `store_signin` put together by the CLI: it waits for the lock, checks that the profile is still there before `capture` opens Chrome, stores as `store_signin` does, and, when the sign-in fails or is refused and the profile is gone, forgets its browser profile, which only `profiles leftovers` would find. If that fails too, the error says both. A sign-in that fails with its profile still there keeps the browser profile. The browser steps are closures, so `pk-cli-auth` does not depend on `pk-cli-browser` |
| Storing a renewal | `pk_cli_auth::profile::store_renewal(load, &profile, store)` inside the `grant` of `RefreshLock::renew`, which holds the lock already: the same check without taking the lock again. Never `store_signin` there: the lock is not reentrant, so it would wait on its own holder and lose the renewed session |

**A sign-in that is lost, and one that was not given.** The same failed read can
mean two opposite things, and a command that removes or replaces a sign-in has
to tell them apart:

| | Lost | Not given |
|---|---|---|
| What | the vault's key is gone or is no key, or the entry does not decrypt or parse | the keychain's dialog was denied (exit 1), refused or not answered (exit 3), or the keychain is out of reach (exit 5) |
| Reason | `vault_key_unusable` (`KEY_UNUSABLE`), `credential_unreadable` | `key_not_read`, `keychain_unreachable`; `CliError::key_not_given` |
| A logout, a removal | goes on: it can only be deleted | stops with nothing changed, so the same command can do it all later |
| A new sign-in | replaces a damaged entry; with the key lost it stops before it starts (`Vault::before_signin`), until the entries are removed | stops before it starts (`Vault::before_signin`) |

`Vault::held`, `held_json` and `Slot::held_json` answer `Held::{Nothing, Is, Lost}`
and give "not given" as the error, so no CLI matches on a reason or a remedy. An
entry in a format newer than the program is neither: the `parse` given to `held`
returns an error for it. `Vault::read_key` asks the same of the key alone, before
anything is removed and outside the locks; with nothing stored it reads no
keychain item. `Vault::before_signin` asks before a sign-in starts whether its
result can be stored. It reads a key that is there even with no entry left, as a
logout leaves it, and makes none.

**Waiting for the keychain, and what each end of it exits with.** A read by a
program with no grant raises a dialog. Where a terminal is on standard input,
output or error, somebody is there and the read waits for the answer, however
long. Without one it waits 60 s (`pk_cli_secrets::wait::UNATTENDED_WAIT`).
`<PREFIX>_KEYCHAIN_WAIT` changes that: whole seconds, `0` for no limit, anything
else is exit 2. `Vault::for_binary`, `keychain_for` and
`CredentialStore::for_binary` apply it; a server calls `bound_key_reads` with its
own wait, and `unbound_key_reads` takes it away. `auth key` without `--wait` waits
as long as the store it reads (`KeyStore::read_wait`). A process raises one dialog:
its bounded reads go one at a time, and after a wait ran out the later ones fail at
once until that dialog is answered. What it gave then is not kept, since the item
can have changed: the next read asks the keychain.

| What happened | Exit | Reason |
|---|---|---|
| the dialog is open and nobody has answered, with no limit | the command waits | |
| the dialog was denied, or the keychain is locked and cannot ask | 1 | `key_not_read` |
| a read with a limit ran out; `auth key` refused, denied, over its `--wait` or with `--no-dialog`; `profiles leftovers --no-dialog`, or over its `--wait` | 3 | `key_not_read` |
| the keychain is out of reach: the process outlived its login session, or has another `HOME` | 5 | `keychain_unreachable` |

A CLI's own documents name only the rows it can reach. **Do not run a command
again at once after `key_not_read`: each run raises another dialog.** The error
says so, and names `auth key` to run once. The dialog of a
process that ended may be gone; that of `pk-keyread`, a process of its own, stays,
and "Always Allow" there still grants it.

**`auth reset`** (`pk_cli_auth::reset::Reset`) removes everything the vault holds
and its key, under the refresh lock, reading no key: it is for the key that is
lost, when no entry reads. It is not a logout, which is one profile's. One vault
serves every `--config`, so it removes their sign-ins too. The question and the
document say that, that nothing is ended at the provider, and what else goes: the
Drive sign-ins of `pk-cli-drive`, the entries the CLI registers as shared
(`shared`), and what it keeps beside the vault (`also`). What the names of the
entries would tell is counted only when that needs no dialog. A part that fails
does not stop the rest; the error, exit 1, names what is left. A lock that stays
held is exit 5 (`deleted_lock_held`), last.

| Field of `auth-reset/v1` | |
|---|---|
| `entries_removed` | every vault entry: sign-ins, Drive's and shared ones |
| `entries_of_no_profile` | how many of them no profile of this config had. Absent when the names could not be read |
| `drive_sign_ins_removed` | absent when it could not be counted, or the CLI has none |
| `shared_removed` | what went that is no profile's, in words |
| `also` | `what` and `removed` of each part beside the vault |
| `ended_at_provider` | always `false` |
| the CLI's own | `count_as("sessions_removed")` repeats `entries_removed` under the name its document had before; `also_as` does it for a part |

**A stored password that a run sends by itself** (a CLI that signs in again when its
session ends, or on every run) is sent through
`pk_cli_auth::password_guard::send_password`. Without it a password that was
changed at the provider is sent again by every later run, and some providers lock
the account after a few refusals. What came of a try is kept beside the password,
written before the password goes, so that a run that is killed is on record:

| Outcome (`Why`) | Reason | A later run |
|---|---|---|
| the provider refused it | `password_refused` | sends nothing, exit 3, until a person stores a password or confirms a retry |
| it said that the account is locked | `account_locked` | the same |
| it asked for a code or a reset | `password_needs_person` | the same |
| no answer says what came of it | `password_outcome_unknown` | sends it once more after 15 minutes, and until then says that it is not sent again before that time (`again_at`; `send_password` puts it into the message, so no CLI writes it); a second such try in a row stops the same way |
| it was not judged: nothing was sent, a rate limit, a server error | | tries again as before |

A CLI that sends its password to two hosts keeps a record for each, so that an
outage at the second does not stop the first. The record holds no password and no hash of one: a random id, new with each stored
password, says which one it is about. The call is made with the refresh lock held,
after the entry was read again, and through one `reauth::RunRenewal` for the whole
run: a renewal that failed once, a lock that was not had included, is not tried again
for the run's later requests. They get its error at once. `auth login` stores a new `PasswordGuard` with the
password, and a script cannot repeat it with the stored one: an `auth login` that
uses what is stored goes through the same call. A person confirms one more try with
`auth retry` (asks; `--force`; with neither a terminal nor `--force` exit 6, decided
before the vault is opened, with a record or without one): it passes
`Sender::Person` for that one send, with the record the person was shown, and clears
nothing, so the record stands until the password signs in or is judged again. With
another record there by then, or none, nothing is sent and the error is exit 1,
reason `password_state_changed`; it repeats what another record says, with its
remedy. A question left open, or two `auth retry --force` at once, would otherwise
send a password that was refused meanwhile. With no record from the start it asks
nothing and sends nothing: exit 0, "nothing to retry". It sends the password itself:
a refresh that works says nothing of it. This lowers the risk of a locked account and does not
end it: after a rate limit, a server error or no connection a later run sends the
password again, and no text of a CLI may promise more. `auth status` has
`password_block` while there is one.

| Document | Fields |
|---|---|
| `password_block` in `auth-status/v1` (`PasswordBlock::status`) | `reason`, the slug of the table above, `at`, and `again_at` where a run may try once more by itself. Absent without a record |
| `auth-retry/v1` (`RetryArgs`, `RetryDone`) | `sent`: whether the password was sent, `false` with nothing to retry; `signed_in`: `true` after a try that worked, and with `sent: false` only whether a sign-in is stored; `org` for a CLI whose sign-ins are for an organization each. One that did not is the error |

**A sign-in that could not be stored** is live at the provider and known to nobody.
A CLI that can end one there uses `store_signin_or_end` and
`browser_signin_or_end`: as `store_signin` and `browser_signin`, with `on_lost`,
which ends the session once the store failed. The error says whether the provider
confirmed it.

**Ending a sign-in.** `auth logout` and `profiles remove` of a CLI that also ends
the session at its provider go through `pk_cli_auth::sign_out::SignOut`, whose
order is the point: read what is stored (a key not given stops here); for a
removal, forget the browser profile, which can refuse; end the sign-in while it is
still stored, so a run that is cut off can be run again; under the lock, read
again, delete, and drop the profile; release the lock and end whatever was deleted
that is another sign-in, each once; for a logout, forget the browser profile. A
renewal finished meanwhile is the same sign-in (`same`). When the lock is not had
in time the sign-in is deleted all the same, so it is ended before the error
(exit 5, reason `deleted_lock_held`, `refresh_lock::DELETED_UNSETTLED`) is
returned. A sign-in the provider did not end is deleted too, and the CLI has to
say so (`SignedOut::ended` is `Some(false)`). `RefreshLock::forget_settling` tells
"deleted, and the lock was not had" from "not deleted" for a CLI that does this
itself.

**The errors of `--profile`** are exit 2 with a reason, so a caller need not read
the message: `profile_required` (none was given), `profile_unknown` (not
configured) and `profile_invalid` (no profile name).
`CliError::profile_not_usable` answers for all three.

**The storage name.** A profile has a name, which its owner chooses and may
change, and a storage name, which never changes and which no other profile
has. `rename` is therefore one config write: the entry moves to the new
name, the storage name goes with it, and the sign-in, the browser profile
and any index stay where they are. Moving them took several steps in places
no one lock covers, and every point it could stop at was a state some later
command read wrongly, up to one person's sign-in under another's name.

- `add` and `adopt` draw a new storage name, `<name>.<16 hex digits>` from
  the OS random source. A new profile so starts signed out whatever an
  earlier one of that name, another `--config` sharing the vault, or an
  interrupted removal left. It also means that **a config made anew does not
  find the sign-ins of the one it replaces**: each profile signs in again.
- A profile from before v0.53.0 records none, and its storage name is the
  name it has; nothing is rewritten for it. A rename records it
  (`storage_name` in the profile's entry, beside `legacy_credential` and
  like it never among `settings`), and renaming back drops it.
- `Profiles::stored(&name)` gives a `StoredProfile`: the name for messages,
  `storage()` for every key. `StorageName` has no conversion from a
  `ProfileName`, and the vault and browser calls that take a profile take
  only a `StorageName`, so a key built from a name does not compile there.
  A key a CLI formats itself is its own to change.
- A `storage_name` that is not one, or that two profiles have, can only come
  from an edit by hand; those profiles are refused (exit 1), the others work.

**Going back to an older release.** One from before storage names refuses the
config once a profile records one. The write that adds the first keeps the file as
it was, as `<file>.before-storage-names`, `0600`, and the command names it once on
stderr. A copy that exists is never written over. To go back, install the older
release and put the copy in the config's place: what was added since is not in it,
and the sign-ins of the profiles in it are where they were. The copy holds what the
config held, so a profile that is removed goes from it too
(`ConfigStore::forget_in_copy`, which `update_in` calls for `profiles remove`); for
the profile that adopted the sign-in from before profiles the whole copy goes. A
CLI calls it itself where a command of its own takes something of a profile out of
the config. An `auth logout --forget` that deletes a vault entry alone does not.
Each CLI's SECURITY.md names the copy among what it keeps.

**What is left behind.** A config made anew, a removal interrupted at the
wrong moment or an older release can leave entries no profile finds.
`profiles leftovers` lists them by storage name, and `profiles leftovers
--remove <STORAGE_NAME>` removes one, after asking (`--force`; exit 6 when it
cannot ask). The documents:

| Document | Fields |
|---|---|
| `profile-leftovers/v1` | `leftovers`, sorted by storage name: each `storage_name`, `entries` (the count of vault entries), `browser_profile` (whether there is one), `files` (the count of files and indexes the CLI keeps under that name). `unreadable`: the count of the vault's files that do not decrypt, which name no profile. The text table has the columns of `leftovers` |
| `profile-leftover-removed/v1` | `storage_name`, the one whose data was removed |

The text listing and the removal question warn that another `--config` may have
a profile stored under that name, which the command cannot see. A `--json` or
`--quiet` listing and a `--force` removal print no such warning, so a script
must check that itself. A storage name a profile of this config has is refused
(exit 2), and so is the vault prefix of an adopted sign-in. While a profile's `storage_name`
or `legacy_credential` does not read, the whole command is refused (exit 1):
what that profile keeps would look like a leftover. A keychain item cannot be
listed, so one that an adopted profile left is not found.
Listing reads the vault's key, under `auth key`'s rules: `--no-dialog` never
asks, `--wait <SECONDS>` bounds the one read that may. `add` names the
command.

A CLI implements `ProfileHost::leftovers` with
`pk_cli_auth::profile::vault_leftovers`; `pk_cli_browser::named_profiles`,
each given to `Leftovers::browser_profile`; and `Leftovers::file` for each file or index it
names for a storage name. `remove_leftover` gets the `Leftover` listed and
removes what it says: the browser profile with `forget_named_profile`, first,
since it can be refused; the vault's entries with
`pk_cli_auth::profile::remove_vault_leftover` inside `RefreshLock::forget`,
never `Vault::remove_profile`; and the files.

**Reserved names.** A vault may use a name a profile could have for something
else. `drive` is reserved in every CLI, since `pk-cli-drive` keeps
`drive/<Drive profile>/client` and `…/token`. A CLI names its own in
`ProfileHost::reserved_names` (`&["client", "upload"]` for `client/secret` and
an upload ledger from before profiles), and that of its sign-in from before
profiles when it is a vault entry with a `/`.

- `add`, `adopt` and `rename` refuse a reserved name for a profile (exit 2).
  One that has such a name already, from before v0.55.0, keeps working and can
  be renamed away. It cannot be renamed back. A command of the CLI's own that
  makes a profile (`profiles migrate <NAME>`) calls
  `profile::command::check_new_name(&host, &profiles, &name)`, the same check
  and error as `add`: `Profiles::add` itself does not check.
- A profile from before v0.53.0 is stored under its own name, also after a
  rename, so one can be stored under a reserved name. Removing it never deletes
  what is not its own. Under `drive`, `Vault::remove_profile` leaves exactly
  `pk-cli-drive`'s entries (`is_library_entry`). Under a name the CLI reserved,
  `profiles remove` calls `ProfileHost::remove_beside_reserved`, not
  `remove_data`. Its default refuses (exit 1) with nothing removed, and names
  the way by hand: `auth logout --forget`, then the profile's entry deleted
  from the config file, then `profiles leftovers` for its browser profile and
  files. Any other vault entry the profile had under that name stays, and no
  command lists it. So a CLI that keeps more than a sign-in for a profile
  implements it, with `Vault::remove_profile_except`.
- **`auth logout --forget` deletes the profile's entries by name**, with
  `Vault::remove_entries(stored.storage(), &["session", …])`, never with
  `Vault::remove_profile`: it can run as a profile stored under a reserved
  name, and `remove_profile` does not know the CLI's, so it would delete
  `client/secret` too. A CLI whose entries have no fixed names uses
  `remove_profile_except`, with the check `remove_beside_reserved` uses.
- **`adopt` refuses a sign-in kept under another profile's storage name**
  (`work/signin`, and a profile stored as `work`): exit 2, nothing changed,
  naming that profile, reason `kept_under_another_profile`
  (`KEPT_UNDER_ANOTHER_PROFILE`). `Profiles::adopt_legacy` checks it, under the config's
  lock, so a command of the CLI's own that calls it does too, and matches the
  reason to name its own commands, as `profiles adopt` does. A profile being
  removed is configured until `drop_entry`, after its data is deleted, so
  nothing is adopted from under a removal.
- A config an earlier release wrote can have such a pair. The profile that did
  not adopt the entry then neither reads nor writes it: `Slot::get_json` and
  `Slot::set_json` are exit 1, reason `adopted_by_another_profile`
  (`ADOPTED_BY_ANOTHER_PROFILE`), naming both profiles and the way out:
  `<bin> profiles remove work`, then `<bin> profiles add <NEW_NAME>`, and sign
  that in. A new name, since `work` may be reserved. Where it is, the removal
  can be refused, and its own remedy (by hand, above) comes first. The error
  says this in words, as the library has no binary name there; a CLI matches
  the reason to name its own commands. It never reads as signed
  out, since signing in would replace the other account's sign-in. The profile
  that adopted it works as before. A CLI that calls the vault itself takes the
  name from `SlotEntry::own()`, not from the entry as a `&str`, which is not
  checked. The removal of the one that did not adopt the entry deletes the
  rest, leaves that entry and says so. The storage name `Profiles::stored`
  gives carries the entry (`StorageName::spared`), and `remove_owned`, `remove_profile`,
  `remove_profile_except`, `remove_entries` and `Slot::delete` leave it.
  `Vault::delete` and `Vault::take` do not: they take the entry named, whoever's
  it is.
- The removed profile's **own** adopted sign-in is deleted, by its full name,
  since it is kept outside its storage name. `Vault::remove_owned(gone)` does
  that too. `remove_profile`, `remove_profile_except` and `remove_entries` do
  not, so `remove_beside_reserved` and an `auth logout --forget` that use them
  delete `legacy_credential()` as well (`Vault::delete` for a vault entry).
  Where an adopted `legacy_credential()` names data rather than a sign-in, the
  same holds for what the CLI keeps itself (lnc's snapshot); a person's own files
  (chse's inbox folder) are never deleted, only the setting that names them.
- `profiles leftovers` leaves out `pk-cli-drive`'s entries, and every entry
  under a name the CLI reserved. A browser profile or a file under such a name
  was an earlier profile's, so it is listed, with `entries` 0, and removed
  alone. `vault_leftovers` still takes prefixes of its own; each must be in
  `reserved_names` too, and a debug build stops where one is not, since
  `profiles remove` would not protect it.

**Older releases refuse such a config.** A release before v0.53.0 takes the
name for the storage name. After a rename it could open another account's
sign-in, and storing a setting it drops the recorded name. So while any
profile records a storage name, the file's `profiles` also has a first key
that is no profile name, `NEWER_KEY`, and an older release stops there, with
the file as it was:

```
error: parsing <path>: `this file was written by a newer version of this program; update this copy of the program to use it` is not a profile name: use 1 to 32 lowercase letters, digits, `-` or `_`, starting with a letter or a digit at line 4 column 105
```

`ConfigStore` writes the key with the first storage name recorded and drops
it with the last. Nothing else shows it: not `Profiles`' names, count or
comparison, and not a config serialised to be shown. A config that was only
upgraded and used, with no `add`, `adopt` or `rename`, has no such key and
the older release still reads it. `pk-cli-drive`'s `drive.json` never has it:
that store keys its entries by the profile's name and has no rename, and adds
with `Profiles::add_keyed_by_name`. A CLI that writes its config file by any
other means than `ConfigStore` leaves the key out and loses this protection.

**Going back to an older release.** Either finish on the new one, or put
back the copy of the config file made before the first `add`, `adopt` or
`rename` on v0.53.0 or later. With that copy, **a profile added since is not
there and needs a new sign-in**. One removed since is not in the copy
`<file>.before-storage-names` either (removing the adopted one deletes that copy); a
copy you made yourself still lists it, with no sign-in. Without a copy, removing every profile added or adopted since, and
renaming the others back, makes the file readable again. A profile that had a
reserved name cannot be renamed back to it; do that last, by hand, below.
**Removing an adopted profile deletes the sign-in from before profiles**,
which adoption had left where it was, so it then has to be signed in again on the older release; where
there is a copy of the config from before the adoption, put that back instead
to keep it. For a CLI that adopted data rather than a sign-in, removing the
adopter deletes only what the CLI keeps itself (lnc's snapshot, which the older
release then no longer finds); a person's own files (chse's inbox folder) are never
deleted, and the older release still reads them once its setting is put back. A
release from before profiles does not look
at `profiles` and reads the file as it is, so going back to the adopted
sign-in works as before; but if it writes the config it drops `profiles`,
and each profile then has to be added or adopted again.

To put a reserved name back by hand, in the config file's `profiles`:

1. Rename the profile's key to the name it had, which is its `storage_name`.
2. Delete `storage_name` from its entry.
3. When no entry has a `storage_name` any more, delete the first entry, whose
   key is `this file was written by a newer version of this program; …`. The
   older release refuses the file until then.

**Migrating a CLI that had one implicit account.** Adoption is an
upgrade, not a rename of anything in the keychain:

1. The CLI moves to cli-common v0.48.0 or later, flattens `ProfileArg`,
   adds `profiles: Profiles` to its config and `profiles` to its commands,
   and calls `require` in every account command. Its old `<PREFIX>_PROFILE`
   (if it had one) is no longer read; `profile::resolve` (deprecated) fails
   naming it when it is set without the flag, so a script learns why.
2. Its `ProfileHost::legacy_credential` reports the keychain account (or
   vault entry) it used before profiles. The owner, or an agent the owner
   asked, runs `<bin> profiles adopt <NAME>` once: the profile records where
   the credential is (`legacy_credential`, kept by `set_settings` and hidden from
   `settings`) and the item is not moved, so its Always Allow grant carries over and no dialog appears.
   A profile added since keeps its credential in the vault.
3. Every caller (scripts, launchd jobs, skills, CLAUDE.md files, other
   CLIs) passes `--profile <NAME>` **before** the release that requires it is
   installed. The release can go out first only when the old binary already
   accepted `--profile`; otherwise callers move first, in the same sweep.

Renaming a keychain item's service or account forces a new Always Allow,
so it is avoided: `profiles rename` touches no keychain item, an adopted one
included.

**Profiles.** One per login, named by the owner (`adult1`), kept in the
CLI's local config and nowhere else.

| Piece | What it does |
|---|---|
| `ProfileName` | 1 to 32 lowercase ASCII letters, digits, `-` or `_`, starting with a letter or a digit; anything else is exit 2 quoting it. Lowercase only, so two names never differ by case where a file system or a keychain folds it |
| `Profiles` | a field of the CLI's config (`#[serde(default)] profiles: Profiles`), serialised as an object of name to the CLI's settings for that login (`{"adult1": {}, "adult2": {"org": "…"}}`), read and written typed with `settings::<T>` and `set_settings`; `add`, `remove`, `names` (sorted). A grant names a person's account at a provider, so `ConfigStore::save` writes the file `0600` by temporary file and rename, and creates a missing directory `0700`: no other local account reads it, and a crash leaves the old file or the new one |
| `require(given, &profiles, bin)` | the profile a command runs as: the CLI's `--profile` flag and nothing else. There is no default, no environment fallback, and a lone profile is never picked: a missing, empty, malformed or unknown name is exit 2, listing the configured names, or, with none, naming `<bin> profiles add <NAME>` and, for a sign-in or data from before profiles, `<bin> profiles adopt <NAME>` as the remedy. Only commands that use a login call it; one that needs none never asks. `resolve(given, env_var, …)` is deprecated: it no longer reads `env_var`, and fails naming it when it is set without the flag |
| `ProfileList` | `profiles list --json`: `{"schema": "profile-list/v1", "profiles": [{"name": "adult1"}, …]}`, sorted by name; fields are added within `/v1` only as optional ones. `pk-cli-drive`'s list adds `account`, `signed_in`, `scopes` and `client` |

What a CLI keeps for a login it keys by the profile's storage name: vault
entries `<storage name>/…` (below), and a browser profile through
`Launch::profile_name(storage)` (§2.2), removed with
`forget_named_profile(bin, storage)` when the profile is.

**The vault.** macOS asks once per keychain item for each newly built or
upgraded binary (the partition list holds the binary's `cdhash:` when it has
no team ID; AGENTS.md has the signing notes). A release-signed build reads its
key through `pk-keyread` instead, which holds the grant for every vault, so
after a CLI's one migration dialog its releases ask nothing
(`docs/keyread.md`); a local build still asks. A CLI with one item per login
asks once per login after every upgrade, and an unattended run after an
upgrade waits on a dialog until it is answered. `Vault` keeps one item and every
secret in a file of its own:

| Rule | |
|---|---|
| The key | one keychain item, account `vault-key` in `piekstra.<bin>`: a random 256-bit key. It is read once per `Vault` value and kept (a process that opens its secrets more than once shares one `Arc<Vault>`, and `Vault::load_key` bounds that first read; `Vault::bound_key_reads` bounds every later one, for a server or a scheduled run; `Vault::load_key_quietly` raises no dialog and answers `NeedsPerson` when one is needed, for a background or scheduled run; it answers for the write after it too, so it reads an empty vault's key, and with no key tells a locked keychain (`EmptyLocked`) from one the first write asks nothing of (`Empty`); `failure()` on either load's answer is the error a CLI that stops on it returns: exit 3, reason `key_not_read`, where a person is needed to read the key, exit 3, reason `no_credential`, for `EmptyLocked`, and exit 1 for a lost key or a keychain that cannot be read quietly), and only when an entry exists or is written, so a logged-out run reads nothing and raises no dialog. The first write creates it, under a lock file in the vault so two processes never make two keys, reads it back, and only then seals anything. It is never replaced while entries exist: a key missing with entries present is an error naming the remedy, since a new key would lose them silently. A random key id (`.key.id`) changes whenever a key is made or the vault cleared; a write holds the key lock and checks it, so a process that cached a key before another cleared the vault makes a new key instead of sealing with the deleted one, and a read that fails to decrypt reloads the key once when the id moved |
| Where | `~/.config/<bin>/vault/` (`Vault::for_binary`), anchored to the home directory alone as `RefreshLock`'s file is (§1.7), so a launchd agent and a terminal open one vault. The directory is `0700`, and each entry, `.key.lock` (empty) and `.key.id` (random, renewed at key creation and by `clear`) are `0600`. `clear` leaves the last two, which hold no secret: removing a lock another run waits on splits it, and the renewed id is how a process holding the old key learns it is gone |
| An entry | `PKV1`, a 24-byte random nonce, and the XChaCha20-Poly1305 ciphertext of `{"name", "value"}`, in a file named by the SHA-256 of the name, so no name is on disk in the clear (the hash is unkeyed, so a reader of the owner-only directory could test a guessed name, never read one). The file name is the authenticated data and the decrypted name must be the one asked for, so a file copied over another reads as an error, never as the other entry. An error names the file and never a value |
| Writes | to a temporary file, synced, renamed over the entry, and the directory synced: a crash leaves the old entry or the new one. Entries are apart, so a write to one never touches another; writes to one entry are serialised the way the CLI already serialises them (a session under `RefreshLock`) |
| API | `get`, `put`, `delete` (no key needed), `take` and `open_taken` (a delete that keeps the sealed bytes in memory, opened after it), `held` and `held_json` (nothing, held or lost), `read_key`, `before_signin` and `reachable` (what a command asks before it changes anything), `contains` (whether an entry's file exists; reads no key and does not decrypt, so an entry sealed with a lost key still counts and `get` reports it), `names` (sorted) and `list` (the names, and apart from them the files that do not decrypt, so one damaged entry leaves the others listed), `get_json` and `put_json` (an entry that does not parse is an error, never `None`, as `CredentialStore::get_json`), `clear` (every entry and the key item, under the key lock: the reset after a lost or damaged key, safe against another run's write in flight), `clear_if_empty` (the key item, only when no entry file is left, looked at and removed under the same lock with no keychain read: what `auth logout --forget` calls after deleting its own profile's entries, so an entry no configured profile names keeps its key) |
| `auth key` | `Vault::check_key` (`auth-key/v1`, §1.4): the key read from the keychain past the vault's cache, whether or not there are entries. At most one read may raise a dialog, and it is never tried again. On macOS a read with interaction turned off (`SecKeychainSetUserInteractionAllowed`) comes first and says whether a dialog is needed, and another follows a dialog that was answered: macOS does not report the button, and lets this binary read again without asking only after Always Allow. Neither can raise a dialog: macOS refuses them in milliseconds, for the access list, the partition list (a newly built binary) and a locked keychain alike. An item absent from a locked keychain is found absent without asking (`QuietRead::AbsentLocked`, told apart because storing one there would ask to unlock it). `--no-dialog` stops at the first; `--wait` bounds the one that may ask. The CLI dispatches it before anything else that opens the vault. A CLI whose `auth key` takes a profile says so in the remedy: `KeyCheck::in_command("<bin> auth key --profile <NAME>")`, and `QuietLoad::failure_in` for a quiet load; by default both name `auth key` alone. On a lost or damaged key its remedy is `REMEDY_CLEAR`, and a CLI whose other commands name their own gives `auth key` the same with `KeyCheck::map_failure` (with `pk-cli-drive`, `Account::in_commands`). `KeyStore` gains `get_quiet`, `get_asking` and `keychain_service` with defaults that claim nothing, so a CLI's own store around a `CredentialStore` forwards them. A CLI with a keychain item and no vault checks the item with `key::check_item`. A vault's reads go through `pk-keyread` first (`keyread::ViaHelper`), so for a release-signed build a dialog is the helper's, asked once per vault: "macOS asked" then means the helper was granted, and later builds read with no dialog. `helper` and `helper_detail` (§1.4) say what the helper did; `KeyStore::helper` gives them (`keyread::HelperReport`), `None` by default |
| Remedies | an entry that does not decrypt is `REMEDY_DELETE_ENTRY` (that one sign-in; the others are unaffected); a missing or malformed key is `REMEDY_CLEAR` (`clear` and sign in again), reason `vault_key_unusable` (`KEY_UNUSABLE`), which a CLI matches to name its own commands. A CLI replaces each with its own command |
| An unreachable keychain | not a lost key. A macOS process that outlived its login session finds no keychain item at all, the key included, and `SecKeychainCopySearchList` fails there with `errSecParam`; a process whose `HOME` is not its user's has no default keychain and finds none of that user's items either (`pk_cli_secrets::reach`). `CredentialStore` believes "no such item", a refusal or a failure only while the search list reads and a default keychain is there (no item is read, so no dialog); otherwise it fails with exit 5, reason `keychain_unreachable`, which advises no sign-out (`reach::unreachable`). `KeyStore::reach` (`CredentialStore`, `ViaHelper` and `Arc` forward it, and so should a CLI's own store around a `CredentialStore`; a store that answers `Unknown` is asked of the keychain directly when its `keychain_service` names one, and is otherwise treated as reachable) is asked again before the vault calls its key missing and before `delete` or `clear` remove anything: while the keychain is unreachable they remove nothing, and `load_key` and `load_key_quietly` fail rather than answer `Missing`. `MemoryKeys::cut_off` stands in for it in tests, and `MemoryKeys::refuse` for a dialog that is denied, refused or not answered. `reach::login_session` (`launchctl managername`) says whether the process's session has ended, for a `doctor` row |
| The key lock | waited for at most 30 seconds (`KEY_WAIT`, `wait_at_most`), then exit 5 naming the file, so a first write stalled on a keychain dialog never hangs another run |
| Tests | `Vault::new(MemoryKeys::new(), dir)` with a directory of the test's own; `MemoryKeys` counts reads and writes, so a test can show what reaches the keychain. A CLI's surface tests give it their `<PREFIX>_KEYCHAIN_SERVICE` override and a temporary `HOME` |

`Vault::migrate_from(&keychain, pairs)` moves a CLI's old items in, `pairs`
mapping each item's account to its entry's name, under the lock the CLI
writes them with. Per pair: an entry already there is kept and the item
deleted; otherwise the item is read, written, read back and compared, and
only then deleted, so a failure leaves the item for the next run, and a run
with nothing left reads no item. It costs one read of each old item by the
new binary, so one dialog per item, once (delete test items beforehand with
`security delete-generic-password`, which raises none); after it a new
binary asks once for the CLI. A downgrade past the move finds no sign-in:
the old items are not kept for it, since a renewal after the move rotates
the refresh token and theirs would be stale.

### Versioning & consumption

- Single workspace version, semver, tags `v0.x.y`, CHANGELOG per release.
- **Phase 1:** consume as git dependencies pinned to a tag:
  `pk-cli-core = { git = "https://github.com/piekstra/cli-common", tag = "v0.1.0" }`
  — works with the existing `cargo install --git` distribution, no crates.io
  commitment while surfaces are in flux.
- **Phase 2 (once stable):** publish to crates.io under the `pk-cli-*` prefix
  (names are free to bikeshed before first publish; the prefix just needs to be
  unique on crates.io).
- Pre-1.0: breaking changes allowed, called out in CHANGELOG. 1.0 when SPEC v1
  is frozen and three CLIs conform.
- A `conformance.md` checklist in this repo; each CLI's README states
  `Conforms to piekstra-cli spec v1`.

### Testing

- `trycmd`/snapshot tests inside cli-common for the renderer and DTO shapes.
- A tiny `example-cli` binary crate in the workspace exercising every crate —
  doubles as the template for new CLIs (next one starts by copying it).

---

## Part 3 — Migration plan (per CLI, in order of payoff)

1. **cli-common v0.1**: extract `pk-cli-core` + `pk-cli-selfupdate` +
   `pk-cli-secrets` from fpl/xfin (they're near-identical already — xfin was
   forked from fpl).
2. **xfin, fpl**: adopt v0.1. fpl: rename `update`→`self-update` (alias), add
   global `--json` to reads (its biggest gap), `completions`, exit codes.
3. **lrfl**: adopt; alias `login`/`logout`/`whoami` → `auth *`; `config
   set-account` → `config set account`; unify `history` flags with `--limit`.
4. **tojfl**: adopt; move `config set-password`→`auth login --save` path; add
   `-q`/`--no-color`; `self-update --json`; exit codes.
5. **utiman**: add a "conforming CLI" fast path (auth-status/v1, self-update/v1,
   later `info`) and shrink the catalog manifests to `id`+`binary`+domain bits.
6. **babylist-cli / target-cli**: adopt as they mature (target-cli is the
   credential-free case; babylist the template consumer for new CLIs).

Non-goals for v1: plugin systems, config schemas beyond flat keys, i18n,
Windows keychain parity beyond what the `keyring` crate already gives and the split
over its credential limit (§1.7).
