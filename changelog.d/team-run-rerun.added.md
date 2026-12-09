- Terminal agent team runs can be repeated from the run page. **Run again** creates a
  fresh run from the original task, payload and definition snapshot, re-checks team access,
  and records `rerunOf`. Active runs return 409, and `autoApprove` survives only for
  callers with `approvals:decide`.
