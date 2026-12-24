- The launcher reports worker status in namespaces where it may read Deployments by name
  but not list workloads, instead of leaving every worker at `starting`. See
  [Without permission to list](docs/development/kubernetes-launcher.md#without-permission-to-list).
- The per-launch worker Secret is immutable. The launcher never updated it.
- The launcher image builds for `linux/arm64` with native `kubectl` and Docker CLI
  binaries. Published images remain `linux/amd64`.
