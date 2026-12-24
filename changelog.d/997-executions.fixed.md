- The Executions list keeps every run after **Load older**. A run that new ones pushed off the
  newest page disappeared from between the loaded pages (#997).
- The Executions page asks the API for less: a search is repeated once a minute instead of
  every ten seconds, and the names of agent team runs are read only when the page shows
  steps of one, and again only while one of them can still change (#997).
- When **Load older** fails on Team runs, the runs that were loaded stay and the page says
  why (#997).
- The page of a finished run whose history did not load says so and offers **Try again**. It
  said "No events were recorded.", and **Run again** no longer asked whether the run had
  changed something (#997).
- A queued run no longer counts a worker whose setup is disabled or limited to other agents. The
  notice says that the worker does not take runs of this agent (#997).
- The runs of an agent team and the team steps on an agent's page say **Waiting for approval**
  when a run waits for a person. They said "Running" (#997).
- A cancelled run ends in the timeline as "Cancelled" and not as a failure, and a run that was
  started again says in plain words that it is queued (#997).
- The page of a team run that is gone, or that you may not see, stops asking for it again every
  1.5 seconds (#997).
- The Executions page asks only for the agent team runs it shows, without their definition and
  output. It read the 100 newest runs in full, and a step of an older run had no team name.
  `GET /api/v1/team-runs` takes `ids` (up to 100 run ids) and `details=false` for this (#997).
