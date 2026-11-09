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
passkey_key_data="046ff03b949241ce1dadd43519e6960e0a85b41a69a05c328103aa2bce1594ca163c4f753a55bf01dc53f6c0b0c7eee78b40c6ff7d25a96e2282b989cef71c144acccccccccccccccccccccccccccccccc"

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
threshold_policy="$(deploy "${contracts}/threshold-policy.wasm")"
passkey_account="$(deploy "${contracts}/account.wasm" -- \
  --signers "[{\"External\":[\"${verifier}\",\"${signer_a}\"]},{\"External\":[\"${webauthn_verifier}\",\"${passkey_key_data}\"]}]" \
  --policies "{\"${threshold_policy}\":{\"map\":[{\"key\":{\"symbol\":\"threshold\"},\"val\":{\"u32\":2}}]}}")"

stellar contract asset deploy --asset native --source coordinator-deployer --network coordinator-local >/dev/null 2>&1 || true
native="$(stellar contract id asset --asset native --network coordinator-local)"
stellar contract invoke --id "${native}" --source coordinator-deployer --network coordinator-local -- \
  transfer --from "${deployer}" --to "${passkey_account}" --amount 1000000000 >/dev/null
stellar keys generate coordinator-source --network coordinator-local --fund --overwrite
source_secret="$(stellar keys secret coordinator-source)"

mkdir -p "$(dirname "${out}")"
cat > "${out}" <<ENV
STELLAR_LOCAL_RPC_URL=${rpc_url}
STELLAR_LOCAL_PASSPHRASE="${passphrase}"
STELLAR_LOCAL_ED25519_VERIFIER=${verifier}
STELLAR_LOCAL_WEBAUTHN_VERIFIER=${webauthn_verifier}
STELLAR_LOCAL_ACCOUNT=${account}
STELLAR_LOCAL_PASSKEY_ACCOUNT=${passkey_account}
STELLAR_LOCAL_THRESHOLD_POLICY=${threshold_policy}
STELLAR_LOCAL_PASSKEY_KEY_DATA=${passkey_key_data}
STELLAR_LOCAL_NATIVE_ASSET=${native}
STELLAR_LOCAL_SOURCE_SECRET=${source_secret}
ENV
grep -v SECRET "${out}"
