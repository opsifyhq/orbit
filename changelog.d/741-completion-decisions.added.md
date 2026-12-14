- Whether an attempt of work met its contract is now a stored decision (#741,
  ADR 0028). For a delivered report, by an agent or a team, the control plane
  decides from its own delivery records, keeps the decision with the facts it
  read and the ones it set aside, and never changes it. `GET /api/v1/work/{id}`
  and a responsibility's work return `decisions`. Migration `0115` adds
  `work_decisions`. Work settled before the upgrade has no decision.
