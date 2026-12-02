#!/usr/bin/env bash
#
# What sign.yml signs: a JSON array of {repo, tag, bin} on stdout, for each
# release that has macOS assets and no release-signed build in cli-common
# yet. With REPO and TAG set (a dispatch), that one release; otherwise the
# latest release of every public, unarchived `*-cli` repository of the
# owners below, and cli-common's own latest (the pk-keyread helper).
#
# A release is listed only when its tag passes the checks in
# lib/sign-checks.sh, its binary is declared by the repository, and its macOS
# archive has an attestation; each refusal is logged on stderr. A dispatch
# whose release is refused exits 1. sign-release.sh checks everything again. Needs gh
# signed in (GH_TOKEN). Reads only; signs and publishes nothing.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
# shellcheck source=scripts/lib/sign-checks.sh
. "$ROOT/scripts/lib/sign-checks.sh"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

OWNERS=(piekstra own-your-health)
SIGNED_REPO="piekstra/cli-common"

# The one binary a release's macOS assets name, or nothing.
bin_of() {
  gh release view "$2" -R "$1" --json assets \
    --jq '[.assets[].name | capture("^(?<b>[a-z][a-z0-9-]{0,63})-(aarch64|x86_64)-apple-darwin\\.tar\\.gz$").b] | unique | if length == 1 then .[0] else empty end' \
    2>/dev/null || true
}

# Whether cli-common already has `signed-<bin>-<tag>`: 0 yes, 1 no, 2 the
# lookup failed for another reason (logged). A draft counts as no;
# sign-release.sh replaces it.
signed_exists() {
  local err
  if err=$(gh api "repos/$SIGNED_REPO/releases/tags/$1" --silent 2>&1); then
    return 0
  fi
  if [[ "$err" == *"HTTP 404"* ]]; then
    return 1
  fi
  echo "sign-plan: looking up $1 failed: $err" >&2
  return 2
}

# List `repo` `tag` when it is to be signed. Returns 1 when it is refused.
consider() {
  local repo=$1 tag=$2 bin found
  if [[ ! "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "refused $repo $tag: not a vX.Y.Z tag" >&2
    return 1
  fi
  bin=$(bin_of "$repo" "$tag")
  if [[ -z "$bin" ]]; then
    echo "refused $repo $tag: no macOS archives naming one binary" >&2
    return 1
  fi
  found=0
  signed_exists "signed-$bin-$tag" || found=$?
  case $found in
    0) return 0 ;;
    2) return 1 ;;
  esac
  local dir commit digest arch
  dir=$(mktemp -d "$WORK/tag.XXXXXX")
  commit=$(verified_tag_commit "$repo" "$tag" "$ROOT" "$dir/git") || return 1
  declares_bin "$repo" "$commit" "$bin" "$ROOT" || return 1
  for arch in aarch64 x86_64; do
    digest=$(gh release download "$tag" -R "$repo" -p "$bin-$arch-apple-darwin.tar.gz.sha256" -O - 2>/dev/null |
      awk 'NR == 1 {print $1}')
    [[ -n "$digest" ]] && break
  done
  if [[ ! "$digest" =~ ^[0-9a-f]{64}$ ]] ||
    [[ "$(gh api "repos/$repo/attestations/sha256:$digest" --jq '.attestations | length' 2>/dev/null || echo 0)" == "0" ]]; then
    echo "refused $repo $tag: its macOS archive has no attestation (add actions/attest-build-provenance to $(signer_workflow "$repo"))" >&2
    return 1
  fi
  jq -nc --arg repo "$repo" --arg tag "$tag" --arg bin "$bin" '{repo: $repo, tag: $tag, bin: $bin}'
}

{
  if [[ -n "${REPO:-}" ]]; then
    if [[ ! "$REPO" =~ ^(piekstra|own-your-health)/[a-z0-9-]+$ ]]; then
      echo "sign-plan: not a family repository: $REPO" >&2
      exit 2
    fi
    consider "$REPO" "${TAG:?a dispatch names the tag}" || exit 1
  else
    for owner in "${OWNERS[@]}"; do
      gh repo list "$owner" --limit 500 --visibility public --no-archived --json name \
        --jq '.[].name | select(endswith("-cli"))' | while read -r name; do
        tag=$(gh release view -R "$owner/$name" --json tagName --jq .tagName 2>/dev/null || true)
        # A release without macOS builds is not a refusal worth a line.
        if [[ -n "$tag" && -n "$(bin_of "$owner/$name" "$tag")" ]]; then
          consider "$owner/$name" "$tag" || true
        fi
      done
    done
    tag=$(gh release list -R "$SIGNED_REPO" --exclude-drafts --limit 100 --json tagName \
      --jq '[.[].tagName | select(test("^v[0-9]+\\.[0-9]+\\.[0-9]+$"))] | first // empty')
    if [[ -n "$tag" ]]; then consider "$SIGNED_REPO" "$tag" || true; fi
  fi
} >"$WORK/plan"
jq -sc . "$WORK/plan"
