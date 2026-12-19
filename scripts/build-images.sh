#!/usr/bin/env bash
# Build ORBIT images for the cluster architecture (linux/amd64).
# Usage: REGISTRY=registry.example.com:5000 [TAG=<version>] ./scripts/build-images.sh
# TAG defaults to the chart appVersion, which the chart and scripts/deploy.sh use too.
set -euo pipefail

REGISTRY="${REGISTRY:?set REGISTRY to the registry (and repository prefix) to tag the images for, e.g. registry.example.com:5000}"
PLATFORM="${PLATFORM:-linux/amd64}"

cd "$(dirname "$0")/.."

TAG="${TAG:-$(awk '/^appVersion:/ {gsub(/[",]/, "", $2); print $2; exit}' deploy/helm/orbit/Chart.yaml)}"
if [[ -z "${TAG}" ]]; then
  echo "ERROR: set TAG, or check appVersion in deploy/helm/orbit/Chart.yaml." >&2
  exit 1
fi

echo "==> Building ORBIT images for ${PLATFORM}, registry ${REGISTRY}, tag ${TAG}"

for component in api worker web launcher worker-tools; do
  dockerfile="deploy/docker/${component}.Dockerfile"
  image="${REGISTRY}/orbit-${component}:${TAG}"
  echo "--- ${component} -> ${image}"
  docker build --platform "${PLATFORM}" -f "${dockerfile}" -t "${image}" .
  docker tag "${image}" "${REGISTRY}/orbit-${component}:latest"
done

# Harness-specific worker images (depend on the base worker image).
for component in worker-opencode worker-pi worker-claude; do
  dockerfile="deploy/docker/${component}.Dockerfile"
  image="${REGISTRY}/orbit-${component}:${TAG}"
  echo "--- ${component} -> ${image}"
  docker build --platform "${PLATFORM}" -f "${dockerfile}"     --build-arg "WORKER_BASE=${REGISTRY}/orbit-worker:${TAG}"     -t "${image}" .
  docker tag "${image}" "${REGISTRY}/orbit-${component}:latest"
done

echo "==> Done. Push with: REGISTRY=${REGISTRY} TAG=${TAG} ./scripts/push-images.sh"
