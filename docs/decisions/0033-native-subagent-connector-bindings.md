# 0033 — Native team subagents use their own connector bindings

Status: accepted (#982). Builds on [ADR 0009](0009-agent-teams-and-connector-capabilities.md)
(connector capabilities), [ADR 0018](0018-worker-tool-palette.md) (worker tools), and
[ADR 0031](0031-connection-limits.md) (connections limit what agents do through them).

## Context

A native Agent Team runs one execution: the primary agent runs in one harness process
and the remaining agents become OpenCode subagents with their own instructions, model
and permission rules. Only the primary agent's connector bindings were loaded into the
execution. A helper agent's `spec.connectors` were ignored, and the broker served at most
one binding per connector type because tool names carried only the connector slug
(`kubernetes_pods_list`). A native team could therefore not have one helper act on one
Kubernetes cluster and another helper on another cluster.

## Decision

### Aliased bindings

`ConnectorBinding` has an optional `alias`, a short lowercase tool-name segment
(`^[a-z][a-z0-9_]{0,23}$`). A binding's tool prefix is the connector slug, or
`connector_alias`. Tool names are `<prefix>_<capability>` (`kubernetes_prod_pods_list`).
A connector type may be bound more than once on one agent only when every binding of that
type has a unique alias. Existing single-binding agents keep their unprefixed tool names.

### Native teams opt in

A native team definition has `nativeSubagentConnections`, default `false`. With it off,
a helper agent that binds connectors is refused at team save and at run start rather than
silently doing less; this prevents existing teams from gaining tools on upgrade. With it
on, the control plane resolves the primary agent's, every helper's and the team's shared
connections.

- Bindings of one connector type across the team's agents must have unique aliases; the
  same team-wide connection cannot reuse a connector type an agent already binds.
- The resolved bindings and per-helper allowed tool prefixes are computed server-side and
  frozen in the execution context; the worker context API and connection-lease route use
  the same resolved set.
- The primary agent may use its own bindings plus shared team connections. A helper may
  use its own bindings plus shared team connections. Another agent's tools are denied.

### Enforcement

The broker serves every resolved binding; `ToolSpec.binding` identifies the connection
for leases, grants, policy, approvals, audit and redaction. OpenCode enforces the split
before a call: its V2 `permissions` rules match MCP tool actions as `<server>_<tool>`
(`orbit_<tool>` for the ORBIT server). The primary agent's `opencode.json` denies actions
outside its bindings; each helper's agent file allows its own actions and denies every
other connector tool in the execution. The V2 permission documentation defines matching for
`<server>_<tool>` actions and last-match-wins ordering. The repository's contract tests pin
the generated rules. If a pinned OpenCode version cannot enforce this, the configuration
must fail closed; no split relies on the model obeying instructions.

Evidence so far: OpenCode 2.4.3 loads these rules (`opencode debug agents` shows them on the
primary and helper agents). The worker images pin 2.3.0, for which nothing was verified, and
there is no version check that fails closed. Still to do: a test with a scripted model in
which a helper on the pinned version calls a tool outside its bindings and is refused.

Autonomy and approvals stay at execution/team level; the binding's capability allowlist
and connection scope limit what each tool can do, and tool calls/approvals name the
connection or aliased tool.
