- An A2A task id reaches only runs of the agent or team it names: `tasks/get`,
  `tasks/resubscribe` and `tasks/cancel` with another resource's run answer not found,
  and A2A calls need the permission that reads the run through the REST API.
- An API token that holds only part of its owner's role can no longer create a token
  with the `*` scope, which would have held the whole role.
- A disabled worker profile's token no longer receives the profile's environment
  secrets from `GET /api/v1/worker/env`.
- Drafting with a model in the composer, and choosing the provider for self-learning or
  auto mode, need use rights on the provider: a provider the caller cannot see reads as
  not found and is not called.
- A disabled provider no longer hands its credential to a run whose agent names it under
  harness model management.
- Workers get a connection's credential (the broker's connection lease and the GH_TOKEN
  or GITLAB_TOKEN of a run's context) only while the run's principal may still use the
  connection, and no credentials at all once the run has ended or was asked to stop.
  The principal is the identity the run's start was checked for: the requester, or for
  background runs the work contract's owner, the team's owner, the trigger's owner or
  the agent's owner. A step of a team that has no owner acts for the agent's owner
  instead of with platform authority.
- Cancelling a team queue item needs `executions:cancel`, like cancelling the team run
  it stops.
- Rerunning a team run and verifying its delivery check the caller's use of the team
  first: a run of a team the caller cannot see is not found, instead of answering
  whether it is active (or using up a recorded recovery resolution).
- Validation errors of PATCH requests (outputs, worker profiles, roles, access teams,
  environment mappings and agent teams) and of the OIDC settings name the kind of a
  wrongly typed value instead of echoing the value, which may be a credential put in
  the wrong field.
- Enabling or disabling a worker profile and rotating, issuing (bootstrap) or revoking
  worker tokens are now recorded in the audit log.
- A worker profile with `agentScope: selected` and no agents on its list no longer
  serves every agent: saving or importing one is refused, and a profile stored that way
  claims nothing new (runs its token claimed before the upgrade still report and
  finish; a run claimed before claims were bound to a token does not).
  **Upgrade:** give such a profile the agents it should serve, or set it to all agents;
  a run claimed before token binding by such a profile is refused and then ended by the
  reaper.
- Changing or deleting a trigger follows the agent or team it runs: someone who cannot
  see that agent or team gets 404 (it was 403), except that a trigger's owner may still
  disable or delete it (not enable it). Whoever manages an agent or team may enable,
  disable or delete its spec-managed triggers, which have no owner of their own; a
  trigger a user owns fires as that user, so turning it on needs manage rights on the
  trigger itself, while the agent's or team's manager may still disable or delete it.
- An Exchange connection's `ewsUrl` and an S3 connection's `endpoint` are checked
  against the outbound network policy when saved, and editing either needs the
  credential again in the same save, like the other connection URLs.
- The auto mode status card lists recent decisions only on executions the caller may
  view, unless the caller may read the audit log. It looks past decisions on hidden
  executions (up to 250) for the newest ten the caller may view.
- Turning auto mode on, changing which model decides while it is on, reviewing fewer
  changes or dropping the different-reviewer rule of change review need every
  permission (an Owner), like the other approval settings, not just `settings:write`.
- Launching a worker from a profile by hand
  (`POST /api/v1/worker-profiles/{profile_id}/launch`) needs manage rights on the
  profile, as the access matrix says, not only sight of it.
- Changing an SMTP output's host, port or transport security needs `smtpCredential`
  again in the same save, so the stored username and password are not sent to a new
  server.
- A provider or connection whose credential reference points at a secret that is gone
  is no longer called without it: testing it is refused (409), a worker's connection
  lease is refused (409), the auto mode test reports the missing credential, and an
  auto mode decision takes the fail-closed fallback.
- Auto mode and self-learning settings of the wrong type are refused without echoing
  the refused value, which may be a credential pasted into the wrong field.
- Recovery refresh and resolution errors no longer return the text of a failed code
  host or storage read; storage errors keep their status, anything else is logged and
  answered generically.
- The execution event stream's `error` event carries the error envelope's message, not
  the storage error's text.
- Running an archived agent, patching a worker profile, and renaming or deleting an
  access team check access first: a caller who cannot see the agent, profile or team
  gets 404 instead of an answer that reveals its state (archived, a validation error,
  or 403 for a team they are not in).
- An A2A endpoint answers `tasks/get`, `tasks/cancel` and `tasks/resubscribe` only for
  runs of its own agent or team; another resource's task id is not found there.
- The worker list follows worker token visibility: a worker of a profile the caller
  cannot see (or of no profile, for anyone but an Owner or Admin) is listed without its
  reported `hostname`, token, profile or credential findings. Its worker id, which
  defaults to `worker-` plus the host name, is still shown.
- Recording a task verdict needs use access to the agent team, not only sight of it.
- Testing a stored provider or connection, which sends its stored credential upstream,
  writes a `provider.tested` or `connection.tested` audit record (name, outcome; no
  credential or upstream text).
- A worker profile's `glab` and `gh` tokens go only where the CLI is told to send them:
  a GitLab clone base the code host rules refuse falls back to the API base for
  `GITLAB_HOST`, and when no base a GitLab or GitHub connection sets gives a host, the
  run's context is refused with a message naming the connection instead of handing out
  a token the CLI would send to gitlab.com or github.com.
  **Upgrade:** a GitLab or GitHub connection whose base URLs are all refused (for
  example a host with an underscore, credentials in the URL, a query or a fragment)
  now stops runs of profiles that allow the CLI with 409; give the connection a base
  URL the code host rules accept, or turn the CLI off in the worker profile.
- A first save of the OIDC settings merges onto the `ORBIT_OIDC_*` configuration, not
  the built-in defaults: saving only some fields no longer turns
  `ORBIT_OIDC_AUTO_PROVISION=false` (or another environment value) back to its default
  at the next start, and changing a trust field from its environment value needs every
  permission.
  **Upgrade:** the first save stores every `ORBIT_OIDC_*` value in effect, group and team
  mappings included; after it, later changes to those environment variables no longer
  apply to the stored fields, so change them under **Settings → Sign-in** instead.
