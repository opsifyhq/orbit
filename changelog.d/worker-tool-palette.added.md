- Worker profiles can add pinned command-line tools from a catalog: `yq`, and, where the
  installer allows infrastructure tools, `kubectl`, `helm` and `tofu`
  (`GET /api/v1/worker-tools`, profile field `tools`, a picker under Permissions). The
  launcher copies them from the new `orbit-worker-tools` image into a read-only
  `/opt/orbit/bin` (an init container on Kubernetes, a shared volume on Docker); the
  worker stays non-root. Allow them with `launcher.tools.allowed` (`ORBIT_WORKER_TOOLS`,
  default `utility`); adding an infrastructure tool to a profile takes an Owner or Admin.
  Design: [ADR 0018](docs/decisions/0018-worker-tool-palette.md).
