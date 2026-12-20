- The execution page shows every event of a run with more than 500 events: it reads the
  history page by page, and the live stream resumes after the last loaded event instead of
  replaying the whole run on every connect.
- People whose role or API token holds the `*` permission see every control the API allows
  them (settings, tokens, stop, retry, archive and delete).
- Auto mode and self-learning settings are read-only for people without `settings:write`.
  The self-learning form shows load errors instead of a skeleton, checks its numbers
  against the API's limits next to each field, and asks for a model once an analysis
  provider is chosen. The auto mode form checks its numbers the same way and asks for a
  provider and model before an enabled save or a connection test.
- Approving a self-learning proposal refreshes the agent or skill, its versions, change
  proposals and the dashboard, and only the clicked proposal shows a spinner.
- Connection, environment and output pages say "not found" only when the object is
  missing, "no access" for a 403, and offer Retry when loading failed.
- Adding items to a team's queue counts only new items and says how many were already
  queued.
- Starting a team run sends an idempotency key, so a double click or a retried request
  starts one run.
- An API error without a response body keeps its status, so an expired session goes to
  sign-in and pages can tell "no access" from "not found".
- A published agent or team shows its Agent Card path after a reload.
- Deleting agent memory asks with a destructive confirmation, and "Clear all" no longer
  states a count taken from a capped list.
- The worker bootstrap dialog no longer asks for a database, NATS or master key, which
  workers do not use.
- Agent Studio no longer offers an ORBIT provider for an agent whose stored harness cannot
  use one (Claude Code), and warns when an agent's ORBIT-managed model would be refused on
  its harness or the installation default.
- A worker profile stored with "Selected agents" and no agent opens with the problem
  shown at the agent list, so it can be fixed before saving.
- Saving a GitLab or webhook connection no longer rewrites its URL fields when the URL was
  not changed. A GitLab connection with a separate clone host keeps it, one without
  `cloneBaseUrl` does not gain one, and a rename no longer asks for the credential again.
- Clearing a model provider's context window or max output now removes it instead of
  keeping the stored value. An Anthropic provider saved without a base URL no longer
  gains the default one on edit, so a rename does not ask for the API key again.
- The provider form shows what the API refused next to the field it names, including
  the base URL, model, limits and the harness provider name, instead of only in a list.
- Agent Studio requires a model when ORBIT manages it, as the API does, and no longer
  offers "Provider default" there. A missing provider or model shows next to its field.
- Emptying the Agent Studio timeout to type a new value no longer saves a one-second
  timeout. An empty box means the 5-minute default, and an out-of-range value says so.
- Agent Studio stops at 50 constraints and 20 triggers and checks an event subject's
  characters and length, with the error next to the field, instead of failing on save.
- Team Studio checks the timeout and the work source's max items, max attempts and poll
  interval against the API's ranges, and an emptied box is an error next to it instead
  of a 0. Ready labels can be typed with commas and spaces again.
- Team and connection forms show what the API refused in the section that holds the
  field, as the agent, skill, output and provider forms do, instead of only in a toast.
- Saving an agent team that someone else changed while it was open is refused instead of
  overwriting their change.
- Jumping from one model provider, connection, output or environment edit page to
  another through the command palette starts a fresh editor instead of carrying over
  the previous form.
- A new output starts on specific agents, and "Every agent" is offered only to owners and
  admins, who are the only roles the API lets manage an organization-wide output.
- Replacing an output's stored SMTP or S3 credential requires both parts. Typing only
  one of them no longer sends an incomplete credential.
- Cancelling a run, deciding its approval or watching it finish no longer rereads its
  whole event history page by page. The live stream continues the history instead.
- Approving or rejecting a self-learning proposal also refreshes the open change proposal
  it created.
- The Start work page no longer says teams cannot run on a schedule. It points to the
  team's triggers in Team Studio.
