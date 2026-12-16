# Agent guide — cli-common

Shared surface spec + library crates for the piekstra CLI family. Read
`DESIGN.md` (the SPEC) before changing any public shape — downstream CLIs
(`fpl`, `tojfl`, `lrfl`, `xfin`, `utiman`) pin tags of this repo.

## Rules

- **Every public DTO shape is a contract.** Fields carry a `"schema": "<name>/v1"`
  tag; changing a shape means a new `/v2` schema, not an edit to `/v1`.
  - *Additive carve-out:* a shape may gain a field within its existing version
    **iff** the field is optional, defaulted on deserialize, and omitted from
    serialization when empty (`#[serde(default, skip_serializing_if = "…")]`),
    so both older payloads and older consumers are unaffected on the wire.
    Anything else — removing, renaming, retyping, or changing the meaning of a
    field — requires `/v2`. (Note the Rust-API caveat: adding a field to an
    all-public struct without `#[non_exhaustive]` still breaks downstream
    struct-literal construction, so provide/keep a constructor and prefer
    `with_*` builder steps for optional fields.)
- **Exit codes 0–6 are frozen** (see `pk-cli-core::CliError`). Never renumber.
- **Secrets never on argv, never in logs.** All ingestion goes through
  `pk-cli-secrets` (`--stdin` / `--from-env` / `--op <REF>` / no-echo
  prompt). 1Password goes through `OnePassword`, one bounded `op read` per
  secret, never retried or polled (DESIGN.md §1.7).
- **One keychain item per credential set** (DESIGN.md §1.7): use
  `CredentialStore::get_json`/`set_json`, migrate legacy layouts on first
  read. Every extra item is a macOS prompt.
- **Mutations gate first, read back after** (DESIGN.md §1.3):
  `pk_cli_core::confirm` before any keychain/network work; success only from
  a read-back, never from the write's status code.
- This repo is public: no employer-internal names, no real account numbers,
  addresses, or personal data in code, fixtures, docs, or git history.
- Keep crates dependency-light; provider-specific logic belongs in the CLIs,
  not here.

## Code signing (macOS)

