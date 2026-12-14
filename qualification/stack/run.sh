#!/usr/bin/env bash
# Qualifies the shipped image: builds it (or pulls a published tag), starts it
# with a real Postgres against the profile's networks, runs the manifest's
# scenarios through the TypeScript clients, restarts the server for the
# post-restart scenarios, and writes a run report.
#
#   qualification/stack/run.sh --profile deterministic
#   qualification/stack/run.sh --profile deterministic --scenario det-evm-proposal-flow
#   qualification/stack/run.sh --profile live --network evm-sepolia-fork
#
# Exit codes (from the report): 0 success, 1 product failure, 2 setup failure,
# 3 the environment took every scenario, 4 usage error. A zero exit is not full
# coverage: read qualification_claim in the report.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
# shellcheck source=scripts/lib.sh
source "${root}/scripts/lib.sh"
commons="${GUARDIAN_COMMONS_DIR:-${root}/../guardian-commons}"
if [[ ! -f "${commons}/qualification/stack/lib/common.sh" ]]; then
  echo "guardian-commons not found at ${commons}; clone it next to this repository or set GUARDIAN_COMMONS_DIR" >&2
  exit 2
fi
# shellcheck source=/dev/null
source "${commons}/qualification/stack/lib/common.sh"

usage() {
  sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//' >&2
  echo "options: --profile deterministic|live  --network NAME (repeatable)  --scenario ID (repeatable)" >&2
  echo "         --image-tag TAG (published)  --image NAME (a local image, e.g. a negative control)  --trigger local|push|pull_request|schedule|dispatch  --out DIR" >&2
  exit 4
}

profile=""
networks=()
scenarios=()
image_tag=""
local_image=""
trigger="${QUAL_TRIGGER:-local}"
out=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --profile) profile="${2:-}"; shift 2 ;;
    --network) networks+=("${2:-}"); shift 2 ;;
    --scenario) scenarios+=("${2:-}"); shift 2 ;;
    --image-tag) image_tag="${2:-}"; shift 2 ;;
    --image) local_image="${2:-}"; shift 2 ;;
    --trigger) trigger="${2:-}"; shift 2 ;;
    --out) out="${2:-}"; shift 2 ;;
    -h | --help) usage ;;
    *) echo "unknown option $1" >&2; usage ;;
  esac
