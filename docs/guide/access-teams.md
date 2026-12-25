# Access teams and sharing

Access teams are the multi-team ownership model for resources. They are **not** Agent
Teams (workflows); see [agent-teams.md](agent-teams.md).

## Teams

- **Settings → Access → Access teams** (`/access/teams`) lists access teams; the old `/teams` and
  `/teams/{id}` addresses redirect there. Choose **New team**, then add members with a team
  role (see [Team roles](#team-roles)). The creator becomes the team's Manager.
- The **Default** team is created with the organization and cannot be deleted. Existing
  resources belong to it.
- Every user joins the Default team when the user is created (for example at the first
  OIDC sign-in, or when an administrator adds them under [People](people.md)): owners and
  admins as Manager (`lead`), everyone else as Contributor (`member`). This happens once,
  on creation: a membership removed later stays removed, and a later role change does not
  change the team role.
- Org owners and admins see and manage every team's resources. Team Managers manage the
  resources their team owns.
- Creating, renaming and deleting teams need the `settings:write` permission
  (`POST /api/v1/teams`, `PATCH` and `DELETE /api/v1/teams/{id}`). A team that still owns
  resources, whatever their visibility, is not deleted (409 with the number of each kind):
  give them another owning team or delete them first. Changing members needs
  `members:read` plus being the team's Manager or an organization owner/admin
  (`/api/v1/teams/{id}/members`). The built-in
  Admin role has the owner/admin bypass; a team Manager gets membership management from the
  team role without `settings:write`. See [roles](rbac.md).
- Team management is an enterprise feature (`teams`). Community installs keep the single
  Default team and org-wide visibility.
- To see one person's teams and change them in one place, open the person under
  [People](people.md#a-persons-page).

## Visibility

Every shareable resource (agent, skill, connection, provider, worker setup, trigger,
tool policy, Agent Team, worker variable set) has `ownerUserId`, `ownerTeamId` and `visibility`:

| Visibility | Who can see it |
|---|---|
| `private` | owner, Managers of the owning team, and org owner/admin |
| `team` | members of the owning team, plus org owner/admin |
| `org` | all organization members |

The table applies as written only when a resource has no owning team or
[strict team isolation](#strict-team-isolation) is off. With isolation on (the default),
the owning team decides whatever the visibility: every member of that team sees the
resource, Managers and Contributors can use it, and other teams do not see it. New
resources belong to the **Default** team unless you choose another (worker variable sets
start with no owning team), and every user joins Default, so `private` narrows nothing for
a Default-owned resource. With isolation off, the owning team's Managers also see the
resource whatever its visibility.

A team worker only claims executions whose agent is `org`-visible or owned by its team.
Execution context, events, cancellation and approvals use the same rule.

## Sharing

Open the resource's create or edit form (Studio) and use its **Access control** section:
choose Organization, Team or Private, and the "Owning team" (or call
`GET/PATCH /api/v1/sharing/{resource}/{id}`). The section works only with both the `teams`
and `resource_permissions` license features. Changing visibility requires manage access,
the `settings:write` permission and the `resource_permissions` feature; changes are
audited. Existing data
stays readable if a license expires — only new team/share writes are blocked.

### Access of a new item

The access chosen on a create form is saved with the item itself, in one request: nobody
else sees a private item first. Over the API, give it as query parameters of the create
request:

```
POST /api/v1/agents?visibility=private
POST /api/v1/connections?visibility=team&ownerTeamId=<access team id>
```

This works for agents, skills, connections, model providers, worker setups, worker
variable sets (`/api/v1/env-mappings`) and Agent Teams. The rules are those of the sharing
endpoint: `settings:write`, the `resource_permissions` feature, and an owning team the
caller belongs to (owners and admins may pick any). A team the caller is not in is
answered like a missing one. The item is stored exactly as asked: `private` or `org`
without `ownerTeamId` has no owning team. A request that is refused, or that has a
parameter the API does not know, creates nothing. Without the parameters a new item is
visible to the organization and belongs to the Default team, as before. The parameters
belong to the create request only; an import, the guided composer and the other ways to
create an item do not take them, so change the access of such an item afterwards.

## Strict team isolation

Enabled by default (**Settings → Access → Policy → Strict team isolation**, which shows the impact and
asks for confirmation before it changes; API `GET/PUT /api/v1/settings/access`). Changing
it needs an Owner, or a role with every permission: `settings:write` alone is not enough.
When enabled, non-admin users see resources they own, resources owned by their access
teams whatever the visibility, and `org`-visible resources that have no owning team.
Organization visibility no longer exposes a team-owned resource to other teams. Org
owners/admins still see everything.

Every user is a member of the **Default** team from creation, so Default-owned resources
stay visible to them while non-default teams stay isolated. Users created before this was
automatic and in no access team at all were added by migration
`0082_default_team_membership_on_insert.sql`; users already in another team were left
where an admin put them.

## Team roles

Team roles have their own names so they never read like an organization role (Owner,
Admin, Operator, Viewer). The API and OIDC mappings keep the stored values.

| Team role | Stored as | View team resources | Use/run | Manage |
|---|---|---|---|---|
| Manager | `lead` | yes | yes | yes |
| Contributor | `member` | yes | yes | no |
| Read-only | `viewer` | yes | no | no |

Organization owner/admin bypass these checks. Use/run is enforced when starting an
execution with a team-owned agent or connection.

**Members added from OIDC groups.** With [group to team sync](../development/oidc-team-sync.md)
a mapped group grants *at least* its role. A user in several groups mapped to one team
gets the highest of their roles. A Manager can raise a synced member's role by hand and it
stays; a role lowered below the group's mapping is raised again on that user's next
request. Removing a synced member lasts only until their next request; remove them from
the IdP group instead.

## Team access overview

Open a team from **Settings → Access → Access teams** (or visit `/access/teams/{id}`) to see its access overview. The page uses
`GET /api/v1/teams/{team_id}/resources?type=...&cursor=...&limit=...`, one read endpoint that
returns the summary and a page of rows together. Do not assemble this view from the resource
list endpoints: the server applies `AccessScope` to every row.

- **Overview**: member counts by team role (Manager, Contributor, Read-only) and visible resource counts by type.
  A warning counts resources owned by this team but marked `org` visibility — wider than the
  team intended.
- **Resources**: rows grouped by agents, skills, connections, providers, worker setups,
  Agent Teams, triggers, tool policies and worker variable sets. Each row shows the owner user,
  owning team, visibility, whether this team owns it, its last update, and the caller's effective
  `view`/`use`/`manage` level. Managers and org owners/admins can open the same access editor used on
  the resource page from the row's **Access** action.
- **Members**: the team's members with their team role, which can be changed in place, plus
  an explanation of what each role implies. Members added by
  [group to team sync](../development/oidc-team-sync.md) are marked as synced from an IdP
  group. Adding, removing or changing members requires the team's Manager or an org
  owner/admin.
- **Add resources**: choose resources to make this access team their owner (it sets their
  owning team, as the resource's **Access control** section does; see [Sharing](#sharing)).
- **How access works**: how `private`/`team`/`org` visibility and team role combine, and how strict
  team isolation narrows organization visibility.

The endpoint returns `404` to non-members and to callers from another organization; Read-only
members can read it. It never returns a resource whose owning team is different from the requested team,
and it applies the same visibility predicate as resource lists, so strict team isolation and
invisible resources are respected. Org owners/admins see the same team-scoped set, not a global
matrix.

Notifications are intentionally absent: they are delivery records attached to an agent or Agent Team,
with no `owner_team_id` or `visibility` column, so they are not shareable resources. The UI states
this rather than showing invented ownership or access data.
