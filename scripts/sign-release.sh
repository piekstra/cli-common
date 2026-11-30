#!/usr/bin/env bash
#
# Sign one release's macOS builds with the pk-cli-release certificate and
# publish them as the cli-common release `signed-<bin>-<tag>`, which
# self-update and install-keyread.sh install (docs/keyread.md). Run by
# sign.yml on a GitHub-hosted Mac, in the release-signing environment, with
# REPO, TAG, BIN, P12 (base64), P12_PASSWORD, GH_TOKEN and GITHUB_SHA set.
#
# The key goes into a keychain made for this run, with a random password,
# never on the search list, deleted on exit. The binaries are never run.
set -euo pipefail

SIGNED_REPO="piekstra/cli-common"
fail() {
  echo "sign-release: $*" >&2
  exit 1
}
[[ "${REPO:?}" =~ ^(piekstra|own-your-health)/[a-z0-9-]+$ ]] || fail "bad repository"
[[ "${TAG:?}" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "bad tag"
[[ "${BIN:?}" =~ ^[a-z][a-z0-9-]{0,63}$ ]] || fail "bad binary name"
: "${P12:?}" "${P12_PASSWORD:?}" "${GITHUB_SHA:?}"
if [[ "$REPO" == "$SIGNED_REPO" ]]; then
  [[ "$BIN" == "pk-keyread" ]] || fail "cli-common releases carry only pk-keyread"
elif [[ "$BIN" == "pk-keyread" ]]; then
  fail "only cli-common may publish pk-keyread"
fi
SIGNED_TAG="signed-$BIN-$TAG"
if gh release view "$SIGNED_TAG" -R "$SIGNED_REPO" --json tagName >/dev/null 2>&1; then
  echo "sign-release: $SIGNED_TAG exists; nothing to do"
  exit 0
fi

ROOT=$(cd "$(dirname "$0")/.." && pwd)
umask 077
WORK=$(mktemp -d)
KC="$WORK/sign.keychain-db"
cleanup() {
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

KCPW=$(/usr/bin/openssl rand -hex 24)
security create-keychain -p "$KCPW" "$KC"
security set-keychain-settings "$KC"
security unlock-keychain -p "$KCPW" "$KC"
printf '%s' "$P12" | base64 -D >"$WORK/release.p12"
security import "$WORK/release.p12" -k "$KC" -P "$P12_PASSWORD" -T /usr/bin/codesign >/dev/null
rm -f "$WORK/release.p12"
security set-key-partition-list -S apple-tool:,apple: -k "$KCPW" "$KC" >/dev/null
REQ="identifier \"$BIN\" and certificate leaf = H\"$LEAF\""

mkdir "$WORK/in" "$WORK/out"
gh release download "$TAG" -R "$REPO" -D "$WORK/in" \
  -p "$BIN-aarch64-apple-darwin.tar.gz*" -p "$BIN-x86_64-apple-darwin.tar.gz*"
shopt -s nullglob
archives=("$WORK"/in/*-apple-darwin.tar.gz)
((${#archives[@]} > 0)) || fail "no macOS assets in $REPO $TAG"
for archive in "${archives[@]}"; do
  name=$(basename "$archive")
  if [[ -f "$archive.sha256" ]]; then
    want=$(awk '{print $1; exit}' "$archive.sha256")
    have=$(shasum -a 256 "$archive" | awk '{print $1}')
    [[ "$want" == "$have" ]] || fail "$name does not match its .sha256"
  fi
  dir="$WORK/x-$name"
  mkdir "$dir"
  tar -xzf "$archive" -C "$dir"
  bins=()
  while IFS= read -r -d '' f; do bins+=("$f"); done < <(find "$dir" -type f -name "$BIN" -print0)
  ((${#bins[@]} == 1)) || fail "$name holds ${#bins[@]} files named $BIN"
  file "${bins[0]}" | grep -q 'Mach-O' || fail "$BIN in $name is not Mach-O"
  codesign --force --keychain "$KC" --sign "$LEAF" --options runtime --identifier "$BIN" \
    --timestamp=none "${bins[0]}"
  codesign --verify --strict --all-architectures -R="$REQ" "${bins[0]}"
  codesign -dv "${bins[0]}" 2>&1 | grep -q 'flags=.*runtime' || fail "$name: no hardened runtime"
  echo "sign-release: $name: $(codesign -dvvv "${bins[0]}" 2>&1 | grep '^CDHash=')"
  (cd "$dir" && tar -czf "$WORK/out/$name" .)
  (cd "$WORK/out" && shasum -a 256 "$name" >"$name.sha256")
done

notes="The macOS builds of $REPO $TAG, signed with the pk-cli-release certificate (SHA-1 $LEAF) and the hardened runtime by sign.yml. self-update installs them; see docs/keyread.md."
gh release create "$SIGNED_TAG" -R "$SIGNED_REPO" --target "$GITHUB_SHA" --draft \
  --title "$BIN $TAG, release-signed" --notes "$notes" --latest=false
gh release upload "$SIGNED_TAG" -R "$SIGNED_REPO" "$WORK"/out/*
expected=$((${#archives[@]} * 2))
got=$(gh release view "$SIGNED_TAG" -R "$SIGNED_REPO" --json assets --jq '.assets | length')
[[ "$got" == "$expected" ]] || fail "$got of $expected assets attached; left as a draft"
gh release edit "$SIGNED_TAG" -R "$SIGNED_REPO" --draft=false --latest=false
echo "sign-release: published $SIGNED_TAG"
