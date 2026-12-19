- A GitHub `repo.push` that policy allowed without a review no longer pushes a team
  repository checked out through another connection (a GitLab project or another
  GitHub connection) with that connection's credential. The push is refused before
  anything is recorded or sent; use the push tool of that connection's binding.
- The MCP bridge (`orbit-worker mcp-broker`) and the Claude Code policy hook no longer
  send their loopback requests to the tool broker through an `HTTP(S)_PROXY` set in
  the harness environment, which exposed the execution's broker token and the tool
  arguments to the proxy.
