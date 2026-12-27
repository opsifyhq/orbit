# Run ORBIT locally

This page has two parts. **Part 1** is for anyone who wants to try ORBIT: one command
starts everything in containers. **Part 2** is for contributors who change ORBIT's code
and need the build tools.

## Part 1: Run ORBIT on your machine

### What you need

- macOS or Linux
- Docker with Compose v2
- Python 3.9 or newer
- A checkout of the repository

You do not need Rust, Node.js, pnpm or make for this part. Docker builds the services.
You also need no model key and no GitHub account.

### Start it

From the repository root, run:

```bash
./scripts/start-local.py
```

Allow several minutes for the first run, because Docker compiles the Rust services. The
command does this:

1. It creates `.env` (from `.env.example`) if it is missing. It keeps an existing file as
   it is.
2. It builds the images and starts PostgreSQL, NATS and the API.
3. It asks the API for a worker token that is limited to the mock harness and adds it to
   `.env`, readable only by you. A token you exported in the shell is used instead.
4. It starts the web app, the worker and the launcher.
5. It starts one run of the seeded demo agent "Demo: Notes Keeper" and waits until that
   run asks for approval. Then it prints the address of the Approvals page and of the run.

Open the Approvals link. The demo agent read its notes and wants to add one. Choose
**Approve** or **Reject** and open the run to see how it ends. The request stays open for
15 minutes. [Try it with the demo](../guide/approvals.md#try-it-with-the-demo) explains
each step.

**The worker in this stack simulates runs.** It offers only the mock harness, which calls
no model. The demo agent follows a fixed script, and its notes are a list in the worker's
memory. The approval is the real one: the platform holds the write until you decide. To
have a real model do the work, continue with
[From the demo to a real run](../guide/first-real-run.md).

Run the command again at any time. Each time it checks the installation with one new demo
run that waits for approval. Up to three demo runs can wait at once. Run one installation
per checkout. If you removed the demo data or changed the stack so that "Demo: Notes
Keeper" is gone, the command stops and says so. Reset with `down -v` to get it back, or
[start the stack by hand](#start-the-stack-by-hand) without the demo run.

### What runs

| Service | Address | Notes |
|---|---|---|
| Web app | http://localhost:3000 | The API is reached through the same address |
| API | http://localhost:8080/api/v1 | API reference at `/docs`, readiness at `/readyz` |
| PostgreSQL | `localhost:5432` | User `orbit`, password `orbit`, database `orbit` |
| NATS | `localhost:4222` | JetStream enabled |
| Worker | none | Mock harness only (`ORBIT_WORKER_HARNESSES=mock`) |
| Launcher | not published | Starts further workers through the Docker socket |

All published ports listen on your own machine only (IPv4 loopback). Migrations and demo
data are applied automatically.

**This stack has no sign-in.** Anyone who can reach the web app is the owner. Keep it on
your own machine. To reach it from another machine, tunnel the web port over SSH (for
example `ssh -L 3000:127.0.0.1:3000 dev-host`). For shared use, install ORBIT with
sign-in and TLS; see [Deployment](deployment.md).

### Stop, restart and reset

```bash
docker compose --env-file .env -f deploy/compose/compose.yaml restart api worker
docker compose --env-file .env -f deploy/compose/compose.yaml down        # stop, keep data
docker compose --env-file .env -f deploy/compose/compose.yaml down -v     # stop and delete the database and NATS data
```

After `down -v` the worker token no longer exists. Remove the `ORBIT_WORKER_TOKEN` line
from `.env`, unset the variable in your shell if you exported it, and run
`./scripts/start-local.py` again.

Stop workers you launched from the **Workers** page before `down`, so Docker can remove
the network they use.

### If it does not start

The command says what went wrong. The common cases:

| Message | What to do |
|---|---|
| "API unavailable. Check database and API logs." | Look at the logs: `docker compose --env-file .env -f deploy/compose/compose.yaml logs api db` |
| "The demo agent "Demo: Notes Keeper" is missing. ..." | The database was not seeded, was seeded by an older release, or the demo data was removed. Reset with `down -v` and run the command again, or [start the stack by hand](#start-the-stack-by-hand) without the demo run. |
| "The demo run did not ask for approval. Check the worker and its token. ..." | The token in `.env` is stale, usually after a reset. Remove the `ORBIT_WORKER_TOKEN` line and run the command again. |
| "The demo agent is at its limit: ..." | Three demo runs wait already, or the agent started 60 runs this hour. Decide the waiting ones on the Approvals page, then run the command again. |
| "Expected a regular file at .env. Move it aside and retry." | `.env` is a link or a folder. Move it away. |

### Next steps

In this order:

1. [Your first hour](../guide/first-hour.md): an agent of your own on the simulated worker.
2. [From the demo to a real run](../guide/first-real-run.md): a real model and a real
   harness.
3. [From an issue to a pull request or merge request](../guide/issue-to-change.md): one
   labelled issue becomes a reviewed change.

[Concepts](../guide/concepts.md) shows the parts of ORBIT and how one run flows. When
something does not work, open [Troubleshooting](../guide/troubleshooting.md).

## Part 2: For contributors

Everything below is for people who change ORBIT's code. To use ORBIT, Part 1 is enough.

### Toolchain

- Docker (Compose v2), make and jq
- Rust 1.100.1 (pinned via `rust-toolchain.toml`, installed automatically by rustup; MSRV 1.94). Docker images use `rust:1.100-bookworm`; bump both together
- Node.js 22.18 or newer and pnpm 12 (the version is pinned by `packageManager` in the root
  `package.json`; `corepack enable` installs it. Node 25 and newer have no corepack: use
  `npm install -g pnpm@12`)

### The Compose stack in detail

To check startup, restart and token reuse in a disposable copy with its own
ports and volumes, run `./scripts/test-local.sh` from a committed checkout.

The first `--build` takes a few minutes (Rust release build); later restarts are seconds.
`localhost` is a secure context, so the web UI (Web Crypto, clipboard, service worker)
works over HTTP. The NATS monitor port 8222 is not published. The launcher listens on
port 8090 inside the Compose network only.

The Compose worker and launcher-created Docker workers contact `http://api:8080`
over the project's dedicated workers network. Compose sets
`ORBIT_LAUNCHER_DOCKER_NETWORK` for the launcher. Rebuild the launcher and
recreate existing Docker workers when upgrading. Stop launched workers before
bringing the stack down so Docker can remove the network. Native launchers
without this setting keep the default Docker network. Run
`./scripts/check-compose.sh` to check the rendered defaults.

#### Start the stack by hand

Compose loads the file only when `ORBIT_WORKER_TOKEN` has a value, and the API issues that
token. `./scripts/start-local.py` solves this in four steps; do the same when you start a
changed stack yourself:

1. Set `ORBIT_WORKER_TOKEN` to a placeholder for this one command, build the images and start
   only `db`, `nats` and `api`.
2. Wait until http://localhost:8080/readyz answers.
3. Issue a worker token, as in terminal 2
   [below](#fast-iteration-without-rebuilding-rust-images), and add it to `.env` as the line
   `ORBIT_WORKER_TOKEN=<token>`.
4. Start all services.

#### Rebuild after a code change


```bash
docker compose --env-file .env -f deploy/compose/compose.yaml build api worker web
```

The Makefile targets `make compose-up`, `compose-down`, `compose-logs` and
`compose-reset` run the same commands with `--env-file .env`, and stop with a hint when
`.env` is missing.

### Fast iteration without rebuilding Rust images

This runs PostgreSQL and NATS in containers, and the API, a worker and the web app
natively. The stack of Part 1 uses the same ports. If it is running, stop it first:

```bash
docker compose --env-file .env -f deploy/compose/compose.yaml down
```

Then start the infrastructure and the three programs, from the root of the repository:

```bash
docker compose -f deploy/compose/compose.dev.yaml up -d
[ -f .env ] || cp .env.example .env   # an existing .env holds your token and keys: keep it
# Native programs read .env too. If yours has ORBIT_DATABASE_URL, ORBIT_NATS_URL or
# ORBIT_EVENTS_DRIVER lines from an older release, remove them: they fit the containers only.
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
pnpm install && pnpm --filter @orbit/web dev   # terminal 3 (http://localhost:3000)
```

Workers need no database, NATS or master key setting.
For Compose set `ORBIT_WORKER_TOKEN` in `.env` (see `.env.example`). The optional
launcher runs with the Docker socket (its port is not published on the host; the API
reaches it over the Compose network) and exposes Launch/Stop/Logs in Workers:

```bash
docker compose --env-file .env -f deploy/compose/compose.yaml up -d launcher api
```

Worker profiles launched from the Compose stack default to the locally built `:dev`
images (`orbit-worker:dev`, `orbit-worker-opencode:dev`, `orbit-worker-pi:dev`,
`orbit-worker-claude:dev`) instead of pulling published ones: the API defaults `ORBIT_IMAGE_TAG` to `dev`, and the launcher's
default `ORBIT_LAUNCHER_IMAGE_ALIASES` strips the published image prefix. Compose builds
`orbit-worker:dev`; build and tag the OpenCode, Pi or Claude Code worker image as `:dev` before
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

Auth in dev: `ORBIT_AUTH_MODE=dev`, user `dev@orbit.local` with role `owner`.
Requests without an `Authorization` header are accepted by default
(`ORBIT_DEV_AUTH_ALLOW_ANONYMOUS`, default `true`); set it to `false` to require the dev token.

### Real harnesses, fake services and Kubernetes on OrbStack

On a Mac with OrbStack, `make harnesses-up` runs OpenCode and Pi workers in containers next
to this stack, `make fakes-up` adds a fake GitHub, GitLab, Telegram, X and webhook service,
and `make k8s-up` installs ORBIT on OrbStack's built-in Kubernetes. See
[OrbStack test environment](orbstack.md).

### Docker container per execution (OpenCode)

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

### Host workers need their own token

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

### Host workers and work under a completion policy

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

### OpenCode + GitHub locally

Keep the compose stack running (PostgreSQL, NATS, API, web, mock worker), then start a
host-side OpenCode worker. It uses the OpenCode CLI/auth installed on your machine and the
MCP bridge binary built from this repo:

```bash
./scripts/dev-worker-opencode.sh
# or: make worker-opencode
```

Then create a GitHub connection (PAT or public read-only) and an agent with the GitHub
connector, and choose the **OpenCode** harness when you start a run. The mock worker stays responsible for mock agents;
the host worker claims only `opencode` executions.

### Pi locally

Run a host-side Pi worker the same way. It uses the Pi CLI and credentials installed on
your machine (`~/.pi/agent`) and claims only `pi` executions:

```bash
./scripts/dev-worker-pi.sh
# or: make worker-pi
```

### The MCP broker binary

Images, the Kubernetes launcher and the host scripts (`dev-worker-opencode.sh`,
`dev-worker-docker.sh`, `dev-worker-pi.sh`) run the tool broker as a subcommand of the
worker (`orbit-worker mcp-broker`); the scripts point `ORBIT_MCP_BROKER_BIN` at
`target/debug/orbit-worker`. There is no separate broker binary. If `ORBIT_MCP_BROKER_BIN`
ends in `orbit-worker` the worker appends `mcp-broker`; otherwise it runs the binary as
given. The default is `/usr/local/bin/orbit-worker`.

### Migrations

```bash
cargo install sqlx-cli --no-default-features --features postgres
export DATABASE_URL=postgres://orbit:orbit@localhost:5432/orbit
sqlx migrate add <name> --source crates/orbit-store/migrations
sqlx migrate run --source crates/orbit-store/migrations
sqlx migrate info --source crates/orbit-store/migrations
```

Migrations are embedded in the binaries and applied automatically at startup
(`ORBIT_DB_AUTO_MIGRATE`, default `true`).

### API client generation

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

### Useful commands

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
