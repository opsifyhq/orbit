- A run that waits for a person says so to every role that can read it
  (`waitingForApproval` on the executions list, on one execution and on the Overview's
  recent runs). People who cannot decide approvals now see "Waiting for approval" in the
  list too. The flag says nothing about the action (#950).
- Each worker in `GET /api/v1/workers` says which agents' runs it takes (`agentScope`:
  `all`, `selected` or `none`), also for a worker whose worker setup the caller cannot
  see. It names no agent (#950).
- The Repository field in Start work and in the team Run dialog appears only when the
  agent, or a member of the team, has a GitHub or GitLab connection, or when the field
  already holds a value. "Read a GitHub issue" and "Read a GitLab issue" appear only when
  a connection of that kind exists (#950).
