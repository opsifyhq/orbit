- An OpenCode execution now waits until OpenCode has connected to ORBIT's tools before the
  model is asked. Before, an execution on a busy worker could run without them and was
  still reported as succeeded. If the tools do not become available, the execution fails
  and says so.
