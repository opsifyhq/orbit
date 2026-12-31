# Testing

This page explains how ORBIT is tested, how to run each layer and which checks CI
enforces. A change is ready when the layers it touches pass locally and the CI gates at
the end of this page would pass.

## Portability and evidence

| Scope | Requirements | What a pass establishes |
|---|---|---|
| Default tests | Installed dependencies, temporary files and loopback fixtures | Deterministic behavior without developer services |
| Integration | Disposable PostgreSQL, JetStream or pinned CLIs with scripted providers as specified below | Behavior against those dependencies |
| Live | Explicit selection, authorized target and scoped credentials | Observations for the tested revision and configuration |
| Qualification | Authorized site, exact artifacts and independently observed controls | Only the deployment conditions actually exercised |

CI builds dependencies first, runs the database suite with PostgreSQL, then
repeats the Rust workspace tests offline with no database configured. The
second pass and web unit tests run in fresh Linux network namespaces with only
loopback enabled, temporary home directories and an explicit environment.
Cargo and Rust toolchain caches remain available. Database-backed cases can
return early in the second pass. Only the PostgreSQL run counts for those cases.
This checks for service dependencies during tests. Installation, builds and
the separately provisioned integration jobs have different requirements.

For a regression, assert the expected outcome independently of the process exit
code. Use synthetic values and reserved example domains in fixtures. Never
publish hostnames, file paths, raw logs or identifiers from private deployments.

## Test layers

| Layer | Command | What it covers |
|---|---|---|
| Rust unit tests | `cargo test --workspace` | Domain rules, autonomy and tool-policy matrices, state transitions, security helpers, launcher status mapping, worker git and skill handling, OIDC and licence logic |
| Harness contracts | `cargo test -p orbit-harness` | Every registered adapter that is not planned passes the shared contract suite (`crates/orbit-harness/tests/contracts.rs`): descriptor, default settings and health check; it runs and cancels the mock only. `process_supervision.rs` runs every other adapter against shell-script stubs: a failed program, cancel, timeout and process-group cleanup, and for OpenCode and Pi more outcomes and symlink-safe workspace writes (Unix only) |
| Store | `ORBIT_TEST_DATABASE_URL=… cargo test -p orbit-store` | CRUD, organization scoping, optimistic version conflicts, execution claim compare-and-set, OIDC identity linking (`crates/orbit-store/tests/`) |
| API | `ORBIT_TEST_DATABASE_URL=… cargo test -p orbit-api` | Router with `tower::ServiceExt::oneshot`: authentication, error envelope, pagination, agent lifecycle, executions, SSE replay, access isolation, portable export and import (`crates/orbit-api/tests/`) |
| OpenAPI drift | part of `cargo test -p orbit-api` | See "OpenAPI drift gates" below |
| Documentation consistency | `pnpm docs:check` | See "Documentation consistency" below; needs only Node |
| Web unit tests | `pnpm --filter @orbit/web test` (or `pnpm test`) | Pure helpers in `apps/web/lib/*.test.ts`, run with `node --test` |
| Web types and build | `pnpm --filter @orbit/web typecheck`, `pnpm --filter @orbit/web build` | Type-safe API use on every page and build-time correctness |
| Helm | `helm lint deploy/helm/orbit`, `helm template …`, `make helm-lint` | Chart validity, required values, probes, external PostgreSQL and NATS |
| Smoke test | `API_URL=http://localhost:8080 ./scripts/smoke-k8s.sh` (or `make smoke-k8s`) | A running stack: health, create an agent, run it, stream events, terminal status. Works against Compose, a port-forward or the ingress; `make k8s-smoke` runs it on OrbStack's Kubernetes ([OrbStack test environment](orbstack.md)) |
| Integrations without accounts | `make fakes-up`, then `make fakes-requests` | Connection probes, broker tool calls and output deliveries against a fake GitHub, GitLab, Telegram, X and webhook service ([OrbStack test environment](orbstack.md)) |
| UI acceptance | [ui-test-plan.md](ui-test-plan.md) | Manual flows for every screen |

