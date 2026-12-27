# Settings

Settings is where you configure this installation: general policies, how people sign in,
and the license. Open **Settings** in the sidebar. It holds everything that is set
up once, as tabs: **Workers** ([workers](worker-profiles.md)), **Access**
([people](people.md)), **General** (`/settings`), **Sign-in** (`/settings/sign-in`),
**License and installation** (`/settings/installation`) and **Audit log** (`/logs`). You see
the tabs your role can open. **Settings** opens on Workers if you can manage them, and on
General otherwise. A warning mark beside **Settings** means no worker is online, so
nothing can run. Changing General or Sign-in needs the `settings:write` permission, which
only owners and custom roles that include it have ([roles](rbac.md)).

Three policy editors have their own pages, linked from **General**:
[Tool policies](/settings/tool-policies), [Auto mode](/settings/auto-mode) and
[Self-learning](/settings/self-learning). Old links
still work: `#sign-in`, `#installation`, `#auto-mode`, `#self-learning` and `#audit` open
their pages, and `#policies` opens General.

Other things that used to live here have moved:

- **People, roles, access teams and the access policy** are under **Settings → Access**
  ([People](people.md), [Access teams](access-teams.md), [roles](rbac.md)).
- **Your own account and API tokens** are under **Your account** in the user menu
  ([below](#your-account)).

Old links still work: `#account` and `#tokens` open `/account`, and `#members` opens
`/access`.

| Page | To see it | To change it |
|---|---|---|
| Settings → General | `settings:read` | `settings:write` (weakening change review or turning auto mode on: full authority) |
| Settings → Sign-in | `settings:write` | `settings:write` (an Owner for the fields that decide whom ORBIT trusts) |
| Settings → License and installation | `settings:read` | not editable here |
| Audit log (`/logs`) | `audit:read` | not editable |

## Sign-in

**Sign-in** configures OpenID Connect so people sign in with
your identity provider (Keycloak, Dex, Okta and others). It first says whether OIDC sign-in
is active on this installation. The form has Issuer URL, Client ID, Redirect URI, Default
role (given on first sign-in), "Create users on first sign-in", and under "Advanced
settings" Scopes, Audience, JWKS URL and Identity claim. Choose **Save sign-in settings**.

The settings are stored by ORBIT and merged over the environment values **when the API
starts**, and only when the API runs in OIDC mode (`ORBIT_AUTH_MODE=oidc`). Saving does not
switch sign-in to OIDC by itself and does not change a running API: restart the API to apply
saved settings. A saved issuer left empty keeps the environment's settings: the page then
shows those, and saving from it stores them with the issuer. See
[Single sign-on](../development/oidc.md) and
[group to team sync](../development/oidc-team-sync.md). OIDC role mappings accept only the
built-in roles; the group mappings themselves are edited under
[Settings → Access → Policy](people.md#access-policy).

## General

**General** holds the installation defaults and links to the policy pages.

- **Installation default harness**: used when nothing else names a harness:
  not the run request, not the trigger and not the agent's stored harness (for example a
  scheduled run whose trigger has no harness). It is one setting for the whole installation,
  not per organization. The menu offers "No default (require an explicit choice)" and the
  available harnesses (scaffolded and planned ones cannot be chosen), and saves as soon as
  you choose. It is shown only with `settings:write`. The setting is
  `GET/PUT /api/v1/settings/harness`.
- **Tool policies** (`/settings/tool-policies`): rules that ask for approval before a tool
  call, or refuse it. See [Tool policies](tool-policies.md).
- **Auto mode** (`/settings/auto-mode`): optional control-plane Layer 5 decision model for
  tool calls in the default-ask band. Choose the protocol (OpenAI-compatible or System
  One), provider, model from the provider's catalog (or enter one when the catalog is
  empty), fallback (`ask` or `deny`), timeout, output-token limit and per-execution
  call/token budgets. Use **Test connection** to verify the saved or draft configuration,
  and review recent classifier decisions on the same page. Turning it on, or changing the
  protocol, provider or model while it is on, needs full authority (an Owner, or a custom
  role with every permission). See [Tool
  policies](tool-policies.md#auto-mode-layer-5-decision-model).
- **Self-learning** (`/settings/self-learning`): analyze completed runs and generate
  instruction-only improvement proposals. ORBIT can apply them automatically, but only while
  change review is off. Disabled by default; see [Self-learning](self-learning.md).
- **Change review**: whether changes to agent configurations and skills must be proposed
  and approved ("Nothing (off)", "Changes made with API tokens", "All changes"), and
  whether a different person must approve. Everyone can read it. `settings:write`
  reviews more; reviewing fewer changes, or letting authors approve their own, needs full
  authority (an Owner, or a custom role with every permission). See
  [Versions and change review](change-review.md).

The "require a different approver" approvals policy is not in the web app yet; set it with
`PUT /api/v1/settings/approvals` ([Approvals](approvals.md#require-a-different-approver)).

Whether ORBIT starts work that has to leave a stored report (a work contract that requires
`artifact_stored.v1`) is not in the web app either. It is off by default. Turn it on when
every API replica and worker runs a release that has the setting, and turn it off before you
roll back. Only an Owner can change it, for the whole installation:

```bash
curl -X PUT "$API/api/v1/settings/work" \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"runStoredReports": true}'
```

## Demo data

A fresh installation can be seeded with demo data (`ORBIT_SEED_DEMO`, on in the local
quick start): the agents "Demo: Notes Keeper" and "Demo: Research Assistant" and the
connection "Demo notes". **Settings → General → Demo data** lists what is still there and
has one button, **Remove demo data**. It needs `settings:write`, `agents:write` and
`connections:write`; the Owner role has all three. A role that lacks one of them reads
which one in place of the button.

The button removes exactly the seeded agents, with their runs, approvals and triggers,
and the seeded connection. Nothing else you made is removed, also not an agent you gave a
similar name. A demo agent you changed is still a demo agent and goes too, with its runs:
make your own agent for work you want to keep. Three things can stop it:

- A demo run is still active, for example because it waits for an approval. Decide or
  cancel it first. Nothing is removed until then.
- An agent team, a worker setup limited to a demo agent, or a responsibility uses a demo
  agent. Take the demo agent out of it first. Nothing is removed until then.
- An agent of yours uses the "Demo notes" connection. The demo agents are removed and the
  connection stays. Use the button again when nothing uses the connection.

Removed demo data does not come back when the API restarts. The section disappears when
no demo data is left. Over the API: `GET` and `DELETE /api/v1/settings/demo`.

## License and installation

- **License**: tier, customer, expiry and grace period, licensed features, usage against
  limits (seats, agents, workers, executions per day) and warnings. Without a valid license
  the tab shows "Community edition". See [Licensing](licensing.md).
- **This installation**: version, API version, environment, sign-in mode and which features
  are enabled.

## Audit log

The audit log is the **Audit log** page (**Settings → Audit log**, `/logs`). It lists who
changed what in this organization, newest first: changes to agents, connections, roles,
tokens and more, and what agents did outside ORBIT. It needs `audit:read`, which Owner and
Admin have.

What a row shows:

- The changed item: the name recorded with the change, else its current name, else the
  start of its id.
- For an agent's action, also the agent, the action and the connection. **Open the run**
  leads to the run. An action a person rejected, or nobody answered, says so and is not
  called failed.
- **Details**: the action, the full target id, the request id and the recorded metadata.

Filters and paging:

- **Show** limits the list to one kind of activity, **Person** to part of an email address
  and **Period** to a time.
- **Load older activity** pages back 25 entries at a time.
- The **Access teams** filter shows access-team changes (`access_team.created`,
  `access_team.updated`, `access_team.deleted`, `access_team.member_changed`). Older entries
  keep the `team.*` action, which Agent Teams also use.
- People changes are `user.created`, `user.deactivated`, `user.reactivated` and
  `user.role_changed`.

Entries are kept indefinitely unless `ORBIT_AUDIT_RETENTION_DAYS` is set to a number of days
(Helm `platform.auditRetentionDays`); then older entries are deleted.

## Your account

**Your account** (`/account`, in the user menu at the bottom of the sidebar) is for every
signed-in user:

- **Account**: your name, email, organization, organization role, how you signed in, and
  what your role can do.
- **API tokens** (needs `settings:write`, among the built-in roles only an Owner): tokens
  that let CI, scripts and other clients call the ORBIT API as you.
  Send one as a bearer token in the `Authorization` header. Choose **New token**, enter a
  **Name** that says what will use it (for example `ci-deploy`) and choose **Create token**.
  The page then shows "Copy your new token now": the value is shown once and cannot be read
  again. A token can do whatever your role can do; its permissions never exceed yours, and
  demoting you narrows your tokens immediately ([roles](rbac.md#api-tokens)). To restrict
  scopes or set an expiry (`expiresInDays`), create the token through the API. **Revoke**
  removes a token after you confirm "Revoke token". Listing tokens needs `settings:read`
  (owners and admins see everyone's tokens through the API); creating and revoking them
  needs `settings:write`.
- **Sign out**.

## API

- `GET /api/v1/me`, `GET /api/v1/organizations/current`
- `GET/POST /api/v1/api-tokens`, `DELETE /api/v1/api-tokens/{id}`
- `GET/PUT /api/v1/settings/oidc`, `/settings/access`, `/settings/harness`,
  `/settings/approvals`, `/settings/auto-mode`, `/settings/work`
- People and roles (see [People](people.md)): `GET/POST /api/v1/users`,
  `PATCH /api/v1/users/{id}`, `POST /api/v1/users/{id}/deactivate|reactivate`,
  `GET/POST /api/v1/roles`, `PATCH/DELETE /api/v1/roles/{id}`
- `GET /api/v1/license`, `GET /api/v1/meta`
- `GET /api/v1/audit-logs`: query `limit` (25 by default, 1 to 500), `before_id` (the
  previous page's `nextCursor`), `action` (exact, such as `agent.deleted`), `area` (the
  action family before the first dot, such as `agent` or `team_run`), `actor` (part of the
  email address of the person who acted), `since` and `until` (when it was recorded)
