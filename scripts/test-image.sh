#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/lib.sh
source "${root}/scripts/lib.sh"
image="${COORDINATOR_IMAGE:-guardian-coordinator:test}"
net="coordinator-image-$$"
pg="coordinator-image-pg-$$"
app="coordinator-image-app-$$"
port="${TEST_IMAGE_PORT:-3199}"
commit="${EXPECTED_GIT_COMMIT:-}"
config="$(mktemp -d)"
# Families compiled into the image; FAMILIES selects a variant to build.
selection="$("${root}/scripts/image-families.sh" "${FAMILIES:-}")"
eval "${selection}"
migration_lock=5135035202233716308

if [[ "${SKIP_BUILD:-}" != "1" ]]; then
  commit="$(git -C "${root}" rev-parse --short HEAD)"
  docker build --build-arg "GUARDIAN_GIT_COMMIT=${commit}" --build-arg "FAMILIES=${families}" \
    -t "${image}" "${root}"
fi

label="$(docker image inspect -f '{{index .Config.Labels "io.openzeppelin.guardian-coordinator.families"}}' "${image}")"
if [[ "${label}" != "${families}" ]]; then
  echo "image families label is '${label}', expected '${families}'" >&2
  exit 1
fi
has() { [[ ",${families}," == *",$1,"* ]]; }

cat > "${config}/stellar.json" <<'JSON'
{"networks": [{
  "name": "image-test",
  "network_passphrase": "Image Test Network",
  "rpc_urls": ["http://127.0.0.1:9/"],
  "account_wasm_hashes":["1b5f4534a76322da2ad7c745f6900857a6802b0ca79850c35a03561df997785a"],"ed25519_verifier_wasm_hashes": [],
  "webauthn_verifier_wasm_hashes": []
}]}
JSON
cat > "${config}/evm.json" <<'JSON'
{"chains": [{
  "chain_id": 31337,
  "rpc_urls": ["http://127.0.0.1:9/"],
  "entrypoint": "0x0000000071727de22e5e9d8baf0edac6f37da032"
}]}
JSON
chmod -R a+rX "${config}"

docker network create "${net}" >/dev/null
cleanup() {
  docker logs "${app}" 2>&1 | tail -n 50 || true
  docker rm -f "${app}" "${app}-startup" "${pg}" >/dev/null 2>&1 || true
  docker network rm "${net}" >/dev/null 2>&1 || true
  rm -rf "${config}"
}
trap cleanup EXIT

docker run -d --name "${pg}" --network "${net}" -e POSTGRES_PASSWORD=image-test "${POSTGRES_IMAGE}" >/dev/null
# Over TCP: on first start the image runs a temporary server on the Unix
# socket only (to initialise the database), stops it and starts the real one;
# a socket check can pass on the temporary server and fail right after.
for _ in $(seq 1 60); do
  docker exec "${pg}" pg_isready -h 127.0.0.1 -U postgres >/dev/null 2>&1 && break
  sleep 0.5
done
docker exec "${pg}" pg_isready -h 127.0.0.1 -U postgres >/dev/null 2>&1 || waited_in_vain "Postgres did not become ready"

test "$(docker run --rm --entrypoint id "${image}" -u)" = "10001"

family_env=()
has stellar && family_env+=(-e GUARDIAN_STELLAR_CONFIG=/config/stellar.json)
has evm && family_env+=(-e GUARDIAN_EVM_CONFIG=/config/evm.json)

run_app() {
  docker run -d --name "$1" --network "${net}" "${@:2}" \
    -v "${config}:/config:ro" \
    -e GUARDIAN_DATABASE_URL="postgres://postgres:image-test@${pg}:5432/postgres?sslmode=disable" \
    -e GUARDIAN_DEPLOYMENT_ID=coordinator.image \
    -e GUARDIAN_INSECURE_COOKIES=true \
    "${family_env[@]}" \
    "${image}" >/dev/null
}