## Database-backed tests

The store and API integration tests need PostgreSQL. They are skipped, not failed, when
`ORBIT_TEST_DATABASE_URL` is unset, so plain `cargo test` works without infrastructure and
can give a false sense of coverage. Run them with a database:

```bash
docker compose -f deploy/compose/compose.dev.yaml up -d db
ORBIT_TEST_DATABASE_URL=postgres://orbit:orbit@localhost:5432/orbit cargo test --workspace
# or: make test-db
```

The API tests apply the migrations themselves and create a fresh organization per test,
so they can share the development database. CI runs the same command against a PostgreSQL 17
service.

### The API suite by area

`crates/orbit-api/tests/api_integration.rs` is one test binary. Its tests are grouped
in modules under `crates/orbit-api/tests/api_integration/`, so one area runs alone
and a new test has an obvious home:

| Area | File | Command |
|---|---|---|
| Team queues, work sources and claims, completion policies, delivery results, issue synchronisation, recovery holds | `api_integration/queue_delivery.rs` | `cargo test -p orbit-api --test api_integration queue_delivery::` |
| Worker API, profiles and launches, runtimes, approvals with their proposals and reviews | `api_integration/worker_approvals.rs` | `cargo test -p orbit-api --test api_integration worker_approvals::` |
| Providers, connections, skills, visibility, roles, tokens, settings, environment mappings | `api_integration/catalog_permissions.rs` | `cargo test -p orbit-api --test api_integration catalog_permissions::` |
| Teams: validation, runs and their steps, schedules, A2A team tasks, workflows | `api_integration/teams_workflows.rs` | `cargo test -p orbit-api --test api_integration teams_workflows::` |
| Agents and executions: CRUD and versions, starting and rerunning, idempotency, concurrency, placement, harness selection, schedule occurrences | `api_integration/agents_executions.rs` | `cargo test -p orbit-api --test api_integration agents_executions::` |
| The HTTP surface: public routes, authentication, docs, error envelope, paging, request ids, audit log | `api_integration/http_surface.rs` | `cargo test -p orbit-api --test api_integration http_surface::` |
| Licence phases, premium features and the limits on agents, workers and executions | `api_integration/licence_limits.rs` | `cargo test -p orbit-api --test api_integration licence_limits::` |
| Output delivery | `api_integration/output_delivery.rs` | `cargo test -p orbit-api --test api_integration output_delivery::` |
| The metrics endpoint | `api_integration/metrics.rs` | `cargo test -p orbit-api --test api_integration metrics::` |
| Owned responsibilities: versions, what the owner may do for each occurrence, the work an occurrence is admitted as, pause and retire | `api_integration/responsibilities.rs` | `cargo test -p orbit-api --test api_integration responsibilities::` |
| Work runs: work that is admitted, started, tried again, cancelled and completed, for an agent and for a team | `api_integration/work_runs.rs` | `cargo test -p orbit-api --test api_integration work_runs::` |
| What a response says the caller may do, next to what the routes answer | `api_integration/caller_answers.rs` | `cargo test -p orbit-api --test api_integration caller_answers::` |
| Typed artifacts: storing, handing on, expiry and the acceptance of a report | `api_integration/artifacts.rs` | `cargo test -p orbit-api --test api_integration artifacts::` |
| Agent memory | `api_integration/memory.rs` | `cargo test -p orbit-api --test api_integration memory::` |
| The guided composer and self-learning | `api_integration/composer_self_learning.rs` | `cargo test -p orbit-api --test api_integration composer_self_learning::` |
| Auto mode: its settings, the worker's decision call and its status page | `api_integration/auto_mode.rs` | `cargo test -p orbit-api --test api_integration auto_mode::` |
| Demo data: what is seeded and what its removal takes away | `api_integration/demo_data.rs` | `cargo test -p orbit-api --test api_integration demo_data::` |
| A2A protocol versions and streams | `api_integration/a2a_versions.rs` | `cargo test -p orbit-api --test api_integration a2a_versions::` |
| Intake over the worker API, and the review of incidents | `api_integration/worker_intake.rs` | `cargo test -p orbit-api --test api_integration worker_intake::` |

