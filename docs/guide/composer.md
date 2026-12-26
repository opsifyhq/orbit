# Guided setup

Guided setup drafts an agent, a skill or an agent team from a few plain questions (an
agent team only for a role that can create teams). It is
the first thing **New agent** offers. It is a drafting screen, never an execution: nothing
runs, and nothing is saved until you choose Create.

## Where to find it

- **Agents → New agent**, and **New agent** on the Overview: Guided setup comes first.
  **Set everything myself** opens Agent Studio instead.
- **Start work → Who → Guided setup**, for an agent or an agent team for this run.
- **Skills → Guided setup**, for a skill.
- The page `/composer` offers all three.

## It works without AI

Guided setup needs no model provider. Without one, ORBIT builds the draft from your
answers and calls nothing; the review then says "Made without AI". If a model provider
with an API key exists (OpenAI-compatible or Anthropic), you can choose it and one of its
listed models under **Style** to polish the wording. A harness that signs in by itself
cannot be used for this. If the model is not available, times out or answers with
something unusable, you still get the draft made without AI, with a warning.

A model only phrases the draft. It cannot add capabilities, connections, command-line
tools, approvals, autonomy or access.

## Starting points for an agent

Under **Start from**, pick one, or **Something else** to start with empty answers:

| Starting point | What the draft gets |
|---|---|
| **Read-only assistant** | Autonomy level 1 (Observe). No schedule, no connection. |
| **Issue triage** | Autonomy level 2 (Recommend). Read capabilities of the GitHub or GitLab connection you choose. |
| **Scheduled report** | Autonomy level 1 (Observe), a schedule on working days at 09:00 in your time zone, and read capabilities of the connection you choose. |
| **Issue to pull request** | Autonomy level 3 (Prepare), so each change waits for approval. On the GitHub or GitLab connection you choose: the read capabilities, plus comment on an issue, commit, push a branch and open the pull or merge request. When the connection allows **Commit, push and open pull request**, the agent gets that too and can ask for the three as [one review](approvals.md#one-review-for-commit-push-and-request). Never merge or approve. |

A starting point fills in the answers and the examples under the questions. You can
change every answer; an answer you wrote is kept when you pick another starting point. A
starting point is not stored: it only sets fields an agent already has (instructions,
autonomy level, a schedule trigger and a connector binding). The connection is optional.
Without one the draft has no binding, and the review says so.

## The steps

1. **The job**: what it is for (required), who it is for, what it receives and what a good
   result looks like.
2. **Boundaries**: rules, things it must never do, what to do when unsure and when to
   involve a person.
3. **Style**: output format and tone. **Advanced** holds "Command-line tools". Naming a
   tool limits which workers can take the run, so leave it empty unless the agent runs the
   tool itself. A tool name workers do not report is left out with a warning.

**Draft without AI** (or **Draft with AI**) is available from the first step on.

## Review and create

When the description says how often ("every morning", "each Monday at 8"), Guided setup offers
that schedule under the first question. Tick the box to add it. The time zone is your
browser's, and the schedule only fires once the agent is active.

The review shows the draft: its name, its description, the instructions as formatted text
(**Edit text** to change them) and, for an agent, **What it can do** in plain sentences.
The name comes from what you described, without the words that say how often.

- For an agent, choose **Create agent**. That is the only Create: the agent is saved as a
  draft and its page opens, saying what it can do now and what its first
  run still needs. When you have model providers, **Model** on the review says which model
  it runs on; the only one there is, is chosen for you.
  **Adjust in Agent Studio** opens the full form with the draft instead; nothing is saved
  until you choose **Create agent** there.
- For a skill or an agent team, choose **Continue in Skill Studio** or **Continue in Team
  Studio**. A team draft has no agents yet, so you choose them there.
- In Start work, **Create agent** saves the agent in the dialog and selects it, with your
  task kept. **Adjust in Agent Studio** leaves for the full form and returns to Start work
  after **Create agent** there.

## API

`POST /api/v1/composer/draft` takes `resource` (`agent`, `skill` or `team`) and `answers`,
and optionally `providerId` and `model`. The response carries `draft`, `rendered`,
`warnings` and `provenance` (template version, provider, model, protocol, latency, tokens,
generated time, input hash and `fallback`, which is `true` when no model wrote the draft).
Credentials stay on the server; answers are redacted and bounded before a model call.
Requests are rate-limited per user and audited without the prompt text.

The API names an agent draft after the "who is it for" answer, or "Operations agent". The
app replaces that with a name taken from the description, and adds the starting point's
autonomy level, schedule and connection, before the review. A client that calls the API
directly gets the API's name.
