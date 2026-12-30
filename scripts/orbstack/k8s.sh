#!/usr/bin/env bash
# ORBIT on OrbStack's built-in Kubernetes.
#
#   scripts/orbstack/k8s.sh up       start the cluster, build images, install the chart
#   scripts/orbstack/k8s.sh smoke    run scripts/smoke-k8s.sh against it
#   scripts/orbstack/k8s.sh status   pods and services
#   scripts/orbstack/k8s.sh down     uninstall the release and delete its namespace
#   scripts/orbstack/k8s.sh stop     stop OrbStack's cluster (`orb stop k8s`)
#
# Everything is pinned to the `orbstack` kube context; the script refuses any other, so it
# can never touch another cluster or anything else in your kubeconfig.
# SKIP_BUILD=1 reuses the images already tagged orbit.local/<name>:dev.
# Note: `orb start k8s` and `orb stop k8s` restart OrbStack's Docker engine, so every running
# container (other projects too) restarts once. Volumes and containers are kept.
set -euo pipefail
cd "$(dirname "$0")/../.."

CONTEXT=orbstack
NAMESPACE=orbit
RELEASE=orbit
PREFIX=orbit.local
TAG=dev
API_URL="http://${RELEASE}-api.${NAMESPACE}.svc.cluster.local:8080"
WEB_URL="http://${RELEASE}-web.${NAMESPACE}.svc.cluster.local"
kc() { kubectl --context "$CONTEXT" "$@"; }
api() { curl -fsS -H "Authorization: Bearer ${ORBIT_API_TOKEN:-orbit-dev-token}" "$@"; }

# The chart seeds a "Platform worker (mock)" profile but launches nothing. Start it through
# the launcher once, so mock agents (and the smoke test) have a worker pod.
launch_mock_worker() {
  curl -fsS -o /dev/null --max-time 5 --retry 30 --retry-delay 2 --retry-all-errors "${API_URL}/readyz"
  local active profile
  active=$(api "${API_URL}/api/v1/worker-launches" \
    | jq '[.items[] | select(.status == "starting" or .status == "running")] | length')
  if [[ "$active" != "0" ]]; then
    echo "==> A worker launch is already active"
    return
  fi
  profile=$(api "${API_URL}/api/v1/worker-profiles" \
    | jq -r '[.items[] | select(.enabled)][0].id // empty')
  if [[ -z "$profile" ]]; then
    echo "WARNING: no enabled worker profile to launch; mock agents will stay queued." >&2
    return
  fi
  api -X POST "${API_URL}/api/v1/worker-profiles/${profile}/launch" >/dev/null
  echo "==> Launched a worker from profile ${profile}"
}

require_cluster() {
  command -v orb >/dev/null || { echo "ERROR: OrbStack's orb CLI is not installed." >&2; exit 1; }
  if ! kubectl config get-contexts -o name | grep -qx "$CONTEXT" || ! kc get nodes >/dev/null 2>&1; then
    echo "ERROR: OrbStack's Kubernetes is not running. Run: $0 up" >&2
    exit 1
  fi
}

build_images() {
  echo "==> Building images (native architecture, tag ${PREFIX}/<name>:${TAG})"
  # Every image the chart and the launcher reference: worker-tools for profiles that add
  # tools, worker-claude for Claude Code profiles.
  for component in api worker web launcher worker-tools; do
    docker build -f "deploy/docker/${component}.Dockerfile" -t "${PREFIX}/orbit-${component}:${TAG}" .
  done
  for component in worker-opencode worker-pi worker-claude; do
    docker build -f "deploy/docker/${component}.Dockerfile" \
      --build-arg "WORKER_BASE=${PREFIX}/orbit-worker:${TAG}" \
      -t "${PREFIX}/orbit-${component}:${TAG}" .
  done
}

case "${1:-up}" in
  up)
    if ! kc get nodes >/dev/null 2>&1; then
      echo "NOTE: starting OrbStack's Kubernetes restarts its Docker engine; all running containers restart once."
    fi
    echo "==> Starting OrbStack Kubernetes"
    orb start k8s
    for _ in $(seq 1 60); do
      kubectl config get-contexts -o name | grep -qx "$CONTEXT" && kc get nodes 2>/dev/null | grep -q . && break
      sleep 2
    done
    kc wait --for=condition=Ready node --all --timeout=180s
    if [[ "${SKIP_BUILD:-0}" != "1" ]]; then build_images; fi
    upgrade=0
    if helm --kube-context "$CONTEXT" -n "$NAMESPACE" status "$RELEASE" >/dev/null 2>&1; then upgrade=1; fi
    echo "==> Installing the chart"
    # This local cluster workflow owns its namespace. The shared helper never creates one.
    kc create namespace "$NAMESPACE" --dry-run=client -o yaml | kc apply -f -
    KUBE_CONTEXT="$CONTEXT" NAMESPACE="$NAMESPACE" RELEASE="$RELEASE" \
      VALUES=deploy/helm/orbit/values-orbstack.yaml REGISTRY="$PREFIX" TAG="$TAG" \
      ./scripts/deploy.sh --wait --timeout 5m
    if (( upgrade )) && [[ "${SKIP_BUILD:-0}" != "1" ]]; then
      # Rebuilt images keep the `dev` tag, so Helm sees no change: restart every Deployment
      # (launched workers included) to pick up the new images.
      echo "==> Restarting Deployments onto the rebuilt images"
      kc -n "$NAMESPACE" rollout restart deployment
      for deployment in $(kc -n "$NAMESPACE" get deployment -o name); do
        kc -n "$NAMESPACE" rollout status "$deployment" --timeout 3m
      done
    fi
    launch_mock_worker
    echo
    echo "API: ${API_URL}   (docs: ${API_URL}/docs)"
    echo "Web: ${WEB_URL}"
    echo "Smoke test: $0 smoke"
    ;;
  smoke)
    require_cluster
    # Right after an install the API pod may still be restarting while the database starts.
    curl -fsS -o /dev/null --max-time 5 --retry 30 --retry-delay 2 --retry-all-errors "${API_URL}/readyz" \
      || { echo "ERROR: ${API_URL} is not ready. Check: $0 status" >&2; exit 1; }
    API_URL="$API_URL" ./scripts/smoke-k8s.sh
    ;;
  status)
    require_cluster
    kc -n "$NAMESPACE" get pods,svc,jobs
    ;;
  down)
    require_cluster
    helm --kube-context "$CONTEXT" -n "$NAMESPACE" uninstall "$RELEASE" --wait || true
    # Also removes launcher-started worker pods/Jobs and the database volume claims.
    kc delete namespace "$NAMESPACE" --ignore-not-found --wait
    ;;
  stop)
    echo "NOTE: stopping OrbStack's Kubernetes restarts its Docker engine; all running containers restart once."
    orb stop k8s
    ;;
  *)
    echo "usage: $0 up|smoke|status|down|stop" >&2
    exit 2
    ;;
esac