done
case "${profile}" in
  deterministic) [[ ${#networks[@]} -gt 0 ]] || networks=(stellar-local evm-anvil) ;;
  live) [[ ${#networks[@]} -gt 0 ]] || qual_die 4 "the live profile needs --network (stellar-testnet or evm-sepolia-fork)" ;;
  *) usage ;;
esac

# The harness comes from the commons checkout: warn when it is not the pinned commit.
"${root}/scripts/check-commons.sh"
[[ -d "${root}/qualification/driver/node_modules" ]] || {
  echo "the qualification driver is not installed: npm ci --prefix qualification/driver" >&2
  exit 2
}

manifest="${root}/qualification/manifest"
cli=(node "${commons}/packages/qualification/bin/guardian-qualification.ts")
"${cli[@]}" validate --manifest "${manifest}" >/dev/null || exit 2

run_id="$(qual_run_id)"
run_dir="${root}/qualification/stack/runs/${run_id}"
out="${out:-${run_dir}}"
mkdir -p "${run_dir}/config" "${out}"
started_at="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
deployment_id="coordinator.qualification"
filtered=()
[[ ${#scenarios[@]} -gt 0 ]] && filtered=(--filtered)
scenario_args=()
for s in "${scenarios[@]+"${scenarios[@]}"}"; do scenario_args+=(--scenario "$s"); done

trap qual_run_cleanups EXIT
qual_on_exit "rm -rf '${run_dir}/config'"
qual_log "run ${run_id}: ${profile} on ${networks[*]}; results in ${out}"

# --- the image under test -----------------------------------------------------

if [[ -n "${local_image}" ]]; then
  image="${local_image}"
  docker image inspect "${image}" >/dev/null 2>&1 || qual_die 2 "no local image ${image}"
  pairing=branch
elif [[ -n "${image_tag}" ]]; then
  image="ghcr.io/openzeppelin/guardian-coordinator:${image_tag}"
  docker pull -q "${image}" >/dev/null || qual_die 2 "cannot pull ${image}"
  pairing=published
else
  image="guardian-coordinator:qualification"
  # An image built from uncommitted changes must not claim the commit it differs from.
  commit="$(git -C "${root}" rev-parse --short HEAD)"
  # Untracked files count: a new source file changes the image as much as an edit.
  [[ -z "$(git -C "${root}" status --porcelain --untracked-files=normal)" ]] || commit="${commit}-dirty"
  qual_log "building the image at ${commit}"
  docker build -q --build-arg "GUARDIAN_GIT_COMMIT=${commit}" \
    -t "${image}" "${root}" >/dev/null || qual_die 2 "the image did not build"
  pairing=branch
fi
revision="$(docker image inspect --format '{{index .Config.Labels "org.opencontainers.image.revision"}}' "${image}")"
[[ -n "${revision}" && "${revision}" != "unknown" ]] || qual_die 2 "${image} carries no revision label"
digest="$(qual_image_digest "${image}")"

# The clients the scenarios drive are the built packages, as integrators get them.
(cd "${root}" && npm run -s build --workspace packages/stellar-client --workspace packages/evm-client >/dev/null) ||
  qual_die 2 "the TypeScript clients did not build"

# --- networks -----------------------------------------------------------------

host="$(qual_host_alias)"
stellar_networks=()
evm_chains=()
up_networks=()

leg_env() {
  # The fixture environment a network's driver leg reads.
  case "$1" in
    stellar-local) echo "${root}/target/stellar-local.env" ;;
    evm-anvil) echo "${root}/target/evm-local.env" ;;
    stellar-testnet | evm-sepolia-fork) echo "${run_dir}/$1.env" ;;
  esac
}

block() {
  local network="$1" reason="$2" phase
  qual_log "network ${network} is unavailable: ${reason}"
  for phase in main post-restart; do
    "${cli[@]}" block --manifest "${manifest}" --profile "${profile}" --network "${network}" --sdk typescript \
      --phase "${phase}" --run-id "${run_id}" --results "${out}" --reason "${reason}" \
      "${scenario_args[@]+"${scenario_args[@]}"}" >/dev/null
  done
}

stellar_entry() {
  # stellar_entry NAME PASSPHRASE RPC_URL: one network of the server's Stellar config.
  printf '{"name":"%s","network_passphrase":"%s","rpc_urls":["%s"],"account_wasm_hashes":["1b5f4534a76322da2ad7c745f6900857a6802b0ca79850c35a03561df997785a"],"ed25519_verifier_wasm_hashes":["60e8798db610bdaf3370d39ebda56ee1dc2c15ce1c3a9e28b528bfa24a06b477"],"webauthn_verifier_wasm_hashes":["e63a030d0f1a1481e36059a4837c433083b33e704c1f9625b7314795b6d72b76"]}' \
    "$1" "$2" "$(qual_url_for_container "$3")"
}

for network in "${networks[@]}"; do
  case "${network}" in
    stellar-local)
      if "${root}/scripts/stellar-local.sh" >"${run_dir}/stellar-local.log" 2>&1; then
        # shellcheck source=/dev/null
        stellar_networks+=("$(set -a; source "${root}/target/stellar-local.env"; stellar_entry stellar-local "${STELLAR_LOCAL_PASSPHRASE}" "${STELLAR_LOCAL_RPC_URL}")")
        up_networks+=("${network}")
      else
        block "${network}" "the local Stellar network did not start (see stellar-local.log)"
      fi
      ;;
    evm-anvil)
      if "${root}/scripts/evm-local.sh" >"${run_dir}/evm-local.log" 2>&1; then
        # shellcheck source=/dev/null
        evm_chains+=("$(set -a; source "${root}/target/evm-local.env"; printf '{"chain_id":%s,"rpc_urls":["%s"],"entrypoint":"%s"}' "${EVM_LOCAL_CHAIN_ID}" "$(qual_url_for_container "${EVM_LOCAL_RPC_URL}")" "${EVM_LOCAL_ENTRYPOINT}")")
        up_networks+=("${network}")
      else
        block "${network}" "Anvil did not start (see evm-local.log)"
      fi
      ;;
    stellar-testnet)
      if [[ -z "${STELLAR_TESTNET_SOURCE_SECRET:-}" ]]; then
        qual_die 2 "stellar-testnet needs STELLAR_TESTNET_SOURCE_SECRET (a friendbot-funded testnet secret key)"
      fi
      if "${root}/scripts/stellar-testnet-fixture.sh" >"${run_dir}/stellar-testnet.log" 2>&1; then
        env_file="${run_dir}/stellar-testnet.env"
        # Created owner-only: it holds secret keys.
        (
          umask 077
          {
            cat "${root}/target/stellar-testnet.env"
            echo "STELLAR_LOCAL_SOURCE_SECRET=${STELLAR_TESTNET_SOURCE_SECRET}"
            echo "STELLAR_LOCAL_WALLET_SECRET=$(stellar keys secret coordinator-testnet-wallet)"
          } >"${env_file}"
        )
        qual_on_exit "rm -f '${env_file}'"
        # shellcheck source=/dev/null
        stellar_networks+=("$(set -a; source "${env_file}"; stellar_entry stellar-testnet "${STELLAR_LOCAL_PASSPHRASE}" "${STELLAR_LOCAL_RPC_URL}")")
        up_networks+=("${network}")
      else
        block "${network}" "the testnet fixture could not be deployed (see stellar-testnet.log)"
      fi
      ;;
    evm-sepolia-fork)
      fork_url="${EVM_SEPOLIA_RPC_URL:-https://ethereum-sepolia-rpc.publicnode.com}"
      fork_port="$(qual_free_port)"
      fork_rpc="http://127.0.0.1:${fork_port}"
      if latest="$(cast block-number --rpc-url "${fork_url}" 2>"${run_dir}/sepolia-fork.log")" \
          && [[ "${latest}" =~ ^[0-9]+$ ]] && ((latest >= 64)); then
        anvil --fork-url "${fork_url}" --fork-block-number "$((latest - 64))" --port "${fork_port}" \
          --slots-in-an-epoch 1 --silent >>"${run_dir}/sepolia-fork.log" 2>&1 &
        qual_on_exit "kill $! 2>/dev/null || true"
        if qual_wait_cmd 60 cast chain-id --rpc-url "${fork_rpc}"; then
          env_file="${run_dir}/evm-sepolia-fork.env"
          printf 'QUAL_EVM_RPC_URL=%s\n' "${fork_rpc}" >"${env_file}"
          evm_chains+=("$(printf '{"chain_id":11155111,"rpc_urls":["%s"],"entrypoint":"0x433709009b8330fda32311df1c2afa402ed8d009"}' "$(qual_url_for_container "${fork_rpc}")")")
          up_networks+=("${network}")
        else
          block "${network}" "the Sepolia fork did not start (see sepolia-fork.log)"
        fi
      else
        block "${network}" "the public Sepolia RPC ${fork_url} did not answer"
      fi
      ;;
    *) qual_die 4 "unknown network ${network}" ;;
  esac
