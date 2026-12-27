- A notification for failed runs is also sent for a run that reached its time limit; a
  webhook receives `execution.timed_out`.
- A notification shortens a long task, and Slack no longer reads a run's text as a mention
  or a link.
- A mail server that does not answer holds back only its own notifications, and two API
  replicas no longer send to one notification at the same time.
