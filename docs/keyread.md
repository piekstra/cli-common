# pk-keyread: one Keychain grant for every family CLI

## What it does

A family CLI keeps its secrets in a `pk_cli_auth::vault::Vault`: one Keychain item
(`piekstra.<bin>` / `vault-key`) holding the vault's key. A binary with no Apple team ID
needs a `cdhash:` entry in that item's partition list for each build, so every new build
of a CLI used to raise one dialog for that CLI.

`pk-keyread` is a small helper, built and granted once. It holds the grant for every
vault item and hands each release-signed CLI its own key. When a CLI built on cli-common
v0.41.0 or later reads its vault key:

1. it registers a Mach port of its own and spawns `~/.local/libexec/pk-keyread read` (or
   `quiet`, which raises no dialog) suspended, with an empty environment, `/dev/null` for
   stdio and no other descriptor. The child inherits a send right to the port;
2. it checks the suspended child's code: identifier `pk-keyread`, signed by the pinned
   leaf, the hardened runtime. A child that fails is killed before it runs an
   instruction;
3. it resumes the child, which sends the CLI's port a right to a port of its own. The
   message's audit token must name the child and pass the same check;
4. the CLI sends that port a request carrying a reply right to a new port of its own;
5. the helper checks the request's audit token: the token of its parent, signed by the
   pinned leaf, the hardened runtime, and an identifier made only of lowercase letters,
   digits and `-`;
6. it reads `piekstra.<identifier>` / `vault-key`, and nothing else, checks the token
   again, answers on the reply right with the item's bytes, zeroes its buffers and exits 0.
   The CLI takes the answer only from the token the helper announced itself with.

Every check is made on the audit token a Mach message carried, which is the token its
sender had when it sent it. `exec` gives a process a new token, and macOS finds no code
for the old one (`errSecCSNoSuchCode`), so a process cannot send first and exec a genuine
binary after. A Unix socket's peer token would not do: on macOS 27 it is the peer's token
when asked, so a process could set a connection up and then exec a genuine CLI or helper
to pass the check, and keep a copy of the connection in a forked child.

The pinned leaf is `pk-cli-release` (`signing/pk-cli-release.pem`, SHA-1
`654788addb01b3654cac16128cc637b54504cd1c`, `CALLER_LEAF_SHA1` in
`crates/pk-keyread/src/lib.rs`).

A read goes in this order (`pk_cli_auth::keyread`):

1. the helper, `quiet`: the key, once the helper holds the item's grant;
2. when the helper says the item needs a person: this build's own read with no dialog,
   which finds the key when this build was granted before;
3. when that also needs a person, and the read may ask: the helper, `read`. Its one
   dialog is the CLI's migration: Always Allow grants the helper, which then answers
   every later release silently.

A declined helper dialog is final: the read fails, and this build does not raise a second
dialog. Anything else falls back to the CLI's direct read, as before: no helper installed,
a helper that fails the check, a refused caller (a local build), an absent item. Apart from
a declined dialog, a CLI never reads less than it did before. `auth key` says what the
helper answered, or why it was not used, in its `pk-keyread` line (`helper` in
`auth-key/v1`).

| Exit | Meaning |
|---|---|
| 0 | the key was sent |
| 2 | usage |
| 10 | no such item |
| 11 | the item is there and needs a person: `quiet`, or a locked keychain |
| 12 | refused: the request's token is not the parent's, or failed the check |
| 13 | the person declined the dialog |
| 14 | any other keychain failure |

The helper's exit status is the answer it sent; the CLI reads the message, not the status.

The key is never in argv, the environment, a log or a file. It travels in one Mach
message to a port only the asking CLI holds. The helper zeroes its message buffer and the
framework's buffer before freeing it; the CLI copies the key into a buffer zeroed on drop
and zeroes its message buffer.

## Release signing

The `pk-cli-release` private key exists in one place: the `RELEASE_SIGNING_P12` and
`RELEASE_SIGNING_P12_PASSWORD` secrets of cli-common's `release-signing` environment,
which only `main` may use. It was generated on a RAM disk with `/usr/bin/openssl`, never
in a keychain, and the RAM disk was destroyed once the secrets were set. No other copy
exists. Losing it means a new certificate, a new `CALLER_LEAF_SHA1`, a helper release,
and one dialog per vault.

