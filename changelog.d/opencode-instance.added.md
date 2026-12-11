- OpenCode can run as a long-running harness instance: with `ORBIT_WORKER_INSTANCES=true`
  a continuous runtime's runs become turns on one `opencode serve` process and session
  instead of one process per run. Tested against OpenCode 2.3.0 with a scripted model
  (#88). See [the runtime contract](docs/architecture/runtime-contract.md#opencode-instances).
