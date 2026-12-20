- A Docker worker profile can no longer save, import or bootstrap a CPU limit below
  `10m` (0.01 CPU), which Docker refuses as `--cpus`; the launcher fails such a launch
  with the reason, and `ORBIT_DISPATCH_CPUS` below `0.01` keeps the default. A profile on
  another target keeps the limit, and its Docker and Compose snippets leave it out with a
  note. **Upgrade:** a stored `docker` profile with a CPU limit below `10m` cannot be
  saved again, even for another change, until the limit is raised. See
  [worker profiles](docs/guide/worker-profiles.md).
