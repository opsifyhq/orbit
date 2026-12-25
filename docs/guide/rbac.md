# RBAC

Organization roles decide what someone may do anywhere in the organization. Manage them
under **Access**: [People](people.md) assigns a role to each person, and **Roles**
(`/access/roles`) explains the built-in roles and holds custom roles. Access teams have
their own team roles (Manager, Contributor, Read-only), described in
[access teams](access-teams.md#team-roles).

## What each role can do

Every person has one role: a built-in one (Owner, Admin, Operator or Viewer) or a
[custom role](#custom-roles-enterprise). **Settings → Access → Roles** shows this same table for the
built-in roles.

| Can they… | Owner | Admin | Operator | Viewer |
|---|---|---|---|---|
| Create and edit agents | Yes | Yes | Yes | No |
| Run agents | Yes | Yes | Yes | No |
| Approve actions | Yes | Yes | No | No |
| Add people | Yes | Yes | No | No |
| Add connections | Yes | Yes | Yes | No |
| Add model providers | Yes | Yes | No | No |
| Build agent teams | Yes | No | No | No |
| Manage workers | Yes | No | No | No |
| Set up notifications | Yes | No | No | No |
| Change settings | Yes | No | No | No |
| Read the audit log | Yes | Yes | No | No |

Only an Owner can build agent teams, manage workers, set up notifications and change
settings. An Admin cannot. This is by design. Anyone who can run agents can also run an
agent team that already exists.

The table is about the role. One agent, skill or connection adds its own rule: only its
owner, a lead of the team that owns it, an Owner or an Admin can change, pause, archive
or delete it. An Operator who opens somebody else's agent can read and run it; the
buttons that change it are not shown, and its edit page says who can.

An Admin can add people and change their roles, but only an Owner can make someone an
Owner.

## Which role should I give?

- **Someone who approves what agents ask to do: Admin.** Operator is not enough: an
  Operator builds and runs agents but cannot approve their actions. An Admin can also add
  people, add model providers and read the audit log.
- **Someone who builds and runs agents: Operator.** They create and edit agents, run them
  and add connections. They need an Owner to set up a worker for the agents to run on, to
  set up notifications and to build or change an agent team. They need an Admin or Owner
  to approve actions and to add a model provider.
- **Someone who only reads results: Viewer.** They see agents, executions and results and
  change nothing.

Give Owner to the few people who look after the installation. Only an Owner can manage
workers, notifications, agent teams and settings.

## Built-in roles

The same roles as permission codes, for custom roles and the API.

| Role | Permissions |
|---|---|
| `owner` | all permissions |
| `admin` | all except `settings:write` (includes `members:write`: managing people) |
| `operator` | `agents:read/write`, `executions:read/create/cancel`, `harnesses:read`, `providers:read`, `connections:read/write`, `triggers:write`, `settings:read`, `members:read` |
| `viewer` | `agents:read`, `executions:read`, `harnesses:read`, `providers:read`, `connections:read`, `settings:read`, `members:read` |

Operators and viewers cannot decide approvals (`approvals:decide`), read the audit log
(`audit:read`) or manage providers (`providers:write`); admins can. Skills are managed
with `agents:write`. `approvals:decide` together with `agents:write` also approves and
rejects proposed changes to agents and skills ([change review](change-review.md)).

`settings:write` is not limited to "platform settings". It also gates worker setups,
launches and worker tokens, agent team create/update/delete, notifications, tool policies,
worker variables, creating, renaming and deleting access teams, changing a resource's
visibility (`/sharing`), API tokens (create and revoke), custom roles, the access policy
and sign-in group mappings under **Settings → Access → Policy**, and the settings under **Settings**
(sign-in, default harness, approvals policy). The
built-in Admin and Operator roles cannot do these things; owners can, and so can a custom
role that includes `settings:write`. Per-resource manage checks (owner, team Manager,
owner/admin) apply on top. Strict team isolation, the approval and work settings and the
OIDC trust fields need every permission: an Owner, or a custom role that grants all of
them.

People and access team members are not behind `settings:write`. Adding, deactivating and
reactivating people and changing their organization role need `members:write`, which the
built-in Admin holds. Changing an access team's members needs `members:read` plus being
that team's Manager or an organization owner/admin.

Permissions are checked in handlers with `auth.require(Permission::…)`. The platform
evaluates them from the stored role; custom roles carry an explicit permission array.

## Custom roles (enterprise)

**Settings → Access → Roles** lists the built-in roles with what each can do, and the organization's
custom roles with their permissions grouped by area (agents and runs; models, harnesses and
connections; administration). Creating and editing custom roles needs the `custom_roles`
license feature; without it the page says custom roles are a licensed feature. You cannot
give a custom role a permission you do not hold.

`GET/POST /api/v1/roles`, `PATCH/DELETE /api/v1/roles/{id}`; mutations require
`settings:write` and the `custom_roles` license feature. Built-in role names are reserved;
permissions are validated against the catalog and audited. Assign with
`PATCH /api/v1/users/{id} {"role":"Release manager"}`.

The role name is stored on the user; at authentication time ORBIT resolves built-in
permissions or the custom permission set. Deleting a role locks assigned users out until
they are reassigned (403), rather than silently downgrading them.

## API tokens

Create and revoke tokens under **Your account** in the user menu
([settings](settings.md#your-account)).

API tokens never exceed their owner's current role: effective permissions are the token's
scopes intersected with the owner's present permissions, so demoting a user immediately
narrows their existing tokens. Minting a token with a scope you do not hold is rejected
(422); `*` means "whatever my role grants". See [docs/development/rbac.md](../development/rbac.md).

## OIDC group mapping

`roleClaim` + `groupRoles` map IdP groups to built-in roles; `syncRoles` re-evaluates on
login. Edit them under **Settings → Access → Policy → Sign-in group mappings**
([People](people.md#access-policy)); they apply after the API restarts. See
[docs/development/oidc.md](../development/oidc.md).

## Access teams and resource sharing (enterprise)

Access teams (`/api/v1/teams`, **Settings → Access → Access teams**) are available with the `teams`
license feature. Members are Manager (`lead`), Contributor (`member`) or Read-only
(`viewer`); the creator becomes Manager. The **Default** team cannot be deleted, and every
user joins it when created (owners and admins as Manager, others as Contributor). These are distinct from **Agent Teams** (workflows).

Shareable resources (agents, skills, connections, providers, worker setups, triggers,
tool policies, agent teams and worker variable sets) carry `ownerUserId`, `ownerTeamId`
and `visibility`:

| Visibility | Visible to |
|---|---|
| `private` | owner, Managers (`lead`) of the owning access team, and org owner/admin |
| `team` | members of the owning access team, plus owner/admin |
| `org` | every member of the organization |

The table applies as written only when a resource has no owning team or strict team
isolation is off. With isolation on (the default), the owning team decides whatever the
visibility: every member of that team sees the resource, Managers and Contributors can use
it, and members of other teams do not see it even when it is `org`. New resources belong to
the **Default** team unless access is chosen when they are created (worker variable sets
start with no owning team), and every user joins Default, so a `private` resource owned by
Default is still visible to everyone in it. A resource created as `private` has no owning
team unless one was chosen with it. With isolation off, the owning team's Managers also see the
resource whatever its visibility. See
[strict team isolation](access-teams.md#strict-team-isolation).

`GET/PATCH /api/v1/sharing/{resource}/{id}` reads and changes sharing; mutations require
the `resource_permissions` feature and manage access, and are audited. A new resource can
get its access with the create request, under the same rules: see
[access of a new item](access-teams.md#access-of-a-new-item). Worker setups
with an owning team only claim executions whose agent is `org`-visible or owned by that
team.

## Not implemented yet

Per-resource grants to individual users, shared connections with scoped access, and
marketplace entitlements. See #15.
