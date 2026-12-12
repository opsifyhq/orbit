#!/usr/bin/env bash
# Check the rendered project, including Compose's project-name interpolation.
set -euo pipefail
cd "$(dirname "$0")/.."
ORBIT_WORKER_TOKEN=placeholder docker compose -p orbit-check -f deploy/compose/compose.yaml config --format json |
  jq -e '
    .services as $s |
    all($s[].ports[]?; .host_ip == "127.0.0.1") and
    all(["web","api"][]; ($s[.].ports | length) == 1) and
    ($s.worker.networks | keys) == ["workers"] and
    ($s.api.networks | has("workers")) and
    all([$s.db,$s.nats,$s.launcher][]; (.networks | has("workers") | not)) and
    $s.worker.environment.ORBIT_API_URL == "http://api:8080" and
    $s.api.environment.ORBIT_WORKER_API_URL == $s.worker.environment.ORBIT_API_URL and
    $s.launcher.environment.ORBIT_LAUNCHER_DOCKER_NETWORK == .networks.workers.name and
    .networks.workers.name == "orbit-check_workers"
  ' >/dev/null
docker compose -f deploy/compose/compose.dev.yaml config --format json |
  jq -e 'all(.services[].ports[]?; .host_ip == "127.0.0.1")' >/dev/null
