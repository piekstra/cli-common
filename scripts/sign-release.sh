#!/usr/bin/env bash
#
# Sign one release's macOS builds with the pk-cli-release certificate and
# publish them as the cli-common release `signed-<bin>-<tag>`, which
# self-update and install-keyread.sh install (docs/keyread.md). Run by
# sign.yml on a GitHub-hosted Mac, in the release-signing environment, with
# REPO, TAG, BIN, P12 (base64), P12_PASSWORD, GH_TOKEN and GITHUB_SHA set.
#
# Before the key is touched, the release must pass lib/sign-checks.sh: its
# tag annotated and signed by a key in signing/allowed_signers, its commit on
# the default branch, and every archive attested by the repository's own
# release workflow for that tag and commit on a GitHub-hosted runner.
#
# The key goes into a keychain made for this run, with a random password,
# deleted on exit. codesign finds an identity only in a keychain on the
# search list, so the run's keychain is added to the runner's list and the
# list put back on exit. The binaries are never run.
set -euo pipefail

SIGNED_REPO="piekstra/cli-common"
fail() {
  echo "sign-release: $*" >&2
  exit 1
}
[[ "${REPO:?}" =~ ^(piekstra|own-your-health)/[a-z0-9-]+$ ]] || fail "bad repository"
[[ "${BIN:?}" =~ ^[a-z][a-z0-9-]{0,63}$ ]] || fail "bad binary name"
: "${TAG:?}" "${P12:?}" "${P12_PASSWORD:?}" "${GITHUB_SHA:?}"
ROOT=$(cd "$(dirname "$0")/.." && pwd)
# shellcheck source=scripts/lib/sign-checks.sh
. "$ROOT/scripts/lib/sign-checks.sh"
release_tag "$REPO" "$TAG" || fail "bad tag $TAG for $REPO"
listed "$REPO" "$BIN" "$ROOT" || exit 1
SIGNED_TAG=$(signed_tag "$TAG" "$BIN")
if draft=$(gh release view "$SIGNED_TAG" -R "$SIGNED_REPO" --json isDraft --jq .isDraft 2>/dev/null); then
  if [[ "$draft" != "true" ]]; then
    echo "sign-release: $SIGNED_TAG exists; nothing to do"
    exit 0
  fi
  # A run that stopped before publishing; a draft is never installed.
  echo "sign-release: deleting the leftover draft $SIGNED_TAG"
  gh release delete "$SIGNED_TAG" -R "$SIGNED_REPO" --yes --cleanup-tag
fi

