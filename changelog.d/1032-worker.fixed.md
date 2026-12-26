- An agent on Claude Code is told which skills it has and where their files are.
- An agent sees the description and head commit of a GitLab merge request, and is told when
  a project has no pipeline.
- Telemetry and inventory tools accept `null` for an optional field.
- Each repository of a run is reported as soon as its checkout is done.
- A run with baseline checks that reaches its time limit names the configured limit.
- A worker that shuts down stops its harness instances at the same time and reports its
  open runs meanwhile.
