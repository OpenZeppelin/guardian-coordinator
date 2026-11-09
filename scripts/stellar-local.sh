#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
contracts="${root}/crates/stellar/tests/contracts"
out="${root}/target/stellar-local.env"
name="coordinator-stellar-local"
image="stellar/quickstart@sha256:dcb99032d2292c8408d551518edbd23448b5c7d8a8999211157ac4d3d6a1f56f"
rpc_url="http://localhost:8000/rpc"
passphrase="Standalone Network ; February 2017"
signer_a="d759793bbc13a2819a827c76adb6fba8a49aee007f49f2d0992d99b825ad2c48"
signer_b="6355691c178a8ff91007a7478afb955ef7352c63e7b25703984cf78b26e21a56"
signer_d="e28a8970753332bd72fef413e6b0b2ef1b4aadda7aa2c141f233712a6876b351"
signer_e="d4eec1869fb1b8a4e817516ad5a931557cb56805c3eb16e8f3a803d647df7869"

if ! docker ps --format '{{.Names}}' | grep -qx "${name}"; then
  docker rm -f "${name}" >/dev/null 2>&1 || true
  docker run -d --name "${name}" -p 127.0.0.1:8000:8000 "${image}" --local --protocol-version 29 >/dev/null
fi

for _ in $(seq 1 120); do
  if curl -s -X POST "${rpc_url}" -H 'content-type: application/json' \
      -d '{"jsonrpc":"2.0","id":1,"method":"getHealth"}' | grep -q healthy; then
    break
  fi
  sleep 2
done

stellar network add coordinator-local --rpc-url "${rpc_url}" --network-passphrase "${passphrase}"
stellar keys generate coordinator-deployer --network coordinator-local --overwrite
deployer="$(stellar keys address coordinator-deployer)"
for _ in $(seq 1 60); do
  if [ "$(curl -s -o /dev/null -w '%{http_code}' "http://localhost:8000/friendbot?addr=${deployer}")" = "200" ]; then
    break
  fi
  sleep 2
done

deploy() {
  stellar contract deploy --wasm "$1" --source coordinator-deployer --network coordinator-local "${@:2}" | tail -1
}

verifier="$(deploy "${contracts}/ed25519-verifier.wasm")"
webauthn_verifier="$(deploy "${contracts}/webauthn-verifier.wasm")"
account="$(deploy "${contracts}/account.wasm" -- \
  --signers "[{\"External\":[\"${verifier}\",\"${signer_a}\"]},{\"External\":[\"${verifier}\",\"${signer_b}\"]},{\"External\":[\"${verifier}\",\"${signer_d}\"]},{\"External\":[\"${verifier}\",\"${signer_e}\"]}]" \
  --policies '{}')"

mkdir -p "$(dirname "${out}")"
cat > "${out}" <<ENV
STELLAR_LOCAL_RPC_URL=${rpc_url}
STELLAR_LOCAL_PASSPHRASE="${passphrase}"
STELLAR_LOCAL_ED25519_VERIFIER=${verifier}
STELLAR_LOCAL_WEBAUTHN_VERIFIER=${webauthn_verifier}
STELLAR_LOCAL_ACCOUNT=${account}
ENV
cat "${out}"
