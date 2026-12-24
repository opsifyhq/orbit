- **Executions** finds a run by its ID and by what its actions were aimed at, such as
  `example/docs`, and the search in the sidebar opens a run by its ID. Targets are kept from
  this version on (#989).
- **Schedules** links to the last run a schedule started, with its status, and pausing asks
  first and says that a run already started goes on (#989).
- A failed action in a run names and links the connection it used. When the service refused
  the credential (401), the connection's last check shows as failed, until it is checked
  again or gets a new credential (#989).
- Dates with a time name their time zone (#989).
