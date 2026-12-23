<div align="center">
<img src="docs/assets/brand/orbit-logo.png" alt="ORBIT" width="520">

# ORBIT

**Self-hosted control plane for persistent AI agents**

[![CI](https://github.com/opsifyhq/orbit/actions/workflows/ci.yml/badge.svg)](https://github.com/opsifyhq/orbit/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/opsifyhq/orbit)](https://github.com/opsifyhq/orbit/releases)
[![License: Apache 2.0](https://img.shields.io/badge/License-Apache%202.0-blue.svg)](./LICENSE)

[Quick start](#quick-start) · [Documentation](./docs/README.md) · [Deployment](./docs/development/deployment.md) · [Architecture](./docs/architecture/overview.md) · [Website](https://opsify.nl/products/) · [Changelog](./CHANGELOG.md)

</div>

ORBIT lets you put AI agents to work on your own machines and stay in control of what
they do. You describe an agent once. ORBIT then runs it when you ask or on a schedule,
checks every action it takes against the limits you set, stops to ask a person before a
change where you require that, and keeps a record of every run.

The [quick start](#quick-start) gives you a working installation with one command. Its
worker only simulates runs: no model is called. To have a real model do the work, follow
[From the demo to a real run](docs/guide/first-real-run.md).

Start with one labelled GitHub issue. Configure an OpenCode worker to run the
failing test, prepare a fix and ask a reviewer before pushing a branch or
opening a pull request. Read the [baseline report](https://github.com/opsifyhq/orbit/pull/640)
and [support matrix](docs/guide/github-support.md) for the tested configuration,
failure cases and release checklist.

ORBIT lets a team define AI agents once and run them on infrastructure it controls. You
describe an agent: its instructions, its model, the tools it may use and how much it may
do without asking. ORBIT stores every version of that definition, starts runs by hand or
on a schedule, hands each run to a worker, enforces what the agent may touch, pauses for
a human approval where one is required, and keeps the full history.

ORBIT is not an agent framework. The reasoning loop belongs to an existing coding-agent
harness ([OpenCode](https://opencode.ai), Pi and Claude Code today) that runs in a separate worker
process. ORBIT owns identity, configuration, orchestration, policy and history, and the
API process never executes agent work.

![How ORBIT runs an agent: the control plane decides and remembers, workers do the work, and every tool call passes a policy check](docs/architecture/orbit-overview.svg)

## What you can do with it

| Put an agent to work on | Start it with | What happens |
|---|---|---|
| An issue that should become a pull request | A manual run, a schedule, or an agent team's issue queue | The agent reads the issue, makes the change, runs the tests, pushes a branch and opens a pull request |
| Dependency updates and daily briefings | A cron schedule | Saved instructions run on schedule; every run has its own history |
| Work that needs several roles | An agent team | Agents hand off in sequence, as native subagents, or along a workflow with branches, parallel steps and loops; each step is a normal run |
| Monitoring and triage | A schedule | The agent classifies, drafts replies and proposes actions for approval |
| Research and analysis | A manual run | The agent gathers information, summarizes it and marks what it is unsure of |

## Features

- **Versioned agents.** Instructions, model, connectors, skills and limits are stored as
  immutable versions. Agents can be exported and imported as YAML.
- **Autonomy enforced by the platform.** Four levels (Observe, Recommend, Prepare,
  Autonomous), per-connector capability allowlists and tool policies decide what a run
  may do. Prompts are never trusted to enforce permissions.
- **Approvals.** A write that needs sign-off pauses the run until someone approves or
  rejects it in the web app.
- **Agent teams.** A primary agent with subagents, run step by step or as native
  subagents, or a workflow drawn on a canvas with branches, parallel steps and loops;
  optionally fed from a GitHub or GitLab issue queue.
- **Workers you control.** Runs execute in a local process, a Docker container or a
  Kubernetes pod. The launcher starts and stops workers and gives each one a scoped,
  revocable token.
- **Brokered tools.** GitHub, GitLab, Kubernetes, S3, Exchange and X access goes through a
  tool broker on the worker, so credentials stay out of prompts and out of the browser.
- **Model providers.** OpenAI-compatible endpoints, Anthropic, or the harness's own
  provider configuration.
- **Live runs and history.** A streaming timeline per run, schedules, skills, per-agent
  memory and notifications to webhooks, Slack, Mattermost, Telegram, S3 and email (SMTP).
- **Administration.** OIDC single sign-on, roles and permissions, API tokens and an audit
  log.
- **Built to be operated.** A responsive web app that works on a phone, a documented
  REST API (OpenAPI) with a generated TypeScript client, a Helm chart and documentation
  served by your own installation.

## Status

ORBIT is pre-1.0. Minor releases may change the API and the database schema; read the
[changelog](./CHANGELOG.md) before you upgrade.

| Area | Works today | Not yet |
|---|---|---|
| Harnesses | Mock, OpenCode (tested with v2.3.0), Pi (tested with v1.5.2), Claude Code (tested with 2.1.337) | Generic harness |
| Starting a run | Manual, cron schedule, issue queue of an agent team | Event and webhook triggers (they can be saved but do not fire) |
| Connectors | GitHub, GitLab and Kubernetes through the tool broker; S3 and Exchange (EWS) tools served by the tool broker; X post search and posting | Telegram connector invocation, generic webhook, OAuth sign-in flows for connectors |
| Interoperability | Agents and agent teams published as [A2A](docs/guide/a2a.md) servers (agent cards, `message/send`, streaming) | Push notifications, an outbound A2A client |
| Where runs execute | A local worker, Docker, Kubernetes (long-lived workers or a Job per run) | |
| Enterprise features | Custom roles, access teams, resource sharing ([licensed](#editions-and-license)) | Shared connections, quotas, marketplace |

GitHub read access and approvals are verified end to end. The path from a labelled
issue to a pull request (claim, commit, push, pull request, each approved or refused) has
been run once against a live repository with OpenCode 2.3.0; see
[the recorded run](docs/development/github-smoke.md#recorded-run-12-december-2026) for
what it covers. Other GitHub writes have not been verified against a live repository.

## Quick start

From a clean checkout on macOS or Linux with Docker Compose v2 and Python 3.9+
installed, run one command. The first build compiles the Rust services.

```bash
./scripts/start-local.py
```

The command creates missing local configuration, starts the private development
stack, issues a mock-only worker token once and starts one demo run. It ends on an
agent that waits for you: the demo agent read its notes, wants to add one, and the
command prints the link to **Approvals** where you approve or reject that. Rerun it to
check the installation again. No GitHub account or model key is needed, and you need no Rust, Node.js, pnpm or make: Docker builds the
services. See [Run ORBIT locally](./docs/development/local.md).

| | |
|---|---|
| Web app | http://localhost:3000 |
| API | http://localhost:8080/api/v1 |
| API reference | http://localhost:8080/docs |

The stack seeds demo agents, and its worker offers only the mock harness. The mock harness
calls no model, so nothing needs a model key. The demo agent follows a fixed script and its
notes live in the worker's memory, but the approval is the real one: the platform holds the
write until you decide. See
[Try it with the demo](./docs/guide/approvals.md#try-it-with-the-demo). To start another
run, choose **Start work** in the sidebar and pick a demo agent. Remove the demo data in one
step under **Settings → General**. For a real repository,
add a GitHub connection scoped to one repository with read-only issue access. To have a
real model do the work, continue with
[From the demo to a real run](./docs/guide/first-real-run.md).

This stack uses development authentication: anyone who can reach it is signed in as the
owner. Keep it on your own machine. [Run ORBIT locally](./docs/development/local.md)
covers day-to-day development, including running the services without containers.

## Deploy on Kubernetes

Each release publishes container images to `ghcr.io/opsifyhq/orbit` and the Helm chart as
a release asset, so a test installation needs no build:

```bash
ORBIT_VERSION=0.45.0
helm upgrade --install orbit \
  "https://github.com/opsifyhq/orbit/releases/download/v${ORBIT_VERSION}/orbit-${ORBIT_VERSION}.tgz" \
  --namespace orbit --create-namespace \
  --set ingress.host=orbit.example.com \
  --set auth.acknowledgeInsecureDev=true
```

This installs the API, the web app, the worker launcher and a bundled PostgreSQL and
NATS, with development authentication. On first start the API seeds a mock worker
profile; start it under **Workers** and the demo agents can run. No worker token is
needed, because the API issues one per launched worker and revokes it when the worker
stops.

`auth.acknowledgeInsecureDev=true` accepts that anyone who can reach the ingress is
signed in as the owner. Use it only on a throwaway cluster. For production, start from
[`values-prod.example.yaml`](./deploy/helm/orbit/values-prod.example.yaml): OIDC, TLS, an
external database and NATS, and secrets you manage yourself. The details are in the
[deployment guide](./docs/development/deployment.md) and the
[chart README](./deploy/helm/orbit/README.md). To build and push the images to your own
registry, use `scripts/build-images.sh` and `scripts/push-images.sh`.

## Documentation

The handbook lives in [`docs/`](./docs/README.md) and is also served inside the web app
under **Documentation**.

| If you want to | Read |
|---|---|
| Learn the concepts | [Concepts](./docs/guide/concepts.md), [how ORBIT fits together](./docs/guide/README.md), [words ORBIT uses](./docs/guide/glossary.md) |
| Go from the demo to real work | [From the demo to a real run](./docs/guide/first-real-run.md), [from an issue to a pull request](./docs/guide/issue-to-change.md), [troubleshooting](./docs/guide/troubleshooting.md) |
| Build agents, teams, skills and policies | [Agents](./docs/guide/agents.md), [agent teams](./docs/guide/agent-teams.md), [skills](./docs/guide/skills.md), [tool policies](./docs/guide/tool-policies.md) |
| Run and supervise work | [Start work](./docs/guide/start-work.md), [executions](./docs/guide/executions.md), [approvals](./docs/guide/approvals.md), [connections](./docs/guide/connections.md) |
| Install, configure and upgrade | [Deployment](./docs/development/deployment.md), [single sign-on](./docs/development/oidc.md), [roles and permissions](./docs/guide/rbac.md) |
| Understand the design | [Architecture](./docs/architecture/overview.md), [diagrams](./docs/architecture/diagram.md), [decision records](./docs/decisions/README.md) |
| Review the security model | [Threat analysis](./docs/security/threat-analysis.md), [access matrix](./docs/security/idor-matrix.md) |
| Call the API | `/docs` on your installation, or [`packages/api-client/openapi.json`](./packages/api-client/openapi.json) |

## Security

- Autonomy levels, capability allowlists and tool policies are enforced by the platform
  and fail closed. They do not depend on what a prompt says.
- Provider and connector credentials are encrypted at rest with AES-256-GCM under a
  master key (`ORBIT_MASTER_KEY`). The API accepts them but never returns them, and they
  are kept out of logs and events.
- The control plane never runs agent work. Runs execute on workers, and in production in
  isolated containers or Kubernetes Jobs.
- Content an agent reads from outside is treated as untrusted. Trusted instructions
  travel separately and every input carries its provenance.
- `.env.example` contains development-only keys and tokens. Replace all of them before
  ORBIT is reachable by anyone else.

Please do not report a suspected vulnerability in a public issue. Contact the maintainers
privately first.

## Development

[Run ORBIT locally](./docs/development/local.md) explains how to run the API, a worker
and the web app without containers. [`CONTRIBUTING.md`](./CONTRIBUTING.md) describes how
to propose a change, and [`AGENTS.md`](./AGENTS.md) is the operating manual for
contributors and coding agents: the rules that are not negotiable, how to add a harness,
provider or connector, and which tests a change needs.

The checks CI runs:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
ORBIT_TEST_DATABASE_URL=postgres://orbit:orbit@localhost:5432/orbit cargo test --workspace
pnpm --filter @orbit/web typecheck && pnpm --filter @orbit/web test && pnpm --filter @orbit/web build
pnpm api:generate --check
helm lint deploy/helm/orbit
```

Rust 1.100 is pinned in `rust-toolchain.toml` (minimum supported version 1.94). The web
app needs Node 20 or newer and the pnpm version pinned in `package.json` (`corepack enable`
installs it).

```
apps/web/               Next.js web app (App Router, React, Tailwind)
packages/api-client/    OpenAPI document and generated TypeScript client
packages/contracts/     Zod agent-definition schemas used by web (and a future mobile app)
services/api/           orbit-api: the control plane's HTTP server
services/worker/        orbit-worker: runs harnesses, brokers tools
services/launcher/      Starts and stops workers on Docker and Kubernetes
services/license-cli/   Issues and inspects offline licenses
services/mcp/           orbit-mcp: optional control-plane MCP server for external clients
crates/orbit-*/         domain · contracts · store · events · security · harness · kubernetes · s3 · exchange · api
deploy/                 Dockerfiles, Compose stacks and the Helm chart
docs/                   Guide, architecture, decision records, security, development
```

## Run ORBIT with Opsify

Opsify builds ORBIT and supports teams that need a self-hosted pilot, security review or production rollout. A fixed-scope four-week pilot deploys ORBIT in your cluster and takes two concrete agent use cases through policy, approvals and audit.

- [Orbit product page](https://opsify.nl/products/)
- [Request a self-hosted pilot](https://opsify.nl/contact/)
- [About Opsify](https://opsify.nl/about/)

## Editions and license

The source code is licensed under [Apache-2.0](./LICENSE). ORBIT runs as the community
edition by default, with no account, activation or outbound call. An offline enterprise
license unlocks custom roles, access teams and resource sharing; see
[licensing](./docs/guide/licensing.md). The ORBIT name and logo are covered by the
[trademark policy](./TRADEMARK.md).
