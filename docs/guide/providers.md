# Model providers

A model provider tells ORBIT where an agent's model comes from. It is either an endpoint
with a credential that ORBIT stores, or a harness that signs in by itself. Open
**Connections** in the sidebar and choose the **Model providers** tab (`/models`). Adding and changing providers
needs `providers:write`.

An agent names a provider and a model. Without a provider that works, a real harness has
no model to call. The mock harness needs none.

## Add a provider

1. Open **Model providers** and choose **New provider**. The form shows one section
   at a time.
2. **Type**: pick one. The type cannot be changed later.

   | Type | Pick it when |
   |---|---|
   | **OpenAI-compatible** | You have an API key for a hosted service with an OpenAI-style API, or you run a model server yourself (vLLM, LiteLLM, a gateway, any `/v1` API). |
   | **Anthropic** | You have an Anthropic API key. |
   | **Harness-managed** | The harness signs in by itself, for example OpenCode Go or Claude Code. ORBIT normally stores no key for it. |

3. **Connection**: enter a **Name**. For an OpenAI-compatible provider, **Fill in from**
   fills the **Base URL** for a known service, or you type the address. Enter the key
   under **Credential**. For a harness-managed provider, pick the **Harness** and enter
   the **Provider name in the harness**.
4. Choose **Test connection**. It asks the endpoint for its model list and changes
   nothing. **Use these models** takes the list over into the form.
5. **Models**: check the **Model list** and choose the **Default model**.
6. Choose **Create provider**.

## Check and use it

- The list shows each provider as **Reachable**, **Test failed**, **Not tested**,
  **Enabled** (harness-managed, cannot be tested) or **Disabled**.
