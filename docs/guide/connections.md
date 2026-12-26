# Connections

**Connections** is where you authorise external services for your agents. A **connector** is a
kind of service ORBIT knows about (GitHub, GitLab, Kubernetes and so on) and the
capabilities it offers. A **connection** is one account you have authorised for a
connector: a name, a credential and the capabilities agents may use through it. An agent gets what
both its own list and the connection allow; its autonomy level and approvals decide the
rest. ORBIT enforces this in the platform, not in the prompt. Open **Connections** in the sidebar (`/connections`).

## Which connectors work today

| Connector | State |
|---|---|
| GitHub | Works through ORBIT's tool broker: issues, pull requests, checks, checkout, commit and push |
| GitLab | Works through the tool broker: projects, group issues and boards, issues, merge requests, pipelines, checkout, commit and push |
| Kubernetes | Works through the tool broker; read tools plus restart/delete recovery actions; see [Kubernetes connector](kubernetes-connector.md) |
| Exchange on-premises | EWS tools through the broker: search, read and download attachments from an allowed mailbox, mark read and move, and send, reply and forward; see [Exchange connector](exchange-connector.md) |
| S3 / object storage | Amazon S3 or RustFS; object list/get/put/delete/copy through the broker, with bucket/prefix/size allowlists (`allowedBuckets: ["*"]` permits every bucket the credential can reach) |
| X | `posts.search` hydrates recent posts as untrusted context before a run; `posts.create` publishes posts and replies through the tool broker with a user-context token. See [X connector](x-connector.md) |
| Mock | The demo's local target: a short list of notes the worker keeps in memory (`notes.list`, `notes.create`). It talks to nothing and needs no credential. A created note is gone when the worker restarts. See [Try it with the demo](approvals.md#try-it-with-the-demo) |
| Telegram | Listed with `messages.list` and `messages.send`, but the worker has no implementation for it yet, so an agent cannot use it |
| Generic webhook | Listed with `request.send`, but the worker has no implementation for it yet. A connection can be created and tested, not used by an agent |

