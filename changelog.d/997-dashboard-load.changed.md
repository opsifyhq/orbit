- Open pages ask the server for much less. Every tab read the whole Overview, with fourteen
  days of runs, every five seconds to show the numbers in the menu; it now asks for those
  numbers alone (`GET /api/v1/dashboard/counters`). The Overview itself refreshes every
  fifteen seconds (#997).
- Storing the events of a run writes one index less, and four other indexes that repeated
  another one are gone (#997). **Upgrade:** migration 0137 also builds one small index on
  the runs table, which waits for writes to that table. On a very large installation, create
  it before you upgrade:
  `CREATE INDEX CONCURRENTLY executions_mock_done_idx ON executions (org_id, agent_id) WHERE status = 'succeeded' AND harness_kind = 'mock';`
