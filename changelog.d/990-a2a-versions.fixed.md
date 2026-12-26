- The A2A endpoint serves A2A 1.0 where it said it did (#990). A request with
  `A2A-Version: 1.0` was accepted and answered as 1.0, but only the 0.3 method names
  existed and every answer had the 0.3 shape, so a 1.0 client got "method not found". A
  request is now read and answered in the version it names. 1.0 has `SendMessage`,
  `SendStreamingMessage`, `GetTask`, `CancelTask` and `SubscribeToTask`, and its tasks,
  states, roles, parts and Agent Card have the 1.0 shape. 0.3 answers as before, and its
  card gained a `supportedInterfaces` list that names both versions. `ListTasks` is not
  served. **Upgrade:** a client that sends `A2A-Version: 1.0` with the 0.3 method names
  now gets `-32601`: send the 1.0 names, or send `0.3` or no version. With
  `A2A-Version: 1.0` the Agent Card no longer has `url`, `protocolVersion`,
  `preferredTransport` and `security`; read `supportedInterfaces` and
  `securityRequirements`. See [A2A agents](docs/guide/a2a.md#versions).
