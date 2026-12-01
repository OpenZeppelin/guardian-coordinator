#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/lib.sh
source "${root}/scripts/lib.sh"
"${root}/scripts/check-commons.sh"
name="coordinator-test-pg-$$"
port="${TEST_PG_PORT:-55433}"

docker run -d --rm --name "${name}" -e POSTGRES_PASSWORD=test -p "127.0.0.1:${port}:5432" "${POSTGRES_IMAGE}" >/dev/null
trap 'docker stop "${name}" >/dev/null' EXIT

export PGPASSWORD=test
for _ in $(seq 1 60); do
  if psql -h 127.0.0.1 -p "${port}" -U postgres -c 'select 1' >/dev/null 2>&1; then break; fi
  sleep 0.5
done
psql -h 127.0.0.1 -p "${port}" -U postgres -c 'select 1' >/dev/null 2>&1 || waited_in_vain "Postgres did not become ready"

export COORDINATOR_TEST_DATABASE_URL="postgres://postgres:test@127.0.0.1:${port}/postgres"
cd "${root}"
cargo test -p coordinator-core -- --ignored --skip tls_ --test-threads=1 "$@"
