- A workflow step that finishes without an outcome no longer fails the run where no
  line handles its failure (#610). The step shows **Needs attention** and the run
  waits up to 24 hours for a person to choose the outcome or run the step again
  (`POST /api/v1/team-runs/{id}/steps/{stepId}/outcome` and `/retry`, both audited).
  After that it fails as before. Steps with a "when it fails" or "always" line are
  unchanged. While a run waits, a schedule of the same team skips its ticks.
  Migration `0109` allows `reported_via = operator`. Upgrade every API replica
  together: an older one reads the new step states as failed.
