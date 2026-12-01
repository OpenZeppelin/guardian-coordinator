#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/lib.sh
source "${root}/scripts/lib.sh"
migrations=("${root}"/crates/core/migrations/*/)
name="coordinator-schema-check-$$"
port="${SCHEMA_CHECK_PORT:-55432}"

docker run -d --rm --name "${name}" -e POSTGRES_PASSWORD=check -p "127.0.0.1:${port}:5432" "${POSTGRES_IMAGE}" >/dev/null
trap 'docker stop "${name}" >/dev/null' EXIT

export PGPASSWORD=check
for _ in $(seq 1 60); do
  if psql -h 127.0.0.1 -p "${port}" -U postgres -c 'select 1' >/dev/null 2>&1; then break; fi
  sleep 0.5
done
psql -h 127.0.0.1 -p "${port}" -U postgres -c 'select 1' >/dev/null 2>&1 || waited_in_vain "Postgres did not become ready"

run() { psql -h 127.0.0.1 -p "${port}" -U postgres -v ON_ERROR_STOP=1 -q "$@"; }

up_all() { for m in "${migrations[@]}"; do run -f "${m}up.sql"; done; }
down_all() { for ((i = ${#migrations[@]} - 1; i >= 0; i--)); do run -f "${migrations[i]}down.sql"; done; }

up_all
run -f "${root}/crates/core/tests/sql/schema_checks.sql"
down_all
up_all
echo "schema checks passed on ${#migrations[@]} migrations; down and up apply cleanly"
