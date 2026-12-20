import assert from "node:assert/strict";
import { test } from "node:test";

import { platformModelIssues, takesPlatformModels } from "./model-management.ts";

const harnesses = [
  { kind: "claude_code", descriptor: { capabilities: { supportsPlatformProviders: false } } },
  { kind: "opencode", descriptor: { capabilities: { supportsPlatformProviders: true } } },
];

test("a harness whose descriptor refuses platform providers cannot run ORBIT-managed models", () => {
  assert.equal(takesPlatformModels("claude_code", harnesses), false);
  assert.equal(takesPlatformModels("opencode", harnesses), true);
});

test("an unknown harness, no harness or no list yet does not block the choice", () => {
  assert.equal(takesPlatformModels("pi", harnesses), true);
  assert.equal(takesPlatformModels(null, harnesses), true);
  assert.equal(takesPlatformModels(undefined, harnesses), true);
  assert.equal(takesPlatformModels("claude_code", undefined), true);
});

test("an ORBIT-managed model needs a provider and a model, as the API requires", () => {
  assert.deepEqual(
    platformModelIssues({ management: "platform", provider: " ", model: undefined }).map((issue) => issue.path),
    ["spec.model.provider", "spec.model.model"],
  );
  assert.deepEqual(platformModelIssues({ management: "platform", provider: "gateway", model: "m" }), []);
  // The harness picks its own default, so both may stay empty there.
  assert.deepEqual(platformModelIssues({ management: "harness" }), []);
});
