- A stored agent spec that no longer reads fails a request or a team step with "stored
  agent configuration is invalid"; the parser's description of the stored document is
  logged instead of returned in the error and kept in the run's error.
- A step of a team with no owner, in a run nobody requested by name, is now checked at its start as the step agent's owner, the identity its worker context is served for, instead of starting under platform authority and being refused later.
