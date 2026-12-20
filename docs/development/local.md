# Local Development

## Prerequisites
- Docker (Compose v2) and make
- Rust 1.100.1 (pinned via `rust-toolchain.toml`, installed automatically by rustup; MSRV 1.94). Docker images use `rust:1.100-bookworm`; bump both together
- Node.js >= 20 and pnpm 12 (the version is pinned by `packageManager` in the root
  `package.json`; `corepack enable` installs it)

## Fast path (everything in containers)

On macOS or Linux with Python 3.9+ and Docker Compose v2, run
`./scripts/start-local.py` from the repository root. Allow several minutes for
the first build. It creates missing `.env` and `.orbit-auth-export.json` files,
starts the infrastructure and API, requests a mock-only token through the worker
token API if missing, then starts the remaining services and waits for a successful
Research Assistant mock run. The empty auth export is enough for the mock worker.
No model key or GitHub login is needed. Follow the printed execution link.

Every invocation runs one new check. The installer preserves existing settings
and export contents. It appends a missing worker token to the ignored `.env`
with owner-only permissions. An exported token takes precedence for that shell.
Run one installation per checkout. A custom installation without the seeded
Research Assistant should use the manual commands below.

To check startup, restart and token reuse in a disposable copy with its own
ports and volumes, run `./scripts/test-local.sh` from a committed checkout.

| Service | URL / port | Notes |
|---|---|---|
| Web | http://localhost:3000 | Next.js + PWA; API proxied same-origin |
| API | http://localhost:8080/api/v1 · /docs · /readyz | OpenAPI + Swagger UI |
| PostgreSQL | `localhost:5432` (loopback only) | `orbit`/`orbit`, database `orbit` |
| NATS | `localhost:4222` | JetStream enabled (monitor port 8222 is not published) |
| worker | — | `ORBIT_WORKER_HARNESSES=mock` (mock harness only) |
| launcher | internal, port 8090 | Docker socket access; not published on the host |

The first `--build` takes a few minutes (Rust release build); later restarts are seconds.
Migrations and demo seeding are automatic. `localhost` is a secure context, so the web
UI (Web Crypto, clipboard, service worker) works over HTTP. All published ports bind to IPv4 loopback. For remote development, tunnel
the web port over SSH (for example `ssh -L 3000:127.0.0.1:3000 dev-host`).
Anyone with access to this development UI has owner privileges. Use authenticated
deployment with TLS for shared access.

The Compose worker and launcher-created Docker workers contact `http://api:8080`
over the project's dedicated workers network. Compose sets
`ORBIT_LAUNCHER_DOCKER_NETWORK` for the launcher. Rebuild the launcher and
recreate existing Docker workers when upgrading. Stop launched workers before
bringing the stack down so Docker can remove the network. Native launchers
without this setting keep the default Docker network. Run
`./scripts/check-compose.sh` to check the rendered defaults.

Common commands:

```bash
docker compose --env-file .env -f deploy/compose/compose.yaml restart api worker
docker compose --env-file .env -f deploy/compose/compose.yaml down        # keep data
docker compose --env-file .env -f deploy/compose/compose.yaml down -v     # reset DB/NATS volumes
docker compose --env-file .env -f deploy/compose/compose.yaml build api worker web
```

After `down -v` the issued worker token is gone. Remove only the obsolete
`ORBIT_WORKER_TOKEN` line from `.env`, unset any shell override and rerun the installer.

The Makefile targets `make compose-up`, `compose-down`, `compose-logs` and
`compose-reset` run the same commands with `--env-file .env`, and stop with a hint when
`.env` is missing.

## Fast iteration without rebuilding Rust images

Stop the full stack first (the dev infrastructure file uses the same ports; the dev file
needs no `--env-file` because it has no required variables), then use Compose for infrastructure and run the API/worker/web natively:

```bash
docker compose --env-file .env -f deploy/compose/compose.yaml down
docker compose -f deploy/compose/compose.dev.yaml up -d
cp .env.example .env
# .env uses db:5432 / nats:4222 for containers; for native set:
export ORBIT_DATABASE_URL=postgres://orbit:orbit@localhost:5432/orbit
export ORBIT_NATS_URL=nats://localhost:4222
export ORBIT_HTTP_ADDR=127.0.0.1:8080

cargo run -p orbit-api-server      # terminal 1

# terminal 2: issue a scoped worker token, then run the worker with it
TOKEN=$(curl -s -X POST -H "Authorization: Bearer orbit-dev-token" \
  -H 'content-type: application/json' \
  -d '{"name":"local-mock","harnesses":["mock"]}' \
  http://localhost:8080/api/v1/worker-tokens | jq -r .token)
ORBIT_API_URL=http://localhost:8080 ORBIT_WORKER_TOKEN="$TOKEN" \
  ORBIT_WORKER_HARNESSES=mock ORBIT_WORKER_TARGET=local \
  cargo run -p orbit-worker        # terminal 2
pnpm --filter @orbit/web dev       # terminal 3 (http://localhost:3000)
```

