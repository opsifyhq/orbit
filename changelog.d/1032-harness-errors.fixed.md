- A failed run shows the end of what the harness printed, where the reason is, and not the
  first warnings.
- Pi sends the extra headers of a model provider. ORBIT passes their values in the
  environment and does not write them to a file.
- An `allowedTools` entry for Claude Code that reads as a command line flag is reported when
  the agent is saved, not when it runs.
