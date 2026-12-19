- Schedules accept only standard five-field cron expressions (or nicknames such as
  `@daily`); a six- or seven-field expression with seconds, such as `* * * * * *`, was
  accepted through the API and import and then started a run on every scheduler tick.
  **Upgrade:** a trigger, team or responsibility already saved with a seconds field
  keeps running, but at most once a minute; edit it to five fields (saving a team or
  an agent that still has one is refused until then).
- An agent whose stored definition has a legacy `harness` without `config` opens again
  in the web app; it used to show "This agent's configuration cannot be shown".
- Connector manifests name OAuth 2 authentication `oauth2`, as clients send it; it was
  serialized as `o_auth2` and a manifest that said `oauth2` did not parse. The old
  spelling is still read.
- Worker profile CPU and memory sizes follow the Kubernetes quantity grammar: `512k`,
  `1.5Gi`, `1Pi` and `1e3` are accepted, `512K` (which Kubernetes refuses) is not, and a
  CPU size below a millicore rounds up to `1m` instead of becoming `0`, which Docker
  reads as no limit.
- A schedule trigger's task (20,000) and a harness provider name (120) are limited in
  characters, as the messages and the web form say, not in bytes, so non-ASCII text
  the form accepts is no longer refused by the API.
- A skill imported without a slug gets one derived the same way everywhere, at most 48
  characters long; a long skill name produced a slug that the import then refused.
- A run of an agent with platform model management on Claude Code, which cannot take
  a platform provider, is refused with a validation error on `spec.model.management`
  instead of silently using the Claude Code CLI's default model.
  **Upgrade:** set such agents' model management to `harness`, or run them on
  OpenCode or Pi.
