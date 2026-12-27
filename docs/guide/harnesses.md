# Harnesses

A harness is the agent runtime a worker starts for a run (OpenCode, Pi, Claude Code, the mock
harness).
ORBIT does not run agents itself: a harness adapter on a worker does. **Settings →
Workers → Harnesses** (`/harnesses`) shows the registered adapters and which
workers offer them. The page is read-only; adapters are built into ORBIT, not added here.
The page opens with **Ready here**: the harnesses ORBIT supports that a worker online now
offers. The mock harness is left out, because it only simulates. Without one, the page says
**No harness is ready yet** and links to Workers.

## Implementation status

Each harness has an implementation status, which comes from the adapter itself. The page
shows a card for the available ones and names the others under **Not usable yet**:

| Status | Meaning | Harnesses |
|---|---|---|
| **Available** | Covered by contract and process tests and verified against the real harness CLI | mock, OpenCode, Pi, Claude Code |
| **Scaffolded** | Implemented, with contract and process tests passing, but not yet verified against the real harness CLI; run it only for testing | none at the moment |
| **Planned** | Registered so it can be named; execution fails closed | generic |

Only available harnesses can be chosen as the [default harness](settings.md#general), for
a run in [Start work](start-work.md) or for a harness-managed
[provider](providers.md). The tested versions are listed in the
[runtime contract](../architecture/runtime-contract.md).

## Harness cards

Each card shows the harness name, what it is and whether it is **Ready** or has **No worker
online**. **Technical details** opens its name in the API, the execution modes it supports,
its longest run and its capabilities: sessions, resume, streaming, cancel, long-running
instances, harness-managed providers, platform providers and usage reporting. It also shows
its health, with the time of the last report. Health comes from the heartbeats of
live workers that offer the harness, not from a check the API runs itself.

A harness without platform providers (Claude Code) cannot use an ORBIT provider model. A
run on it of an agent whose model ORBIT manages is refused, and an agent that pins it as
its harness cannot be saved with such a model. In Agent Studio, open **Advanced** in the **Model** section and set **Who manages the
model** to **The harness**, or run the agent on OpenCode or Pi.

## Workers

Below the harnesses, **Workers** says how many live workers are reporting in and which
harnesses they offer (for example "OpenCode on 2, Pi on 1"). **Open Workers** goes to the
Workers page, where each worker is listed and where you create the worker setups that
start workers for a harness ([Workers and worker setups](worker-profiles.md)).

## Which harness a run uses

The harness is chosen per run, not stored as the agent's identity. See
[Agents](agents.md#harness-and-placement) for the order: the harness sent with the run,
then a trigger's or an older agent version's harness, then the installation default from
**Settings → General → Installation default harness**.

## API

- `GET /api/v1/harnesses`: the registry with descriptors, capabilities, implementation
  status and health.
- `GET /api/v1/workers`: live worker heartbeats, including the harnesses each worker offers.
- `GET/PUT /api/v1/settings/harness`: the installation default harness.
