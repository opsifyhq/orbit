# How ORBIT fits together

ORBIT stores your agents, hands each run to a worker you control and checks every
outside action against the agent's permission level. A person approves the actions that
need it, and ORBIT keeps the history of every run. Read [Concepts](concepts.md) first: it
shows the parts in one diagram and follows one run through them.

New to ORBIT? Start with [Run ORBIT locally](../development/local.md). Then read, in this
order, [Your first hour](first-hour.md), [From the demo to a real run](first-real-run.md)
and [From an issue to a pull request or merge request](issue-to-change.md). When something
does not work, open [Troubleshooting](troubleshooting.md).

The table lists every guide page by topic. For design rationale see
[architecture](../architecture/overview.md) and [decisions](../decisions/README.md).

| Topic | Page |
|---|---|
| The parts and how one run flows | [concepts.md](concepts.md) |
| The words ORBIT uses | [glossary.md](glossary.md) |
| A first agent and two runs, without a model key | [first-hour.md](first-hour.md) |
| From the demo to a real model and worker | [first-real-run.md](first-real-run.md) |
| From an issue to a pull request or merge request | [issue-to-change.md](issue-to-change.md) |
| What works and what was tested | [what-works.md](what-works.md) |
| When something does not work | [troubleshooting.md](troubleshooting.md) |
| Start work: who, what, when, where | [start-work.md](start-work.md) |
| Executions, timeline and team runs | [executions.md](executions.md) |
| Approvals queue and four-eyes | [approvals.md](approvals.md) |
| Agents, models, autonomy, memory | [agents.md](agents.md) |
| Agent Teams, queues and multi-repo runs | [agent-teams.md](agent-teams.md) |
| Worker setups, launcher, sizing, worker variables | [worker-profiles.md](worker-profiles.md) |
| Harnesses, implementation status and health | [harnesses.md](harnesses.md) |
| Skills and script materialization | [skills.md](skills.md) |
| Guided setup / composer | [composer.md](composer.md) |
| Self-learning proposals | [self-learning.md](self-learning.md) |
| Settings tabs, your account and API tokens | [settings.md](settings.md) |
| People: add, deactivate, roles, access policy | [people.md](people.md) |
| Roles, permissions and RBAC | [rbac.md](rbac.md) |
| Access teams and resource sharing | [access-teams.md](access-teams.md) |
| Offline enterprise licensing | [licensing.md](licensing.md) |
| Tool policy and approvals | [tool-policies.md](tool-policies.md) |
| Notifications (webhooks, Slack, Mattermost, Telegram, S3, email) | [outputs.md](outputs.md) |
| Connectors and connections | [connections.md](connections.md) |
| Kubernetes connector (inspection and recovery actions) | [kubernetes-connector.md](kubernetes-connector.md) |
| Exchange on-premises connector (EWS mail) | [exchange-connector.md](exchange-connector.md) |
| X connector (search posts, publish a post) | [x-connector.md](x-connector.md) |
| Agents over A2A | [a2a.md](a2a.md) |
| Control-plane MCP server | [control-plane-mcp.md](control-plane-mcp.md) |
| CLI tools (glab/gh escape hatch) | [cli-tools.md](cli-tools.md) |
| Providers and models | [providers.md](providers.md) |
| Versions and change review | [change-review.md](change-review.md) |
| Portable export/import (YAML, SKILL.md, bundles) | [portable-export-import.md](portable-export-import.md) |
| GitHub release checks, for maintainers | [github-support.md](github-support.md) |
