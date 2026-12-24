- The **Readiness** card of a team no longer calls a worker able to take the work when the
  queue would never give it any: one for another harness, one whose setup is turned off or
  does not serve the team's first agent, or one started for a single run (#997).
- **Readiness** no longer says **Setup needed** for a team that starts its own workers
  (`autoLaunch`) while no worker is online (#997).
