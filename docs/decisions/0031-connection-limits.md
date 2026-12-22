# 0031 — A connection limits what agents do through it

Status: accepted (#966). Replaces one line of
[ADR 0009](0009-agent-teams-and-connector-capabilities.md): "Connection `scopes` remain
informational."

## Context

A connection carries a list of capabilities. Until now it was a note: an agent with
"Create issue" on its own list could create issues through a connection that listed only
"Get issue". People read the list as a limit, and the person who owns a credential is often
not the person who writes the agent.

## Decision

Decided by the product owner on 2026-12-22: the list is a limit.

- An agent gets a capability only when its own list **and** the connection's list have it.
  Autonomy, approvals and tool policy still decide what happens with it.
- The control plane narrows the run where it builds the worker's context, so the limit holds
  for every worker version and for a connection a team shares. A proposed commit, push or
  issue change is checked against the list again when it is carried out.
- A change applies to runs a worker picks up afterwards.
- **A connection without a list has no limit of its own**, and its page says so. Connections
  made before this decision, by the API or by the demo may have none; reading that as
  "nothing allowed" would stop their agents without a warning. The API refuses to empty a
  list that has entries, because that would widen access.
- A connection whose list only reads does not give its credential to `gh` or `glab`, which
  could write with it outside the broker.

## What it does not cover

- A worker setup that allows `gh` or `glab` still hands them the credential of a connection
  that allows any change. Those tools can do whatever that credential can.
- A variable set that names a connection passes its credential on purpose.
- What ORBIT does itself with a connection, such as reading a team's issue queue or
  synchronizing an issue, follows the team's settings, not this list.

The credential's own permissions stay the hard limit outside ORBIT.

## Consequences

- An agent can lose capabilities on upgrade when it asked for more than its connection
  lists. The connection page names those agents, and the agent form marks the capabilities.
- Saving an agent that asks for more is still possible: the connection may be widened later.
- When a connector gains a capability, a connection with a list does not allow it until
  someone adds it.
