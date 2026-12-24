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

test("a default task must be one that can be started", () => {
  const agent = validAgent();
  // Bytes, not letters: é takes two.
  agent.spec.runDefaults = { task: "é".repeat(48 * 1024) };
  assert.deepEqual(pathsOf(agent), []);
  agent.spec.runDefaults = { task: `${"é".repeat(48 * 1024)}x` };
  assert.deepEqual(pathsOf(agent), ["spec.runDefaults.task"]);
  assert.ok(agentSpecSchema.safeParse(agent.spec).success, "a stored one still loads");
});

test("a stored spec over a cap still loads, so Studio can repair it", () => {
  const agent = validAgent();
  agent.spec.instructions.constraints = Array.from({ length: 51 }, (_, i) => `rule ${i}`);
  agent.spec.triggers = [{ type: "event", subject: "has space" }];
  assert.ok(agentSpecSchema.safeParse(agent.spec).success);
  assert.notDeepEqual(pathsOf(agent), []);
});

test("a stored schedule or alias the API accepts loads; saving keeps the API's rules", () => {
  const agent = validAgent();
  const schedule = (cron: string) => {
    agent.spec.triggers = [{ type: "schedule", cron }];
  };
  for (const cron of ["@daily", "@Hourly", "@midnight", "0 9 * * 1-5"]) {
    schedule(cron);
    assert.ok(agentSpecSchema.safeParse(agent.spec).success, cron);
    assert.deepEqual(pathsOf(agent), [], cron);
  }
  // Saved before the API required five fields: it loads, to be repaired. `@reboot` is no
  // time, and the API refuses it.
  for (const cron of ["0 0 9 * * 1-5", "@reboot"]) {
    schedule(cron);
    assert.ok(agentSpecSchema.safeParse(agent.spec).success, cron);
    assert.deepEqual(pathsOf(agent), ["spec.triggers[0].cron"], cron);
  }

  agent.spec.triggers = [];
  const alias = (value: string) => {
    agent.spec.connectors = [{ connector: "github", alias: value, capabilities: [] }];
  };
  alias(" prod ");
  assert.equal(agentSpecSchema.parse(agent.spec).connectors[0].alias, "prod");
  assert.deepEqual(pathsOf(agent), []);
  alias("Prod");
  assert.ok(agentSpecSchema.safeParse(agent.spec).success);
  assert.deepEqual(pathsOf(agent), ["spec.connectors[0].alias"]);
});

test("a harness stored with config null loads and saves as an empty config", () => {
  // The API keeps `config: null` for a harness without one, so its checksum stays.
  const agent = validAgent();
  const spec = { ...agent.spec, harness: { type: "opencode", config: null } };
  const parsed = agentSpecSchema.safeParse(spec);
  assert.ok(parsed.success, JSON.stringify(parsed.error?.issues));
  assert.deepEqual(parsed.data.harness?.config, {});
  assert.deepEqual(pathsOf({ ...agent, spec: spec as unknown as typeof agent.spec }), []);
  // Left out, it reads the same way.
  assert.deepEqual(agentSpecSchema.parse({ ...agent.spec, harness: { type: "opencode" } }).harness?.config, {});
});
