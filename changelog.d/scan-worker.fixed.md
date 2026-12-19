- A team with two repositories that would share a workspace directory (such as
  `acme/web` and `partner/web` without a `path`, or one path inside another) fails
  its checkout with a clear message instead of using the first clone for both.
- A long-running harness instance is replaced when the credential of its model or of
  a subagent model is rotated, instead of keeping the old one until it restarts.
