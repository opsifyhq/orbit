- Long-running instances: a second run no longer deletes the policy plugin and the
  `opencode.json` that ORBIT wrote when it started the instance, and stopping an idle
  instance no longer deletes the workspace of the instance that takes its place (#997).
- An approval window longer than 30 minutes (`ORBIT_APPROVAL_WAIT_SECONDS` with
  `ORBIT_MAX_APPROVAL_WAIT_SECONDS`) works: the tool bridge, the Claude Code hook and the
  mock script no longer stop waiting after 30 minutes (#997).
