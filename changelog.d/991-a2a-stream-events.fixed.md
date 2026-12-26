- An A2A stream can be followed by a client that keeps to the specification (#991). The
  events of `message/stream` and `tasks/resubscribe` carried the bare task, and the
  Agent Card said `streaming: false`. Each event is now a JSON-RPC response with the id
  of the request, in A2A 0.3 and 1.0: the task once, then a status update when the status
  changes, and the output of a completed run as an artifact update. An error under a
  stream is a JSON-RPC error. The card says `streaming: true`. **Upgrade:** a client that
  read ORBIT's earlier stream has to change: the events no longer have the names `task`
  and `error`, the task is in `result` (1.0: `result.task`), it is sent once and not every
  second, and the last event is a status update (0.3: with `final: true`). Under 1.0,
  `SubscribeToTask` on a task that has ended is answered with `-32004`. See
  [A2A agents](docs/guide/a2a.md#streaming).