Workers no longer need `ORBIT_DATABASE_URL`, `ORBIT_NATS_URL` or `ORBIT_MASTER_KEY`.
For Compose set `ORBIT_WORKER_TOKEN` in `.env` (see `.env.example`). The optional
launcher runs with the Docker socket (its port is not published on the host; the API
reaches it over the Compose network) and exposes Launch/Stop/Logs in Workers:

```bash
docker compose --env-file .env -f deploy/compose/compose.yaml up -d launcher api
```

Worker profiles launched from the Compose stack default to the locally built `:dev`
images (`orbit-worker:dev`, `orbit-worker-opencode:dev`, `orbit-worker-pi:dev`) instead of
pulling published ones: the API defaults `ORBIT_IMAGE_TAG` to `dev`, and the launcher's
default `ORBIT_LAUNCHER_IMAGE_ALIASES` strips the published image prefix. Compose builds
`orbit-worker:dev`; build and tag the OpenCode or Pi worker image as `:dev` before
launching a profile for those harnesses. Set either variable in `.env` to launch other
images.

If your registry is reachable under both an IP and a DNS name, Docker treats them as
different image references. Set `ORBIT_LAUNCHER_IMAGE_ALIASES` (comma-separated
`from=to` pairs) so the launcher rewrites the image name before starting a container.

For Docker-launched OpenCode/Pi workers, set `ORBIT_OPENCODE_AUTH_HOST_PATH` or
`ORBIT_PI_AGENT_HOST_DIR` to the **host** path the Docker daemon should mount. The
launcher container cannot translate its own mount paths into sibling mounts.

The Next.js dev server proxies `/api/*` to `ORBIT_API_INTERNAL_URL` (default
`http://localhost:8080`).

## Real harnesses, fake services and Kubernetes on OrbStack

On a Mac with OrbStack, `make harnesses-up` runs OpenCode and Pi workers in containers next
to this stack, `make fakes-up` adds a fake GitHub, GitLab, Telegram, X and webhook service,
and `make k8s-up` installs ORBIT on OrbStack's built-in Kubernetes. See
[OrbStack test environment](orbstack.md).

## Docker container per execution (OpenCode)

For a stronger local isolation story, run the host dispatcher. Each OpenCode execution
starts a **new Docker container** running the worker in single-execution mode (own
workspace, broker, MCP bridge, heartbeat), then is removed.

```bash
# one-time: credentials + local image (arm64 on Apple Silicon, amd64 on Linux)
opencode auth export > .orbit-auth-export.json   # gitignored, contains secrets
make compose-build-opencode

# start the dispatcher (Postgres/NATS/API/web come from Compose)
make worker-docker
```

The mock Compose worker stays running; the host dispatcher claims only `opencode`
executions. Requires Docker socket/CLI access; treat it as a single-user/homelab mode.

## Host workers need their own token

`scripts/dev-worker-opencode.sh`, `dev-worker-pi.sh` and `dev-worker-docker.sh` do not set
`ORBIT_WORKER_TOKEN`, and the worker refuses to start without it. The worker also loads
`.env` from the repository root, which after the fast path holds the token for the
`mock` harness. Issue a token for the harness you run and export it before starting the
script (an exported variable wins over `.env`):

```bash
export ORBIT_WORKER_TOKEN=$(curl -sf -X POST http://localhost:8080/api/v1/worker-tokens \
  -H 'Authorization: Bearer orbit-dev-token' -H 'content-type: application/json' \
  -d '{"name":"local-opencode","harnesses":["opencode"]}' | jq -r .token)
```

Use `["pi"]` for the Pi worker.

## Host workers and work under a completion policy

