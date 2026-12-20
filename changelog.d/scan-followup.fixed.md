- A Docker worker profile can no longer save, import or bootstrap a CPU limit below
  `10m` (0.01 CPU), which Docker refuses as `--cpus`; the launcher fails such a launch
  with the reason, and `ORBIT_DISPATCH_CPUS` below `0.01` keeps the default. A profile on
  another target keeps the limit, and its Docker and Compose snippets leave it out with a
  note. **Upgrade:** a stored `docker` profile with a CPU limit below `10m` cannot be
  saved again, even for another change, until the limit is raised. See
  [worker profiles](docs/guide/worker-profiles.md).
- With team isolation off, a lead of the owning access team now finds the team's private
  worker profiles' launches and its agents' change proposals in their lists, totals and
  the pending proposal count, as they could already open them by id.
- Pull requests created through a GitHub Enterprise Server connection are confirmed:
  the receipt carries the link, the completion comment links it, and a run with a
  rejected approval is no longer failed as "no pull request was confirmed". Links are
  checked against the instance of the connection.
- A connection's **Used by** list names the responsibilities that use it (without a
  link, as they have no page) and counts them in its summary; they were left out or
  linked to the Workers page.
- The audit log labels provider and connection tests ("Model provider tested",
  "Connection checked"), and the connection form shows a missing name under its field.
- A model provider saved with a gateway key header before such names were refused can
  be saved again with the header unchanged, and `Idempotency-Key` and cache key headers
  are accepted. The refusal of a credential header no longer points to a credential
  option that does not exist: the provider's credential is sent only as
  `Authorization: Bearer`.
