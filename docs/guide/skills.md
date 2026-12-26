# Skills

A skill is a reusable set of instructions, with optional files and scripts, that you give
to agents. Write a procedure once, for example how to cut a release, and attach it to
every agent that needs it. Open **Agents** in the sidebar and choose the
**Skills** tab (`/skills`).
Creating and changing skills needs `agents:write`.

When a run starts, the worker copies the agent's skills into the run's workspace and tells
the agent they are there.

## Create a skill

1. Open **Skills** and choose **New skill**. The form shows one section at a time.
2. **Identity**: enter the **Name**, the **Slug** (the short name agents refer to) and a
   description.
3. **Instructions**: write the skill in Markdown. A preview shows how it reads.
4. **Bundled files**: add files the instructions refer to. **Upload files** takes text
   files only. A file under `scripts/` is a script the agent can run.
5. **Required tools**: tick the command-line tools the skill runs, such as `kubectl`. A
   run then waits for a worker that has them.
6. Choose **Create skill**.

To bring in an existing skill, choose **Import** on the Skills page and pick the
`SKILL.md` file.

## Give a skill to an agent

1. Open the agent and choose **Edit**.
2. Go to **Connectors and skills** and choose the skill.
3. Choose **Save changes**.

An agent team can share skills with all its agents in the team's **Skills** section.
[Start work](start-work.md) does not offer a skill choice.

## Reference

The rest of this page is reference: the shape of a skill, limits, the screens in detail
and the API.

A skill is a reusable `SKILL.md` package stored in the database and materialized into a
worker workspace for an execution.

### Shape

- `slug` (unique per org), `name`, `description`, markdown `content`
- `files`: path → text, including optional `scripts/*`. At most 50 files; each path is
  relative, has no `..` or backslash and is at most 200 characters
- Monotonic `version`; every change keeps the previous content as a version you can
  compare and restore (see [Versions and change review](change-review.md)). Saving without
  changes creates no version.

### Materialization

At execution start the worker copies the skills assigned to the agent, team or execution
into the workspace, makes validated script files executable, and references them in the
prompt. Script allowlisting rejects unsupported extensions and
path traversal. Skills never run with control-plane credentials.

A file counts as a script when its path starts with `scripts/` or contains `/scripts/`.
Scripts must end in `.sh`, `.bash`, `.py`, `.js`, `.ts`, `.rb`, `.pl` or `.go`, be at most
100 KB each, and total at most 1 MB per skill.

### Required tools

A skill can name the command-line tools its instructions or scripts run (the skill form,
**Required tools**; `requiredTools` in the API). A run that uses the skill waits for a
worker that has all of them; see [Required tools](worker-profiles.md#required-tools).
The list is versioned with the skill: changing it saves a new version.

In a SKILL.md file the list goes in the Agent Skills `metadata` map, space-separated:

```yaml
---
name: deploy
description: Deploy a chart to the staging cluster
metadata:
  orbit-requires-tools: kubectl helm
---
```

Import reads it, and the Markdown export writes it. Unknown tool names are refused.
Only the skill's required tools field is enforced: the same key typed into a stored
SKILL.md's frontmatter (the skill form's "Other frontmatter", or `content` in the API) is
kept as text but does not gate runs. Use the Required tools section instead.

### Assignment

Attach skills to an agent (Agent Studio, "Connectors and skills"), an agent team or an
execution request (`skills` in `POST /agents/{id}/executions`). [Start work](start-work.md)
does not offer a skill choice. Worker setups do not assign or materialize skills. Skill content is trusted configuration; task input remains untrusted and is
kept separate from instructions.

### Screens

- **Skills** lists skills with search and an "In use" / "Not used" filter, selection with
  bulk **Delete** and a bulk access change, **Import** and **New skill**. Skills cannot be
  archived.
- A skill page (`/skills/<id>`) shows Instructions as formatted Markdown, Bundled files,
  "Used by" (agents and teams that use the skill) and Details. It warns
  when the stored SKILL.md does not match the name, slug and description.
- The skill form (`/skills/new`, `/skills/<id>/edit`) has the sections Identity (Name, Slug,
  Description), Instructions (with a Markdown preview and "Other frontmatter" for extra
  YAML keys), Bundled files, Required tools and Access control. Name, slug and description are written
  into the SKILL.md frontmatter when you save. **Upload files** adds text files only. It
  asks before you leave with unsaved changes.

### API

`GET/POST /api/v1/skills`, `GET/PATCH/DELETE /api/v1/skills/{id}`,
`POST /api/v1/skills/bulk/delete`. Creating and changing skills needs `agents:write`.
`PATCH` accepts `expectedVersion`: when the skill has a newer version, the save is refused
with 409. Version history, restore and proposals are described in
[Versions and change review](change-review.md).

A skill that an agent or an agent team still uses cannot be deleted
(409, naming up to five users): agents refer to skills by slug, so a freed slug could be
registered again by someone else. Remove the skill from those first. When a run starts,
the user who requested it (for a background run, the agent's owner) must be able to use
every skill the agent, team or run names.
