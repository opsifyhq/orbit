- Archiving a finished run no longer sends its outputs a second time after the
  first delivery record was pruned.
- A team run cancelled while its next step was starting no longer leaves that
  step's execution queued for a worker; the step creator stops it again, as
  #393 intended.
