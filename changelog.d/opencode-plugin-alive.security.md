- OpenCode: an execution no longer goes on when OpenCode did not load ORBIT's policy
  plugin. OpenCode skips a plugin that fails to load and says nothing, so the agent's
  tools ran without any policy check and the execution could still succeed. A
  long-running instance now asks OpenCode before its first prompt and before every
  turn; an on-demand execution starts OpenCode once before the run to see that the
  plugin loads. When the plugin does not load, the execution fails before a model is
  asked. A plugin that loads then but is missing in the on-demand run itself is only
  reported: that run is stopped and fails, after tool calls may have run. See
  [the runtime contract](docs/architecture/runtime-contract.md#tool-policy-layer) for
  what this does not cover.
  **Upgrade:** every on-demand OpenCode execution starts OpenCode one more time (0.4 to
  0.5 s with OpenCode 2.3.0). A worker whose OpenCode build does not load the plugin now
  fails its OpenCode executions with a `protocol` error instead of running them
  unchecked.
