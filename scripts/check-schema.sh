#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
migration="${root}/crates/core/migrations/2026-10-22-000001_initial"
name="coordinator-schema-check-$$"
port="${SCHEMA_CHECK_PORT:-55432}"

docker run -d --rm --name "${name}" -e POSTGRES_PASSWORD=check -p "127.0.0.1:${port}:5432" postgres:16 >/dev/null
trap 'docker stop "${name}" >/dev/null' EXIT

export PGPASSWORD=check
for _ in $(seq 1 60); do
  if psql -h 127.0.0.1 -p "${port}" -U postgres -c 'select 1' >/dev/null 2>&1; then break; fi
  sleep 0.5
done

run() { psql -h 127.0.0.1 -p "${port}" -U postgres -v ON_ERROR_STOP=1 -q "$@"; }

run -f "${migration}/up.sql"
run -f "${root}/crates/core/tests/sql/schema_checks.sql"
run -f "${migration}/down.sql"
run -f "${migration}/up.sql"
echo "schema checks passed; down and up migrations apply cleanly"
