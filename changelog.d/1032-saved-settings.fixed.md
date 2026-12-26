- A connection that cannot work is refused when it is saved, with the missing fields and
  unknown scopes named. A GitHub connection without a token passes its test.
  **Upgrade:** a GitLab connection needs `baseUrl`, also for gitlab.com
  (`https://gitlab.com/api/v4`). One that was stored without it keeps running and asks for
  the address at its next save.
- Provider settings that look like a credential are refused and not returned.
- A completion policy, a tool rule, a workflow outcome, a group id and an output limit that
  could never work are refused when they are saved.
- Guided setup keeps every part of the model's answer, and does not cut a rule at a comma.
- Renaming a provider reaches teams when its name has a quote or a backslash. An archived
  agent does not hold back the delete of its provider.
- A connection or provider test that was running during a save does not count for the new
  settings.
- Editing a worker setup or a team is no longer refused because of a connection that was
  already attached.
- A native team without a harness is refused when the organization default cannot run it.
- Agents created at the same time with the same name are both created.
