- A tool policy with a blank `commandRegex` is refused, and a deny or
  require-approval rule stored with one now restricts instead of matching nothing.
- Exports and import reports redact keys such as `accessTokens`, `refreshTokens` or
  `apiTokens` again; only exact token budget names such as `maxTokens` are kept.
- Provider configs refuse credential headers (such as `api-key`, `x-goog-api-key`,
  `Proxy-Authorization`, `Cookie`, `X-Auth-Token`, and names ending in `key` or `auth`
  such as `Ocp-Apim-Subscription-Key`, `X-Functions-Key` or `Helicone-Auth`, but not
  idempotency or cache keys such as `Idempotency-Key`), request parameters that hold a
  credential (such as `api_key`, a nested `access_token` or `"password": 12345678`;
  flags and token parameters such as `stop_token_ids` pass), header and parameter
  values that look like keys, and a `baseUrl` with `user:key@`, a query string, a
  fragment or no host, so a key is no longer stored in plain text and returned by the
  API. A provider already saved with such a header keeps it: saving or importing the
  config with the header unchanged is accepted, a new or changed one is refused.
  **Upgrade:** a provider saved with such a request parameter or base URL fails
  validation the next time its config is saved or imported. ORBIT sends a provider's
  credential only as `Authorization: Bearer` (`x-api-key` for Anthropic), so move the
  key into the credential when the endpoint accepts that; a gateway that needs it under
  another header name keeps its stored header for now.
- Creating, updating or importing a tool policy refuses unknown matcher keys, so a
  misspelled key such as `comandRegex` no longer saves a rule that matches every call.
- An allow tool policy with `pathGlob` covers a call only when every path in it
  matches (working directories and paths under other path keys such as
  `notebook_path` included); a path outside the glob could ride along with one inside.
