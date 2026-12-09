#!/usr/bin/env bash
# Real-harness workers (OpenCode and Pi) next to the local Compose stack.
#
#   scripts/orbstack/harnesses.sh up      issue tokens if needed, build and start both workers
#   scripts/orbstack/harnesses.sh down    stop and remove the two worker containers
#   scripts/orbstack/harnesses.sh logs    follow their logs
#
# Needs the stack's API on API_URL (default http://localhost:8080). Each worker gets its
# own token scoped to its harness, stored in .orbit-local/worker-tokens.env (gitignored,
# mode 600) and never printed. A token the API no longer accepts (for example after the
# database was reset) is replaced.
set -euo pipefail
cd "$(dirname "$0")/../.."

API_URL="${API_URL:-http://localhost:8080}"
ADMIN_TOKEN="${ORBIT_API_TOKEN:-orbit-dev-token}"
TOKENS=.orbit-local/worker-tokens.env
SERVICES=(worker-opencode worker-pi)
compose() { OVERLAYS="harnesses" scripts/orbstack/compose.sh "$@"; }

token_from_file() {
  [[ -f "$TOKENS" ]] || return 0
  sed -n "s/^$1=//p" "$TOKENS" | tail -n 1
}

token_valid() {
  [[ -n "$1" ]] || return 1
  curl -fsS -o /dev/null -H "Authorization: Bearer $1" "${API_URL}/api/v1/worker/session"
}

ensure_token() {
  local var="$1" harness="$2" current
  current=$(token_from_file "$var")
  if token_valid "$current"; then
    echo "  ${harness}: existing token accepted"
    return
  fi
  local issued
  issued=$(curl -fsS -X POST "${API_URL}/api/v1/worker-tokens" \
    -H "Authorization: Bearer ${ADMIN_TOKEN}" -H 'content-type: application/json' \
    -d "{\"name\":\"local-${harness}\",\"harnesses\":[\"${harness}\"]}" | jq -r '.token // empty')
  if [[ -z "$issued" ]]; then
    echo "ERROR: the API did not issue a ${harness} worker token." >&2
    exit 1
  fi
  mkdir -p .orbit-local
  touch "$TOKENS"
  chmod 600 "$TOKENS"
  grep -v "^${var}=" "$TOKENS" > "${TOKENS}.tmp" || true
  echo "${var}=${issued}" >> "${TOKENS}.tmp"
  mv "${TOKENS}.tmp" "$TOKENS"
  chmod 600 "$TOKENS"
  echo "  ${harness}: new token issued"
}

case "${1:-up}" in
  up)
    command -v jq >/dev/null || { echo "ERROR: jq is required." >&2; exit 1; }
    if ! curl -fsS -o /dev/null "${API_URL}/readyz"; then
      echo "ERROR: no ready ORBIT API on ${API_URL}. Start the stack first (docs/development/local.md)." >&2
      exit 1
    fi
    # Bind-mount sources; Docker would otherwise create them as root-owned directories.
    mkdir -p .orbit-local/opencode .orbit-local/pi-agent
    echo "==> Worker tokens"
    ensure_token ORBIT_OPENCODE_WORKER_TOKEN opencode
    ensure_token ORBIT_PI_WORKER_TOKEN pi
    echo "==> Building and starting ${SERVICES[*]}"
    compose up -d --build --no-deps "${SERVICES[@]}"
    compose ps "${SERVICES[@]}"
    ;;
  down)
    compose rm --stop --force "${SERVICES[@]}"
    ;;
  logs)
    compose logs -f --tail=100 "${SERVICES[@]}"
    ;;
  *)
    echo "usage: $0 up|down|logs" >&2
    exit 2
    ;;
esac
