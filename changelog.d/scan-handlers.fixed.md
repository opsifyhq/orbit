- A portable import's dry run reports a team skill that neither the installation nor
  the bundle provides as an unresolved reference again, instead of the import failing
  on it when applied.
- Saving an SMTP output with a new password, or switching an output to SMTP, no longer
  fails with "smtpCredential: unknown field".
- A team's harness, and the harness given when starting a team run, are checked when
  given: an unknown or unavailable harness is a validation error instead of a run that
  is stored and then fails. A portable import's dry run reports an unknown team harness.
- A brief database outage while a worker loads a run's tool policies hands the run back
  to the queue instead of failing it for good, and a connection credential that cannot
  be read fails the run's context instead of starting it without GH_TOKEN or
  GITLAB_TOKEN.
