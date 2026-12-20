# Self-learning proposals

Self-learning is an opt-in control-plane analysis of completed executions. It is disabled
by default and never modifies a running execution. The deterministic first pass looks at
the trace (repeated identical tool calls, failed/tool retries, approval detours, unavailable
tool attempts, tool-call/token volume) and can optionally ask an enabled API-callable
provider for a short advisory note. Harness-managed providers are not used.

## Settings

Configure under **Settings → General → Self-learning** (`/settings/self-learning`) or
`GET/PUT /api/v1/settings/self-learning`: `enabled`, `mode` (`propose` default or
`auto_apply_instructions`), eligible resources (`agent`, `skill`), `minToolCalls`,
`minTokens`, `maxProposalsPerDay`, optional provider/model and output/timeout bounds.
Per-organization budgets are enforced; archived agents and executions without usable trace
events are skipped. Analysis is idempotent per terminal execution and failures are audited
without affecting the run.

The background pass analyzes only executions that finished after self-learning was turned
on. Turning it on records the time as `enabledAt`; turning it off clears it. Executions that
finished earlier are recorded as skipped, so enabling it does not work through a backlog.
While self-learning is on, `POST /api/v1/self-learning/analyze/{execution_id}` analyzes
one terminal execution on request, whenever it finished; while it is off, the call reports
`skipped`.

## Proposals and review

A resource has at most one open proposal per base version, and an execution produces at
most one proposal per resource. Analysis drafts only against an agent's current version; a
run on an older version, or a resource that already has an open proposal for its version,
produces no new proposal.

Every proposal records the source execution, exact base version, observed bounded signals,
before/after prose, rationale, confidence, risk, estimated call/token savings and optional
model provenance. Proposals are ordinary pending change proposals underneath, so approval
uses the existing change-review/version lifecycle and stale base versions become expired
instead of overwriting newer work. Default mode only proposes. The optional
`auto_apply_instructions` mode applies only the rendered instruction/procedure prose via a
new immutable version; it never changes tools, connectors, skills allowlists, autonomy,
approvals, access, providers, budgets, triggers or scripts.

API: `GET /api/v1/self-learning/proposals`, `GET /api/v1/self-learning/proposals/{id}`,
`POST .../{id}/approve|apply|reject`, `POST /api/v1/self-learning/analyze/{execution_id}`.
Agent and Skill pages show an **Improvements** section with evidence, proposed text and
approve/reject actions. Applied changes affect future executions only. Live provider E2E is
the final external gate.
