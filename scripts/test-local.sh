#!/usr/bin/env bash
# Run in a disposable copy, leaving any developer stack and image tags alone.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
project=orbit-local-check-$$
git archive HEAD | tar -xf - -C "$tmp"
cp scripts/start-local.py "$tmp/scripts/"
cp .env.example "$tmp/"
cd "$tmp"
unset ORBIT_WORKER_TOKEN COMPOSE_FILE
export COMPOSE_PROJECT_NAME=$project
file=deploy/compose/compose.yaml
# Ask Docker for free loopback ports. Build with project-specific image tags.
sed -E "s/127.0.0.1:[0-9]+:/127.0.0.1::/g; s/image: orbit-([a-z]+):dev/image: $project-\\1:dev/g" "$file" > "$file.tmp"
mv "$file.tmp" "$file"
stack() { docker compose --env-file .env -f "$file" -p "$project" "$@"; }
cleanup() {
  ORBIT_WORKER_TOKEN=unused stack down -v --remove-orphans >/dev/null 2>&1 || true
  rm -rf "$tmp"
}
trap cleanup EXIT
./scripts/start-local.py
cp .env before
stack restart api worker
./scripts/start-local.py
cmp -s before .env
test "$(stack ps -q worker | wc -l)" -eq 1
test "$(stack exec -T db psql -U orbit -Atc "select count(*) from worker_tokens where name='local-mock'")" = 1
