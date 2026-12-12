- OpenCode: a `fetch` made by code that the `execute` tool runs is now decided by the
  tool broker like the `webfetch` tool, and anything but `GET` or `HEAD` is refused. On
  a worker that allows web fetch such a request used to go out without a policy check,
  with any method, also for an agent at autonomy level 1 or 2. Workers that do not
  allow web fetch were not affected: OpenCode refuses the request there. See
  [the runtime contract](docs/architecture/runtime-contract.md#tool-policy-layer).
  **Upgrade:** on a worker that allows web fetch, an OpenCode agent whose code used
  `fetch` to send data (`POST`, `PUT`, `PATCH`, `DELETE`) now gets an error for that
  call at every autonomy level; reads need the same autonomy or approval as the
  `webfetch` tool.
