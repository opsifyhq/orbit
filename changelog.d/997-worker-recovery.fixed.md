- After an upgrade, workers that follow the platform version finish their runs before they
  are replaced. Their token was revoked first, so work in progress was lost and later ended
  as `worker_lost`. A worker that waits takes no new runs, so new work of that setup starts
  when its last run has ended (#997).
  **Upgrade:** the release you upgrade from still replaces workers the old way while its
  API pods run. Let running work finish before you start this upgrade; later upgrades do
  not need it.
- A cancelled run whose worker is lost, restarted or stops reporting ends as cancelled
  instead of failed, so assigned work and team queues do not start it again (#997).
- Running work survives a restart of the API or an outage of the database longer than 90
  seconds. ORBIT gives the workers 90 seconds to report again before it ends their runs as
  `worker_lost` (#997).
- A worker that restarts within seconds of taking a run ends that run as `worker_lost` at
  once. It stayed "running" until its timeout (#997).
- The memory of a run is kept when the answer to the worker's final report is lost. The
  repeated report was refused as if the run had another result, or, for a worker started for
  one run, its token no longer worked. That token is now revoked three minutes after the run
  ended (#997).
