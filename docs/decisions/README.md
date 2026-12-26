# Architecture decision records

Decisions that shape ORBIT, in the order they were made. Add a new numbered file for each
new decision. Do not rewrite an accepted one:

- when a detail of it is no longer true, add a short dated note below the paragraph
  ("Note, 2026-12-26: ...");
- when a part of it changed, add a dated amendment at the end ("Amendment (date): ...");
- when the decision itself changed, write a new record that supersedes it.

- [0001 — Monorepo with a modular monolith control plane](0001-monorepo-modular-monolith.md)
- [0002 — Runtime adapters behind a trait, executed only in workers](0002-runtime-boundary.md)
- [0003 — Explicit, kind-tagged model provider configuration](0003-provider-configuration.md)
- [0004 — Pluggable secret store, encrypted at rest](0004-secrets.md)
- [0005 — Event bus abstraction; JetStream in production, memory in dev](0005-events.md)
- [0006 — Token-based auth and SSE for live updates](0006-auth-and-streaming.md)
- [0007 — Immutable, validated agent specs](0007-agent-spec-versioning.md)
- [0008 — Harness / Provider / Model / Worker terminology](0008-harness-provider-worker-terms.md)
- [0009 — Agent teams, execution-level skills and connector capabilities](0009-agent-teams-and-connector-capabilities.md)
- [0010 — Offline licensing and entitlements](0010-offline-licensing.md)
- [0011 — Multi-team access model](0011-multi-team-access-model.md)
- [0012 — Decouple agents from harnesses](0012-decouple-agent-and-harness.md)
- [0013 — Bulk lifecycle: agents archive, skills delete only](0013-bulk-lifecycle.md)
- [0014 — Prometheus metrics from the API only](0014-prometheus-metrics.md)
- [0015 — Agent Team workflows](0015-team-workflows.md)
- [0016 — Keep chrono and chrono-tz, with a migration plan](0016-chrono-dependencies.md)
- [0017 — OrbStack as the local test environment on macOS](0017-orbstack-test-environment.md)
- [0018 — Worker tool palette: a pinned catalog delivered at launch](0018-worker-tool-palette.md)
- [0019 — Freeze the expected result of GitHub queue work](0019-github-completion.md)
- [0020 — One delivery contract for GitHub pull requests and GitLab merge requests](0020-shared-delivery-contracts.md)
- [0021 — Measure a delegated task by its outcome, not by its executions](0021-task-measures.md)
- [0022 — Observe continuously without calling a model while nothing happens](0022-observation-without-idle-model-calls.md)
- [0023 — A work contract that does not need a repository](0023-work-contracts.md)
- [0024 — One intake contract for watches, polls, queues and webhooks](0024-intake-contract.md)
- [0025 — Owned responsibilities](0025-owned-responsibilities.md)
- [0026 — One ledger for work](0026-work-ledger.md)
- [0027 — Typed data between workflow steps](0027-step-data-handoff.md)
- [0028 — Completion is decided from records and kept](0028-completion-decisions.md)
- [0029 — Typed artifacts, stored once with where they came from](0029-typed-artifacts.md)
- [0030 — One vocabulary for the interface and the handbook](0030-interface-vocabulary.md)
- [0031 — A connection limits what agents do through it](0031-connection-limits.md)
- [0032 — A run without a worker does not use the agent's limit](0032-runs-without-a-worker.md)
- [0033 — Native team subagents use their own connector bindings](0033-native-subagent-connector-bindings.md)
- [0034 — One review for a commit, its push and its change request](0034-combined-delivery.md)
