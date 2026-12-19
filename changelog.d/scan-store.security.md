- `GET /api/v1/triggers` lists a trigger only to a user who can also see the
  agent or Agent Team it runs. The schedule triggers of a private agent,
  including their task text, were listed to every organization member with
  `agents:read`, as were API-created triggers of a private team.
- The dashboard's count of enabled triggers includes only triggers of agents and
  Agent Teams the caller can see.
