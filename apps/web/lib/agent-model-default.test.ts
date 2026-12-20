import assert from "node:assert/strict";
import { test } from "node:test";

import { defaultModelManagement, modelManagementSummary } from "./agent-model-default.ts";

test("the harness manages the model unless it has no account of its own", () => {
  assert.equal(defaultModelManagement("harness_only", 2), "harness");
  assert.equal(defaultModelManagement("optional", 2), "harness");
  assert.equal(defaultModelManagement("none", 2), "harness");
  assert.equal(defaultModelManagement("unknown", 2), "harness");
  assert.equal(defaultModelManagement("required", 1), "platform");
});

test("ORBIT is not the default while there is no ORBIT provider to choose", () => {
  assert.equal(defaultModelManagement("required", 0), "harness");
});

test("the summary says who manages the model", () => {
  assert.equal(modelManagementSummary("platform"), "ORBIT manages the model");
  assert.equal(modelManagementSummary("harness"), "The harness manages the model");
});