- **What gets signed.** Before the key is touched, a release must pass four checks
  (`scripts/lib/sign-checks.sh`), and a refusal is logged with its reason:
  1. its tag is an annotated tag signed by a key in `signing/allowed_signers`, the
     owner's SSH signing key, checked with `git verify-tag` against that file and never
     against whatever key the tag carries;
  2. the tag's commit is on the repository's default branch;
  3. the binary it would be signed as is declared at that commit: a `[[bin]]` name or a
     package name in the root `Cargo.toml` or a workspace member's
     (`scripts/lib/cargo_bins.py`), so one repository's release is never signed as another
     CLI, which would read that CLI's key;
  4. every macOS archive carries a GitHub artifact attestation from that repository's own
     release workflow (`release.yml`; `keyread-release.yml` for cli-common), for that tag
     and commit, made on a GitHub-hosted runner (`gh attestation verify
     --signer-workflow … --source-ref refs/tags/<tag> --source-digest <commit>
     --deny-self-hosted-runners`). A repository's release workflow adds
     `actions/attest-build-provenance` to its build job for this.

  So publishing a release is not enough to get a signature. Neither is write access to
  a repository, the `piekstra-dev` bot's token, nor a session with `gh`: each lacks the
  owner's tag-signing key.
- `.github/workflows/sign.yml` runs hourly and on dispatch from `main`, on a GitHub-hosted
  Mac. That runner is free on a public repository and is not a machine of the owner's.
  `scripts/sign-plan.sh` lists the latest release of every repository in
  `signing/family-clis`, a committed list of `owner/repo bin`, and cli-common's latest
  `pk-keyread-v*`, that has no signed build yet. A public `*-cli` repository of
  `piekstra` or `own-your-health` with macOS builds that the list misses is logged. A
  release is signed only with both `aarch64` and `x86_64` archives
  (`<bin>-<arch>-apple-darwin.tar.gz`), each with its `.sha256` and attestation; one
  still missing an architecture is refused, and a later run signs it.
  A dispatch whose release is refused fails the run; a lookup that fails for any reason
  but a 404 is logged and the release skipped. Every refusal is a warning annotation on
  the run and a line in its summary (`scripts/sign-report.sh`). `scripts/sign-release.sh` requires a
  `.sha256` for each archive and checks it, checks that the list names the binary for the
  repository, and replaces a draft left by a run that
  stopped before publishing. It signs the binary
  with `codesign --options runtime --identifier <bin>` from a keychain made for the run,
  verifies the result against the pinned requirement, and publishes the
  `signed-<bin>-v<version>` release of cli-common with the same asset names. It never runs the
  binaries. It refuses to sign `pk-keyread` from any repository but cli-common.
- `.github/workflows/keyread-release.yml` builds the helper for both macOS architectures
  on each `pk-keyread-v<version>` tag of cli-common, the crate's own version, never on
  cli-common's `v*` tags. It uses a pinned toolchain, `--locked`, and no test feature,
  refuses a tag that is not the crate's version and a build carrying the test marker,
  attests the builds and attaches them to that tag's release; a re-run completes a draft
  and leaves a published release alone. `sign.yml` then publishes
  `signed-pk-keyread-v<version>`. An unchanged helper is never rebuilt, so a cli-common
  release costs no dialog.
- `self-update` on macOS installs `signed-<bin>-v<version>` when it exists. Before
  installing, it checks the build against the pinned requirement: identifier `<bin>`, the
  release leaf, the hardened runtime, every architecture. It installs it unchanged, never
  re-signed. A signed build that fails the check is an error, and nothing is installed.
  With no signed build yet, or when it cannot be fetched, it installs the repository's
  own build, re-signed with the identity `scripts/dev-sign.sh` would choose
  (`PK_SIGN_IDENTITY`, else an Apple Development identity, else `pk-cli-codesign`) and
  the code identifier `<bin>`, and says why and whether macOS will ask: an Apple
  Development build reads with no dialog once its team was allowed, a `pk-cli-codesign`
  one asks once per item. `self-update --json`'s result then carries `signed_with`:
  `"apple_development"`, `"self_signed"`, `"override"`, or `null` when it was left ad hoc
  signed. A CLI already at the latest version but not release-signed is told whether a
  release-signed build of its version exists (`release_signed_available`, true or false,
  in `self-update --check --json` and in `self-update --json`'s result;
  `release_signed_lookup: "failed"` when the lookup failed). On a terminal `self-update`
  asks before putting it in place; `-y` puts it in place without asking; otherwise
  nothing is replaced, since the running build may be a local one of the same version.
