- The OpenCode and Pi workers in `deploy/compose/compose.harnesses.yaml` join only the
  workers network, like the mock worker, instead of the network with PostgreSQL, NATS and
  the Docker-socket launcher.
- `scripts/deploy.sh` passes reused fixed-worker tokens in an owner-only temporary values
  file instead of on the `helm` command line, where any local user could read them in the
  process list, and leaves the launcher token to the chart's own lookup.
