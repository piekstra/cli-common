# SPEC v1 conformance checklist

A CLI "conforms to piekstra-cli/1" when every box is checked. Track family
status here.

## Checklist

- [ ] Global `--json` valid on every command; DTO-only stdout; error DTO + exit code on failure
- [ ] Global `-v/--verbose`, `-q/--quiet`, `--no-color`
- [ ] Exit codes 0–6 per SPEC §1.5
- [ ] A command that runs long enough for someone to switch away writes a status feed through the `status-feed` crate (DESIGN.md §1.4): an end on every exit path, `blocked` while it waits on a person, no account data in any field, and nothing on stdout or stderr
- [ ] `auth login` (`--stdin`/`--from-env`/`--no-verify`/`--overwrite`/`--non-interactive`), `auth status` (auth-status/v1), `auth logout [--forget]`, `auth set-credential`
- [ ] `config path|show|set|unset`
- [ ] `self-update [--check] [-y]` with self-update/v1 DTO
- [ ] `completions <shell>`
- [ ] `info` emitting cli-info/v1, with `build` (`with_build(pk_cli_core::build_info!())`), and `--version` saying the same (`long_version = pk_cli_core::version!()`); cli-common v0.39.0 or later (DESIGN.md §1.6)
- [ ] A CLI with a keychain credential: `auth key` (auth-key/v1, `--no-dialog`, `--wait`) through `Vault::check_key`, or `key::check_item` without a vault, dispatched before anything that opens the vault; where it requires `--profile`, its remedy names one (`KeyCheck::in_command`, cli-common v0.52.0 or later); where other commands name their own recovery from a lost key, so does it (`KeyCheck::map_failure`, v0.55.0 or later); a `KeyStore` of its own forwards `get_quiet`, `get_asking` and `keychain_service`; cli-common v0.39.0 or later (DESIGN.md §1.4, §2.5)
- [ ] Every command that touches an account or its credentials requires `--profile <NAME>` (`ProfileArg::require`, cli-common v0.48.0 or later) before any keychain or network work: no default profile, no current profile, no `<PREFIX>_PROFILE` or config fallback, a lone profile never picked; without it, exit 2 listing the profile names and how to pass one. `profiles list|add|rename|remove|adopt` through `profile::command::run`; a profile's credential through `pk_cli_auth::profile::Slot`, the pre-profiles sign-in adopted in place, not renamed (DESIGN.md §2.5). Credential-free CLIs are exempt
- [ ] A command that writes config (a per-profile setting, a `profiles` change, any `config set`) does it in one `ConfigStore::update` (cli-common v0.50.0 or later), never `load`, then a network or keychain call, then `save`: a writer in between is silently undone. Slow work runs before the `update`, and its closure re-checks what that work relied on (DESIGN.md §2.5)
- [ ] Every `ProfileHost` implements `update` (required from cli-common v0.50.0) with `update_in`, the config's lock; `update_unlocked` only in an in-memory test double
- [ ] Every key a CLI builds for a profile (a vault entry, a browser profile, an index, a lock or state file) comes from `Profiles::stored(&name)?.storage()`, never from the profile's name; a sign-in stores through `pk_cli_auth::profile::store_signin`, and a renewal, inside `RefreshLock::renew`, through `store_renewal`; a `--browser` sign-in goes through `browser_signin` and its removal through `remove_with_browser` (both `pk_cli_auth::profile`), so a removal during the sign-in leaves no browser profile: the profile is checked after the wait and before Chrome opens, its browser profile is forgotten when the sign-in fails because the profile is gone, and again under the lock just before the config entry goes; `ProfileHost::remove_data` deletes (the adopted sign-in too) and drops the entry in one `RefreshLock::forget_then`; the config file is written only through `ConfigStore`; `auth logout [--forget]` clears the named profile's sign-in and never removes the config file; no output shows a storage name as the account or username (cli-common v0.53.0 or later, DESIGN.md §2.5)
- [ ] `profiles leftovers` covers everything the CLI keeps per profile: `ProfileHost::leftovers` reports its vault's entries (`vault_leftovers`), its browser profiles (`named_profiles`) and every file or index it names for a storage name (`Leftovers::file`), and `remove_leftover` deletes all three, the vault's entries only through `remove_vault_leftover`, never `Vault::remove_profile` (cli-common v0.54.0 or later, DESIGN.md §2.5)
- [ ] A CLI whose vault keeps entries with a `/` beside its profiles' names the first part of each in `ProfileHost::reserved_names` (an OAuth client, a ledger or a sign-in from before profiles; `drive` is reserved already), so no profile takes the name and `profiles remove` deletes none of them; its own command that makes a profile (`profiles migrate`) calls `profile::command::check_new_name`; `remove_beside_reserved` where it can tell a profile's entries from the rest, and always where it keeps more than a sign-in for a profile; `auth logout --forget` deletes by name with `Vault::remove_entries`, or with `remove_profile_except` and the same check, never with `Vault::remove_profile`, which would take the reserved entries along; a credential is read, written and deleted through `Slot`'s methods, or through `SlotEntry::own()` and `spared()`, never by giving a matched `Slot::Vault(entry)` to the vault unchecked; `remove_data` calls `Vault::remove_owned(gone)`, which leaves a sign-in another profile adopted and deletes the profile's own adopted vault entry; an adopted keychain item is also deleted through the CLI's `CredentialStore`; a CLI that uses `remove_profile`, `remove_profile_except` or `remove_entries` instead also deletes `legacy_credential()` by its full name (cli-common v0.55.0 or later, DESIGN.md §2.5)
- [ ] A logout, a removal and a new sign-in go on without the stored sign-in only when it is lost, as `Vault::held`, `Slot::held_json` or `Vault::read_key` say, and stop with nothing changed when the keychain did not give the key; `Vault::before_signin` comes before a browser opens, a password is read or a code is sent; a CLI that ends the sign-in at its provider does it through `sign_out::SignOut`, and says when `ended` is `Some(false)`; a renewal names whose session it may go on with (`Renewing`). Tested with `MemoryKeys::refuse` for each `Refusal` and `cut_off`, each test with a lock of its own (`RefreshLock::for_test`) (cli-common v0.56.0 or later, DESIGN.md §2.5)
- [ ] `ProfileHost::ends_signins` is `true` where removing a sign-in ends it at the provider, and `leftovers_failure` gives a lost key the CLI's own command (cli-common v0.56.0 or later)
- [ ] A CLI with a vault and profiles: `auth logout --forget` deletes the profile's own entries (`Vault::remove_entries`) and its own adopted sign-in by its full name, then calls `Vault::clear_if_empty` (cli-common v0.51.0 or later), never `Vault::clear` chosen from the profile list: an entry no configured profile names would lose its key (DESIGN.md §2.5)
- [ ] A CLI with a vault has `auth reset` through `pk_cli_auth::reset::Reset`: every shared entry registered (`shared`), what is kept beside the vault given (`also`), `with_drive` where it keeps Drive sign-ins (cli-common v0.57.0 or later, DESIGN.md §2.5)
- [ ] A stored password is sent without a person only through `password_guard::send_password`, inside the refresh lock, also by an `auth login` that uses the stored one; every answer of the sign-in is mapped to a `Why` or to "not judged"; tested with a refusal and a second run that sends nothing. `auth retry` (`RetryArgs`, auth-retry/v1) asks, takes `--force`, is exit 6 when it cannot ask (before the vault is opened), exit 0 with nothing to retry, and sends as `Sender::Person` with the record it showed (another by then: exit 1, `password_state_changed`); `auth status` has `password_block` (`PasswordBlock::status`) while there is a record (cli-common v0.57.0 or later, DESIGN.md §2.5)
- [ ] A CLI that can end a session at its provider stores a sign-in through `store_signin_or_end` or `browser_signin_or_end`, so one that could not be stored is ended (cli-common v0.57.0 or later)
- [ ] A run makes its renewals through one `reauth::RunRenewal`, so a failed one is not repeated for its next request; a server makes one for each tool call (cli-common v0.57.0 or later)
- [ ] SECURITY.md names `<config>.before-storage-names` among what is kept, and a command of the CLI's own that takes something of a profile out of the config calls `ConfigStore::forget_in_copy` (cli-common v0.57.0 or later)
- [ ] A CLI's own `KeyStore` around a `CredentialStore` forwards every provided method: `reach`, `read_wait` (cli-common v0.57.0 or later), `keychain_service`, `get_quiet`, `get_asking`. One that stands in for the keychain in a test answers `Reach::Reachable`, or the vault asks the system's keychain, which a test's own home directory does not have
- [ ] The CLI's documents say in one place that `key_not_read` is not to be retried at once, and name `<PREFIX>_KEYCHAIN_WAIT` (cli-common v0.57.0 or later)
- [ ] An MCP server of a CLI with profiles is pinned with `profile::Pinned`, and its `Server` is `with_profiles` (cli-common v0.57.0 or later)
- [ ] Secrets only via keychain (`piekstra.<bin>`), stdin, env, or 1Password through `op` (`--op <REF>`) — never argv
- [ ] A URL or host from outside the binary goes through `pk_cli_core::transport::require_secure_url` before a credential travels with it; an `api` passthrough resolves its path with `pk_cli_http::ApiArgs::secure_url`. A passthrough or a host override may name any `https` host, since the user chose it. A URL from a provider's response maps a refusal to `CliError::Upstream`, and gets no credential unless its parsed host is the provider's
- [ ] A provider client that attaches a credential follows no redirects (`Policy::none()`, as `BlockingTransport` does, and every client behind `Transport` keeps that), or sets `transport::secure_redirects`, or `transport::same_host_redirects` if it sends a provider's own auth header, which reqwest keeps on every hop
- [ ] An error quotes no URL's query, neither reqwest's text (`without_url()`, cli-common v0.24.0 or later) nor the CLI's own, since a query can hold an account id and a document's link can be signed by its query
- [ ] A request with a password, a code or another credential in its body uses `transport::same_host_redirects`, since reqwest re-sends the body on a 307 or 308 and `secure_redirects` allows that to any https host. A sign-in that has to cross hosts on its 302s, which drop the body, refuses a 307 or 308 to another host (pennymac-cli's `portal_redirects`), or follows the hops by hand as GETs
- [ ] One keychain item per credential set (a JSON blob via `get_json`/`set_json`; a legacy per-field layout is migrated on first read, then deleted)
- [ ] A Windows build with a value that can pass 1,280 UTF-16 code units is on cli-common v0.27.0 or later, which splits it (DESIGN.md §1.7). Its `SECURITY.md` says a logout after a downgrade is repeated from a current build, since an older build's logout leaves the parts
- [ ] ISO `YYYY-MM-DD` accepted on all date flags; `--limit N` on lists
- [ ] A list that may be short of what was asked (the provider reported more rows than it served, a per-row detail fetch failed, the range runs past the data on hand, a stale snapshot) says so in its envelope's `warnings` (`Paged::warn`, cli-common v0.34.0 or later), never only in a stderr note, and `--quiet` never removes one. A consumer that reads such a list is on cli-common v0.34.0 or later, or reads `warnings` from the JSON, before or with its producers
- [ ] Mutations prompt unless `--force`; exit 6 when non-interactive — decided **before** any keychain or network work (`pk_cli_core::confirm`)
- [ ] Mutations report success from a read-back (or the write's echo only when it carries the values), never from the write's status code
- [ ] A portal the CLI cannot sign in to by itself (bot check, OAuth single-page app) offers `auth login --browser` through `pk-cli-browser` (DESIGN.md §2.2), reports `method: "browser-session"`, and verifies the captured session with one provider read: a refusal stores nothing, and an inconclusive read follows §2.2's table, so a capture that can only be this sign-in's stores with a warning and `verified: false`, and one that could predate it answers `Confirm::Undecided` and keeps waiting, unless §2.2's exception for an always-challenging edge applies. An unverified session never replaces a working stored one without `--overwrite`, and a `--json` login result carries `verified` as a boolean (§1.4)
- [ ] A `--browser` CLI whose provider keeps tokens in site storage (a rotating refresh token in `localStorage`): `Launch::clear_site_storage(true)`, so the kept profile keeps only its cookies (DESIGN.md §2.2)
- [ ] `make install` uses `--locked`, so the installed binary is built from the reviewed Cargo.lock
- [ ] A CLI that signs in with OAuth 2 in the system browser uses `pk_cli_auth::oauth` (cli-common v0.30.0 or later; DESIGN.md §2.4): the authorization code with PKCE S256 and `state`, the redirect on `LoopbackListener` (`127.0.0.1`, `/callback`), the exchange and the refresh through `OAuthClient` over `Transport`, the tokens as one `TokenSet` item, and `auth status` reporting `method: "browser-session"`. It sends no request to an endpoint taken from a provider's metadata unless it is `https` (or `http` to this machine, for a test server), and prints the sign-in address as well as opening it. While it waits, it says on its own output when an answer was refused (`wait_for_code_with`)
- [ ] A provider that rotates refresh tokens: every renewal goes through `pk_cli_auth::refresh_lock::RefreshLock` (cli-common v0.18.0 or later), re-reading the session under the lock and posting no grant if another process renewed. A sign-in calls `before_signin` before any work and stores through `store_signin` (with profiles, `pk_cli_auth::profile::store_signin`); a logout deletes through `forget_for_binary`; and `SECURITY.md` says which copies must be on a release with the lock (DESIGN.md §1.7)

### MCP profile (DESIGN.md §1.9), for a CLI that serves tools

- [ ] `<bin> mcp` through `pk-cli-mcp` (`McpArgs` + `run`), two to five workflow-shaped tools over the CLI's own command logic and DTOs (a `utility/v1` CLI serves `pk_cli_utility::mcp::UtilityTools` over its own `UtilitySource` instead of writing them)
- [ ] Tool names `<service>_<what>`, one prefix, at most 64 characters of `[a-z0-9_]`; arguments take names as well as ids
- [ ] Every tool has a `title`, all four hints set explicitly (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`), an `outputSchema` generated for serialization, and a description of at least three sentences naming the returned fields; arguments are one flat struct, every one described
- [ ] Every write is its own tool, never combined with a read, never moves money, and carries `_meta` `anthropic/requiresUserInteraction: true`
- [ ] A write that reaches a device or an account checks the time right before each send, on both clocks, and sends nothing past a deadline that leaves room for its read-back inside 120 s: `pk_cli_mcp::SendDeadline`, cli-common v0.25.0 or later (DESIGN.md §1.9, "A late write sends nothing")
- [ ] Results are `structuredContent` plus the same JSON as compact text; lists use `ListArgs`/`PageRequest`/`Page` (limit 25 default, 200 max, filter-bound cursors, `response_format` concise/detailed, the 32,000-character budget with `truncated` + `hint`)
- [ ] A list tool whose read can come back short carries the CLI's data-integrity notes in the result's `warnings` (`Page::warn`, cli-common v0.34.0 or later), with the same codes as the CLI's `Paged` envelope
- [ ] A list whose rows can arrive or leave between pages pages by position: `PositionRequest` (cli-common v0.26.0 or later) over every matching row, with a `PositionKey` of what the row is and not where it sits. Its id is required: a row missing one is a changed provider and an upstream error, not a default that leaves it to the count. A provider with two ids for one row, such as a pending charge and the ledger entry it posts as, builds the id from what makes them one row. Its sort value travels in the cursor encoded and not encrypted, so it is something the concise format shows, a date or a symbol, and the cursor holds a fingerprint of the row's id, which keeps it from being read off and does not hide it from someone trying candidates
- [ ] A list too long to read whole on every page, whose provider reads on from a position (`before=<id>`, a cursor of its own), uses `ResumeRequest` (cli-common v0.28.0 or later). A key resumes immediately after its row, so a provider's page-level cursor goes in a key with what the row is, and a tool whose row has gone says the place is lost rather than guess. The key travels in the cursor encoded and not encrypted, and it comes back from the client, so the tool checks its shape before sending it anywhere.
- [ ] A tool that reads a provider's list a page at a time, with a walk that can outlast the 120 s `--http` gives a call, checks `pk_cli_mcp::ReadBudget` (cli-common v0.29.0 or later) before each page. A walk by offset or page number keeps `pk_cli_mcp::RowsSeen`, so a row arriving during the walk is not returned twice (DESIGN.md §1.9, "A long read stops in time")
- [ ] Errors keep their exit code's meaning and say how to fix the call; an auth error names `<bin> auth login` (or the CLI's `Server::sign_in_command`), and no tool call signs in, prompts, or creates a keychain item
- [ ] A `tool_err` that answers differently by cause reads `CliError::reason` (cli-common v0.26.0 or later; a producer sets it with `because`), never the message text
- [ ] `tools/list` touches no credential; the credential is also read from named environment variables (env before keychain), so an `.mcpb` can pass it
- [ ] A server that takes calls one at a time waits for its turn with `pk_cli_mcp::hold_within` (cli-common v0.27.0 or later), not an unbounded lock
- [ ] Tests call `pk_cli_mcp::conformance::assert_conforms` and run each tool through `assert_fits` on scrubbed fixtures, offline; all definitions together stay under 8,000 characters
- [ ] Releases attach `<bin>-<version>.mcpb` (binary server type; macOS universal, Linux and Windows x86_64; credential as `sensitive` `user_config`), and a `claude-plugins` plugin's `.mcp.json` runs `<bin> mcp`

For path B (the deploy-your-own Worker), an official-API CLI also:

- [ ] Writes its provider client once against `pk_cli_core::transport::Transport` (and `PlatformSigner` if it signs ES256) (`pk_cli_http::BlockingTransport` natively, `pk_cli_mcp::wasm::HostTransport` in the Worker), behind a default `native` feature that gates the keychain, clap, self-update and blocking HTTP, and a `wasm` feature with `pk_cli_mcp::export_wasm!`
- [ ] Takes randomness and time from `pk_cli_mcp::wasm::{fill_random, now_ms}` on wasm32, so no dependency pulls in `wasm-bindgen`; the module imports only `pk_host`
- [ ] Builds clean with clippy for `wasm32-unknown-unknown` in CI, and tests its Worker toolset natively through `pk_cli_mcp::wasm::testing`
- [ ] Releases attach `<bin>-mcp-<version>.wasm` and its `.sha256`
- [ ] Is served by `connector/`: its asset pinned in `modules.json`, its module with the secrets and vars it reads (`config`) and the secrets that turn it on (`secrets`) in `src/modules.ts`, those secrets in `.dev.vars.example` (value `none`, so the module stays optional) and `package.json`'s `cloudflare.bindings`, and its tools in a mock, `scripts/smoke.sh` and `scripts/e2e.sh`

For path B through the user's own computer (a "home" module), a portal CLI
instead:

- [ ] Pins cli-common v0.15.0 or later with pk-cli-mcp's `http` feature, so `<bin> mcp --http --port <PORT>` serves its read-only tools on 127.0.0.1 behind a bearer token (`<bin> mcp --new-token`), and its README's web and mobile section points at `connector/`'s home-module steps
- [ ] Names its tools with one prefix (`m1_…`), which becomes the module's name in the Worker (`HOME_M1_TOKEN`, binding `HOME_M1`)
- [ ] Its `self-update` calls `Updater::run_noting` with `pk_cli_mcp::restart_note` (cli-common v0.17.0 or later; v0.18.0 adds the `.mcpb` line), since a running server keeps the old code, and its README's web and mobile section says to restart the server after an update
- [ ] Its `auth logout --forget` deletes `pk_cli_mcp::HTTP_TOKEN_ACCOUNT` and, once the delete has answered, prints `pk_cli_mcp::forget_note` unless `--quiet` (cli-common v0.29.0 or later), with or without an item: a running server keeps the token it started with, and one on `$<BIN>_MCP_TOKEN` never had an item to remove. Every other step of the logout is still attempted, and a run that removed the token says so even when another step fails, since a rerun finds no item
- [ ] Its `SECURITY.md` lists the bearer token (keychain item or `<BIN>_MCP_TOKEN`, with a copy in the Worker), says tool results cross Cloudflare and reach Claude, links `connector/`'s threat model, and under revoking names `--new-token --overwrite` plus a restart, and stopping the server and tunnel, neither of which `auth logout` does

## Family status

Drift notes are from the 2026-07-19 family audit.

| CLI | Status |
|---|---|
| example-cli | reference implementation (incl. `utility/v1` profile demo) |
| lofty | conforms (v0.2.2, cli-common v0.27.0) — `properties list` uses domain paging (`--page`/`--per-page`) |
| discord | conforms (v0.2.0, cli-common v0.28.0) — domain nouns flat-plural, no `list|get` verbs |
| xfin | conforms (v0.10.2, cli-common v0.27.0) — gained `config path|show|set|unset`, `summary`/`balance` entry points, `--limit`/range flags on statements. Remaining: `set-credential` also top-level; second auth surface `payments login|logout` |
| fpl | conforms (v0.5.2, cli-common v0.27.0) — gained `config path|show|set|unset` and range flags on lists. Remaining: `init` kept alongside `auth login`; `usage hourly` still `MM-DD-YYYY` |
| lrfl | conforms (v0.8.3, cli-common v0.27.0) — shared `self-update` (fixes the `--check`-only probe break). Remaining: `config set-account` spelling; hidden legacy `login`/`logout`/`whoami` |
| tojfl | conforms (v0.5.2, cli-common v0.27.0). Remaining: SDK keychain service name unchanged; skips pk-cli-secrets/pk-cli-config; no `auth set-credential`; no `api` |
| pw2op (formerly gpm2op) | conforms (v0.2.0) — no keychain (delegates to `op`); no `config`/`auth` commands (nothing to store) |
| ghome (google-home-cli) | conforms (v0.9.1, cli-common v0.25.0) — the reference for the confirmation gate, the resolve ladder, `emit_list`, the one-item keychain session (legacy two-item layout migrated on first read) and the read-back rail; consumer of `device-rooms/v1`; reports a row without `room` as `unfiled` (0.5.0) |
| target-cli (`tgt`) | conforms (v0.2.0, cli-common v0.28.0) — the credential-free case (`auth status` with `required: false`, no `api`). RedSky answered HTTP 435 to every request on 2026-11-03, so its live shape is unverified |
| noaa-weather-cli (`wx`) | conforms (v0.4.0, cli-common v0.25.0) — credential-free. Keeps its own Windows config and self-update fix until it bumps to v0.26.0 |
| palm-beach-county-appraiser-fl-cli (`pbca`) | conforms (v0.2.0, cli-common v0.26.0) — credential-free, over `pk-cli-arcgis` |
| robinhood-agent-trading-cli (`rhap`) | conforms (v0.4.0, cli-common v0.28.0) — **deviation:** no `self-update`, removed by its audit of 2026-09-23 because it re-signed an unverified download with the keychain-trusted identity; its AGENTS.md is the record. It can place orders on the command line, and its MCP tools only read |
| babylist-cli | planned |
| govee-cli (`govee`) | conforms (v0.4.1, cli-common v0.25.0) — text default + `--json`, family exit codes, `auth`/`config`/`self-update`/`info`/`api`, keychain `piekstra.govee` (migrated from `govee-cli`); `rooms devices` emits `device-rooms/v1` (0.2.1, govee-cli #21: a device the app files in no room keeps its row with `room` omitted) |
| tplink-cloud-cli (`tplc`) | conforms (v0.3.1, cli-common v0.25.0) — as above, keychain `piekstra.tplc`; `api` is a cloud-RPC passthrough by method name (documented); `groups devices`/`rooms devices` emit `device-rooms/v1` (0.2.1, tplink-cloud-cli #4: a Tapo device's `id` is the MAC without separators, what Google's `partner_device_id` shows, so rows join; one of Tapo's own devices in no room keeps its row with `room` omitted) |
| my-q-cli (`myq`) | conforms (v0.2.0, cli-common v0.25.0) — text default + `--json`, family exit codes, `auth`/`config`/`self-update`/`info`/`api`, keychain `piekstra.myq`; a door moves through the myQ app on the owner's Android phone over `adb`, since myQ's token endpoint serves only its attested app, and a lock lets one door command run at a time |
| divoom-64-cli (`pixoo`) | not yet released or audited (cli-common v0.46.0) — drives a Divoom Pixoo 64 on the local network; text default + `--json`, family exit codes, `auth`/`config`/`self-update`/`info`/`api`, keychain `piekstra.pixoo` |
| a private payroll CLI | conforms (v0.1.0, cli-common v0.8.0; one-item keychain landed) — read-only (`api` refuses PUT/PATCH/DELETE with exit 6, so the confirmation lines are vacuous by design); `documents/v1` producer; keychain `piekstra.<bin>` / `credentials` holds password, session jar, device-signal blob and the parked MFA login as one JSON item (the legacy four-item layout is folded on first read, then deleted); `paystubs list` / `documents list` refuse (exit 5) rather than dress the single current paycheck as a list the portal never publishes |
| slack-rs (`slck`) | pre-spec — **security: token accepted on argv**; fix ingestion before adoption |
| alpaca-rs (`alpaca`) | pre-spec — env-only auth (acceptable; report `method: "env"`), JSON-always, no `--version` |
| pup, twapp | pre-spec — adopt selectively (exit codes, `info`, self-update); surfaces stay their own |

## Profiles (SPEC §1.8)

| CLI | utility/v1 |
|---|---|
| example-cli | demo |
| tojfl | **adopted** (v0.3.0) — summary/balance → utility-summary/v1, bills/usage/transactions → Paged envelopes |
| xfin | **adopted** (v0.7.0) — new summary/balance entry points, statements → Paged |
| fpl | **adopted** (v0.3.0) — summary/accounts balance → utility-summary/v1, bills/payments/history → Paged |
| lrfl | **adopted** (v0.6.0) — summary/balance + history → payment-list/v1 |

Consumer: utiman parses the profile shapes from their schema tags with zero
manifest field config (fast path + label-field chains, utiman #22/#26).

| CLI | documents/v1 |
|---|---|
| example-cli | demo (`documents list`) |
| pmac | reference shape — already emits `document-list/v1` / `document-download*/v1` (pre-crate); migrate to `pk-cli-documents` v0.5.0, keep `statements` alias |
| wabhoa | planned — has `statements list` (metadata); gains `documents list` + `download` once a live capture confirms the PDF endpoint |
| fpl, tojfl, lrfl | planned — fold `bills download`/`bill --save` into `documents download` (old spellings kept as aliases) |
| rpmfl | planned — `documents`/`forms` → profile shapes |
| private payroll CLI | ships — `documents download` (alias `get`) serves the paystub PDF for a pay date as `document-download/v1`; `documents list` refuses (exit 5) because the portal publishes no document index, so no list shape is dressed over a single-document read |

Consumer: the `organize-scans` archiver — one `documents list --json` +
`documents download <id> -o` per CLI replaces its per-CLI download-command
adapter table. The migration is **deferred to the v0.5.0 release window, not
skipped** (PROFILES.md step 7): the CLIs pin `cli-common` by tag and adopt the
crate only after v0.5.0 tags, and `organize-scans` migrates after the CLIs
expose `documents`. Sequencing and status tracked in issue #8.

| CLI | smart-home/v1 (`device-rooms/v1`, documented — no crate) |
|---|---|
| ghome | **consumer** — `audit --expect -` joins on `id` (punctuation/case-insensitive) then `name`; reports a row without `room` as `unfiled` (0.5.0) |
| govee | **producer** — `rooms devices` (ids are `<SKU>_<MAC>`; `cloud: false` for Bluetooth-only devices; `room` omitted for a device in no room, 0.2.1) |
| tplc | **producer** — `groups devices` (Kasa groups), `rooms devices` (Tapo rooms: ids are the MAC without separators, `room` omitted for one of Tapo's own devices in no room; 0.2.1) |

Consumer: `ghome audit` — the vendor's own room placement checked against
Google Home's, replacing a hand-kept device→room table. Producers declare
`smart-home/v1` in `info.profiles` once their spec-v1 PRs land.

| CLI | social/v1 |
|---|---|
| pixoo (divoom-64-cli) | **adopted** (main ee3106d, cli-common v0.46.0; no release yet) — `pixoo community accounts list`, `posts list`/`get`, `comments list`/`unanswered`/`reply` build their documents with `pk-cli-social`, beside the older `community` commands and their `pixoo-community-*/v1` documents, which stay; `shares` from Divoom's share count, `saves` always `null`; `labels` from the post's tags; a `short-read` warning on a list cut short; `--like` likes the comment; its tests pin the older documents' fields that a community watcher reads |
| meta-cli | **adopted** (main 86bf97b, cli-common v0.46.0; no release yet, and no Meta account yet, so fixtures only) — builds its documents with `pk-cli-social` (`Post`, `Comment`, `Account`, `Waiting`, `Unanswered`, `CommentReply`, `PostCreate`, `mark_answered`); `unanswered` runs over each thread without the comments we hid (a `hidden` extra); `--publish-at` on Facebook only (exit 2 on Instagram and Threads); `--like` refused on every platform (exit 2); its tests read every document through `pk_cli_social::read` and check it writes back unchanged |
| tiktok-cli | **adopted** (main 9f9781d, cli-common v0.46.0; no release yet) — builds its documents with `pk-cli-social` (`mark_answered`, `unanswered`, `Unanswered`); `accounts list`, a `public-only` warning on `posts list`, `saves` always `null`; comments through TikTok's Social MCP server; no `--like`, no `--publish-at` (exit 2); its tests read every document through the crate's types |
| youtube-cli | **adopted** (main aed43fc, cli-common v0.46.0; no release yet) — builds its documents with `pk-cli-social` (`Post`, `Comment`, `Account`, `mark_answered`, `unanswered`, `Unanswered`, `CommentReply`, `PostCreate`); `accounts list` beside `channel`; `shares` and `saves` always `null`, `following` `null`; `--publish-at` schedules natively; `--like` exits 2 (YouTube's API cannot like a comment); its tests read every document through `pk_cli_social::read` |

Consumer: [`creator-portal`](https://github.com/piekstra/creator-portal) reads every producer through the crate's types, checks
`social/v1` in each CLI's `info.profiles`, and marks a platform unavailable,
keeping the others, when its CLI lacks the profile or a document does not parse.

## Account profiles (DESIGN.md §2.5)

The rule is from 2026-12-11. A row moves to **required** once the CLI's
release that enforces `--profile` is installed and every caller passes it.

| CLI | Status |
|---|---|
| example-cli | reference implementation (cli-common v0.53.0): `ProfileArg`, `profiles` subcommand, `adopt` of the username-keyed item, keys from the storage name |
| gdrv (drive-cli), through `pk-cli-drive` | profiles from the start; `<PREFIX>_DRIVE_PROFILE` and the lone-profile pick in `client import --from-cli` removed in cli-common v0.48.0; from v0.52.0 every refusal lists the configured names and the key item goes with the vault's last entry |

## Browser sign-in (DESIGN.md §2.2)

| CLI | `auth login --browser` |
|---|---|
| example-cli | demo of the flag check and the capture (`auth login --browser`) |
| sfi | embedded copy (cookies, plus a request-header watch) — migrate to `pk-cli-browser` once the crate offers a narrow way to observe that request (no raw DevTools handle is exported) |
| wfr | embedded copy (cookies, validated with a read) — migrate; its session cookie is also set for anonymous visitors, so it needs a signed-in-only readiness signal |
| carta | embedded copy (cookies, then endpoint recording) — migrate once the crate offers endpoint recording |
| m1f, rhd, nlnt | planned — today a `--stdin` import of a value the owner copies out of DevTools |

## MCP profile (DESIGN.md §1.9)

| CLI | Tools | Path A packaging | Path B module |
|---|---|---|---|
| example-cli | demo: `example_devices` (paged read), `example_device_rename` (write) | `mcp` subcommand and a stdio end-to-end test; not released | none |
| pk-cli-mcp-wasm-demo | ABI test tools | none | built and run under the reference host in CI; not released |
| coinbase-cli (`cbase`) | pilot: `coinbase_accounts`, `coinbase_transactions` | `.mcpb` on each release from v0.2.0; `coinbase-cli` plugin in `claude-plugins` | `cbase-mcp-<version>.wasm` on each release from v0.3.0; served by `connector/` |
| alpaca-cli (`alp`) | `alpaca_portfolio`, `alpaca_activities` | `.mcpb` on each release from v0.2.0 | `alp-mcp-<version>.wasm` on each release from v0.3.0; served by `connector/` |
| m1-cli (`m1f`) | `m1_portfolio`, `m1_activity`, `m1_documents`, `m1_realized_gains` | `.mcpb` on each release from v0.4.0 | home module: `m1f mcp --http` from v0.5.0 |
| robinhood-cli (`rhd`) | `robinhood_portfolio`, `robinhood_activity`, `robinhood_documents` | `.mcpb` on each release from v0.3.0 | home module: `rhd mcp --http` from v0.4.0 |
| `utility/v1` (`pk-cli-utility`, feature `mcp`, from v0.21.0) | `<prefix>_balance`, `<prefix>_bills`, `<prefix>_payments`, `<prefix>_usage`, written once over a `UtilitySource` per CLI | a CLI's own | a CLI's own |
| fpl-cli (`fpl`) | `fpl_balance`, `fpl_bills`, `fpl_payments`, `fpl_usage` (`utility/v1`) | `.mcpb` on each release from v0.5.0; `fpl-cli` plugin in `claude-plugins` | home module: `fpl mcp --http` from v0.5.0 |
| town-of-jupiter-fl-cli (`tojfl`) | `jupiter_balance`, `jupiter_bills`, `jupiter_payments`, `jupiter_usage` (`utility/v1`) | `.mcpb` on each release from v0.5.0; `town-of-jupiter-fl-cli` plugin in `claude-plugins` | home module: `tojfl mcp --http` from v0.5.0 |
| loxahatchee-river-fl-cli (`lrfl`) | `loxahatchee_balance`, `loxahatchee_bills`, `loxahatchee_payments`, `loxahatchee_usage` (`utility/v1`) | `.mcpb` on each release from v0.8.0; `loxahatchee-river-fl-cli` plugin in `claude-plugins` | home module: `lrfl mcp --http` from v0.8.0 |
| xfinity-cli (`xfin`) | `xfinity_balance`, `xfinity_bills`, `xfinity_usage` (`utility/v1`, no payments tool) | `.mcpb` on each release from v0.10.0; `xfinity-cli` plugin in `claude-plugins` | home module: `xfin mcp --http` from v0.10.0 |
| schwab-cli (`schw`) | `schwab_portfolio`, `schwab_transactions` | `.mcpb` on each release from v0.2.0; `schwab-cli` plugin in `claude-plugins` | home module: `schw mcp --http` from v0.2.0 |
| nelnet-cli (`nlnt`) | `nelnet_loans`, `nelnet_payments`, `nelnet_repayment`, `nelnet_tax`, `nelnet_documents` | `.mcpb` on each release from v0.3.0, with Windows from v0.4.0; `nelnet-cli` plugin in `claude-plugins` | home module: `nlnt mcp --http` from v0.3.0 |
| chase-cli (`chse`) | `chase_transactions`, `chase_exports` (over CSV files in a folder; no provider, no credential) | `.mcpb` on each release from v0.2.0; `chase-cli` plugin in `claude-plugins` | home module: `chse mcp --http` from v0.2.0 |
| lofty-cli (`lofty`) | `lofty_account`, `lofty_orders`, `lofty_trades`, `lofty_property` | `.mcpb` on each release from v0.2.0; `lofty-cli` plugin in `claude-plugins` | home module: `lofty mcp --http` from v0.2.0 |
| campbell-property-management-hoa-cli (`cpmfl`) | `campbell_balance`, `campbell_bills`, `campbell_payments` (`utility/v1`), `campbell_requests`, `campbell_documents` | `.mcpb` on each release from v0.2.0; `campbell-property-management-hoa-cli` plugin in `claude-plugins` | home module: `cpmfl mcp --http` from v0.2.0 |
| rpm-fl-cli (`rpmfl`) | `rpm_summary`, `rpm_properties`, `rpm_transactions`, `rpm_rent`, `rpm_documents` | `.mcpb` on each release from v0.3.0; `rpm-fl-cli` plugin in `claude-plugins` | home module: `rpmfl mcp --http` from v0.3.0 |
| lofty-pm-cli (`lofty-pm`) | `loftypm_pending`, `loftypm_votes`, `loftypm_digest`, `loftypm_ledger` (over the store `scan` fills; no provider, no credential on stdio) | `.mcpb` on each release from v0.2.0; `lofty-pm-cli` plugin in `claude-plugins` | home module: `lofty-pm mcp --http` from v0.2.0 |
| kin-cli (`kin`) | `kin_policies`, `kin_policy`, `kin_documents`, `kin_payments` | `.mcpb` on each release from v0.2.0; `kin-cli` plugin in `claude-plugins` | home module: `kin mcp --http` from v0.2.0 |
| govee-cli (`govee`) | `govee_devices`, `govee_device_state`, `govee_scenes`; writes `govee_power`, `govee_light`, one named light or plug each | `.mcpb` on each release from v0.4.0, with Windows, and the API key in its settings; `govee-cli` plugin in `claude-plugins` | home module: `govee mcp --http` from v0.4.0, reads only unless `--allow-writes` |
| tplink-cloud-cli (`tplc`) | `tplink_devices`, `tplink_device_state`, `tplink_energy`; writes `tplink_power`, `tplink_light`, one named light, plug, wall switch or outlet each | `.mcpb` on each release from v0.3.0, macOS and Linux only; `tplink-cloud-cli` plugin in `claude-plugins` | home module: `tplc mcp --http` from v0.3.0, reads only unless `--allow-writes` |
| google-home-cli (`ghome`) | `ghome_devices`, `ghome_device_state`; writes `ghome_device_set` (one named light, plug or wall switch) and `ghome_room_lights` (the lights of one named room) | `.mcpb` on each release from v0.9.0, macOS and Linux only; `google-home-cli` plugin in `claude-plugins` | home module: `ghome mcp --http` from v0.9.0, reads only unless `--allow-writes` |
| my-q-cli (`myq`) | `myq_doors`; writes `myq_app_open`, `myq_door_open`, `myq_door_close`, one named door each, on the phone connected to the computer | `.mcpb` on each release from v0.2.0 | home module: `myq mcp --http` from v0.2.0, reads only unless `--allow-writes` |
| divoom-64-cli (`pixoo`) | `pixoo_status`, `pixoo_preview`; writes `pixoo_show`, `pixoo_notify`, `pixoo_settings`, `pixoo_automate` (the panel, its settings, the daemon's feeds) | `.mcpb` packaging in the repo; not yet released | home module: `pixoo mcp --http`, reads only unless `--allow-writes`; not yet released |
| noaa-weather-cli (`wx`) | `wx_rain`, `wx_forecast`, `wx_conditions`, `wx_alerts` | `.mcpb` on each release from v0.4.0, with Windows; `noaa-weather-cli` plugin in `claude-plugins` | home module: `wx mcp --http` from v0.4.0, port 8770. Public data with no credential, and `--http` still requires its bearer token |
| palm-beach-county-appraiser-fl-cli (`pbca`) | `pbca_search`, `pbca_parcel`, `pbca_sales`, `pbca_taxes` | `.mcpb` on each release from v0.2.0, with Windows; `palm-beach-county-appraiser-fl-cli` plugin in `claude-plugins` | home module: `pbca mcp --http` from v0.2.0, port 8771. Public data with no credential, and `--http` still requires its bearer token |
| discord-cli (`discord`) | `discord_servers`, `discord_channels`, `discord_messages`, reads only: a model reads untrusted message text here, so no tool sends, edits, deletes or moderates | `.mcpb` on each release from v0.2.0, with Windows; `discord-cli` plugin in `claude-plugins` | home module: `discord mcp --http` from v0.2.0, port 8772 |
| robinhood-agent-trading-cli (`rhap`) | `rhap_accounts`, `rhap_portfolio`, `rhap_positions`, `rhap_orders`, `rhap_quotes`, reads only, through a closed list of upstream read tools; the CLI places orders, and a test holds that no definition reaches them | `.mcpb` on each release from v0.4.0; `robinhood-agent-trading-cli` plugin in `claude-plugins` | home module: `rhap mcp --http` from v0.4.0, port 8773 |
| target-cli (`tgt`) | `tgt_search`, `tgt_product` | `.mcpb` on each release from v0.2.0, with Windows; `target-cli` plugin in `claude-plugins` | home module: `tgt mcp --http` from v0.2.0, port 8774. Public listings with no credential, and `--http` still requires its bearer token |

Consumers: Claude Code, Claude Desktop, and (path B) a deploy-your-own
Cloudflare Worker reached from claude.ai, which runs a portal CLI's tools on
the user's computer through their own tunnel. The `cli-mcp`
server's generic one-passthrough-tool-per-CLI registration stays for CLIs
without a profile toolset.

## CI

The family gate (matching `google-home-cli`'s workflows, the template for
the rest; this repo's own workflow adopts it in #15): `fmt` / `clippy -D warnings` / `test` / an offline smoke
(`--version`, `--help`, `info`) on **ubuntu-latest**, plus a **targeted macOS
smoke** — build and run the same three commands — rather than a full macOS
matrix, because the only platform-specific sliver is the apple-native keyring
backend and macOS minutes bill at roughly ten times Linux. A separate
**security** job runs `cargo audit` (the CLI itself: rustsec/audit-check fails
publishing its check run once there are unmaintained warnings) and `gitleaks`.
Every workflow file sets `permissions: contents: read` at the top level, from
its first commit, and widens only in the job that needs more: a release job
`contents: write`, the security job `pull-requests: write` and
`security-events: write`. CodeQL reports a workflow without
it as `actions/missing-workflow-permissions`.
Tests are offline and never read the OS keychain (an ad-hoc-signed test
binary would prompt once per item per run).