All run with `ORBIT_TEST_DATABASE_URL=… cargo test -p orbit-api --test
api_integration`, and with the workspace command above. None is ignored, and
`api_integration.rs` itself holds no test: it declares the modules and the imports
they share. A test keeps its name; the module is a prefix, so a filter by name (`…
api_integration delivery_result`) works as before. A new area gets a module, not a
test binary of its own.

- **A delivery regression** goes into `queue_delivery.rs`, next to the test of the
  same code host: GitHub cases are named `github_…`, GitLab ones `gitlab_…`, and a
  case that runs on both is one function called by two tests.
- **Fixtures** are in `api_integration/fixtures/`, one file per thing a test stands
  on, and reach every module through `use super::*`:

  | File | What it holds |
  |---|---|
  | `app.rs` | The app and its state (`test_app`, `test_app_allowing_loopback`, `test_app_with_license`), and the locks for settings and counts that span the installation |
  | `http.rs` | Requests against the router and their tokens (`send`, `auth_get`, `token_for`, `token_with_scopes`) |
  | `postgres.rs` | Rows read or written directly (`raw_pool`, `new_execution`, `seed_execution`, sharing and roles) |
  | `github.rs` | A controlled GitHub (`github_outcome_fixture`, `private_github_connection`) |
  | `gitlab.rs` | A controlled GitLab (`GitlabIntentFixture`) |
  | `oidc.rs` | A local identity provider for OIDC logins (`use_oidc`, `oidc_token`) |
  | `work.rs` | Agents, providers, teams, queue items and workers created through the API (`make_team`, `start_queue_run`, `worker_token`, `worker_request`) |

  A fixture only one area uses is in that area's file: `ClaimFixture`, `IssueHost`
  and `GitlabSource` are in `queue_delivery.rs`. GitHub and GitLab keep separate
  stand-ins throughout. Scenarios that must hold for both code hosts against
  running processes are in [the conformance suite](provider-conformance.md).
