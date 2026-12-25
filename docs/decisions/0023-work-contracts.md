# 0023 — A work contract that does not need a repository

Status: accepted (#737). Stands beside [ADR 0019](0019-github-completion.md) and
[ADR 0020](0020-shared-delivery-contracts.md), which stay in force for the
records they define.

## Context

Everything ORBIT can hold an attempt to today is a change on a code host.
`orbit_contracts::binding::Goal` has two cases, `read_only` and
`tested_change`, and a `DeliveryBinding` names a repository and an issue. That
is right for the queue work of #692. It cannot describe the work #733 asks for:

- a **report** on a schedule, which is about nothing outside ORBIT;
- an **investigation** of a resource's health, which reads and never writes;
- a **recovery** on a resource, one action a person approved.

Adding fields to `Goal` or `DeliveryBinding` is not an option. Both refuse
unknown fields, a stored binding is frozen again and compared on every read
(`DeliveryBinding::from_run_input`), and `GoalKind` is matched by the readiness
view and by the dispatch rules for broker-only access. A new case there changes
dispatch for code-host work, which is not what this decision is for.

## Decision

1. **A work contract is a new record beside the delivery contracts.** A run is
   held to exactly one contract. Version 1 snapshots and version 2 bindings are
   read as they are stored; they can be *read as* a work contract, and that
   reading changes no record and grants nothing.
2. **Seven things, kept apart**: tenant, source, subject, goal, evidence,
   actions and authority, plus the attempt. Changing the credential, the owner,
   the agent or what started the work does not make it other work.
3. **Goal kinds are closed and typed.** Each kind has bounded parameters of its
   own. There is no free-form goal, no text convention and no harness field.
4. **Evaluators are the platform's, by name and version.** A contract names
   them. It cannot carry code, a command or a prompt that decides its own
   success, and no evaluator reads what the agent said about its work.
5. **Support is declared.** A build accepts the versions, goal kinds, subject
   kinds, source kinds and evaluators it lists, and refuses everything else
   before dispatch, as *unsupported* and not as *broken*.

This change adds the types, the rules, their fixtures and their tests in
`orbit_contracts::work_contract`. It adds no table, handler, evaluator or
adapter. What is dispatched from a work contract since then is listed under
[What this build runs](#what-this-build-runs).

## The record

`WorkContract`, version 1. Every struct refuses unknown fields.

| Part | Type | What it says | What it never is |
| --- | --- | --- | --- |
| `tenant` | organization id | Whose work it is. Every reference inside that names a tenant must name this one | A default: a contract without it does not parse |
| `source` | `SourceRef` | What started it: `manual` (who asked), `schedule` (trigger and the time it was due), `cadence` (a responsibility and the time its own cadence came due; added with ADR 0026, before any contract was stored), `queue` (a team's queue item and its key), `event` (a source and an occurrence key) | The subject. A schedule has no subject, and two sources can point at one |
| `subject` | `SubjectRef` | What it is about: `none`, `code_host_item` (the `WorkItemRef` of ADR 0020), `cluster_resource` | Optional repository fields. A report has `none`, not an empty repository |
| `goal` | `GoalSpec` | What is expected: `report`, `health_investigation`, `approved_recovery`, `code` | Free text, or a kind the build does not know |
| `evidence` | list of `{id, evaluator}` | What has to be shown, one to sixteen entries, each decided by a named evaluator | Agent output, or anything executable |
| `actions` | list of `{capability, effect, approvalRequired}` | The most the attempt may do, as connector capabilities (`kubernetes.deployments.restart`) with the manifest's effect | Permission. Whether a call runs is decided when it is made, by `orbit_domain::evaluate_capability` and the autonomy level |
| `authority` | `Authority` | On whose behalf: owner, the agent or team that acts, the responsibility and its version when there is one (#738), the connections whose credentials may be used | Part of the work's identity |
| `attempt` | run id | Which try this is | Part of the work's identity |

Four digests keep the parts apart, in the way `resource_digest` does for a
binding:

| Digest | Covers | Unchanged by |
| --- | --- | --- |
| `resource_digest` | tenant, what the subject is | goal, source, authority, attempt, and how the subject is addressed |
| `work_digest` | tenant, what the subject is, goal, evidence | source, authority, attempt, and how the subject is addressed |
| `authority_digest` | authority | everything else |
| `attempt_digest` | the whole record | nothing |

"What the subject is" leaves out the address wherever a stable id is known, as
`DeliveryBinding::resource_digest` leaves out the repository's path: a renamed
project with the same id, and a cluster reached at another address with the
same UIDs, keep their digest. Where no id is known (a version 1 item, a cluster
object named by place) the place is all there is, and it is what the digest
covers.

A contract is at most 16 KiB. It names things; it does not carry them.

The tenant rule covers the references that carry a tenant: a code-host item, a
cluster resource and the authority. The owner, the actor, the responsibility,
the connections, the trigger, the queue item and the event source are bare ids.
That each of them exists in this organization is not checked by this record;
the admission that writes a contract (#739) has to look each one up, and that
lookup is owed there.

### Subjects

A code-host item keeps the identity of ADR 0020: instance, stable repository
id, issue.

A cluster resource is named by where it is (cluster address, namespace, API
group, kind, name) and by which object it is (the cluster's UID, read from its
`kube-system` namespace, and the object's own UID). `ClusterResourceRef::same`
mirrors `RepositoryRef::same`:

| Compared | Answer |
| --- | --- |
| Both cluster UIDs and both object UIDs equal | The same |
| Cluster UIDs differ | Different, whatever else is equal |
| A cluster UID is missing and the addresses differ | Unknown: one cluster can be reached at two addresses |
| Object UIDs differ (clusters not known to differ) | Different: deleted and created again under one name is another object |
| Object UIDs equal and a cluster UID is missing | Unknown |
| An object UID is missing and the places differ | Different |
| An object UID is missing and the places are equal | Unknown. A name does not say whether the object was created again |
| Another tenant | Different |

The Kubernetes connector does not read these UIDs today. Until the change that
makes cluster work run does (#745), a cluster subject is named by place, its
strength is `PathOnly`, and nothing may treat two of them as the same object.

### Goals

| Kind | Parameters and bounds | Subject | Actions | Evidence it requires |
| --- | --- | --- | --- | --- |
| `report` | title (200 characters), 1 to 20 sections, a window of 1 hour to 1 year | any | reads only | the stored artifact or the delivered output |
| `health_investigation` | one question (2000 characters), 1 to 50 findings | required | reads only | the platform's own read of the subject |
| `approved_recovery` | one action by its capability name, up to 16 integer limits | required | that action, which changes the subject and needs approval; every other action only reads | the recorded approval, the broker's receipt **and** a read of the subject afterwards |
| `code` | a `Goal` of ADR 0020, unchanged | a code-host item | none for `read_only` | the delivery evaluator, alone |

Two rules hold for every kind:

- Work that may change something outside ORBIT requires evidence that is read
  back from the subject. The record of having sent a write does not complete
  anything, so a recovery is not done because its restart was accepted.
- An action the contract marks as needing approval requires the recorded
  approval as evidence.

### Evaluators

A closed list. The name carries the version.

| Evaluator | Produced by | Reads back | Decides |
| --- | --- | --- | --- |
| `code_delivery.v1` | control plane | yes | A code goal, with the evaluator of `orbit_domain::completion` |
| `artifact_stored.v1` | control plane | no | The control plane stored an artifact of the expected type for this attempt (#740) |
| `output_delivered.v1` | control plane | no | An output was delivered and the receiver's answer is held |
| `approval_recorded.v1` | control plane | no | A person other than the requester decided the approval for exactly this action |
| `effect_receipt.v1` | broker | no | The broker's receipt for a write it made for this attempt |
| `resource_read.v1` | control plane | yes | The control plane read the subject itself, with its own request |

This change names them and fixes who produces their evidence. `code_delivery.v1`
is the evaluator of ADR 0019 and 0020. `output_delivered.v1` is decided and kept
as [ADR 0028](0028-completion-decisions.md) describes, and so is
`artifact_stored.v1`. `resource_read.v1` has its rule there for an investigation,
and nothing makes the read yet; the others have no code (#741).

There is no evaluator that runs a user's script, calls a model or reads the
agent's answer. A contract that names one is refused as unsupported, and a
`command` beside a known evaluator is not a field of the record.

## Refusals

`work_contract::admit` reads a contract for a build. The order is the point:

1. not an object, or no version: **malformed**;
2. a version the build does not list: **unsupported version**;
3. a goal, subject or source kind, or an evaluator, the build does not list:
   **unsupported**, with the name;
4. the shape does not parse (an unknown field, a missing one): **malformed**;
5. a nested reference names another tenant: **cross-tenant**;
6. a rule above is broken: **invalid**, with the rule.

A contract from a newer release is therefore refused as unsupported by an older
one, with the name of what it lacks, and is never taken for a broken record.

## What this build runs

One thing: a report on a responsibility's cadence, done by one agent or by a team
(a team needs an enabled output of its own), whose
evidence is `output_delivered.v1` (#739, [ADR 0026](0026-work-ledger.md)). For one
agent it may also be `artifact_stored.v1`, when the installation has turned that on
(#740, [ADR 0029](0029-typed-artifacts.md)).
`Support::of_this_build()` lists version 1, the goal `report`, the subject
`none`, the sources `cadence` and `manual`, and those two evaluators. Every other contract is
refused by the name of the first thing the build does not know, for example "the
evaluator resource_read.v1 is not supported by this build".
`Support::of_contract_v1()` is everything version 1 defines; it is for reading
and checking contracts and says nothing about what runs.

`Support` is a value in the build, not a record on the wire. No worker declares
what contracts it runs: a report needs none, because the control plane narrows
the run to the contract before a worker sees it (ADR 0026). A goal that needs
something of the worker brings its declaration with it, beside the guarantees of
ADR 0020.

`output_delivered.v1` is implemented for this one case, from the control plane's
delivery records. The other evaluators remain #741.

Code-host work keeps running from its delivery contract. A goal kind is added
to `of_this_build` by the change that makes it run, together with its tests,
in the way an adapter guarantee is declared in ADR 0020.

## Legacy records

| Stored record | Read with | As a work contract |
| --- | --- | --- |
| GitHub version 1 snapshot (`completionSnapshot`) | `V1Binding::from_v1`, then `WorkContract::of_v1` | A `code` goal about a code-host item named by path. Its strength stays `PathOnly`, it has no ownership key, and no id is invented |
| Version 2 binding (`deliveryBinding`), GitLab today | `WorkContract::of_binding` | A `code` goal about the same `WorkItemRef`, the same goal, attempt and connection |

Who owns the work and who acts are not in either record; the caller supplies
them from the run. The view is not stored. The run stays held to the record it
carries: `contract_version` and `evidence_basis` answer as before, the
guarantees a goal requires are those of its contract version, and a status the
stored evaluator gave is not re-decided.

## Rolling upgrade and rollback

- **This release only adds a refusal.** A run input with a `workContract` key is
  an error for every reader of a run's contract: `contract_version`,
  `RunContract::of_run`, `evidence_basis`, and the two readers the API and the
  store call directly, `GithubCompletionSnapshot::from_run_input` and
  `DeliveryBinding::from_run_input`. `RunContract::declared` is true for it, so
  the legacy outcome path is not taken, a rerun of such a run is refused with
  409, and no step of such a run is started: a run in progress fails with this
  reason when its next step is due. A step whose execution was already running
  when this release took over is not stopped; it runs to its end as it was
  started, and nothing is started after it. Without that, code that only knows the delivery contracts would read
  such a run as a run without a policy and close it on how its process ended.
  A refused run completes nothing. When it ends, the delivery decision stores
  `incomplete` (or `partial` or `uncertain` when writes were recorded for it)
  with the reason "This run carries a work contract, which this release does
  not run", and no requirement is evaluated. That result is final for the run:
  a later release does not pick it up again by itself.
- **A caller cannot supply one.** A run's input is assembled by the API from
  fixed keys; a `workContract` in a request or a payload stays the caller's data
  under `payload` and is never the run's contract. The refusal has to be in every API replica
  and worker **before** any release writes a work contract.
- **The release that first writes one** (#738, #739) therefore requires this
  release or a later one as the version it is upgraded from. Its upgrade notes
  say so, and its dispatch asks `admit` with the support the claiming worker
  declared, as `negotiate` does for guarantees.
- **Rollback** to this release after work contracts were written leaves those
  runs refused, not misread: a run that ends in the meantime is stored as
  `incomplete` with the reason above and cannot be run again here (409). Its
  work has to be started again once the newer release is back. Rolling back further, to a release without the refusal, is
  not supported once a work contract exists; the upgrade notes of the writing
  release will name the query that shows whether one does.
- **Stored delivery contracts are untouched.** No migration, no rewritten row,
  and the files under `tests/fixtures/github-v1` are unchanged.

## Extension points

| To add | Change | Old builds |
| --- | --- | --- |
| A goal kind | A variant of `GoalSpec` with bounded parameters, its rules in `validate`, a fixture, and its name in `of_contract_v1` | Refuse it as an unsupported goal |
| A subject kind (a mailbox, a bucket) | A variant of `SubjectRef` with an identity and a `same` rule | Refuse it as an unsupported subject |
| A source kind | A variant of `SourceRef`. Checkpoints and acknowledgement belong to the source contract (#568), not here | Refuse it as an unsupported source |
| An evaluator | A variant of `Evaluator` with its version in the name, who produces its evidence, and the code that decides it | Refuse contracts that name it |
| A new version of an evaluator | A new variant (`resource_read.v2`). The old name keeps its meaning | Refuse contracts that name the new one |
| A field on an existing part | A new contract version. Version 1 refuses unknown fields on purpose | Refuse the version |

## Evidence

`cargo test -p orbit-contracts --test work_contract`. The examples and the
refusals are files under `crates/orbit-contracts/tests/fixtures/`:

| Fixture | Shows |
| --- | --- |
| `work-v1/scheduled-report.json` | A report from a responsibility's cadence, about nothing outside ORBIT, with no action |
| `work-v1/trigger-report.json` | The same report from a schedule trigger |
| `work-v1/health-investigation.json` | Reads on a deployment after an event, proven by the platform's own read |
| `work-v1/approved-recovery.json` | One approved restart, proven by approval, receipt and a read afterwards |
| `work-v1/code-read-only.json`, `work-v1/code-tested-change.json` | The two existing code goals |
| `gitlab-v2/run-input.json` | A stored version 2 run. Read as a work contract it equals `code-tested-change.json` field for field |
| `github-v1/run-input.json` (unchanged) | A stored version 1 run, read as a work contract by path |
| `work-v1/rejected/` (21 files) | An unknown version, goal and subject; an unsupported and an executable evaluator; a command beside an evaluator; three cross-tenant references; a harness field and a repository on a report; a missing attempt; recoveries without read-back, without approval and with an action that is not permitted; an investigation and a report that write; a report out of bounds; a code goal with other evidence and one without an issue; a contract over 16 KiB |

The tests also pass each example through today's readers as a run input and
assert that every one refuses it. Two tests in `orbit-api` go with them:
`work_contract_actions_are_capabilities_of_the_builtin_connectors` compares
every action of the examples, and of the contracts read from code-host
records, with the built-in manifests' names and effects; and
`a_work_contract_is_not_taken_from_a_caller_and_not_run_again` shows that a
caller's key does not reach the stored run and that a stored one is not run
again.

## Limits

- Types and rules only. Nothing persists, dispatches or evaluates a work
  contract. Responsibilities are #738, admission and replay #739, the
  evaluators #741, artifacts #740.
- The four examples are invented. No report, investigation or recovery has run.
- Cluster identity by UID is specified and not read by any connector yet.
- `approval_recorded.v1` says "a person other than the requester". The
  approval policy that enforces it is the platform's existing one; this record
  does not replace it.
- An action list is a ceiling. The record does not check it against a
  connector's manifest or the connection's scopes; dispatch has to. Only the
  examples and the code-host views are compared with the built-in manifests,
  by a test.

## What follows

- #738 persists a responsibility and freezes its version into `authority`.
- #739 admits work from manual, scheduled and source-driven starts, writes the
  contract into the run and adds the first goal kind to `of_this_build`. Done for
  a responsibility's delivered report and for the same report asked for once
  (`TaskRequest`); schedule, queue and event starts are open.
- #741 implements the evaluators other than `code_delivery.v1`.
- #568 defines what an `event` occurrence is and how it is acknowledged.
