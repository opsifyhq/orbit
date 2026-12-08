- `GET /api/v1/agents` filters by `team` (an id or `none`), `visibility` and
  `attention=true` (a run awaits approval, or the latest run failed or timed out), and `q`
  now matches every word against the name, description, slug and harness. Each agent
  carries `activity`: last run, running and awaiting-approval counts, and the next
  scheduled trigger. `GET /api/v1/agents/counts` returns per-status and attention counts
  for the same filters.
