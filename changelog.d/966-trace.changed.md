- `runningExecutions` in `GET /api/v1/dashboard/summary` counts only runs at work. Queued and
  waiting runs are in the new `queuedExecutions` and `waitingExecutions`. The Overview and the
  menu show them apart, and each Overview number opens the list of the same runs (#966).
- Pausing an agent says what stops and what goes on, and a paused agent no longer says "Ready
  to run" (#966).
