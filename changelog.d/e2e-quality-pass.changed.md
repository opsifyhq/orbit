- Agent Studio offers two approval modes: "Follow the autonomy level" (`auto`) and "Ask for
  approval for every write and side effect" (`always`). `writes` is still accepted and
  behaves like `always`. See [agents](docs/guide/agents.md#autonomy).
- The sidebar and list call them **Connections** (formerly Connectors).
- Team runs accept `harness`, like executions (`harnessOverride` stays as an alias), and
  `GET /api/v1/agent-teams/{team_id}/runs` lists one team's runs.
- Harness health on the Harnesses page comes from live worker heartbeats.
- Docs: Claude Code is described as scaffolded, the default harness as installation-wide,
  the team-run rerun endpoint and missing API routes are documented, and a new
  [Harnesses](docs/guide/harnesses.md) page joins the handbook.
