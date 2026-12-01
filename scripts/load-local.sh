#!/usr/bin/env bash
# Runs the load test (loadtest/run.ts) against a release build of the server,
# a fresh Postgres and the local EVM fixture, and writes the report to
# target/loadtest/<UTC time>.json.
#
#   scripts/load-local.sh [--users N] [--duration SECONDS] [--warmup SECONDS]
#
# Numbers from a laptop are for comparing builds, not for sizing production:
# client, server, database and chain share one machine.
#
# LOAD_OBSERVE=1 also serves metrics on LOAD_METRICS_ADDR (default
# 127.0.0.1:9464, which Docker Desktop's containers reach through
# host.docker.internal; on Linux use 0.0.0.0:9464 with a private
# OBS_BEARER_TOKEN), to watch the run in Grafana.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/lib.sh
source "${root}/scripts/lib.sh"
"${root}/scripts/check-commons.sh"
pg="coordinator-load-pg-$$"
pg_port="${LOAD_PG_PORT:-55435}"
http_port="${LOAD_HTTP_PORT:-3199}"
out_dir="${root}/target/loadtest"
mkdir -p "${out_dir}"

"${root}/scripts/evm-local.sh" >/dev/null
set -a
# shellcheck source=/dev/null
source "${root}/target/evm-local.env"
set +a

(cd "${root}" && npm run build --workspace packages/evm-client >/dev/null)
(cd "${root}" && cargo build --release --locked -p coordinator-server --bin guardian-coordinator)

docker run -d --rm --name "${pg}" -e POSTGRES_PASSWORD=test -p "127.0.0.1:${pg_port}:5432" "${POSTGRES_IMAGE}" \
  -c max_connections=200 >/dev/null
server_pid=""
cleanup() {
  [[ -n "${server_pid}" ]] && kill "${server_pid}" 2>/dev/null || true
  docker stop "${pg}" >/dev/null 2>&1 || true
}
trap cleanup EXIT
for _ in $(seq 1 60); do
  PGPASSWORD=test psql -h 127.0.0.1 -p "${pg_port}" -U postgres -c 'select 1' >/dev/null 2>&1 && break
  sleep 0.5
done
PGPASSWORD=test psql -h 127.0.0.1 -p "${pg_port}" -U postgres -c 'select 1' >/dev/null 2>&1 || waited_in_vain "Postgres did not become ready"

evm_config="${out_dir}/evm-config.json"
printf '{"chains":[{"chain_id":%s,"rpc_urls":["%s"],"entrypoint":"%s"}]}\n' \
  "${EVM_LOCAL_CHAIN_ID}" "${EVM_LOCAL_RPC_URL}" "${EVM_LOCAL_ENTRYPOINT}" > "${evm_config}"

GUARDIAN_DATABASE_URL="postgres://postgres:test@127.0.0.1:${pg_port}/postgres" \
GUARDIAN_DEPLOYMENT_ID="coordinator-load" \
GUARDIAN_HTTP_ADDR="127.0.0.1:${http_port}" \
GUARDIAN_INSECURE_COOKIES=true \
GUARDIAN_RATE_LIMIT_ENABLED=false \
GUARDIAN_EVM_CONFIG="${evm_config}" \
RUST_LOG=warn \
GUARDIAN_METRICS_ENABLED="${LOAD_OBSERVE:-0}" \
GUARDIAN_METRICS_ADDR="${LOAD_METRICS_ADDR:-127.0.0.1:9464}" \
GUARDIAN_METRICS_BEARER_TOKEN="${OBS_BEARER_TOKEN:-local-observability-token}" \
  "${root}/target/release/guardian-coordinator" > "${out_dir}/server.log" 2>&1 &
server_pid=$!
for _ in $(seq 1 120); do
  curl -sf "http://127.0.0.1:${http_port}/ready" >/dev/null && break
  kill -0 "${server_pid}" 2>/dev/null || { echo "the server exited; see ${out_dir}/server.log" >&2; exit 1; }
  sleep 0.5
done
curl -sf "http://127.0.0.1:${http_port}/ready" >/dev/null \
  || waited_in_vain "the coordinator did not become ready; see ${out_dir}/server.log"

report="${out_dir}/$(date -u +%Y%m%dT%H%M%SZ).json"
COORDINATOR_URL="http://127.0.0.1:${http_port}" COORDINATOR_DEPLOYMENT_ID="coordinator-load" \
  node "${root}/loadtest/run.ts" --out "${report}" "$@"
echo "report: ${report}"
