#!/usr/bin/env bash
#
# Install pk-keyread, the helper that holds the Keychain grant for every
# family CLI's vault key (docs/keyread.md), from the release-signed build of
# a cli-common tag:
#
#   scripts/install-keyread.sh v0.41.0
#
# It downloads `signed-pk-keyread-<tag>` (sign.yml's), checks the archive's
# sha256, the pk-cli-release signature with the hardened runtime, and that
# it is no test build, and puts it at ~/.local/libexec/pk-keyread. Nothing is
# signed here. A new helper build is a new cdhash: each vault then asks once
# more, so reinstall only when the CHANGELOG says pk-keyread changed. It
# reads no keychain item.
set -euo pipefail

DEST="$HOME/.local/libexec/pk-keyread"
BASE="https://github.com/piekstra/cli-common/releases/download"
ROOT=$(cd "$(dirname "$0")/.." && pwd)

fail() {
  echo "install-keyread: $*" >&2
  exit 1
}
[[ "$(uname)" == "Darwin" ]] || fail "macOS only"
if [[ $# -ne 1 || ! "$1" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "usage: install-keyread.sh <tag, such as v0.41.0>" >&2
  exit 2
fi
TAG="$1"
case "$(uname -m)" in
  arm64) TARGET=aarch64-apple-darwin ;;
  x86_64) TARGET=x86_64-apple-darwin ;;
  *) fail "unknown architecture $(uname -m)" ;;
esac

LEAF=$(sed -n 's/^pub const CALLER_LEAF_SHA1: &str = "\([0-9a-f]*\)";/\1/p' \
  "$ROOT/crates/pk-keyread/src/lib.rs")
[[ ${#LEAF} -eq 40 ]] || fail "cannot read CALLER_LEAF_SHA1 from crates/pk-keyread/src/lib.rs"
REQ="identifier \"pk-keyread\" and certificate leaf = H\"$LEAF\""

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
ASSET="pk-keyread-$TARGET.tar.gz"
URL="$BASE/signed-pk-keyread-$TAG/$ASSET"
curl -fsSL --proto '=https' -o "$TMP/$ASSET" "$URL" || fail "no release-signed helper at $URL"
curl -fsSL --proto '=https' -o "$TMP/$ASSET.sha256" "$URL.sha256" || fail "no checksum at $URL.sha256"
want=$(awk '{print $1; exit}' "$TMP/$ASSET.sha256")
have=$(shasum -a 256 "$TMP/$ASSET" | awk '{print $1}')
[[ "$want" == "$have" ]] || fail "$ASSET does not match its checksum"
mkdir "$TMP/x"
tar -xzf "$TMP/$ASSET" -C "$TMP/x"
BIN="$TMP/x/pk-keyread"
[[ -f "$BIN" ]] || fail "the archive holds no pk-keyread"

codesign --verify --strict --all-architectures -R="$REQ" "$BIN" ||
  fail "the helper is not signed by pk-cli-release ($LEAF)"
codesign -dv "$BIN" 2>&1 | grep -q 'flags=.*runtime' || fail "the helper lacks the hardened runtime"
if "$BIN" --version | grep -q "test-keychain"; then fail "refusing a test-keychain build"; fi

NEW=$(codesign -dvvv "$BIN" 2>&1 | sed -n 's/^CDHash=//p')
if [[ -x "$DEST" ]]; then
  OLD=$(codesign -dvvv "$DEST" 2>&1 | sed -n 's/^CDHash=//p')
  if [[ "$OLD" == "$NEW" ]]; then
    echo "install-keyread: $DEST is already this build (cdhash $NEW)"
    exit 0
  fi
  echo "install-keyread: replacing cdhash $OLD; each vault asks once more for the new helper"
fi
mkdir -p "$(dirname "$DEST")"
install -m 0755 "$BIN" "$DEST.new"
mv -f "$DEST.new" "$DEST"
echo "install-keyread: $("$DEST" --version) at $DEST (cdhash $NEW)"
