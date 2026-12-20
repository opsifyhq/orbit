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
  reads as no limit. **Upgrade:** save a worker profile again with a valid size if it
  stores one that is no longer accepted, such as `512K`.
- A schedule trigger's task (20,000) and a harness provider name (120) are limited in
  characters, as the messages and the web form say, not in bytes, so non-ASCII text
  the form accepts is no longer refused by the API.
- A skill imported without a slug gets one derived the same way everywhere, at most 48
  characters long; a long skill name produced a slug that the import then refused.
- Claude Code cannot take an ORBIT (platform) provider, but an agent with platform
  model management ran on it anyway with the Claude Code CLI's default model, without
  saying so. Such a run is now refused with a validation error on
  `spec.model.management`, and so is saving an agent that pins Claude Code as its
  harness with a platform model. Agents that pin no harness still save.
  **Upgrade:** agents that pin Claude Code with an ORBIT provider model now fail when
  they run and when they are saved, and runs of any agent with an ORBIT provider model
  on Claude Code fail, until the model is set to harness management (or the run uses
  OpenCode or Pi). Such agents still load and list.
- Writing a responsibility version refuses a cadence with a seconds or year field, as
  triggers and teams do; versions already stored with one keep running, at most once a
  minute.
- Exports and import reports keep flags whose names look like credentials, such as a
  provider's `skip_special_tokens: false`, and the token ids of known request parameters
  such as `stop_token_ids`; other values under such names, numbers included
  (`"password": 12345678`), are removed, and provider validation refuses them in a
  config. Importing an update keeps the stored value of each key an export removes, and
  only of those.
