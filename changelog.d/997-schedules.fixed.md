- A short database failure while ORBIT checks whether a scheduled run, a runtime, a team
  step or assigned work may start no longer counts as a refusal. Before, it could stop a
  runtime, fail a team run or end the work for good (#997).
- A team schedule is skipped, not failed, while the license's daily limit or an agent's
  hourly quota is reached or the harness is not available. Before, five such ticks switched
  the schedule off for good (#997).
- Saving an agent or team whose schedule was switched off by failures no longer starts the
  run it missed at once. The schedule continues with its next time (#997).
- The last run of a schedule stays visible when it was more than 30 days ago (#997).
- The Schedules page shows **Pause** and **Resume** only to who may do it, and says who can resume
  a schedule that somebody else made. Before, the button was there for everyone whose role changes
  schedules and could be refused. A trigger in the API has `canPause` and `canResume` (#997).
