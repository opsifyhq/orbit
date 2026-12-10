- Access teams moved from `/teams` to **Access → Access teams** (`/access/teams`); the old
  addresses redirect. Team roles are labelled Manager (`lead`), Contributor (`member`) and
  Read-only (`viewer`) so they no longer share names with organization roles; the API values
  are unchanged. Members' team roles can be changed in place, **Add resources** makes the
  team the owner of chosen resources, and members synced from IdP groups are marked. See
  [Access teams](docs/guide/access-teams.md).
- **Settings** is installation-only: Sign-in (formerly Single sign-on), Policies (default
  harness, change review), License and installation (formerly Platform) and Audit log.
  `#account` and `#tokens` now open `/account`, `#members` opens `/access`. See
  [Settings](docs/guide/settings.md).
- Access-team changes are audited as `access_team.created`, `access_team.updated`,
  `access_team.deleted` and `access_team.member_changed` instead of `team.*`, which Agent
  Teams also use; older entries keep `team.*`. The audit log has an **Access teams** filter.
  **Upgrade:** update audit queries or alerts that match `team.*` for access teams.
- New permission `members:write` (add, deactivate, reactivate people and change their
  role), held by Owners and Admins. It used to need `settings:write`, so Admins could not
  manage people. **Upgrade:** migration 0083 adds `members:write` to every custom role and
  API token that holds `settings:write`.
