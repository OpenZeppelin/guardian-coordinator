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
#
# Against a coordinator that already runs on Stellar testnet (a deployment):
#
#   scripts/smoke-web.sh --remote https://coordinator.example.org [--check] [--new-fixture]
#
# starts nothing but the page, which then drives that coordinator with the
# testnet fixture accounts (Stellar sections only; the EVM fixture is Anvil's).
# It needs STELLAR_TESTNET_SOURCE_SECRET (a funded testnet secret key: it
# deploys the fixture and pays the fees), the Stellar CLI, Node and `npm ci`.
# The fixture of an earlier run (target/stellar-testnet.env) is used again;
# --new-fixture deploys a new one, which a testnet reset makes necessary. The
# run leaves its accounts registered and its sessions in that coordinator.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/lib.sh
source "${root}/scripts/lib.sh"

check=false
remote=""
new_fixture=false
while [[ $# -gt 0 ]]; do
  case "$1" in
    --check) check=true ;;
    --new-fixture) new_fixture=true ;;
    --remote)
      [[ $# -ge 2 ]] || { echo "--remote needs the coordinator's URL" >&2; exit 2; }
      remote="${2%/}"
      shift
      ;;
    *) echo "unknown option $1 (--check, --remote URL, --new-fixture)" >&2; exit 2 ;;
  esac
  shift
done

pg=""
# Ports no other script here uses by default, so it can run next to them.
pg_port="${SMOKE_PG_PORT:-55438}"
http_port="${SMOKE_HTTP_PORT:-3195}"
web_port="${SMOKE_WEB_PORT:-5174}"
out_dir="${root}/target/smoke-web"
mkdir -p "${out_dir}"

server_pid=""
web_pid=""
cleanup() {
  [[ -n "${web_pid}" ]] && kill "${web_pid}" 2>/dev/null || true
  [[ -n "${server_pid}" ]] && kill "${server_pid}" 2>/dev/null || true
  [[ -n "${pg}" ]] && docker stop "${pg}" >/dev/null 2>&1 || true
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

build_clients() {
  (cd "${root}" && npm run build --workspace packages/evm-client --workspace packages/stellar-client >/dev/null)
}

# A deployment on Stellar testnet: its own name and its name for testnet come
# from /status, the accounts from the testnet fixture.
use_remote() {
  : "${STELLAR_TESTNET_SOURCE_SECRET:?set STELLAR_TESTNET_SOURCE_SECRET to a funded testnet secret key}"
  local status identity fixture="${root}/target/stellar-testnet.env"
  status="$(curl -sf --max-time 20 "${remote}/status")" \
    || { echo "${remote}/status did not answer" >&2; exit 1; }
  # Two lines: the deployment id, then the network's name. The fixture
  # account's code must be on the deployment's list, or registration fails.
  identity="$(node -e '
    const { createHash } = require("node:crypto");
    const { readFileSync } = require("node:fs");
    const stellar = JSON.parse(readFileSync(0, "utf8")).domains?.stellar;
    const fail = (why) => { console.error(why); process.exit(1); };
    if (!stellar) fail("the coordinator does not serve Stellar");
    const network = stellar.networks.find((n) => n.network_passphrase === "Test SDF Network ; September 2015");
    if (!network) fail("the coordinator serves no Stellar testnet network");
    const code = createHash("sha256").update(readFileSync(process.argv[1])).digest("hex");
    if (!network.account_wasm_hashes.includes(code)) fail(`the coordinator does not list the fixture account code ${code}`);
    console.log(`${stellar.deployment_id}\n${network.name}`);
  ' "${root}/crates/stellar/tests/contracts/account.wasm" <<<"${status}")" || exit 1

  if [[ "${new_fixture}" == true || ! -f "${fixture}" ]] \
    || ! stellar keys secret coordinator-testnet-wallet >/dev/null 2>&1; then
    echo "deploying the fixture accounts on Stellar testnet (a few minutes)"
    "${root}/scripts/stellar-testnet-fixture.sh"
  else
    echo "using the testnet fixture of ${fixture} (--new-fixture deploys a new one)"
  fi
  set -a
  # shellcheck source=/dev/null
  source "${fixture}"
  set +a
  export STELLAR_LOCAL_SOURCE_SECRET="${STELLAR_TESTNET_SOURCE_SECRET}"
  STELLAR_LOCAL_WALLET_SECRET="$(stellar keys secret coordinator-testnet-wallet)"
  export STELLAR_LOCAL_WALLET_SECRET

  build_clients
  export COORDINATOR_URL="${remote}"
  export COORDINATOR_DEPLOYMENT_ID="${identity%%$'\n'*}" COORDINATOR_STELLAR_NETWORK="${identity#*$'\n'}"
  # Testnet closes a ledger every five seconds or so; a flow is several transactions.
  export SMOKE_FLOW_TIMEOUT_MS="${SMOKE_FLOW_TIMEOUT_MS:-300000}"
  echo "coordinator ${remote}: deployment ${COORDINATOR_DEPLOYMENT_ID}, network ${COORDINATOR_STELLAR_NETWORK}"
}

# The local stack: both chains with their fixtures, Postgres and the coordinator.
use_local() {
  local deployment_id="coordinator.smoke"

  "${root}/scripts/stellar-local.sh" >/dev/null
  "${root}/scripts/evm-local.sh" >/dev/null
  set -a
  # shellcheck source=/dev/null
  source "${root}/target/stellar-local.env"
  # shellcheck source=/dev/null
  source "${root}/target/evm-local.env"
  set +a

  build_clients
  (cd "${root}" && cargo build --locked -p coordinator-server --bin guardian-coordinator)

  pg="coordinator-smoke-pg-$$"
  docker run -d --rm --name "${pg}" -e POSTGRES_PASSWORD=test -p "127.0.0.1:${pg_port}:5432" "${POSTGRES_IMAGE}" >/dev/null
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

  export COORDINATOR_URL="http://127.0.0.1:${http_port}" COORDINATOR_DEPLOYMENT_ID="${deployment_id}"
}

if [[ -n "${remote}" ]]; then use_remote; else use_local; fi

export SMOKE_WEB_PORT="${web_port}"
node "${root}/examples/smoke-web/serve.mjs" &
web_pid=$!
wait_for 40 "curl -sf http://127.0.0.1:${web_port}/local/config | grep -q deploymentId" "${web_pid}" \
  || { echo "the smoke page server did not start on port ${web_port}" >&2; exit 1; }

if [[ "${check}" == true ]]; then
  node "${root}/examples/smoke-web/check.mjs" "http://127.0.0.1:${web_port}/"
else
  [[ -n "${remote}" ]] || echo "coordinator log: ${out_dir}/server.log"
  echo "Ctrl-C to stop"
  wait "${web_pid}"
fi
