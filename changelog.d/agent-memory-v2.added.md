- **Agent Memory v2**: curated `fact`, `preference` and `state` entries alongside compact
  `short_term`/`summary` run memories. Runs retrieve relevant entries by task relevance,
  kind and recency within configurable `maxEntries` and strict `maxContextBytes` limits.
  Agent Studio now edits memory settings, and the agent page has a **Memory** tab plus
  management API endpoints to add, edit, delete and clear entries. Worker run summaries are
  bounded instead of storing the full output.
