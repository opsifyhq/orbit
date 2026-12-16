- Work whose contract requires its stored report (`artifact_stored.v1`) can run, for one
  agent (#740, #741, ADR 0029). The worker gives the run a tool to store exactly that
  report, and the work is completed by the artifact its own run stored. It is **off by
  default**; an Owner turns it on with `PUT /api/v1/settings/work`. Such a run waits for a
  worker that has the tool.
- **Upgrade:** turn `runStoredReports` on only after every API replica and worker is
  upgraded, and turn it off before rolling back. An earlier API release ends such work as
  failed.
