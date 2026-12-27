# CLI tools: glab and gh

The OpenCode and Pi worker images include `glab` and `gh`. ORBIT still recommends the
connector/broker tools; the CLIs are an opt-in escape hatch.

## Enable per worker setup

- `allowGlab`: inject `GITLAB_TOKEN` / `GITLAB_HOST`
- `allowGh`: inject `GH_TOKEN` / `GH_HOST`

Tokens are injected only when the flag is enabled **and** a GitLab/GitHub connection that
has a stored credential reaches the run: either a connection attached to the Agent Team,
or one bound on the agent itself (so single-agent runs get tokens too). The token is then
visible to any shell/tool in that execution and bypasses broker capability allowlists,
approvals and audit. Use a dedicated least-privilege token and a separate worker setup.

When several connections of one code host reach the run, the first that gives a token counts:
the agent's own connections in their order, then the team's. Token and host always come from
the same connection. A connection that is expired or revoked gives none.

A connection whose allowed actions only read gives no token, because the CLI could write with
it ([ADR 0031](../decisions/0031-connection-limits.md)). `gh` or `glab` then is not logged in.
Allow an action that writes on the connection, or use the connector tools.

## Work under a completion policy

A run whose work source has a completion policy gets no credential for its code host:
every write goes through the broker. A worker whose setup has `allowGh` takes no
such work for GitHub, and one whose setup has `allowGlab` none for GitLab; the work waits for
another worker and the team's **Readiness** card names the setup. Keep setups with these
tokens for work without a policy. See
[Agent teams](agent-teams.md#readiness).

## Usage

```bash
glab auth status
glab mr list
gh auth status
gh pr list
```

Self-hosted GitLab uses `GITLAB_HOST`: the connection's clone or API base as a URL, with
`/api/v4` and a default port dropped and a path prefix kept. GitHub Enterprise uses
`GH_HOST`: the host, and a non-default port, of the connection's API base. A connection
with no base URL leaves the CLI on its default host. When every base URL the connection
sets is refused (not http(s), or it holds credentials, a query or a fragment), the run's
context is refused with 409 and the token is not handed out, so it never reaches the CLI's
default host.
The worker image must contain the binaries — the standard `orbit-worker-opencode` and
`orbit-worker-pi` images do.
