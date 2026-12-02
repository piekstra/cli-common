#!/usr/bin/env bash
# Tests for scripts/lib/sign-checks.sh's GitHub reads, against a stub `gh`
# that answers like the real one: on an HTTP error it prints the error body
# on stdout and exits 1. No network, no GitHub.
set -uo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/sign-checks-test.XXXXXX")"
trap 'rm -rf "$work"' EXIT
fails=0

check() {
  if [[ "$2" == "$3" ]]; then echo "ok: $1"; else
    echo "FAIL: $1"
    printf '  want: %q\n  got:  %q\n' "$3" "$2"
    fails=$((fails + 1))
  fi
}

# The stub answers from $work/answers/<path with / as _>: the file's first
# line is the exit code, the rest the output. No file is a 404.
mkdir -p "$work/bin" "$work/answers"
cat >"$work/bin/gh" <<'STUB'
#!/usr/bin/env bash
[[ "$1" == api ]] || exit 2
key=${2//\//_}
file="$STUB_ANSWERS/$key"
if [[ -f "$file" ]]; then
  code=$(head -1 "$file")
  tail -n +2 "$file"
  exit "$code"
fi
echo '{"message":"Not Found","status":"404"}'
echo 'gh: Not Found (HTTP 404)' >&2
exit 1
STUB
chmod +x "$work/bin/gh"
export PATH="$work/bin:$PATH" STUB_ANSWERS="$work/answers"
# shellcheck source=scripts/lib/sign-checks.sh
source "$root/scripts/lib/sign-checks.sh"

answer() { printf '%s\n%s\n' "$2" "$3" >"$work/answers/${1//\//_}"; }

out=$(gh_get repos/o/r/missing)
check "a 404 is a failure" "$?" 1
check "and prints nothing" "$out" ""

has_attestation o/r 0000
check "a 404 is no attestation" "$?" 1
answer "repos/o/r/attestations/sha256:1111" 0 0
has_attestation o/r 1111
check "none listed is no attestation" "$?" 1
answer "repos/o/r/attestations/sha256:2222" 0 2
has_attestation o/r 2222
check "one or more is an attestation" "$?" 0

declares_bin o/r abc tool "$root" 2>"$work/err"
check "no manifest is refused" "$?" 1
check "and says so" "$(cat "$work/err")" "refused o/r: no Cargo.toml at abc"

exit $((fails > 0))
