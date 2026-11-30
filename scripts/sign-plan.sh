#!/usr/bin/env bash
#
# What sign.yml signs: a JSON array of {repo, tag, bin} on stdout, for each
# release that has macOS assets and no release-signed build in cli-common
# yet. With REPO and TAG set (a dispatch), that one release; otherwise the
# latest release of every public, unarchived `*-cli` repository of the
# owners below, and cli-common's own latest (the pk-keyread helper).
#
# Needs gh signed in (GH_TOKEN). Reads only; signs and publishes nothing.
set -euo pipefail

OWNERS=(piekstra own-your-health)
SIGNED_REPO="piekstra/cli-common"

# The one binary a release's macOS assets name, or nothing.
bin_of() {
  gh release view "$2" -R "$1" --json assets \
    --jq '[.assets[].name | capture("^(?<b>[a-z][a-z0-9-]{0,63})-(aarch64|x86_64)-apple-darwin\\.tar\\.gz$").b] | unique | if length == 1 then .[0] else empty end' \
    2>/dev/null || true
}

consider() {
  local repo=$1 tag=$2 bin
  [[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || return 0
  bin=$(bin_of "$repo" "$tag")
  [[ -n "$bin" ]] || return 0
  if gh release view "signed-$bin-$tag" -R "$SIGNED_REPO" --json tagName >/dev/null 2>&1; then
    return 0
  fi
  jq -nc --arg repo "$repo" --arg tag "$tag" --arg bin "$bin" '{repo: $repo, tag: $tag, bin: $bin}'
}

{
  if [[ -n "${REPO:-}" ]]; then
    if [[ ! "$REPO" =~ ^(piekstra|own-your-health)/[a-z0-9-]+$ ]]; then
      echo "sign-plan: not a family repository: $REPO" >&2
      exit 2
    fi
    consider "$REPO" "${TAG:?a dispatch names the tag}"
  else
    for owner in "${OWNERS[@]}"; do
      gh repo list "$owner" --limit 500 --visibility public --no-archived --json name \
        --jq '.[].name | select(endswith("-cli"))' | while read -r name; do
        tag=$(gh release view -R "$owner/$name" --json tagName --jq .tagName 2>/dev/null || true)
        if [[ -n "$tag" ]]; then consider "$owner/$name" "$tag"; fi
      done
    done
    tag=$(gh release list -R "$SIGNED_REPO" --exclude-drafts --limit 100 --json tagName \
      --jq '[.[].tagName | select(test("^v[0-9]+\\.[0-9]+\\.[0-9]+$"))] | first // empty')
    if [[ -n "$tag" ]]; then consider "$SIGNED_REPO" "$tag"; fi
  fi
} | jq -sc .