run_app "${app}" -p "127.0.0.1:${port}:3100"

for _ in $(seq 1 60); do
  curl -sf "http://127.0.0.1:${port}/ready" >/dev/null && break
  sleep 0.5
done
curl -sf "http://127.0.0.1:${port}/ready" >/dev/null || waited_in_vain "the coordinator did not become ready"
status="$(curl -sf "http://127.0.0.1:${port}/status")"
echo "${status}" | grep -q '"status":"ok"'
if [[ -n "${commit}" ]]; then
  echo "${status}" | grep -q "\"git_commit\":\"${commit}\""
fi
if has stellar; then
  echo "${status}" | grep -q '"stellar":{'
  challenge="$(curl -sf -H 'content-type: application/json' \
    -d '{"network":"image-test","signer_id":"external:CAAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQC526:1111111111111111111111111111111111111111111111111111111111111111"}' \
    "http://127.0.0.1:${port}/stellar/auth/challenge")"
  echo "${challenge}" | grep -q '"deployment_id":"coordinator.image"'
  echo "${challenge}" | grep -q '"network":"image-test"'
else
  [[ "${status}" != *'"stellar":{'* ]]
  test "$(curl -s -o /dev/null -w '%{http_code}' -X POST "http://127.0.0.1:${port}/stellar/auth/challenge")" = "404"
fi
if has evm; then
  echo "${status}" | grep -q '"evm":{'
  evm_challenge="$(curl -sf -H 'content-type: application/json' \
    -d '{"network":"31337","signer_id":"0x1111111111111111111111111111111111111111"}' \
    "http://127.0.0.1:${port}/evm/auth/challenge")"
  echo "${evm_challenge}" | grep -q '"deployment_id":"coordinator.image"'
else
  [[ "${status}" != *'"evm":{'* ]]
  test "$(curl -s -o /dev/null -w '%{http_code}' -X POST "http://127.0.0.1:${port}/evm/auth/challenge")" = "404"
fi
curl -sf "http://127.0.0.1:${port}/ready" | grep -q '"storage":"available"'
missing="$(curl -s -o /dev/stdout -w '%{http_code}' "http://127.0.0.1:${port}/nowhere")"
echo "${missing}" | grep -q '"code":"not_found"'
echo "${missing}" | grep -q '404$'

docker stop -t 30 "${app}" >/dev/null
test "$(docker inspect -f '{{.State.ExitCode}}' "${app}")" = "0"

# A family the image lacks: its configuration stops startup instead of being
# ignored.
for absent in stellar evm; do
  has "${absent}" && continue
  upper="$(echo "${absent}" | tr '[:lower:]' '[:upper:]')"
  refused="$(docker run --rm --network "${net}" -v "${config}:/config:ro" \
    -e GUARDIAN_DATABASE_URL="postgres://postgres:image-test@${pg}:5432/postgres?sslmode=disable" \
    -e GUARDIAN_DEPLOYMENT_ID=coordinator.image \
    -e "GUARDIAN_${upper}_CONFIG=/config/${absent}.json" \
    "${image}" 2>&1 || true)"
  echo "${refused}" | grep -q "this build has no ${absent} family"
done

docker exec -d "${pg}" psql -U postgres -c "SELECT pg_advisory_lock(${migration_lock}), pg_sleep(120)"
for _ in $(seq 1 40); do
  held="$(docker exec "${pg}" psql -U postgres -Atc "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND granted")"
  [[ "${held}" != "0" ]] && break
  sleep 0.25
done
run_app "${app}-startup"
sleep 3
test "$(docker inspect -f '{{.State.Running}}' "${app}-startup")" = "true"
started="$(date +%s)"
docker stop -t 30 "${app}-startup" >/dev/null
test "$(docker inspect -f '{{.State.ExitCode}}' "${app}-startup")" = "0"
test "$(( $(date +%s) - started ))" -lt 10
echo "image smoke test passed"
