#!/usr/bin/env bash
# Local Prometheus and Grafana with the coordinator dashboard, from
# guardian-commons observability/local.
#
#   scripts/observability-local.sh up      # Grafana http://127.0.0.1:3001
#   scripts/observability-local.sh down    # stop and delete its data
#
# It scrapes OBS_TARGET (default host.docker.internal:9464) with
# OBS_BEARER_TOKEN. `LOAD_OBSERVE=1 scripts/load-local.sh` runs the load test
# with metrics exposed for it.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
"${root}/scripts/check-commons.sh"
commons="${GUARDIAN_COMMONS_DIR:-${root}/../guardian-commons}"
compose="${commons}/observability/local/docker-compose.yml"
[[ -f "${compose}" ]] || { echo "guardian-commons not found at ${commons}" >&2; exit 2; }

export OBS_DASHBOARDS="${root}/observability/dashboards"
export OBS_JOB=coordinator
export OBS_TARGET="${OBS_TARGET:-host.docker.internal:9464}"
export OBS_BEARER_TOKEN="${OBS_BEARER_TOKEN:-local-observability-token}"

case "${1:-}" in
  up)
    docker compose -f "${compose}" -p coordinator-observability up -d
    echo "Grafana: http://127.0.0.1:${GRAFANA_PORT:-3001}  Prometheus: http://127.0.0.1:${PROMETHEUS_PORT:-9090}"
    ;;
  down) docker compose -f "${compose}" -p coordinator-observability down -v ;;
  *) sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 4 ;;
esac