`scripts/dev-sign.sh <bin>` signs with an **Apple Development** identity when the login keychain
has one (free with any Apple ID, made in Xcode; the script's header has the steps). Its builds
carry a team ID, so after one Always Allow per keychain item every later build reads with no
dialog (tested 2026-12-11: two meta builds with different cdhashes, the second read its key with
`auth key --no-dialog`). Without one it falls back to the self-signed `pk-cli-codesign` identity
(`scripts/setup-dev-signing.sh`, one-time), which keeps the designated requirement stable but
still prompts once per item for each new build. `PK_SIGN_IDENTITY` overrides the choice. The identity lives only in the owner's login keychain — never commit or distribute
it.

The targets below belong in each **family CLI's** Makefile, the repos that
ship a keychain-reading binary. This repo's own Makefile has only the
`verify` gate and no install, dev or release target, so it never produces a
binary meant to run against a real keychain. `example-cli` does store
credentials through the real `keyring` backend on `auth login`; a copy that
ships needs these targets like any family CLI.

**Sign every target that produces a binary.** `cargo build` and
`cargo install` both ad-hoc sign, giving the binary a *new* code identity each
time, so it fails a keychain item's access list and the next run prompts again —
which reads as a flaky keychain rather than a signing problem. Signing fixes the
access list only: the item's partition list pins each binary's `cdhash:` when the
certificate has no Apple team ID, so a signed rebuild still prompts once per item.

Signing only `install` and `dev` is not enough: the binary most often run
during development is `./target/release/<bin>`, produced by the CLI's
`release` target and by its own `verify` through `smoke` (a family CLI's
`verify` builds and runs the binary; this repo's runs no binary). Miss it
and the prompts do not stop, they just move.
Wire the same step into `build`, `release`, `install`, and `dev`:

```make
build: SIGN_TARGET = target/debug/$(BIN)
build:
	$(CARGO) build
	@$(SIGN)

release: SIGN_TARGET = target/release/$(BIN)
release:
	$(CARGO) build --release
	@$(SIGN)

install: SIGN_TARGET = $${CARGO_INSTALL_ROOT:-$$HOME/.cargo}/bin/$(BIN)
install:
	$(CARGO) install --path . --force --locked
	@$(SIGN)

dev: SIGN_TARGET = target/debug/$(BIN)
dev:
	cargo build
	@$(SIGN)

define SIGN
if [ -x "$$HOME/Dev/cli-common/scripts/dev-sign.sh" ]; then \
	"$$HOME/Dev/cli-common/scripts/dev-sign.sh" "$(SIGN_TARGET)"; \
else echo "cli-common/scripts/dev-sign.sh not found — $(SIGN_TARGET) left ad-hoc signed"; fi
endef
```

Verify with `codesign -dv $(which <bin>)`: you want a `TeamIdentifier` (Apple Development) or the
stable `pk-cli-codesign` signature, not `Signature=adhoc`. With `pk-cli-codesign`, every new binary prompts
once per keychain item it reads, as the signing section above explains. A
CLI's `auth key` (DESIGN.md §1.4) is the first call after an install: it reads
the key and says whether macOS asked, and `auth key --no-dialog` says whether
it would ask without raising the dialog, so it is safe for a background or scheduled run.

A vault's key is read through `pk-keyread` first (`docs/keyread.md`), the
helper that holds the grant for every vault. It answers only builds signed
by the `pk-cli-release` certificate, whose key lives only in CI: `sign.yml`
signs each family release's macOS assets, and `self-update` installs them.
`sign.yml` signs a release only when its tag is annotated and signed by a key
in `signing/allowed_signers`, its commit is on the default branch, its binary
is declared in the repository's Cargo manifests, and its archives carry an
attestation from the repository's own `release.yml`
(`actions/attest-build-provenance`); a new CLI is added to `signing/family-clis`.
Tag a release with `git tag -s`. The helper has its own tag,
`pk-keyread-v<its crate version>`: never move it with cli-common's `v*`. Before signing
that tag, read what changed in the helper and what it is built from since the last one:
`git diff pk-keyread-v<previous>..HEAD -- crates/pk-keyread Cargo.toml Cargo.lock` and
`cargo tree -p pk-keyread --locked -e normal`. The tag vouches for all of it.
Those read the key without a dialog once the helper is granted; a local
build still asks. A helper release costs one dialog per vault: change
`crates/pk-keyread` only when it must, and say so in the CHANGELOG.

`install` passes `--locked`. Without it `cargo install` ignores Cargo.lock and
resolves dependencies afresh, so the installed binary is built from newer
crates than the ones the repo tests and audits. With it, the install uses the
reviewed lockfile and fails when that lockfile is out of date.

## Self-view (desktop apps)

`scripts/self-view.sh` launches a family desktop app, then captures, measures
or clicks only a window owned by that launched process tree, and renders web
frontends headless. Never capture or drive a window you did not launch; the
script refuses rather than fall back to a name match. Family apps wrap it
with a fixed pidfile and launch command. Usage, exit codes and wiring are in
README.md, "Self-view for family desktop apps". Its macOS effects live in
`scripts/lib/*.swift`, and each has a test seam (`SELF_VIEW_*`).

## Review agents

`.codereview/agents/cli-family/contract` reviews changes against the rules
above — frozen exit codes, `/v1` schema edits, secret ingestion, and behavior
that belongs here rather than in a downstream CLI. It deliberately does not
review Rust quality; the shared `rust:implementation` lane in
`cr-reviewer-catalog` does that, for every Rust repo rather than only this one.

Agent directories are not auto-discovered. A `cr` profile must list this path
in `agent_sources`, alongside the catalog, or neither reviewer runs.

## Workflow

- `make verify` (format check, clippy `-D warnings`, tests,
  `test-util-check`: `pk-cli-browser` linted and tested with its
  `test-util` feature off and on, `mcp-check`: `pk-cli-mcp` linted and
  tested feature by feature, `wasm-check`: `pk-cli-core` and
  `pk-cli-mcp` (core and `wasm` feature) built and linted for
  `wasm32-unknown-unknown` (`rustup target add wasm32-unknown-unknown`
  once), `wasm-host-check`: the demo module run under the reference
  JavaScript host in Node 22.18 or later, and `scripts-check`: shellcheck
  plus the script tests (self-view, sign-report, sign-checks); the
  `Makefile` defines them and CI runs the same targets) and
  `cargo deny check` must be clean before committing.
- **`pk-cli-mcp`'s default features stay WebAssembly-clean**: no Tokio,
  keyring, processes or blocking I/O outside its `stdio`, `http` and
  `test-util` features, so a CLI's toolset can run in a deploy-your-own Worker
  (DESIGN.md §1.9, §2.3). `Instant::now` and `SystemTime::now` compile there and
  panic at run time, so the core reads a clock only behind `deadline::Clock`, and
  `SystemClock` is gated off that target. Its `wasm` feature has no dependencies at all:
  a module's only imports are the five `pk_host` functions, so nothing
  that pulls in `wasm-bindgen` may join it.
- **`mcp --http` never listens beyond loopback and never starts open.**
  `crates/pk-cli-mcp/src/http.rs` binds 127.0.0.1 with no flag for another
  address, refuses to start without a bearer token, and checks the token,
  `Host` and `Origin` before rmcp sees a request; `example-cli`'s
  `tests/mcp_http.rs` holds each refusal. A change that loosens any of
  them belongs in the connector README's threat model in the same PR.
- **The WebAssembly ABI and its host change together.** The ABI is
  documented in `crates/pk-cli-mcp/src/wasm/mod.rs`; the reference host is
  `crates/pk-cli-mcp/js/pk-host.ts`, and a Worker copies that file rather
  than reimplementing it. `connector/src/pk-host.ts` is that copy: change
  both in the same commit (CI `cmp`s them). A change that breaks an
  existing module bumps `ABI_VERSION`.
- **`connector/` is a template users deploy, not a service we run.** It
  must stay self-contained (the Deploy to Cloudflare button copies only
  that folder), commits no module binary (`modules.json` pins each by
  release URL and SHA-256; the build fetches and verifies), and holds no
  real key anywhere: its tests generate dummy keys and run against the
  localhost mock. Nothing here logs in to Cloudflare or deploys. Its gate
  is `make connector-check` (`npm ci`, typecheck, unit tests, then
  `scripts/e2e.sh`: the OAuth and MCP flow under `wrangler dev --local`),
  which CI's `connector` job runs.
- `example-cli` must keep compiling and demonstrating the full surface — it is
  the template new CLIs copy.
- Releases: bump `workspace.package.version`, update `CHANGELOG.md`, tag
  `vX.Y.Z`. Downstream CLIs consume via `tag = "vX.Y.Z"` git deps.
