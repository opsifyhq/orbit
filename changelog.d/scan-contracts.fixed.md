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
