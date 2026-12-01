#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/lib.sh
source "${root}/scripts/lib.sh"
contracts="${root}/crates/evm/tests/contracts"
out="${root}/target/evm-local.env"
rpc_url="http://127.0.0.1:8545"
deployer_key="0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80"

if ! curl -s -X POST "${rpc_url}" -H 'content-type: application/json' \
    -d '{"jsonrpc":"2.0","id":1,"method":"eth_chainId"}' | grep -q result; then
  mkdir -p "${root}/target"
  nohup anvil --port 8545 --slots-in-an-epoch 1 --silent >"${root}/target/anvil.log" 2>&1 &
  for _ in $(seq 1 50); do
    curl -s -X POST "${rpc_url}" -H 'content-type: application/json' \
      -d '{"jsonrpc":"2.0","id":1,"method":"eth_chainId"}' | grep -q result && break
    sleep 0.2
  done
  curl -s -X POST "${rpc_url}" -H 'content-type: application/json' \
    -d '{"jsonrpc":"2.0","id":1,"method":"eth_chainId"}' | grep -q result \
    || waited_in_vain "Anvil did not start; see target/anvil.log"
fi

(cd "${contracts}" && forge build --quiet)
deploy() {
  (cd "${contracts}" && forge create "src/Mocks.sol:$1" --rpc-url "${rpc_url}" \
    --private-key "${deployer_key}" --broadcast "${@:2}") | sed -n 's/^Deployed to: *\(0x[0-9a-fA-F]*\).*/\1/p'
}
validator="$(deploy CoordinatorMockValidator | tr 'A-F' 'a-f')"
entrypoint="$(deploy CoordinatorMockEntryPoint | tr 'A-F' 'a-f')"
other_validator="$(deploy CoordinatorMockValidator | tr 'A-F' 'a-f')"
account="$(deploy CoordinatorMockAccount --constructor-args "${validator}" | tr 'A-F' 'a-f')"

signers=()
for seed in 44 45 47 48; do
  signers+=("$(cast wallet address --private-key "0x$(printf "${seed}%.0s" $(seq 1 32))")")
done
cast send "${validator}" "configure(address,address[],uint64)" "${account}" \
  "[$(IFS=,; echo "${signers[*]}")]" 2 --rpc-url "${rpc_url}" --private-key "${deployer_key}" >/dev/null
cast send "${other_validator}" "configure(address,address[],uint64)" "${account}" \
  "[$(IFS=,; echo "${signers[*]}")]" 2 --rpc-url "${rpc_url}" --private-key "${deployer_key}" >/dev/null

cat > "${out}" <<ENV
EVM_LOCAL_RPC_URL=${rpc_url}
EVM_LOCAL_CHAIN_ID=31337
EVM_LOCAL_VALIDATOR=${validator}
EVM_LOCAL_ENTRYPOINT=${entrypoint}
EVM_LOCAL_OTHER_VALIDATOR=${other_validator}
EVM_LOCAL_ACCOUNT=${account}
EVM_LOCAL_DEPLOYER_KEY=${deployer_key}
ENV
cat "${out}"
