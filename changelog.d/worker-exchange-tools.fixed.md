- The worker tool broker now serves Exchange connector tools; `exchange` was missing from
  the connector filter, so agents saw zero mail tools and fell back to shell commands.
- Worker request bodies replace NUL characters before posting, so tool results or mail
  text containing `\u0000` no longer make execution-event and audit writes fail with 422.
