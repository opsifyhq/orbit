- Archiving a finished run no longer sends its outputs a second time after the
  first delivery record was pruned.
- A team run cancelled while its next step was starting no longer leaves that
  step's execution queued for a worker; the step creator stops it again, as
  #393 intended.
- GitLab issues of teams without a delivery policy get only the label changes an
  outcome needs: a retry no longer removes and adds the same ready labels, and a
  completed or failed outcome removes a done, failed or ready label an earlier
  attempt left.
