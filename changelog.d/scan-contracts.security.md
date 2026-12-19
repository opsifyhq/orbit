- A tool policy with a blank `commandRegex` is refused, and a deny or
  require-approval rule stored with one now restricts instead of matching nothing.
- Exports and import reports redact keys such as `accessTokens`, `refreshTokens` or
  `apiTokens` again; only exact token budget names such as `maxTokens` are kept.
- Provider configs refuse every credential-like header (such as `api-key`,
  `x-goog-api-key`, `Proxy-Authorization`, `Cookie` or `X-Auth-Token`), header values
  that look like keys, and a `baseUrl` with `user:key@`, a query string, a fragment or
  no host, so a key can no longer be stored in plain text and returned by the API.
  **Upgrade:** a provider saved with such a header or base URL fails validation on its
  next edit; move the key into the provider's credential.
- Creating, updating or importing a tool policy refuses unknown matcher keys, so a
  misspelled key such as `comandRegex` no longer saves a rule that matches every call.
- An allow tool policy with `pathGlob` covers a call only when every path in it
  matches (working directories included); a path outside the glob could ride along
  with one inside.
