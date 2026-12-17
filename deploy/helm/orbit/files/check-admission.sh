# The launcher runs only after real server-side allow and deny decisions.
set -eu
name=orbit-worker-00000000000000000000000000000000
probe() {
    # Never emit server output, even for an unexpected refusal.
    if reply=$(kubectl -n "$NAMESPACE" create --dry-run=server --validate=false --request-timeout=10s -f - 2>&1); then
        [ "$2" = allow ] && return 0
    elif [ "$2" != allow ]; then
        case "$reply" in
            *"denied request:"*"$2"*) return 0 ;;
        esac
    fi
    echo "Launcher prerequisite check failed: $1" >&2
    exit 1
}
job() {
    printf '{"apiVersion":"batch/v1","kind":"Job","metadata":{"name":"%s"},"spec":{"template":{"spec":{"restartPolicy":"Never","automountServiceAccountToken":%s,"securityContext":{"runAsNonRoot":true,"seccompProfile":{"type":"RuntimeDefault"}},"containers":[{"name":"probe","image":"%s","securityContext":{"allowPrivilegeEscalation":false,"capabilities":{"drop":["ALL"]}},"resources":{"requests":{"cpu":"10m","memory":"32Mi"},"limits":{"cpu":"100m","memory":"64Mi"}}}]}}}}\n' "$1" "$2" "$3"
}
job "$name" false "$PROBE_IMAGE" | probe job allow
job unrelated false "$PROBE_IMAGE" | probe name 'the launcher may only manage orbit-worker-<launch> workloads'
job "$name" false "${PROBE_IMAGE%@*}" | probe digest 'worker images must be pinned by digest'
job "$name" false "unapproved.invalid/probe@${PROBE_IMAGE##*@}" | probe mirror 'worker images must come from images.allowedPrefixes'
job "$name" true "$PROBE_IMAGE" | probe identity 'worker pods run as the default ServiceAccount without a mounted token'
printf '{"apiVersion":"v1","kind":"Secret","metadata":{"name":"%s-env"},"type":"Opaque"}\n' "$name" | probe secret allow
printf '{"apiVersion":"v1","kind":"Secret","metadata":{"name":"unrelated"},"type":"Opaque"}\n' | probe secret-name 'the launcher may only manage its per-launch orbit-worker-<launch>-env Secrets'
