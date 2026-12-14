- A running execution can store typed artifacts: finding sets, inventories,
  reports, plans and verification results (#740, ADR 0029). The control plane
  binds each to the execution, agent, team step and work that produced it, keeps
  a SHA-256 of the stored bytes, and never changes it. New: the worker route
  `POST /api/v1/worker/executions/{id}/artifacts`, `GET
  /api/v1/executions/{id}/artifacts`, `GET /api/v1/artifacts/{id}` and `POST
  /api/v1/artifacts/{id}/revoke`. Migration `0116`. No harness tool stores
  artifacts yet, and steps do not receive them.
