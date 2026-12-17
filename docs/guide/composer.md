# Guided setup (composer)

The composer drafts an Agent, Skill or Agent Team from a short questionnaire. It is a
separate control-plane drafting surface, never an execution: the model has no tools,
connector credentials or autonomy, and a draft is never saved or activated automatically.

## Flow

Open **Guided setup** in the sidebar or call `POST /api/v1/composer/draft` with `resource`
(`agent`, `skill` or `team`) and answers. Deterministic templates render a structured draft
and a reviewable definition. Optionally select an enabled, API-callable provider
(OpenAI-compatible or Anthropic) and model; harness-managed subscriptions are rejected.
If the model is unavailable, times out, returns invalid JSON or no provider is configured,
the deterministic template still returns a draft with warnings and `fallback: true`.

The response carries `draft`, `rendered`, `warnings` and `provenance` (template version,
provider/model/protocol, latency, tokens, generated time and input hash). Credentials stay
server-side; answers are redacted and bounded before any model call. Model output is
treated as untrusted prose only: it cannot add capabilities, connections, required tools,
approvals, autonomy or access. Unknown tools are omitted with a warning; team drafts always
require explicit agents and review in Team Studio.

Composer drafts are requests, not saved resources. Copy/apply the rendered JSON/YAML into
the normal Studio/editor and save through the existing validated endpoints. Requests are
rate-limited per user and audited without prompt content. Live paid-provider E2E remains
the external verification gate.
