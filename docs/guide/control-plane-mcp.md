# Control-plane MCP server

`orbit-mcp` is an optional MCP server for external clients such as Claude Desktop, Cursor,
VS Code or another agent. With it a client can inspect ORBIT and, in operator mode, start
and cancel runs. It is **not** the worker tool broker.

| Interface | Purpose |
|---|---|
| `orbit-worker mcp-broker` | Tools available to a harness inside one execution |
| `orbit-mcp` | Inspection and, in operator mode, starting and cancelling runs from an external MCP client |

Each tool is one call to the public ORBIT HTTP API, made with the caller's own bearer token.
The API's permission, access, autonomy, approval, quota and audit rules apply exactly as
they do for the web app. `orbit-mcp` adds no execution path, holds no credentials of its own,
and never returns secrets, provider keys, worker tokens or connection credentials.

## Modes

| Mode | Tools | How to enable |
|---|---|---|
| `read-only` (default) | `agents_list`, `agents_get`, `teams_list`, `teams_get`, `executions_list`, `executions_get`, `executions_events`, `team_runs_list`, `team_runs_get` | Default |
| `operator` | The read-only tools plus `executions_start`, `executions_cancel`, `team_runs_start`, `team_runs_cancel` | `ORBIT_MCP_MODE=operator` |

In read-only mode the write tools are not listed, and calling one is refused before
anything reaches the API. Operator mode is a second gate on the MCP side; the API token's
scopes remain the control.

Runs are asynchronous. A start tool returns at once with the execution or team-run id and
an idempotency key; poll `executions_get`, `executions_events` or `team_runs_get` for
progress. Calling a start tool again with the same `idempotencyKey` returns the first run
instead of starting another. When the client leaves the key out, `orbit-mcp` generates one
and returns it.

What the start tools cannot do, on purpose: choose a harness, placement or skills,
auto-approve, decide approvals, or rerun. Actions that need approval wait for a person in
ORBIT, as they do for any other run.

## Create a token

