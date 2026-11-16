#!/usr/bin/env bash
# Normalizes an image's family selection (comma-separated, any order) and
# prints:
#   families=<list in canonical order>   the Dockerfile's FAMILIES and label
#   suffix=<tag suffix>                  empty for every family, -stellar for a variant
#   scope=<cache scope>                  comma-free, for the GitHub Actions cache
# Keep KNOWN in step with KNOWN_FAMILIES in crates/server/src/lib.rs
# (crates/server/tests/family_lists.rs checks it).
set -euo pipefail

KNOWN=(stellar evm)
raw="${1:-}"
case "${raw}" in
  *[!a-z,\ ]*)
    echo "families must be comma-separated names (letters a-z): '${raw}'" >&2
    exit 1
    ;;
esac
if [[ -z "${raw// /}" ]]; then
  raw="$(IFS=,; echo "${KNOWN[*]}")"
fi

wanted=","
IFS=',' read -r -a parts <<<"${raw}"
for part in "${parts[@]}"; do
  # Trim surrounding spaces; a space inside a name is an error.
  part="${part#"${part%%[! ]*}"}"
  part="${part%"${part##*[! ]}"}"
  [[ -z "${part}" ]] && continue
  found=0
  for known in "${KNOWN[@]}"; do [[ "${part}" == "${known}" ]] && found=1; done
  if [[ "${found}" != 1 ]]; then
    echo "unknown family '${part}' (known: ${KNOWN[*]})" >&2
    exit 1
  fi
  wanted="${wanted}${part},"
done

selected=()
for known in "${KNOWN[@]}"; do [[ "${wanted}" == *",${known},"* ]] && selected+=("${known}"); done
[[ ${#selected[@]} -gt 0 ]] || { echo "no family selected" >&2; exit 1; }

families="$(IFS=,; echo "${selected[*]}")"
suffix=""
scope="image-all"
if [[ ${#selected[@]} -ne ${#KNOWN[@]} ]]; then
  suffix="-$(IFS=-; echo "${selected[*]}")"
  scope="image${suffix}"
fi
echo "families=${families}"
echo "suffix=${suffix}"
echo "scope=${scope}"
