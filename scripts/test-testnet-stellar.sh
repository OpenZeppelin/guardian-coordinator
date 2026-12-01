#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/lib.sh
source "${root}/scripts/lib.sh"
"${root}/scripts/check-commons.sh"
name="coordinator-testnet-pg-$$"
port="${TEST_PG_PORT:-55436}"

"${root}/scripts/stellar-testnet-fixture.sh"
set -a
source "${root}/target/stellar-testnet.env"
set +a
export STELLAR_LOCAL_SOURCE_SECRET="${STELLAR_TESTNET_SOURCE_SECRET}"
STELLAR_LOCAL_WALLET_SECRET="$(stellar keys secret coordinator-testnet-wallet)"
STELLAR_LOCAL_MULTIKEY_WALLET_SECRET="$(stellar keys secret coordinator-testnet-wallet-multikey)"
export STELLAR_LOCAL_WALLET_SECRET STELLAR_LOCAL_MULTIKEY_WALLET_SECRET

docker run -d --rm --name "${name}" -e POSTGRES_PASSWORD=test -p "127.0.0.1:${port}:5432" "${POSTGRES_IMAGE}" >/dev/null
trap 'docker stop "${name}" >/dev/null' EXIT
export PGPASSWORD=test
for _ in $(seq 1 60); do
  if psql -h 127.0.0.1 -p "${port}" -U postgres -c 'select 1' >/dev/null 2>&1; then break; fi
  sleep 0.5
done
psql -h 127.0.0.1 -p "${port}" -U postgres -c 'select 1' >/dev/null 2>&1 || waited_in_vain "Postgres did not become ready"
export COORDINATOR_TEST_DATABASE_URL="postgres://postgres:test@127.0.0.1:${port}/postgres"
export COORDINATOR_TEST_RPC_TIMEOUT_SECS=15

cd "${root}"
cargo test -p coordinator-server --test stellar_webauthn -- --ignored --exact --test-threads=1 \
  passkey_signs_in_and_lists \
  passkey_approves_and_bundle_carries_the_assertion \
  passkey_and_ed25519_collect_and_execute
cargo test -p coordinator-server --test stellar_delegated -- --ignored --exact --test-threads=1 \
  wallet_signs_in_registers_and_lists \
  multikey_wallet_is_refused \
  delegated_approval_and_bundle \
  delegated_approval_refusals \
  delegated_proposals_execute_on_chain \
  delegated_contract_signer_is_unsupported
cargo test -p coordinator-server --test stellar_acceptance -- --ignored --exact --test-threads=1 \
  registration_refuses_contracts_that_are_not_smart_accounts \
  nested_call_proposal_collects_and_executes \
  consumed_and_failed_submissions \
  rule_changes_after_create_do_not_change_the_proposal \
  list_shows_only_proposals_on_the_signers_rules \
  several_signers_in_one_session \
  a_seventeenth_signer_is_refused
