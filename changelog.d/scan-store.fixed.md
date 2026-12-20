- Archiving a finished run no longer sends its outputs a second time after the
  first delivery record was pruned.
- A team run cancelled while its next step was starting no longer leaves that
  step's execution queued for a worker; the step creator stops it again, as
  #393 intended.
- GitLab issues of teams without a delivery policy get only the label changes an
  outcome needs: a retry no longer removes and adds the same ready labels, and a
  completed or failed outcome removes a done, failed or ready label an earlier
  attempt left.
- The completion comment on a GitLab issue of a team without a delivery policy no
  longer repeats URLs from the agent's output. Like the GitHub comment, it links
  only change requests ORBIT verified, and ORBIT verifies none for such GitLab
  runs, so the comment is fixed text.
- A team without a delivery policy posts its completion comment once, also while the
  code host refuses label updates. Before, every retry of the outcome posted it
  again. The labels the outcome takes off are written before the comment, and
  migration `0128_team_run_outcome_comment.sql` records the posted comment on the
  run, so a retry writes only the labels.
- The team-run loop no longer stops for up to 20 seconds at each run whose outcome
  another caller is applying. It moves on and applies the outcome on a later pass
  if it is still open. Only an operator's cancel still waits.
- Settled schedule occurrences are deleted after 30 days. Every scheduled firing
  added one, and none was ever removed.
- Renaming a provider also updates the workflow nodes of Agent Teams that name it.
  Before, those nodes kept the old name and their runs failed.
- An environment mapping that an Agent Team or worker profile uses can no longer be
  deleted; the delete returns `409` and lists them. A provider can no longer be
  deleted while an environment mapping or worker profile names its stored
  credential.
- Pausing or retiring a responsibility while one of its occurrences is being
  dispatched no longer starts that occurrence's work. It is recorded as skipped.
- The connection usage list (`GET /api/v1/connections/usage`) and the connection
  delete check name the responsibilities that act through a connection.
- An agent can no longer be deleted permanently while one of its executions is
  queued, running or awaiting approval.
- Two owners deactivating or demoting each other at the same time can no longer
  leave the organization without an active owner, and the last active owner can no
  longer be given another role.
- An intake source whose stored descriptor this release cannot read can be paused
  again.
- Team leads with team isolation off find their team's private resources in lists,
  as they already could open them by id ([ADR 0011](docs/decisions/0011-multi-team-access-model.md)).
  This includes change proposals on those agents and skills, and the dashboard's
  count of pending changes.
- OIDC role sync no longer takes the Owner role from the organization's last active
  owner. That login keeps the Owner role and the API logs a warning once per user.
  Requests of that owner no longer lock the owners' rows.