A worker started on your machine inherits your home directory. When that holds a
`gh` or `glab` login, a `.netrc`, stored Git credentials or an SSH key, the worker
reports them and takes no work under a completion policy for that code host (#703).
The same holds for the operating system's keychain: on macOS a worker started from
your own shell reaches your login keychain, whether or not it holds a code-host
login, and is refused policy work for both code hosts. In each case
such runs stay queued, and the Workers page and the team's Readiness card say what
it found. This includes GitHub work that such a worker took before. Work without a
completion policy is not affected.

To run policy work locally, use the Compose or image workers, or start the host
worker with a home directory that holds none of those (`HOME=<empty directory>`,
which on macOS also has no keychain; a
harness that keeps its own login in the home directory then needs it there). A worker
with `ORBIT_WORKER_INSTANCES` takes no policy work either.

## OpenCode + GitHub locally

Keep the compose stack running (PostgreSQL, NATS, API, web, mock worker), then start a
host-side OpenCode worker. It uses the OpenCode CLI/auth installed on your machine and the
MCP bridge binary built from this repo:

```bash
./scripts/dev-worker-opencode.sh
# or: make worker-opencode
```

Then create a GitHub connection (PAT or public read-only) and an agent with harness
**OpenCode** and the GitHub connector. The mock worker stays responsible for mock agents;
the host worker claims only `opencode` executions.

## Pi locally

Run a host-side Pi worker the same way. It uses the Pi CLI and credentials installed on
your machine (`~/.pi/agent`) and claims only `pi` executions:

```bash
./scripts/dev-worker-pi.sh
# or: make worker-pi
```

## The MCP broker binary

Images, the Kubernetes launcher and the host scripts (`dev-worker-opencode.sh`,
`dev-worker-docker.sh`, `dev-worker-pi.sh`) run the tool broker as a subcommand of the
worker (`orbit-worker mcp-broker`); the scripts point `ORBIT_MCP_BROKER_BIN` at
`target/debug/orbit-worker`. There is no separate broker binary. If `ORBIT_MCP_BROKER_BIN`
ends in `orbit-worker` the worker appends `mcp-broker`; otherwise it runs the binary as
given. The default is `/usr/local/bin/orbit-worker`.

## Native dev loop (recommended for coding)

```bash
# infrastructure only
docker compose -f deploy/compose/compose.dev.yaml up -d
cp .env.example .env
export ORBIT_DATABASE_URL=postgres://orbit:orbit@localhost:5432/orbit
export ORBIT_NATS_URL=nats://localhost:4222

cargo run -p orbit-api-server   # terminal 1
cargo run -p orbit-worker       # terminal 2 (needs ORBIT_WORKER_TOKEN)
pnpm install && pnpm --filter @orbit/web dev   # terminal 3
```

The worker refuses to start without `ORBIT_WORKER_TOKEN`; issue one as in
[Fast iteration](#fast-iteration-without-rebuilding-rust-images).

Auth in dev: `ORBIT_AUTH_MODE=dev`, user `dev@orbit.local` with role `owner`.
Requests without an `Authorization` header are accepted by default
(`ORBIT_DEV_AUTH_ALLOW_ANONYMOUS`, default `true`); set it to `false` to require the dev token.

## Migrations

```bash
cargo install sqlx-cli --no-default-features --features postgres
export DATABASE_URL=postgres://orbit:orbit@localhost:5432/orbit
sqlx migrate add <name> --source crates/orbit-store/migrations
sqlx migrate run --source crates/orbit-store/migrations
sqlx migrate info --source crates/orbit-store/migrations
```

Migrations are embedded in the binaries and applied automatically at startup
(`ORBIT_DB_AUTO_MIGRATE`, default `true`).

## API client generation

```bash
pnpm api:generate            # after any API change
pnpm api:generate --check    # what CI runs for the TypeScript half
```

No running API or database is needed. The command prints the OpenAPI document from the
Rust code (`cargo run -p orbit-api --example openapi`), saves it as
`packages/api-client/openapi.json` and generates `packages/api-client/src/schema.d.ts`
from it. Both files are committed. CI fails when either is stale: a Rust test compares
`openapi.json` with the code (and the router with the document), and the web job
compares `schema.d.ts` with `openapi.json`.

`./scripts/dump-openapi.sh [file]` writes the same document through the `openapi_parity`
test; `ORBIT_OPENAPI_SPEC=<file> pnpm api:generate` generates from such a file.

## Useful commands

```bash
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                     # DB tests are skipped without the variable below
ORBIT_TEST_DATABASE_URL=postgres://orbit:orbit@localhost:5432/orbit cargo test --workspace
pnpm test                                  # web unit tests (pnpm --filter @orbit/web test)
pnpm typecheck
make helm-lint
docker compose --env-file .env -f deploy/compose/compose.yaml config   # validate the stack
```

[testing.md](testing.md) explains each test layer and the opt-in suites. Do not add
`-- --include-ignored` to `cargo test`: it also runs the tests that need NATS, a live
Kubernetes cluster or a real OpenCode/Pi install with model credentials.
