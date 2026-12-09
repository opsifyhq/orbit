- Agents and skills can name the command-line tools they need (`spec.requiredTools`, skill
  `requiredTools`, SKILL.md `metadata.orbit-requires-tools`), with pickers in Agent and
  Skill Studio. A run stores the tools it needs when it is created, and only a worker that
  reported all of them claims it; a worker that reports none (an older version) claims only
  runs that need none. A queued run says which tools its workers lack, and the worker
  editor warns when the profile's skills or agents need a tool it does not add.
  Design: [ADR 0018](docs/decisions/0018-worker-tool-palette.md).
