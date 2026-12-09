- Claude Code headless adapter (scaffolded): `claude -p` stream-json execution, session
  resume, usage/error mapping, and a `PreToolUse` hook that sends every native tool through
  the worker broker `/policy`. `bypassPermissions` is rejected and hook failures deny the
  tool. A pinned real-harness test and worker image remain before it is marked available
  (#41).
