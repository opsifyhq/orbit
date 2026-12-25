# Versions and change review

Agents and skills keep every saved version. You can compare any two versions, restore an
earlier one, and require that changes be proposed and approved before they take effect.
Change review is enforced by the API, so it applies to the web app, API tokens, the
control-plane MCP server and imports alike.

## Versions

Every save that changes an agent's configuration or a skill's content creates a new
immutable version. Saving without changes creates none. For agents, a change to only the
name, description or labels is saved in place without a version.

- **Agents**: the **Versions** tab on the agent page.
- **Skills**: the **Versions** section on the skill page. Skills created before this
  feature start their history at their version at upgrade time; earlier content was not
  kept.

Each version row has **Compare** (with the current version) and **Restore**. Under
**Compare versions** you pick any two versions. The comparison is a line diff of the
agent's YAML definition, or of the skill's `SKILL.md`, its name and description
(`skill.yaml`) and each bundled file. It is unified on narrow screens and side by side when
there is room.

**Restore** never rewrites history: it appends the earlier configuration as a new version.
If the agent or skill changed after you opened the page, the restore is refused (409) so a
newer change is not overwritten. A restored agent definition is checked like a new save:
providers, connections and skills it names must still exist and you must be allowed to use
them.

## Change review

Choose a policy in **Settings → General → Change review**. Reviewing more changes needs
`settings:write`. Reviewing fewer, or turning off **A different person must approve**,
weakens an approval control and needs full authority: an Owner, or a custom role with
every permission. While review is on, the policy is changed by a person, never with an
API token.

| Require review for | Effect |
|---|---|
| Nothing (off) | Default. Changes save directly. Anyone may still propose a change. |
| Changes made with API tokens | A change made with an API token (automation, MCP clients, scripts) must be proposed and approved by a person. Changes in the web app save directly. |
| All changes | Every change to an agent's configuration or a skill must be proposed and approved. |

**A different person must approve** (on by default) stops the author of a change from
approving it. A change made with an API token counts as the token owner's.

Under review, these are refused with `403` and the error code `review_required`:

- `PATCH /api/v1/agents/{id}` with a changed `definition` (name, description and labels
  still save directly)
- `PATCH /api/v1/skills/{id}` that changes the name, description, content or files
- `POST /api/v1/agents/{id}/versions/{version}/restore` and
  `POST /api/v1/skills/{id}/versions/{version}/restore`
- `POST /api/v1/import` in update or upsert mode, for the same changes

[Self-learning](self-learning.md) in auto-apply mode also leaves its changes as proposals
while review is on, in either mode.

The web app then asks for a reason and submits the change as a proposal instead. Access
changes (owner team and visibility) are not reviewed and save directly.

## Proposals

A proposal records the proposed configuration, the version it was written against (its
base), a reason, and who proposed it: the user, whether an API token was used, and the
client the caller reported (`User-Agent`; informational, not proven).

**Review → Changes** lists proposals by status, and its tab shows the number waiting. **Review**
is in the sidebar only for people who can decide. Everyone else finds a waiting
proposal on the page of the agent or skill it changes. A proposal page shows the comparison with its base version and, for those who
may decide, **Approve** and **Reject** with an optional note. The author can **Withdraw** it. In
the reason and the comparison, characters that you cannot see or that change the direction of
the text are written out as `⟨U+202E⟩`.

Approving creates the next version in one transaction:

- If the agent or skill moved past the proposal's base version, approval is refused (409)
  and the proposal stays pending. A proposal can therefore never overwrite a newer change,
  for example an automation's proposal written before a person edited the agent. Reject
  it, or propose again from the current version.
- When one proposal is approved, the other pending proposals for the same agent or skill
  become **Superseded**.
- The definition is checked again with the approver's access.

To propose you need `agents:write` and use access to the agent or skill; you do not need
to manage it, so a member who works with an agent can suggest a change to its owners. The
page of an agent or skill you may use but not change has **Propose a change** in place of
**Edit**. If you may only look at it, there is no such button.
An agent's name, description and labels are not part of a proposal.
To decide you need `approvals:decide` and `agents:write`, and manage access to the agent or
skill: the built-in Owner and Admin roles, or a custom role with both permissions. While
review is on, proposals are decided by a person: an API token cannot approve or reject.
Proposals follow the visibility of their agent or skill: someone who cannot see the agent
cannot see, list or decide its proposals (404).

Deleting an agent or skill deletes its proposals.

## Audit

| Action | When |
|---|---|
| `agent.version_restored`, `skill.version_restored` | A direct restore (`fromVersion`, `version`) |
| `agent.change_proposed`, `skill.change_proposed` | A proposal was submitted |
| `agent.change_approved`, `skill.change_approved` | A proposal was approved (`version`) |
| `agent.change_rejected`, `skill.change_rejected` | A proposal was rejected |
| `agent.change_withdrawn`, `skill.change_withdrawn` | The author withdrew a proposal |
| `settings.change_review.updated` | The policy changed |

## API

| Endpoint | Purpose |
|---|---|
| `GET /api/v1/agents/{id}/versions/compare?from=&to=` | Compare two agent versions (`to` defaults to the current one) |
| `POST /api/v1/agents/{id}/versions/{version}/restore` | Restore; body `{ "expectedVersion": n }` (optional) |
| `POST /api/v1/agents/{id}/proposals` | Propose `{ "definition" }` or `{ "restoreFrom" }`, with `reason` and `baseVersion` |
| `GET /api/v1/skills/{id}/versions`, `GET /api/v1/skills/{id}/versions/{version}` | Skill history; the list has no content |
| `GET /api/v1/skills/{id}/versions/compare?from=&to=` | Compare two skill versions |
| `POST /api/v1/skills/{id}/versions/{version}/restore` | Restore a skill version |
| `POST /api/v1/skills/{id}/proposals` | Propose new `name`, `description`, `content`, `files` (left-out fields keep their value) or `restoreFrom` |
| `GET /api/v1/change-proposals` | List; filters `status`, `resourceType`, `resourceId`, cursor paging |
| `GET /api/v1/change-proposals/{id}` | Detail with the diff, `stale`, `canDecide` and `canWithdraw` |
| `POST /api/v1/change-proposals/{id}/approve`, `/reject`, `/withdraw` | Decide, with an optional `note` |
| `GET/PUT /api/v1/settings/change-review` | The policy; `GET` also returns `reviewRequiredForMe` |

`PATCH /api/v1/skills/{id}` accepts `expectedVersion` like the agent endpoint. The dashboard
summary has `pendingChanges`.

## Not included

Rollout by environment, canaries, drift detection and reconciliation, notifications other
than the navigation badge, and pinning a skill version for a run are not implemented. A run
uses the skill content current when the worker starts it. Creating or deleting an agent or
skill is not reviewed; a new agent or skill starts at version 1 without a proposal.
