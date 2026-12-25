- A `deny` or `require_approval` tool rule with `pathGlob` now also applies to the paths
  inside a shell command. **Upgrade:** such a rule for `bash` applies to more commands than
  before; that includes a command with a `~` path when the rule has an absolute path, as for
  other tools. See [Tool policies](docs/guide/tool-policies.md).
