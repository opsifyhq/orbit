- The worker profile editor checks values as you type, using the API's own rules: resource
  quantities (with presets and unit pickers, and requests not above limits), image names
  without a tag, tags, harness auth Secret names, and environment variable names. When the
  API still rejects a save, its message appears on the field instead of in a toast. The
  harness list comes from the harness registry, Kubernetes profiles can no longer pick the
  per-execution Docker driver, and OpenCode tool permissions are a table of allow, ask or
  deny per tool instead of raw JSON. See [Worker profiles](docs/guide/worker-profiles.md).
