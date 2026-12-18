- Self-learning now starts analyzing only executions finished after it was enabled, skips
  the historical backlog, and keeps at most one open proposal per resource/base version.
  Migration `0126` collapses duplicate pending proposals and supersedes their linked
  change proposals.
