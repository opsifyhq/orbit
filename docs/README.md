# ORBIT Documentation

ORBIT lets you put AI agents to work on machines you control. You describe an agent once.
ORBIT runs it when you ask or on a schedule, checks every action against the limits you
set, asks a person before a change where you require that, and keeps a record of every
run. This handbook is served by your own installation, so it works offline.

The sidebar has four groups after **Get started**. Pick the one that matches what you
do:

| Group | For whom |
|---|---|
| **Use ORBIT** | People who build agents and run work with them |
| **Administer ORBIT** | People who set ORBIT up for others: workers, people, access, settings |
| **Install and operate** | People who install, upgrade and secure an installation |
| **For contributors** | People who change ORBIT itself |

## Get started

Read these in order:

1. **[How ORBIT fits together](guide/README.md)**: what ORBIT does, and a list of every
   guide page.
2. **[Concepts](guide/concepts.md)**: agent, model, worker, connection, autonomy level
   and approval in one diagram, and how one run flows through them.
3. **[Words ORBIT uses](guide/glossary.md)**: one word per thing.
4. **[Run ORBIT locally](development/local.md)**: a working installation with one
   command. Its worker only simulates runs.
5. **[Your first hour](guide/first-hour.md)**: create an agent and run it twice on the
   simulated worker.
6. **[From the demo to a real run](guide/first-real-run.md)**: add a model and a worker
   for a real harness.

[What works and what was tested](guide/what-works.md) lists what you can use today and what
is still open.

## Use ORBIT

The sections follow what you want to do, not the app's sidebar.

| Section | What it covers |
|---|---|
| **Run work** | [Start work](guide/start-work.md), [executions](guide/executions.md), [approvals](guide/approvals.md), [from an issue to a pull request](guide/issue-to-change.md) and [troubleshooting](guide/troubleshooting.md) |
| **Build** | [Agents](guide/agents.md), [agent teams](guide/agent-teams.md), [skills](guide/skills.md), [guided setup](guide/composer.md), [self-learning proposals](guide/self-learning.md), [tool policies](guide/tool-policies.md), [export and import](guide/portable-export-import.md) and [versions and change review](guide/change-review.md) |
| **Connect** | [Connections](guide/connections.md), [model providers](guide/providers.md), [notifications](guide/outputs.md), [CLI tools](guide/cli-tools.md), the [Kubernetes connector](guide/kubernetes-connector.md), the [Exchange on-premises connector](guide/exchange-connector.md), the [X connector](guide/x-connector.md), [agents over A2A](guide/a2a.md) and the [control-plane MCP server](guide/control-plane-mcp.md) |

A few screens are not one page each: **Review → Changes** is covered by
[versions and change review](guide/change-review.md), **Worker variables** by
[workers and worker setups](guide/worker-profiles.md#worker-variables), and
**Settings → General → Tool policies** by [tool policies](guide/tool-policies.md).

## Administer ORBIT

| Section | What it covers |
|---|---|
| **Workers** | [Workers and worker setups](guide/worker-profiles.md) (including worker variables) and [harnesses](guide/harnesses.md) |
| **Access** | [People](guide/people.md), [access teams](guide/access-teams.md), [roles and permissions](guide/rbac.md), [settings](guide/settings.md), [single sign-on](development/oidc.md) and [licensing](guide/licensing.md) |

## Install and operate

- **[Deployment](development/deployment.md)**: Docker Compose and Kubernetes (Helm).
- **[Kubernetes launcher](development/kubernetes-launcher.md)**: how ORBIT starts workers
  in a cluster.
- **[Backup and upgrade](development/backup-and-upgrade.md)**: what to keep safe, and the
  order of an upgrade and a restore.
- **[Disconnected Kubernetes](development/disconnected-kubernetes.md)**: what an
  installation without internet access depends on.
- **[Installing a license](development/licensing.md)**: offline license install.
- **[Metrics](development/observability.md)**: what ORBIT reports to Prometheus.
- **[Security](security/threat-analysis.md)**: threat model and the [access matrix](security/idor-matrix.md).
- **[Rules for roles and tokens](development/rbac.md)**: what ORBIT checks when roles,
  people and API tokens change.

## For contributors

- **[Architecture](architecture/overview.md)**: components, contracts and [diagrams](architecture/diagram.md).
- **[Develop](development/testing.md)**: testing, the
  [OrbStack test environment](development/orbstack.md), the
  [UI test plan](development/ui-test-plan.md), the
  [design system](development/design-system.md),
  [GitHub support and release checks](guide/github-support.md) and
  [releasing](development/releasing.md). The contributor toolchain is the second part of
  [Run ORBIT locally](development/local.md#part-2-for-contributors).
- **[Decisions](decisions/README.md)**: why ORBIT is built the way it is.
