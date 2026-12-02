#!/usr/bin/env bash
# Tests for scripts/sign-report.sh: each refusal becomes one warning and a
# summary line, a percent sign is escaped, and other log lines are left out.
set -uo pipefail

report="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/sign-report.sh"
work="$(mktemp -d "${TMPDIR:-/tmp}/sign-report-test.XXXXXX")"
trap 'rm -rf "$work"' EXIT
fails=0

check() {
  if [[ "$2" == "$3" ]]; then echo "ok: $1"; else
    echo "FAIL: $1"
    printf '  want: %q\n  got:  %q\n' "$3" "$2"
    fails=$((fails + 1))
  fi
}

printf '%s\n' \
  "refused piekstra/a-cli v1.0.0: not an annotated tag" \
  "gh: some progress line" \
  "not signed: piekstra/b-cli has macOS builds and is not in signing/family-clis" \
  "sign-plan: looking up signed-c-v1.0.0 failed: HTTP 502 at 100%" >"$work/log"
out=$(GITHUB_STEP_SUMMARY="$work/summary" "$report" "$work/log")
check "one warning per refusal" "$(grep -c '^::warning title=not signed::' <<<"$out")" 3
check "the progress line is left out" "$(grep -c progress <<<"$out")" 0
check "a percent sign is escaped" "$(tail -1 <<<"$out")" \
  "::warning title=not signed::sign-plan: looking up signed-c-v1.0.0 failed: HTTP 502 at 100%25"
check "the summary lists them" "$(grep -cE '^(refused |not signed: |sign-plan: )' "$work/summary")" 3

: >"$work/empty"
out=$(GITHUB_STEP_SUMMARY="$work/summary2" "$report" "$work/empty")
check "nothing refused, nothing shown" "$out" ""
check "and no summary" "$([[ -e "$work/summary2" ]] && echo yes || echo no)" no

exit $((fails > 0))
