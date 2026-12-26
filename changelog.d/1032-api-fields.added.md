- Agent teams, model providers, variable sets, worker setups and tool rules say with
  `canManage` whether the caller may change them.
- A change of an agent, connection, notification, provider, variable set or worker setup
  takes `expectedUpdatedAt`, as agent teams did: when somebody else saved in between, the
  answer is 409 and nothing is overwritten.
- The list of worker setups says with `envMappingIds` which variable sets each one uses.
- A worker launch says with `singleExecution` that it was started for one run.
- The API reference describes every group of routes and the body of each `PATCH`.
