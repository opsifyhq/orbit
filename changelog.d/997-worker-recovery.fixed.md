- A cancelled run whose worker is lost, restarted or stops reporting ends as cancelled
  instead of failed, so assigned work and team queues do not start it again (#997).
- Running work survives a restart of the API or an outage of the database longer than 90
  seconds. ORBIT gives the workers 90 seconds to report again before it ends their runs as
  `worker_lost` (#997).