done

chain_id_of() {
  case "$1" in
    evm-anvil) echo 31337 ;;
    evm-sepolia-fork) echo 11155111 ;;
  esac
}

# --- Postgres and the server --------------------------------------------------

network_args=()
for network in "${networks[@]}"; do network_args+=(--network "${network}"); done

report() {
  "${cli[@]}" report --manifest "${manifest}" --product guardian-coordinator --run-id "${run_id}" \
    --results "${out}" --out "${out}/run-result.json" --profile "${profile}" \
    "${network_args[@]}" --image-digest "${digest}" --image-revision "${revision}" \
    --pairing "${pairing}" --trigger "${trigger}" --started-at "${started_at}" "${filtered[@]+"${filtered[@]}"}"
}

if [[ ${#up_networks[@]} -eq 0 ]]; then
  qual_log "no network came up"
  set +e
  report
  exit $?
fi

pg="coordinator-qual-pg-${run_id}"
app="coordinator-qual-app-${run_id}"
pg_port="$(qual_free_port)"
app_port="$(qual_free_port)"
pg_password="$(openssl rand -hex 16)"
export QUAL_PG_PASSWORD="${pg_password}"

docker run -d --name "${pg}" -e POSTGRES_PASSWORD="${pg_password}" -p "127.0.0.1:${pg_port}:5432" "${POSTGRES_IMAGE}" >/dev/null
qual_on_exit "docker rm -f '${pg}'"
qual_wait_cmd 60 docker exec "${pg}" pg_isready -h 127.0.0.1 -U postgres || qual_die 2 "Postgres did not start"
qual_wait_cmd 30 docker exec "${pg}" psql -U postgres -c 'select 1' || qual_die 2 "Postgres does not accept queries"

join_json() { local IFS=,; echo "$*"; }
[[ ${#stellar_networks[@]} -gt 0 ]] && echo "{\"networks\":[$(join_json "${stellar_networks[@]}")]}" >"${run_dir}/config/stellar.json"
[[ ${#evm_chains[@]} -gt 0 ]] && echo "{\"chains\":[$(join_json "${evm_chains[@]}")]}" >"${run_dir}/config/evm.json"

storage_encryption_key="$(openssl rand -base64 32)"
export QUAL_STORAGE_ENCRYPTION_KEY="${storage_encryption_key}"

operator_origin="https://ops.qualification.test"
IFS=$'\t' read -r operator_admin_pub operator_admin_priv operator_reader_pub operator_reader_priv < <(
  node --input-type=module -e '
    import { generateKeyPairSync } from "node:crypto";
    import { writeFileSync } from "node:fs";
    const [outPath] = process.argv.slice(1);
    const make = () => {
      const { publicKey, privateKey } = generateKeyPairSync("ed25519");
      const spki = publicKey.export({ format: "der", type: "spki" });
      const pubHex = spki.subarray(spki.length - 32).toString("hex");
      const privB64 = privateKey.export({ format: "der", type: "pkcs8" }).toString("base64");
      return { pubHex, privB64 };
    };
    const admin = make();
    const reader = make();
    writeFileSync(outPath, JSON.stringify({
      operators: [
        { public_key: admin.pubHex, permissions: ["dashboard:read", "accounts:pause"] },
        { public_key: reader.pubHex, permissions: ["dashboard:read"] },
      ],
    }), { mode: 0o644 });
    console.log([admin.pubHex, admin.privB64, reader.pubHex, reader.privB64].join("\t"));
  ' "${run_dir}/config/operators.json"
)
export QUAL_OPERATOR_ADMIN_PRIVATE_KEY="${operator_admin_priv}"
export QUAL_OPERATOR_READER_PRIVATE_KEY="${operator_reader_priv}"

chmod -R a+rX "${run_dir}/config"

app_args=(
  -e "GUARDIAN_DATABASE_URL=postgres://postgres:${pg_password}@${host}:${pg_port}/postgres?sslmode=disable"
  -e "GUARDIAN_DEPLOYMENT_ID=${deployment_id}"
  -e GUARDIAN_INSECURE_COOKIES=true
  -e "GUARDIAN_HTTP_ADDR=$(qual_container_listen "${app_port}" 3100)"
  -e "GUARDIAN_STORAGE_ENCRYPTION_KEY=${storage_encryption_key}"
  -e GUARDIAN_OPERATOR_ALLOWLIST_PATH=/config/operators.json
  -e "GUARDIAN_OPERATOR_ORIGINS=${operator_origin}"
  -e GUARDIAN_RATE_VERIFY_PER_MIN=1000
  -e GUARDIAN_RATE_REGISTER_PER_MIN=1000
  -e GUARDIAN_RATE_REGISTER_PER_ADDRESS_PER_MIN=1000
  -e GUARDIAN_RATE_PROPOSAL_WRITES_PER_MIN=1000
  -e GUARDIAN_RATE_PROPOSAL_WRITES_PER_ADDRESS_PER_MIN=1000
  -v "${run_dir}/config:/config:ro"
)
[[ -f "${run_dir}/config/stellar.json" ]] && app_args+=(-e GUARDIAN_STELLAR_CONFIG=/config/stellar.json)
[[ -f "${run_dir}/config/evm.json" ]] && app_args+=(-e GUARDIAN_EVM_CONFIG=/config/evm.json)

# shellcheck disable=SC2046
docker run -d --name "${app}" $(qual_container_net_args "${app_port}" 3100) "${app_args[@]}" "${image}" >/dev/null
qual_on_exit "docker rm -f '${app}'"
qual_on_exit "docker logs '${app}' 2>&1 | qual_redact QUAL_PG_PASSWORD QUAL_STORAGE_ENCRYPTION_KEY QUAL_OPERATOR_ADMIN_PRIVATE_KEY QUAL_OPERATOR_READER_PRIVATE_KEY STELLAR_TESTNET_SOURCE_SECRET > '${out}/server.log'"
url="http://127.0.0.1:${app_port}"
qual_wait_http "${url}/ready" 90 || qual_die 2 "the server did not become ready (see ${out}/server.log)"

# --- scenarios ----------------------------------------------------------------

run_leg() {
  # run_leg NETWORK PHASE: one driver leg; its exit status is the report's business, not ours.
  local network="$1" phase="$2"
  qual_log "${phase} scenarios on ${network}"
  (
    set -a
    # shellcheck source=/dev/null
    source "$(leg_env "${network}")"
    set +a
    export QUAL_PROFILE="${profile}" QUAL_NETWORK="${network}" QUAL_PHASE="${phase}" QUAL_RUN_ID="${run_id}"
    export QUAL_OUT_DIR="${out}" QUAL_COORDINATOR_URL="${url}" QUAL_DEPLOYMENT_ID="${deployment_id}"
    export QUAL_IMAGE_REVISION="${revision}" QUAL_SCENARIOS="${scenarios[*]-}"
    export QUAL_PG_CONTAINER="${pg}"
    export QUAL_OPERATOR_ORIGIN="${operator_origin}"
    export QUAL_OPERATOR_ADMIN_PUBLIC_KEY="${operator_admin_pub}"
    export QUAL_OPERATOR_ADMIN_PRIVATE_KEY="${operator_admin_priv}"
    export QUAL_OPERATOR_READER_PUBLIC_KEY="${operator_reader_pub}"
    export QUAL_OPERATOR_READER_PRIVATE_KEY="${operator_reader_priv}"
    case "${network}" in
      stellar-*) export QUAL_STELLAR_NETWORK="${network}" ;;
      evm-*) export QUAL_EVM_CHAIN_ID="$(chain_id_of "${network}")" ;;
    esac
    cd "${root}/qualification/driver"
    npx vitest run --config vitest.config.ts
  ) || true
}

has_phase() {
  local network="$1" phase="$2"
  [[ -n "$("${cli[@]}" scenarios --manifest "${manifest}" --profile "${profile}" --network "${network}" \
    --sdk typescript --phase "${phase}" "${scenario_args[@]+"${scenario_args[@]}"}")" ]]
}

for network in "${up_networks[@]}"; do run_leg "${network}" main; done

restart_networks=()
for network in "${up_networks[@]}"; do
  has_phase "${network}" post-restart && restart_networks+=("${network}")
done
if [[ ${#restart_networks[@]} -gt 0 ]]; then
  qual_log "restarting the server"
  docker stop -t 30 "${app}" >/dev/null
  stopped="$(docker inspect -f '{{.State.ExitCode}}' "${app}")"
  [[ "${stopped}" == "0" ]] || qual_log "the server exited with status ${stopped} on SIGTERM"
  docker start "${app}" >/dev/null
  qual_wait_http "${url}/ready" 90 || qual_die 2 "the server did not come back after the restart"
  for network in "${restart_networks[@]}"; do run_leg "${network}" post-restart; done
fi

set +e
report
code=$?
qual_log "report: ${out}/run-result.json (exit ${code})"
exit "${code}"
