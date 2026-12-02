# shellcheck shell=bash
#
# The checks a release passes before sign.yml signs its builds
# (docs/keyread.md), sourced by sign-plan.sh and sign-release.sh. Each
# prints why it refused on stderr and returns 1.

# Whether `tag` is a release tag of `repo`: `pk-keyread-vX.Y.Z` in
# cli-common, whose releases sign only the helper, `vX.Y.Z` elsewhere.
release_tag() {
  if [[ "$1" == "piekstra/cli-common" ]]; then
    [[ "$2" =~ ^pk-keyread-v[0-9]+\.[0-9]+\.[0-9]+$ ]]
  else
    [[ "$2" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]
  fi
}

# The cli-common release that holds the signed builds of `bin` at `tag`:
# `signed-<bin>-vX.Y.Z`, the helper's named by its own version.
signed_tag() {
  echo "signed-$2-v${1##*v}"
}

# Whether `repo` is to have `bin` signed: cli-common the helper, any other
# only the binary signing/family-clis names for it.
listed() {
  local repo=$1 bin=$2 root=$3
  if [[ "$repo" == "piekstra/cli-common" ]]; then
    [[ "$bin" == "pk-keyread" ]] && return 0
  elif [[ "$bin" != "pk-keyread" ]] &&
    grep -qxF -- "$repo $bin" <(grep -v '^#' "$root/signing/family-clis"); then
    return 0
  fi
  echo "refused $repo: $bin is not its binary in signing/family-clis" >&2
  return 1
}

# The architectures every signed release has; a release missing one is not
# signed, so a later run signs it once both are there.
# shellcheck disable=SC2034 # used by the scripts that source this
ARCHS=(aarch64 x86_64)

# The workflow whose attestation a repository's macOS builds must carry.
signer_workflow() {
  if [[ "$1" == "piekstra/cli-common" ]]; then
    echo "keyread-release.yml"
  else
    echo "release.yml"
  fi
}

# The commit `tag` names in `repo`, printed when the tag is an annotated tag
# signed by a key in signing/allowed_signers (never the key the tag
# carries), and its commit is on the repository's default branch. `root` is
# the cli-common checkout, `dir` a new directory for the fetch.
verified_tag_commit() {
  local repo=$1 tag=$2 root=$3 dir=$4 commit branch status
  git init -q --bare "$dir"
  if ! git -C "$dir" fetch -q --no-tags --depth=1 --filter=blob:none \
    "https://github.com/$repo" "+refs/tags/$tag:refs/tags/$tag" 2>/dev/null; then
    echo "refused $repo $tag: the tag cannot be fetched" >&2
    return 1
  fi
  if [[ "$(git -C "$dir" cat-file -t "refs/tags/$tag")" != "tag" ]]; then
    echo "refused $repo $tag: not an annotated tag" >&2
    return 1
  fi
  if ! git -C "$dir" -c gpg.format=ssh -c gpg.ssh.allowedSignersFile="$root/signing/allowed_signers" \
    verify-tag "refs/tags/$tag" >/dev/null 2>&1; then
    echo "refused $repo $tag: the tag is not signed by a key in signing/allowed_signers" >&2
    return 1
  fi
  commit=$(git -C "$dir" rev-parse "refs/tags/$tag^{commit}")
  if ! branch=$(gh_get "repos/$repo" --jq .default_branch); then
    echo "refused $repo $tag: its default branch cannot be read" >&2
    return 1
  fi
  status=$(gh_get "repos/$repo/compare/$commit...$branch" --jq .status) || status=""
  if [[ "$status" != "ahead" && "$status" != "identical" ]]; then
    echo "refused $repo $tag: its commit $commit is not on $branch" >&2
    return 1
  fi
  echo "$commit"
}

# Whether `file` carries a GitHub artifact attestation from `repo`'s own
# release workflow, run on a GitHub-hosted runner for `tag` at `commit`.
attested() {
  local repo=$1 tag=$2 commit=$3 file=$4 workflow
  workflow=$(signer_workflow "$repo")
  if ! gh attestation verify "$file" --repo "$repo" \
    --signer-workflow "$repo/.github/workflows/$workflow" \
    --source-ref "refs/tags/$tag" --source-digest "$commit" \
    --deny-self-hosted-runners >/dev/null 2>&1; then
    echo "refused $repo $tag: $(basename "$file") has no attestation from $workflow at $tag ($commit)" >&2
    return 1
  fi
}

# `gh api` that prints its answer only on success. On an HTTP error gh
# prints the error body on stdout and exits nonzero; that body must never be
# read as an answer.
gh_get() {
  local out
  out=$(gh api "$@" 2>/dev/null) || return 1
  printf '%s\n' "$out"
}

# Whether the archive with sha256 `digest` has at least one attestation in
# `repo`. A failed lookup, a 404 included, is no attestation.
has_attestation() {
  local count
  count=$(gh_get "repos/$1/attestations/sha256:$2" --jq '.attestations | length') || return 1
  [[ "$count" =~ ^[1-9][0-9]*$ ]]
}

# Whether `bin` is a binary that `repo` declares at `commit`: a [[bin]] name
# or a package name in its root Cargo.toml or a workspace member's, so a
# release of one repository can never be signed as another's CLI.
declares_bin() {
  local repo=$1 commit=$2 bin=$3 root=$4 manifests member
  manifest_at() {
    local content
    content=$(gh_get "repos/$repo/contents/$1?ref=$commit" --jq .content) || return 1
    printf '%s' "$content" | base64 --decode
  }
  if ! manifests=$(manifest_at Cargo.toml); then
    echo "refused $repo: no Cargo.toml at $commit" >&2
    return 1
  fi
  while IFS= read -r member; do
    [[ "$member" =~ ^[A-Za-z0-9_./-]+$ && "$member" != *..* ]] || continue
    manifests+=$'\n\x1e\n'$(manifest_at "$member/Cargo.toml" || true)
  done < <(printf '%s' "$manifests" | python3 -I -c '
import sys, tomllib
for m in tomllib.loads(sys.stdin.read()).get("workspace", {}).get("members", []):
    print(m)' 2>/dev/null)
  if ! printf '%s' "$manifests" | python3 -I "$root/scripts/lib/cargo_bins.py" | grep -x -- "$bin" >/dev/null; then
    echo "refused $repo: no binary named $bin in its Cargo manifests at $commit" >&2
    return 1
  fi
}
