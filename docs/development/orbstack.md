# OrbStack test environment

On a Mac with [OrbStack](https://orbstack.dev), three opt-in pieces sit next to the
Compose stack from [Run ORBIT locally](local.md):

- real harness workers;
- fake external services;
- ORBIT on OrbStack's built-in Kubernetes.

Everything runs in OrbStack's containers or its cluster. On the Mac you need OrbStack,
`jq`, and for Kubernetes `kubectl` and `helm`, besides the toolchains the repository
already needs. Each piece can be removed again with one command.

| Piece | Start | Stop | Use it for |
|---|---|---|---|
| Real harnesses | `make harnesses-up` | `make harnesses-down` | OpenCode and Pi runs, the tool broker, worker profiles |
| Fake services | `make fakes-up` | `make fakes-down` | Connections, broker tools, outputs, work sources without real accounts |
| Kubernetes | `make k8s-up` | `make k8s-down`, then `make k8s-stop` | The Helm chart, the launcher, Jobs mode, worker pods |

All three use `scripts/orbstack/compose.sh`, which runs `docker compose` with the files
the stack was started with:

- `deploy/compose/.env` and the repository's `.env`, whichever exist;
- a local, untracked `compose.override.yaml` next to `deploy/compose/compose.yaml`, when
  present.

The helpers start only their own services (`--no-deps`), so the database and the mock
worker are never recreated. `make fakes-up` and `make fakes-down` do recreate the API
container, because they change its environment.

## Real harnesses

`make harnesses-up` does three things:

1. It issues a worker token for each harness and stores both in
   `.orbit-local/worker-tokens.env`. That file is gitignored, has mode 600 and is never
   printed. A token the API no longer accepts is replaced, for example after
   `compose-reset`.
2. It builds `orbit-worker-opencode:dev` and `orbit-worker-pi:dev` natively for the
   Mac's architecture.
3. It starts both workers on the stack's workers network, where they reach the API but not
   the database, NATS or the launcher. Each claims only its own harness; the mock worker
   keeps the mock agents.

```bash
make harnesses-up
make harnesses-logs      # follow both workers
make harnesses-down      # remove both containers
```

Without any credentials, OpenCode falls back to its built-in free default model. That is
enough to test real runs and broker tool calls end to end, for example an OpenCode agent
listing issues through a GitHub connection on the [fake services](#fake-services). Pi has
no such default and fails with "No API key found" until it gets credentials.

To give the workers model credentials:

- **ORBIT-managed providers.** Add a provider on the **Model providers** page and
  pick it on the agent. This path has not yet been tried with these workers.
- **Harness-managed auth.** Put it in the gitignored `.orbit-local/` folder. The workers
  mount it read-only and copy it into the container at start, the same way the Helm
  chart's init containers do:

  ```bash
  opencode auth export > .orbit-local/opencode/auth-export.json
  cp -R ~/.pi/agent/. .orbit-local/pi-agent/
  make harnesses-down harnesses-up
  ```

Configuration lives in `deploy/compose/compose.harnesses.yaml`. The Dockerfiles pick the
amd64 or arm64 release of OpenCode, `gh` and `glab` from BuildKit's `TARGETARCH`. Every
binary is checksum-pinned per architecture in `versions.json`. `make harnesses-up` issues
the two worker tokens; `ORBIT_HARNESS_WORKER_CONCURRENCY` (default `2`) sets how many runs
each worker takes at once.

## Fake services

`make fakes-up` starts one [WireMock](https://wiremock.org) container that answers as
GitHub, GitLab, Telegram and X, and receives webhooks. It also recreates the API with
`ORBIT_TELEGRAM_API_BASE_URL` pointing at the fake, so Telegram outputs go there for any
bot token and chat ID. `make fakes-down` removes the fake and recreates the API without
that setting.

The fake joins both Compose networks, so the API, the workers and the containers the
launcher starts all reach it. Point a connection or output at it:

| Service | Base URL or target |
|---|---|
| GitHub connection (`baseUrl`) | `http://fakes:8080/github` |
| GitLab connection (`baseUrl`) | `http://fakes:8080/gitlab/api/v4` |
| X connection (`baseUrl`) | `http://fakes:8080/x/2` |
| Webhook output or connection | `http://fakes:8080/hook/<name>` |
| A receiver that fails | `http://fakes:8080/hook-fail/<name>` (always 503) |
| Telegram output | any bot token and chat ID |

Credentials can be any non-empty value. The Compose network uses private addresses, which
the default outbound policy allows, so no `ORBIT_OUTBOUND_ALLOWED_HOSTS` entry is needed.
**Test connection** works for GitHub, GitLab and webhooks.

On the Mac, OrbStack serves the fake at `http://fakes.orbit.orb.local:8080` without a
published port. To see what ORBIT sent:

```bash
make fakes-requests                      # method, path and status of every request
./scripts/orbstack/fakes.sh clear        # forget them
open http://fakes.orbit.orb.local:8080/__admin/requests   # full requests, bodies included
```

The fake records request paths and bodies. Use only fake credentials with it, because a
Telegram bot token is part of the request path.

The routes are JSON files in `deploy/compose/fakes/mappings/`, one per service. Each
answers with fixed sample data, echoes titles and bodies from the request, and returns a
JSON 404 for paths it does not know. To cover a new endpoint, add a mapping and run
`make fakes-up` again. What the fake does not cover:

- `git clone` (the worker's repository checkout);
- the `gh` and `glab` command-line tools.

## Kubernetes

`make k8s-up` runs these steps:

1. It starts OrbStack's cluster (`orb start k8s`), which turns on OrbStack's Kubernetes
   setting and adds the `orbstack` kube context.
2. It builds every image natively and tags it `orbit.local/<name>:dev`.
3. It installs the chart with `deploy/helm/orbit/values-orbstack.yaml` through
   `scripts/deploy.sh`.

Stopping OrbStack's cluster restarted OrbStack's Docker engine in testing, and starting it
may as well. Every running container restarts, including other projects. Containers are
not recreated and volumes are kept, but connections to them drop for a few seconds.

`make k8s-up` after a code change rebuilds the images under the same `dev` tag, then
restarts every Deployment in the namespace so the pods pick them up.

OrbStack's cluster runs the Mac's local Docker images directly, so nothing is pushed to a
registry. The `orbit.local` prefix only has to match the local tags. Worker pods that the
launcher starts get the same prefix through `ORBIT_IMAGE_PREFIX`.

```bash
make k8s-up              # SKIP_BUILD=1 ./scripts/orbstack/k8s.sh up reuses the images
make k8s-smoke           # scripts/smoke-k8s.sh against the cluster
make k8s-status          # pods, services and Jobs
make k8s-down            # uninstall and delete the orbit namespace (data included)
make k8s-stop            # stop OrbStack's cluster; `orb delete k8s` removes it entirely
```

OrbStack makes every Service reachable from the Mac by its cluster name, so there is no
ingress and no port forwarding:

- API: `http://orbit-api.orbit.svc.cluster.local:8080` (Swagger UI at `/docs`)
- Web: `http://orbit-web.orbit.svc.cluster.local`

These names are not `localhost`, so the browser does not treat the web app as a secure
context: clipboard and Web Crypto features may not work. Use the Compose stack for UI work.

The scripts only ever use the `orbstack` context. They cannot reach any other cluster;
deployments use an explicitly named context ([Deploy](deployment.md)). The design decision is
recorded in [ADR 0017](../decisions/0017-orbstack-test-environment.md).
