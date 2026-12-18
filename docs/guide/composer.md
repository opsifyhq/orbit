# Guided setup (composer)

The composer drafts an Agent, Skill or Agent Team from a short questionnaire. It is a
separate control-plane drafting surface, never an execution: the model has no tools,
connector credentials or autonomy, and a draft is never saved or activated automatically.

## Flow

Open **Guided setup** directly in **Start work → Who** when creating an Agent or Agent Team
for the run, or from **Skills** for a Skill (the standalone `/composer` page remains
available). Fill three short steps — the job, boundaries, and style/model — or call
`POST /api/v1/composer/draft` with `resource` (`agent`, `skill` or `team`) and answers.
Without AI, Orbit fills its standard prompt template directly from the answers; no provider
is called. Optionally choose an enabled, API-callable provider (OpenAI-compatible or
Anthropic) and a model from that provider's catalog (never a free-form model field);
harness-managed subscriptions are rejected. If the model is unavailable, times out,
returns invalid JSON or no provider is configured, the standard template still returns a
draft with plain warnings and `fallback: true`.

The response carries `draft`, `rendered`, `warnings` and `provenance` (template version,
provider/model/protocol, latency, tokens, generated time and input hash). Credentials stay
server-side; answers are redacted and bounded before any model call. Model output is
treated as untrusted prose only: it cannot add capabilities, connections, required tools,
approvals, autonomy or access. Unknown tools are omitted with a warning; team drafts always
require explicit agents and review in Team Studio.

Composer drafts are requests, not saved resources. Review and edit the prompt in the
preview, then **Continue in Agent/Skill/Team Studio**: the normal editor opens pre-filled,
and nothing is saved until you press Create there. The Work flow preserves the task and
selection and returns to Start work after creation. Requests are
rate-limited per user and audited without prompt content. Live paid-provider E2E remains
the external verification gate.
