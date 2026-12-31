#!/usr/bin/env bash
# Deploy ORBIT to Kubernetes with Helm. Name every target: nothing defaults to a cluster,
# registry or host.
#
# Usage:
#   KUBE_CONTEXT=<context> REGISTRY=registry.example.com:5000 INGRESS_HOST=orbit.example.com \
#     ./scripts/deploy.sh
#       Development profile: values.yaml plus development overrides (throwaway clusters).
#   KUBE_CONTEXT=<context> VALUES=values-prod.yaml ./scripts/deploy.sh
#       Deploy the values file as written; no development overrides. REGISTRY and
#       INGRESS_HOST are optional here and override the file's registry and host.
#       Passing the chart's values.yaml explicitly still selects the dev profile.
#   --dry-run or --dry-run=client checks a local render without reading cluster Secrets.
#   Other arguments go to helm, e.g. `./scripts/deploy.sh --set mcp.enabled=true`.
#
# INGRESS_SCHEME (http or https, default http) is the scheme of the platform.corsOrigins and
# platform.publicBaseUrl derived from INGRESS_HOST; use https behind a TLS ingress.
# Fixed-worker tokens already in the Secret that this Helm release made are reused through a
# temporary values file, never on the command line. SECRET_NAME overrides that Secret's name
# (default: the chart's, <release>-secrets or <release>-orbit-secrets). A Secret of your own
# (secrets.existingSecret) is left alone: the workers read their token from it themselves.
set -euo pipefail

KUBE_CONTEXT="${KUBE_CONTEXT:?set KUBE_CONTEXT to the kube context of a cluster you are authorized to deploy to}"
NAMESPACE="${NAMESPACE:-orbit}"
RELEASE="${RELEASE:-orbit}"
# Empty VALUES (or the chart's own values.yaml, which `make deploy` passes) selects the
# throwaway local/dev profile. With an operator values file its settings win.
VALUES="${VALUES:-}"
DEFAULT_VALUES="deploy/helm/orbit/values.yaml"
VALUES_PATH="${VALUES:-$DEFAULT_VALUES}"
REGISTRY="${REGISTRY:-}"
INGRESS_HOST="${INGRESS_HOST:-}"
INGRESS_SCHEME="${INGRESS_SCHEME:-http}"
case "${INGRESS_SCHEME}" in
  http|https) ;;
  *) echo "ERROR: INGRESS_SCHEME must be http or https, not '${INGRESS_SCHEME}'." >&2; exit 1 ;;
esac

DEV_PROFILE=0
if [[ -z "${VALUES}" || "${VALUES#./}" == "${DEFAULT_VALUES}" ]]; then
  DEV_PROFILE=1
  : "${REGISTRY:?the development profile needs REGISTRY, the registry the cluster pulls ORBIT images from (e.g. registry.example.com:5000)}"
  : "${INGRESS_HOST:?the development profile needs INGRESS_HOST, the host name its ingress serves (e.g. orbit.example.com)}"
fi

# The chart names its Secret <fullname>-secrets; fullname is the release name when it
# contains the chart name, else <release>-orbit (truncated to 63 characters).
if [[ -z "${SECRET_NAME:-}" ]]; then
  fullname="${RELEASE}"
  if [[ "${RELEASE}" != *orbit* ]]; then fullname="${RELEASE}-orbit"; fi
  fullname="${fullname:0:63}"
  SECRET_NAME="${fullname%-}-secrets"
fi

cd "$(dirname "$0")/.."

# Published images are tagged with the chart appVersion, so that is the real default.
DEFAULT_TAG=$(awk '/^appVersion:/ {gsub(/[",]/, "", $2); print $2; exit}' deploy/helm/orbit/Chart.yaml)
if [[ -z "$DEFAULT_TAG" ]]; then
  echo "ERROR: cannot read appVersion from deploy/helm/orbit/Chart.yaml." >&2
  exit 1
fi
TAG="${TAG:-$DEFAULT_TAG}"

TOKEN_VALUES=""
cleanup() { if [[ -n "${TOKEN_VALUES}" ]]; then rm -f "${TOKEN_VALUES}"; fi; }
trap cleanup EXIT

# Keep the release and the Secret lookup on the same target. Pull previews out
# of the forwarded flags so a preceding option can never swallow a dry run.
PREVIEW=0
for arg in "$@"; do
  shift
  case "$arg" in
    --dry-run|--dry-run=client) PREVIEW=1 ;;
    --dry-run*|--debug*|--output-dir*|--post-renderer*|--validate*|--enable-dns*)
      echo "ERROR: unsupported Helm option. Use --dry-run=client for a local render." >&2
      exit 1 ;;
    --namespace*|--kube*|--create-namespace*)
      echo "ERROR: set KUBE_CONTEXT and NAMESPACE to select an existing target." >&2
      exit 1 ;;
    --*|-f*) set -- "$@" "$arg" ;;
    -*) echo "ERROR: use long Helm flags. Select the namespace with NAMESPACE." >&2; exit 1 ;;
    *) set -- "$@" "$arg" ;;
  esac
