- A scheduled team run works on the team's repositories and branch, and a run from the team
  queue uses the team's base branch.
- Changing a schedule that a person paused leaves it paused. A schedule that can never fire
  is refused.
- A workflow stops when the worker of a step is lost, also when the step has a "failed"
  line. **Upgrade:** a workflow run that already went on past such a step ends as failed.
- A lost harness session of a 24/7 agent is replaced by a new one, instead of failing five
  times and stopping the agent. A restart is no longer undone by the check that ran at the
  same moment.
- Disabling a worker setup lets its runs finish, and a setup with a live worker cannot be
  deleted. A worker launch that a person restored stays restored.
- A worker that was started for one run no longer makes waiting runs of other agents count
  against their limit.
- A run that the platform ends shows "An action was not done" when an action was refused.
- "Run again" copies only what a person may set.
- Checking out several large repositories is no longer ended as "worker did not start".
