#!/usr/bin/env bash
# Starts local Stellar and Anvil (with their fixture accounts), Postgres and the
# coordinator with both families, then serves the smoke page
# (examples/smoke-web) at http://127.0.0.1:${SMOKE_WEB_PORT:-5174}/ (use localhost
# instead of 127.0.0.1 for the real-passkey section).
#
#   scripts/smoke-web.sh            # serve until Ctrl-C
#   scripts/smoke-web.sh --check    # run both flows in headless Chromium and exit
#
# Needs Docker, the Stellar CLI and Foundry (as scripts/test-e2e.sh), Node
# 22.18 or newer, and `npm ci`. --check also needs Playwright's Chromium
# (`npx playwright install chromium`).
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/lib.sh
source "${root}/scripts/lib.sh"
"${root}/scripts/check-commons.sh"
pg="coordinator-smoke-pg-$$"
# Ports no other script here uses by default, so it can run next to them.
pg_port="${SMOKE_PG_PORT:-55438}"
http_port="${SMOKE_HTTP_PORT:-3195}"
web_port="${SMOKE_WEB_PORT:-5174}"
out_dir="${root}/target/smoke-web"
deployment_id="coordinator.smoke"
mkdir -p "${out_dir}"

"${root}/scripts/stellar-local.sh" >/dev/null
"${root}/scripts/evm-local.sh" >/dev/null
set -a
# shellcheck source=/dev/null
source "${root}/target/stellar-local.env"
# shellcheck source=/dev/null
source "${root}/target/evm-local.env"
set +a

(cd "${root}" && npm run build --workspace packages/evm-client --workspace packages/stellar-client >/dev/null)
(cd "${root}" && cargo build --locked -p coordinator-server --bin guardian-coordinator)

docker run -d --rm --name "${pg}" -e POSTGRES_PASSWORD=test -p "127.0.0.1:${pg_port}:5432" "${POSTGRES_IMAGE}" >/dev/null
server_pid=""
web_pid=""
cleanup() {
  [[ -n "${web_pid}" ]] && kill "${web_pid}" 2>/dev/null || true
  [[ -n "${server_pid}" ]] && kill "${server_pid}" 2>/dev/null || true
  docker stop "${pg}" >/dev/null 2>&1 || true
}
trap cleanup EXIT
# Waits until "$2" succeeds, up to "$1" half-second tries; a process id in "$3"
# must stay alive meanwhile, so a server that failed to bind (another one
# holding the port) is not mistaken for ours.
wait_for() {
  local tries="$1" check="$2" pid="${3:-}"
  for _ in $(seq 1 "${tries}"); do
    if [[ -n "${pid}" ]] && ! kill -0 "${pid}" 2>/dev/null; then return 1; fi
    if eval "${check}"; then
      [[ -z "${pid}" ]] || kill -0 "${pid}" 2>/dev/null
      return
    fi
    sleep 0.5
  done
  return 1
}
wait_for 60 "PGPASSWORD=test psql -h 127.0.0.1 -p ${pg_port} -U postgres -c 'select 1' >/dev/null 2>&1" \
  || { echo "Postgres did not start on port ${pg_port}" >&2; exit 1; }

printf '{"networks":[{"name":"stellar-local","network_passphrase":"%s","rpc_urls":["%s"],"account_wasm_hashes":["1b5f4534a76322da2ad7c745f6900857a6802b0ca79850c35a03561df997785a"],"ed25519_verifier_wasm_hashes":["60e8798db610bdaf3370d39ebda56ee1dc2c15ce1c3a9e28b528bfa24a06b477"],"webauthn_verifier_wasm_hashes":["e63a030d0f1a1481e36059a4837c433083b33e704c1f9625b7314795b6d72b76"]}]}\n' \
  "${STELLAR_LOCAL_PASSPHRASE}" "${STELLAR_LOCAL_RPC_URL}" > "${out_dir}/stellar.json"
printf '{"chains":[{"chain_id":%s,"rpc_urls":["%s"],"entrypoint":"%s"}]}\n' \
  "${EVM_LOCAL_CHAIN_ID}" "${EVM_LOCAL_RPC_URL}" "${EVM_LOCAL_ENTRYPOINT}" > "${out_dir}/evm.json"

GUARDIAN_DATABASE_URL="postgres://postgres:test@127.0.0.1:${pg_port}/postgres" \
GUARDIAN_DEPLOYMENT_ID="${deployment_id}" \
GUARDIAN_HTTP_ADDR="127.0.0.1:${http_port}" \
GUARDIAN_INSECURE_COOKIES=true \
GUARDIAN_RATE_LIMIT_ENABLED=false \
GUARDIAN_STELLAR_CONFIG="${out_dir}/stellar.json" \
GUARDIAN_EVM_CONFIG="${out_dir}/evm.json" \
RUST_LOG="${RUST_LOG:-info}" \
  "${root}/target/debug/guardian-coordinator" > "${out_dir}/server.log" 2>&1 &
server_pid=$!
wait_for 120 "curl -sf http://127.0.0.1:${http_port}/ready >/dev/null" "${server_pid}" \
  || { echo "the coordinator did not start on port ${http_port}; see ${out_dir}/server.log" >&2; exit 1; }

export COORDINATOR_URL="http://127.0.0.1:${http_port}" COORDINATOR_DEPLOYMENT_ID="${deployment_id}" SMOKE_WEB_PORT="${web_port}"
node "${root}/examples/smoke-web/serve.mjs" &
web_pid=$!
wait_for 40 "curl -sf http://127.0.0.1:${web_port}/local/config | grep -q deploymentId" "${web_pid}" \
  || { echo "the smoke page server did not start on port ${web_port}" >&2; exit 1; }

if [[ "${1:-}" == "--check" ]]; then
  node "${root}/examples/smoke-web/check.mjs" "http://127.0.0.1:${web_port}/"
else
  echo "coordinator log: ${out_dir}/server.log; Ctrl-C to stop"
  wait "${web_pid}"
fi
