#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/lib.sh
source "${root}/scripts/lib.sh"
"${root}/scripts/check-commons.sh"
pg="coordinator-client-pg-$$"
pg_port="${TEST_PG_PORT:-55435}"
http_port="${TEST_HTTP_PORT:-3197}"

"${root}/scripts/evm-local.sh" >/dev/null
set -a
# shellcheck disable=SC1091
source "${root}/target/evm-local.env"
set +a

docker run -d --rm --name "${pg}" -e POSTGRES_PASSWORD=test -p "127.0.0.1:${pg_port}:5432" "${POSTGRES_IMAGE}" >/dev/null
server_pid=""
cleanup() {
  [[ -n "${server_pid}" ]] && kill "${server_pid}" 2>/dev/null || true
  docker stop "${pg}" >/dev/null
}
trap cleanup EXIT
export PGPASSWORD=test
for _ in $(seq 1 60); do
  psql -h 127.0.0.1 -p "${pg_port}" -U postgres -c 'select 1' >/dev/null 2>&1 && break
  sleep 0.5
done
psql -h 127.0.0.1 -p "${pg_port}" -U postgres -c 'select 1' >/dev/null 2>&1 || waited_in_vain "Postgres did not become ready"

config="${root}/target/evm-client-test.json"
printf '{"chains":[{"chain_id":31337,"rpc_urls":["%s"],"entrypoint":"%s"}]}\n' \
  "${EVM_LOCAL_RPC_URL}" "${EVM_LOCAL_ENTRYPOINT}" > "${config}"

(cd "${root}" && cargo build -q -p coordinator-server)
GUARDIAN_DATABASE_URL="postgres://postgres:test@127.0.0.1:${pg_port}/postgres" \
GUARDIAN_DEPLOYMENT_ID=coordinator.local \
GUARDIAN_INSECURE_COOKIES=true \
GUARDIAN_EVM_CONFIG="${config}" \
GUARDIAN_HTTP_ADDR="127.0.0.1:${http_port}" \
  "${root}/target/debug/guardian-coordinator" > "${root}/target/evm-client-server.log" 2>&1 &
server_pid=$!
disown "${server_pid}"
for _ in $(seq 1 60); do
  curl -sf "http://127.0.0.1:${http_port}/status" >/dev/null && break
  sleep 0.5
done
curl -sf "http://127.0.0.1:${http_port}/status" >/dev/null || waited_in_vain "the coordinator did not become ready"

cd "${root}/packages/evm-client"
COORDINATOR_URL="http://127.0.0.1:${http_port}" npx vitest run "$@"
