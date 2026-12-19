- Archiving a finished run no longer sends its outputs a second time after the
  first delivery record was pruned.
- A team run cancelled while its next step was starting no longer leaves that
  step's execution queued for a worker; the step creator stops it again, as
  #393 intended.
- GitLab issues of teams without a delivery policy get only the label changes an
  outcome needs: a retry no longer removes and adds the same ready labels, and a
  completed or failed outcome removes a done, failed or ready label an earlier
  attempt left.
- The completion comment on a GitLab issue of a team without a delivery policy no
  longer repeats URLs from the agent's output. Like the GitHub comment, it links
  only change requests ORBIT verified, and ORBIT verifies none for such GitLab
  runs, so the comment is fixed text.
- A team without a delivery policy no longer posts its completion comment again on
  every retry while the code host refuses label updates. The labels the outcome
  takes off are written before the comment and the done label after it. When the
  done label alone keeps failing, the comment is still repeated.
- The team-run loop no longer stops for up to 20 seconds at each run whose outcome
  another caller is applying. It moves on and applies the outcome on a later pass
  if it is still open. Only an operator's cancel still waits.
- Settled schedule occurrences are deleted after 30 days. Every scheduled firing
  added one, and none was ever removed.
