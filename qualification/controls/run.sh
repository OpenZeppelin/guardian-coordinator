#!/usr/bin/env bash
# Runs the negative controls in controls.toml (see the comment there).
# Exit 0 when every selected control was detected, 1 when one was not, 2 when
# one could not be run (stale patch, image did not build).
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
here="${root}/qualification/controls"
commons="${GUARDIAN_COMMONS_DIR:-${root}/../guardian-commons}"
# shellcheck source=/dev/null
source "${commons}/qualification/stack/lib/common.sh"
cli=(node "${commons}/packages/qualification/bin/guardian-qualification.ts")

# name<TAB>scenario<TAB>network<TAB>reason<TAB>rule, one control per line.
# Paths go in as arguments, never into the script text.
controls="$(node --input-type=module -e '
  import { readFileSync } from "node:fs";
  import { createRequire } from "node:module";
  const [commons, here] = process.argv.slice(1);
  const require = createRequire(`${commons}/packages/qualification/package.json`);
  const { parse } = await import(require.resolve("smol-toml"));
  for (const c of parse(readFileSync(`${here}/controls.toml`, "utf8")).control) {
    console.log([c.name, c.scenario, c.network, c.reason, c.rule].join("\t"));
  }
' "${commons}" "${here}")"

selected=("$@")
for name in "${selected[@]+"${selected[@]}"}"; do
  printf '%s\n' "${controls}" | cut -f1 | grep -qx "${name}" || qual_die 4 "unknown control ${name}"
done
out_root="${root}/qualification/stack/runs/controls-$(qual_run_id)"
mkdir -p "${out_root}"
summary=()
status=0
# An interrupted run leaves no tree copy or control image behind.
copy=""
image=""
cleanup() {
  if [[ -n "${copy}" ]]; then rm -rf "${copy}" || true; fi
  if [[ -n "${image}" ]]; then docker rmi -f "${image}" >/dev/null 2>&1 || true; fi
}
trap cleanup EXIT

while IFS=$'\t' read -r name scenario network reason rule; do
  if [[ ${#selected[@]} -gt 0 ]] && [[ ! " ${selected[*]} " == *" ${name} "* ]]; then continue; fi
  qual_log "control ${name}: ${rule}"
  copy="$(mktemp -d)"
  cp -R "${root}/Cargo.toml" "${root}/Cargo.lock" "${root}/rust-toolchain.toml" "${root}/Dockerfile" "${root}/crates" "${copy}/"
  if ! (cd "${copy}" && patch -p1 --forward --quiet <"${here}/${name}.patch" >/dev/null); then
    summary+=("STALE     ${name}: the patch no longer applies")
    status=2
    rm -rf "${copy}"
    copy=""
    continue
  fi
  image="guardian-coordinator:control-${name}"
  build() {
    docker build --progress=plain --build-context "commons=${commons}" --build-arg "GUARDIAN_GIT_COMMIT=control-${name}" \
      -t "${image}" "${copy}" >"${out_root}/${name}.build.log" 2>&1
  }
  # One retry: Docker Desktop occasionally fails a build under load.
  if ! build && ! build; then
    summary+=("NOT RUN   ${name}: the image did not build (${out_root}/${name}.build.log)")
    status=2
    rm -rf "${copy}"
    copy=""
    continue
  fi
  rm -rf "${copy}"
  copy=""
  out="${out_root}/${name}"
  "${root}/qualification/stack/run.sh" --profile deterministic --network "${network}" --image "${image}" \
    --scenario "${scenario}" --out "${out}" >"${out_root}/${name}.run.log" 2>&1 || true
  if [[ ! -f "${out}/run-result.json" ]]; then
    summary+=("NOT RUN   ${name}: the run wrote no report (${out_root}/${name}.run.log)")
    status=2
    docker rmi -f "${image}" >/dev/null 2>&1 || true
    image=""
    continue
  fi
  set +e
  verdict="$("${cli[@]}" expect --report "${out}/run-result.json" --scenario "${scenario}" --network "${network}" \
    --outcome failed --classification product --reason "${reason}" 2>&1)"
  checked=$?
  set -e
  case "${checked}" in
    0) summary+=("DETECTED  ${name}: ${verdict}") ;;
    1)
      summary+=("MISSED    ${name}: ${verdict}")
      [[ ${status} -eq 0 ]] && status=1
      ;;
    *)
      summary+=("NOT RUN   ${name}: ${verdict}")
      status=2
      ;;
  esac
  docker rmi -f "${image}" >/dev/null 2>&1 || true
  image=""
done <<<"${controls}"

[[ ${#summary[@]} -gt 0 ]] || qual_die 4 "no control ran"
printf '%s\n' "${summary[@]}"
exit "${status}"
