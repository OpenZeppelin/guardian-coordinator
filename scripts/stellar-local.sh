#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/lib.sh
source "${root}/scripts/lib.sh"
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
curl -s -X POST "${rpc_url}" -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getHealth"}' | grep -q healthy \
  || waited_in_vain "the local Stellar network did not become healthy (docker logs ${name})"

stellar network add coordinator-local --rpc-url "${rpc_url}" --network-passphrase "${passphrase}"
stellar keys generate coordinator-deployer --network coordinator-local --overwrite
deployer="$(stellar keys address coordinator-deployer)"
for _ in $(seq 1 60); do
  if [ "$(curl -s -o /dev/null -w '%{http_code}' "http://localhost:8000/friendbot?addr=${deployer}")" = "200" ]; then
    funded=1
    break
  fi
  sleep 2
done
[[ -n "${funded:-}" ]] || waited_in_vain "friendbot did not fund the deployer"

deploy() {
  stellar contract deploy --wasm "$1" --source coordinator-deployer --network coordinator-local "${@:2}" | tail -1
}

verifier="$(deploy "${contracts}/ed25519-verifier.wasm")"
webauthn_verifier="$(deploy "${contracts}/webauthn-verifier.wasm")"
account="$(deploy "${contracts}/account.wasm" -- \
  --signers "[{\"External\":[\"${verifier}\",\"${signer_a}\"]},{\"External\":[\"${verifier}\",\"${signer_b}\"]},{\"External\":[\"${verifier}\",\"${signer_d}\"]},{\"External\":[\"${verifier}\",\"${signer_e}\"]}]" \
  --policies '{}')"
threshold_policy="$(deploy "${contracts}/threshold-policy.wasm")"
nested_transfer="$(deploy "${contracts}/nested-transfer.wasm")"
passkey_account="$(deploy "${contracts}/account.wasm" -- \
  --signers "[{\"External\":[\"${verifier}\",\"${signer_a}\"]},{\"External\":[\"${webauthn_verifier}\",\"${passkey_key_data}\"]}]" \
  --policies "{\"${threshold_policy}\":{\"map\":[{\"key\":{\"symbol\":\"threshold\"},\"val\":{\"u32\":2}}]}}")"

stellar contract asset deploy --asset native --source coordinator-deployer --network coordinator-local >/dev/null 2>&1 || true
native="$(stellar contract id asset --asset native --network coordinator-local)"
stellar contract invoke --id "${native}" --source coordinator-deployer --network coordinator-local -- \
  transfer --from "${deployer}" --to "${passkey_account}" --amount 1000000000 >/dev/null
stellar keys generate coordinator-source --network coordinator-local --fund --overwrite
source_secret="$(stellar keys secret coordinator-source)"

for wallet in coordinator-wallet coordinator-wallet-multikey coordinator-wallet-mutable; do
  stellar keys generate "${wallet}" --network coordinator-local --fund --overwrite
done
stellar tx new set-options --source coordinator-wallet-multikey --med-threshold 2 \
  --network coordinator-local >/dev/null
wallet="$(stellar keys address coordinator-wallet)"
multikey_wallet="$(stellar keys address coordinator-wallet-multikey)"
mutable_wallet="$(stellar keys address coordinator-wallet-mutable)"
a_signer="{\"External\":[\"${verifier}\",\"${signer_a}\"]}"
delegated_account="$(deploy "${contracts}/account.wasm" -- \
  --signers "[${a_signer},{\"Delegated\":\"${wallet}\"}]" --policies '{}')"
mutable_account="$(deploy "${contracts}/account.wasm" -- \
  --signers "[${a_signer},{\"Delegated\":\"${mutable_wallet}\"}]" --policies '{}')"
pause_account="$(deploy "${contracts}/account.wasm" -- \
  --signers "[${a_signer},{\"Delegated\":\"${wallet}\"}]" --policies '{}')"
wallet_only_account="$(deploy "${contracts}/account.wasm" -- \
  --signers "[{\"Delegated\":\"${wallet}\"}]" \
  --policies "{\"${threshold_policy}\":{\"map\":[{\"key\":{\"symbol\":\"threshold\"},\"val\":{\"u32\":1}}]}}")"
as14_account="$(deploy "${contracts}/account.wasm" -- \
  --signers "[${a_signer},{\"Delegated\":\"${passkey_account}\"}]" --policies '{}')"
mixed_account="$(deploy "${contracts}/account.wasm" -- \
  --signers "[${a_signer},{\"External\":[\"${webauthn_verifier}\",\"${passkey_key_data}\"]},{\"Delegated\":\"${wallet}\"}]" \
  --policies '{}')"
for funded in "${delegated_account}" "${wallet_only_account}" "${mutable_account}" "${mixed_account}"; do
  stellar contract invoke --id "${native}" --source coordinator-deployer --network coordinator-local -- \
    transfer --from "${deployer}" --to "${funded}" --amount 1000000000 >/dev/null
done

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
STELLAR_LOCAL_WALLET_ADDRESS=${wallet}
STELLAR_LOCAL_WALLET_SECRET=$(stellar keys secret coordinator-wallet)
STELLAR_LOCAL_MULTIKEY_WALLET_ADDRESS=${multikey_wallet}
STELLAR_LOCAL_MULTIKEY_WALLET_SECRET=$(stellar keys secret coordinator-wallet-multikey)
STELLAR_LOCAL_MUTABLE_WALLET_ADDRESS=${mutable_wallet}
STELLAR_LOCAL_MUTABLE_WALLET_SECRET=$(stellar keys secret coordinator-wallet-mutable)
STELLAR_LOCAL_DELEGATED_ACCOUNT=${delegated_account}
STELLAR_LOCAL_MUTABLE_ACCOUNT=${mutable_account}
STELLAR_LOCAL_PAUSE_ACCOUNT=${pause_account}
STELLAR_LOCAL_WALLET_ONLY_ACCOUNT=${wallet_only_account}
STELLAR_LOCAL_AS14_ACCOUNT=${as14_account}
STELLAR_LOCAL_MIXED_ACCOUNT=${mixed_account}
STELLAR_LOCAL_NESTED_TRANSFER=${nested_transfer}
STELLAR_LOCAL_FRIENDBOT_URL=http://localhost:8000/friendbot
ENV
grep -v SECRET "${out}"
