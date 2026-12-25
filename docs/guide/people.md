# People

**People** lists everyone in the organization. Open **Settings → Access**; People is
its first tab (`/access`). The other tabs are
[Access teams](access-teams.md) (`/access/teams`), **Roles** (`/access/roles`, see
[roles](rbac.md)) and **Policy** (`/access/policy`, see [Access policy](#access-policy)).

| To | You need |
|---|---|
| See People and a person's page | `members:read` (every built-in role has it) |
| Add, deactivate or reactivate people, change their organization role | `members:write` (Owners, Admins, and custom roles that include it) |
| Change a person's access teams | team **Manager** of that team, or organization Owner/Admin |

Operators and Viewers see People read-only ([roles](rbac.md)). Admins manage people but
cannot make anyone an Owner or act on an Owner; only an Owner can.

## The list

Each row shows the person's name and email, their **organization role**, their access
teams with their team role, and their status (Active or Deactivated). A search box filters
by name or email, and the page shows how many license seats are in use
([licensing](licensing.md)).

Access teams come from `GET /api/v1/team-memberships`. Owners and Admins see every
membership; everyone else sees only the members of their own access teams, so a person's
other teams are not shown to them.

Changing someone's organization role to or from **Owner** or **Admin** asks for
confirmation first. Other changes apply at once and can be undone from the message that
confirms them. You cannot change your own role, only an Owner assigns or removes the Owner
role, and you cannot hand out or take away a role whose permissions you do not hold
yourself. Each change is recorded as `user.role_changed`.

## Add person

**Add person** creates an account before the person signs in for the first time. Enter
their email, optionally a display name (it defaults to the email until they sign in), an
organization role and, optionally, access teams with a team role. Not sure which role?
See [Which role should I give?](rbac.md#which-role-should-i-give)

ORBIT sends no invitation and no email. Tell the person yourself. They sign in through
your identity provider with the same email address and get the role you chose. Sign-in
group mappings can change that role ([OIDC group mapping](rbac.md#oidc-group-mapping)).
With development sign-in (no identity provider) everyone works as the same built-in user,
so an added person cannot sign in as themselves.

- With OIDC, their first sign-in links to this account by email, when the identity
  provider marks the email as verified ([linking by email](../development/oidc.md#linking-by-email)).
- Until then they are an active user and hold a license seat. Adding a person at the seat
  limit is refused with `402 license_limit`.
- An email that already belongs to someone is refused (`409`).
- A custom role needs the `custom_roles` license feature; adding the person to access teams
  needs `teams`, and that you are a Manager of each team or an Owner or Admin.

API: `POST /api/v1/users` with `email`, `displayName`, `role` and `teams`
(`[{ "teamId", "role": "lead|member|viewer" }]`). Recorded as `user.created`.

## Deactivate and reactivate

People cannot be deleted. **Deactivate** stops a person from acting in ORBIT:

- they can no longer sign in, and their API tokens stop working;
- scheduled and background work that runs as them fails preflight ("the run's identity is
  disabled");
- nothing they own is deleted: their agents, connections and other resources stay, as do
  their memberships.

You cannot deactivate yourself or the last active Owner, only an Owner deactivates or
reactivates an Owner, and you cannot act on someone whose role holds permissions you lack.
A deactivated person no longer counts as a seat.

**Reactivate** gives them access again. They take a seat again, so reactivating at the seat
limit is refused.

API: `POST /api/v1/users/{id}/deactivate` and `POST /api/v1/users/{id}/reactivate`, recorded
as `user.deactivated` and `user.reactivated`.

## A person's page

Open a person (`/access/people/{id}`) to see:

- **Organization role** and what it means: the permissions it grants.
- **Access teams**: each team with their team role. Managers of the team and organization
  Owners/Admins can change the team role, remove the person from the team or add them to
  another team.
- **Resources**: the resources owned by, or shared with, their access teams. This lists
  what their teams own; it is not a computed check of everything the person can reach.
  Private resources, organization-wide visibility and strict team isolation also decide
  that ([access teams](access-teams.md#visibility)).

## Access policy

**Settings → Access → Policy** (`/access/policy`) holds the organization-wide access rules. Changing
them needs `settings:write`; strict team isolation and the sign-in trust fields need an
Owner ([details](../development/rbac.md)).

- **Strict team isolation**: when on (the default), people who are not Owners or Admins see
  only their private resources and resources owned by their access teams. Turning it on or
  off shows its impact and asks for confirmation; it applies at once
  ([access teams](access-teams.md#strict-team-isolation)). API
  `GET/PUT /api/v1/settings/access`.
- **Who can see what**: how `private`, `team` and `org` visibility combine with team roles.
- **Sign-in group mappings**: how identity-provider groups map to an organization role
  (`roleClaim`, `groupRoles`, `syncRoles`, `requireMappedGroup`) and to access teams
  (`teamGroups`, `autoCreateTeams`). These were API-only before. They are stored with the
  other sign-in settings (`PUT /api/v1/settings/oidc`), so they take effect only when the
  API runs in OIDC mode and **after the API restarts** ([Settings → Sign-in](settings.md#sign-in)).
  Of these, only `groupRoles` can be changed without being an Owner; see
  [Configure from the UI](../development/oidc.md#configure-from-the-ui) and
  [group to team sync](../development/oidc-team-sync.md).
