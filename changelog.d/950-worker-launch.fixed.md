- A worker launch no longer turns to Stopped when its status is read while the launcher is
  still creating the worker. The worker then ran on without a launch to stop it by. Stopping
  a launch at that moment now removes the worker too (#950).
- **Add a worker** and the seeded worker setup start from where the launcher can start
  workers, so on Compose that is Docker and no longer Kubernetes. The API reads it from
  `ORBIT_LAUNCHER_TARGET` and reports it as `launcherTarget` in `GET /api/v1/meta`. When a
  worker cannot start, the dialog says why in one sentence (#950).
- A stopped worker shows as offline at once, and no longer as live and started by hand for a
  minute. A team's readiness no longer counts it as a worker that can take the work (#950).
