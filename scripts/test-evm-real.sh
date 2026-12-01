#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/lib.sh
source "${root}/scripts/lib.sh"
"${root}/scripts/check-commons.sh"
pg="coordinator-evm-real-pg-$$"
pg_port="${TEST_PG_PORT:-55437}"
http_port="${TEST_HTTP_PORT:-3196}"
anvil_port="${TEST_ANVIL_PORT:-8546}"
fork_url="${EVM_SEPOLIA_RPC_URL:-https://ethereum-sepolia-rpc.publicnode.com}"
rpc_url="http://127.0.0.1:${anvil_port}"
entrypoint="0x433709009b8330fda32311df1c2afa402ed8d009"

mkdir -p "${root}/target"
fork_block="$(($(cast block-number --rpc-url "${fork_url}") - 64))"
anvil --fork-url "${fork_url}" --fork-block-number "${fork_block}" --port "${anvil_port}" \
  --slots-in-an-epoch 1 --silent > "${root}/target/anvil-real.log" 2>&1 &
anvil_pid=$!
server_pid=""
cleanup() {
  [[ -n "${server_pid}" ]] && kill "${server_pid}" 2>/dev/null || true
  kill "${anvil_pid}" 2>/dev/null || true
  docker stop "${pg}" >/dev/null 2>&1 || true
}
trap cleanup EXIT
up=""
for _ in $(seq 1 100); do
  if curl -s -X POST "${rpc_url}" -H 'content-type: application/json' \
      -d '{"jsonrpc":"2.0","id":1,"method":"eth_chainId"}' | grep -q '"0xaa36a7"'; then
    up=1
    break
  fi
  sleep 0.3
done
if [[ -z "${up}" ]]; then
  echo "the Sepolia fork did not start; see target/anvil-real.log" >&2
  exit 1
fi

docker run -d --rm --name "${pg}" -e POSTGRES_PASSWORD=test -p "127.0.0.1:${pg_port}:5432" "${POSTGRES_IMAGE}" >/dev/null
export PGPASSWORD=test
for _ in $(seq 1 60); do
  psql -h 127.0.0.1 -p "${pg_port}" -U postgres -c 'select 1' >/dev/null 2>&1 && break
  sleep 0.5
done
psql -h 127.0.0.1 -p "${pg_port}" -U postgres -c 'select 1' >/dev/null 2>&1 || waited_in_vain "Postgres did not become ready"

config="${root}/target/evm-real-test.json"
printf '{"chains":[{"chain_id":11155111,"rpc_urls":["%s"],"entrypoint":"%s"}]}\n' \
  "${rpc_url}" "${entrypoint}" > "${config}"

(cd "${root}" && cargo build -q -p coordinator-server)
GUARDIAN_DATABASE_URL="postgres://postgres:test@127.0.0.1:${pg_port}/postgres" \
GUARDIAN_DEPLOYMENT_ID=coordinator.local \
GUARDIAN_INSECURE_COOKIES=true \
GUARDIAN_EVM_CONFIG="${config}" \
GUARDIAN_HTTP_ADDR="127.0.0.1:${http_port}" \
  "${root}/target/debug/guardian-coordinator" > "${root}/target/evm-real-server.log" 2>&1 &
server_pid=$!
disown "${server_pid}"
for _ in $(seq 1 60); do
  curl -sf "http://127.0.0.1:${http_port}/status" >/dev/null && break
  sleep 0.5
done
curl -sf "http://127.0.0.1:${http_port}/status" >/dev/null || waited_in_vain "the coordinator did not become ready"

cd "${root}/packages/evm-client"
COORDINATOR_REAL_URL="http://127.0.0.1:${http_port}" EVM_REAL_RPC_URL="${rpc_url}" \
  npx vitest run src/real-contracts.test.ts "$@"
