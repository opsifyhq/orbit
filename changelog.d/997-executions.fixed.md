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
