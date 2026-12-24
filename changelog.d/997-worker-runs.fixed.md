- Long-running instances: a second run no longer deletes the policy plugin and the
  `opencode.json` that ORBIT wrote when it started the instance, and stopping an idle
  instance no longer deletes the workspace of the instance that takes its place (#997).
- An approval window longer than 30 minutes (`ORBIT_APPROVAL_WAIT_SECONDS` with
  `ORBIT_MAX_APPROVAL_WAIT_SECONDS`) works: the tool bridge, the Claude Code hook and the
  mock script no longer stop waiting after 30 minutes (#997).
- A connector call that is already being carried out is recorded in the run, also when the
  run is cancelled or its harness ends before the answer. The record of a tool call is sent
  again when the control plane does not answer for a moment; it was sent once and lost on
  any error (#997).
- Workspaces no longer fill the disk of a worker: a worker removes what an earlier one left
  when it was killed, a workspace with read-only directories is removed as well, and so is
  the workspace of a run whose runner crashed (#997). A worker cleans up only when no other
  worker uses the same `ORBIT_WORKSPACE_ROOT`. **Upgrade:** an earlier release does not
  tell the others that it uses the directory. Stop such workers before you start a new one
  with the same directory.
