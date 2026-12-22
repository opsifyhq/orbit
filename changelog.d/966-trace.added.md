- **Executions → Schedules** lists every schedule with its next run, and can pause and resume
  one. Saving an agent or team no longer resumes a schedule a person paused (#966).
- Executions filter by text, period and **Queued** (`q`, `since`, `until` and `waiting` on
  `GET /api/v1/executions`). The audit log filters by person and period (`actor`, `since`,
  `until`) (#966).
- A run shows who started it and which agent version it used. Audit entries name the agent,
  action and connection and link to the run (#966).
