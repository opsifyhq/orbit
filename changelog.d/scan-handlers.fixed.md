- A portable import's dry run reports a team skill that neither the installation nor
  the bundle provides as an unresolved reference again, instead of the import failing
  on it when applied.
- Saving an SMTP output with a new password, or switching an output to SMTP, no longer
  fails with "smtpCredential: unknown field".
- Saving a team refuses an unknown harness name, and starting a team run refuses an
  unknown or unavailable harness, instead of storing a run that then fails. A portable
  import's dry run reports an unknown team harness.
- A brief database outage while a worker loads a run's tool policies hands the run back
  to the queue instead of failing it for good, and a connection credential that cannot
  be read fails the run's context instead of starting it without GH_TOKEN or
  GITLAB_TOKEN.
- A portable import whose documents contain a NUL character (for example the YAML
  escape `"\0"` in a skill) is refused with a validation error, by the dry run as well,
  instead of failing with a storage error part-way through the import.
- `GH_HOST` for a worker's `gh` CLI follows the shared code host rules: a connection on
  `https://api.github.com` gives `github.com` (it gave `api.github.com`), and a GitHub
  Enterprise base written with `:443` no longer keeps the port.
- `GET /api/v1/settings/oidc` returns the settings in effect when no OIDC settings are
  stored, instead of empty values: the `ORBIT_OIDC_*` configuration when OIDC is set up
  in the environment, otherwise the defaults (scopes `openid profile email`,
  auto-provisioning on, claims `groups` and `email`).
- An agent's memory list treats an empty `?kind=` as no filter (it returned nothing),
  and an agent's execution list checks `?status=` like the organisation-wide list: an
  unknown status is a 400 instead of an empty page.
- `PATCH /api/v1/triggers/{id}` refuses fields other than `enabled` with a 422, instead
  of answering 200 and recording an audited change that changed nothing.
- Rotating a provider or connection credential in an update that is then refused keeps
  the old key working and leaves no orphaned secret, and renaming a provider or
  connection to a name already in use is a 409 instead of a 500.
- The self-learning proposal list applies its limit after hiding proposals on
  resources the caller cannot see (a page could come back short or empty), and the
  self-learning, memory and change proposal lists answer an out-of-range `limit` with a
  400 instead of clamping it.
- `GITLAB_HOST` for a worker's `glab` CLI follows the shared code host rules: a GitLab
  base written with `:443` or an upper-case host gives the same URL as the plain one.
- A JSON request without a JSON content type answers 415 with the code
  `unsupported_media_type` (it said `bad_request`), and other rejected bodies keep the
  code of their status.
- A skill PATCH applies the name rule of create: a blank name or one longer than the
  limit is a 422 instead of being stored.
- Rotating a connection's or provider's credential points environment mappings and
  worker profile mappings that alias its secret at the new one, instead of leaving
  them on a deleted secret that fails their runs. Rotations of one credential take
  turns, so overlapping ones leave the mappings on the secret the connection or
  provider holds at the end and delete every secret they replaced.
- Testing a provider stores the models it found only while the provider still has the
  endpoint and credential that were tested, and writes nothing else, so an edit saved
  during the test is no longer reverted.
- The worker launch list pages in the database over the launches the caller may see:
  launches past the newest hundred are reachable, a team member sees their team's
  launches however many others exist, and `total` counts the visible launches.
- The self-learning and auto mode settings answer a storage failure while loading their
  provider as a storage error, not as a 422 "provider not found".
- An execution idempotency key longer than 200 bytes is refused (422) instead of being
  ignored, which let a retry start a second execution.
- Starting a team run checks the harness its steps will use, including a
  `harnessOverride` in the run payload: an unknown one is refused before the run is
  stored, and a usable one is no longer refused because the team's own harness is
  disabled.
- The OpenCode Markdown import refuses a NUL character decoded from a frontmatter
  escape in the name, description or model with 422 instead of a storage error.
- A first save of the OIDC settings that sends only some fields keeps the defaults the
  settings page shows for the rest; it used to store `autoProvision: false` and empty
  scopes and claims, turning auto-provisioning off at the next sign-in.
- The `settings.oidc.update` audit record also names the email claim, scopes and
  redirect URI, and counts the group and team mappings instead of listing them, as its
  documentation says.
- A bulk restore preview counts the seats its earlier rows would take, so with one
  agent seat left it no longer reports every archived agent as restorable; a real bulk
  restore reads each agent's status under the licence lock.
- Bulk lifecycle audit records list the ids they changed or permanently deleted.
- An empty connection rename is refused with 422 instead of being ignored, and a worker
  token needs a non-empty name.
- Renaming a worker profile or an access team onto a name or slug already taken answers
  409 instead of a 500 storage error.
- The OpenAPI document keeps a handler's own description of an error status (such as
  when a delete is refused with 409) instead of replacing it with the generic error
  response; the error envelope stays its body.
- Reading an agent's continuous runtime needs sight of the agent, like its executions,
  instead of manage access; starting, stopping and restarting it still need manage.
- Starting a continuous runtime with `intervalSeconds` outside 5 to 86400 answers 422
  instead of silently clamping the value.
- The OpenAPI document declares the execution event stream's `afterSeq`, the tool
  policy list's `limit` and `cursor`, partial PATCH bodies for worker profiles, tool
  policies and access teams, and a nullable `expectedUpdatedAt` on the agent team
  PATCH.
- Deleting a skill, tool policy, worker profile or access team records its name in the
  audit log.
- A worker profile env name the launcher would refuse (it must start with a letter or
  `_` and contain only letters, digits and `_`) is refused with 422 when the profile is
  saved, instead of failing every launch.