- A local build (`make install`, `make dev`) is signed by `scripts/dev-sign.sh`: an Apple
  Development identity when the keychain has one, else `pk-cli-codesign`. The helper refuses
  both and the CLI reads the key directly. A `pk-cli-codesign` build meets a dialog, as every
  build used to; an Apple Development build reads with no dialog once its team was granted.

## Migration

The first time the helper reads an item, macOS asks whether `pk-keyread` may use it.
Always Allow adds the helper to the item's access list and its `cdhash:` to the partition
list. That costs one dialog per CLI, once. After that, every release-signed build of the
CLI reads its key with no dialog. `auth key --no-dialog` shows it: with the helper granted,
it exits 0 on a new build.

A vault made by a CLI's first sign-in is created by the CLI itself, so its first read
through the helper also asks once.

A new build of the helper is a new cdhash and costs one dialog per item again. The helper
therefore has its own version (`pk-keyread --version`) and its own tag,
`pk-keyread-v<version>`, separate from cli-common's, and is reinstalled only when the
CHANGELOG says `pk-keyread` changed.

## Install

```sh
scripts/install-keyread.sh v1.0.0
```

The argument is the helper's version. It downloads `signed-pk-keyread-v1.0.0` for this
Mac's architecture. It checks the
archive's sha256, the pinned requirement, the hardened runtime, and that the build is not
a test build, then puts the helper at `~/.local/libexec/pk-keyread`. It signs nothing and
reads no keychain item.

## Threat model

The adversary is a process running as the same user, on the same Mac, without root. Each
row compares what it could do before pk-keyread with what it can do now.

| A same-user process… | Before | With pk-keyread |
|---|---|---|
| reads an item directly | refused until someone answers a dialog | the same: the helper changes an item's lists only through the person's Always Allow |
| signs its own program as a family CLI with `pk-cli-codesign` (`codesign -s pk-cli-codesign -i medrec ./program`, about 0.1 s, no dialog: that key trusts `codesign`) | meets a dialog: the program's cdhash is not in the partition list | meets the same dialog: the helper refuses `pk-cli-codesign` signatures |
| signs its own program with `pk-cli-release` | — | cannot: that key is only in GitHub Actions |
| runs the real CLI with `DYLD_INSERT_LIBRARIES` | runs its code inside the CLI, which reads the key with the CLI's own grant | the helper answers only callers with the hardened runtime, under which macOS ignores `DYLD_*` variables; a local build without it gets no key from the helper, and its direct read is as before |
| spawns the helper itself and asks it | — | refused: the request's token is its own, which fails the check |
| spawns the helper, sends a request, then execs a genuine CLI so the helper's parent passes | — | refused: the request's token is the one it was sent with, which names the old image or, after the exec, no code |
| spawns the helper and gets a genuine CLI to send the request | — | a genuine CLI sends requests only to a port its own checked child announced, and the reply right it sends is to a port only it holds |
| asks the helper for another CLI's key | — | impossible: the item comes from the caller's signed identifier, never from input |
| puts its own program at the helper's path, to hand a CLI a key it knows | — | the CLI checks the child while it is suspended and kills it before it runs; a program that execs the real helper never gets to |
| sends a CLI's port an announcement or answer of its own | — | the CLI takes each message only from its checked child's token |
| copies the key item or reads the vault files | gets ciphertext | the same |

### What is left

