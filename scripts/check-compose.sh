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
    $s.api.environment.ORBIT_LAUNCHER_TARGET == "docker" and
    $s.launcher.environment.ORBIT_LAUNCHER_DOCKER_NETWORK == .networks.workers.name and
    .networks.workers.name == "orbit-check_workers"
  ' >/dev/null
# The overlays keep the same split: harness workers only on the workers network, and the
# fake services reachable from it (the broker in the worker calls them).
ORBIT_WORKER_TOKEN=placeholder ORBIT_OPENCODE_WORKER_TOKEN=placeholder ORBIT_PI_WORKER_TOKEN=placeholder \
  docker compose -p orbit-check -f deploy/compose/compose.yaml \
  -f deploy/compose/compose.harnesses.yaml -f deploy/compose/compose.fakes.yaml config --format json |
  jq -e '
    .services as $s |
    all($s[].ports[]?; .host_ip == "127.0.0.1") and
    all(["worker","worker-opencode","worker-pi"][]; ($s[.].networks | keys) == ["workers"]) and
    all([$s.db,$s.nats,$s.launcher][]; (.networks | has("workers") | not)) and
    ($s.fakes.networks | has("workers")) and
    ($s.api.networks | has("workers"))
  ' >/dev/null
docker compose -f deploy/compose/compose.dev.yaml config --format json |
  jq -e 'all(.services[].ports[]?; .host_ip == "127.0.0.1")' >/dev/null

fail() { echo "$*" >&2; exit 1; }
# A native API or worker reads .env too. Its reader stops at an unquoted space, also in a
# line that somebody uncomments later.
if grep -nE '^(# )?ORBIT_[A-Z0-9_]+=[^"# ]+ +[^# ]' .env.example; then
  fail "Quote these values in .env.example."
fi
# Compose sets these itself, with values that do not fit a native API.
if grep -nE '^ORBIT_(DATABASE_URL|EVENTS_DRIVER|NATS_URL|MASTER_KEY|API_INTERNAL_URL)=' .env.example; then
  fail "Comment these lines out in .env.example."
fi

# What .env.example offers for sign-in, the development user and the database reaches the
# API. A setting that is not set stays out of the container, so the API uses its default.
settings=$(mktemp)
trap 'rm -f "$settings"' EXIT
render() {
  ORBIT_WORKER_TOKEN=placeholder docker compose -p orbit-check "$@" -f deploy/compose/compose.yaml config --format json
}
names=$(grep -oE '^(# )?ORBIT_(AUTH|ALLOW_API|OIDC|DEV|DEFAULT_ORG|DB)_[A-Z0-9_]+=' .env.example | tr -d '# =')
sed 's/$/=from-env-file/' <<<"$names" > "$settings"
missing=$(render --env-file "$settings" | jq -r --arg names "$names" '
  .services.api.environment as $env | [$names | split("\n")[] | select($env[.] != "from-env-file")] | join(", ")')
[[ -z "$missing" ]] || fail "Compose does not pass these settings to the API: $missing"
# The outbound policy reaches everything that calls another server.
names=$(printf 'ORBIT_OUTBOUND_%s\n' MODE ALLOW_PRIVATE ALLOWED_HOSTS)
sed 's/$/=from-env-file/' <<<"$names" > "$settings"
missing=$(ORBIT_OPENCODE_WORKER_TOKEN=placeholder ORBIT_PI_WORKER_TOKEN=placeholder \
  render --env-file "$settings" -f deploy/compose/compose.harnesses.yaml | jq -r --arg names "$names" '
  .services as $s | [("api", "worker", "launcher", "worker-opencode", "worker-pi") as $service |
    ($names | split("\n")[]) | select($s[$service].environment[.] != "from-env-file") | $service + " " + .] | join(", ")')
[[ -z "$missing" ]] || fail "Compose does not pass on the outbound policy: $missing"
render --env-file .env.example | jq -e '
  .services as $s |
  $s.api.environment.ORBIT_DEV_USER_NAME == "ORBIT Developer" and
  $s.api.environment.ORBIT_OIDC_ISSUER == null and
  $s.web.environment.ORBIT_WEB_DEV_TOKEN == $s.api.environment.ORBIT_DEV_TOKEN and
  ($s.launcher.environment | has("ORBIT_OPENCODE_AUTH_EXPORT") or has("ORBIT_PI_AGENT_DIR") | not) and
  [$s.launcher.volumes[].target] == ["/var/run/docker.sock"]
' >/dev/null || fail "The stack rendered with .env.example is not as expected."
# Single sign-on needs a web app without the development token.
echo 'ORBIT_WEB_DEV_TOKEN=' > "$settings"
render --env-file "$settings" | jq -e '.services.web.environment.ORBIT_WEB_DEV_TOKEN == ""' >/dev/null ||
  fail "An empty ORBIT_WEB_DEV_TOKEN must stay empty."
