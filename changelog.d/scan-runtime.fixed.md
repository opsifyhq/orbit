- Auto mode asks an OpenAI-compatible decision model for the JSON answer
  (`decision`, `risk`, `reason`) that ORBIT accepts. Before, the request asked for
  one word, so a model that followed it was always treated as invalid and the
  fallback applied.
- GitHub work sources without a credential send a `User-Agent` when they list
  issues, comment and change labels. GitHub refused these requests before.
- A GitHub issue whose labels differ in case from the work source's labels (for
  example `Ready` and `ready`) is claimed instead of being marked unclear when an
  interrupted claim is checked again.
- The composer and self-learning model calls stop with "provider credential could
  not be read" when a provider's stored key cannot be decrypted, and with "provider
  credential is missing" when the key is no longer in the secret store, instead of
  calling the provider without a key.
- The Exchange connector's catalog description names sending, replying,
  forwarding, marking and moving mail, which it offers besides searching and
  reading.
- Self-learning writes the `self_learning.proposal_created` and
  `self_learning.proposal_applied` audit entries for skill proposals too, as it
  already did for agents, so an instruction change applied to a skill without
  review appears in the audit log.
- Saving a team refuses repositories that would share a workspace directory (the
  same path, compared without case, or one path inside another) and names both.
  Workers refuse such a checkout, so the problem showed only when a run started.
- Saving a team accepts a repository with an empty or missing workspace path, which
  the team form sends when the path field is left blank. It uses the default
  directory, as workers already did, instead of being refused as an unsafe path.
- Saving a team refuses a repository workspace path that starts with `\` or
  contains `:`, which workers refuse at checkout, so the problem no longer shows
  only when a run starts.
- Saving a team refuses a repository name that workers do not check out, such as
  `acme/`, `acme//app` or a name with spaces or `?`. A name is `owner/repo`, or a
  GitLab project path with subgroups, made of letters, digits, `-`, `_` and `.`.
- A schedule occurrence whose start keeps failing with a temporary storage error no
  longer holds back the other due schedules: the scheduler steps past it for the
  rest of the tick and retries it on the next one. Before, every other due schedule
  waited behind it, tick after tick. A second such occurrence in the same tick still
  ends the tick.
- The execution preflight checks that the identity may use the agent before it
  checks whether the agent is archived. Re-running an execution of an archived
  agent the caller may see but not use answers 403 instead of 400, and a background
  start for an owner who lost the agent is refused as not found.
- A work source whose connection names a credential that is no longer in the secret
  store is not polled, and the team shows "the work source connection's credential
  is missing". Before, GitHub and GitLab were asked without a credential. The
  overlap check when a team is saved no longer asks without it either.
