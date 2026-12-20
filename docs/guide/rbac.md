# RBAC

Organization roles decide what someone may do anywhere in the organization. Manage them
under **Access**: [People](people.md) assigns a role to each person, and **Roles**
(`/access/roles`) explains the built-in roles and holds custom roles. Access teams have
their own team roles (Manager, Contributor, Read-only), described in
[access teams](access-teams.md#team-roles).

## Built-in roles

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

`settings:write` is not limited to "platform settings". It also gates worker profiles,
launches and worker tokens, agent team create/update/delete, outputs, tool policies,
environment mappings, creating, renaming and deleting access teams, changing a resource's
visibility (`/sharing`), API tokens (create and revoke), custom roles, the access policy
and sign-in group mappings under **Access → Policy**, and the settings under **Settings**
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

**Access → Roles** lists the built-in roles with what each can do, and the organization's
custom roles with their permissions grouped by area (agents and runs; models, harnesses and
connections; administration). Creating and editing custom roles needs the `custom_roles`
licence feature; without it the page says custom roles are a licensed feature. You cannot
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
login. Edit them under **Access → Policy → Sign-in group mappings**
([People](people.md#access-policy)); they apply after the API restarts. See
[docs/development/oidc.md](../development/oidc.md).

## Access teams and resource sharing (enterprise)

Access teams (`/api/v1/teams`, **Access → Access teams**) are available with the `teams`
license feature. Members are Manager (`lead`), Contributor (`member`) or Read-only
(`viewer`); the creator becomes Manager. The **Default** team cannot be deleted, and every
user joins it when created (owners and admins as Manager, others as Contributor). These are distinct from **Agent Teams** (workflows).

Shareable resources (agents, skills, connections, providers, worker profiles, triggers,
tool policies, agent teams and environment mappings) carry `ownerUserId`, `ownerTeamId`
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
the **Default** team unless you choose another (environment mappings start with no owning
team), and every user joins Default, so a `private` resource owned by Default is still
visible to everyone in it. With isolation off, the owning team's Managers also see the
resource whatever its visibility. See
[strict team isolation](access-teams.md#strict-team-isolation).

`GET/PATCH /api/v1/sharing/{resource}/{id}` reads and changes sharing; mutations require
the `resource_permissions` feature and manage access, and are audited. Worker profiles
with an owning team only claim executions whose agent is `org`-visible or owned by that
team.

## Not implemented yet

Per-resource grants to individual users, shared connections with scoped access, and
marketplace entitlements. See #15.
