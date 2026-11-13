#!/usr/bin/env bash
set -euo pipefail

: "${STELLAR_TESTNET_SOURCE_SECRET:?set STELLAR_TESTNET_SOURCE_SECRET to a funded testnet secret key}"

root="$(cd "$(dirname "$0")/.." && pwd)"
contracts="${root}/crates/stellar/tests/contracts"
out="${root}/target/stellar-testnet.env"
rpc_url="https://soroban-testnet.stellar.org"
passphrase="Test SDF Network ; September 2015"
ed25519_verifier="CBLXVSRCP3HVD6733HVK6FGJOTJZCQIX3K77KTOAJNS4EUYRZRHFPHAR"
webauthn_verifier="CAHSNFTUKVAGEEUPHVPCYXCNIAH4HWTYHCAN23ZQJLNUOLCFBWZ4NKBZ"
threshold_policy="CB5CWBIMZ7VZBXWYNUQY4XEVMY2AHNCBTNN4PRO26E2J6R6WCSR4KXWG"
native="CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC"
signer_a="d759793bbc13a2819a827c76adb6fba8a49aee007f49f2d0992d99b825ad2c48"
passkey_key_data="046ff03b949241ce1dadd43519e6960e0a85b41a69a05c328103aa2bce1594ca163c4f753a55bf01dc53f6c0b0c7eee78b40c6ff7d25a96e2282b989cef71c144acccccccccccccccccccccccccccccccc"

stellar network add coordinator-testnet --rpc-url "${rpc_url}" --network-passphrase "${passphrase}"
printf '%s\n' "${STELLAR_TESTNET_SOURCE_SECRET}" | stellar keys add coordinator-testnet-source --secret-key --overwrite >/dev/null
source_account="$(stellar keys address coordinator-testnet-source)"

passkey_account="$(stellar contract deploy --wasm "${contracts}/account.wasm" \
  --source coordinator-testnet-source --network coordinator-testnet -- \
  --signers "[{\"External\":[\"${ed25519_verifier}\",\"${signer_a}\"]},{\"External\":[\"${webauthn_verifier}\",\"${passkey_key_data}\"]}]" \
  --policies "{\"${threshold_policy}\":{\"map\":[{\"key\":{\"symbol\":\"threshold\"},\"val\":{\"u32\":2}}]}}" | tail -1)"

for wallet in coordinator-testnet-wallet coordinator-testnet-wallet-multikey; do
  stellar keys generate "${wallet}" --network coordinator-testnet --fund --overwrite
done
stellar tx new set-options --source coordinator-testnet-wallet-multikey --med-threshold 2 \
  --network coordinator-testnet >/dev/null
wallet="$(stellar keys address coordinator-testnet-wallet)"
multikey_wallet="$(stellar keys address coordinator-testnet-wallet-multikey)"

deploy_account() {
  stellar contract deploy --wasm "${contracts}/account.wasm" \
    --source coordinator-testnet-source --network coordinator-testnet -- "$@" | tail -1
}
a_signer="{\"External\":[\"${ed25519_verifier}\",\"${signer_a}\"]}"
delegated_account="$(deploy_account --signers "[${a_signer},{\"Delegated\":\"${wallet}\"}]" --policies '{}')"
wallet_only_account="$(deploy_account --signers "[{\"Delegated\":\"${wallet}\"}]" \
  --policies "{\"${threshold_policy}\":{\"map\":[{\"key\":{\"symbol\":\"threshold\"},\"val\":{\"u32\":1}}]}}")"
as14_account="$(deploy_account --signers "[${a_signer},{\"Delegated\":\"${passkey_account}\"}]" --policies '{}')"
mixed_account="$(deploy_account \
  --signers "[${a_signer},{\"External\":[\"${webauthn_verifier}\",\"${passkey_key_data}\"]},{\"Delegated\":\"${wallet}\"}]" \
  --policies '{}')"

nested_transfer="$(stellar contract deploy --wasm "${contracts}/nested-transfer.wasm" \
  --source coordinator-testnet-source --network coordinator-testnet | tail -1)"

for funded in "${passkey_account}" "${delegated_account}" "${wallet_only_account}" "${mixed_account}"; do
  stellar contract invoke --id "${native}" --source coordinator-testnet-source --network coordinator-testnet -- \
    transfer --from "${source_account}" --to "${funded}" --amount 100000000 >/dev/null
done

mkdir -p "$(dirname "${out}")"
cat > "${out}" <<ENV
STELLAR_LOCAL_RPC_URL=${rpc_url}
STELLAR_LOCAL_PASSPHRASE="${passphrase}"
STELLAR_LOCAL_ED25519_VERIFIER=${ed25519_verifier}
STELLAR_LOCAL_WEBAUTHN_VERIFIER=${webauthn_verifier}
STELLAR_LOCAL_PASSKEY_ACCOUNT=${passkey_account}
STELLAR_LOCAL_THRESHOLD_POLICY=${threshold_policy}
STELLAR_LOCAL_PASSKEY_KEY_DATA=${passkey_key_data}
STELLAR_LOCAL_NATIVE_ASSET=${native}
STELLAR_LOCAL_WALLET_ADDRESS=${wallet}
STELLAR_LOCAL_MULTIKEY_WALLET_ADDRESS=${multikey_wallet}
STELLAR_LOCAL_DELEGATED_ACCOUNT=${delegated_account}
STELLAR_LOCAL_WALLET_ONLY_ACCOUNT=${wallet_only_account}
STELLAR_LOCAL_AS14_ACCOUNT=${as14_account}
STELLAR_LOCAL_MIXED_ACCOUNT=${mixed_account}
STELLAR_LOCAL_NESTED_TRANSFER=${nested_transfer}
STELLAR_LOCAL_FRIENDBOT_URL=https://friendbot.stellar.org
ENV
echo "testnet fixture deployed: passkey ${passkey_account}, delegated ${delegated_account}, wallet-only ${wallet_only_account}"
