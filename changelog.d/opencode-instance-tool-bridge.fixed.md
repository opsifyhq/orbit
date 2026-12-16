- A turn on a long-running OpenCode instance now waits until OpenCode has connected to
  ORBIT's tools. Before, a turn that started too early ran without them and was still
  reported as succeeded. If the tools do not become available in time, the turn fails and
  says so.
- A long-running OpenCode instance whose workspace path contains a symlink now gets ORBIT's
  tools, and its permission requests are answered.
