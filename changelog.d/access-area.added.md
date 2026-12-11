- **Access → People** lists everyone in the organization with their role, access teams,
  status and seat usage. Owners and Admins can **Add person** before their first sign-in
  (`POST /api/v1/users`; with OIDC the first sign-in links by verified email) and
  **Deactivate** or **Reactivate** people (`POST /api/v1/users/{id}/deactivate|reactivate`)
  without deleting anything they own. Each person has a page with their org role, team roles
  and their teams' resources. `GET /api/v1/team-memberships` returns the memberships the
  caller may see. See [People](docs/guide/people.md).
- **Access → Roles** explains the built-in roles and holds custom roles, and
  **Access → Policy** edits strict team isolation and the sign-in group mappings (IdP group
  to org role or access team), which were API-only.
- **Your account** (`/account`, from the user menu) holds your account details, your API
  tokens and sign out.