- **Changing cli-common's `main`.** `sign.yml`, the scripts it runs and
  `signing/family-clis` are read from cli-common's `main`, and every run there receives
  the certificate's key. Whoever can change `main` decides what gets signed, with no
  tag-signing key involved: a change that drops a check, lists another repository, or
  prints the secret is signed with on the next hourly run. `main` takes a pull request
  with one approval. The `piekstra-dev` bot has write access and its approval counts,
  and the owner is an admin; a same-user process can use either token, since `gh` and
  `cr` read theirs from the keychain with their own grants. `.github/CODEOWNERS` names
  the owner for the signing paths (the two workflows, the `sign-*` scripts and their
  library, `signing/`, `crates/pk-keyread/`, `crates/pk-cli-selfupdate/`,
  `crates/pk-cli-auth/src/keyread.rs`, and the workspace `Cargo.toml` and `Cargo.lock`,
  which decide the helper's dependencies). Turning on
  code-owner review for `main` would take the bot's approval out of that route. Nothing
  in GitHub's settings stops a process that drives the owner's own admin session: that
  session can change the settings too. What remains is that every change is a commit on
  `main`, and every signature a run in the public Actions log.
- **Getting code through a family repository's release.** A same-user process can read the
  owner's GitHub credentials and the `piekstra-dev` bot's token (`gh` and `cr` read
  theirs from the keychain with their own grants). With those it can push to a family
  repository and publish a release, but `sign.yml` signs nothing without a tag signed by
  the owner's key, a commit on the default branch, and an attestation from the
  repository's own workflow. Its remaining route is to get code reviewed and merged to
  the default branch, then tag it with the owner's signing key. All of that is visible
  on GitHub and kept in its history.
- **For a family repository, the tag-signing key is the barrier.** It is `~/.ssh/id_rsa` (`user.signingkey`). If a
  same-user process can use that key without a person, by reading an unencrypted file or
  through an agent that signs without asking, it can sign a tag itself. The check is then
  only as strong as the review that puts code on the default branch, and the bot's token
  on this Mac can approve. Keeping the signing key behind a passphrase prompt, or in an
  agent that asks for each signature (1Password's SSH agent, or a Secure Enclave key),
  closes that route.
- **The previous barrier was a dialog.** Before, an imposter got the key the moment the
  person clicked Allow on a dialog that looked like every upgrade's. With pk-keyread,
  routine upgrades raise no dialog. A dialog then means a local build or a new helper,
  which makes it easier to notice.
- **Out of scope:** root; a process allowed to debug the CLI (`task_for_pid` needs root
  or the debugger's authorisation on macOS, and the hardened runtime refuses it without
  the `get-task-allow` entitlement, which release builds do not carry); someone who
  answers the dialog, since Always Allow for a program is the person's choice; the
  vault's files and their encryption, which are unchanged.

## Tests

`cargo test -p pk-keyread --features test-keychain` (`make keyread-check`, and CI's macOS
job) builds a helper that reads only a keychain file and a leaf named in its environment,
and refuses to start without them. The test makes a temporary keychain with a password it
knows, never on the search list, two throwaway signing certificates in it, and synthetic
items. It signs the helper and copies of `examples/caller.rs`, then checks that:

- a correctly signed caller gets its own item only, in both modes, and an empty item is
  a failure, not a key;
- an absent item, and one the helper is not granted, are reported (`quiet` raises no
  dialog);
- the helper refuses an ad hoc caller, another certificate, a caller without the hardened
  runtime, the helper's own identifier and a dotted identifier;
- the helper refuses an ad hoc process that sends a request and then execs a correctly
  signed caller;
- the CLI kills, before it runs, a program at the helper's path, ad hoc or signed as a
  CLI, and refuses a helper signed by another certificate, and an ad hoc one;
- the Mach exchange carries each sender's token, and a reply right dropped unanswered
  ends the wait.
- self-update's file check accepts only the right identifier, leaf and runtime.

An installed helper is never a test build. A test build alone carries the marker
`pk-keyread-test-keychain-build` (a constant compiled in only with the feature, which
`make keyread-check` checks both ways), and both `keyread-release.yml` and
`install-keyread.sh` refuse a binary that has it. The fixtures run one at a time, since
each changes the one per-user keychain search list on a CI runner.
