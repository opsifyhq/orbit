- Pi and OpenCode wait for the decision about a built-in tool, such as `bash`, as long as
  the approval window lasts. After about five minutes they stopped waiting, so a later
  approval had no effect (#997).
- OpenCode runs an agent with an ORBIT model provider on the model of that provider. A model
  in the agent's OpenCode harness settings replaced it, as Pi already prevented (#997).
  **Upgrade:** an agent that named another model there on purpose now uses the provider's
  model. Change the model of the agent instead.
- Long-running OpenCode instances show letters such as é whole in the timeline when an event
  arrives in pieces, and count every child session of a run, also past 200 (#997).
- Pi runs count cached input as input tokens: everything in the total that Pi reports and
  that is not output (#997).
