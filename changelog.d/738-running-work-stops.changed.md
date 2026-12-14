- Retiring a responsibility now stops its running work (#738): the work is
  cancelled with the reason and its run is asked to stop. The same happens when the
  owner is disabled, loses the permission or a connection, or the agent is no
  longer active, and such a run is refused its context, credentials and Git
  proposals at once. Pausing a responsibility lets running work finish and starts
  nothing new.
