- A notification can announce a waiting approval (event `approval_requested`, **Waits for
  approval**). Deciding stays in ORBIT (#966).
- The time one approval request stays open can be set with `ORBIT_APPROVAL_WAIT_SECONDS`
  (Helm `approvalWaitSeconds`, default 900). `ORBIT_MAX_APPROVAL_WAIT_SECONDS` still caps the
  total per run (#966).
- The approval card shows the task, who or what started the run and the agent version (#966).
- A run says "An action was not done" when an action it asked for was refused, rejected or not
  answered in time (`actionNotDone`). Runs that ended before the upgrade do not show it (#966).
