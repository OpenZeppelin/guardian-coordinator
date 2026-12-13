#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/lib.sh
source "${root}/scripts/lib.sh"
pg="coordinator-stellar-client-pg-$$"
pg_port="${TEST_PG_PORT:-55436}"
http_port="${TEST_HTTP_PORT:-3198}"

"${root}/scripts/stellar-local.sh" >/dev/null
set -a
# shellcheck disable=SC1091
source "${root}/target/stellar-local.env"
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

config="${root}/target/stellar-client-test.json"
cat > "${config}" <<JSON
{"networks":[{"name":"stellar-local","network_passphrase":"${STELLAR_LOCAL_PASSPHRASE}","rpc_urls":["${STELLAR_LOCAL_RPC_URL}"],
"account_wasm_hashes":["1b5f4534a76322da2ad7c745f6900857a6802b0ca79850c35a03561df997785a"],"ed25519_verifier_wasm_hashes":["60e8798db610bdaf3370d39ebda56ee1dc2c15ce1c3a9e28b528bfa24a06b477"],
"webauthn_verifier_wasm_hashes":["e63a030d0f1a1481e36059a4837c433083b33e704c1f9625b7314795b6d72b76"]}]}
JSON

(cd "${root}" && cargo build -q -p coordinator-server)
GUARDIAN_DATABASE_URL="postgres://postgres:test@127.0.0.1:${pg_port}/postgres" \
GUARDIAN_DEPLOYMENT_ID=coordinator.local \
GUARDIAN_INSECURE_COOKIES=true \
GUARDIAN_RATE_VERIFY_PER_MIN=1000 \
GUARDIAN_RATE_REGISTER_PER_MIN=1000 \
GUARDIAN_RATE_REGISTER_PER_ADDRESS_PER_MIN=1000 \
GUARDIAN_RATE_PROPOSAL_WRITES_PER_MIN=1000 \
GUARDIAN_RATE_PROPOSAL_WRITES_PER_ADDRESS_PER_MIN=1000 \
GUARDIAN_STELLAR_CONFIG="${config}" \
GUARDIAN_HTTP_ADDR="127.0.0.1:${http_port}" \
  "${root}/target/debug/guardian-coordinator" > "${root}/target/stellar-client-server.log" 2>&1 &
server_pid=$!
disown "${server_pid}"
for _ in $(seq 1 60); do
  curl -sf "http://127.0.0.1:${http_port}/status" >/dev/null && break
  sleep 0.5
done
curl -sf "http://127.0.0.1:${http_port}/status" >/dev/null || waited_in_vain "the coordinator did not become ready"

cd "${root}/packages/stellar-client"
export COORDINATOR_URL="http://127.0.0.1:${http_port}"
export COORDINATOR_BROWSER_URL="http://localhost:${http_port}"
npx vitest run test/integration.test.ts
if [[ "${SKIP_BROWSER:-}" != "1" ]]; then
  npx playwright test --config browser/playwright.config.ts "$@"
fi
