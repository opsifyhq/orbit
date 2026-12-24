- An agent team with a work source can be saved again. A poll of the source counted as an
  edit, so a form that was open during a poll was refused as changed by someone else (#997).
- Deleting an agent team that a responsibility still uses no longer cancels the team's
  running work before it is refused (#997).
- A code host that does not answer no longer stops the team runs of the whole
  installation. The outcome of a finished run (its queue item, its issue and its delivery
  result) is now handled by a loop of its own, so a queue item can say `running` for a few
  seconds after its run ended. The loop shows up as `team_outcomes` in
  `orbit_background_tick_duration_seconds` (#997).
- A restart of the API while a queue item was being started can no longer give one issue
  two team runs (#997).
- A team run whose start was cut off by a restart of the API is finished after two minutes.
  Before, it stayed `running` for ever and every later tick of the team's schedule was
  skipped as busy (#997).
- Queue items stay `pending` while the license's daily limit or an agent's hourly quota is
  reached, the harness is not available or the storage fails, and the team shows why. Before,
  every poll turned waiting items into `failed` ones that a person had to retry (#997).
- Cancelling a team run closes the approvals its steps wait for, and its queued steps count
  in `orbit_executions_completed_total`. An approval of a run that is being cancelled can no
  longer be decided (#997).
- A short database failure no longer ends the update of an issue with "The run no longer
  exists.". ORBIT tries it again (#997).
- Searching team runs for text with `%` or `_` finds that text, and not every run (#997).
