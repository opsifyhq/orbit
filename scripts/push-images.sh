#!/usr/bin/env bash
# Push the images scripts/build-images.sh tagged for REGISTRY.
# Usage: REGISTRY=registry.example.com:5000 [TAG=<version>] ./scripts/push-images.sh
# TAG defaults to the chart appVersion, as in build-images.sh.
set -euo pipefail

REGISTRY="${REGISTRY:?set REGISTRY to the registry the images were built for, e.g. registry.example.com:5000}"
# Some environments have the registry trusted under a DNS name while the cluster pulls
# by IP. PUSH_REGISTRY lets you push through the trusted name; the repository path is
# identical.
PUSH_REGISTRY="${PUSH_REGISTRY:-${REGISTRY}}"

cd "$(dirname "$0")/.."

TAG="${TAG:-$(awk '/^appVersion:/ {gsub(/[",]/, "", $2); print $2; exit}' deploy/helm/orbit/Chart.yaml)}"
if [[ -z "${TAG}" ]]; then
  echo "ERROR: set TAG, or check appVersion in deploy/helm/orbit/Chart.yaml." >&2
  exit 1
fi

echo "==> Pushing ORBIT images via ${PUSH_REGISTRY} (cluster pulls ${REGISTRY})"
for component in api worker web worker-opencode worker-pi worker-claude launcher worker-tools; do
  source_image="${REGISTRY}/orbit-${component}:${TAG}"
  push_image="${PUSH_REGISTRY}/orbit-${component}:${TAG}"
  push_latest="${PUSH_REGISTRY}/orbit-${component}:latest"
  latest_source="${REGISTRY}/orbit-${component}:latest"

  if [ "${source_image}" != "${push_image}" ]; then
    docker tag "${source_image}" "${push_image}"
  fi
  docker tag "${source_image}" "${latest_source}"
  if [ "${latest_source}" != "${push_latest}" ]; then
    docker tag "${source_image}" "${push_latest}"
  fi

  docker push "${push_image}"
  docker push "${push_latest}"
done
echo "==> Images pushed."
