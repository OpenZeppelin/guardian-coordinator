#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=scripts/lib.sh
source "${root}/scripts/lib.sh"
"${root}/scripts/check-commons.sh"
dir="${root}/target/pg-tls"
name="coordinator-pg-tls-$$"
port="${TLS_PG_PORT:-55437}"

rm -rf "${dir}" && mkdir -p "${dir}"
cd "${dir}"
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=coordinator test CA" \
  -keyout ca.key -out ca.pem >/dev/null 2>&1
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=other test CA" \
  -keyout other.key -out other-ca.pem >/dev/null 2>&1
openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" \
  -keyout server.key -out server.csr >/dev/null 2>&1
printf 'subjectAltName=DNS:localhost\n' > san.ext
openssl x509 -req -in server.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 \
  -extfile san.ext -out server.crt >/dev/null 2>&1
chmod 644 server.key

docker run -d --rm --name "${name}" -e POSTGRES_PASSWORD=tls-test-pw \
  -p "127.0.0.1:${port}:5432" -v "${dir}:/certs:ro" "${POSTGRES_IMAGE}" \
  bash -c 'cp /certs/server.crt /certs/server.key /var/lib/postgresql/ \
    && chown postgres /var/lib/postgresql/server.* && chmod 600 /var/lib/postgresql/server.key \
    && exec docker-entrypoint.sh postgres -c ssl=on \
       -c ssl_cert_file=/var/lib/postgresql/server.crt -c ssl_key_file=/var/lib/postgresql/server.key' \
  >/dev/null
trap 'docker stop "${name}" >/dev/null' EXIT
export PGPASSWORD=tls-test-pw
for _ in $(seq 1 60); do
  if psql "postgres://postgres@127.0.0.1:${port}/postgres?sslmode=require" -c 'select 1' >/dev/null 2>&1; then break; fi
  sleep 0.5
done
psql "postgres://postgres@127.0.0.1:${port}/postgres?sslmode=require" -c 'select 1' >/dev/null 2>&1 || waited_in_vain "Postgres did not become ready"

export COORDINATOR_TLS_PG_PORT="${port}"
export COORDINATOR_TLS_CA="${dir}/ca.pem"
export COORDINATOR_TLS_OTHER_CA="${dir}/other-ca.pem"
cd "${root}"
cargo test -p coordinator-core --test postgres_tls -- --ignored --test-threads=1 "$@"
