#!/usr/bin/env bash
# Run `docker compose` for the local stack the same way however it was started.
#
# Picks up, when present: deploy/compose/.env (Compose's own default when run from that
# folder), the repository's .env (docs/development/local.md), deploy/compose/compose.override.yaml
# (host-specific overrides) and .orbit-local/worker-tokens.env (written by harnesses.sh).
# OVERLAYS="harnesses fakes" adds deploy/compose/compose.<name>.yaml.
#
# Usage: OVERLAYS="fakes" scripts/orbstack/compose.sh up -d --no-deps fakes api
set -euo pipefail
cd "$(dirname "$0")/../.."

args=()
for env_file in deploy/compose/.env .env .orbit-local/worker-tokens.env; do
  if [[ -f "$env_file" ]]; then args+=(--env-file "$env_file"); fi
done
args+=(-f deploy/compose/compose.yaml)
if [[ -f deploy/compose/compose.override.yaml ]]; then
  args+=(-f deploy/compose/compose.override.yaml)
fi
for overlay in ${OVERLAYS:-}; do
  args+=(-f "deploy/compose/compose.${overlay}.yaml")
done

# The base file refuses to load without ORBIT_WORKER_TOKEN (the mock worker's token).
# These helpers never start that worker, so a placeholder only lets the file parse.
if [[ -z "${ORBIT_WORKER_TOKEN:-}" ]] \
  && ! grep -qs '^ORBIT_WORKER_TOKEN=.' deploy/compose/.env .env; then
  export ORBIT_WORKER_TOKEN=not-used-by-this-command
fi

exec docker compose "${args[@]}" "$@"
