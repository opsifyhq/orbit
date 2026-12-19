- A tool policy with a blank `commandRegex` is refused, and a deny or
  require-approval rule stored with one now restricts instead of matching nothing.
- Exports and import reports redact keys such as `accessTokens`, `refreshTokens` or
  `apiTokens` again; only exact token budget names such as `maxTokens` are kept.
