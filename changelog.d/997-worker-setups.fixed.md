- Emptying **Harness auth secret** of a worker setup, or switching it to a harness without
  one, removes the secret. It was reported as saved while the worker kept it (#997).
- A worker setup asks to relaunch its running worker only after a change that needs it: also
  for agents and variables, and no longer for a new name or for no change at all (#997).
