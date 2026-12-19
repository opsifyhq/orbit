- A worker profile can no longer set the variables the worker launcher sets for its
  workers, such as `ORBIT_API_URL`, `ORBIT_WORKER_TOKEN` and `ORBIT_WORKER_ID`. On
  Kubernetes a profile value used to replace the launcher's, so a profile could send a
  launched worker and its token to another host. The API refuses these names when a
  profile is saved, the launcher refuses them at launch, and in a worker pod the
  launcher's entries now follow the profile's. **Upgrade:** a stored profile that sets
  one of these names (also `HOME` or `ORBIT_WORKSPACE_ROOT`) fails to launch until the
  variable is removed from it.
