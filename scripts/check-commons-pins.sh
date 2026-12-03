#!/usr/bin/env bash
# Checks that everything taken from guardian-commons comes from
# OpenZeppelin/guardian-commons at the one commit in COMMONS_REF: the git
# dependencies in Cargo.toml, every commons package in Cargo.lock, and the
# Terraform module sources in infra/. CI runs it; scripts/bump-commons.sh
# moves them together (CONTRIBUTING.md, Changing shared code).
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
want="$(tr -d '[:space:]' < "${root}/COMMONS_REF")"
repo="https://github.com/OpenZeppelin/guardian-commons"
status=0

complain() { echo "$1" >&2; status=1; }

[[ "${want}" =~ ^[0-9a-f]{40}$ ]] || complain "COMMONS_REF is not a full commit SHA: '${want}'"

# Cargo.toml: each commons crate is a git dependency of this repository at
# COMMONS_REF, declared once in the root [workspace.dependencies].
found=0
while read -r line; do
  found=$((found + 1))
  [[ "${line}" == *"{ git = \"${repo}\", rev = \"${want}\""* ]] ||
    complain "Cargo.toml: ${line%% =*} is not { git = \"${repo}\", rev = COMMONS_REF }"
done < <(grep -E '^guardian-[a-z-]+ = \{' "${root}/Cargo.toml")
[[ "${found}" -gt 0 ]] || complain "Cargo.toml: no guardian-commons dependency found"
if grep -nE 'guardian-[a-z-]+ *= *\{[^}]*(git|path|version) *=' "${root}"/crates/*/Cargo.toml; then
  complain "crates/*/Cargo.toml: declare commons crates in the root [workspace.dependencies] only"
fi
if grep -nE '^\[(workspace\.)?dependencies\.guardian-' "${root}/Cargo.toml" "${root}"/crates/*/Cargo.toml; then
  complain "Cargo.toml: declare commons crates as one-line entries in [workspace.dependencies]"
fi

# Cargo.lock: every guardian-* package (none is a workspace member) resolves
# to this repository at COMMONS_REF; one without a source is a local patch.
lock="$(awk '
  /^\[\[package\]\]/ { if (name != "") print name, (source == "" ? "-" : source); name = ""; source = "" }
  /^name = "guardian-/ { gsub(/"/, "", $3); name = $3 }
  /^source = / { gsub(/"/, "", $3); source = $3 }
  END { if (name != "") print name, (source == "" ? "-" : source) }
' "${root}/Cargo.lock")"
[[ -n "${lock}" ]] || complain "Cargo.lock: no guardian-commons package"
while read -r name source; do
  [[ -z "${name}" ]] && continue
  [[ "${source}" == "git+${repo}?rev=${want}#${want}" ]] ||
    complain "Cargo.lock: ${name} comes from '${source}', not ${repo} at COMMONS_REF (a local [patch]? run cargo fetch)"
done <<< "${lock}"

# infra/: every module that is not in this directory is a guardian-commons
# module at COMMONS_REF (provider sources sit in required_providers blocks as
# `source = "hashicorp/aws"` and are not module sources).
prefix="\"git::${repo}.git//terraform/modules/"
while read -r source; do
  [[ -z "${source}" ]] && continue
  # A module in this directory; a path that leaves it (..) is checked below.
  case "${source}" in *..*) ;; \"./*) continue ;; esac
  # The repository is compared literally (a regex would let '.' match any
  # character); only the module name and the commit are matched by pattern.
  rest="${source#"${prefix}"}"
  [[ "${source}" == "${prefix}"* && "${rest}" =~ ^[a-z-]+\?ref=${want}\"$ ]] ||
    complain "infra/: module ${source} is not git::${repo}.git//terraform/modules/<name>?ref=COMMONS_REF"
done < <(awk '/^module "/ { inmod = 1 } inmod && /^ *source *=/ { sub(/^ *source *= */, ""); print; inmod = 0 }' "${root}"/infra/*.tf)

if [[ "${status}" -eq 0 ]]; then
  echo "guardian-commons pins agree: ${want:0:9}"
fi
exit "${status}"
