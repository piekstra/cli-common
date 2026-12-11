#!/usr/bin/env bash
#
# Re-sign freshly built dev binaries with a stable identity.
#
# Preferred: an "Apple Development" identity (free with any Apple ID: Xcode >
# Settings > Apple Accounts > Personal Team > Certificates > + > Apple
# Development, and Apple's WWDR G3 intermediate in the keychain). Its binaries
# carry a team ID, so a keychain item's partition list holds `teamid:<team>`
# and every later build reads the item with no dialog: one Always Allow per
# item, once, instead of once per build.
#
# Fallback: the self-signed "pk-cli-codesign" identity (setup-dev-signing.sh),
# whose builds still prompt once per item per build; setup-dev-signing.sh says why.
#
# PK_SIGN_IDENTITY overrides the choice (a name or a SHA-1 hash).
#
#   cargo build && /path/to/cli-common/scripts/dev-sign.sh target/debug/fpl
#
# No-ops with a warning when no identity exists (e.g. CI, Linux).
set -euo pipefail

if [[ "$(uname)" != "Darwin" ]]; then
  exit 0
fi
if [[ $# -eq 0 ]]; then
  echo "usage: dev-sign.sh <binary> [binary…]" >&2
  exit 2
fi

valid="$(security find-identity -v -p codesigning 2>/dev/null || true)"
if [[ -n "${PK_SIGN_IDENTITY:-}" ]]; then
  ID="$PK_SIGN_IDENTITY"; LABEL="$PK_SIGN_IDENTITY"
elif hash="$(grep '"Apple Development: ' <<<"$valid" | head -1 | awk '{print $2}')" && [[ -n "$hash" ]]; then
  ID="$hash"; LABEL="Apple Development"
elif grep -q '"pk-cli-codesign"' <<<"$valid"; then
  ID="pk-cli-codesign"; LABEL="pk-cli-codesign"
else
  echo "[dev-sign] no signing identity: add an Apple Development certificate in Xcode, or run cli-common/scripts/setup-dev-signing.sh" >&2
  exit 0
fi

for bin in "$@"; do
  codesign --force --sign "$ID" "$bin"
  echo "[dev-sign] signed $bin with $LABEL"
done