done

# Workers are launched from worker profiles through the launcher by default; the chart
# reuses the launcher token from the release Secret itself. The tokens below only supply
# optional fixed workers when the values enable them: the chart requires them on every
# render and cannot look them up.
read_token() {
  kubectl --context "${KUBE_CONTEXT}" -n "${NAMESPACE}" get secret "${SECRET_NAME}" \
    -o "jsonpath={.data.$1}" 2>/dev/null | base64 -d 2>/dev/null || true
}
WORKER_TOKEN=""
OP_TOKEN=""
PI_TOKEN=""
HELM_ARGS=(
  --namespace "${NAMESPACE}"
  -f "${VALUES_PATH}"
  --set api.tag="${TAG}"
  --set worker.tag="${TAG}"
  --set web.tag="${TAG}"
  --set launcher.tag="${TAG}"
  --set launcher.tools.tag="${TAG}"
  --set opencodeWorker.tag="${TAG}"
  --set piWorker.tag="${TAG}"
)

if (( DEV_PROFILE )); then
  # Throwaway local cluster only: dev auth behind the ingress and hostpath storage.
  # Never apply these on top of an operator-provided values file.
  HELM_ARGS+=(
    --set platform.environment=development
    --set auth.acknowledgeInsecureDev=true
    --set postgresql.storageClassName=hostpath
    --set nats.storageClassName=hostpath
  )
fi

if [[ -n "${REGISTRY}" ]]; then
  HELM_ARGS+=(--set imageRegistry="${REGISTRY}")
fi

if [[ -n "${INGRESS_HOST}" ]]; then
  HELM_ARGS+=(
    --set ingress.host="${INGRESS_HOST}"
    --set platform.corsOrigins="${INGRESS_SCHEME}://${INGRESS_HOST}"
    --set platform.publicBaseUrl="${INGRESS_SCHEME}://${INGRESS_HOST}"
  )
fi

if (( PREVIEW )); then
  # The rendered manifests can contain credentials. Validate without printing them.
  helm template "${RELEASE}" deploy/helm/orbit "${HELM_ARGS[@]}" "$@" >/dev/null
  echo "Local chart render passed. No cluster checks or deployment performed."
  exit 0
fi

# The label alone is no proof: a copy of a Secret that Helm made keeps it.
owner=$(kubectl --context "${KUBE_CONTEXT}" -n "${NAMESPACE}" get secret "${SECRET_NAME}" \
  -o 'jsonpath={.metadata.labels.app\.kubernetes\.io/managed-by}/{.metadata.annotations.meta\.helm\.sh/release-name}/{.metadata.annotations.meta\.helm\.sh/release-namespace}' \
  2>/dev/null || true)
if [[ "${owner}" == "Helm/${RELEASE}/${NAMESPACE}" ]]; then
  WORKER_TOKEN=$(read_token worker-token)
  OP_TOKEN=$(read_token opencode-worker-token)
  PI_TOKEN=$(read_token pi-worker-token)
fi

# Reuse scoped tokens from an existing release Secret. Passing a token does not enable a
# worker: worker.enabled / opencodeWorker.enabled / piWorker.enabled stay as in the values.
# They go in an owner-only values file after the operator's, so they never appear in the
# process list; the file is removed on exit.
yaml_string() { local q="'"; printf "'%s'" "${1//$q/$q$q}"; }
if [[ -n "${WORKER_TOKEN}${OP_TOKEN}${PI_TOKEN}" ]]; then
  TOKEN_VALUES=$(umask 077 && mktemp "${TMPDIR:-/tmp}/orbit-deploy-tokens.XXXXXX")
  {
    if [[ -n "${WORKER_TOKEN}" ]]; then printf 'worker:\n  token: %s\n' "$(yaml_string "${WORKER_TOKEN}")"; fi
    if [[ -n "${OP_TOKEN}" ]]; then printf 'opencodeWorker:\n  token: %s\n' "$(yaml_string "${OP_TOKEN}")"; fi
    if [[ -n "${PI_TOKEN}" ]]; then printf 'piWorker:\n  token: %s\n' "$(yaml_string "${PI_TOKEN}")"; fi
  } > "${TOKEN_VALUES}"
  HELM_ARGS+=(-f "${TOKEN_VALUES}")
fi

helm --kube-context "${KUBE_CONTEXT}" upgrade --install "${RELEASE}" deploy/helm/orbit \
  "${HELM_ARGS[@]}" \
  "$@"

echo
kubectl --context "${KUBE_CONTEXT}" -n "${NAMESPACE}" get pods,svc,ingress
echo
if [[ -n "${INGRESS_HOST}" ]]; then
  echo "Ingress: ${INGRESS_SCHEME}://${INGRESS_HOST}/  (configure DNS/hosts to the ingress address)"
else
  echo "Ingress: see ingress.host in the values / kubectl output above"
fi
