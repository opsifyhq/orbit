- The web pods restart when the chart-created platform Secret changes, so a new
  `auth.dev.token` reaches the web proxy as it does the API.
- The fake services in `deploy/compose/compose.fakes.yaml` join the workers network, so
  `http://fakes:8080/...` resolves from the mock worker and launched workers, where the
  tool broker runs, not only from the API.
- `make compose-up` creates an empty `.orbit-auth-export.json` before Compose mounts it,
  instead of letting Docker create a root-owned directory there.
- `make k8s-up` also builds the worker tools and Claude Code worker images, which profiles
  that add tools or run Claude Code refer to.
- `scripts/smoke-k8s.sh` fails on an HTTP error status, a failing `/healthz` included.
- The chart README no longer documents the nonexistent `worker.schedulerEnabled`, and says
  that node placement settings need `launcher.enabled=false` and that ORBIT does not read
  the `vault.*` settings.
