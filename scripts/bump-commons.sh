#!/usr/bin/env bash
# Moves every guardian-commons pin to one commit: COMMONS_REF, the git
# dependencies in Cargo.toml (and Cargo.lock), and the module sources in
# infra/. The commit must be on guardian-commons' main: GitHub also serves
# commits of forks and pull requests through the upstream URL, so the script
# checks with the GitHub API before changing anything, and restores every
# file if a later step fails.
#
#   scripts/bump-commons.sh <full commit sha>
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
new="${1:-}"
[[ "${new}" =~ ^[0-9a-f]{40}$ ]] || { echo "usage: scripts/bump-commons.sh <full 40-character commit sha>" >&2; exit 2; }
old="$(tr -d '[:space:]' < "${root}/COMMONS_REF")"
[[ "${new}" != "${old}" ]] || { echo "already at ${new:0:9}"; exit 0; }

# behind or identical: the commit is main or one of its ancestors.
compare="$(curl -fsSL "https://api.github.com/repos/OpenZeppelin/guardian-commons/compare/main...${new}")" ||
  { echo "could not ask GitHub whether ${new:0:9} is on guardian-commons main" >&2; exit 1; }
state="$(printf '%s' "${compare}" | grep -oE '"status" *: *"[a-z]+"' | head -1 | sed -E 's/.*"([a-z]+)"$/\1/')"
case "${state}" in
  behind|identical) ;;
  *) echo "${new:0:9} is not on guardian-commons main (compare status: '${state:-unknown}')" >&2; exit 1 ;;
esac

files=("${root}/COMMONS_REF" "${root}/Cargo.toml" "${root}/Cargo.lock" "${root}/infra/.terraform.lock.hcl" "${root}"/infra/*.tf)
backup="$(mktemp -d "${TMPDIR:-/tmp}/bump-commons.XXXXXX")"
for f in "${files[@]}"; do cp "${f}" "${backup}/$(basename "${f}")"; done
restore() {
  for f in "${files[@]}"; do cp "${backup}/$(basename "${f}")" "${f}"; done
  echo "bump failed; every file is restored" >&2
  exit 1
}
trap 'rm -rf "${backup}"' EXIT
trap 'restore' INT TERM

printf '%s\n' "${new}" > "${root}/COMMONS_REF" || restore
for file in "${root}/Cargo.toml" "${root}"/infra/*.tf; do
  OLD="${old}" NEW="${new}" perl -pi -e 's/\Q$ENV{OLD}\E/$ENV{NEW}/g' "${file}" || restore
done
(cd "${root}" && cargo fetch --quiet) || restore
# New commons modules can bring providers: let init record them in the lock.
if command -v terraform >/dev/null; then
  terraform -chdir="${root}/infra" init -backend=false -input=false >/dev/null || restore
else
  echo "terraform not found: run terraform -chdir=infra init -backend=false before committing" >&2
fi
"${root}/scripts/check-commons-pins.sh" || restore
echo "if the qualification harness's dependencies changed, refresh qualification/driver/package-lock.json (npm install --prefix qualification/driver) with ../guardian-commons at the new commit"
echo "commons commits brought in: https://github.com/OpenZeppelin/guardian-commons/compare/${old:0:12}...${new:0:12}"
