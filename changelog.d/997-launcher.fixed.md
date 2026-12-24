- A Kubernetes worker whose setup delivers extra tools is no longer reported as stopped
  while it runs. The finished step that copies the tools was read as the end of the
  worker (#997).
- Stopping a worker says so when its container or Deployment could not be removed, instead
  of reporting it as stopped while it runs on (#997).
- A launcher that cannot reach Docker or start `kubectl` for a moment no longer ends
  healthy workers. They stay live with the read error until the next check (#997).
- The logs of a Docker worker include what it wrote to stderr, so a worker that failed to
  start shows why (#997).
- `ORBIT_LAUNCHER_DOCKER_RETENTION` counts from the end of a single-execution container. A
  run longer than the retention lost its logs and its out-of-memory reason at the next
  launch (#997).
- The launcher and the MCP server finish their open requests and stop on SIGTERM instead of
  being killed after the grace period (#997).
