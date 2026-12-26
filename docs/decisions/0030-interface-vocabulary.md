# 0030 — One vocabulary for the interface and the handbook

Status: accepted (#950, part U1). Refines [ADR 0008](0008-harness-provider-worker-terms.md),
which named the domain terms; this one decides what a person reads.

## Context

A usability assessment of v0.45.0 found the same thing under several names and several
things under one name: "environment" meant worker variables and also test or production;
"Logs" was the audit log; "Outputs" were notifications; "worker profile", "launch",
"launcher" and "bootstrap" all stood for "get a worker". A newcomer needed about thirty
words for nine ordinary tasks.

## Decision

Decided by the product owner on 2026-12-20, word by word:

| Word | Decision |
|---|---|
| Execution | Stays. "Run" is the verb and the button; the record is an execution. Note, 2026-12-26: a sentence may also say "this run"; titles, labels and the ID say execution. |
| Harness | Stays. The glossary and a one-line explanation on first use carry the meaning. |
| Worker profile | Becomes **worker setup** in the interface and the user handbook. |
| Connector, connection | Stay. |
| Access team | Stays. |
| Environments (page) | Becomes **Worker variables**; one entry is a **variable set**. |
| Outputs | Becomes **Notifications**. |
| Logs (page) | Becomes **Audit log**. |
| Auto mode | Stays. The run option is "Auto-approve writes for this run" everywhere. |
| License | One spelling, "license", in the interface and the user handbook. |

Routes, API fields, contract types, crates and database objects keep their names:
`/outputs`, `output`, `workerProfile`, `/environments`, `environment`, `/logs`. The
glossary (`docs/guide/glossary.md`) says so where a screen word and an API word differ.

## Consequences

- A person who reads the API reference meets two words for three things. The glossary
  maps them; nothing else does, so new screens must use the screen word.
- `docs/development/design-system.md` carries a short "words we use" list.
- Developer, architecture and security pages keep the domain terms of ADR 0008.
