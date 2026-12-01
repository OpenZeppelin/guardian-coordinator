#!/usr/bin/env bash
# Checks that ../guardian-commons (or GUARDIAN_COMMONS_DIR, as the other
# scripts read it) is the commit COMMONS_REF pins, with no uncommitted
# changes to tracked files. CI and images build
# against that commit; a local build uses whatever the checkout holds, so a
# mismatch means testing something other than what ships.
#
#   scripts/check-commons.sh                    # warn on a mismatch, exit 0
#   COMMONS_STRICT=1 scripts/check-commons.sh   # exit 1 on a mismatch
#
# The test, smoke and image scripts run it before building.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
commons="${GUARDIAN_COMMONS_DIR:-${root}/../guardian-commons}"
want="$(tr -d '[:space:]' < "${root}/COMMONS_REF")"

problem=""
if ! git -C "${commons}" rev-parse --git-dir >/dev/null 2>&1; then
  problem="no guardian-commons checkout at ${commons}"
else
  commons="$(cd "${commons}" && pwd)"
  have="$(git -C "${commons}" rev-parse HEAD)"
  if [[ "${have}" != "${want}" ]]; then
    problem="guardian-commons is at ${have:0:9}, but COMMONS_REF pins ${want:0:9}"
  elif [[ -n "$(git -C "${commons}" status --porcelain --untracked-files=no)" ]]; then
    problem="guardian-commons has uncommitted changes"
  fi
fi

if [[ -n "${problem}" ]]; then
  echo "warning: ${problem}. CI builds against ${want:0:9}; to match it:" >&2
  echo "  git -C ${commons} checkout ${want}" >&2
  echo "(a guardian-commons change under way is fine; bump COMMONS_REF once it is pushed, see CONTRIBUTING.md)" >&2
  if [[ "${COMMONS_STRICT:-}" == "1" ]]; then
    exit 1
  fi
fi
