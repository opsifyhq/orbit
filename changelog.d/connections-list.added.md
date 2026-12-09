- `GET /api/v1/connections/usage` lists the agents, agent teams, environment mappings and
  worker profiles that use each connection (the same ones that block removal), naming only
  those the caller may see and counting the rest. A failed connection test now keeps its
  reason as `lastCheckMessage` until a test passes, and each connector reports `agentTools`.
