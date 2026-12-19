import assert from "node:assert/strict";
import { test } from "node:test";
import {
  agentDefinitionSchema,
  agentSpecSchema,
  emptyAgentDefinition,
  MAX_AGENT_CONSTRAINTS,
  MAX_AGENT_TRIGGERS,
} from "@orbit/contracts";

import { formatValidationPath } from "./connector-validation.ts";

/** The API's caps (`AgentSpec::validate` in orbit-domain) are caught before a save. */
function pathsOf(agent: ReturnType<typeof emptyAgentDefinition>) {
  const result = agentDefinitionSchema.safeParse(agent);
  return result.success ? [] : result.error.issues.map((issue) => formatValidationPath(issue.path));
}

function validAgent() {
  const agent = emptyAgentDefinition();
  agent.metadata.name = "Caps";
  agent.spec.instructions.system = "Check a repository";
  return agent;
}

test("constraints and triggers stop at the API's caps", () => {
  assert.equal(MAX_AGENT_CONSTRAINTS, 50);
  assert.equal(MAX_AGENT_TRIGGERS, 20);
  const agent = validAgent();
  agent.spec.instructions.constraints = Array.from({ length: 50 }, (_, i) => `rule ${i}`);
  agent.spec.triggers = Array.from({ length: 20 }, () => ({ type: "manual" as const }));
  assert.deepEqual(pathsOf(agent), []);
  agent.spec.instructions.constraints.push("one more");
  agent.spec.triggers.push({ type: "manual" });
  assert.deepEqual(pathsOf(agent), ["spec.instructions.constraints", "spec.triggers"]);
});

test("an event subject uses the API's characters and length", () => {
  const agent = validAgent();
  for (const subject of ["connector.telegram.message", "orbit.>", "a-b_c.*"]) {
    agent.spec.triggers = [{ type: "event", subject }];
    assert.deepEqual(pathsOf(agent), [], subject);
  }
  for (const subject of ["has space", "naïve", "a".repeat(201), "slash/no"]) {
    agent.spec.triggers = [{ type: "event", subject }];
    assert.deepEqual(pathsOf(agent), ["spec.triggers[0].subject"], subject);
  }
});

test("a stored spec over a cap still loads, so Studio can repair it", () => {
  const agent = validAgent();
  agent.spec.instructions.constraints = Array.from({ length: 51 }, (_, i) => `rule ${i}`);
  agent.spec.triggers = [{ type: "event", subject: "has space" }];
  assert.ok(agentSpecSchema.safeParse(agent.spec).success);
  assert.notDeepEqual(pathsOf(agent), []);
});
