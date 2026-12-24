- Assigned work that waits for its next attempt is queued on time, also while more than 200
  pieces of work run at once or one of them cannot be read (#997).
- A team's run for assigned work no longer says "the work was not delivered" after it
  succeeded. The work's own decision says what was delivered, and the upgrade removes the
  wrong result from earlier runs (#997).
