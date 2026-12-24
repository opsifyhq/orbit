- A run no longer starts without a connection of its team, or without the list of what it
  may do, because the database did not answer for a moment. The run goes back to the queue
  or the worker asks again (#997).
- Workers that ask for work at the same moment each get a run of the same agent, up to the
  agent's limit. The second one went away with nothing until its next question (#997).
