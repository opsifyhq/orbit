#!/usr/bin/env bash
# Fake GitHub, GitLab, Telegram, X and webhook receiver for the local Compose stack.
#
#   scripts/orbstack/fakes.sh up         start the fake and recreate the API so Telegram goes to it
#   scripts/orbstack/fakes.sh down       remove the fake and recreate the API without it
#   scripts/orbstack/fakes.sh requests   list the requests the fake received (method, path, status)
#   scripts/orbstack/fakes.sh clear      forget the recorded requests
#
# Routes and base URLs: deploy/compose/compose.fakes.yaml and deploy/compose/fakes/mappings/.
set -euo pipefail
cd "$(dirname "$0")/../.."

# OrbStack names every Compose container <service>.<project>.orb.local on the Mac.
FAKES_URL="${FAKES_URL:-http://fakes.orbit.orb.local:8080}"

case "${1:-up}" in
  up)
    OVERLAYS="fakes" scripts/orbstack/compose.sh up -d --no-deps --wait fakes api
    echo
    echo "Fake services: ${FAKES_URL}  (requests: ${FAKES_URL}/__admin/requests)"
    echo "Connection base URLs, from containers on the stack's network:"
    echo "  GitHub  http://fakes:8080/github"
    echo "  GitLab  http://fakes:8080/gitlab/api/v4"
    echo "  X       http://fakes:8080/x/2"
    echo "  Webhook http://fakes:8080/hook/<name>   (failing: http://fakes:8080/hook-fail/<name>)"
    echo "  Telegram output delivery goes to the fake for any bot token."
    ;;
  down)
    OVERLAYS="fakes" scripts/orbstack/compose.sh rm --stop --force fakes
    # Recreate the API from the base files so ORBIT_TELEGRAM_API_BASE_URL is gone again.
    scripts/orbstack/compose.sh up -d --no-deps api
    ;;
  requests)
    command -v jq >/dev/null || { echo "ERROR: jq is required." >&2; exit 1; }
    curl -fsS "${FAKES_URL}/__admin/requests" \
      | jq -r '.requests[] | "\(.request.loggedDateString)  \(.request.method) \(.request.url)  -> \(.responseDefinition.status)"'
    ;;
  clear)
    curl -fsS -X DELETE "${FAKES_URL}/__admin/requests" >/dev/null
    echo "Recorded requests cleared."
    ;;
  *)
    echo "usage: $0 up|down|requests|clear" >&2
    exit 2
    ;;
esac
