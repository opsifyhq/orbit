import assert from "node:assert/strict";
import { test } from "node:test";
import { agentDefinitionSchema, agentSpecSchema, emptyAgentDefinition } from "@orbit/contracts";

test("Studio can read a legacy cap but requires explicit removal before saving", () => {
  const agent = emptyAgentDefinition();
  agent.metadata.name = "Legacy";
  agent.spec.instructions.system = "Check a repository";
  assert.ok(agentDefinitionSchema.safeParse(agent).success);
  agent.spec.resources.maxOutputTokens = 42;
  assert.equal(agentSpecSchema.parse(agent.spec).resources.maxOutputTokens, 42);
  const result = agentDefinitionSchema.safeParse(agent);
  assert.ok(!result.success);
  assert.deepEqual(result.error.issues[0].path, ["spec", "resources", "maxOutputTokens"]);
  delete agent.spec.resources.maxOutputTokens;
  assert.ok(agentDefinitionSchema.safeParse(agent).success);
});

test("Studio accepts deployment defaults and preserves restrictive legacy policies for repair", () => {
  const agent = emptyAgentDefinition();
  agent.metadata.name = "Network";
  agent.spec.instructions.system = "Check a repository";
  agent.spec.resources.network = { mode: "default", allowedHosts: [] };
  assert.ok(agentDefinitionSchema.safeParse(agent).success);
  for (const mode of ["denied", "allowlist", "default"] as const) {
    agent.spec.resources.network = { mode, allowedHosts: mode === "denied" ? [] : ["example.org"] };
    assert.deepEqual(agentSpecSchema.parse(agent.spec).resources.network, agent.spec.resources.network);
    assert.ok(!agentDefinitionSchema.safeParse(agent).success);
  }
});
