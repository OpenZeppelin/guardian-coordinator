#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
"${root}/scripts/check-commons.sh"
"${root}/scripts/stellar-local.sh" >/dev/null
set -a
# shellcheck disable=SC1091
source "${root}/target/stellar-local.env"
set +a
cd "${root}"
cargo test -p coordinator-stellar --test local_network -- --ignored "$@"
