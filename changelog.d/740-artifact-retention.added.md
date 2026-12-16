- The content of stored artifacts can be removed by age: set
  `ORBIT_ARTIFACT_RETENTION_DAYS` (Helm `platform.artifactRetentionDays`). Off by default.
  Where an artifact came from and its digest are kept, and a run's page shows it as
  expired. Content that an unfinished run or piece of work may still need is kept.
