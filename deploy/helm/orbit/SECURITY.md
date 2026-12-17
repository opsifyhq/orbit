# Workload identities and writable paths

Use a separate namespace for each trust boundary. Run with the namespace
profile and fixed workers where the platform has not qualified launch policy.
The chart does not set namespace security labels. Have the platform provide a
namespace with Restricted enforcement when testing that requirement.

| Component | Identity and writes | Resources |
|---|---|---|
| API | Application UID, read-only root, temporary files in /tmp | api.resources |
| Web | Application UID, read-only root, /tmp and a 256Mi Next.js cache volume | web.resources |
| MCP | Application UID, read-only root, no persistent writes | mcp.resources |
| Fixed mock worker | Application UID, read-only root, /tmp workspace | worker.resources |
| OpenCode and auth importer | Application UID, read-only root, writable temporary, local state and configuration volumes as mounted. Importer reads the selected export | opencodeWorker.resources for both |
| Pi and seed init | Application UID, read-only root, writable Pi home and worker scratch. The init container copies readable seed files as the runtime UID with private permissions | piWorker.resources for both |
| PostgreSQL | UID/GID 999 by default. Writable root for upstream initialization and runtime sockets, PVC for data | postgresql.resources |
| NATS | UID/GID 1000 by default. Writable root for the upstream image, PVC for JetStream | nats.resources |
| Optional launcher | Application UID, read-only root and /tmp. Only this dedicated account mounts an API token | launcher.resources |
| Generated Job or Deployment | Image non-root UID, writable root for harness-specific state, /tmp scratch, optional read-only inputs. No service account token | Set explicit requests and limits in every profile |
| Generated tools init | Image non-root UID, read-only root, writable shared tools volume mounted read-only by the worker | 10m/16Mi requested, 500m/128Mi limited |

Defaults use RuntimeDefault seccomp, non-root execution, all capabilities dropped
and no privilege escalation. The default application UID, GID and fsGroup are
10001. The volume driver must honor group ownership. Alternate IDs require
writable volume tests, especially for third-party images and imported credentials.
Do not enable privileged mode or grant a namespace role to fix volume ownership.
There are no chart-provided sidecars. Inspect any injected containers separately.

A registry pull Secret is for kubelet. A scoped ORBIT worker token authenticates
work requests. Neither authorizes calls to the Kubernetes API. A separately
leased operational credential may carry only the target permissions approved
for that task. Keep launcher access, the platform Secret and operator kubeconfig
out of workers. Use an unprivileged application ServiceAccount, including when
overriding its name.

Run `node --test scripts/helm/security.test.mjs` to check rendered containers.
Run `scripts/helm/restricted.py` via Python with the same package, context,
namespace and image flags as the repeat lifecycle case. The latter requires
namespaced exec, pod log and event access. It checks a fixed worker using
UID 12001, a custom account and a synthetic credential, plus web cache writes.
This checks effective pods and task output. A fixed-worker run cannot qualify
generated Jobs, arbitrary volume drivers or a distribution's admission defaults.
