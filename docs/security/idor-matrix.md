# IDOR / access matrix

Enforced by `crates/orbit-api/src/access.rs` (`AccessScope`). Invisible resources return
`404`; insufficient write permission returns `403`.

| Resource | List filter | Get | Write | Execution/approval |
|---|---|---|---|---|
| Agents | yes | yes; its triggers only as in the trigger list, its last runs only with `executions:read` | yes | parent visibility |
| Agent versions (`/agents/{id}/versions`, `/versions/compare`) | — | parent visibility (404) | restore: `agents:write` + manage, and the review policy (403 `review_required`) | — |
| Agent memory (`/agents/{id}/memory`, `/memory/{memoryId}`) | via agent visibility | via agent visibility (404) | add/edit/delete/clear: `agents:write` + manage the agent | worker endpoints are bound to the claimed execution and its agent |
| Skill versions (`/skills/{id}/versions`, `/versions/{v}`, `/versions/compare`) | — | parent visibility (404) | restore: `agents:write` + manage, and the review policy | — |
| Change proposals (`/change-proposals`, `/agents/{id}/proposals`, `/skills/{id}/proposals`) | view of the agent or skill, filtered in SQL | same (404) | propose: `agents:write` + **use** of the agent or skill; approve/reject: `approvals:decide` + `agents:write` + manage, no API token while review is on, not the author when a different reviewer is required; withdraw: the author only | approval is refused (409) once the resource moved past the proposal's base version |
| Agent export / agent executions list | — | parent visibility (404) | — | — |
| Agent runtime / activate / pause | — | manage (404 if invisible) | manage | — |
| Skills | yes | yes | yes | the run principal needs **use** of every skill the agent, team or run names; a skill that agents or teams reference cannot be deleted |
| Connections | yes | yes | yes | **use** required on every run path (see preflight) |
| Connection test (`POST /api/v1/connections/{connection_id}/test`) | — | — | `connections:write` + `require_use` on the connection (404 if invisible); the stored credential is sent upstream and the result is recorded | — |
| Providers | yes | yes | yes | **use** required when an agent binds it, in both platform- and harness-managed models (incl. team subagents); the worker context re-checks the run principal before returning the credential |
| Provider test (`POST /api/v1/providers/{provider_id}/test`) | — | — | `providers:write` + `require_manage` on the provider; the stored credential is sent upstream, the result is recorded and probed models are persisted unless `saveModels=false` | — |
| Provider usage (`GET /api/v1/providers/{provider_id}/usage`) | — | — | `providers:write` + `require_manage` on the provider; names of the agents and agent teams that use it | — |
| Provider probe (`POST /api/v1/providers/probe`) | — | — | `providers:write`; no object (unsaved config), no credential or models persisted | — |
| Worker profiles | yes | yes; the readiness of a queue names a setup and what its worker can reach only to somebody who may see the setup | yes; a new inline mapping needs **use** of its connection or secret | claims scoped by owning team |
| Worker launches (`/worker-launches`) | visibility of the launch's worker profile | same (404 when invisible; owner/admin only if the profile was deleted) | launch, stop and archive need manage on the profile | — |
| Agent teams (`/agent-teams`) | yes | view (404) | manage; create, change and delete also need `settings:write` | running needs **use**; the agents, worker profiles and environment mappings a team names must be visible to the caller; a model provider it names for the first time needs **use** at save time, like an agent's; the work-source connection needs **use** at save time, and the dispatcher and outcome writer use it only while the team's owner can |
| Team runs (`/team-runs`, `/agent-teams/{id}/runs`) | via agent team | via agent team | — | follow their agent team; the keys reserved for executions are reserved here too |
| Team run step decisions (`/team-runs/{id}/steps/{stepId}/outcome`, `/retry`) | — | — | `executions:create` and **use** of the run's team (404 when the run is invisible) | the step must belong to the run in the path (404 otherwise); only a step that needs attention on a live run (409 otherwise) |
| Environment mappings (`/env-mappings`) | yes | view | manage (`settings:write`) | **use** required to attach one to a worker profile; mappings a team run names are checked again for the run principal when the worker fetches its context |
| Outputs (`/outputs`) | visibility of a target agent or of the team | same (404 when no target is visible); the delivery history names a run, its task and its agent only to somebody who may see that run (`executions:read` and the agent, or `harnesses:read` and the team), and the runs of an organization-wide output only to the owner/admin role | `settings:write` + manage the target agent or team; an output with no target (organization-wide) needs `settings:write` and the owner/admin role, so in practice an Owner | — |
| Triggers | yes | yes | pause and delete: manage the trigger or the agent or team it runs; resume a trigger that a person owns: manage the trigger. `canPause` and `canResume` are the same two answers | create needs **use** on the target agent and its spec references; fire re-checks the owner |
| Tool policies | yes | yes | yes | — |
| Executions | via agent | via agent | cancel via agent | events/SSE via agent; an idempotent replay only returns an execution of the target agent (409 otherwise), and keys starting with `team:`, `trigger:`, `runtime:`, `rerun:` or `work:` are reserved; who started a run is named only with `members:read`, in every answer |
| Artifacts (`/executions/{id}/artifacts`, `/artifacts/{id}`) | `executions:read` + view of the run (404) | same; an artifact of a run the caller cannot see is 404 | revoke: `executions:cancel` + **use** of the run's agent; accept a report: `executions:read` + `executions:create` + **use** | a worker stores and reads artifacts only for a run it holds. Tests: `an_artifact_follows_the_access_of_its_run`, `a_step_stores_typed_artifacts_bound_to_what_produced_them`, `internal_acceptance_is_scoped_to_the_reader_and_exact_report` |
| Self-learning proposals (`/self-learning/proposals`) | `agents:read` + view of the agent or skill; the limit applies to what the caller sees | same (404) | approve, apply and reject are the decision on the linked change proposal, with its checks; analyse a run: `agents:write` + view of the run's agent (404) | Tests: `a_self_learning_proposal_follows_its_agent_and_its_change`, `self_learning_list_limits_what_the_caller_can_see` |
| A2A publishing (`/agents/{id}/a2a`, `/agent-teams/{id}/a2a`) and the servers (`/a2a/agents/{id}`, `/a2a/teams/{id}`) | — | card: view of a published agent or team (404 otherwise) | publish or withdraw: `agents:write` + manage the agent; `settings:write` + manage the team | every method needs `executions:read` (agent) or `harnesses:read` (team); a message starts a run and a cancel stops one with the checks of the REST routes; a task id of another agent or team is 404. Tests: `a2a_publishing_needs_manage_and_a_message_needs_use`, `a2a_methods_need_the_permission_that_reads_the_run`, `a2a_task_ids_reach_only_runs_of_their_own_agent_or_team` |
| Incidents (`/incidents`, `/incidents/{id}/history`) | the whole organization: `audit:read` and the Owner or Admin role | same; an unknown incident is 404 | review: the same and `executions:create`; refused (409) on a version or observation that is not the newest | Tests: `incidents_are_for_owners_and_admins`, `incident_review_fences_competing_operators_and_requires_new_observations` |
| Responsibility work | via responsibility (owner, or organization owner/admin; 404 otherwise; with team isolation off, everyone who may read agents) | via responsibility; work of another responsibility is 404 | cancel, reconcile and reopen need `triggers:write` and manage access to the responsibility | cancelling passes to the run; reconcile is refused while the last run has not ended |
| Work (`/api/v1/work`) | all for organization owner/admin or without team isolation; otherwise only work the caller answers for. The record of a team queue item (#739) also needs view of the item's team, and who answers for it is that team's owner | same rule; hidden work is 404 | asking needs `triggers:write`, is done as yourself, and the same key with another request is 409; cancel, reconcile and reopen need `triggers:write` and are for who answers for the work or an organization owner/admin; refused (409) for the record of a team queue item, which is steered in its queue; once the item is gone, reconcile is accepted from the same people | the requester's use of the agent and connections is checked when asking and when an attempt starts |
| Approvals | via execution → agent; also those the caller may see but not decide, with `canDecide` | — | decision inherits execution | — |
| Dashboard summary | agent/execution/approval/connection/trigger counts, recent executions (only with `executions:read`) and usage filtered in SQL (`ResourceAccess`, joined via agent) | — | — | pending approvals via execution → agent; pending changes via agent or skill visibility |
| Access teams | member list | member | create: `settings:write`; rename and delete: `settings:write` + lead/owner/admin; members: `members:read` + lead/owner/admin | — |
| Team memberships (`GET /api/v1/team-memberships`) | `members:read`; owners/admins get every membership in the org, others only rows of teams they belong to | — | — | — |
| Team access overview (`GET /api/v1/teams/{team_id}/resources`) | caller must be a member/viewer of that team or org owner/admin; rows filtered by the same `AccessScope` predicate as resource lists, then restricted to resources owned by that team or with no owning team and `org` visibility | `404` for non-members and other orgs | membership changes remain lead/owner/admin; the overview only reports the caller's effective level | `view`/`use`/`manage` derived from `can_view`/`can_use`/`can_manage` |
| Agent Team queue | team **view** | team **view** | team **use** (enqueue/run/retry/requeue/cancel) | — |
| Bulk sharing (`PATCH /api/v1/sharing/{resource}/bulk`) | — | — | `settings:write` + `resource_permissions` licence + `require_manage` per id; the target team must be one the caller belongs to (owner/admin may pick any); 1–500 ids; failures are reported per id | — |
| Sharing | — | view | manage + license | — |
| Access of a new resource (`?visibility=…&ownerTeamId=…` on the create requests of agents, skills, connections, providers, worker profiles, environment mappings and agent teams) | — | — | the create permission + `settings:write` + `resource_permissions` licence; the owning team must be one the caller belongs to (owner/admin may pick any; another team is `404` like a missing one); checked before anything is stored, written in the transaction that creates the row; an unknown parameter is `422` | — |
| Portable import (`POST /api/v1/import`) | — | — | write permission per document kind (`agents:write` for agents/skills, `connections:write`, `providers:write`, `triggers:write`, `settings:write` for worker profiles/teams/tool policies); update/upsert needs `require_manage` on the existing row; references resolve only to rows the caller can view, and an agent or team with the name that the caller cannot view is not mentioned | — |
| OpenCode Markdown import (`POST /api/v1/import/opencode`) | — | — | `agents:write`; creates new agents/skills (no target row to check) and requires **use** of the skills, connections and provider named by an imported agent spec | — |
| Bulk agent archive/delete (`POST /api/v1/agents/bulk/archive`, `POST /api/v1/agents/bulk/delete`) | — | — | `agents:write` + `require_manage` per agent; archive transitions and delete FK checks run per id; 1–500 ids, failures reported per id | — |
| Bulk skill delete (`POST /api/v1/skills/bulk/delete`) | — | — | `agents:write` + `require_manage` per skill; delete FK checks run per id; 1–500 ids, failures reported per id | — |
| Export | per-kind read permission + view | — | — | — |

Worker-surface rows (#139): a worker token acts only on executions it claimed. The claim
stores the token id; legacy rows claimed before binding (NULL token, worker id set) stay
reachable by org/profile scope until they finish. Tokens shared by several workers (e.g.
one profile token for a pool, or Docker-driver child containers) are one principal.

Owner/admin bypass is intentional and documented in ADR 0011.

`canManage`, `canUse`, `canPause`, `canResume` and `canDecide` in an answer are what the same checks say for
the caller. They are only on items the caller can see, and no route reads them.

Organization-level objects have no owner or visibility and are checked by permission
only (see [rbac.md](../development/rbac.md)): settings, roles, users, API tokens, the
licence and the audit log. Lists of API tokens show every token to owners and admins and
only the caller's own tokens to everyone else. Granting rules (who may hand out which
role or permission) are in the same page.

The team overview deliberately excludes outputs: output rows have no `owner_team_id` or
`visibility` column and are not in `SHAREABLE_RESOURCES`, so they are delivery records rather
than resources that can be owned by or shared with an access team. The web UI says so instead
of inventing access data. Team membership reads now require the same team visibility check as
the overview; writes require `members:read` plus team lead or org owner/admin via
`AccessScope`. `settings:write` is neither needed nor enough for them.

## Approvals and secret references (#144)

- `POST /approvals/{id}/approve|reject` requires `approvals:decide` **and** use access to
  the agent (`AccessScope::require_use`). Owners/admins, the agent owner and team
  leads/members pass; team viewers receive `403`, users who cannot see the agent `404`.
- Four-eyes: `PUT /api/v1/settings/approvals {"approvalsRequireDifferentApprover": true}`
  (default `false`, API only) makes the user in `executions.requested_by` ineligible to
  approve or reject that execution's approvals (`403`).
- An approval past `expires_at` cannot be decided: the call returns `409 approval expired`
  and the row is marked `expired`.
- Worker `GET /worker/approvals/{id}/wait` returns `404` unless the approval belongs to the
  `executionId` in the query. `POST /worker/approvals` clamps `waitSeconds` to 1 s..24 h and
  allows at most 50 pending approvals per execution (`429`).
- Worker `POST /worker/runtimes/{id}/instance/{lease,renew,release}` look the runtime up
  in the worker token's organization (`404` otherwise) and, for a profile-bound worker,
  require the runtime's agent to be inside the profile's agent scope and team (`403`).
  Renew and release act only for the holder (worker id and token) with the current
  fencing token, so one worker cannot extend or drop another's lease.
- Worker `/worker/intake/*` (#743): a source is read only by a token of its worker
  profile. For any other token, one without a profile and one of another organization,
  the source does not exist: `lease` answers `404`, `checkpoint` and `renew` say that the
  lease is gone, `release` changes nothing and a batch is refused as for an unknown
  source. Renew, release, checkpoint and admission also require that the lease was
  granted to the calling token. A disabled profile gets `403`.
- Env-mapping secret refs are validated on create/update (`422`, same message for unknown
  and foreign refs, never including values) and resolved with
  `Store::get_secret_value_for_org`. The unscoped `get_secret_value` remains only for
  references read from org-checked rows and the org-less `SecretStore` trait.