- **Journeys that cross areas** are not in this suite. They run the built API, a
  worker, the web app and stand-ins for the code hosts in a browser, from
  `scripts/review/` (`./scripts/review/test.sh [board|gitlab|conformance]`); the
  [conformance page](provider-conformance.md) lists those for the code hosts. One is
  not about a code host: `artifacts.cjs` runs two specialists and a verifier on three
  workers with separate workspaces
  ([ADR 0029](../decisions/0029-typed-artifacts.md#evidence)). It runs in the
  `conformance` group.
- **An operator's check writes nothing.** `github_delivery_is_verified_against_the_remote_before_it_counts`
  asserts that `delivery/verify` sends GitHub one read and no write. No other test
  writes for its run in between: the passes that write to a code host (outcomes,
  delivery re-checks, issue synchronisation) are run per organization by every
  test. The execution reaper (`reconcile_startup`, one test) and runtime ticks are
  still installation-wide; neither writes to a code host.
- **Passes that span organizations** see other tests' rows, because the tests share
  one database. A test either runs the pass for its own organization
  (`dispatch_tick_in`, `refresh_active_launches_in`, `issue_sync::run_due_in`,
  `github_delivery::retry_unreadable_in`, `gitlab_delivery::retry_unreadable_in`,
  `team_runs::reconcile_team_outcomes_in` through the fixture `reconcile_own_outcomes`),
  or takes a lock where the thing itself spans the installation:
  `approvals_without_four_eyes` for a test that decides an approval while another
  turns four-eyes on, and the locks in `fixtures/app.rs` for runtime ticks and
  installation-wide counts. Prefer a
  pass for one organization: a lock protects only the tests that take it.
- **A reused database** is fine for a few dozen runs. Some tests assert that a
  bounded pass (200 rows) reaches their own row; after about 40 runs of the suite on
  one database, rows left by earlier runs fill that bound and those tests fail. Use
  a new database then. CI starts from an empty one.
- **One run of the suite per PostgreSQL server.** The tests of one run are parallel
  and independent of their order. Two runs at the same time against one server are
  not supported: each test opens its own pools, and two runs together exceed the
  server's 100 connections, so 25 to 55 tests of each run fail with `PoolTimedOut`
  (three rounds, both on one empty database). The locks for runtime ticks,
  installation-wide counts and the approval policy are also per process. In CI
  every job that needs PostgreSQL starts its own service.

The database-backed step of the Rust job takes about three minutes in CI and the
job about eight; the API suite itself runs in 15 to 50 seconds (11 to 15 on an
M-series Mac).

### Query plans at execution scale

The test databases are tiny, so plan tests only prove that an index *can* serve a query
(they turn sequential scans off for one plan). To check real plans, seed a scratch
database with every migration applied (never a real one) and run the EXPLAIN script:

```bash
psql "$SCRATCH_URL" -v ON_ERROR_STOP=1 -f scripts/perf/execution-history-seed.sql
psql "$SCRATCH_URL" -f scripts/perf/execution-history-explain.sql
```

The seed writes 1M executions over a year, 200k approvals and 60 runs in flight, then
archives everything older than 30 days as the retention job does. The EXPLAIN script covers
the reapers, deleting a trigger, the active-run count, the dashboard counts, the default
executions list total and the retention job's archive step.

## Opt-in suites

Tests marked `#[ignore]` require separate setup. CI selects some with disposable services or scripted models.
Never add `-- --include-ignored` to a general `cargo test` run.

| Suite | Needs | Command |
|---|---|---|
| NATS event bus (`crates/orbit-events/tests/nats_integration.rs`) | NATS with JetStream. `ORBIT_TEST_NATS_URL` defaults to `nats://localhost:4222` | `cargo test -p orbit-events -- --ignored` |
| OpenCode instances, real CLI with a scripted model (the tests in `crates/orbit-harness/tests/opencode_instance.rs`, `opencode_turns_reach_the_broker_of_their_own_execution` in `services/worker/src/instances.rs`, and `opencode_code_fetch_obeys_this_broker` and `opencode_helpers_keep_their_own_level` in `services/worker/src/broker.rs`) | The OpenCode CLI pinned in `versions.json` (`ORBIT_OPENCODE_BINARY` overrides `opencode` on `PATH`) and a built `orbit-worker`. No credentials. Set `ORBIT_OPENCODE_SERVE_E2E=1`. CI runs these | `cargo build -p orbit-worker && ORBIT_OPENCODE_SERVE_E2E=1 ORBIT_HOOK_BIN=$PWD/target/debug/orbit-worker cargo test -p orbit-harness --test opencode_instance -- --ignored --nocapture` |
| Real OpenCode (`crates/orbit-harness/tests/opencode_e2e.rs`) | OpenCode CLI and provider credentials. Set `ORBIT_OPENCODE_E2E=1`; `ORBIT_OPENCODE_TEST_MODEL` overrides the model | `cargo test -p orbit-harness --test opencode_e2e -- --ignored --nocapture` |
| A step outcome reported by a real model in OpenCode (`opencode_reports_a_step_outcome_through_this_broker_with_a_real_model` in `services/worker/src/broker.rs`) | OpenCode CLI, provider credentials and a built `orbit-worker`. Set `ORBIT_OPENCODE_E2E=1`, `ORBIT_OPENCODE_TEST_MODEL` and `ORBIT_HOOK_BIN`. Spends model credits | `cargo build -p orbit-worker && ORBIT_OPENCODE_E2E=1 ORBIT_OPENCODE_TEST_MODEL=<provider/model> ORBIT_HOOK_BIN=$PWD/target/debug/orbit-worker cargo test -p orbit-worker opencode_reports_a_step_outcome -- --ignored --nocapture` |
| Real Pi (`crates/orbit-harness/tests/pi_e2e.rs`) | Pi CLI and provider credentials. Set `ORBIT_PI_E2E=1`; `ORBIT_PI_TEST_MODEL` overrides the model | `cargo test -p orbit-harness --test pi_e2e -- --ignored --nocapture` |
| Claude Code policy, real CLI with a scripted model (`crates/orbit-harness/tests/claude_code_cli.rs` and `claude_code_obeys_this_broker_at_every_autonomy_level` in `services/worker/src/broker.rs`) | Claude Code CLI (the version pinned in `versions.json`; `ORBIT_CLAUDE_BINARY` overrides `claude` on `PATH`) and a built `orbit-worker`. No credentials. Set `ORBIT_CLAUDE_CLI_E2E=1`. CI runs these | `cargo build -p orbit-worker && export ORBIT_CLAUDE_CLI_E2E=1 ORBIT_HOOK_BIN=$PWD/target/debug/orbit-worker && cargo test -p orbit-harness --test claude_code_cli -- --ignored && cargo test -p orbit-worker claude_code_obeys_this_broker -- --ignored` |
| Claude Code with a real model (`crates/orbit-harness/tests/claude_code_e2e.rs`) | Claude Code CLI (the version pinned in `versions.json`) and credentials (`ANTHROPIC_API_KEY` or the CLI's login). Set `ORBIT_CLAUDE_E2E=1`; the policy test also needs `ORBIT_HOOK_BIN` pointing at a built `orbit-worker`. `ORBIT_CLAUDE_TEST_MODEL` overrides the model | `cargo build -p orbit-worker && ORBIT_CLAUDE_E2E=1 ORBIT_HOOK_BIN=$PWD/target/debug/orbit-worker cargo test -p orbit-harness --test claude_code_e2e -- --ignored --nocapture` |
| Live Kubernetes (`crates/orbit-kubernetes/tests/live.rs`) | A reachable cluster. `ORBIT_TEST_KUBECONFIG` holds the kubeconfig contents; the second test also needs `ORBIT_TEST_KUBECTL_CONTEXT` | `ORBIT_TEST_KUBECONFIG="$(kubectl --context "${CONTEXT:?}" config view --raw --flatten --minify)" cargo test -p orbit-kubernetes --test live client_certificate_kubeconfig_lists_namespaces -- --ignored --exact` |
| Live X post (`services/worker/src/x.rs`) | A user-context X token with `tweet.write` and `ORBIT_X_LIVE=1`. Publishes a real tweet | `ORBIT_X_LIVE=1 ORBIT_X_USER_TOKEN=… cargo test -p orbit-worker --bin orbit-worker live_post_requires_user_context_token -- --ignored --nocapture` |
| Worker loss across a database outage (#1000) | Opt-in Docker drill. Stops its own disposable PostgreSQL for 95 seconds between two API integration processes. One queued execution survives, one lost reader fails and its pending approval expires. The worker requests are simulated. | `./scripts/test-decision-restart.sh --worker-loss` |
| Stored decisions after a database restart (`crates/orbit-store/tests/decision_replay.rs`) | Docker. The script starts its own PostgreSQL container. CI runs it on `main` and on release tags, not on a pull request: run it by hand when you change decisions | `./scripts/test-decision-restart.sh` |
| Registry reads (`services/worker/src/registry.rs`) | A TLS registry with test images and read-only credentials: `ORBIT_TEST_REGISTRY`, `ORBIT_TEST_REPOSITORY`, `ORBIT_TEST_USER`, `ORBIT_TEST_PASSWORD`. `live_inventory_manifest` also needs an inventory row in `ORBIT_TEST_INVENTORY_ROW` | `cargo test -p orbit-worker --lib live_registry -- --ignored` |
| Metric and log reads (`services/worker/src/telemetry.rs`) | A disposable Prometheus and Loki on this machine for `live_readers`, a cluster with a scoped reader for `live_revision_signals`. The `ORBIT_TEST_*` variables are read at the top of each test | `cargo test -p orbit-worker --lib live_readers -- --ignored` |
| Image inventory of a namespace (`crates/orbit-kubernetes/src/inventory.rs`) | A PodList on standard input and the number of its pods in `ORBIT_EXPECT_PODS` | `ORBIT_EXPECT_PODS=<n> cargo test -p orbit-kubernetes live_projection_counts -- --ignored < pods.json` |

Set `CONTEXT` to an authorized context for the read-only example. The separate
[namespace exercise](#the-kubernetes-connector-on-a-real-cluster) creates a namespace and a
failing Pod. Use a disposable cluster, check both inputs refer to the same
cluster and verify cleanup, including after a failure.

Real-model tests can spend credits. Selecting a live harness test without
its opt-in flag fails before launching the CLI. Keep each suite explicitly
selected and report ignored tests separately.

The Claude Code policy tests spend nothing. They run the real CLI, the real policy hook
and the real MCP bridge, and replace only the model by a scripted stand-in
(`orbit_harness::testing::anthropic`) that plays a fixed list of tool calls. A test
therefore decides which tool Claude Code is asked to run and checks what happened: that a
denied tool did not run, that a tool waited for its approval, that workspace files could
not switch the hook off. What they cannot show is how a real model's answers are
streamed; that is what the real-model tests are for.

A harness adapter is only called "available" after its tests have passed against the
real CLI. The OpenCode adapter is tested against OpenCode v2.3.0 and the Pi adapter
against Pi v1.5.2 (see [the runtime contract](../architecture/runtime-contract.md)).
The Claude Code adapter is tested against Claude Code 2.1.337: the policy tests with a
scripted model, and the real-model tests on macOS arm64 with the CLI's own login.
The generic adapter is registered as planned and fails closed.

The Claude Code policy hook itself (`orbit-worker claude-hook`) is also covered without
the CLI by `services/worker/tests/claude_hook.rs`, which runs the binary against a
stand-in broker: only a go from the broker lets a tool run, and every failure blocks it.

## Checks by hand and on live services

### Telegram

No real bot token or chat id is needed for the automated tests. They use a mock server and
cover success, 401, a chat that is not found, the splitting of long text and the outbound
policy. A live check is done by hand, because it needs a real bot token and destination:

1. Create a private group, add the bot, and read its numeric chat id.
2. Create a Telegram notification with that token and chat id in a disposable ORBIT
   organization.
3. Choose **Send test** and confirm the group receives
   `ORBIT test notification — your output is configured correctly.`
4. Run a short agent execution that sends on `succeeded` and confirm that its summary, with
   the note, arrives. Optionally force a `failed` run and a very long output, to check the
   error description and the splitting.
5. Delete the notification or turn it off afterwards. Never commit the token or chat id to a
   workspace, fixture or issue.

### X

Unit and mock-server tests cover successful posts, both reply argument shapes, the 403
error, tool selection, and absence of the credential from events, audit logs and the
workspace. They run in CI with `cargo test -p orbit-worker` and need no X account.

The live post in the table above publishes a real post that starts with
`ORBIT X connector live check` to the token owner's account. Set up the app and token as in
[X connector](../guide/x-connector.md#create-the-connection). Export the token in the shell
only and never put it in a committed file.

### The Kubernetes connector on a real cluster

`crates/orbit-kubernetes/tests/live.rs` has opt-in tests for a real cluster. The first two
need only a kubeconfig:

- `client_certificate_kubeconfig_lists_namespaces` lists the namespaces.
- `namespace_scan_finds_failed_pod_warning_event_and_logs` creates a namespace
  `orbit-e2e-…` with a failing Pod, reads pods, warning events and pod logs through the
  client the worker uses, and deletes the namespace when the test passes. Use a disposable
  cluster and check it after a failure.

```bash
ORBIT_TEST_KUBECONFIG="$(kubectl config view --raw --flatten --minify --context kind-orbit)" \
  ORBIT_TEST_KUBECTL_CONTEXT=kind-orbit \
  cargo test -p orbit-kubernetes --test live -- --ignored \
  client_certificate_kubeconfig_lists_namespaces \
  namespace_scan_finds_failed_pod_warning_event_and_logs
```

Both were verified on kind with client-certificate authentication.

The other two tests in the file, `observe_existing_namespace` and
`observe_deployment_inventory`, only read. They run against a namespace you name, with the
token of an observer account, and compare what they find with counts you give them. A test
fails and names the variable when one is missing:

| Variable | Holds | Needed by |
|---|---|---|
| `ORBIT_TEST_NAMESPACE` | the namespace to read | both |
| `ORBIT_TEST_API` | the address of the API server | both |
| `ORBIT_TEST_CA` | the certificate of its CA (PEM) | both |
| `ORBIT_TEST_OBSERVER` | the observer account's token | both |
| `ORBIT_EXPECT_PODS`, `ORBIT_TEST_POD` | the number of Pods, and the name of one of them | `observe_existing_namespace` |
| `ORBIT_EXPECT_DEPLOYMENTS`, `ORBIT_EXPECT_TEMPLATES`, `ORBIT_EXPECT_ZERO_TEMPLATES` | the number of Deployments, of Pod templates, and of templates with 0 replicas | `observe_deployment_inventory` |

### Recovery of a queue item

`./scripts/review/test.sh` covers this after the
[browser test setup](ui-test-plan.md#browser-approval-regression). The recovery pass starts
queue items through the API with retry capacity, uses a local Git HTTP remote and counts pull
requests. It drops a response after recording creation and ages the lost worker heartbeat to
trigger normal reconciliation. The hold pass runs policy items in a checkout with a real
required check, loses an answer or a request, and recovers in the browser and through the
API. `scripts/review/gitlab-recovery.cjs` does the same against a GitLab stand-in: a lost
merge request answer, a partly readable project, an API restart, two operators, a closure and
a verified absence. What ran against a live GitHub is in
[the recorded run](github-smoke.md#recorded-run-12-december-2026).

## Documentation consistency

`pnpm docs:check` runs `scripts/check-docs.mjs` (Node 22.18 or newer, no dependencies, no network).
It fails with a sorted list of problems when:

- a relative Markdown link or image, including a reference definition, points to a missing
  file or a heading that does not exist;
- `docs/navigation.yaml` lists a missing or duplicate page, or omits a served page
  (`docs/planning/` is intentionally unlisted, like the embedded docs);
- a repository path written in inline code no longer exists. Only unambiguous paths are
  checked: root-anchored paths (for example `crates/orbit-api/src/docs.rs`), common
  `apps/web`-relative paths and root files. Glob, placeholder and runtime-generated paths
  are skipped.

The Rust tests in `crates/orbit-api/src/docs.rs` cover links and navigation inside the
embedded handbook; this check also covers root Markdown, the changelog and planning drafts,
and runs without the Rust toolchain. The Web job in CI runs it, so documentation drift
fails pull requests.

## OpenAPI drift gates

`packages/api-client/openapi.json` and `packages/api-client/src/schema.d.ts` are generated
and committed. Three checks keep them in step with the code:

- `openapi_document_matches_the_router` in `crates/orbit-api/src/routes.rs` fails when the
  router serves an operation the document does not describe, or the reverse.
- `committed_openapi_document_is_current` in the same module fails when the committed
  `openapi.json` differs from the document the code produces (the version field is
  ignored; `./scripts/check-versions.sh` keeps it equal to the release version).
- `node scripts/generate-api-client.mjs --check` (also `pnpm api:generate --check`) fails
  when `schema.d.ts` differs from what `openapi.json` generates.

Run `pnpm api:generate` after any API change and commit both files. No running API or
database is needed. `crates/orbit-api/tests/openapi_parity.rs` pins a list of operations
and schemas that drifted in the past; `./scripts/dump-openapi.sh` writes the document
through it (`ORBIT_OPENAPI_DUMP`).

## What CI enforces

`.github/workflows/ci.yml` runs on every pull request and push to `main`, and on `v*`
tags:

| Job | Checks |
|---|---|
| Rust | `./scripts/check-versions.sh`, `python3 scripts/test-github-release.py`, the tag matches the chart `appVersion` (tags only), `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo audit`, `./scripts/check-test-inputs.sh`, `cargo test --workspace` with PostgreSQL, the same tests offline with only loopback, the NATS integration tests against a JetStream server, the Claude Code policy tests and the OpenCode instance and broker tests with the versions pinned in `versions.json`, and, except on a pull request, `./scripts/test-decision-restart.sh` |
| Rust MSRV | `cargo check --workspace --all-targets --locked` on the `rust-version` declared in `Cargo.toml` (1.94) |
| Web | `pnpm -r typecheck` (web app, API client and contracts), `pnpm docs:check`, the tests of `scripts/check-docs.mjs` and `scripts/cleanup-packages.sh`, the delegation benchmark and the tests in `scripts/incident`, `pnpm --filter @orbit/web test`, the API client check, `pnpm --filter @orbit/web build`, `pnpm audit --audit-level=high` |
| Secret scan | TruffleHog, failing on verified secrets only. On a `v*` tag it scans the whole history of the tag |
| Helm values | `helm lint` and the tests in `scripts/helm/`, with Helm 3.12.3, 3.16.3 and 4.3.3 |
| Helm | `scripts/check-compose.sh`, `scripts/check-helm-profiles.mjs`, `helm lint`, and `helm template` for the default values, `values-prod.example.yaml`, a variant with the network policy and a fixed worker, and one with the ServiceMonitor; every render is validated with `kubeconform -strict` against Kubernetes 1.30 (and the default values without the launcher admission policies against 1.27, the chart's floor). ServiceMonitor, a CRD, is skipped |
| Migrations | Pull requests and pushes to `main`: a migration that already exists may not be edited, renamed or deleted |
| Image build check | Pull requests only: the api, worker, web and launcher Dockerfiles build, the OpenCode, Pi and Claude Code worker images build on that worker image through a local registry, and the worker tools image builds too (nothing is published) |
| Image vulnerability scan | Pushes with `push_images` and release tags: Trivy blocks the release on fixable CRITICAL OS/library findings, reports HIGH findings without blocking, and uploads a CycloneDX SBOM per image. Exceptions in `.trivyignore` must name the upstream blocker and be removed after the upgrade |

Images are published from `v*` tags, or by a manual run with `push_images=true`, after the
Rust, MSRV, web, Helm (both jobs) and secret scan jobs pass. The chart, the worker binary and
the GitHub release come only from tags, and only after every image was pushed and passed the
Trivy scan; see [releasing.md](releasing.md).

Three more workflows run on pull requests:

| Workflow | Checks |
|---|---|
| `review.yml` | The browser journeys of `./scripts/review/test.sh`, in the groups `board`, `gitlab` and `conformance` |
| `issue-guide.yml` | The guided read of an issue in a browser (`scripts/test-issue-guide.cjs`) |
| `helm-lifecycle.yml` | Install, upgrade and removal of the packaged chart on a kind cluster. Only when the chart, `scripts/helm/` or the workflow changes |

## What to run for a change

| Change | Run at least |
|---|---|
| Domain rule | Unit tests in `crates/orbit-domain` |
| Schema or store | A new migration (never edit an applied one) plus a test in `crates/orbit-store/tests`, with `ORBIT_TEST_DATABASE_URL` set |
| API | A handler test in `crates/orbit-api/tests`, then `pnpm api:generate` |
| Harness | Contract tests, and real-harness evidence from the opt-in suites above |
| UI | `pnpm typecheck`, `pnpm test`, `pnpm build`, and the matching flow in the UI test plan at 360px width |
| Docs | `pnpm docs:check`; add a new page to `docs/navigation.yaml` |
| Chart | `make helm-lint` |
