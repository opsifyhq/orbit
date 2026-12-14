- Work whose actor is a team runs (#739). A responsibility or a one-off request
  that names a team starts one run of that team for each attempt; every step is
  held to the work contract, and the work is completed when an output of the team
  delivered the successful run. The team needs an enabled output of its own for
  `succeeded` runs, or the work is refused before anything runs. While the team
  runs something else its work waits. `minutesPerAttempt` covers the whole run,
  including a step that waits for a person. Migration `0114` makes the database
  refuse a team run that carries a work contract unless it is shut to earlier
  releases, and any step of such a run without the contract.
