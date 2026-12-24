# Self-learning proposals

Self-learning is an opt-in control-plane analysis of completed executions. It is disabled
by default and never modifies a running execution. The deterministic first pass looks at
the run's tool calls and can optionally ask an enabled API-callable provider for a short
advisory note. Harness-managed providers are not used.

| Signal | Counted when |
|---|---|
| Duplicate call | The same tool is called twice in a row with the same arguments. Arguments too large to be stored whole are not compared. |
| Failed calls | At least two tool calls ended in an error. Pi does not report the result of its own tools, so only failed ORBIT tools count there. |
| Approval detour | An approval request was rejected or expired. A granted approval is not a signal. |
| Refused call | Policy denied the call, or the tool is not available to the agent. |

The size of a run alone is not a signal. Analysis reads the first 1,000 tool events of a run.

## Settings

Configure under **Settings → General → Self-learning** (`/settings/self-learning`) or
`GET/PUT /api/v1/settings/self-learning`: `enabled`, `mode` (`propose` default or
`auto_apply_instructions`), eligible resources (`agent`, `skill`), `minToolCalls`,
`minTokens`, `maxProposalsPerDay`, optional provider/model and output/timeout bounds.
A run is considered when it made at least `minToolCalls` tool calls and used at least
`minTokens` tokens; the token minimum does not apply when the harness reports no tokens.
Per-organization budgets are enforced; archived agents and executions without usable trace
events are skipped. Each terminal execution is analyzed once, also with several API
replicas, and failures are audited without affecting the run. An analysis that a stopped
replica left behind is taken over after 15 minutes.

The background pass analyzes only executions that finished after self-learning was turned
on. Turning it on records the time as `enabledAt`; turning it off clears it. Executions that
finished earlier are recorded as skipped, so enabling it does not work through a backlog.
While self-learning is on, `POST /api/v1/self-learning/analyze/{execution_id}` analyzes
one terminal execution on request, whenever it finished and also when it was analyzed
before. The call reports `running` when that execution is being analyzed at the moment, and
`skipped` while self-learning is off.

## Proposals and review

A resource has at most one open proposal per base version, and an execution produces at
most one proposal per resource. Analysis drafts only against an agent's current version; a
run on an older version, or a resource that already has an open proposal for its version,
produces no new proposal. When the agent or skill moves on, its open proposal expires at the
next analysis that concerns it.

Advice that was applied or rejected for an agent or skill is not proposed to it again, also
not on a later version. Of the skills of the agent, its team and the run, only those the run
opened are considered.

Every proposal records the source execution, exact base version, observed bounded signals,
before/after prose, rationale, confidence, risk, estimated call/token savings and optional
model provenance. Proposals are ordinary pending change proposals underneath, so approval
uses the existing change-review/version lifecycle and stale base versions become expired
instead of overwriting newer work. Default mode only proposes. The optional
`auto_apply_instructions` mode applies only the rendered instruction/procedure prose via a
new immutable version; it never changes tools, connectors, skills allowlists, autonomy,
approvals, access, providers, budgets, triggers or scripts.

Auto-apply works only while [change review](change-review.md) is off. Under any other policy
the proposal waits for a person. An applied change names `self-learning@orbit.local` as its
approver, because no person decided it. Turning auto-apply on, or changing its resources,
provider or model, needs every permission (an Owner), not just `settings:write`.

API: `GET /api/v1/self-learning/proposals`, `GET /api/v1/self-learning/proposals/{id}`,
`POST .../{id}/approve|apply|reject`, `POST /api/v1/self-learning/analyze/{execution_id}`.
Agent and Skill pages show an **Improvements** section with evidence, proposed text and
approve/reject actions. Applied changes affect future executions only. Live provider E2E is
the final external gate.
