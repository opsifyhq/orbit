- Schedules accept only standard five-field cron expressions (or nicknames such as
  `@daily`); a six- or seven-field expression with seconds, such as `* * * * * *`, was
  accepted through the API and import and then started a run on every scheduler tick.
  **Upgrade:** a trigger, team or responsibility already saved with a seconds field
  keeps running, but at most once a minute; edit it to five fields (saving a team or
  an agent that still has one is refused until then).
