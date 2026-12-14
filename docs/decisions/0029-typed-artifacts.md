# 0029 — Typed artifacts, stored once with where they came from

Status: proposed (#740). Builds on [ADR 0027](0027-step-data-handoff.md) (typed
data between workflow steps), [ADR 0026](0026-work-ledger.md) (the work ledger)
and [ADR 0028](0028-completion-decisions.md) (completion decisions).

## Context

Steps of a team run in separate workspaces. A step hands the next one a small
object (ADR 0027, at most 8 KiB) or free text. Neither says who made it, for
which piece of work, in which try; and anything larger has nowhere to go.
ADR 0027 ends with "anything larger is an artifact (#740)". The evaluator
`artifact_stored.v1` (ADR 0023) has no code because nothing stores artifacts.

## Decision

An **artifact** is content of one of a closed list of kinds, stored once by a
running execution, identified by a digest of exactly the stored bytes, and bound
by the control plane to what produced it.

### Kinds

Version 1 of each. A kind is added, or gets a new version, in
`orbit_contracts::artifact`, with examples under
`crates/orbit-contracts/tests/fixtures/artifact-v1/`.

| Kind | Content |
| --- | --- |
| `finding_set` | findings: id (unique), title, severity (`info` to `critical`), optional subject and detail |
| `inventory` | items: kind, name, up to 32 short attributes |
| `report` | a title and sections of heading and body |
| `plan` | a goal and steps: id (unique), action, and the earlier steps it waits for |
| `verification_result` | a subject and checks: name (unique), `passed`, `failed` or `not_run`, detail |

Every object refuses unknown fields. Lists hold 1 to 500 entries, short texts
200 characters, long texts 20 000.

### Three rules

- **Content is what an agent wrote.** It is not an instruction, not an
  authorization and not a verified fact, whatever it says. A stored plan
  authorizes none of its steps. A stored verification result is the verifier's
  account, not the platform's decision. Nothing redacts content, so it is not a
  place for secrets.
- **Where it came from is not in the request.** A worker sends a name, a kind, a
  version and the content. The request type refuses any other field. The control
  plane reads the rest from the execution the worker holds.
- **Content does not travel.** An answer to the worker, an audit row and (later) a
  step's input carry a reference: id, name, kind, version, digest, size.

### What an artifact is bound to

| Field | Read from | Present |
| --- | --- | --- |
| organization, execution, agent | the execution | always |
| team run, step try | the team step of the execution | for a step of a team's run |
| workflow node | the same | when the team has a workflow |
| work, work attempt | the ledger's attempt for the run, and the `attempt` of the contract the run carries | when the run was started from a work contract, and both agree |

Typed handoffs and joins exist in workflow teams, and a workflow team is not yet
run from a work contract (ADR 0026). So today an artifact has a step and a node,
or work and an attempt, and only a plain team's contract run has both.

#740 also asks for a binding to a "revision". No tracker says what that names, so
there is no such field. It is an open question on the issue.

### Stored form and digest

The content is read into the kind's type and written back: fields in the
schema's order, maps in key order, no insignificant whitespace. Those bytes are
stored as text, and the digest is their SHA-256. The same content written with
another key order is the same artifact. `jsonb` is not used because it would
reorder what the digest covers.

### Limits

| | |
| --- | --- |
| One artifact | 262 144 bytes (also a database check) |
| One execution | 16 artifacts and 1 048 576 bytes in all |
| Name | 1 to 64 of `a-z 0-9 - _`, unique in its execution |

Storing a name again with the same content is a repeat and answers with the
same artifact. Other content under a taken name is refused, and so is any
content under a name that was revoked. Only a running execution that was not
asked to stop stores artifacts; the execution's row is locked for the write, so
the limits hold between API replicas. There is no limit for a team's run or for
an organization.

### What can change

Migration `0116`, three tables:

- `artifacts`: what it is and where it came from. The database refuses every
  UPDATE, and a DELETE while its execution exists.
- `artifact_contents`: the bytes. Never updated. Removed only for an artifact
  that is revoked. Content is not stored again for a revoked artifact.
- `artifact_revocations`: who revoked it, when and why. Never updated, never
  withdrawn.

Revoking removes the content and records the revocation in one transaction. What
the artifact was, its digest and its producer stay. It cannot be undone.

### API

- `POST /api/v1/worker/executions/{id}/artifacts` (worker): store.
  Refusals: `artifact_invalid_name`, `artifact_unknown_kind`,
  `artifact_unknown_version`, `artifact_malformed` (422), `artifact_too_large`
  (413), `artifact_name_taken`, `artifact_revoked`, `artifact_not_running`,
  `artifact_limit` (409).
- `GET /api/v1/executions/{id}/artifacts`: what an execution stored, without
  content.
- `GET /api/v1/artifacts/{id}`: the artifact with its content and
  `digestMatches`. Content whose bytes no longer have their digest is not
  returned.
- `POST /api/v1/artifacts/{id}/revoke` with a reason: needs the permission to
  cancel executions (`executions:cancel`) and use of the execution. There is no
  permission of its own for it, although it cannot be undone. Audited as `artifact.revoked`
  with kind, digest and size.

Who may see an artifact is who may see its execution; anyone else gets 404.

## What it does not do

- **No tool.** The broker has no `store_artifact` tool yet, so no harness can
  store an artifact. The endpoint is exercised by tests that make a worker's
  calls.
- **No handoff.** A step does not receive references to artifacts of earlier
  steps, and a worker cannot read an artifact. "Stale" and "unauthorized" for a
  consuming step (another run, an earlier try, a step that is not upstream) are
  not defined in code. Joins, retries, missing inputs and cancellation of a
  handoff are open.
- **No evaluator.** `artifact_stored.v1` still has no code. Turning it on changes
  which work runs after an upgrade, so it comes with its own gate.
- **No retention by age.** Content is removed by revocation, or with its
  execution. Nothing expires it.
- **No protected references.** Content is stored inline or not at all.
- **No page.** Provenance is in the API only.
- **No run with two specialists and a verifier** in separate workspaces.
- **No event** is written when an artifact is stored; the artifact row is the
  record.
- A stored artifact is not evidence of anything outside itself.

## Consequences

- An older API replica answers the store route with 404. A worker that got one
  must treat the artifact as not stored.
- Rolling back past migration `0116` needs a database restore.
- Deleting an execution deletes its artifacts, and that is the only way one is
  deleted: `artifacts` has no reference to the organization, so deleting an
  organization removes them through its executions.

## Evidence

- `cargo test -p orbit-contracts --test artifact`: an example of every kind; one
  digest for one content however it is written; 12 refusals, each a file; a
  request that names a producer is refused; names.
- `a_step_stores_typed_artifacts_bound_to_what_produced_them` (`orbit-api`):
  provenance of a workflow step; repeat; taken name; malformed, oversized and
  unknown content; another organization's worker; both limits; an execution
  asked to stop and one that ended; two parallel steps with the same name; a
  user who may not see the execution (404 on every route); revocation and a
  revoked name; the database refusing changes; deletion with the organization.
- `an_artifact_of_contract_work_is_bound_to_the_work_and_its_attempt`: an
  agent's run, and a step of a team's run, whose attempt is the one its run
  carries.

Controlled integration only: a worker's calls made by hand, PostgreSQL in a
container. No harness, no real workspace.
