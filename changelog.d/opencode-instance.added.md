- OpenCode can run as a long-running harness instance: with `ORBIT_WORKER_INSTANCES=true`
  a continuous runtime's runs become turns on one `opencode serve` process and session
  instead of one process per run. Tested against OpenCode 2.3.0 with a scripted model
  (#88). See [the runtime contract](docs/architecture/runtime-contract.md#opencode-instances).
  **Upgrade:** a worker that already sets `ORBIT_WORKER_INSTANCES=true` now runs its
  OpenCode runtimes this way, without falling back to a process per run. The harness
  settings `extraArgs`, `standalone` and `debugLogs` are not used on an instance, and
  harness-managed providers have not been tested on one; unset the variable to keep
  the previous behaviour.
