- Every user now joins the organization's Default access team when created (owners and
  admins as lead, others as member), so a new operator or viewer sees Default-owned
  resources under strict team isolation. **Upgrade:** migration 0082 adds users who are in
  no access team at all; someone already placed in another team is left alone. See [access teams](docs/guide/access-teams.md).
- A harness-managed provider can be named in `spec.model.provider` by its ORBIT name or by
  the harness's own provider id; the harness receives its own id, the provider's default
  model when the agent sets none, and its credential. A disabled one is refused. See
  [providers](docs/guide/providers.md#harness-managed-providers-in-an-agent).
- The run prompt leaves out the "Input data" block when a run has no payload, so models
  follow the run instruction instead of answering that the input is empty.
- A request body that does not decode is a 422 whose `details` name the field
  (`spec.connectors[0]`) and serde's reason, instead of a bare "invalid fields".
- Compose: worker profiles launched from the local stack use the locally built `:dev`
  images instead of pulling published ones ([local setup](docs/development/local.md)).
- Members with `agents:write` who may use an agent or skill can propose a change to it;
  deciding still needs manage access and `approvals:decide`.
- Approvals show who decided them (`decidedByEmail`).
- Web app: list toolbars and segmented filters wrap or scroll instead of clipping on narrow
  screens, role menus keep a fixed order and the SSO default role never offers Owner, and
  assorted wording and layout fixes across lists, run pages and Studio forms.
