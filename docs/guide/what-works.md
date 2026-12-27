# What works and what was tested

This page says, per part of ORBIT, what works, how it was tested and what has not been
tried. "Stand-in" means a local program that answers like the real service. Use it to
decide what you can rely on before you build on it.

ORBIT is pre-1.0. Minor releases may change the API and the database schema.

## Harnesses

| Harness | State | Tested with | Not tried |
|---|---|---|---|
| Mock | Available. Simulated runs without a model, for the demo and for tests | Every CI run | It does no real work |
| OpenCode | Available | Version 2.3.0, including one live run from a GitHub issue to a pull request | Other versions |
| Pi | Available | Version 1.5.2 | Other versions; a long-running harness process |
| Claude Code | Available | Version 2.1.337: policy, approval and resume with a scripted model, and one run with a real model on macOS arm64 | Other versions; a long-running harness process |
| Generic | Planned, not available | | |

A harness process that stays alive between runs works for the mock harness and OpenCode
2.3.0, on a worker started with `ORBIT_WORKER_INSTANCES=true`. See
[Harnesses](harnesses.md).

## Starting work

| Way | State |
|---|---|
| By hand, from **Start work** or an agent's page | Works |
| On a cron schedule | Works |
| From the issue queue of an agent team (GitHub or GitLab labels) | Works; see the code hosts below for what was tested |
| Event and webhook triggers | Can be saved, never fire. Agent Studio says so |

## Code hosts

| Path | How it was tested | Not tried |
|---|---|---|
| GitHub: read issues, approvals | End to end | |
| GitHub: labelled issue to a pull request, each write approved or refused | One live run on 12 December 2026: OpenCode 2.3.0, a harness-managed model, one agent, a long-lived Docker worker, approvals decided through the API. See [the recorded run](../development/github-smoke.md#recorded-run-12-december-2026) | Other models and harnesses, launched workers, Kubernetes, protected branches, teams of several agents |
| GitHub: approving in the browser | In a browser against stand-ins | Against live GitHub |
| GitHub: other writes | | Against a live repository |
| GitLab: issue to merge request | Against a stand-in for the GitLab API with real Git repositories. With a scripted agent, also against a live GitLab CE 19.6.4 for one narrow project setup; see [the record](../development/provider-conformance.md#live-project-qualification-762-701) | A run with a model against a live GitLab; other versions and setups |
| One review for commit, push and request | With real Git against stand-ins for GitHub and GitLab | Against a live host |

The steps and their limits are in
[From an issue to a pull request or merge request](issue-to-change.md#what-has-been-verified).

## Other connectors

| Connector | State |
|---|---|
| Kubernetes | Reading and controlled recovery as tools, with approvals. Reading pods, events and logs was verified on a kind cluster. Watching one Deployment is set up through the API; its incidents and reports are under **Start work → Check namespace access → Review incident reports of watched Deployments**. See [Kubernetes connector](kubernetes-connector.md) |
| S3, Exchange (EWS) | Tools through the broker. Test Exchange against your own server before you rely on it; see [Exchange connector](exchange-connector.md) |
| X | Search gives a run its context; posting goes through the broker. A live post is an opt-in test; see [X connector](x-connector.md) |
| Telegram | Notifications work. There are no Telegram tools for agents |
| Generic webhook | Notifications work. There is no webhook tool for agents, and no inbound webhook |
| OAuth sign-in for connections | Not available: a connection takes a token |

## Where it runs

| Setup | State |
|---|---|
| Docker Compose on one machine | The [quick start](../development/local.md). It has no sign-in: keep it on your own machine |
| Kubernetes with the Helm chart | Installed and smoke-tested on one cluster. The chart's five profiles are checked by rendering them in CI, which does not prove an installation; see `deploy/helm/orbit/README.md` |
| Workers | A local process, a Docker container, or Kubernetes (long-lived workers or a Job per run) |
| A cluster without internet access | Defined, not observed: nothing was installed or run on such a cluster. See [Disconnected Kubernetes profile](../development/disconnected-kubernetes.md) |
| Upgrades and restores | Scripted drills exist for the chart; see [Back up, upgrade and restore](../development/backup-and-upgrade.md) |

## Not there yet

- A generic harness.
- Event and webhook triggers.
- Screens for standing duties (responsibilities) and for setting up the watch of a
  Deployment: API only.
- An outbound A2A client and A2A push notifications. Publishing agents and teams as
  [A2A](a2a.md) servers works.
- Shared connections, quotas for an organization, a marketplace.
- Rotation of the master key.