- **Test connection** checks the model list only. It sends no prompt. See
  [Test the provider](first-real-run.md#2-test-the-provider).
- To use the provider, name it on an agent: Agent Studio, **Model** section. See
  [From the demo to a real run](first-real-run.md#4-set-the-model-on-the-agent).

If the key is refused or the address is blocked, see
[Troubleshooting](troubleshooting.md#the-model-key-is-refused).

## Reference

The rest of this page is reference: the provider kinds, known endpoints, the screens in
detail, the outbound network policy and the API.

ORBIT supports three provider kinds:

| Kind | Auth | Use |
|---|---|---|
| `openai_compatible` | ORBIT stores an encrypted credential and injects it into the harness | vLLM, LiteLLM, gateways, OpenRouter-style endpoints |
| `anthropic` | ORBIT stores an encrypted Anthropic API key | Native Anthropic Messages API (`/v1/messages`) |
| `harness_managed` | The harness owns credentials (e.g. `opencode auth export`) | Provider inventories managed by OpenCode/Pi |

`anthropic` is resolved to the native Anthropic protocol: OpenCode uses
`@ai-sdk/anthropic` and Pi uses `anthropic-messages`. The base URL defaults to
`https://api.anthropic.com/v1`; model discovery probes `/models` with `x-api-key` and
`anthropic-version`. The key is still encrypted, write-only and sent only to that base URL.

### Known OpenAI-compatible endpoints

These providers expose an OpenAI-compatible API and need no extra ORBIT adapter. Under
**Model providers → New provider**, pick one under **Fill in from** or enter the base URL
directly:

| Provider | Base URL | Credential |
|---|---|---|
| OpenRouter | `https://openrouter.ai/api/v1` | OpenRouter API key |
| DeepSeek | `https://api.deepseek.com` | DeepSeek API key |
| Google Gemini | `https://generativelanguage.googleapis.com/v1beta/openai` | Gemini API key |
| Azure OpenAI (v1) | `https://<resource>.openai.azure.com/openai/v1` | Azure OpenAI key |
| Anthropic (native Messages API) | `https://api.anthropic.com/v1` | Anthropic API key, kind `anthropic` |

Model ids are not bundled: use the provider's `/models` discovery or type the id. Azure
v1 accepts the key as a bearer token; do not use the legacy deployment-specific URL unless
you know your provider endpoint expects it.

### In the app

**Model providers** lists every provider like the other registries: search by name, URL or
model and a filter by type with counts (both kept in the page address, so a filtered list can
be shared and survives Back), the default model and catalog size, a **Test connection**
button on each endpoint row, and row checkboxes for
**Test connection** and, with a license for teams and resource permissions, **Change access**.
The team and access column and its filters appear only with that license.

The status column says what ORBIT knows:

| Status | Meaning |
|---|---|
| **Reachable** | the last connection test passed |
| **Test failed** | the last connection test failed; the reason is shown on the row |
| **Not tested** | no test since the base URL or credential last changed |
| **Enabled** | a harness-managed provider: the harness signs in, ORBIT cannot test it |
| **Disabled** | agents cannot use it |

The result of the last test is stored with the provider, so it is the same for everyone and
after a reload. Changing the base URL or the credential clears it.

Each provider has a page with **Test connection**, **Edit**, and **Disable**, **Export as
YAML** and **Delete provider** under ⋯. **Used by** lists the agents and agent teams that
name the provider. Disabling one that is in use asks first and names them, because their
runs fail until it is enabled again. A provider that is still in use cannot be deleted (the
API answers `409` with the users in `details`, path `usedBy`); the delete also lists
worker variable sets and worker setups that name its stored credential, which **Used by**
leaves out because disabling the provider does not affect them.

**New provider** and **Edit** open the provider form, one section at a time:

- **Type**: OpenAI-compatible, Anthropic or Harness-managed (fixed after creation).
- **Connection**: for a new OpenAI-compatible provider a known service to fill in from, then
  name, base URL (or the harness and its provider name), the write-only credential, **Test
  connection**, and **Enabled**. Only available harnesses can be chosen; scaffolded and planned ones
  cannot.
- **Models**: the catalog (one per line) and the default model. OpenAI-compatible and
  Anthropic providers need a default model.
- **Limits**: context window (at least 128), max output tokens per response and, for OpenAI-compatible,
  what the endpoint supports. A run can request many responses. This setting does
  not cap total run usage. Hidden for harness-managed providers.
- **Team & access**: only with a license for teams and resource permissions.

Problems are shown on the field they belong to, and the section list counts them.

### Models

`config.settings.models` is the model catalog the model fields of agents and teams offer;
every provider kind accepts it. **Test connection** only reports: it probes `/models` (when
`compat.modelsEndpoint` is enabled), says whether the endpoint answered and how its list
differs from the stored one, and changes nothing. Taking the list over is a separate step:
**Use these models** in the form (saved with the form) or **Import model list** on the
provider's page, which asks before replacing a list that differs. Endpoints without `/models`
can use a free-text model.

Over the API, `POST /api/v1/providers/{id}/test` stores the discovered models unless it is
called with `?saveModels=false`; either way it records the test result, returned as
`lastTest` on the provider. `GET /api/v1/providers/{id}` reads one provider and
`GET /api/v1/providers/{id}/usage` lists what uses it.

### Credentials and the base URL

The stored API key is only ever sent to the provider's `baseUrl`. To keep it that way,
**changing `config.baseUrl` on a provider that has a stored credential requires sending a
new `credential` in the same update**; otherwise the API answers `422` ("re-enter the API
key when changing the base URL"). The old key is never sent to the new host.

Testing a saved provider sends the stored key to the endpoint and records the result (and,
unless `saveModels=false`, the discovered models), so it requires the right to manage the
provider, not just to view it.

### Outbound network policy

ORBIT makes requests to URLs that users configure: provider endpoints, connection tests,
notification webhooks and work-source (GitHub/GitLab) base URLs. These requests go through an
address policy so a manager cannot point ORBIT at internal services or the cloud
metadata endpoint:

| Target | Default | Can be allowed? |
|---|---|---|
| Loopback (`127.0.0.0/8`, `::1`), link-local (`169.254.0.0/16`, `fe80::/10`) | blocked | yes, via `ORBIT_OUTBOUND_ALLOWED_HOSTS` |
| Private ranges (RFC 1918, CGNAT `100.64.0.0/10`, IPv6 ULA) | **allowed** (self-hosted model servers and GitLab usually live there) | block with `ORBIT_OUTBOUND_ALLOW_PRIVATE=false` |
| Cloud metadata and platform services (`169.254.169.254`, `169.254.170.2`, `169.254.170.23`, `168.63.129.16`, `100.100.100.200`, `fd00:ec2::254`, `fd00:ec2::23`, `fd20:ce::254`), unspecified, multicast, broadcast, reserved | blocked | never |

- `ORBIT_OUTBOUND_ALLOW_PRIVATE` (default `true`): set `false` for a strict, internet-only
  deployment.
- `ORBIT_OUTBOUND_ALLOWED_HOSTS`: comma-separated hostnames, IPs or CIDRs that are exempt,
  for example `localhost,ollama.internal,10.20.0.0/16`. Use it for a model server on the
  same host (`localhost`).
- `ORBIT_OUTBOUND_MODE` (default `open`): `allowlist` lets only the hosts in
  `ORBIT_OUTBOUND_ALLOWED_HOSTS` through, by name or range. It is meant for a disconnected
  site. A refused target shows `endpoint refused (not_listed)`. A provider or connection
  that would use a host off the list, its public default included, is refused when saved.
  Any value other than `open` is read as `allowlist`. See
  [Network and trust](../development/disconnected-kubernetes.md#network-and-trust).
- Helm: `outbound.mode`, `outbound.allowPrivate` and `outbound.allowedHosts`.
- Host names are resolved and every resulting address is checked, also at connection time
  (so DNS rebinding does not bypass it). Redirects are followed only within the same host and
  port, or from `http` to `https` on that host, because the credential goes with them. Set
  the final address when a server redirects to another port.
- Failures are reported as a category (`blocked`, `dns`, `connect`, `tls`, `status N`),
  not the raw error. A blocked target shows `endpoint refused (blocked)`. What to do is in
  [An address is refused by the outbound policy](troubleshooting.md#an-address-is-refused-by-the-outbound-policy).

### Harness-managed providers in an agent

An agent names a harness-managed provider in `spec.model.provider` either by its ORBIT
name or by the harness's own provider id (`config.provider`); ORBIT looks for the name first. Either way the harness receives its own
provider id, the provider's default model when the agent sets no model, and the
provider's stored credential if it has one. A disabled harness-managed provider is refused
when the worker fetches the run's context (409 "provider '…' is disabled"), so the run fails
instead of starting with the harness's defaults.

### Using OpenCode as a platform provider

Create an `openai_compatible` provider with the OpenCode gateway base URL and API key if
you want ORBIT-managed credentials instead of a harness auth Secret.

### Decoupling from the agent

The agent stores its model. The harness is chosen for each run: by the request, the
schedule or the installation default. The model is chosen per agent, for a team or per team step; a worker setup names
neither a provider nor a model. There is no hardcoded provider or model inventory in the
control plane.

### Renaming a provider

Renaming a provider updates current agent specifications and Agent Team model, step and
workflow node overrides in the same transaction.
Historical agent versions are left unchanged so their checksums and audit trail stay intact.
Deleting a provider is refused while any agent or team still references it, or a worker
variable set or a worker setup's mapping names its stored credential.
