- The chart's `outbound.allowPrivate` and `outbound.allowedHosts` now hold in the API, the
  launcher and every worker, in each `outbound.mode`. A worker with
  `ORBIT_EXECUTION_DRIVER=docker` also hands the three `ORBIT_OUTBOUND_*` settings to the
  containers it starts.
  **Upgrade:** with `outbound.allowPrivate=false`, list the internal hosts that agents need
  (GitLab, Kubernetes, object storage) in `outbound.allowedHosts`. A worker setup that sets
  an `ORBIT_OUTBOUND_*` variable itself no longer starts: remove it there and set it on the
  launcher.
