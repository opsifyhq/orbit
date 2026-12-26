import assert from "node:assert/strict";
import { test } from "node:test";

import {
  parseLabels,
  parseTeamNumbers,
  resultCheckOf,
  resultCheckPolicy,
  resultCheckProblem,
  sourceNumbersFrom,
  teamSectionOfPath,
} from "./team-draft.ts";

test("ready labels are parsed from the text as typed", () => {
  assert.deepEqual(parseLabels("agent-ready, needs review ,,"), ["agent-ready", "needs review"]);
  assert.deepEqual(parseLabels("a,a, b"), ["a", "b"]);
  assert.deepEqual(parseLabels("  "), []);
});

test("team limits follow the API's ranges and an empty box is an error, not 0", () => {
  const ok = parseTeamNumbers("600", sourceNumbersFrom({ maxItems: 5, maxAttempts: 1, pollSeconds: 60 }), true);
  assert.deepEqual(ok.errors, {});
  assert.deepEqual(ok.values, { timeoutSeconds: 600, maxItems: 5, maxAttempts: 1, pollSeconds: 60 });

  // An empty team timeout means each agent's own limit.
  assert.equal(parseTeamNumbers("", sourceNumbersFrom(null), false).values.timeoutSeconds, null);

  const bad = parseTeamNumbers("86401", { maxItems: "", maxAttempts: "11", pollSeconds: "4" }, true);
  assert.deepEqual(Object.keys(bad.errors).sort(), ["maxAttempts", "maxItems", "pollSeconds", "timeout"]);
  assert.match(bad.errors.timeout ?? "", /1 to 86,400/);
  assert.match(bad.errors.maxItems ?? "", /1 to 100/);
  assert.match(bad.errors.maxAttempts ?? "", /1 to 10/);
  assert.match(bad.errors.pollSeconds ?? "", /at least 5/);
  assert.equal(parseTeamNumbers("0", sourceNumbersFrom(null), false).errors.timeout !== undefined, true);

  // A disabled work source is not checked by the API, so its numbers are not either.
  assert.deepEqual(parseTeamNumbers("", { maxItems: "", maxAttempts: "", pollSeconds: "" }, false).errors, {});
});

test("server paths open the section that shows the field", () => {
  for (const [path, section] of [
    ["name", "goal"],
    ["instructions", "goal"],
    ["steps[1].agentId", "agents"],
    ["workflow.nodes[0].agentId", "agents"],
    ["model", "agents"],
    ["mode", "agents"],
    ["workSource.connectionId", "repository"],
    ["repositories.path", "repository"],
    ["branch", "repository"],
    ["triggers[0].cron", "triggers"],
    ["skills", "skills"],
    ["connectionIds", "connections"],
    ["envMappingIds", "connections"],
    ["timeoutSeconds", "worker"],
    ["autonomy.level", "worker"],
    ["harness", "worker"],
    ["workerProfileId", "worker"],
    ["somethingNew", "goal"],
  ] as const) {
    assert.equal(teamSectionOfPath(path), section, path);
  }
});

test("the result check of a work source is one of three choices", () => {
  assert.equal(resultCheckOf(null), "none");
  assert.equal(resultCheckPolicy("none", null), null);
  const readOnly = resultCheckPolicy("read_only", null);
  assert.deepEqual(readOnly, { version: "v1", goal: { kind: "read_only" } });
  assert.equal(resultCheckOf(readOnly), "read_only");
  const tested = resultCheckPolicy("tested", readOnly);
  assert.deepEqual(tested, {
    version: "v1",
    goal: { kind: "tested_pull_request", baseBranch: "main", headPrefix: "orbit/", requiredChecks: [] },
  });
  assert.equal(resultCheckOf(tested), "tested");
  // Choosing "tested" again keeps what was set.
  const set = { version: "v1" as const, goal: { kind: "tested_pull_request" as const, baseBranch: "dev", headPrefix: "bot/", requiredChecks: ["node-test-v1"] } };
  assert.equal(resultCheckPolicy("tested", set), set);
});

test("a tested change needs a target, a prefix with a slash and a test", () => {
  const policy = (goal: { baseBranch: string; headPrefix: string; requiredChecks: string[] }) => ({
    version: "v1" as const,
    goal: { kind: "tested_pull_request" as const, ...goal },
  });
  assert.equal(resultCheckProblem(null), null);
  assert.equal(resultCheckProblem({ version: "v1", goal: { kind: "read_only" } }), null);
  assert.match(resultCheckProblem(policy({ baseBranch: " ", headPrefix: "orbit/", requiredChecks: ["a"] })) ?? "", /branch a change must target/);
  assert.match(resultCheckProblem(policy({ baseBranch: "main", headPrefix: "orbit", requiredChecks: ["a"] })) ?? "", /end in a slash/);
  assert.match(resultCheckProblem(policy({ baseBranch: "orbit/main", headPrefix: "orbit/", requiredChecks: ["a"] })) ?? "", /cannot lie under/);
  assert.match(resultCheckProblem(policy({ baseBranch: "main", headPrefix: "orbit/", requiredChecks: [] })) ?? "", /at least one test/);
  assert.equal(resultCheckProblem(policy({ baseBranch: "main", headPrefix: "orbit/", requiredChecks: ["node-test-v1"] })), null);
});