The client acts as the person who created its token. Creating a token needs
`settings:write`: among the built-in roles only an Owner has it, and nobody can create a
token for somebody else. For a client that should not act as an Owner, give a separate
account a [custom role](rbac.md#custom-roles-enterprise) with `settings:write` and the
scopes below (custom roles need a license), and create the token signed in as that account.
Without custom roles, an Owner's token with limited scopes is the only way.

**API only:** limit the scopes. The **New token** dialog under **Your account → API tokens**
asks only for a name, and its token can do whatever your role can do. A token cannot get a
scope its owner does not hold:

```bash
curl -X POST "https://orbit.example.com/api/v1/api-tokens" \
  -H "Authorization: Bearer <your-token>" \
  -H 'content-type: application/json' \
  -d '{"name":"mcp-read-only","scopes":["agents:read","executions:read","harnesses:read"],"expiresInDays":90}'
```

The answer shows the new token once. `expiresInDays` is optional (1 to 3650); leave it
out for a token that does not expire. See
[Your account](settings.md#your-account).


| Mode | Scopes |
|---|---|
| `read-only` | `agents:read`, `executions:read`, `harnesses:read` (team runs are read with this scope) |
| `operator` | The read-only scopes plus `executions:create` and `executions:cancel` |

A token's scopes are always limited by its owner's current role, and every call also
passes the normal per-resource access checks (private agents and teams stay private).
Do not use a shared admin token.

## Run it locally (stdio)

Build the binary from a checkout, or copy it out of the `orbit-api` image:

```bash
cargo install --locked --path services/mcp
```

```bash
docker create --name orbit-mcp-copy ghcr.io/opsifyhq/orbit/orbit-api:<version>
docker cp orbit-mcp-copy:/usr/local/bin/orbit-mcp ./orbit-mcp
docker rm orbit-mcp-copy
```

The image binary is built for Linux. On macOS or Windows, use `cargo install`.

| Variable | Meaning |
|---|---|
| `ORBIT_API_URL` | ORBIT base URL, for example `https://orbit.example.com` (default `http://localhost:8080`) |
| `ORBIT_API_TOKEN` | The scoped API token (stdio only) |
| `ORBIT_MCP_MODE` | `read-only` (default) or `operator` |
| `ORBIT_MCP_MAX_OUTPUT_BYTES` | Cap on one tool result, 4096 to 1048576 (default 65536) |

The client examples below follow each client's documented configuration format. Only the
protocol was tested (with a scripted client over stdio and HTTP); check your client's
current documentation if a field has changed.

### Claude Desktop

In `claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "orbit": {
      "command": "/usr/local/bin/orbit-mcp",
      "env": {
        "ORBIT_API_URL": "https://orbit.example.com",
        "ORBIT_API_TOKEN": "orbit_sk_...",
        "ORBIT_MCP_MODE": "read-only"
      }
    }
  }
}
```

### Claude Code

```bash
claude mcp add orbit --env ORBIT_API_URL=https://orbit.example.com --env ORBIT_API_TOKEN=orbit_sk_... -- /usr/local/bin/orbit-mcp
```

### Cursor and VS Code

Cursor reads `.cursor/mcp.json` (or `~/.cursor/mcp.json`) with the same `mcpServers`
shape as Claude Desktop. VS Code reads `.vscode/mcp.json`:

```json
{
  "servers": {
    "orbit": {
      "type": "stdio",
      "command": "/usr/local/bin/orbit-mcp",
      "env": {
        "ORBIT_API_URL": "https://orbit.example.com",
        "ORBIT_API_TOKEN": "orbit_sk_..."
      }
    }
  }
}
```

## Run it as a service (Streamable HTTP)

`orbit-mcp http` serves the MCP Streamable HTTP transport at `/mcp`. Without an argument
the transport comes from `ORBIT_MCP_TRANSPORT` (`stdio` or `http`, default `stdio`); an
argument wins over the variable. The server is stateless: no sessions and no
server-to-client stream. It reads no token from its environment; every
request must carry the caller's own `Authorization: Bearer orbit_sk_...` header, which is
forwarded to the API and never logged. Requests without one get `401`.

| Variable | Meaning |
|---|---|
| `ORBIT_MCP_HTTP_ADDR` | Listen address (default `127.0.0.1:8091`) |
| `ORBIT_MCP_ALLOWED_ORIGINS` | Comma-separated browser origins to accept. A request with any other `Origin` header gets `403`; native clients send none |

`ORBIT_API_URL`, `ORBIT_MCP_MODE` and `ORBIT_MCP_MAX_OUTPUT_BYTES` work as for stdio.

On Kubernetes, enable it in the Helm chart. It runs from the `orbit-api` image:

```yaml
mcp:
  enabled: true
  mode: read-only     # or operator
  ingress: true       # route https://<ingress host>/mcp to it
```

A client then connects to `https://orbit.example.com/mcp` with an `Authorization` header,
for example in VS Code:

```json
{
  "servers": {
    "orbit": {
      "type": "http",
      "url": "https://orbit.example.com/mcp",
      "headers": { "Authorization": "Bearer ${input:orbit-token}" }
    }
  },
  "inputs": [
    { "id": "orbit-token", "type": "promptString", "description": "ORBIT API token", "password": true }
  ]
}
```

Expose it only over TLS. The server does not implement MCP's OAuth authorization flow,
so clients that only support OAuth for remote servers cannot use the HTTP transport; use
stdio with them.

## Output limits

Lists default to 20 items (100 at most) and timelines to 100 events (500 at most). A list
larger than `ORBIT_MCP_MAX_OUTPUT_BYTES` is cut to the items that fit. The next cursor is
then removed, so a client cannot skip the cut items, and the result says which `limit`
pages without gaps. A single record that is too large (a long result or log line) keeps
its shape with long text fields shortened, and a `truncated` field says so; read the run
in ORBIT for the full text. API errors are reduced to the error code, message and request
id.

## Audit

Runs started and cancelled through `orbit-mcp` are recorded like any other API call
(`execution.requested`, `execution.cancel_requested`, `team_run.started`,
`team_run.cancelled`). Audit entries made with an API token record the token's id
(`tokenId`), and every entry records the client the caller reported (`client`, from the
`User-Agent` header; `orbit-mcp` sends `orbit-mcp/<version>`). The client name is
reported by the caller, not proven; the token id is what identifies the caller.

## Protocol support

`orbit-mcp` implements the MCP revisions 2025-11-25, 2025-06-18, 2025-03-26 and
2024-11-05, and answers with the client's revision when it is one of these. The stateless
2026-07-28 revision, which removes the `initialize` handshake, is not implemented yet.
JSON-RPC batches are accepted. Only tools are offered; there are no resources, prompts or
subscriptions.

## Not included

Creating or changing resources, deciding approvals, reruns and the team queue are
deliberately absent. [A2A](a2a.md) is a separate interface.
