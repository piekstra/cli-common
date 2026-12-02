#!/usr/bin/env bash
# Show sign-plan.sh's refusals on the run, not only in its log: one warning
# annotation per refusal, and the list in the job summary. A listed release
# that is refused on every hourly run otherwise goes unnoticed.
#
#   scripts/sign-report.sh <sign-plan's stderr>
set -euo pipefail

lines=$(grep -E '^(refused |not signed: |sign-plan: )' "$1" || true)
[[ -n "$lines" ]] || exit 0
while IFS= read -r line; do
  # A workflow command's data escapes %, CR and LF; a line has neither of
  # the last two.
  printf '::warning title=not signed::%s\n' "${line//%/%25}"
done <<<"$lines"
if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
  {
    echo "### Not signed"
    echo
    echo '```'
    echo "$lines"
    echo '```'
  } >>"$GITHUB_STEP_SUMMARY"
fi
