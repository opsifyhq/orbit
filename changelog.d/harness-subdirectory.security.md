- When an agent's OpenCode settings name a `workspaceSubdir`, the worker now also removes the
  plugins, tools, agents and settings that a repository ships in that directory and its
  parents, as it already did at the top of the repository. `repo.commit`, reviews and
  completion checks leave ORBIT's own files in that directory out. **Upgrade:** an agent
  that relied on a repository's OpenCode plugins or agents in such a directory no longer
  gets them; bring them in through the agent's own settings.
