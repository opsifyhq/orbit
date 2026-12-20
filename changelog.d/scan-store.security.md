- `GET /api/v1/triggers` lists a trigger only to a user who can also see the
  agent or Agent Team it runs. The schedule triggers of a private agent,
  including their task text, were listed to every organization member with
  `agents:read`, as were API-created triggers of a private team.
- The dashboard's count of enabled triggers includes only triggers of agents and
  Agent Teams the caller can see.
- A work source connection whose stored credential is missing is no longer used
  without it. Outcome label and comment updates, label reads, the GitLab project
  check before a queue item starts, and the readiness probe now stop with "the work
  source connection's credential is missing" instead of calling the code host
  anonymously.
