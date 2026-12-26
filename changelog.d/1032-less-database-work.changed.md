- Lists, live run pages, idle 24/7 agents and API requests ask the database less often. The
  Workers page asks the launcher at most every 10 seconds, and an issue that cannot be
  updated is tried again after a minute instead of every 2 seconds. New indexes serve the
  approval history, a team's runs and the delete of an agent.
- `/metrics` answers without the database's numbers when PostgreSQL does not respond.
