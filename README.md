<div align="center">
<img src="docs/assets/brand/orbit-logo.png" alt="ORBIT" width="520">

# ORBIT

**Self-hosted control plane for persistent AI agents**

[![CI](https://github.com/opsifyhq/orbit/actions/workflows/ci.yml/badge.svg)](https://github.com/opsifyhq/orbit/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/opsifyhq/orbit)](https://github.com/opsifyhq/orbit/releases)
[![License: Apache 2.0](https://img.shields.io/badge/License-Apache%202.0-blue.svg)](./LICENSE)

[Quick start](#quick-start) · [Documentation](./docs/README.md) · [Deployment](./docs/development/deployment.md) · [Architecture](./docs/architecture/overview.md) · [Website](https://opsify.nl/products/) · [Changelog](./CHANGELOG.md)

</div>

ORBIT lets a team put AI agents to work on machines it controls and stay in charge of what
they do. You describe an agent once: its instructions, its model, the tools it may use and
how much it may do without asking. ORBIT runs it when you ask or on a schedule, checks
every tool call against the limits you set, asks a person before a change where you require
that, and keeps a record of every run.

ORBIT is not an agent framework. The reasoning is done by an existing coding agent, called
a harness ([OpenCode](https://opencode.ai), Pi or Claude Code), in a separate worker process. ORBIT
owns identity, configuration, scheduling, policy and history. Its API never runs agent work.

![How ORBIT runs an agent: the control plane decides and remembers, workers do the work, and every tool call passes a policy check](docs/architecture/orbit-overview.svg)

## What you can do with it

| Put an agent to work on | Start it with | What happens |
|---|---|---|
| An issue that should become a pull request | A manual run, a schedule, or the issue queue of an agent team | The agent reads the issue, makes the change, runs the tests, pushes a branch and opens a pull request |
| Dependency updates and daily briefings | A schedule | Saved instructions run on time, and every run has its own history |
| Work that needs several roles | An agent team | Agents hand over in sequence, work as native subagents, or follow a workflow with branches, parallel steps and loops; each step is a normal run |
| Monitoring and triage | A schedule | The agent classifies, drafts replies and proposes actions for approval |
| Research and analysis | A manual run | The agent gathers information, summarizes it and marks what it is unsure of |

## Quick start

You need macOS or Linux, Docker with Compose v2 and Python 3.9 or newer. You need no model
key, no GitHub account and no build tools. From a clean checkout, run:

```bash
./scripts/start-local.py
```

The first run takes several minutes, because Docker compiles the Rust services. The command
starts everything, runs a demo agent and prints a link to **Approvals** (in the sidebar:
**Review**, then **Approvals**). The agent has read
its notes and wants to add one: approve or reject that, and open the run to see how it ends.
Run the command again at any time to check the installation.

| | |
|---|---|
| Web app | http://localhost:3000 |
| API | http://localhost:8080/api/v1 |
| API reference | http://localhost:8080/docs |

**The worker in this stack only simulates runs.** It offers the mock harness, which calls no
model and follows a script. The approval is the real one: ORBIT holds the write until you
decide. [Try it with the demo](./docs/guide/approvals.md#try-it-with-the-demo) explains the
steps.

**This stack has no sign-in.** Anyone who can reach it is the owner, so keep it on your own
machine.

Then:

1. Make an agent of your own on the simulated worker: [your first hour](./docs/guide/first-hour.md).
2. Let a real model do the work: [from the demo to a real run](./docs/guide/first-real-run.md).
3. Turn one labelled GitHub issue into a reviewed pull request:
   [from an issue to a pull request](./docs/guide/issue-to-change.md). Start with a connection
   to one repository. [What works and what was tested](./docs/guide/what-works.md) says
   which configuration ran and what has not been tried.

Remove the demo data in one step under **Settings → General**. How to stop, reset or change
the stack is in [Run ORBIT locally](./docs/development/local.md).

## Status

ORBIT is pre-1.0. Minor releases may change the API and the database schema; read the
[changelog](./CHANGELOG.md) before you upgrade.

| Area | Works today | Not yet |
|---|---|---|
| Harnesses | Mock, OpenCode (tested with 2.3.0), Pi (tested with 1.5.2), Claude Code (tested with 2.1.337) | Generic harness |
| Starting a run | By hand, on a cron schedule, from the issue queue of an agent team | Event and webhook triggers (they can be saved but do not fire) |
| Connectors | GitHub, GitLab, Kubernetes, S3, Exchange (EWS) and posting on X, as tools through the broker; an X search that gives a run its context | Telegram tools, a generic webhook tool, OAuth sign-in for connections |
| Interoperability | Agents and agent teams published as [A2A](./docs/guide/a2a.md) servers (agent cards, `message/send`, streaming) | Push notifications, an outbound A2A client |
| Where runs execute | A local worker, Docker, Kubernetes (long-lived workers or a Job per run) | |
| Enterprise features | Custom roles, access teams, resource sharing ([licensed](#editions-and-license)) | Shared connections, quotas per organization or person, marketplace |

What has been tried against a live code host:

- **GitHub:** reading and approvals are verified end to end. The path from a labelled issue to
  a pull request (claim, commit, push, pull request, each approved or refused) ran once
  against a live repository with OpenCode 2.3.0; see
  [the recorded run](./docs/development/github-smoke.md#recorded-run-12-december-2026). Other
  GitHub writes have not been verified against a live repository.
- **GitLab:** the same path is tested against a stand-in for the GitLab API. With a scripted
  agent it also ran against a live GitLab CE 19.6.4, for one narrow project setup; see
  [the record](./docs/development/provider-conformance.md#live-project-qualification-762-701).
  Other versions and setups have not been verified.

## Features

- **Versioned agents.** Every change to an agent's definition makes a new version, and each run
  records the version it used. Agents, skills, connections, model providers, agent teams and
  worker setups can be exported and imported as YAML, without their secrets.
- **Limits enforced by the platform.** Four autonomy levels (Observe, Recommend, Prepare,
  Autonomous), a list of allowed actions per connection and tool policies decide what a run
  may do. A prompt cannot widen them.
- **Approvals.** A write that needs sign-off pauses the run until someone approves or rejects
  it in the web app.
- **Agent teams.** An agent with subagents that work one after the other or as native
  subagents, or a workflow drawn on a canvas; optionally fed from a GitHub or GitLab issue
  queue.
- **Workers you control.** A run executes in a local process, a Docker container or a Kubernetes
  pod. The launcher starts and stops workers, and every launch gets a scoped token of its own
  that is revoked when it stops.
- **Model providers.** OpenAI-compatible endpoints, Anthropic, or the harness's own provider
  configuration.
- **Live runs and history.** A streaming timeline per run, schedules, skills and a memory per
  agent. Notifications go to webhooks, Slack, Mattermost, Telegram, S3 and email (SMTP).
- **Administration.** Single sign-on with OIDC, roles and permissions, API tokens and an audit
  log.
- **Made to be operated.** A web app that works on a phone, a documented REST API (OpenAPI)
  with a generated TypeScript client, a Helm chart, and this documentation served by your own
  installation.

## Deploy on Kubernetes

You need Kubernetes 1.30 or newer with amd64 nodes, an ingress controller, `kubectl` and Helm
3.12 or newer. Each release publishes its images to `ghcr.io/opsifyhq/orbit` and its chart as a
release asset, so a test installation needs no build:

```bash
ORBIT_VERSION=0.47.0
helm upgrade --install orbit \
  "https://github.com/opsifyhq/orbit/releases/download/v${ORBIT_VERSION}/orbit-${ORBIT_VERSION}.tgz" \
  --namespace orbit --create-namespace \
  --set ingress.host=orbit.example.com \
  --set auth.acknowledgeInsecureDev=true
```

This installs the API, the web app, the worker launcher and a bundled PostgreSQL and NATS. It
also creates one worker setup with the mock harness: choose **Launch** on it under
**Settings → Workers**, and the demo agents can run.

`auth.acknowledgeInsecureDev=true` accepts that there is no sign-in: anyone who can reach the
ingress is the owner. Use it only on a throwaway cluster. For production, start from
[`values-prod.example.yaml`](./deploy/helm/orbit/values-prod.example.yaml): OIDC, TLS, an
external database and NATS, and secrets you manage yourself. The
[deployment guide](./docs/development/deployment.md) and the
[chart README](./deploy/helm/orbit/README.md) have the details, also for images from your own
registry.

## Security

- The checks on autonomy, allowed actions and tool policies fail closed: what is not allowed
  is refused.
- Credentials of model providers and connections are encrypted at rest with AES-256-GCM under a
  master key (`ORBIT_MASTER_KEY`). The API accepts them and never returns them, and they are
  kept out of logs and events. A broker on the worker uses the credentials of a connection, so
  they do not enter a prompt or the browser.
- What an agent reads from outside is treated as untrusted. Trusted instructions travel
  separately, and every input carries its origin.
- `.env.example` contains development keys and tokens. Replace all of them before anyone else
  can reach ORBIT.

The [threat analysis](./docs/security/threat-analysis.md) describes what ORBIT protects against
and what it does not.

Report a vulnerability as a [public issue](https://github.com/opsifyhq/orbit/issues/new), like
any other bug. Name the version and what somebody can do with it, and leave out real tokens,
host names and customer data.

## Documentation

The handbook lives in [`docs/`](./docs/README.md) and is also served inside the web app under
**Documentation**.

| If you want to | Read |
|---|---|
| Learn the concepts | [Concepts](./docs/guide/concepts.md), [how ORBIT fits together](./docs/guide/README.md), [words ORBIT uses](./docs/guide/glossary.md) |
| Get going | [Your first hour](./docs/guide/first-hour.md), [from the demo to a real run](./docs/guide/first-real-run.md), [troubleshooting](./docs/guide/troubleshooting.md) |
| Build agents, teams, skills and policies | [Agents](./docs/guide/agents.md), [agent teams](./docs/guide/agent-teams.md), [skills](./docs/guide/skills.md), [tool policies](./docs/guide/tool-policies.md) |
| Run and supervise work | [Start work](./docs/guide/start-work.md), [executions](./docs/guide/executions.md), [approvals](./docs/guide/approvals.md), [connections](./docs/guide/connections.md) |
| Install, configure and upgrade | [Deployment](./docs/development/deployment.md), [single sign-on](./docs/development/oidc.md), [roles and permissions](./docs/guide/rbac.md) |
| Understand the design | [Architecture](./docs/architecture/overview.md), [diagrams](./docs/architecture/diagram.md), [decision records](./docs/decisions/README.md) |
| Review the security model | [Threat analysis](./docs/security/threat-analysis.md), [access matrix](./docs/security/idor-matrix.md) |
| Call the API | `/docs` on your installation, or [`packages/api-client/openapi.json`](./packages/api-client/openapi.json) |

## Development

1. [Run ORBIT locally, part 2](./docs/development/local.md#part-2-for-contributors) lists the
   tools you need and runs the API, a worker and the web app without containers.
2. [`CONTRIBUTING.md`](./CONTRIBUTING.md) describes how a change gets to `main` and which checks
   to run first.
3. [`AGENTS.md`](./AGENTS.md) has the engineering rules, for people and coding agents alike: what
   is not negotiable, how to add a harness, provider or connector, and which tests a change
   needs.

```
apps/web/               Next.js web app (App Router, React, Tailwind)
packages/api-client/    OpenAPI document and generated TypeScript client
packages/contracts/     Zod schemas for agent definitions, used by the web app
services/api/           orbit-api: the HTTP server of the control plane
services/worker/        orbit-worker: runs harnesses and brokers their tools
services/launcher/      orbit-launcher: starts and stops workers in Docker and Kubernetes
services/license-cli/   orbit-license-cli: issues and inspects offline licenses
services/mcp/           orbit-mcp: optional MCP server for clients that control ORBIT
crates/orbit-*/         domain, contracts, store, events, security, harness, kubernetes, s3, exchange, api
deploy/                 Dockerfiles, Compose stacks and the Helm chart
docs/                   Guide, architecture, decision records, security, development
scripts/                Build, deploy, check and local start scripts
benchmarks/             Data of the delegation benchmark, checked in CI
changelog.d/            Changelog fragments; a release collects them into CHANGELOG.md
```

## Run ORBIT with Opsify

Opsify builds ORBIT and supports teams that need a self-hosted pilot, a security review or a
production rollout. A pilot has a fixed scope of four weeks: ORBIT is deployed in your cluster,
and two concrete uses of an agent go through policy, approvals and audit.

- [Orbit product page](https://opsify.nl/products/)
- [Request a self-hosted pilot](https://opsify.nl/contact/)
- [About Opsify](https://opsify.nl/about/)

## Editions and license

The source code is licensed under [Apache-2.0](./LICENSE). Without a license ORBIT runs as
the community edition. An enterprise license adds custom roles, access teams and resource
sharing. It is a signed file that ORBIT checks locally: no account, no activation and no outbound
call. See [licensing](./docs/guide/licensing.md). The ORBIT name and logo are covered by the
[trademark policy](./TRADEMARK.md).
