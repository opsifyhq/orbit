- When ORBIT starts a worker for a run that may run anywhere, it does so where the launcher
  can start workers. On Kubernetes it tried Docker, so the worker never started and the run
  kept waiting (#950).
- ORBIT can set up a worker for a second agent on the same harness. The setup's name was
  already taken, so the run kept waiting (#950).