Telegram and the generic webhook are not offered with the others. On the Connections page
they sit under **Not for agents yet**; in Connection Studio a link under the services
shows them, together with the mock connector, which is for the demo and for tests. You can still create a connection for Telegram or the
generic webhook and pass its credential to a run
through a [worker variable set](worker-profiles.md#worker-variables).

Connections for GitHub and GitLab also feed the CLI tokens described in
[CLI tools](cli-tools.md).

## Capabilities and effects

The capabilities on a connection are a **limit** ([ADR 0031](../decisions/0031-connection-limits.md)).
An agent can use one only when it is on the agent's own list and on the connection's. The
agent form marks what the connection does not allow, and the connection page names the agents
that ask for more than they get. A change applies to runs that a worker picks up afterwards.

- A connection with **no limit chosen** (made before this rule, or through the API) lets each
  agent use everything on the agent's own list. Its page says so. Once a limit is set you can
  change it, not clear it.
- The limit covers ORBIT's tools. If a worker setup allows `gh` or `glab`, those tools get the
  credential of a connection that allows any change, and can do whatever that credential can.
  A connection that only reads never gives them its credential. A variable set that names a
  connection passes its credential too.

Every capability has an effect, shown on the connection form:

- **Read only** (`read`): looks things up; nothing changes.
- **Change data** (`write`): creates or updates records in the service, such as issues and comments.
- **Publish or send** (`external_side_effect`): pushes branches, opens or merges requests,
  sends messages. Others notice it right away.

The effect, together with the agent's autonomy level and approval mode, decides whether a
call is allowed, needs [approval](approvals.md) or is denied. A capability that is not
allowed on the agent's binding is refused whatever the agent is told. See
[A write is denied](troubleshooting.md#a-write-is-denied).

## Create a connection

To create one, choose **New connection**. Connection Studio shows one section at a time:

1. **Service**: pick the connector. It cannot be changed after creation.
2. **Account**: a **Name** (shown when choosing a connection for an agent or team), a
   "GitLab URL" or "Webhook URL" where the connector needs one, the **Credential**, and
   the connector's own fields (for GitHub, for example, **Allowed repositories** and
   **Default repository**; for Kubernetes the **Namespaces** allowlist, where an empty list
   denies, see [Kubernetes connector](kubernetes-connector.md)). In a list, separate the
   entries with commas: `acme/app, acme/docs`. For GitHub and GitLab an empty list is no
   limit: agents can reach every repository the credential can.
3. **Capabilities**: tick what agents may do, grouped as Read only, Change data and
   Publish or send, with **Allow all** or **Clear** per group. With nothing ticked the form
   shows "Nothing allowed yet", and a new connection cannot be saved: allow at least one.
4. **Advanced**: the raw configuration as JSON. GitLab's limits are set here:
   `"allowedProjects": ["group/project"]`, `groupId` and `allowedGroups` (group tools may
   only use these two). A limit that is not a list is refused. Never put secrets there; use
   the credential.
5. **Access control**: owner team and visibility ([access teams](access-teams.md)).

The connection's page shows the limit under **Allowed repositories** or **Allowed
projects**, and says "Any repository" or "Any project" when there is none.

Credentials are write-only. The credential is stored encrypted and is never shown again.
When you edit a connection, a stored credential shows as stored; leave the field empty to
keep it or type a new one to replace it. Connections can also be imported and exported
without credentials ([Export and import](portable-export-import.md)).

## Use a connection in an agent

To give an agent a connection, open Agent Studio, go to **Connectors and skills**, tick the
connector, choose the **Connection**, and tick the **Allowed capabilities**. A binding
without a connection is refused when you save. Capabilities that are not ticked are denied.
The same connector can be bound more than once on one agent with **Add another
connection**; every binding of that connector then needs a unique **Tool alias** (1–24
lowercase letters, digits or underscores, starting with a letter). The alias is part of
the tool name: `kubernetes_prod_pods_list` instead of `kubernetes_pods_list`. A single
binding without an alias keeps the unaliased name. Tool policies that match by tool name
use the aliased name.

Agent teams can also attach connections for all their steps
([Agent teams](agent-teams.md)). In a native team, helper agents use their own bindings
only when the team enables **Give helper agents their own connectors**; the helpers'
binding aliases must be unique across the team.

## Test a connection

A connection page (`/connections/<id>`) has **Test**, **Edit**, **Export as YAML** and
**Remove connection**. **Test** shows to people who may use the connection, **Edit** and
**Remove connection** to people who may change it. A connection that an agent, agent team, worker variable set, worker
setup or responsibility still uses cannot be removed: the page names them (the API answers
`409` with them in `details`, path `usedBy`). **Test** contacts the service with the stored credential:

- GitHub and GitLab: a request to `<baseUrl>/user`.
- Generic webhook: a `HEAD` request to the URL.
- Kubernetes: lists the namespaces the credential can see.
- Exchange: a one-item search of the mailbox's inbox over EWS.
- S3: lists the buckets the credential can see; if that is refused, lists the objects in
  the default bucket or the first named allowed bucket.
- Mock: always passes.
- Any other connector: "ORBIT cannot test <connector> connections yet". The credential is
  checked the first time an agent uses it, and the status does not change.

The result is advisory. A failed test marks the connection "Check failed" and shows "The
last check failed", but agents can still use it; fix the URL or credential, then test
again. A passing test shows "Connected". A new connection starts as "Not checked". Only
a connection whose status is `expired` or `revoked` gives no credential to a run and is
refused when an agent tries to use it. Nothing in ORBIT sets or clears these two statuses, a
test does not either: make a new connection. Test
requests go through the outbound network policy
([Providers](providers.md#outbound-network-policy)).

Testing needs the `connections:write` permission and use of the connection, because it
sends the stored credential. When you edit a connection's `baseUrl`, `cloneBaseUrl`, `url`,
Kubernetes `apiServer`, Exchange `ewsUrl` or S3 `endpoint`, enter the credential again in
the same save: ORBIT does not send a stored credential to a new endpoint. The same fields
are checked against the outbound network policy when the connection is saved.

## X search vs posting auth

X recent search (`posts.search`) works with an app-only bearer token. Publishing
(`posts.create`) does not: posting and replies require a **user-context** token with the
`tweet.write` scope (OAuth 2.0 user context or OAuth 1.0a user context). Store the user
access token as the connection credential; if X returns 401/403, ORBIT reports that a
user-context token with `tweet.write` is required and never echoes the credential. See
[X connector](x-connector.md) for setup and the opt-in live check.

## Find connections

**Your connections** lists every connection you can see, with a search field, a status filter
(All, Blocked, Check failed, Not checked, Connected; Blocked shows only when a connection is
expired or revoked), **Filters** for team and access, and a sort. **Needs attention** is the
default sort: blocked connections first, then failed checks, then connections without a stored
credential, then unchecked ones. The search, filters and sort are kept in the address, so a view
can be linked and survives the back button.

Each row shows the capabilities the connection allows, counted riskiest first (publish or
send, change data, read only; a capability the catalogue does not describe is counted as
"unknown effect"), why the last check failed, and **Used by**: the agents, agent teams,
worker variable sets, worker setups and responsibilities that use it (a variable set also
when it names the connection's stored credential). These are the same ones that stop it
being removed. Ones you cannot see are counted, not named; responsibilities are named
without a link.

Select rows to change their access in bulk. Only rows in the current view are changed, and
only in what you choose: visibility and owning team stay as they are until you pick another.

Once you have a connection, the catalogue folds into **Connect another service** under the
list. Its count is the number of services agents can use.

## Remove a connection

With write permission and manage access, check usage and remove active bindings.
Finish or cancel queued and running executions, including those waiting for approval.
An archived agent alone does not block deletion. Its versions, past runs and audit
history keep their original identifiers. Restoring it cannot restore a deleted
connection. Starting or replaying a version with that binding fails preflight.
Select another connection and save a new version before starting work.

Deletion removes the locally stored credential when no other resource owns it.
Revoke the token separately at the provider, especially if workers already received it.

## API

- `GET /api/v1/connectors`: the connector catalog with capabilities and effects.
- `GET/POST /api/v1/connections`, `PATCH/DELETE /api/v1/connections/{id}`: listing needs
  `connections:read`; creating and changing need `connections:write` plus manage access.
- `POST /api/v1/connections/{id}/test`: returns `supported`, `ok`, `latencyMs` and a
  `message`. `supported: false` means the connector has no probe. A failed test stores the
  message as the connection's `lastCheckMessage` (at most 500 characters); a passing test
  clears it. It is never part of an export.
- `GET /api/v1/connections/usage`: for each connection in use, `usedBy` (`kind` is `agent`,
  `agent_team`, `environment`, `worker_profile` or `responsibility`, with `id` and `name`)
  and `hidden`, the number of users the caller may not see. Needs `connections:read`.
- `agentTools` on each connector is `true` when agents can call it as tools through the
  broker.
