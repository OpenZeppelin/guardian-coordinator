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

stellar contract invoke --id "${native}" --source coordinator-testnet-source --network coordinator-testnet -- \
  transfer --from "${source_account}" --to "${passkey_account}" --amount 100000000 >/dev/null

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
ENV
echo "passkey account ${passkey_account} deployed on testnet"
