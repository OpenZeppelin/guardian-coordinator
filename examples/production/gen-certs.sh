#!/usr/bin/env bash
# Creates a private CA and a server certificate for the bundled Postgres
# (host name "postgres"), so the coordinator can connect with
# sslmode=verify-full as GUARDIAN_ENV=prod requires. Writes ./certs and
# refuses to overwrite it. A managed database brings its own CA instead
# (for RDS, the region's bundle): mount that as certs/ca.pem.
set -euo pipefail
cd "$(dirname "$0")"
if [[ -e certs ]]; then
  if find certs -mindepth 1 -type d | grep -q .; then
    echo "certs/ holds directories: docker compose up ran before this script and Docker created them." >&2
    echo "Run docker compose down, remove certs/ (it may need sudo), then run this script again." >&2
  else
    echo "certs/ already exists; remove it to generate new certificates" >&2
  fi
  exit 1
fi
mkdir certs
openssl req -x509 -newkey rsa:3072 -nodes -days 365 -subj "/CN=coordinator example CA" \
  -keyout certs/ca.key -out certs/ca.pem
openssl req -newkey rsa:3072 -nodes -subj "/CN=postgres" \
  -keyout certs/server.key -out certs/server.csr
printf 'subjectAltName=DNS:postgres\nextendedKeyUsage=serverAuth\n' > certs/server.ext
openssl x509 -req -in certs/server.csr -CA certs/ca.pem -CAkey certs/ca.key -CAcreateserial \
  -days 365 -extfile certs/server.ext -out certs/server.crt
rm certs/server.csr certs/server.ext certs/ca.srl
chmod 600 certs/ca.key certs/server.key
chmod 644 certs/ca.pem certs/server.crt
echo "wrote certs/ca.pem, certs/server.crt and their keys; they expire in 365 days"