umask 077
WORK=$(mktemp -d)
KC="$WORK/sign.keychain-db"
SEARCH=()
cleanup() {
  if ((${#SEARCH[@]} > 0)); then
    security list-keychains -d user -s "${SEARCH[@]}" || true
  fi
  security delete-keychain "$KC" 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT

# The leaf pinned in the code must be the committed certificate's.
LEAF=$(/usr/bin/openssl x509 -in "$ROOT/signing/pk-cli-release.pem" -noout -fingerprint -sha1 |
  cut -d= -f2 | tr -d : | tr 'A-F' 'a-f')
PINNED=$(sed -n 's/^pub const CALLER_LEAF_SHA1: &str = "\([0-9a-f]*\)";/\1/p' \
  "$ROOT/crates/pk-keyread/src/lib.rs")
[[ -n "$LEAF" && "$LEAF" == "$PINNED" ]] || fail "signing/pk-cli-release.pem is not the pinned leaf"

REQ="identifier \"$BIN\" and certificate leaf = H\"$LEAF\""

COMMIT=$(verified_tag_commit "$REPO" "$TAG" "$ROOT" "$WORK/git") || exit 1
declares_bin "$REPO" "$COMMIT" "$BIN" "$ROOT" || exit 1
mkdir "$WORK/in" "$WORK/out"
patterns=()
archives=()
for arch in "${ARCHS[@]}"; do
  patterns+=(-p "$BIN-$arch-apple-darwin.tar.gz" -p "$BIN-$arch-apple-darwin.tar.gz.sha256")
  archives+=("$WORK/in/$BIN-$arch-apple-darwin.tar.gz")
done
gh release download "$TAG" -R "$REPO" -D "$WORK/in" "${patterns[@]}"
for archive in "${archives[@]}"; do
  [[ -f "$archive" && -f "$archive.sha256" ]] ||
    fail "$REPO $TAG lacks $(basename "$archive") or its .sha256; signed once both architectures are there"
done
for archive in "${archives[@]}"; do
  attested "$REPO" "$TAG" "$COMMIT" "$archive" || exit 1
done
echo "sign-release: $REPO $TAG: signed tag at $COMMIT on the default branch; archives attested"

KCPW=$(/usr/bin/openssl rand -hex 24)
security create-keychain -p "$KCPW" "$KC"
security set-keychain-settings "$KC"
security unlock-keychain -p "$KCPW" "$KC"
printf '%s' "$P12" | base64 -D >"$WORK/release.p12"
security import "$WORK/release.p12" -k "$KC" -P "$P12_PASSWORD" -T /usr/bin/codesign >/dev/null
rm -f "$WORK/release.p12"
security set-key-partition-list -S apple-tool:,apple: -k "$KCPW" "$KC" >/dev/null
while IFS= read -r k; do
  k=${k#"${k%%[![:space:]]*}"}
  k=${k#\"}
  SEARCH+=("${k%\"}")
done < <(security list-keychains -d user)
security list-keychains -d user -s "${SEARCH[@]}" "$KC"
for archive in "${archives[@]}"; do
  name=$(basename "$archive")
  want=$(awk '{print $1; exit}' "$archive.sha256")
  have=$(shasum -a 256 "$archive" | awk '{print $1}')
  [[ "$want" == "$have" ]] || fail "$name does not match its .sha256"
  dir="$WORK/x-$name"
  mkdir "$dir"
  tar -xzf "$archive" -C "$dir"
  bins=()
  while IFS= read -r -d '' f; do bins+=("$f"); done < <(find "$dir" -type f -name "$BIN" -print0)
  ((${#bins[@]} == 1)) || fail "$name holds ${#bins[@]} files named $BIN"
  file "${bins[0]}" | grep 'Mach-O' >/dev/null || fail "$BIN in $name is not Mach-O"
  codesign --force --keychain "$KC" --sign "$LEAF" --options runtime --identifier "$BIN" \
    --timestamp=none "${bins[0]}"
  codesign --verify --strict --all-architectures -R="$REQ" "${bins[0]}"
  codesign -dv "${bins[0]}" 2>&1 | grep 'flags=.*runtime' >/dev/null || fail "$name: no hardened runtime"
  echo "sign-release: $name: $(codesign -dvvv "${bins[0]}" 2>&1 | grep '^CDHash=')"
  (cd "$dir" && tar -czf "$WORK/out/$name" .)
  (cd "$WORK/out" && shasum -a 256 "$name" >"$name.sha256")
done

notes="The macOS builds of $REPO $TAG, signed with the pk-cli-release certificate (SHA-1 $LEAF) and the hardened runtime by sign.yml. self-update installs them; see docs/keyread.md."
gh release create "$SIGNED_TAG" -R "$SIGNED_REPO" --target "$GITHUB_SHA" --draft \
  --title "$BIN $TAG, release-signed" --notes "$notes" --latest=false
gh release upload "$SIGNED_TAG" -R "$SIGNED_REPO" "$WORK"/out/*
expected=$((${#ARCHS[@]} * 2))
got=$(gh release view "$SIGNED_TAG" -R "$SIGNED_REPO" --json assets --jq '.assets | length')
[[ "$got" == "$expected" ]] || fail "$got of $expected assets attached; left as a draft"
gh release edit "$SIGNED_TAG" -R "$SIGNED_REPO" --draft=false --latest=false
echo "sign-release: published $SIGNED_TAG"
