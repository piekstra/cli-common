# cli-common

Shared surface specification and library crates for a family of Rust CLIs
([`fpl`](https://github.com/piekstra/fpl-cli),
[`tojfl`](https://github.com/piekstra/town-of-jupiter-fl-cli),
[`lrfl`](https://github.com/piekstra/loxahatchee-river-fl-cli),
[`xfin`](https://github.com/piekstra/xfinity-cli), and friends) so that
scripts, agents, and driver tools like
[`utiman`](https://github.com/piekstra/utiman) can treat every CLI the same
way: same auth commands, same `--json` contract, same exit codes, same
self-update.

**[DESIGN.md](DESIGN.md)** is the specification (SPEC v1);
**[conformance.md](conformance.md)** is the per-CLI checklist;
**[PROFILES.md](PROFILES.md)** is the bar for adding domain profiles
(when a domain boundary earns a `pk-cli-<domain>` crate).

## Crates

| Crate | What it gives a CLI |
|---|---|
| `pk-cli-core` | error type + stable exit codes (0–6), `--json`/text output renderer (incl. `emit_list`/`emit_one`), common global flags, date & `Money` helpers, `cli-info/v1` DTO, what the binary was built from in `--version` and `info` (`version!`, `build_info!`), shared list primitives (`Paged` envelope + `--limit/--since/--until` range flags), the §1.3 confirmation gate (`confirm`), reference resolution (`resolve::pick`), and the `transport` seam (`HttpRequest` with a text or byte body and an optional per-request timeout, for an upload's pieces, `HttpResponse`, the async `Transport` and `PlatformSigner` traits, `block_on`) a provider client is written against so it runs in the terminal binary and in a WebAssembly Worker alike |
| `pk-cli-buildinfo` | the proc macro behind `pk_cli_core::build_info!` and `version!`; a CLI uses those |
| `pk-cli-secrets` | redacting `Secret` type, OS-keychain `CredentialStore` (`piekstra.<bin>`) with one-item JSON credentials (`get_json`/`set_json`) and legacy-service `migrate_from`, keychain reads that raise no dialog (`get_quiet`) and the running binary's signature, `reach` (whether this process can reach the keychain at all: a macOS process that outlived its login session finds no item, nor does one whose `HOME` is not its user's, so an absent item is believed only while the keychain answers, and otherwise the read is exit 5, `keychain_unreachable`; and `login_session`, for a `doctor` row), `--stdin`/`--from-env`/`--op` ingestion (secrets never on argv), 1Password reads through `op`, and a configurable env/keychain/1Password precedence (`SecretResolver`) |
| `pk-cli-config` | non-secret JSON config at `~/.config/<bin>/config.json`, changed with `ConfigStore::update` (load, change and save under an OS lock in `~/.config/<bin>/`, so concurrent writers all land; needs Rust 1.89), and `profile`: one profile per login, the required `--profile` with no default and no environment fallback (exit 2 listing the configured ones), the `profiles` subcommand (list, add, rename, remove, adopt, leftovers), the storage name everything kept for a profile is keyed by, and `profile-list/v1` / `profile-change/v1` (DESIGN.md §2.5) |
| `pk-cli-selfupdate` | `self-update [--check] [-y]` from GitHub Releases, `self-update/v1` DTO, a note after an install (`run_noting`); on macOS the release-signed build from cli-common when there is one, checked and never re-signed (`docs/keyread.md`), else the repository's build re-signed as `scripts/dev-sign.sh` signs |
| `pk-cli-auth` | `auth login/status/logout/set-credential` arg structs, the canonical `auth-status/v1` DTO, `token` (bearer-token claim reads: expiry, `expires_at`), `reauth::with_reauth` (retry a read once after re-authenticating, with the retry-once/no-login-storm rails), `reauth::RunRenewal` (one renewal for a whole run, not tried again once it failed), `password_guard` (keeps what came of sending a stored password and does not resend a refused one until a person decides; `auth retry`; DESIGN.md §2.5), `reset` (`auth reset`: every sign-in in the vault and its key; DESIGN.md §2.5), and `otp` (the one-time-code login: request, park for a `--code` resume, read the code from the mailbox through `gro` for Gmail or `zmail` for Zoho Mail, or prompt), `refresh_lock` (the cross-process lock around a rotating refresh token's renewal; needs Rust 1.89), `sign_out` (`SignOut`: `auth logout` and `profiles remove` for a CLI that also ends the sign-in at its provider, in an order that can be cut off and run again; DESIGN.md §2.5), `oauth` (OAuth 2 sign-in for a native CLI: PKCE S256, `state`, the loopback redirect, the code exchange, refresh and RFC 7591 registration over `Transport`; DESIGN.md §2.4), `vault` (every secret a CLI keeps, encrypted in owner-only files under one keychain item, so a new binary asks once, and a release-signed one not at all: its key is read through `pk-keyread` first; DESIGN.md §2.5), and `key` (`auth key`: one read of that item, past every cache, saying whether macOS asked and what was answered) |
| `pk-keyread` | the helper that holds the Keychain grant for every family CLI's vault key and hands a release-signed CLI its own, over Mach messages checked on each sender's audit token; its client (`client::ask`) and the signature checks (`code`); installed from cli-common's releases with `scripts/install-keyread.sh` (`docs/keyread.md`) |
| `pk-cli-http` | blocking client builder with family defaults, `BlockingTransport` (a blocking client behind the core's `Transport`, keeping its contract; it sends a byte body unchanged and honours a request's timeout), raw `api` passthrough command |
| `pk-cli-arcgis` | read-only queries against an ArcGIS REST layer, how many US counties publish parcel data, over `Transport`: paging by the rows received, errors in HTTP 200 bodies, and a changed response failing instead of reading as no rows |
| `pk-cli-aura` | a Salesforce Experience Cloud site read the way its own pages read it: Aura actions replayed with a signed-in session over `Transport`, the app context read once from the home page, one retry when the framework moved on, rotated cookies handed back, and every answer mapped to an exit code (a lost session is 3 though most of them answer 200; an edge block is 5) |
| `pk-cli-utility` | the `utility/v1` domain profile: `utility-summary/v1` + statement/payment/usage/transaction DTOs; feature `mcp`, the profile's MCP tools, written once over a source each CLI supplies |
| `pk-cli-documents` | the `documents/v1` domain profile: list & download a portal's published files (`document-list/v1`, `document-download/v1`, …) |
| `pk-cli-social` | the `social/v1` domain profile: accounts, posts with their counts, comments and the ones waiting for an answer, on a social platform (`post-list/v1`, `comment-unanswered/v1`, …), and `read`, which refuses a document of another tag |
| `pk-cli-scrape` | dependency-free HTML scanning for providers that answer in rendered pages rather than JSON |
| `pk-cli-drive` | state in the owner's Drive: one backend over a mounted folder, or the Google Drive API (feature `google`: Drive profiles, one Google account each, with the OAuth client and tokens in the vault), with a stale-while-revalidate read cache that never becomes a second source of truth (needs Rust 1.89) |
| `pk-cli-browser` | `auth login --browser` for portals a CLI cannot sign in to itself: a Chrome the owner signs in through, in an owner-only profile the CLI keeps so the provider remembers the device and a re-login often needs no input (`--fresh-profile` for a scratch one, `forget_named_profile` for `auth logout`, `named_profile_exists` for `auth status`, `Launch::clear_site_storage` to keep only its cookies when the provider keeps tokens in site storage, `Launch::sign_in_without_port` for a provider that refuses a sign-in made in a window with a debug port: the sign-in is noticed with `sqlite3` when it is on `PATH`, otherwise the owner quits Chrome), the web session (a `localStorage` entry, `HttpOnly` cookies, or a domain's whole cookie jar) read back over the DevTools protocol from exact hosts only, optionally confirmed by the CLI's own provider read before the tab closes, with one watched request's headers, a log of the app's endpoints, or the bodies of the responses its pages loaded on named paths (`Capture::responses`, ended early by `finish`) for a CLI that needs them; the tab closed at once and Chrome killed; a `test-util` feature, for a CLI's dev-dependencies only, builds what a capture hands over so the CLI's unit tests can run its confirm hook on it (needs Rust 1.85) |
| `pk-cli-mcp` | MCP tools over the CLI's own commands, for Claude Code, Claude Desktop and a deploy-your-own Worker: tool definitions with schemars schemas and explicit annotations, structured results with matching text, paging with filter-bound cursors and a size budget, exit codes as actionable tool errors, the standard server instructions, a late write's check on both clocks (`SendDeadline`); a core that builds for WebAssembly, `<bin> mcp` over stdio (feature `stdio`, on rmcp), the same server on 127.0.0.1 behind a bearer token for the Worker's tunnel to a portal CLI (`<bin> mcp --http`, feature `http`), the toolset as a self-contained WebAssembly module for the deploy-your-own Worker with `HostTransport` for its provider requests (feature `wasm`; reference host `js/pk-host.ts`) and a conformance check for the CLI's tests (feature `test-util`) (needs Rust 1.88) |
| `pk-cli-mcp-wasm-demo` | a toolset exported as a WebAssembly module, which `make wasm-host-check` runs under the reference host; not published |
| `example-cli` | a runnable template wiring it all together — copy it to start a new family CLI |

## Consuming

Pin to a tag as a git dependency:

```toml
[dependencies]
pk-cli-core = { git = "https://github.com/piekstra/cli-common", tag = "v0.1.0" }
pk-cli-secrets = { git = "https://github.com/piekstra/cli-common", tag = "v0.1.0" }
```

Pre-1.0, breaking changes are allowed and noted in [CHANGELOG.md](CHANGELOG.md).
Publication to crates.io is planned once SPEC v1 freezes.

## The contract in one screen

Exit codes: `0` ok · `1` other · `2` usage · `3` auth · `4` not found ·
`5` upstream/provider · `6` confirmation required.

`--json` on any command → the DTO alone on stdout; on failure,
`{"error": {"code", "message"}}` (plus `reason` and `remedy` when the error has
them) and the matching exit code. Canonical DTOs
carry a `"schema"` tag: `auth-status/v1`, `self-update/v1`, `cli-info/v1`,
plus per-profile shapes (e.g. `utility-summary/v1`, `device-rooms/v1`). A CLI
declares its domain profiles in `info` (`"profiles": ["utility/v1"]`).

```console
$ example-cli --json auth status
{
  "schema": "auth-status/v1",
  "required": true,
  "authenticated": true,
  "method": "password",
  "credential_in_keychain": true
}
```

## macOS dev signing

Plain `cargo build` ad-hoc signs, so every build has a new code identity.
`scripts/dev-sign.sh` prefers an Apple Development identity (free in Xcode with any Apple ID):
its team ID lets every later build read a keychain item after one Always Allow. Otherwise:
One-time: `scripts/setup-dev-signing.sh` creates a stable self-signed
`pk-cli-codesign` identity; then re-sign dev builds with
`scripts/dev-sign.sh target/debug/<bin>` (each family CLI wires this up as
`make dev`).

A stable signature does not stop the prompts. It satisfies a keychain item's
access list, but the item's partition list pins each binary's `cdhash:` when the
certificate has no Apple team ID. So every rebuilt binary still asks for one
"Always Allow" per item it reads. `security dump-keychain -a` shows both lists
without reading a secret.

## Self-view for family desktop apps

`scripts/self-view.sh` lets a builder, often an agent, look at and click
through the desktop app it is building. It acts only on a window owned by the
process it launched, or a descendant of that process. It never matches a
window by app name, title or executable path: the owner's own copy of the app
may be running with real data, and it has the same name.

```console
$ S=~/Dev/cli-common/scripts/self-view.sh
$ $S launch --pidfile .self-view/app.pid -- npm run tauri dev
41234
$ $S shot   --pidfile .self-view/app.pid --out /tmp/app.png   # waits up to 30 s for the window
/tmp/app.png
$ $S drive  --pidfile .self-view/app.pid click 120 64          # window-relative points
$ $S bounds --pidfile .self-view/app.pid
212 95 1100 720
$ $S stop   --pidfile .self-view/app.pid
stopped 41234
```

- **Launch the app as a child.** Start the dev loop (`npm run tauri dev`,
  `cargo run`) or the bundle's executable (`Foo.app/Contents/MacOS/foo`)
  through `launch`. Do not use `open`: launchd becomes the parent, so the
  window cannot be tied to the launch, and `shot` refuses.
- **Refusals are the feature.** `shot`, `bounds` and `drive` capture or send
  nothing, and exit with a message, when the pidfile is missing, the PID now
  belongs to another process, the launched process exited (an app that hands
  off to an already-running copy lands here), no on-screen window is owned
  by the launched tree, or the screen is locked. `drive` also refuses when
  another app's window covers the target point after one attempt to raise
  the launched app, and succeeds only once the pointer reads back at the
  target.
- **Exit codes** follow the family table, so a caller can branch without
  parsing messages:

  | Code | Meaning | What to do |
  | --- | --- | --- |
  | 1 | The table's generic code: a safety refusal (another app's window or listener is involved, a non-loopback URL, a launch already tracked) or an unexpected failure; the message says which | read the message |
  | 2 | Usage | fix the call |
  | 3 | Permission missing: Screen Recording (`shot`) or Accessibility (`drive`) | owner grants it |
  | 4 | Nothing to act on: no pidfile, process exited or PID recycled, no window, nothing listening | launch again |
  | 5 | Environment: screen locked, a Swift helper or the browser failed, a tool is missing | retry later or fix the machine |
- **Window pixels only.** `shot` captures the one window with
  `screencapture -l<id>`, never the full screen.
- **Web frontends** that are verified in a browser use
  `web --serve CMD --url http://127.0.0.1:PORT/`. It launches CMD, waits for
  the port, requires every listener on it to be in the launched tree, renders
  the page in a headless Chromium with a throwaway profile (no cookies or
  logins from the owner's browser), writes the PNG and stops CMD. A server
  started earlier with `launch` works with `--pidfile` instead of `--serve`.
  Loopback URLs only.
- **Permissions (macOS):** Screen Recording for `shot`, Accessibility for
  `drive`, both granted to the terminal or agent process.
- **Wiring it into a family app:** keep a thin wrapper in the app repo that
  fixes the pidfile path (gitignored, per checkout, so parallel worktrees do
  not collide) and the launch command, and calls this script from
  `$HOME/Dev/cli-common`. Run the launched app against throwaway data (an
  isolated `HOME`), never the owner's.

`make scripts-check` lints the scripts and runs the script tests:
`scripts/test/self-view.test.sh`, which stubs the window list and so needs no display,
and `scripts/test/sign-report.test.sh` and `scripts/test/sign-checks.test.sh`, which
need no network (the second stubs `gh`).

## Claude on the web and mobile: deploy your own connector

[`connector/`](connector/) is a Cloudflare Worker each user deploys into their
own Cloudflare account and adds to Claude as a custom connector. It serves
official-API CLIs' MCP tools (today coinbase-cli's), each the CLI's own Rust
compiled to a WebAssembly module and pinned by version and SHA-256. The
provider keys are the Worker's secrets; only the owner's passphrase connects
a client. No shared service holds anyone's credentials.

[![Deploy to Cloudflare](https://deploy.workers.cloudflare.com/button)](https://deploy.workers.cloudflare.com/?url=https://github.com/piekstra/cli-common/tree/main/connector)

[connector/README.md](connector/README.md) has the walkthrough and the
threat model.

## Development

```console
cargo test --workspace
cargo clippy --workspace --all-targets
cargo run -p example-cli -- --help
make verify            # the whole Rust gate CI runs
make connector-check   # connector/: typecheck, tests, local OAuth + MCP e2e (needs Node 22.18+)
```

## Privacy

[PRIVACY.md](PRIVACY.md) is the privacy policy for the Google user data the
CLIs on `pk-cli-drive` read through their OAuth client. A Cloud project's
consent screen links to it.

## License

Copyright (C) 2026 Caleb Piekstra. Licensed under the GNU Affero General Public
License, version 3 only (AGPL-3.0-only); see [LICENSE](LICENSE). Releases up to
and including v0.38.0 were published under MIT OR Apache-2.0.
