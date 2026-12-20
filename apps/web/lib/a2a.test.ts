import assert from "node:assert/strict";
import { test } from "node:test";

import { agentCardPath } from "./a2a.ts";

test("the Agent Card path matches the API's A2A routes", () => {
  // crates/orbit-api/src/routes.rs: /a2a/agents/{agent_id}/.well-known/agent-card.json
  assert.equal(agentCardPath("agent", "a1"), "/a2a/agents/a1/.well-known/agent-card.json");
  assert.equal(agentCardPath("team", "t1"), "/a2a/teams/t1/.well-known/agent-card.json");
});
