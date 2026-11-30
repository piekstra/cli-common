# pk-keyread: one Keychain grant for every family CLI

## What it does

A family CLI keeps its secrets in a `pk_cli_auth::vault::Vault`: one Keychain item
(`piekstra.<bin>` / `vault-key`) holding the vault's key. A binary with no Apple team ID
needs a `cdhash:` entry in that item's partition list for each build, so every new build
of a CLI used to raise one dialog for that CLI.

`pk-keyread` is a small helper, built and granted once. It holds the grant for every
vault item and hands each release-signed CLI its own key. When a CLI built on cli-common
v0.41.0 or later reads its vault key:

1. it spawns `~/.local/libexec/pk-keyread read` (or `quiet`, which raises no dialog),
   with an empty environment and pipes for stdin and stdout;
2. while the helper waits on stdin, the CLI checks the helper's running code: identifier
   `pk-keyread`, signed by the pinned leaf, the hardened runtime. A helper that fails is
   killed, and nothing it says is read;
3. the CLI closes stdin, and the helper goes on;
4. the helper checks its parent, named by its audit token: signed by the pinned leaf, the
   hardened runtime, and an identifier made only of lowercase letters, digits and `-`;
5. it reads `piekstra.<identifier>` / `vault-key`, and nothing else, writes the item's
   bytes to stdout, zeroes its buffer and exits 0.

The pinned leaf is `pk-cli-release` (`signing/pk-cli-release.pem`, SHA-1
`654788addb01b3654cac16128cc637b54504cd1c`, `CALLER_LEAF_SHA1` in
`crates/pk-keyread/src/lib.rs`).

Anything but a key falls back to the CLI's direct read, as before: no helper installed, a
helper that fails the check, a refused caller (a local build), an absent item, a declined
dialog. A CLI never reads less than it did before.

| Exit | Meaning |
|---|---|
| 0 | the key is on stdout |
| 2 | usage |
| 10 | no such item |
| 11 | the item is there and needs a person: `quiet`, or a locked keychain |
| 12 | refused: the caller failed the check, its parent exited, or stdout is not a pipe |
| 13 | the person declined the dialog |
| 14 | any other keychain failure |

The key is never in argv, the environment, a log or a file. The helper refuses a stdout
that is not a pipe or socket, writes with no buffer of its own in between, and zeroes the
framework's buffer before freeing it. The CLI reads into a buffer that is zeroed on drop.

## Release signing

The `pk-cli-release` private key exists in one place: the `RELEASE_SIGNING_P12` and
`RELEASE_SIGNING_P12_PASSWORD` secrets of cli-common's `release-signing` environment,
which only `main` may use. It was generated on a RAM disk with `/usr/bin/openssl`, never
in a keychain, and the RAM disk was destroyed once the secrets were set. No other copy
exists. Losing it means a new certificate, a new `CALLER_LEAF_SHA1`, a helper release,
and one dialog per vault.

- `.github/workflows/sign.yml` runs hourly and on dispatch from `main`, on a GitHub-hosted
  Mac. That runner is free on a public repository and is not a machine of the owner's.
  `scripts/sign-plan.sh` lists the latest release of every public, unarchived `*-cli`
  repository of `piekstra` and `own-your-health`, plus cli-common's own, that has
  `<bin>-<arch>-apple-darwin.tar.gz` assets and no signed build yet.
  `scripts/sign-release.sh` checks each archive against its `.sha256`. It signs the binary
  with `codesign --options runtime --identifier <bin>` from a keychain made for the run,
  verifies the result against the pinned requirement, and publishes the
  `signed-<bin>-<tag>` release of cli-common with the same asset names. It never runs the
  binaries. It refuses to sign `pk-keyread` from any repository but cli-common.
- `.github/workflows/keyread-release.yml` builds the helper for both macOS architectures
  on each cli-common `v*` tag, with `--locked` and without the test feature, and attaches
  the builds to that tag's release. `sign.yml` then publishes `signed-pk-keyread-<tag>`.
- `self-update` on macOS installs `signed-<bin>-v<version>` when it exists. Before
  installing, it checks the build against the pinned requirement: identifier `<bin>`, the
  release leaf, the hardened runtime, every architecture. It installs it unchanged, never
  re-signed. A signed build that fails the check is an error, and nothing is installed.
  With no signed build yet, it installs the repository's own build, re-signed with
  `pk-cli-codesign` as before, and says that macOS will ask.
- A local build (`make install`, `cargo build`) is signed by `pk-cli-codesign`. The helper
  refuses it, so it reads the key directly and meets a dialog, as every build used to.

## Migration

The first time the helper reads an item, macOS asks whether `pk-keyread` may use it.
Always Allow adds the helper to the item's access list and its `cdhash:` to the partition
list. That costs one dialog per CLI, once. After that, every release-signed build of the
CLI reads its key with no dialog. `auth key --no-dialog` shows it: with the helper granted,
it exits 0 on a new build.

A vault made by a CLI's first sign-in is created by the CLI itself, so its first read
through the helper also asks once.

A new build of the helper is a new cdhash and costs one dialog per item again. The helper
therefore has its own version (`pk-keyread --version`), separate from cli-common's, and
is reinstalled only when the CHANGELOG says `pk-keyread` changed.

## Install

```sh
scripts/install-keyread.sh v0.41.0
```

It downloads `signed-pk-keyread-v0.41.0` for this Mac's architecture. It checks the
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
| spawns the helper itself, or gives it a stdout of its own | — | refused: the helper answers only a parent that passes the check, and only over a pipe |
| asks the helper for another CLI's key | — | impossible: the item comes from the caller's signed identifier, never from input |
| puts its own program at the helper's path, to hand a CLI a key it knows | — | the CLI checks the helper's signature before reading anything, and falls back to the direct read |
| kills the CLI so another process inherits the helper's pipe | — | the helper rechecks its parent before reading and before writing. A process whose parent exits is moved to launchd, so it is refused |
| copies the key item or reads the vault files | gets ciphertext | the same |

### What is left

- **Getting code through the release pipeline.** A same-user process can read the
  owner's GitHub credentials (`gh` reads its token from the keychain with its own grant),
  so it could publish a release of a family repository whose code reads keys, and
  `sign.yml` would sign it. The barrier is no longer one local command. The attacker has
  to push a tag, publish a release and wait up to an hour for the signer, all of it
  visible on GitHub and kept in its history.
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

- a correctly signed caller gets its own item only, in both modes, after checking the
  helper;
- an absent item, and one the helper is not granted, are reported (`quiet` raises no
  dialog);
- the helper refuses an ad hoc caller, another certificate, a caller without the hardened
  runtime, the helper's own identifier, a dotted identifier, a stdout that is a file, and
  a parent that exits during the check;
- the CLI's check refuses a helper signed by another certificate, and an ad hoc one;
- self-update's file check accepts only the right identifier, leaf and runtime.

An installed helper is never a test build: `pk-keyread --version` says when it is one,
and both `keyread-release.yml` and `install-keyread.sh` refuse one.
