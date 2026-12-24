- A team run whose step waits for an approval now says **Waiting for approval** on its page
  and in the list, and links to that step. The step and its request link back to the team
  run. The team page marks agents that can change data or publish (#989).
- A queued run no longer says that a worker is busy when it has a free slot or has stopped:
  workers report how many runs they take, and `GET /api/v1/workers` has `freeSlots`. A
  worker from before this version works as before; the notice then says when it was last
  seen (#989).
